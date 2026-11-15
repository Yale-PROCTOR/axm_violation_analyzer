use super::hook_sites::{HookSites, HookSite, ArgsKind, HookArg, Pos, RangeArg};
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
            self.inject_bb(bb_idx, bb_sites);
        }
    }

    fn inject_bb(&mut self, bb_idx: BasicBlock, bb_sites: Vec<HookSite<'tcx>>) {
        if bb_sites.is_empty() {
            return;
        }

        // Hooks share the cleanup-ness of the block they instrument: a hook in front of
        // a cleanup block is where unwinding enters, so it must be a cleanup block too
        // (off MSVC, codegen emits a landing pad only for edges into blocks marked
        // cleanup; an unwind edge into an unmarked one is invalid IR, on which LLVM's
        // instruction selection spins forever).
        // (`is_cleanup` below is the original block's.)
        let n = self.body.basic_blocks[bb_idx].statements.len();
        let mut pre: Vec<Vec<HookSite<'tcx>>> = (0..=n).map(|_| Vec::new()).collect();
        let mut post: Vec<HookSite<'tcx>> = Vec::new();
        for site in bb_sites {
            match site.pos() {
                Pos::At(i) => pre[i.min(n)].push(site),
                Pos::PostCall => post.push(site),
            }
        }

        let original = std::mem::replace(
            &mut self.body.basic_blocks_mut()[bb_idx],
            BasicBlockData::new(None, false),
        );
        let BasicBlockData { statements, terminator, is_cleanup } = original;

        let mut chain: Vec<BasicBlockData<'tcx>> = Vec::new();
        let mut pending: Vec<Statement<'tcx>> = Vec::new();
        let mut original_stmts = statements.into_iter();
        for i in 0..=n {
            for site in &pre[i] {
                let mut hook = self.generate_hook(site, None, is_cleanup);
                pending.append(&mut hook.statements);
                hook.statements = std::mem::take(&mut pending);
                chain.push(hook);
            }
            if i < n {
                pending.push(original_stmts.next().unwrap());
            }
        }
        let tail = BasicBlockData { statements: pending, terminator, is_cleanup };

        let old_target = match &tail.terminator().kind {
            TerminatorKind::Call { target: Some(target), .. } if !post.is_empty() => Some(*target),
            _ => None,
        };
        let post_blocks: Vec<BasicBlockData<'tcx>> = match old_target {
            Some(_) => post.iter().map(|site| self.generate_hook(site, None, is_cleanup)).collect(),
            None => Vec::new(),
        };
        self.finish(bb_idx, chain, tail, post_blocks, old_target);
    }

    fn finish(
        &mut self,
        bb_idx: BasicBlock,
        mut chain: Vec<BasicBlockData<'tcx>>,
        mut tail: BasicBlockData<'tcx>,
        mut post_blocks: Vec<BasicBlockData<'tcx>>,
        old_target: Option<BasicBlock>,
    ) {
        let blocks = self.body.basic_blocks_mut();
        let base = blocks.len();
        let mut next_new = base;
        let mut alloc = |first: bool| {
            if first {
                bb_idx
            } else {
                let id = BasicBlock::from_usize(next_new);
                next_new += 1;
                id
            }
        };
        let chain_idx: Vec<BasicBlock> = (0..chain.len()).map(|k| alloc(k == 0)).collect();
        let tail_idx = alloc(chain.is_empty());
        let post_idx: Vec<BasicBlock> = (0..post_blocks.len()).map(|_| alloc(false)).collect();

        for k in 0..chain.len() {
            let target = chain_idx.get(k + 1).copied().unwrap_or(tail_idx);
            Self::set_target(&mut chain[k], Some(target));
        }

        if let Some(old) = old_target {
            for k in 0..post_blocks.len() {
                let target = post_idx.get(k + 1).copied().or(Some(old));
                Self::set_target(&mut post_blocks[k], target);
            }
            if let Some(first) = post_idx.first() {
                if let TerminatorKind::Call { target, .. } = &mut tail.terminator_mut().kind {
                    *target = Some(*first);
                }
            }
        }

        let mut all: Vec<(BasicBlock, BasicBlockData<'tcx>)> = Vec::new();
        all.extend(chain_idx.into_iter().zip(chain.drain(..)));
        all.push((tail_idx, tail));
        all.extend(post_idx.into_iter().zip(post_blocks.drain(..)));
        for (idx, data) in all {
            if idx == bb_idx {
                blocks[bb_idx] = data;
            } else {
                let pushed = blocks.push(data);
                debug_assert_eq!(pushed, idx);
            }
        }
    }

    fn set_target(block: &mut BasicBlockData<'tcx>, new_target: Option<BasicBlock>) {
        if let TerminatorKind::Call { target, .. } = &mut block.terminator_mut().kind {
            *target = new_target;
        }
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
                },
                ArgsKind::Mixed(args) => {
                    args
                        .iter()
                        .map(|arg| {
                            let operand = match arg {
                                HookArg::Place(local) => self.identity_operand(&mut statements, local, span),
                                HookArg::Addr(place) => self.addr_operand(&mut statements, *place, span),
                                HookArg::Value(place) => self.value_operand(&mut statements, *place, span),
                                HookArg::Int(operand) => self.int_operand(&mut statements, operand, span),
                                HookArg::Const(value) => self.uint_operand(self.tcx.types.usize, *value as u128),
                            };
                            Spanned { node: operand, span }
                        })
                        .collect()
                }
            };

        for range in site.ranges() {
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

    fn addr_operand(&mut self, statements: &mut Vec<Statement<'tcx>>, place: Place<'tcx>, span: Span) -> Operand<'tcx> {
        let tcx = self.tcx;
        let place_ty = place.ty(&self.body.local_decls, tcx).ty;
        let raw = self.body.local_decls.push(LocalDecl::new(Ty::new_mut_ptr(tcx, place_ty), span));
        let addr = self.body.local_decls.push(LocalDecl::new(tcx.types.usize, span));
        self.assign(statements, raw, Rvalue::RawPtr(RawPtrKind::Mut, place), span);
        self.assign(
            statements,
            addr,
            Rvalue::Cast(CastKind::Transmute, Operand::Move(Place::from(raw)), tcx.types.usize),
            span,
        );
        Operand::Move(Place::from(addr))
    }

    fn value_operand(&mut self, statements: &mut Vec<Statement<'tcx>>, place: Place<'tcx>, span: Span) -> Operand<'tcx> {
        let tcx = self.tcx;
        let value = self.body.local_decls.push(LocalDecl::new(tcx.types.usize, span));
        self.assign(
            statements,
            value,
            Rvalue::Cast(CastKind::Transmute, Operand::Copy(place), tcx.types.usize),
            span,
        );
        Operand::Move(Place::from(value))
    }

    fn int_operand(&mut self, statements: &mut Vec<Statement<'tcx>>, operand: &Operand<'tcx>, span: Span) -> Operand<'tcx> {
        let tcx = self.tcx;
        let operand = match operand {
            Operand::Move(place) => Operand::Copy(*place),
            other => other.clone(),
        };
        let value = self.body.local_decls.push(LocalDecl::new(tcx.types.usize, span));
        self.assign(statements, value, Rvalue::Cast(CastKind::IntToInt, operand, tcx.types.usize), span);
        Operand::Move(Place::from(value))
    }

    fn assign(&self, statements: &mut Vec<Statement<'tcx>>, dst: rustc_middle::mir::Local, rvalue: Rvalue<'tcx>, span: Span) {
        statements.push(Statement {
            source_info: SourceInfo::outermost(span),
            kind: StatementKind::Assign(Box::new((Place::from(dst), rvalue))),
        });
    }

    fn identity_operand(&mut self, statements: &mut Vec<Statement<'tcx>>, local: &NamedLocal, span: Span) -> Operand<'tcx> {
        let tcx = self.tcx;

        let tuple_ty = Ty::new_tup(
            tcx,
            &[tcx.types.u32, tcx.types.u64, tcx.types.u64, Ty::new_static_str(tcx)],
        );
        let tmp = self.body.local_decls.push(LocalDecl::new(tuple_ty, span));

        let fields: IndexVec<FieldIdx, Operand<'tcx>> = [
            self.uint_operand(tcx.types.u32, local.local.as_u32() as u128),
            self.uint_operand(tcx.types.u64, local.slot as u128),
            self.uint_operand(tcx.types.u64, local.deref as u128),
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
