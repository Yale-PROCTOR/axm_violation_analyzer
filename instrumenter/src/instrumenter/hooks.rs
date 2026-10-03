use super::hook_sites::{HookSites, HookSite};
use rustc_middle::mir::interpret::Allocation;
use rustc_middle::mir::{
    AggregateKind, BasicBlock, BasicBlockData, Body, CallSource, Const, ConstOperand, ConstValue,
    Local, LocalDecl, Operand, Place, Rvalue, SourceInfo, Statement, StatementKind, 
    Terminator, TerminatorKind, UnwindAction, VarDebugInfoContents,
};
use rustc_middle::ty::{self, Ty, TyCtxt};
use rustc_span::Span;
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

    pub(super) fn inject(&mut self, sites: HookSites) {
        for (bb_idx, site) in sites.into_iter().rev() {
            let bb_data = std::mem::replace(
                &mut self.body.basic_blocks_mut()[bb_idx], 
                BasicBlockData::new(None, false)
            );
            let new_bb_idx = self.body.basic_blocks_mut().push(bb_data);
            let hook_bb = self.generate_hook(site, new_bb_idx);
            self.body.basic_blocks_mut()[bb_idx] = hook_bb;
        }
    }

    fn generate_hook(&mut self, site: HookSite, target: BasicBlock) -> BasicBlockData<'tcx> {
        let span = site.span();
        let mut statements = Vec::new();

        let args: Vec<Spanned<Operand<'tcx>>> = site.args().iter()
            .map(|&local| {
                let operand = self.identity_operand(&mut statements, local, span);
                Spanned { node: operand, span }
            })
            .collect();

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
                        target: Some(target),
                        unwind: UnwindAction::Continue,
                        call_source: CallSource::Misc,
                        fn_span: span,
                    },
                }),
            is_cleanup: false,
        }
    }

    fn identity_operand(&mut self, statements: &mut Vec<Statement<'tcx>>, local: Local, span: Span) -> Operand<'tcx> {
        let tcx = self.tcx;
        
        let (hi, lo) = self.def_path_hash_parts();
        let name = self.local_name(local);

        let tuple_ty = Ty::new_tup(
            tcx,
            &[tcx.types.u64, tcx.types.u64, tcx.types.u32, Ty::new_static_str(tcx)],
        );
        let tmp = self.body.local_decls.push(LocalDecl::new(tuple_ty, span));

        let fields: IndexVec<FieldIdx, Operand<'tcx>> = [
            self.uint_operand(tcx.types.u64, hi as u128),
            self.uint_operand(tcx.types.u64, lo as u128),
            self.uint_operand(tcx.types.u32, local.as_u32() as u128),
            self.str_operand(name),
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

    fn def_path_hash_parts(&self) -> (u64, u64) {
        let enclosing_def_id = self.body.source.def_id();
        let (a, b) = self.tcx.def_path_hash(enclosing_def_id).0.split();
        (a.as_u64(), b.as_u64())
    }

    fn local_name(&self, local: Local) -> &'static str {
        self.body.var_debug_info
            .iter()
            .find_map(|vdi| match vdi.value {
                VarDebugInfoContents::Place(p) if p.local == local && p.projection.is_empty() => {
                    Some(Box::leak(vdi.name.as_str().to_string().into_boxed_str()) as &'static str)
                }
                _ => None,
            })
            .unwrap_or("<temp>")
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
}
