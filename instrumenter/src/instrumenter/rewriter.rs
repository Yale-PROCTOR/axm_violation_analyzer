use super::hook_sites::{HookSites, HookSite};
use rustc_middle::mir::{
    BinOp, Body, Operand, Rvalue, Statement, StatementKind, ProjectionElem, Place
};
use rustc_middle::ty::{self, Ty, TyCtxt};
use rustc_span::def_id::DefId;
use rustc_span::Symbol;

pub struct OffsetRewriter<'tcx, 'a> {
    tcx: TyCtxt<'tcx>,
    body: &'a mut Body<'tcx>,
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
            addr_of: resolve("axm_addr_of"),
            ptr_copy: resolve("axm_ptr_copy"),
            read: resolve("axm_read"),
            write: resolve("axm_write"),
            direct_write: resolve("axm_direct_write"),
        }
    }

    pub fn run(&self) -> HookSites {
        let mut sites = HookSites::new();

        for (bb_idx, data) in self.body.basic_blocks.iter_enumerated() {
            for stmt in &data.statements {
                sites.push(bb_idx, self.classify_statement(stmt));
            }
        }
        
        sites
    }

    fn classify_statement(&self, stmt: &Statement<'tcx>) -> Vec<HookSite> {
        let local_decls = &self.body.local_decls;
        let span = stmt.source_info.span;
        
        match &stmt.kind {
            StatementKind::Assign(assign) => {
                let (place, rvalue) = &**assign;

                // *p = x 
                if place.is_indirect() {
                    let mut sites = Vec::new();

                    // *p = *q
                    if let Rvalue::Use(Operand::Copy(src) | Operand::Move(src)) = rvalue {
                        if src.is_indirect() {
                            sites.push(HookSite::new(self.read, vec![src.local], span));
                        }
                    }

                    sites.push(HookSite::new(self.write, vec![place.local], span));
                    return sites;
                }

                match rvalue {
                    // p = &raw const x, p = &raw mut x
                    Rvalue::RawPtr(_, referent) => {
                        let hook_fn = 
                            if !Self::place_deref(referent) { self.addr_of } else { self.ptr_copy };
                        
                        vec![HookSite::new(hook_fn, vec![place.local, referent.local], span)]
                    }

                    // p = &x, p = &mut x
                    Rvalue::Ref(_, _, referent) => {
                        let hook_fn = 
                            if !Self::place_deref(referent) { self.addr_of } else { self.ptr_copy };
                        
                        vec![HookSite::new(hook_fn, vec![place.local, referent.local], span)]
                    }

                    // x = *p
                    Rvalue::Use(Operand::Copy(src) | Operand::Move(src)) if src.is_indirect() => {
                        vec![
                            HookSite::new(self.read, vec![src.local], span),
                            HookSite::new(self.direct_write, vec![place.local], span)
                        ]
                    }

                    // p = q
                    Rvalue::Use(Operand::Copy(src) | Operand::Move(src))
                        if Self::is_ptr_like(src.ty(local_decls, self.tcx).ty) =>
                    {
                        vec![HookSite::new(self.ptr_copy, vec![place.local, src.local], span)]
                    }

                    // p = q.offset(i)
                    Rvalue::BinaryOp(BinOp::Offset, operands) => {
                        let (ptr_operand, _offset) = &**operands;
                        let src_local = Self::operand_local(ptr_operand).unwrap_or(place.local);
                        vec![HookSite::new(self.ptr_copy, vec![place.local, src_local], span)]
                    }

                    // x = 1
                    _ => {
                        vec![HookSite::new(self.direct_write, vec![place.local], span)]
                    }
                }
            },
            _ => vec![]
        }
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
