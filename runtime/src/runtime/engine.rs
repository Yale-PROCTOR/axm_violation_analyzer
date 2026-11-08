use super::tag::{Range, Tag, TagId};
use super::local::{Metadata, NamedLocal, Site, Local, TEMP};
use super::violation::{ActionKind, LostLineage, Origin, Reason, Violation};
use super::frames::{CalleeKind, Frames, Frame, FrameRef};
use super::hash::{FastMap, FastSet};
use std::collections::{BTreeMap, HashSet};
use std::panic::Location;

pub struct Engine {
    next_tag_id: TagId,
    tags: FastMap<TagId, Tag>,
    /// Valid tags of each root. A write can only invalidate tags sharing its
    /// root, and an invalidated tag never becomes valid again, so this is the
    /// complete set of candidates for invalidation.
    valid_by_root: FastMap<TagId, FastSet<TagId>>,
    frames: Frames,
    /// Shadow memory: the tag of each pointer value stored in memory, by the
    /// address it is stored at. Each entry holds its tag. A load of a pointer
    /// derives from the tag stored at its address, so pointers that pass
    /// through memory keep their lineage (issue 4, F3).
    memory: BTreeMap<usize, Stored>,
    /// Pointer locals whose address was taken, by address. A pointer stored
    /// or loaded there is the local's own (`Π(ℓ_p)` in the semantics), so it
    /// goes to or comes from the local's frame entry instead of `memory`. An
    /// entry of a popped frame is ignored, and dropped when found.
    ptr_locals: FastMap<usize, (FrameRef, NamedLocal)>,
    /// Violations detected since the last `take_violations`.
    violations: Vec<Violation>,
    /// Lineage losses detected since the last `take_lost_lineage`.
    lost_lineage: Vec<LostLineage>,
    /// Origins already reported as lost lineage.
    reported: HashSet<(Reason, &'static Location<'static>)>,
    /// Causes already reported as violations.
    reported_violations: FastSet<Cause>,
    /// Accesses outside an extent already reported: the access, its site,
    /// where the pointer was set, and where its extent was set.
    reported_extents: FastSet<(
        ActionKind,
        &'static Location<'static>,
        &'static Location<'static>,
        &'static Location<'static>,
    )>,
}

/// A shadow-memory entry: the tag of the pointer stored at an address, and
/// the pointer's value when it was stored (0: unknown, e.g. the address of an
/// unsized place). The value tells a stale entry: memory rewritten without a
/// hook (uninstrumented code, `memmove`, a dropped assignment hook) keeps the
/// entry of the pointer it held before.
#[derive(Clone, Copy)]
struct Stored {
    tag: TagId,
    value: usize,
}

/// What `lookup` found at an address.
enum Entry {
    Current(TagId),
    /// An entry for another pointer than the one in memory; dropped.
    Stale,
    None,
}

/// What identifies a violation: the access and its site, the accessed tag's
/// site, and the invalidating write's site and its tag's site. A violation is
/// reported once per cause, so a site invalidated by two different writes, or
/// reached through two different tags, is reported for each.
type Cause = (
    ActionKind,
    &'static Location<'static>,
    &'static Location<'static>,
    &'static Location<'static>,
    &'static Location<'static>,
    Option<&'static Location<'static>>,
);

impl Engine {
    pub fn new() -> Self {
        Self {
            next_tag_id: TagId::default(),
            tags: FastMap::default(),
            valid_by_root: FastMap::default(),
            frames: Frames::new(),
            memory: BTreeMap::new(),
            ptr_locals: FastMap::default(),
            violations: Vec::new(),
            lost_lineage: Vec::new(),
            reported: HashSet::new(),
            reported_violations: FastSet::default(),
            reported_extents: FastSet::default(),
        }
    }

    pub fn take_violations(&mut self) -> Vec<Violation> {
        std::mem::take(&mut self.violations)
    }

    pub fn take_lost_lineage(&mut self) -> Vec<LostLineage> {
        std::mem::take(&mut self.lost_lineage)
    }
}

impl Engine {
    /// Registers `tag` with no holder: the caller must `retain` it.
    fn register_tag(&mut self, mut tag: Tag, set_root: bool) -> TagId {
        let tag_id = self.next_tag_id.next();
        
        if set_root { 
            tag.root = tag_id;
        }
        tag.holds = 0;
        tag.children = 0;
        if let Some(parent) = tag.parent {
            self.tags.get_mut(&parent).expect("parent tag is alive").children += 1;
        }
        if tag.is_valid() {
            self.valid_by_root.entry(tag.root).or_default().insert(tag_id);
        }
        self.tags.insert(tag_id, tag);
        tag_id
    }

