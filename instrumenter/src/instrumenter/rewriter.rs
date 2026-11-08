use super::hook_sites::{HookSites, HookSite, ArgsKind, RangeArg};
use super::named_local::NamedLocal;
use super::extern_rewriter::{intrinsic_effect, is_instrumented, IntrinsicEffect};
use rustc_abi::ExternAbi;
use rustc_hir::def::DefKind;
use rustc_middle::mir::{
    BasicBlockData, Body, Operand, Rvalue, Statement, StatementKind, ProjectionElem, Place,
    Terminator, TerminatorKind, Local, RETURN_PLACE, START_BLOCK,
};
use rustc_index::bit_set::DenseBitSet;
use rustc_middle::ty::{self, Ty, TyCtxt};
use rustc_span::def_id::DefId;
use rustc_span::{Span, Symbol};

/// What a call site calls, passed to `axm_call_begin` so the runtime can
/// tell why a returned pointer has no lineage. Must match `CalleeKind` in
/// the runtime.
mod callee {
    /// A function whose MIR is rewritten (local, or in the extern whitelist).
    pub const INSTRUMENTED: usize = 0;
    /// A foreign (C) function.
    pub const FOREIGN: usize = 1;
    /// A Rust function whose MIR is not rewritten (outside the extern
    /// whitelist, or a compiler shim or intrinsic).
    pub const UNINSTRUMENTED: usize = 2;
    /// Not known statically: function pointer, trait object, or a trait
    /// method of a generic type.
    pub const INDIRECT: usize = 3;
}

pub struct OffsetRewriter<'tcx, 'a> {
    tcx: TyCtxt<'tcx>,
    body: &'a mut Body<'tcx>,
    call_begin: DefId,
    call_ret: DefId,
    fn_entry: DefId,
    fn_exit: DefId,
    addr_of: DefId,
    addr_of_ptr: DefId,
    ptr_copy: DefId,
    field_of: DefId,
    load: DefId,
    from_int: DefId,
    load_ptr: DefId,
    store_ptr: DefId,
    store_addr: DefId,
    copy_ptr: DefId,
    read: DefId,
    write: DefId,
    direct_write: DefId,
}

impl<'tcx, 'a> OffsetRewriter<'tcx, 'a> {
    pub fn new(tcx: TyCtxt<'tcx>, body: &'a mut Body<'tcx>) -> Self {
        let resolve = |name: &str| {
            tcx.get_diagnostic_item(Symbol::intern(name)).unwrap()
        };

        Self::isolate_start_block(body);

        Self {
            tcx,
            body,
            call_begin: resolve("axm_call_begin"),
            call_ret: resolve("axm_call_ret"),
            fn_entry: resolve("axm_fn_entry"),
            fn_exit: resolve("axm_fn_exit"),
            addr_of: resolve("axm_addr_of"),
            addr_of_ptr: resolve("axm_addr_of_ptr"),
            ptr_copy: resolve("axm_ptr_copy"),
            field_of: resolve("axm_field_of"),
            load: resolve("axm_load"),
            from_int: resolve("axm_from_int"),
            load_ptr: resolve("axm_load_ptr"),
            store_ptr: resolve("axm_store_ptr"),
            store_addr: resolve("axm_store_addr"),
            copy_ptr: resolve("axm_copy_ptr"),
            read: resolve("axm_read"),
            write: resolve("axm_write"),
            direct_write: resolve("axm_direct_write"),
        }
    }

    pub fn run(&self) -> HookSites<'tcx> {
        let mut sites = HookSites::new();

        for (bb_idx, bb_data) in self.body.basic_blocks.iter_enumerated() {
            sites.next_site(bb_idx);

            if bb_idx == START_BLOCK {
                let extern_abi = self.has_extern_abi() as usize;
                sites.push(Self::hooksite_consts(
                    self.fn_entry,
                    vec![self.body.arg_count, extern_abi],
                    self.body.span,
                ));
            }

            for (position, stmt) in bb_data.statements.iter().enumerate() {
                sites.at(position);
                self.classify_statement(stmt, &mut sites);
            }
            
            let terminator = bb_data.terminator();
            sites.at(bb_data.statements.len());
            self.classify_terminator(terminator, &mut sites);

            if let TerminatorKind::Return = terminator.kind {
                sites.at(bb_data.statements.len());
                sites.push(self.hooksite_id(self.fn_exit, vec![], None, terminator.source_info.span));
            }
        }

