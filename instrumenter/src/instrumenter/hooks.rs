use super::hook_sites::{HookSites, HookSite, ArgsKind};
use super::named_local::NamedLocal;
use rustc_middle::mir::interpret::Allocation;
use rustc_middle::mir::{
    AggregateKind, BasicBlock, BasicBlockData, Body, CallSource, Const, ConstOperand, ConstValue,
    LocalDecl, Operand, Place, Rvalue, SourceInfo, Statement, StatementKind, 
    Terminator, TerminatorKind, UnwindAction,
};
use rustc_middle::ty::{self, Ty, TyCtxt};
use rustc_span::{Span, DUMMY_SP};
use rustc_abi::FieldIdx;
use rustc_index::IndexVec;
use rustc_span::source_map::Spanned;

pub(super) struct HookInjector<'tcx, 'a> {
    tcx: TyCtxt<'tcx>,
    body: &'a mut Body<'tcx>,
}

impl<'tcx, 'a> HookInjector<'tcx, 'a> {
    pub(super) fn new(tcx: TyCtxt<'tcx>, body: &'a mut Body<'tcx>) -> Self {
        Self { tcx, body }
    }

    pub(super) fn inject(&mut self, mut sites: HookSites) {
        self.reserve_locals(&mut sites);

        for (bb_idx, bb_sites) in sites.into_iter() {
            self.inject_bb_sites(bb_idx, bb_sites);
        }
    }

    fn inject_bb_sites(&mut self, bb_idx: BasicBlock, mut bb_sites: Vec<HookSite>) {
        let Some(last) = bb_sites.pop() else {
            return;
        };

        let call_target = match &self.body.basic_blocks[bb_idx].terminator().kind {
            TerminatorKind::Call { target, .. } => Some(*target),
            _ => None,
        };

        match call_target {
            Some(old_target) => {
                let terminator_bb = self.generate_hook(&last, old_target);
                let new_bb_idx = self.body.basic_blocks_mut().push(terminator_bb);

                if let TerminatorKind::Call { target, .. } =
                    &mut self.body.basic_blocks_mut()[bb_idx].terminator_mut().kind
                {
                    *target = Some(new_bb_idx);
                }
            },
            None => {
                self.inject_site(bb_idx, &last);
            }
        }

        for site in bb_sites.iter().rev() {
            self.inject_site(bb_idx, site);
        }

    }

    fn inject_site(&mut self, bb_idx: BasicBlock, site: &HookSite) {
        let bb_data = std::mem::replace(
            &mut self.body.basic_blocks_mut()[bb_idx], 
            BasicBlockData::new(None, false)
        );
        let new_bb_idx = self.body.basic_blocks_mut().push(bb_data);
        let hook_bb = self.generate_hook(site, Some(new_bb_idx));
        self.body.basic_blocks_mut()[bb_idx] = hook_bb;
    }

    fn generate_hook(&mut self, site: &HookSite, target: Option<BasicBlock>) -> BasicBlockData<'tcx> {
        let span = site.span();
        let mut statements = Vec::new();

        let args: Vec<Spanned<Operand<'tcx>>> = 
            match site.args() {
                ArgsKind::Identity(args) => {
                    args
                        .iter()
                        .map(|local| {
                            let operand = self.identity_operand(&mut statements, &local, span);
                            Spanned { node: operand, span }
                        })
                        .collect()
                },
                ArgsKind::NumArgs(nargs) => {
                    let operand = self.nargs_operand(*nargs);
                    vec![
                        Spanned { node: operand, span }
                    ]
                }
            };

        let ret_local = self.body.local_decls.push(LocalDecl::new(self.tcx.types.unit, span));
        let destination = Place::from(ret_local);
        let func = Operand::function_handle(self.tcx, site.hook_fn(), [], span);

        BasicBlockData {
            statements,
            terminator: 
                Some(Terminator {
                    source_info: SourceInfo::outermost(span),
                    kind: TerminatorKind::Call {
                        func,
                        args: args.into(),
                        destination,
                        target,
                        unwind: UnwindAction::Continue,
                        call_source: CallSource::Misc,
                        fn_span: span,
                    },
                }),
            is_cleanup: false,
        }
    }

    fn identity_operand(&mut self, statements: &mut Vec<Statement<'tcx>>, local: &NamedLocal, span: Span) -> Operand<'tcx> {
        let tcx = self.tcx;

        let tuple_ty = Ty::new_tup(
            tcx,
            &[tcx.types.u32, Ty::new_static_str(tcx)],
        );
        let tmp = self.body.local_decls.push(LocalDecl::new(tuple_ty, span));

        let fields: IndexVec<FieldIdx, Operand<'tcx>> = [
            self.uint_operand(tcx.types.u32, local.local.as_u32() as u128),
            self.str_operand(&local.name),
        ]
        .into_iter()
        .collect();

        statements.push(Statement {
            source_info: SourceInfo::outermost(span),
            kind: StatementKind::Assign(Box::new((
                Place::from(tmp),
                Rvalue::Aggregate(Box::new(AggregateKind::Tuple), fields),
            ))),
        });

        Operand::Move(Place::from(tmp))
    }

    fn nargs_operand(&mut self, nargs: usize) -> Operand<'tcx> {
        let tcx = self.tcx;
        self.uint_operand(tcx.types.usize, nargs as u128)
    }

    fn str_operand(&self, s: &str) -> Operand<'tcx> {
        let alloc = Allocation::from_bytes_byte_aligned_immutable(s.as_bytes(), ());
        let alloc_id = self.tcx.reserve_and_set_memory_alloc(self.tcx.mk_const_alloc(alloc));
        let val = ConstValue::Slice {
            data: self.tcx.global_alloc(alloc_id).unwrap_memory(),
            meta: s.len() as u64,
        };
        Operand::Constant(Box::new(ConstOperand {
            span: rustc_span::DUMMY_SP,
            user_ty: None,
            const_: Const::Val(val, Ty::new_static_str(self.tcx)),
        }))
    }

    fn uint_operand(&self, ty: Ty<'tcx>, v: u128) -> Operand<'tcx> {
        Operand::Constant(Box::new(ConstOperand {
            span: rustc_span::DUMMY_SP,
            user_ty: None,
            const_: Const::from_bits(self.tcx, v, ty::TypingEnv::fully_monomorphized(), ty),
        }))
    }

    fn reserve_locals(&mut self, sites: &mut HookSites) {
        for _ in 0..*sites.num_reserved() {
            self.body.local_decls.push(LocalDecl::new(self.tcx.types.unit, DUMMY_SP));
        }
    }
}