    /// A frame entry now holds `tag_id`.
    fn retain(&mut self, tag_id: TagId) {
        self.tags.get_mut(&tag_id).expect("retained tag is alive").holds += 1;
    }

    /// A frame entry no longer holds `tag_id`.
    fn release(&mut self, tag_id: TagId) {
        self.tags.get_mut(&tag_id).expect("released tag is alive").holds -= 1;
        self.free_unheld(tag_id);
    }

    /// A child no longer has `tag_id` as its parent.
    fn unlink(&mut self, tag_id: TagId) {
        self.tags.get_mut(&tag_id).expect("unlinked tag is alive").children -= 1;
        self.free_unheld(tag_id);
    }

    /// Frees `tag_id` if neither a frame entry nor a child holds it, then its
    /// parent in turn. Such a tag is unreachable: only frame entries lead to
    /// tags, and a lineage only to the ancestors of live tags.
    fn free_unheld(&mut self, tag_id: TagId) {
        let mut next = Some(tag_id);
        while let Some(id) = next {
            let tag = &self.tags[&id];
            if tag.holds > 0 || tag.children > 0 {
                return;
            }
            let tag = self.tags.remove(&id).unwrap();
            if let Some(valid) = self.valid_by_root.get_mut(&tag.root) {
                valid.remove(&id);
                if valid.is_empty() {
                    self.valid_by_root.remove(&tag.root);
                }
            }
            next = tag.parent;
            if let Some(parent) = next {
                self.tags.get_mut(&parent).expect("parent tag is alive").children -= 1;
            }
        }
    }

    /// The parent of `tag_id`, skipping ancestors that no frame entry holds.
    ///
    /// Such an ancestor can never be accessed again; it only links its
    /// children to its own parent. Leaving it out of a lineage changes
    /// nothing a write can observe, so `tag_id` is re-pointed past it, and it
    /// is freed once no other child needs it. Each link is skipped once, so
    /// a pointer re-derived from itself (`p = p.add(1)`, `p = (*p).next`)
    /// keeps a chain of live tags only, instead of one link per step. Roots
    /// are kept: they identify the object.
    fn live_parent(&mut self, tag_id: TagId) -> Option<TagId> {
        loop {
            let parent_id = self.tags[&tag_id].parent?;
            let parent = &self.tags[&parent_id];
            let Some(grandparent) = parent.parent else {
                return Some(parent_id);
            };
            if parent.holds > 0 {
                return Some(parent_id);
            }
            self.tags.get_mut(&tag_id).unwrap().parent = Some(grandparent);
            self.tags.get_mut(&grandparent).expect("grandparent tag is alive").children += 1;
            self.unlink(parent_id);
        }
    }

    fn release_replaced(&mut self, replaced: Option<TagId>) {
        if let Some(id) = replaced {
            self.release(id);
        }
    }

    fn root_frame(&mut self, lhs: bool) -> &mut Frame {
        if lhs {
            self.frames.top()
        } else {
            self.frames.current()
        }
    }

    fn root(&mut self, loc: NamedLocal, site: &Site, lhs: bool) -> TagId {
        if let Some(&id) = self.root_frame(lhs).roots.get(&loc.local) {
            return id;
        }

        let metadata = loc.metadata(site.clone());
        let frame = self.root_frame(lhs).id;

        let tag_id = self.register_tag(Tag {
            root: TagId::default(),
            extent: Range::ALL,
            parent: None,
            invby: None,
            extent_site: metadata.site.location,
            metadata,
            frame,
            holds: 0,
            children: 0,
        }, true);

        self.retain(tag_id);
        self.root_frame(lhs).roots.insert(loc.local, tag_id);

        if lhs {
            self.frames.top().bind();
        }

        tag_id
    }

    /// Derives a child of `src_id` for `dst`, covering `extent`, or the same
    /// bytes as its parent if `None`.
    fn derive(&mut self, src_id: TagId, dst: NamedLocal, site: Site, extent: Option<Range>) {
        let derived_tag = self.new_child(src_id, dst.metadata(site), extent);
        let frame = self.frames.top();
        let replaced = frame.track(dst.local, derived_tag);
        frame.bind();
        self.release_replaced(replaced);
    }

