use super::hook_sites::{HookSites, HookSite, ArgsKind, HookArg, Pos, RangeArg};
use super::named_local::NamedLocal;
use super::extern_model::{self, Effect};
use super::extern_rewriter::{intrinsic_effect, instrument_def, IntrinsicEffect};
use super::path::{PathBuilder, NO_DEREF};
use rustc_abi::{ExternAbi, FieldIdx, VariantIdx};
use rustc_hir::def::DefKind;
use rustc_index::bit_set::DenseBitSet;
use rustc_index::IndexVec;
use rustc_middle::mir::{
    AggregateKind, BasicBlockData, Body, CastKind, Operand, Rvalue, Statement, StatementKind, ProjectionElem,
    Place, PlaceElem, Terminator, TerminatorKind, Local, RETURN_PLACE, START_BLOCK,
};
use std::collections::HashSet;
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

const MAX_LEAVES: usize = 64;

// One step below a place (into a field or enum variant)
#[derive(Clone, Copy)]
enum Step<'tcx> {
    Variant(u32),
    Field(u32, Ty<'tcx>),
}

// A pointer-typed leaf inside a struct/tuple
#[derive(Clone)]
struct Leaf<'tcx> {
    path: PathBuilder,
    steps: Vec<Step<'tcx>>,
}

impl<'tcx> Leaf<'tcx> {
    fn empty() -> Self {
        Self { path: PathBuilder::EMPTY, steps: Vec::new() }
    }

    fn with_field(&self, idx: u32, ty: Ty<'tcx>) -> Self {
        let mut next = self.clone();
        next.path.push(idx);
        next.steps.push(Step::Field(idx, ty));
        next
    }
}

// An MIR place, lowered to what the runtime tracks
#[derive(Clone, Copy)]
struct PlaceKey<'tcx> {
    local: Local,
    slot: PathBuilder,
    deref: Option<PathBuilder>,
    ty: Ty<'tcx>,
    place: Place<'tcx>,
}

impl<'tcx> PlaceKey<'tcx> {
    fn bare(local: Local, ty: Ty<'tcx>) -> Self {
        Self { local, slot: PathBuilder::EMPTY, deref: None, ty, place: Place::from(local) }
    }

    fn extend(self, tcx: TyCtxt<'tcx>, steps: &[Step<'tcx>]) -> Self {
        let mut out = self;
        let mut elems: Vec<PlaceElem<'tcx>> = Vec::new();
        for step in steps {
            let target = out.deref.as_mut().unwrap_or(&mut out.slot);
            match *step {
                Step::Variant(v) => {
                    target.push_variant(v);
                    elems.push(PlaceElem::Downcast(None, VariantIdx::from_u32(v)));
                }
                Step::Field(idx, ty) => {
                    target.push(idx);
                    elems.push(PlaceElem::Field(FieldIdx::from_u32(idx), ty));
                    out.ty = ty;
                }
            }
        }
        out.place = out.place.project_deeper(&elems, tcx);
        out
    }

    fn at(self, tcx: TyCtxt<'tcx>, leaf: &Leaf<'tcx>) -> Self {
        self.extend(tcx, &leaf.steps)
    }
}

pub struct OffsetRewriter<'tcx, 'a> {
    tcx: TyCtxt<'tcx>,
    body: &'a mut Body<'tcx>,
    call_begin: DefId,
    call_ret: DefId,
    fn_entry: DefId,
    fn_exit: DefId,
    addr_of: DefId,
    ptr_copy: DefId,
    slot_copy: DefId,
    store_ptr: DefId,
    spill_ptr: DefId,
    load_ptr: DefId,
    heap_copy: DefId,
    fresh_ptr: DefId,
    foreign_ret: DefId,
    extern_access: DefId,
    extern_free: DefId,
    fresh_ptr_ptr: DefId,
    mem_copy: DefId,
    address_taken: HashSet<Local>,
    load: DefId,
    from_int: DefId,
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
        let address_taken = Self::address_taken_locals(body);

