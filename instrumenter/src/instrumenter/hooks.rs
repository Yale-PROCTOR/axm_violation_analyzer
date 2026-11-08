use super::hook_sites::{HookSites, HookSite, ArgsKind, RangeArg};
use super::named_local::NamedLocal;
use rustc_middle::mir::interpret::Allocation;
use rustc_middle::mir::{
    AggregateKind, BasicBlock, BasicBlockData, Body, CallSource, CastKind, Const, ConstOperand,
    ConstValue, LocalDecl, NullOp, Operand, Place, RawPtrKind, Rvalue, SourceInfo, Statement,
    StatementKind, Terminator, TerminatorKind, UnwindAction, UnwindTerminateReason,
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

    pub(super) fn inject(&mut self, mut sites: HookSites<'tcx>) {
        self.reserve_locals(&mut sites);

        for (bb_idx, bb_sites) in sites.into_iter() {
            self.inject_bb_sites(bb_idx, bb_sites);
        }
    }

    fn inject_bb_sites(&mut self, bb_idx: BasicBlock, bb_sites: Vec<HookSite<'tcx>>) {
        if bb_sites.is_empty() {
            return;
        }

        // Hooks share the cleanup-ness of the block they instrument: a hook in front of
        // a cleanup block is where unwinding enters, so it must be a cleanup block too
        // (off MSVC, codegen emits a landing pad only for edges into blocks marked
        // cleanup; an unwind edge into an unmarked one is invalid IR, on which LLVM's
        // instruction selection spins forever).
        let is_cleanup = self.body.basic_blocks[bb_idx].is_cleanup;
        let num_statements = self.body.basic_blocks[bb_idx].statements.len();

        // Sites after the terminator, a call: on its return edge.
        let (after, before): (Vec<_>, Vec<_>) =
            bb_sites.into_iter().partition(|site| site.position() > num_statements);
        if !after.is_empty() {
            let TerminatorKind::Call { target, .. } = self.body.basic_blocks[bb_idx].terminator().kind else {
                panic!("hook sites after a terminator that is not a call");
            };
            let first = self.chain(&after, target, is_cleanup);
            if let TerminatorKind::Call { target, .. } =
                &mut self.body.basic_blocks_mut()[bb_idx].terminator_mut().kind
            {
                *target = first;
            }
        }

        // Each group of sites runs right before its statement: split the block
        // there, from the last position to the first, so that the positions
        // still to split keep indexing the block's remaining statements.
        let mut groups: Vec<(usize, Vec<HookSite<'tcx>>)> = Vec::new();
        for site in before {
            match groups.last_mut() {
                Some((position, group)) if *position == site.position() => group.push(site),
                _ => groups.push((site.position(), vec![site])),
            }
        }
        for (position, group) in groups.into_iter().rev() {
            let span = group[0].span();
            let block = &mut self.body.basic_blocks_mut()[bb_idx];
            let tail = BasicBlockData {
                statements: block.statements.split_off(position),
                terminator: block.terminator.take(),
                is_cleanup,
            };
            let tail = self.body.basic_blocks_mut().push(tail);
            let first = self.chain(&group, Some(tail), is_cleanup).unwrap();
            self.body.basic_blocks_mut()[bb_idx].terminator = Some(Terminator {
                source_info: SourceInfo::outermost(span),
                kind: TerminatorKind::Goto { target: first },
            });
        }
    }

    /// Blocks calling the hooks of `sites` in order, then going to `target`;
    /// returns the first, or `target` if there are no sites.
    fn chain(&mut self, sites: &[HookSite<'tcx>], target: Option<BasicBlock>, is_cleanup: bool) -> Option<BasicBlock> {
        let mut next = target;
        for site in sites.iter().rev() {
            let hook_bb = self.generate_hook(site, next, is_cleanup);
            next = Some(self.body.basic_blocks_mut().push(hook_bb));
        }
        next
    }

    fn generate_hook(
        &mut self,
        site: &HookSite<'tcx>,
        target: Option<BasicBlock>,
        is_cleanup: bool,
    ) -> BasicBlockData<'tcx> {
        let span = site.span();
        let mut statements = Vec::new();

        let mut args: Vec<Spanned<Operand<'tcx>>> = 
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
                ArgsKind::Consts(values) => {
                    values
                        .iter()
                        .map(|&value| {
                            let operand = self.uint_operand(self.tcx.types.usize, value as u128);
                            Spanned { node: operand, span }
                        })
                        .collect()
                }
            };

        if let Some(range) = site.range() {
            let operand = self.range_operand(&mut statements, range, span);
            args.push(Spanned { node: operand, span });
        }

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
                        // A call in cleanup code may not unwind again: a hook that
                        // panics while unwinding aborts, as any such call does.
                        unwind: if is_cleanup {
                            UnwindAction::Terminate(UnwindTerminateReason::InCleanup)
                        } else {
                            UnwindAction::Continue
                        },
                        call_source: CallSource::Misc,
                        fn_span: span,
                    },
                }),
            is_cleanup,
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

    /// `(address, size)` of a range, as a `(usize, usize)` tuple. The address
    /// is taken as rustc's own alignment checks do (`&raw const place as
    /// *const ()`, transmuted to `usize`); the size is `size_of` the place's
    /// type, evaluated at run time, so it holds in generic code too. An
    /// unsized place, or an unbounded range, is `(0, usize::MAX)`.
    fn range_operand(&mut self, statements: &mut Vec<Statement<'tcx>>, range: &RangeArg<'tcx>, span: Span) -> Operand<'tcx> {
        let tcx = self.tcx;
        let usize_ty = tcx.types.usize;
        let unbounded = (self.uint_operand(usize_ty, 0), self.uint_operand(usize_ty, usize::MAX as u128));

        let (addr, size) = match range {
            RangeArg::Unbounded => unbounded,
            RangeArg::Place(place) => {
                let ty = place.ty(&self.body.local_decls, tcx).ty;
                let typing_env = ty::TypingEnv::post_analysis(tcx, self.body.source.def_id());
                if !ty.is_sized(tcx, typing_env) {
                    unbounded
                } else {
                    let raw_ty = Ty::new_imm_ptr(tcx, ty);
                    let unit_ptr_ty = Ty::new_imm_ptr(tcx, tcx.types.unit);
                    let raw = self.push_temp(statements, raw_ty, Rvalue::RawPtr(RawPtrKind::Const, *place), span);
                    let thin = self.push_temp(
                        statements,
                        unit_ptr_ty,
                        Rvalue::Cast(CastKind::PtrToPtr, Operand::Move(Place::from(raw)), unit_ptr_ty),
                        span,
                    );
                    let addr = self.push_temp(
                        statements,
                        usize_ty,
                        Rvalue::Cast(CastKind::Transmute, Operand::Move(Place::from(thin)), usize_ty),
                        span,
                    );
                    let size = self.push_temp(statements, usize_ty, Rvalue::NullaryOp(NullOp::SizeOf, ty), span);
                    (Operand::Move(Place::from(addr)), Operand::Move(Place::from(size)))
                }
            }
        };

        let tuple_ty = Ty::new_tup(tcx, &[usize_ty, usize_ty]);
        let fields: IndexVec<FieldIdx, Operand<'tcx>> = [addr, size].into_iter().collect();
        let tuple = self.push_temp(
            statements,
            tuple_ty,
            Rvalue::Aggregate(Box::new(AggregateKind::Tuple), fields),
            span,
        );
        Operand::Move(Place::from(tuple))
    }

    fn push_temp(&mut self, statements: &mut Vec<Statement<'tcx>>, ty: Ty<'tcx>, rvalue: Rvalue<'tcx>, span: Span) -> rustc_middle::mir::Local {
        let tmp = self.body.local_decls.push(LocalDecl::new(ty, span));
        statements.push(Statement {
            source_info: SourceInfo::outermost(span),
            kind: StatementKind::Assign(Box::new((Place::from(tmp), rvalue))),
        });
        tmp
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

    fn reserve_locals(&mut self, sites: &mut HookSites<'tcx>) {
        for _ in 0..*sites.num_reserved() {
            self.body.local_decls.push(LocalDecl::new(self.tcx.types.unit, DUMMY_SP));
        }
    }
}