    /// A new child of `src_id`, retained for its holder (a frame entry or
    /// shadow memory), covering `extent` or the same bytes as its parent.
    fn new_child(&mut self, src_id: TagId, mut metadata: Metadata, extent: Option<Range>) -> TagId {
        // Skip the source's dead links now, so that chains stay short even
        // when nothing is written through them (`lineage` skips them too).
        self.live_parent(src_id);

        let frame = self.frames.top().id;
        if metadata.name == TEMP {
            metadata.from = self.named_ancestor(src_id, frame);
        }
        let src = &self.tags[&src_id];
        let root = src.root;
        let extent_site = if extent.is_some() { metadata.site.location } else { src.extent_site };
        let extent = extent.unwrap_or(src.extent);
        let invby = src.inherited_invalidation();

        let child = self.register_tag(Tag {
            root,
            extent,
            extent_site,
            parent: Some(src_id),
            invby,
            metadata,
            frame,
            holds: 0,
            children: 0,
        }, false);

        self.retain(child);
        child
    }

    /// The nearest pointer named in frame `frame` that `tag_id` is or derives
    /// from, for a temporary of that frame: ancestors created in other
    /// frames are skipped, so that a value returned by a callee (`p.offset(1)`)
    /// is named after the caller's pointer, not the callee's parameter.
    fn named_ancestor(&self, tag_id: TagId, frame: u64) -> &'static str {
        /// Bounds the walk through callees' tags; past it, the name is unknown.
        const MAX_STEPS: usize = 64;
        let mut current = Some(tag_id);
        for _ in 0..MAX_STEPS {
            let Some(tag) = current.and_then(|id| self.tags.get(&id)) else {
                break;
            };
            if tag.frame == frame {
                return tag.metadata.from;
            }
            current = tag.parent;
        }
        TEMP
    }

    /// `tag_id` and all its ancestors that a frame entry still holds, and
    /// the root (the others are unreachable: see `live_parent`).
    fn lineage(&mut self, tag_id: TagId) -> FastSet<TagId> {
        let mut lineage = FastSet::default();
        lineage.insert(tag_id);
        let mut current = tag_id;
        while let Some(parent) = self.live_parent(current) {
            lineage.insert(parent);
            current = parent;
        }
        lineage
    }

    fn access(&mut self, tag_id: TagId, site: &Site, action: ActionKind) -> bool {
        let tag = &self.tags[&tag_id];

        let Some(invby) = &tag.invby else {
            return true;
        };
        // The tag the write hit, unless the record already names it: the
        // accessed tag is (a temporary derived from) the pointer of that name.
        let from = tag.metadata.from;
        let hit = invby.hit.as_ref().filter(|hit| from == TEMP || hit.from != from);
        // Only the first violation of a cause in a process is reported, so a
        // repeated one costs a lookup instead of a backtrace and a log record.
        let cause = (
            action,
            site.location,
            tag.metadata.site.location,
            invby.site.location,
            invby.by.site.location,
            hit.map(|hit| hit.site.location),
        );
        if self.reported_violations.insert(cause) {
            self.violations.push(Violation::new(
                tag.metadata.clone(),
                action,
                Site::with_backtrace(site),
                invby.by.clone(),
                invby.site.clone(),
                hit.cloned(),
            ));
        }
        false
    }

    fn read_tag(&mut self, tag_id: TagId, site: &Site) {
        self.access(tag_id, site, ActionKind::Read);
    }

    /// A write of the bytes `at` through `tag_id`: invalidates the valid tags
    /// of its root outside its lineage that cover any of these bytes.
    fn write_tag(&mut self, tag_id: TagId, site: &Site, at: Range) {
        if !self.access(tag_id, site, ActionKind::Write) {
            return;
        }

        let root = self.tags[&tag_id].root;

        // The writer is valid, so it is in its root's valid set: with no
        // other valid tag there, there is nothing to invalidate. This is the
        // case of every scalar local, and of a pointer with no live sibling.
        if self.valid_by_root.get(&root).is_none_or(|valid| valid.len() <= 1) {
            return;
        }

        let lineage = self.lineage(tag_id);
        let mut invalid_tags = Vec::new();

        let tags = &self.tags;
        if let Some(valid) = self.valid_by_root.get_mut(&root) {
            valid.retain(|id| lineage.contains(id) || !tags[id].extent.overlaps(&at) || {
                invalid_tags.push(*id);
                false
            });
        }

        if invalid_tags.is_empty() {
            return;
        }
        let metadata = self.tags[&tag_id].metadata.clone();
        for id in invalid_tags {
            if let Some(other) = self.tags.get_mut(&id) {
                other.invalidate(metadata.clone(), site.clone());
            }
        }
    }
}

