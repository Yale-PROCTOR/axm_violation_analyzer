use super::hook_sites::{HookSites, HookSite, ArgsKind};
use super::named_local::NamedLocal;
use super::extern_rewriter::{intrinsic_effect, IntrinsicEffect};
use rustc_middle::mir::{
    Body, Operand, Rvalue, Statement, StatementKind, ProjectionElem, Place,
    Terminator, TerminatorKind, Local,
};
use rustc_middle::ty::{self, Ty, TyCtxt};
use rustc_span::def_id::DefId;
use rustc_span::{Span, Symbol};

pub struct OffsetRewriter<'tcx, 'a> {
    tcx: TyCtxt<'tcx>,
    body: &'a mut Body<'tcx>,
    call_begin: DefId,
    call_ret: DefId,
    addr_of: DefId,
    ptr_copy: DefId,
    read: DefId,
    write: DefId,
    direct_write: DefId,
}

impl<'tcx, 'a> OffsetRewriter<'tcx, 'a> {
    pub fn new(tcx: TyCtxt<'tcx>, body: &'a mut Body<'tcx>) -> Self {
        let resolve = |name: &str| {
            tcx.get_diagnostic_item(Symbol::intern(name)).unwrap()
        };

        Self {
            tcx,
            body,
            call_begin: resolve("axm_call_begin"),
            call_ret: resolve("axm_call_ret"),
            addr_of: resolve("axm_addr_of"),
            ptr_copy: resolve("axm_ptr_copy"),
            read: resolve("axm_read"),
            write: resolve("axm_write"),
            direct_write: resolve("axm_direct_write"),
        }
    }

    pub fn run(&self) -> HookSites {
        let mut sites = HookSites::new();

        for (bb_idx, bb_data) in self.body.basic_blocks.iter_enumerated() {
            let mut bb_sites = Vec::new();

            for stmt in &bb_data.statements {
                bb_sites.extend(self.classify_statement(stmt));
            }
            
            let terminator = bb_data.terminator();
            bb_sites.extend(self.classify_terminator(terminator));

            sites.push(bb_idx, bb_sites);
        }
        
        sites
    }

    fn classify_terminator(&self, terminator: &Terminator<'tcx>) -> Vec<HookSite> {
        let span = terminator.source_info.span;

        match &terminator.kind {
            TerminatorKind::Call { func, args, destination, .. } => {
                let mut bb_sites = vec![
                    Self::hooksite_nargs(self.call_begin, args.len(), span)
                ];

                bb_sites.extend(args
                    .iter()
                    .enumerate()
                    .flat_map(|(i, arg)| {
                        self.classify(
                            &Place::from(Local::from_usize(i + 1)), 
                            &Rvalue::Use(arg.node.clone()), 
                            Some(func),
                            span,
                        )
                    })
                );

                // TODO: We currently cannot handle indirect destinations and assume there is no projection
                assert!(!destination.is_indirect());

                bb_sites.push(
                    self.hooksite_id(self.call_ret, vec![destination.local], None, terminator.source_info.span)
                );

                bb_sites
            },
            _ => vec![]
        }
    }

    fn classify_statement(&self, stmt: &Statement<'tcx>) -> Vec<HookSite> {
        let span = stmt.source_info.span;
        
        match &stmt.kind {
            StatementKind::Assign(assign) => {
                let (place, rvalue) = &**assign;
                self.classify(place, rvalue, None, span)
            },
            _ => vec![]
        }
    }