        Self {
            tcx,
            body,
            call_begin: resolve("axm_call_begin"),
            call_ret: resolve("axm_call_ret"),
            fn_entry: resolve("axm_fn_entry"),
            fn_exit: resolve("axm_fn_exit"),
            addr_of: resolve("axm_addr_of"),
            ptr_copy: resolve("axm_ptr_copy"),
            slot_copy: resolve("axm_slot_copy"),
            store_ptr: resolve("axm_store_ptr"),
            spill_ptr: resolve("axm_spill_ptr"),
            load_ptr: resolve("axm_load_ptr"),
            heap_copy: resolve("axm_heap_copy"),
            fresh_ptr: resolve("axm_fresh_ptr"),
            foreign_ret: resolve("axm_foreign_ret"),
            extern_access: resolve("axm_extern_access"),
            extern_free: resolve("axm_extern_free"),
            fresh_ptr_ptr: resolve("axm_fresh_ptr_ptr"),
            mem_copy: resolve("axm_mem_copy"),
            address_taken,
            load: resolve("axm_load"),
            from_int: resolve("axm_from_int"),
            read: resolve("axm_read"),
            write: resolve("axm_write"),
            direct_write: resolve("axm_direct_write"),
        }
    }

    pub fn run(&self) -> HookSites<'tcx> {
        let mut sites = HookSites::new();

        for (bb_idx, bb_data) in self.body.basic_blocks.iter_enumerated() {
            sites.next_site(bb_idx);
            let n = bb_data.statements.len();

            if bb_idx == START_BLOCK {
                let extern_abi = self.has_extern_abi() as usize;
                sites.push(Self::hooksite_consts(
                    self.fn_entry,
                    vec![self.body.arg_count, extern_abi],
                    self.body.span,
                ));
                self.spill_params(&mut sites);
            }

            for (i, stmt) in bb_data.statements.iter().enumerate() {
                if Self::is_ub_check_temp(&bb_data.statements, i) {
                    continue;
                }
                sites.set_pos(Pos::At(i));
                self.classify_statement(stmt, &mut sites);
            }

            sites.set_pos(Pos::At(n));
            let terminator = bb_data.terminator();
            self.classify_terminator(terminator, &mut sites);

            if let TerminatorKind::Return = terminator.kind {
                sites.set_pos(Pos::At(n));
                sites.push(self.hooksite_place(self.fn_exit, &[], None, terminator.source_info.span));
            }
        }

        self.drop_unobservable_assignments(&mut sites);
        sites
    }
    
    fn is_ub_check_temp(stmts: &[Statement<'tcx>], i: usize) -> bool {
        let StatementKind::Assign(assign) = &stmts[i].kind else {
            return false;
        };
        let (dst, rvalue) = &**assign;
        let Rvalue::Cast(CastKind::PtrToPtr, _, ty) = rvalue else {
            return false;
        };
        if !dst.projection.is_empty() || !matches!(ty.kind(), ty::RawPtr(pointee, _) if pointee.is_unit()) {
            return false;
        }

        let Some(next) = stmts.get(i + 1) else {
            return false;
        };
        let StatementKind::Assign(next) = &next.kind else {
            return false;
        };
        matches!(
            &next.1,
            Rvalue::Cast(CastKind::Transmute, Operand::Copy(p) | Operand::Move(p), _)
                if p.local == dst.local && p.projection.is_empty()
        )
    }

    fn address_taken_locals(body: &Body<'tcx>) -> HashSet<Local> {
        let mut taken = HashSet::new();
        for (_, bb) in body.basic_blocks.iter_enumerated() {
            for stmt in &bb.statements {
                if let StatementKind::Assign(assign) = &stmt.kind {
                    if let Rvalue::Ref(_, _, place) | Rvalue::RawPtr(_, place) = &assign.1 {
                        if !place.is_indirect() {
                            taken.insert(place.local);
                        }
                    }
                }
            }
        }
        taken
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
    /// Kept: the hooks binding a call's arguments (the callee's parameters,
    /// whose origin `fn_entry` reads), pointer-typed locals, and the return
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
                // A known C function, replace the opaque call by its known effects
                if let Some(effects) = self.modelled_extern(func) {
                    self.modelled_call(effects, args, destination, span, sites);
                    return;
                }

                let callee = self.callee_kind(func);
                sites.push(Self::hooksite_consts(self.call_begin, vec![args.len(), callee], span));

                for (i, arg) in args.iter().enumerate() {
                    let ty = arg.node.ty(&self.body.local_decls, self.tcx);
                    let dst = PlaceKey::bare(Local::from_usize(i + 1), ty);
                    self.classify_key(&dst, &Rvalue::Use(arg.node.clone()), Some(func), span, sites);
                }


                let dst = self.place_key(destination);
                sites.set_pos(Pos::PostCall);
                sites.push(self.hooksite_place(self.call_ret, &[&dst], None, span));
                if dst.deref.is_none() {
                    self.spill(&dst, span, sites);
                }
            },
            _ => { }
        }
    }

    fn modelled_extern(&self, func: &Operand<'tcx>) -> Option<&'static [Effect]> {
        let ty::FnDef(def, _) = *func.ty(&self.body.local_decls, self.tcx).kind() else {
            return None;
        };
        if !self.tcx.is_foreign_item(def) {
            return None;
        }
        let name = self
            .tcx
            .codegen_fn_attrs(def)
            .link_name
            .unwrap_or_else(|| self.tcx.item_name(def));
        extern_model::lookup(name.as_str())
    }

    fn is_char_ptr(ty: Ty<'_>) -> bool {
        match *ty.kind() {
            ty::RawPtr(pointee, _) | ty::Ref(_, pointee, _) => {
                matches!(pointee.kind(), ty::Int(ty::IntTy::I8) | ty::Uint(ty::UintTy::U8))
            }
            _ => false,
        }
    }

    fn modelled_call(
        &self,
        effects: &[Effect],
        args: &[rustc_span::source_map::Spanned<Operand<'tcx>>],
        destination: &Place<'tcx>,
        span: Span,
        sites: &mut HookSites<'tcx>,
    ) {
        let arg_key = |i: usize| -> Option<PlaceKey<'tcx>> {
            let (Operand::Copy(place) | Operand::Move(place)) = &args.get(i)?.node else {
                return None;
            };
            let key = self.place_key(place);
            (key.deref.is_none() && Self::is_thin_ptr(key.ty)).then_some(key)
        };
        // (*arg): the pointee side of the pointer held in the argument's local
        let pointee = |mut key: PlaceKey<'tcx>| {
            key.deref = Some(PathBuilder::EMPTY);
            key
        };
        let access = |key: Option<PlaceKey<'tcx>>, kind: usize, sites: &mut HookSites<'tcx>| {
            if let Some(key) = key {
                sites.push(self.mixed(
                    self.extern_access,
                    vec![self.parg(&pointee(key), None), HookArg::Value(key.place), HookArg::Const(kind)],
                    span,
                ));
            }
        };

        for effect in effects {
            match *effect {
                Effect::Read(i) => access(arg_key(i), 0, sites),
                Effect::Write(i) => access(arg_key(i), 1, sites),
                Effect::Touch(i) => access(arg_key(i), 2, sites),
                Effect::VarRead(first) => {
                    for i in first..args.len() {
                        let key = arg_key(i).filter(|k| Self::is_char_ptr(k.ty));
                        access(key, 0, sites);
                    }
                }
                Effect::VarWrite(first) => {
                    for i in first..args.len() {
                        access(arg_key(i), 1, sites);
                    }
                }
                Effect::Free(i) => {
                    if let Some(key) = arg_key(i) {
                        sites.push(self.mixed(
                            self.extern_free,
                            vec![self.parg(&pointee(key), None), HookArg::Value(key.place)],
                            span,
                        ));
                    }
                }
                Effect::MemCopy { dst, src, n } => {
                    if let (Some(d), Some(s), Some(len)) = (arg_key(dst), arg_key(src), args.get(n)) {
                        sites.push(self.mixed(
                            self.mem_copy,
                            vec![HookArg::Value(d.place), HookArg::Value(s.place), HookArg::Int(len.node.clone())],
                            span,
                        ));
                    }
                }
                Effect::RetFresh | Effect::RetFrom(_) | Effect::RetFreshPtrToFresh | Effect::RetOpaque => {}
            }
        }

        // The result, once the call returned. A destination behind a pointer (never produced by
        // MIR building for calls, but legal) is just a write.
        let dst = self.place_key(destination);
        sites.set_pos(Pos::PostCall);
        if dst.deref.is_some() {
            sites.push(self.hooksite_place(self.write, &[&dst], None, span).with_range(RangeArg::Place(dst.place)));
            return;
        }
        let ret = effects
            .iter()
            .copied()
            .find(|e| matches!(e, Effect::RetFresh | Effect::RetFrom(_) | Effect::RetFreshPtrToFresh | Effect::RetOpaque))
            // a pointer result the table does not describe must not be silently treated as data
            .or_else(|| Self::is_ptr_like(dst.ty).then_some(Effect::RetOpaque));
        match ret {
            Some(Effect::RetFresh) => {
                sites.push(self.hooksite_place(self.fresh_ptr, &[&dst], None, span));
            }
            Some(Effect::RetFrom(i)) => match arg_key(i) {
                Some(src) => sites.push(self.hooksite_place(self.ptr_copy, &[&dst, &src], None, span)),
                None => sites.push(self.hooksite_place(self.foreign_ret, &[&dst], None, span)),
            },
            Some(Effect::RetFreshPtrToFresh) => {
                // tbl = f(); both `tbl` and the pointer stored at `*tbl` point to fresh allocations
                let inner = match *dst.ty.kind() {
                    ty::RawPtr(p, _) | ty::Ref(_, p, _) if Self::is_thin_ptr(p) => {
                        Some(dst.place.project_deeper(&[PlaceElem::Deref], self.tcx))
                    }
                    _ => None,
                };
                match inner {
                    Some(inner) if Self::is_thin_ptr(dst.ty) => sites.push(self.mixed(
                        self.fresh_ptr_ptr,
                        vec![self.parg(&dst, None), HookArg::Value(dst.place), HookArg::Value(inner)],
                        span,
                    )),
                    _ => sites.push(self.hooksite_place(self.fresh_ptr, &[&dst], None, span)),
                }
            }
            Some(_) => {
                sites.push(self.hooksite_place(self.foreign_ret, &[&dst], None, span));
            }
            None => {
                sites.push(self.hooksite_place(self.direct_write, &[&dst], None, span));
            }
        }
        self.spill(&dst, span, sites);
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

    fn place_key(&self, place: &Place<'tcx>) -> PlaceKey<'tcx> {
        let tcx = self.tcx;
        let decls = &self.body.local_decls;

        let mut slot = PathBuilder::EMPTY;
        let mut deref: Option<PathBuilder> = None;

        for (base, elem) in place.iter_projections() {
            match elem {
                ProjectionElem::Deref => {
                    if deref.is_none() {
                        deref = Some(PathBuilder::EMPTY);
                    } else if let Some(d) = deref.as_mut() {
                        // A second deref cannot occur after Derefer
                        d.saturate();
                    }
                }
                ProjectionElem::Field(idx, _) => {
                    let cur = deref.as_mut().unwrap_or(&mut slot);
                    if Self::is_union(base.ty(decls, tcx).ty) {
                        // Union fields share storage.
                        cur.saturate();
                    } else {
                        cur.push(idx.as_u32());
                    }
                }
                ProjectionElem::Downcast(_, variant) => {
                    deref.as_mut().unwrap_or(&mut slot).push_variant(variant.as_u32());
                }
                _ => deref.as_mut().unwrap_or(&mut slot).saturate(),
            }
        }

        PlaceKey { local: place.local, slot, deref, ty: place.ty(decls, tcx).ty, place: *place }
    }

    fn is_union(ty: Ty<'_>) -> bool {
        matches!(ty.kind(), ty::Adt(def, _) if def.is_union())
    }

    fn is_thin_ptr(ty: Ty<'_>) -> bool {
        match *ty.kind() {
            ty::RawPtr(pointee, _) | ty::Ref(_, pointee, _) => {
                !matches!(pointee.kind(), ty::Slice(_) | ty::Str | ty::Dynamic(..))
            }
            _ => false,
        }
    }

    fn may_hold_pointers(&self, ty: Ty<'tcx>, depth: u32) -> bool {
        if depth > 6 {
            return true;
        }
        match *ty.kind() {
            ty::RawPtr(..) | ty::Ref(..) => true,
            ty::Bool | ty::Char | ty::Int(_) | ty::Uint(_) | ty::Float(_) | ty::Str | ty::Never => false,
            ty::Array(..) | ty::Slice(_) => false,
            ty::Adt(def, args) => def
                .all_fields()
                .any(|f| self.may_hold_pointers(f.ty(self.tcx, args), depth + 1)),
            ty::Tuple(tys) => tys.iter().any(|t| self.may_hold_pointers(t, depth + 1)),
            _ => true,
        }
    }

    fn thin_ptr_leaves(&self, ty: Ty<'tcx>) -> Vec<Leaf<'tcx>> {
        let mut out = Vec::new();
        self.collect_leaves(ty, Leaf::empty(), &mut out);
        out.sort_by_key(|l| l.path.pack());
        out.dedup_by_key(|l| l.path.pack());
        out
    }

    fn collect_leaves(&self, ty: Ty<'tcx>, base: Leaf<'tcx>, out: &mut Vec<Leaf<'tcx>>) {
        if out.len() >= MAX_LEAVES || base.path.is_saturated() {
            return;
        }

        match *ty.kind() {
            ty::RawPtr(..) | ty::Ref(..) => {
                if Self::is_thin_ptr(ty) {
                    out.push(base);
                }
            }
            ty::Adt(def, args) if def.is_struct() => {
                for (i, field) in def.non_enum_variant().fields.iter_enumerated() {
                    self.collect_leaves(field.ty(self.tcx, args), base.with_field(i.as_u32(), field.ty(self.tcx, args)), out);
                }
            }
            ty::Tuple(tys) => {
                for (i, ty) in tys.iter().enumerate() {
                    self.collect_leaves(ty, base.with_field(i as u32, ty), out);
                }
            }
            _ => {}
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
        let dst = self.place_key(place);
        self.classify_key(&dst, rvalue, func, span, sites);
        if dst.deref.is_none() {
            self.spill(&dst, span, sites);
        }
    }

    fn classify_key(
        &self,
        dst: &PlaceKey<'tcx>,
        rvalue: &Rvalue<'tcx>,
        func: Option<&Operand<'tcx>>,
        span: Span,
        sites: &mut HookSites<'tcx>,
    ) {
        // Reads the rvalue performs through pointers happen before the store.
        self.rvalue_reads(rvalue, span, sites);

        // *p = x, (*p).f = x
        if dst.deref.is_some() {
            sites.push(self.hooksite_place(self.write, &[dst], None, span).with_range(RangeArg::Place(dst.place)));
            self.memory_store(dst, rvalue, span, sites);
            return;
        }

        self.assign_rvalue(dst, rvalue, func, span, sites);
    }

    // Emits the hooks for storing rvalue into the place dst
    fn assign_rvalue(
        &self,
        dst: &PlaceKey<'tcx>,
        rvalue: &Rvalue<'tcx>,
        func: Option<&Operand<'tcx>>,
        span: Span,
        sites: &mut HookSites<'tcx>,
    ) {
        match rvalue {
            // p = &x, p = &mut x, p = &raw const x, p = &(*q).f
            Rvalue::RawPtr(_, referent) | Rvalue::Ref(_, _, referent) => {
                let src = self.place_key(referent);
                sites.push(
                    self.hooksite_place(self.addr_of, &[dst, &src], func, span)
                        .with_range(self.extent_range(referent)),
                );
            }

            // x = y, p = q, p = s.f, t = s (struct), tmp = CopyForDeref(s.f)
            Rvalue::Use(Operand::Copy(src) | Operand::Move(src)) | Rvalue::CopyForDeref(src) => {
                let src = self.place_key(src);
                self.copy_into(dst, &src, func, span, sites);
            }

            // p = a as *mut T, p = transmute(a): a pointer made from an
            // integer, whose origin the analysis cannot know.
            Rvalue::Cast(_, Operand::Copy(src) | Operand::Move(src), ty)
                if Self::is_ptr_like(*ty) && src.ty(&self.body.local_decls, self.tcx).ty.is_integral() =>
            {
                sites.push(self.hooksite_place(self.from_int, &[dst], func, span));
            }

            // p = q as *mut T
            Rvalue::Cast(_, Operand::Copy(src) | Operand::Move(src), ty)
                if Self::is_ptr_like(*ty) =>
            {
                let src = self.place_key(src);
                if src.deref.is_some() {
                    self.load_from_memory(dst, &src, func, span, sites);
                } else {
                    sites.push(self.hooksite_place(self.ptr_copy, &[dst, &src], func, span));
                }
            }

            // p = q.offset(i), x = a + b, b = p < q, ...
            Rvalue::BinaryOp(op, operands) => {
                match intrinsic_effect(*op) {
                    IntrinsicEffect::DerivesPtr => {
                        let (lhs, _) = &**operands;
                        match lhs {
                            Operand::Copy(p) | Operand::Move(p) => {
                                let src = self.place_key(p);
                                if src.deref.is_some() {
                                    self.load_from_memory(dst, &src, func, span, sites);
                                } else {
                                    sites.push(self.hooksite_place(self.ptr_copy, &[dst, &src], func, span));
                                }
                            }
                            Operand::Constant(_) => {
                                sites.push(self.hooksite_place(self.ptr_copy, &[dst, dst], func, span));
                            }
                        }
                    }
                    IntrinsicEffect::Scalar => {
                        sites.push(self.hooksite_place(self.direct_write, &[dst], func, span));
                    }
                }
            }

            // p = "Hello, World!"
            Rvalue::Use(Operand::Constant(constant))
                if Self::is_ptr_like(constant.const_.ty()) =>
            {
                let local = self.alloc_reserved_local(sites);
                let bare = PlaceKey::bare(local, constant.const_.ty());
                sites.push(
                    self.hooksite_place(self.addr_of, &[dst, &bare], func, span)
                        .with_range(RangeArg::Unbounded),
                )
            }

            // s = S { p: &mut x, n: 1 }, o = Some(p), t = (p, q), closure captures
            Rvalue::Aggregate(kind, operands) => {
                self.aggregate(dst, kind, operands, func, span, sites);
            }

            // x = 1, x.f = 1
            _ => {
                sites.push(self.hooksite_place(self.direct_write, &[dst], func, span))
            }
        }
    }

    fn copy_into(
        &self,
        dst: &PlaceKey<'tcx>,
        src: &PlaceKey<'tcx>,
        func: Option<&Operand<'tcx>>,
        span: Span,
        sites: &mut HookSites<'tcx>,
    ) {
        // x = (*q).f: the value comes from memory.
        // (The `read` of q was already emitted by `rvalue_reads`.)
        if src.deref.is_some() {
            self.load_from_memory(dst, src, func, span, sites);
            return;
        }

        // p = q, p = s.f
        if Self::is_ptr_like(src.ty) {
            sites.push(self.hooksite_place(self.ptr_copy, &[dst, src], func, span));
            return;
        }

        // t = s (overwrite t then carry over every tracked slot below s)
        sites.push(self.hooksite_place(self.direct_write, &[dst], func, span));
        if self.may_hold_pointers(src.ty, 0) {
            sites.push(self.hooksite_place(self.slot_copy, &[dst, src], func, span));
        }
    }

    // dst = *p (or (*p).f)
    fn load_from_memory(
        &self,
        dst: &PlaceKey<'tcx>,
        src: &PlaceKey<'tcx>,
        func: Option<&Operand<'tcx>>,
        span: Span,
        sites: &mut HookSites<'tcx>,
    ) {
        if Self::is_thin_ptr(src.ty) {
            sites.push(
                self.mixed(
                    self.load_ptr,
                    vec![self.parg(dst, func), HookArg::Addr(src.place), HookArg::Value(src.place)],
                    span,
                )
                .binding(func.is_some()),
            );
            return;
        }

        let leaves = self.thin_ptr_leaves(src.ty);
        if leaves.is_empty() {
            sites.push(self.hooksite_place(self.load, &[dst], func, span));
            return;
        }
        // t = *p for a struct holding pointers: overwrite t, then load every pointer field.
        sites.push(self.hooksite_place(self.direct_write, &[dst], func, span));
        for leaf in &leaves {
            let (d, s) = (dst.at(self.tcx, leaf), src.at(self.tcx, leaf));
            sites.push(self.mixed(
                self.load_ptr,
                vec![self.parg(&d, None), HookArg::Addr(s.place), HookArg::Value(s.place)],
                span,
            ));
        }
    }

    // (*p).f = rvalue
    fn memory_store(
        &self,
        dst: &PlaceKey<'tcx>,
        rvalue: &Rvalue<'tcx>,
        span: Span,
        sites: &mut HookSites<'tcx>,
    ) {
        match rvalue {
            Rvalue::Use(Operand::Copy(src) | Operand::Move(src)) | Rvalue::CopyForDeref(src) => {
                let src = self.place_key(src);
                self.store_value(dst, &src, span, sites);
            }
            Rvalue::Cast(_, Operand::Copy(src) | Operand::Move(src), ty) if Self::is_ptr_like(*ty) => {
                let src = self.place_key(src);
                self.store_value(dst, &src, span, sites);
            }
            // (*p).opt = Some(q), (*p) = S { q, .. }: store each pointer operand to its field's address.
            Rvalue::Aggregate(kind, operands) => {
                let Some(variant) = self.field_aggregate(kind) else {
                    return;
                };
                for (idx, op) in operands.iter_enumerated() {
                    let (Operand::Copy(src) | Operand::Move(src)) = op else {
                        continue;
                    };
                    let src = self.place_key(src);
                    if src.deref.is_some() || !Self::is_thin_ptr(src.ty) {
                        continue;
                    }
                    let field = dst.extend(self.tcx, &Self::field_steps(variant, idx.as_u32(), src.ty));
                    sites.push(self.mixed(
                        self.store_ptr,
                        vec![HookArg::Addr(field.place), HookArg::Value(src.place), self.parg(&src, None)],
                        span,
                    ));
                }
            }
            _ => {}
        }
    }

    fn store_value(&self, dst: &PlaceKey<'tcx>, src: &PlaceKey<'tcx>, span: Span, sites: &mut HookSites<'tcx>) {
        let from_memory = src.deref.is_some();
        let leaves = if Self::is_thin_ptr(src.ty) { vec![Leaf::empty()] } else { self.thin_ptr_leaves(src.ty) };
        for leaf in &leaves {
            let (d, s) = (dst.at(self.tcx, leaf), src.at(self.tcx, leaf));
            let args = if from_memory {
                // *q = *p: the pointer moves from one memory location to another
                (self.heap_copy, vec![HookArg::Addr(d.place), HookArg::Addr(s.place), HookArg::Value(s.place)])
            } else {
                // *q = p: a tracked local pointer is stored to memory
                (self.store_ptr, vec![HookArg::Addr(d.place), HookArg::Value(s.place), self.parg(&s, None)])
            };
            sites.push(self.mixed(args.0, args.1, span));
        }
    }

    // After dst was assigned, mirror its pointer leaves into the heap shadow if the local's address is taken.
    // `spill_ptr` also tells the runtime the address is the local's, so that a pointer stored there
    // through memory becomes the local's (discipline_repair issue_5, changes.md 15).
    fn spill(&self, dst: &PlaceKey<'tcx>, span: Span, sites: &mut HookSites<'tcx>) {
        if dst.deref.is_some() || !self.address_taken.contains(&dst.local) {
            return;
        }
        for leaf in &self.thin_ptr_leaves(dst.ty) {
            let k = dst.at(self.tcx, leaf);
            sites.push_after(self.mixed(
                self.spill_ptr,
                vec![HookArg::Addr(k.place), HookArg::Value(k.place), self.parg(&k, None)],
                span,
            ));
        }
    }

    // Parameters whose address is taken are spilled once, on entry
    fn spill_params(&self, sites: &mut HookSites<'tcx>) {
        for i in 1..=self.body.arg_count {
            let local = Local::from_usize(i);
            if !self.address_taken.contains(&local) {
                continue;
            }
            let key = PlaceKey::bare(local, self.body.local_decls[local].ty);
            for leaf in &self.thin_ptr_leaves(key.ty) {
                let k = key.at(self.tcx, leaf);
                sites.push(self.mixed(
                    self.spill_ptr,
                    vec![HookArg::Addr(k.place), HookArg::Value(k.place), self.parg(&k, None)],
                    self.body.span,
                ));
            }
        }
    }

    fn field_aggregate(&self, kind: &AggregateKind<'tcx>) -> Option<Option<u32>> {
        match kind {
            AggregateKind::Tuple | AggregateKind::Closure(..) => Some(None),
            AggregateKind::Adt(def_id, variant, ..) => {
                let def = self.tcx.adt_def(*def_id);
                if def.is_struct() {
                    Some(None)
                } else if def.is_enum() {
                    Some(Some(variant.as_u32()))
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    fn field_steps(variant: Option<u32>, idx: u32, ty: Ty<'tcx>) -> Vec<Step<'tcx>> {
        let mut steps = Vec::new();
        if let Some(v) = variant {
            steps.push(Step::Variant(v));
        }
        steps.push(Step::Field(idx, ty));
        steps
    }

    // dst = Aggregate(operands)
    fn aggregate(
        &self,
        dst: &PlaceKey<'tcx>,
        kind: &AggregateKind<'tcx>,
        operands: &IndexVec<FieldIdx, Operand<'tcx>>,
        func: Option<&Operand<'tcx>>,
        span: Span,
        sites: &mut HookSites<'tcx>,
    ) {
        sites.push(self.hooksite_place(self.direct_write, &[dst], func, span));

        let Some(variant) = self.field_aggregate(kind) else {
            return;
        };

        for (idx, op) in operands.iter_enumerated() {
            let field_ty = op.ty(&self.body.local_decls, self.tcx);
            if !self.may_hold_pointers(field_ty, 0) {
                continue;
            }
            let field = dst.extend(self.tcx, &Self::field_steps(variant, idx.as_u32(), field_ty));
            self.assign_rvalue(&field, &Rvalue::Use(op.clone()), func, span, sites);
        }
    }

    // read hooks for every place the rvalue loads through a pointer
    fn rvalue_reads(&self, rvalue: &Rvalue<'tcx>, span: Span, sites: &mut HookSites<'tcx>) {
        let mut ops: Vec<&Operand<'tcx>> = Vec::new();
        match rvalue {
            Rvalue::Use(op)
            | Rvalue::UnaryOp(_, op)
            | Rvalue::Cast(_, op, _)
            | Rvalue::Repeat(op, _) => ops.push(op),
            Rvalue::BinaryOp(_, operands) => {
                let (lhs, rhs) = &**operands;
                ops.push(lhs);
                ops.push(rhs);
            }
            Rvalue::Aggregate(_, fields) => ops.extend(fields.iter()),
            _ => {}
        }

        let mut places: Vec<&Place<'tcx>> = ops
            .into_iter()
            .filter_map(|op| match op {
                Operand::Copy(p) | Operand::Move(p) => Some(p),
                Operand::Constant(_) => None,
            })
            .collect();

        if let Rvalue::CopyForDeref(p) | Rvalue::Discriminant(p) = rvalue {
            places.push(p);
        }

        for place in places {
            if place.is_indirect() {
                let key = self.place_key(place);
                sites.push(self.hooksite_place(self.read, &[&key], None, span).with_range(RangeArg::Place(*place)));
            }
        }
    }

    fn alloc_reserved_local(&self, sites: &mut HookSites<'tcx>) -> Local {
        let reserved = sites.num_reserved();
        let idx = self.body.local_decls.len() + *reserved;
        *reserved += 1;
        Local::from_usize(idx)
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
                ty::InstanceKind::Item(def) if def.is_local() || instrument_def(tcx, def) => {
                    callee::INSTRUMENTED
                }
                ty::InstanceKind::Virtual(..) => callee::INDIRECT,
                _ => callee::UNINSTRUMENTED,
            },
            _ => callee::INDIRECT,
        }
    }

    fn hooksite_consts(hook_fn: DefId, values: Vec<usize>, span: Span) -> HookSite<'tcx> {
        HookSite::new(hook_fn, ArgsKind::Consts(values), span, false)
    }

    // A hook whose arguments are places
    fn hooksite_place(
        &self,
        hook_fn: DefId,
        places: &[&PlaceKey<'tcx>],
        mut func: Option<&Operand<'tcx>>,
        span: Span,
    ) -> HookSite<'tcx> {
        let binds_arg = func.is_some();
        let args = places
            .iter()
            .map(|key| {
                NamedLocal::new(
                    self.tcx,
                    self.body,
                    key.local,
                    key.slot.pack(),
                    key.deref.map_or(NO_DEREF, |d| d.pack()),
                    &mut func,
                )
            })
            .collect();

        HookSite::new(hook_fn, ArgsKind::Identity(args), span, binds_arg)
    }

    // A hook with place arguments and runtime values (addresses, pointer values)
    fn mixed(&self, hook_fn: DefId, args: Vec<HookArg<'tcx>>, span: Span) -> HookSite<'tcx> {
        HookSite::new(hook_fn, ArgsKind::Mixed(args), span, false)
    }

    // The (local, slot_path, deref_path, name) argument for key
    fn parg(&self, key: &PlaceKey<'tcx>, mut func: Option<&Operand<'tcx>>) -> HookArg<'tcx> {
        HookArg::Place(NamedLocal::new(
            self.tcx,
            self.body,
            key.local,
            key.slot.pack(),
            key.deref.map_or(NO_DEREF, |d| d.pack()),
            &mut func,
        ))
    }

    fn is_ptr_like(ty: Ty<'_>) -> bool {
        matches!(ty.kind(), ty::RawPtr(..) | ty::Ref(..))
    }

    /// Whether a borrowed place is reached through the pointer in its local
    /// (`*q`, `(*q).f`, `(*q)[i]`): the borrow then derives from that
    /// pointer's tag, not from the local's own storage.
    fn place_deref(referent: &Place) -> bool {
        referent.projection.first() == Some(&ProjectionElem::Deref)
    }

    /// The range a borrow of `referent` covers: the part of its object that
    /// the borrow checker tells apart. A field narrows it, while an index does
    /// not (`&mut a[0]` and `&mut a[1]` conflict), so the extent is the place
    /// cut after its last field. Without a field, a borrow of a local covers
    /// the whole local, and one through a pointer (`&*q`, `&(*q)[i]`) the
    /// extent of the pointer's tag (`Unbounded`: not narrowed).
    fn extent_range(&self, referent: &Place<'tcx>) -> RangeArg<'tcx> {
        let field = referent.projection.iter().rposition(|elem| matches!(elem, ProjectionElem::Field(..)));
        match field {
            Some(i) => RangeArg::Place(Place {
                local: referent.local,
                projection: self.tcx.mk_place_elems(&referent.projection[..=i]),
            }),
            None if Self::place_deref(referent) => RangeArg::Unbounded,
            None => RangeArg::Place(Place::from(referent.local)),
        }
    }
}