impl Engine {
    /// `callee` is the instrumenter's encoding of `CalleeKind`.
    pub fn call_begin(&mut self, nargs: usize, callee: usize) {
        self.frames.push(nargs, CalleeKind::from_code(callee));
    }

    /// Entry of an instrumented function. Claims the frame pushed by an
    /// instrumented caller's `call_begin`; otherwise the caller is not
    /// instrumented (FFI, function pointer, uninstrumented std code) and the
    /// function gets a fresh frame of its own.
    ///
    /// An instrumented caller binds every parameter before the call; the
    /// parameters left unbound come from uninstrumented code.
    pub fn fn_entry(&mut self, arg_count: usize, extern_abi: bool, location: &'static Location<'static>) {
        let top = self.frames.top();
        if top.pending {
            top.pending = false;
        } else {
            self.frames.push_foreign();
        }

        let reason = if extern_abi { Reason::ExternParam } else { Reason::Param };
        let frame = self.frames.top();
        for index in 1..=arg_count {
            let param = Local::new(index as u32);
            if !frame.shadow.contains_key(&param) && !frame.origins.contains_key(&param) {
                let replaced = frame.untrack(param, Origin { reason, location });
                debug_assert!(replaced.is_none());
            }
        }
    }

    /// Return from an instrumented function. Only frames pushed by
    /// `fn_entry` are popped here; the others are popped by the caller's
    /// `call_ret`.
    pub fn fn_exit(&mut self) {
        if self.frames.top().foreign {
            let frame = self.frames.pop();
            self.free_frame(frame);
        }
    }

    pub fn call_ret(&mut self, dst: NamedLocal, site: Site) {
        let callee = self.frames.pop();
        let ret_local = Local::new(0);

        let ret = callee.shadow.get(&ret_local).copied();

        match ret {
            // The derived tag holds `ret`, which so outlives the callee's frame.
            Some(ret) => self.derive(ret, dst, site, None),
            _ => {
                // An instrumented callee records why its return value is
                // untracked; otherwise the callee kind tells.
                let origin = callee.origins.get(&ret_local).copied().unwrap_or(Origin {
                    reason: callee.callee.untracked_return(),
                    location: site.location,
                });
                let replaced = self.frames.top().untrack(dst.local, origin);
                self.release_replaced(replaced);
            }
        }

        self.free_frame(callee);
    }

    pub fn call_end(&mut self) {
        let frame = self.frames.pop();
        self.free_frame(frame);
    }

    fn free_frame(&mut self, frame: Frame) {
        for id in frame.held() {
            self.release(id);
        }
    }
}

impl Engine {
    /// Tag of pointer `var`, creating a fresh root (and reporting the lost
    /// lineage) if its value is untracked in the current frame.
    fn get_or_create_ptr_tag(&mut self, var: &NamedLocal, site: &Site) -> TagId {
        let frame = self.frames.current();
        if let Some(&id) = frame.shadow.get(&var.local) {
            return id;
        }

        let origin = frame.origins.get(&var.local).copied().unwrap_or(Origin {
            reason: Reason::Unknown,
            location: site.location,
        });
        self.report_lost_lineage(var.name, origin, site);

        let metadata = var.metadata(site.clone());
        let frame = self.frames.current().id;
        let tag_id = self.register_tag(
            Tag {
                root: TagId::default(),
                extent: Range::ALL,
                parent: None,
                invby: None,
                extent_site: metadata.site.location,
                metadata,
                frame,
                holds: 0,
                children: 0,
            },
            true,
        );

        self.retain(tag_id);
        let replaced = self.frames.current().track(var.local, tag_id);
        debug_assert!(replaced.is_none());
        tag_id
    }

    fn report_lost_lineage(&mut self, name: &'static str, origin: Origin, first_use: &Site) {
        if origin.reason == Reason::ExternParam {
            return;
        }
        if self.reported.insert((origin.reason, origin.location)) {
            self.lost_lineage.push(LostLineage { name, origin, first_use: Site::with_backtrace(first_use) });
        }
    }