    fn classify(&self, place: &Place<'tcx>, rvalue: &Rvalue<'tcx>, func: Option<&Operand<'tcx>>, span: Span) -> Vec<HookSite> {
        let local_decls = &self.body.local_decls;

        // *p = x
        if place.is_indirect() {
            let mut sites = Vec::new();
            match rvalue {
                // *p = *q
                Rvalue::Use(Operand::Copy(src) | Operand::Move(src)) if src.is_indirect() => {
                    sites.push(self.hooksite_id(self.read, vec![src.local], func, span));
                }
                Rvalue::BinaryOp(_, operands) => {
                    let (lhs, rhs) = &**operands;
                    sites.extend(self.indirect_reads(&[lhs, rhs], func, span));
                }
                _ => {}
            }

            sites.push(self.hooksite_id(self.write, vec![place.local], func, span));
            return sites;
        }

        match rvalue {
            // p = &raw const x, p = &raw mut x
            Rvalue::RawPtr(_, referent) => {
                let hook_fn = 
                    if !Self::place_deref(referent) { self.addr_of } else { self.ptr_copy };
                
                vec![self.hooksite_id(hook_fn, vec![place.local, referent.local], func, span)]
            }

            // p = &x, p = &mut x
            Rvalue::Ref(_, _, referent) => {
                let hook_fn = 
                    if !Self::place_deref(referent) { self.addr_of } else { self.ptr_copy };
                
                vec![self.hooksite_id(hook_fn, vec![place.local, referent.local], func, span)]
            }

            // x = *p
            Rvalue::Use(Operand::Copy(src) | Operand::Move(src)) if src.is_indirect() => {
                vec![
                    self.hooksite_id(self.read, vec![src.local], None, span),
                    self.hooksite_id(self.direct_write, vec![place.local], func, span)
                ]
            }

            // p = q
            Rvalue::Use(Operand::Copy(src) | Operand::Move(src)) |
            Rvalue::CopyForDeref(src)
                if Self::is_ptr_like(src.ty(local_decls, self.tcx).ty) =>
            {
                vec![self.hooksite_id(self.ptr_copy, vec![place.local, src.local], func, span)]
            }
            
            Rvalue::Cast(_, Operand::Copy(src) | Operand::Move(src), ty)
                if Self::is_ptr_like(*ty) =>
            {
                vec![self.hooksite_id(self.ptr_copy, vec![place.local, src.local], func, span)]
            }

            // p = q.offset(i), x = a + b, b = p < q, ...
            Rvalue::BinaryOp(op, operands) => {
                let (lhs, rhs) = &**operands;
                let mut sites = self.indirect_reads(&[lhs, rhs], None, span);
                match intrinsic_effect(*op) {
                    IntrinsicEffect::DerivesPtr => {
                        let src = Self::operand_local(lhs).unwrap_or(place.local);
                        sites.push(self.hooksite_id(self.ptr_copy, vec![place.local, src], func, span));
                    }
                    IntrinsicEffect::Scalar => {
                        sites.push(self.hooksite_id(self.direct_write, vec![place.local], func, span));
                    }
                }
                sites
            }

            // x = 1
            _ => {
                vec![self.hooksite_id(self.direct_write, vec![place.local], func, span)]
            }
        }
    }

    fn indirect_reads(&self, operands: &[&Operand<'tcx>], func: Option<&Operand<'tcx>>, span: Span) -> Vec<HookSite> {
        operands
            .iter()
            .filter_map(|op| match op {
                Operand::Copy(p) | Operand::Move(p) if p.is_indirect() => {
                    Some(self.hooksite_id(self.read, vec![p.local], func, span))
                }
                _ => None,
            })
            .collect()
    }

    fn hooksite_nargs(hook_fn: DefId, nargs: usize, span: Span) -> HookSite {
        HookSite::new(hook_fn, ArgsKind::NumArgs(nargs), span)
    }

    fn hooksite_id(&self, hook_fn: DefId, args: Vec<Local>, mut func: Option<&Operand<'tcx>>, span: Span) -> HookSite {
        let args = args.into_iter().map(|arg| {
            NamedLocal::new(self.tcx, self.body, arg, &mut func)
        }).collect();

        HookSite::new(hook_fn, ArgsKind::Identity(args), span)
    }

    fn is_ptr_like(ty: Ty<'_>) -> bool {
        matches!(ty.kind(), ty::RawPtr(..) | ty::Ref(..))
    }

    fn operand_local(op: &Operand<'_>) -> Option<rustc_middle::mir::Local> {
        match op {
            Operand::Copy(p) | Operand::Move(p) => Some(p.local),
            Operand::Constant(_) => None,
        }
    }

    fn place_deref(referent: &Place) -> bool {
        referent.projection.as_slice() == [ProjectionElem::Deref]
    }
}