        self.drop_unobservable_assignments(&mut sites);
        sites
    }

    /// Drops the `direct_write` and `load` hooks of assignments to a local
    /// that no other hook of the body refers to: one never borrowed, never
    /// used as or converted to a pointer, never a call's destination. Such a
    /// local never gets a root or a tag, so the write through its root that
    /// these hooks perform invalidates nothing, and the origin they record
    /// is only read when the local is used as a pointer. Most assignments
    /// are of such locals, and their hooks dominated the run time
    /// (discipline_repair issue_4, 4.6).
    ///
    /// Kept: the hooks binding a call's arguments (they count the bound
    /// arguments, `Frames::current`), pointer-typed locals, and the return
    /// place, whose origin a caller's `call_ret` reads.
    fn drop_unobservable_assignments(&self, sites: &mut HookSites<'tcx>) {
        let is_assignment = |site: &HookSite| {
            site.hook_fn() == self.direct_write || site.hook_fn() == self.load
        };

        let mut observed = DenseBitSet::new_empty(self.body.local_decls.len() + *sites.num_reserved());
        for site in sites.iter().filter(|site| !is_assignment(site)) {
            for local in site.body_locals() {
                observed.insert(local);
            }
        }

        sites.retain(|site| {
            if !is_assignment(site) || site.binds_arg() {
                return true;
            }
            let Some(local) = site.body_locals().next() else { return true };
            local == RETURN_PLACE
                || observed.contains(local)
                || Self::is_ptr_like(self.body.local_decls[local].ty)
        });
    }

    /// `fn_entry` must run exactly once per call, so the start block must not
    /// be the target of any edge (e.g. a loop back-edge). If it is, move its
    /// contents to a new block and make the start block a plain `goto`.
    fn isolate_start_block(body: &mut Body<'tcx>) {
        if body.basic_blocks.predecessors()[START_BLOCK].is_empty() {
            return;
        }

        let start = body.basic_blocks[START_BLOCK].terminator().source_info;
        let blocks = body.basic_blocks_mut();
        let moved = blocks.push(blocks[START_BLOCK].clone());

        for bb_data in blocks.iter_mut() {
            bb_data.terminator_mut().successors_mut(|target| {
                if *target == START_BLOCK {
                    *target = moved;
                }
            });
        }

        blocks[START_BLOCK] = BasicBlockData::new(
            Some(Terminator { source_info: start, kind: TerminatorKind::Goto { target: moved } }),
            false,
        );
    }

    fn classify_terminator(&self, terminator: &Terminator<'tcx>, sites: &mut HookSites<'tcx>) {
        let span = terminator.source_info.span;

        match &terminator.kind {
            TerminatorKind::Call { func, args, destination, .. } => {
                let callee = self.callee_kind(func);
                sites.push(Self::hooksite_consts(self.call_begin, vec![args.len(), callee], span));

                args
                    .iter()
                    .enumerate()
                    .for_each(|(i, arg)| {
                        self.classify(
                            &Place::from(Local::from_usize(i + 1)), 
                            &Rvalue::Use(arg.node.clone()), 
                            Some(func),
                            span,
                            sites,
                        )
                    });

                // TODO: We currently cannot handle indirect destinations and assume there is no projection
                assert!(!destination.is_indirect());

                sites.after_terminator();
                sites.push(
                    self.hooksite_id(self.call_ret, vec![destination.local], None, terminator.source_info.span)
                );
            },
            _ => { }
        }
    }

    fn classify_statement(&self, stmt: &Statement<'tcx>, sites: &mut HookSites<'tcx>) {
        let span = stmt.source_info.span;
        
        match &stmt.kind {
            StatementKind::Assign(assign) => {
                let (place, rvalue) = &**assign;
                self.classify(place, rvalue, None, span, sites)
            },
            _ => { }
        }
    }

    fn classify(
        &self,
        place: &Place<'tcx>,
        rvalue: &Rvalue<'tcx>,
        func: Option<&Operand<'tcx>>,
        span: Span,
        sites: &mut HookSites<'tcx>,
    ) {
        let local_decls = &self.body.local_decls;
        // What an assignment writes: a place of this body, or, when binding a
        // call's argument, the callee's parameter, whose memory is not known here.
        let written = if func.is_some() { RangeArg::Unbounded } else { RangeArg::Place(*place) };

        // *p = x
        if place.is_indirect() {
            match rvalue {
                // *p = *q
                Rvalue::Use(Operand::Copy(src) | Operand::Move(src)) if src.is_indirect() => {
                    sites.push(self.hooksite_id(self.read, vec![src.local], func, span).with_range(RangeArg::Place(*src)));
                }
                Rvalue::BinaryOp(_, operands) => {
                    let (lhs, rhs) = &**operands;
                    self.indirect_reads(&[lhs, rhs], func, span, sites);
                }
                _ => {}
            }

            sites.push(
                self.hooksite_id(self.write, vec![place.local], func, span)
                    .with_range(RangeArg::Place(*place)),
            );
            self.store_in_memory(place, rvalue, func, span, sites);
            return;
        }

        // x.f = p, a[i] = p: a pointer stored in a part of a local, which is
        // memory like any other (issue 4, F3).
        if !place.projection.is_empty() && self.stores_ptr(rvalue) {
            if let Some(src) = Self::ptr_source(rvalue).filter(|src| src.is_indirect()) {
                sites.push(self.hooksite_id(self.read, vec![src.local], func, span).with_range(RangeArg::Place(src)));
            }
            sites.push(
                self.hooksite_id(self.direct_write, vec![place.local], func, span)
                    .with_range(written),
            );
            self.store_in_memory(place, rvalue, func, span, sites);
            return;
        }

        // p = *q, p = (*q).f, p = x.f: a pointer read from memory.
        if let Some(src) = Self::ptr_source(rvalue)
            .filter(|src| !src.projection.is_empty() && self.is_ptr_value(rvalue, *src))
        {
            if src.is_indirect() {
                sites.push(self.hooksite_id(self.read, vec![src.local], None, span).with_range(RangeArg::Place(src)));
            }
            sites.push(
                self.hooksite_id(self.load_ptr, vec![place.local], func, span)
                    .with_range(written)
                    .with_range(RangeArg::Place(src)),
            );
            return;
        }

        match rvalue {
            // p = &raw const x, p = &raw mut x, p = &x, p = &mut x
            Rvalue::RawPtr(_, referent) | Rvalue::Ref(_, _, referent) => {
                sites.push(self.borrow(place.local, referent, func, span))
            }

            // x = *p
            Rvalue::Use(Operand::Copy(src) | Operand::Move(src)) if src.is_indirect() => {
                sites.push(self.hooksite_id(self.read, vec![src.local], None, span).with_range(RangeArg::Place(*src)));
                sites.push(self.hooksite_id(self.load, vec![place.local], func, span).with_range(written));
            }

            // p = q
            Rvalue::Use(Operand::Copy(src) | Operand::Move(src)) |
            Rvalue::CopyForDeref(src)
                if Self::is_ptr_like(src.ty(local_decls, self.tcx).ty) =>
            {
                sites.push(self.hooksite_id(self.ptr_copy, vec![place.local, src.local], func, span))
            }
            
            // p = a as *mut T, p = transmute(a): a pointer made from an
            // integer, whose origin the analysis cannot know.
            Rvalue::Cast(_, Operand::Copy(src) | Operand::Move(src), ty)
                if Self::is_ptr_like(*ty) && src.ty(local_decls, self.tcx).ty.is_integral() =>
            {
                if src.is_indirect() {
                    sites.push(self.hooksite_id(self.read, vec![src.local], None, span).with_range(RangeArg::Place(*src)));
                }
                sites.push(self.hooksite_id(self.from_int, vec![place.local], func, span).with_range(written));
            }

            Rvalue::Cast(_, Operand::Copy(src) | Operand::Move(src), ty)
                if Self::is_ptr_like(*ty) =>
            {
                sites.push(self.hooksite_id(self.ptr_copy, vec![place.local, src.local], func, span))
            }

            // p = q.offset(i), x = a + b, b = p < q, ...
            Rvalue::BinaryOp(op, operands) => {
                let (lhs, rhs) = &**operands;
                self.indirect_reads(&[lhs, rhs], None, span, sites);
                match intrinsic_effect(*op) {
                    IntrinsicEffect::DerivesPtr => {
                        let src = Self::operand_local(lhs).unwrap_or(place.local);
                        sites.push(self.hooksite_id(self.ptr_copy, vec![place.local, src], func, span));
                    }
                    IntrinsicEffect::Scalar => {
                        sites.push(
                            self.hooksite_id(self.direct_write, vec![place.local], func, span)
                                .with_range(written),
                        );
                    }
                }
            }

            // p = "Hello, World!"
            Rvalue::Use(Operand::Constant(constant))
                if Self::is_ptr_like(constant.const_.ty()) =>
            {
                let local = self.alloc_reserved_local(sites);
                sites.push(
                    self.hooksite_id(self.addr_of, vec![place.local, local], func, span)
                        .with_range(RangeArg::Unbounded),
                )
            }

            // x = 1, x.f = 1
            _ => {
                sites.push(
                    self.hooksite_id(self.direct_write, vec![place.local], func, span)
                        .with_range(written),
                )
            }
        }
    }

    /// The place an assignment copies a value from, possibly through a cast.
    fn ptr_source(rvalue: &Rvalue<'tcx>) -> Option<Place<'tcx>> {
        match rvalue {
            Rvalue::Use(Operand::Copy(src) | Operand::Move(src))
            | Rvalue::CopyForDeref(src)
            | Rvalue::Cast(_, Operand::Copy(src) | Operand::Move(src), _) => Some(*src),
            _ => None,
        }
    }

    /// Whether `rvalue`, copied from `src`, is a pointer value: both the
    /// source and the result are pointers (not an integer cast to one).
    fn is_ptr_value(&self, rvalue: &Rvalue<'tcx>, src: Place<'tcx>) -> bool {
        Self::is_ptr_like(src.ty(&self.body.local_decls, self.tcx).ty)
            && Self::is_ptr_like(rvalue.ty(&self.body.local_decls, self.tcx))
    }

    /// Whether `rvalue` is a pointer value with a lineage worth storing: a
    /// copy of a pointer, or a borrow.
    fn stores_ptr(&self, rvalue: &Rvalue<'tcx>) -> bool {
        match rvalue {
            Rvalue::RawPtr(..) | Rvalue::Ref(..) => true,
            _ => Self::ptr_source(rvalue).is_some_and(|src| self.is_ptr_value(rvalue, src)),
        }
    }

    /// The hooks recording a pointer stored at `place`, after the write
    /// hook of the assignment: `store_ptr` of a local, `copy_ptr` from other
    /// memory, or a borrow derived into a reserved local and stored
    /// (`store_addr`). Each passes the stored pointer's bytes, or the
    /// referent, so the runtime knows the pointer value it stored.
    fn store_in_memory(
        &self,
        place: &Place<'tcx>,
        rvalue: &Rvalue<'tcx>,
        func: Option<&Operand<'tcx>>,
        span: Span,
        sites: &mut HookSites<'tcx>,
    ) {
        if func.is_some() || !self.stores_ptr(rvalue) {
            return;
        }
        let at = RangeArg::Place(*place);
        match rvalue {
            Rvalue::RawPtr(_, referent) | Rvalue::Ref(_, _, referent) => {
                let temp = self.alloc_reserved_local(sites);
                sites.push(self.borrow(temp, referent, None, span));
                sites.push(
                    self.hooksite_id(self.store_addr, vec![temp], None, span)
                        .with_range(at)
                        .with_range(RangeArg::Place(*referent)),
                );
            }
            _ => {
                let src = Self::ptr_source(rvalue).unwrap();
                if src.projection.is_empty() {
                    sites.push(
                        self.hooksite_id(self.store_ptr, vec![src.local], None, span)
                            .with_range(at)
                            .with_range(RangeArg::Place(src)),
                    );
                } else {
                    sites.push(
                        Self::hooksite_ranges(self.copy_ptr, span)
                            .with_range(at)
                            .with_range(RangeArg::Place(src)),
                    );
                }
            }
        }
    }

    /// The hook of `p = &referent`. A borrow covers the part of its object
    /// that the borrow checker tells apart: a field narrows it, while an
    /// index does not (`&mut a[0]` and `&mut a[1]` conflict), so the extent
    /// is the place cut after its last field. Without a field, a borrow of a
    /// local covers the whole local, and one through a pointer (`&*q`,
    /// `&(*q)[i]`) the extent of the pointer's tag. A borrow of a whole
    /// pointer local (`&raw mut p`) uses `addr_of_ptr`, so that pointers
    /// stored or loaded through it are the local's.
    fn borrow(&self, dst: Local, referent: &Place<'tcx>, func: Option<&Operand<'tcx>>, span: Span) -> HookSite<'tcx> {
        let field = referent.projection.iter().rposition(|elem| matches!(elem, ProjectionElem::Field(..)));
        let extent = field.map(|i| Place {
            local: referent.local,
            projection: self.tcx.mk_place_elems(&referent.projection[..=i]),
        });

        match (Self::place_deref(referent), extent) {
            (true, None) => self.hooksite_id(self.ptr_copy, vec![dst, referent.local], func, span),
            (true, Some(extent)) => self
                .hooksite_id(self.field_of, vec![dst, referent.local], func, span)
                .with_range(RangeArg::Place(extent)),
            (false, Some(extent)) => self
                .hooksite_id(self.addr_of, vec![dst, referent.local], func, span)
                .with_range(RangeArg::Place(extent)),
            (false, None) => {
                let whole_ptr = referent.projection.is_empty()
                    && Self::is_ptr_like(self.body.local_decls[referent.local].ty);
                let hook_fn = if whole_ptr { self.addr_of_ptr } else { self.addr_of };
                self.hooksite_id(hook_fn, vec![dst, referent.local], func, span)
                    .with_range(RangeArg::Place(Place::from(referent.local)))
            }
        }
    }

    fn alloc_reserved_local(&self, sites: &mut HookSites<'tcx>) -> Local {
        let reserved = sites.num_reserved();
        let idx = self.body.local_decls.len() + *reserved;
        *reserved += 1;
        Local::from_usize(idx)
    }

    fn indirect_reads(&self, operands: &[&Operand<'tcx>], func: Option<&Operand<'tcx>>, span: Span, sites: &mut HookSites<'tcx>) {
        operands
            .iter()
            .for_each(|op| match op {
                Operand::Copy(p) | Operand::Move(p) if p.is_indirect() => {
                    sites.push(self.hooksite_id(self.read, vec![p.local], func, span).with_range(RangeArg::Place(*p)))
                },
                _ => { }
            })
    }

    /// Whether the function being rewritten has a non-Rust ABI. Its
    /// parameters are then expected to come from uninstrumented (C) callers.
    fn has_extern_abi(&self) -> bool {
        let def = self.body.source.def_id();
        matches!(self.tcx.def_kind(def), DefKind::Fn | DefKind::AssocFn)
            && self.tcx.fn_sig(def).skip_binder().abi() != ExternAbi::Rust
    }

    fn callee_kind(&self, func: &Operand<'tcx>) -> usize {
        let tcx = self.tcx;
        let ty::FnDef(def, args) = *func.ty(&self.body.local_decls, tcx).kind() else {
            return callee::INDIRECT;
        };

        if tcx.is_foreign_item(def) {
            return callee::FOREIGN;
        }

        let typing_env = ty::TypingEnv::post_analysis(tcx, self.body.source.def_id());
        match ty::Instance::try_resolve(tcx, typing_env, def, args) {
            Ok(Some(instance)) => match instance.def {
                ty::InstanceKind::Item(def) if def.is_local() || is_instrumented(tcx, def) => {
                    callee::INSTRUMENTED
                }
                ty::InstanceKind::Virtual(..) => callee::INDIRECT,
                _ => callee::UNINSTRUMENTED,
            },
            _ => callee::INDIRECT,
        }
    }

    /// A hook whose arguments are only ranges, added with `with_range`.
    fn hooksite_ranges(hook_fn: DefId, span: Span) -> HookSite<'tcx> {
        HookSite::new(hook_fn, ArgsKind::Consts(Vec::new()), span, false)
    }

    fn hooksite_consts(hook_fn: DefId, values: Vec<usize>, span: Span) -> HookSite<'tcx> {
        HookSite::new(hook_fn, ArgsKind::Consts(values), span, false)
    }

    fn hooksite_id(&self, hook_fn: DefId, args: Vec<Local>, mut func: Option<&Operand<'tcx>>, span: Span) -> HookSite<'tcx> {
        let binds_arg = func.is_some();
        let args = args.into_iter().map(|arg| {
            NamedLocal::new(self.tcx, self.body, arg, &mut func)
        }).collect();

        HookSite::new(hook_fn, ArgsKind::Identity(args), span, binds_arg)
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

    /// Whether a borrowed place is reached through the pointer in its local
    /// (`*q`, `(*q).f`, `(*q)[i]`): the borrow then derives from that
    /// pointer's tag, not from the local's own storage.
    fn place_deref(referent: &Place) -> bool {
        referent.projection.first() == Some(&ProjectionElem::Deref)
    }
}