    /// `loc` is assigned a value that is not derived from a tracked pointer:
    /// any tag it held is stale.
    /// `at` is the part of `loc` written: all of it, or a field (`x.f = ..`).
    fn assign_untracked(&mut self, loc: NamedLocal, at: Range, site: Site, reason: Reason) {
        self.forget(at);
        let root_id = self.root(loc, &site, true);
        self.write_tag(root_id, &site, at);
        let replaced = self.frames.top().untrack(loc.local, Origin { reason, location: site.location });
        self.release_replaced(replaced);
    }

    /// `dst = &loc..`, covering `extent` of `loc`.
    pub fn addr_of(&mut self, dst: NamedLocal, loc: NamedLocal, extent: Range, site: Site) {
        let root_id = self.root(loc, &site, false);
        self.derive(root_id, dst, site, Some(extent));
    }

    /// `dst = &loc` of a whole pointer local, whose bytes are `extent`: as
    /// `addr_of`, and pointers stored or loaded at `loc`'s address from now
    /// on are `loc`'s.
    pub fn addr_of_ptr(&mut self, dst: NamedLocal, loc: NamedLocal, extent: Range, site: Site) {
        let frame = self.frames.current_ref();
        self.addr_of(dst, loc, extent, site);
        if extent != Range::ALL {
            self.ptr_locals.insert(extent.lo(), (frame, loc));
        }
    }

    pub fn ptr_copy(&mut self, dst: NamedLocal, src: NamedLocal, site: Site) {
        let src_tag = self.get_or_create_ptr_tag(&src, &site);
        self.derive(src_tag, dst, site, None);
    }

    /// `dst = &(*src).f..`: a borrow of a field through `src`, covering
    /// `extent`.
    pub fn field_of(&mut self, dst: NamedLocal, src: NamedLocal, extent: Range, site: Site) {
        let src_tag = self.get_or_create_ptr_tag(&src, &site);
        self.derive(src_tag, dst, site, Some(extent));
    }

    /// `.. = *var..`, reading the bytes `at`.
    pub fn read(&mut self, var: NamedLocal, at: Range, site: Site) {
        let tag_id = self.get_or_create_ptr_tag(&var, &site);
        self.check_extent(tag_id, at, &site, ActionKind::Read);
        self.read_tag(tag_id, &site);
    }

    /// `*var.. = ..`, writing the bytes `at`.
    pub fn write(&mut self, var: NamedLocal, at: Range, site: Site) {
        self.forget(at);
        let tag_id = self.get_or_create_ptr_tag(&var, &site);
        self.check_extent(tag_id, at, &site, ActionKind::Write);
        self.write_tag(tag_id, &site, at);
    }

    /// Reports an access to bytes outside the extent of the pointer's tag:
    /// the pointer left the field it was borrowed from (`container_of`, a
    /// header before the data), which a reference to the field cannot do
    /// (issue 4, 4.2 (d)). Once per access, pointer and extent site.
    fn check_extent(&mut self, tag_id: TagId, at: Range, site: &Site, action: ActionKind) {
        let tag = &self.tags[&tag_id];
        if tag.extent == Range::ALL || at == Range::ALL || tag.extent.contains(&at) {
            return;
        }
        let key = (action, site.location, tag.metadata.site.location, tag.extent_site);
        if self.reported_extents.insert(key) {
            self.violations.push(Violation::out_of_extent(
                tag.metadata.clone(),
                action,
                Site::with_backtrace(site),
                tag.extent_site,
            ));
        }
    }

    pub fn direct_write(&mut self, loc: NamedLocal, at: Range, site: Site) {
        self.assign_untracked(loc, at, site, Reason::Assign);
    }

    /// `x = *p`: the value read from memory has no tag.
    pub fn load(&mut self, dst: NamedLocal, at: Range, site: Site) {
        self.assign_untracked(dst, at, site, Reason::Load);
    }

    /// `p = a as *mut T`: a pointer made from an integer has no tag.
    pub fn from_int(&mut self, dst: NamedLocal, at: Range, site: Site) {
        self.assign_untracked(dst, at, site, Reason::Integer);
    }

    /// `p = *q`, `p = (*q).f`, `p = x.f`: a pointer read from the memory
    /// `from` into `dst`, whose bytes are `at`; `value` is the pointer in
    /// memory. Derives from the tag stored there, like `p = r` from `r`'s;
    /// with none, or a stale one, `p` is untracked, as by `load`.
    pub fn load_ptr(&mut self, dst: NamedLocal, at: Range, from: Range, value: usize, site: Site) {
        match self.lookup(from, value) {
            Entry::Current(stored) => {
                self.forget(at);
                self.derive(stored, dst, site, None);
            }
            Entry::Stale => self.assign_untracked(dst, at, site, Reason::StaleMemory),
            Entry::None => self.assign_untracked(dst, at, site, Reason::Load),
        }
    }

    /// `*q = p`, `(*q).f = p`, `x.f = p`: the pointer `src`, whose value is
    /// `value`, stored at `at`, after the write hook of the same assignment.
    /// Like any pointer-valued assignment, the store derives a fresh child of
    /// `src`'s tag (Store-Ptr in the semantics).
    pub fn store_ptr(&mut self, src: NamedLocal, at: Range, value: usize, site: Site) {
        if at == Range::ALL {
            return;
        }
        let src_tag = self.get_or_create_ptr_tag(&src, &site);
        let child = self.new_child(src_tag, src.metadata(site), None);
        self.remember(at, Stored { tag: child, value });
    }

    /// `*q = *r` of a pointer value: a child of the tag stored at `from`, if
    /// any, is stored at `to`, after the write hook of the same assignment;
    /// `value` is the pointer copied.
    pub fn copy_ptr(&mut self, to: Range, from: Range, value: usize, site: Site) {
        if to == Range::ALL {
            return;
        }
        if let Entry::Current(stored) = self.lookup(from, value) {
            let held = &self.tags[&stored].metadata;
            let metadata = Metadata { name: held.name, from: held.from, site };
            let child = self.new_child(stored, metadata, None);
            self.remember(to, Stored { tag: child, value });
        }
    }

    /// The entry at `from`, for the pointer `value` read there: the tag of
    /// the pointer local there, or the one in `memory`. A stale entry is
    /// dropped, so it is found stale once.
    fn lookup(&mut self, from: Range, value: usize) -> Entry {
        if let Some((frame, local)) = self.ptr_local_at(from.lo()) {
            let frame = self.frames.get(frame).expect("live frame");
            return match frame.shadow.get(&local.local) {
                Some(&tag) => Entry::Current(tag),
                None => Entry::None,
            };
        }
        let Some(&stored) = self.memory.get(&from.lo()) else {
            return Entry::None;
        };
        if stored.value == 0 || stored.value == value {
            return Entry::Current(stored.tag);
        }
        self.memory.remove(&from.lo());
        self.release(stored.tag);
        Entry::Stale
    }

    /// Stores `stored` at `at`: into the frame entry of the pointer local
    /// there, named after it, or into `memory`.
    fn remember(&mut self, at: Range, stored: Stored) {
        let replaced = match self.ptr_local_at(at.lo()) {
            Some((frame, local)) => {
                let tag = self.tags.get_mut(&stored.tag).expect("stored tag is alive");
                tag.metadata.rename(local.name);
                tag.frame = frame.id;
                self.frames.get(frame).expect("live frame").track(local.local, stored.tag)
            }
            None => self.memory.insert(at.lo(), stored).map(|old| old.tag),
        };
        self.release_replaced(replaced);
    }

    /// The pointer local whose address is `addr`, if its frame is live.
    fn ptr_local_at(&mut self, addr: usize) -> Option<(FrameRef, NamedLocal)> {
        let &(frame, local) = self.ptr_locals.get(&addr)?;
        if self.frames.get(frame).is_none() {
            self.ptr_locals.remove(&addr);
            return None;
        }
        Some((frame, local))
    }

    /// The bytes `at` are written: the pointers stored there, even in part,
    /// are gone. An unbounded write (a callee's parameter) forgets nothing.
    fn forget(&mut self, at: Range) {
        if at == Range::ALL || self.memory.is_empty() {
            return;
        }
        let first = at.lo().saturating_sub(size_of::<usize>() - 1);
        let gone: Vec<(usize, TagId)> = self.memory.range(first..at.hi()).map(|(&k, v)| (k, v.tag)).collect();
        for (addr, tag_id) in gone {
            self.memory.remove(&addr);
            self.release(tag_id);
        }
    }
}
