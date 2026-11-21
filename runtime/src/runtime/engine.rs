use super::frames::{CalleeKind, Frame, Frames};
use super::hash::{FastMap, FastSet};
use super::local::{Local, Metadata, NamedLocal, Site, Slot, TEMP};
use super::path::Path;
use super::tag::{Range, Tag, TagId, Tags};
use super::violation::{ActionKind, LostLineage, Origin, Reason, Violation};
use std::collections::{BTreeMap, HashSet};
use std::panic::Location;

#[derive(Clone, Copy)]
struct HeapEntry {
    tag: TagId,
    /// The pointer's value when it was stored. It tells a stale entry: memory
    /// rewritten without a hook (uninstrumented code, a dropped assignment
    /// hook) keeps the entry of the pointer it held before.
    value: usize,
}

/// What `heap_lookup` found at an address.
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

pub struct Engine {
    tags: Tags,
    /// Valid tags of each root. A write can only invalidate tags sharing its
    /// root, and an invalidated tag never becomes valid again, so this is the
    /// complete set of candidates for invalidation.
    valid_by_root: FastMap<TagId, FastSet<TagId>>,
    /// The valid tags of each root that a read can still affect: those
    /// written through (a read invalidates them) and those no read has
    /// marked yet (`foreign_read`). A read scans this set, not the valid
    /// one: a tag already marked and never written is left unchanged by any
    /// read, and a root can hold thousands of them (pointers into one buffer
    /// kept in memory; issue 5, changes.md 21).
    watched_by_root: FastMap<TagId, FastSet<TagId>>,
    /// Emptied sets of `valid_by_root` and `watched_by_root`, kept for the
    /// next root: roots of locals come and go with every call, and each
    /// would otherwise allocate and grow its sets (issue 5, changes.md 23).
    set_pool: Vec<FastSet<TagId>>,
    frames: Frames,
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
    /// Shadow memory: the tag of each pointer value stored in memory, by the
    /// address it is stored at.
    heap: BTreeMap<usize, HeapEntry>,
    /// Reused buffer for the tags a frame entry stops holding.
    scratch: Vec<TagId>,
    /// Reused buffer for `lineage`.
    lineage_buf: Vec<TagId>,
    /// Address-taken pointer locals (and pointer fields of locals), by
    /// address: the frame's id and the slot (`spill_ptr`). A pointer stored
    /// at such an address is the local's from then on, as if assigned to it
    /// (issue 5, changes.md 15). An entry of a popped frame is dropped when
    /// found.
    ptr_locals: BTreeMap<usize, (u64, NamedLocal)>,
}

impl Engine {
    pub fn new() -> Self {
        Self {
            tags: Tags::new(),
            valid_by_root: FastMap::default(),
            watched_by_root: FastMap::default(),
            set_pool: Vec::new(),
            frames: Frames::new(),
            violations: Vec::new(),
            lost_lineage: Vec::new(),
            reported: HashSet::new(),
            reported_violations: FastSet::default(),
            reported_extents: FastSet::default(),
            heap: BTreeMap::new(),
            scratch: Vec::new(),
            lineage_buf: Vec::new(),
            ptr_locals: BTreeMap::new(),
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
    /// Registers `tag`, owned by the top frame (`on_top`) or the current one.
    /// The tag starts with no holder: the caller must hold it (`track`,
    /// `roots`, `heap_insert`) or it stays until its frame is freed.
    fn register_tag(&mut self, mut tag: Tag, set_root: bool, on_top: bool) -> TagId {
        let tag_id = self.tags.alloc_id();

        if set_root {
            tag.root = tag_id;
        }
        tag.holds = 0;
        tag.children = 0;
        if let Some(parent) = tag.parent {
            if let Some(parent) = self.tags.get_mut(&parent) {
                parent.children += 1;
            }
        }
        if tag.is_valid() {
            let pool = &mut self.set_pool;
            self.valid_by_root.entry(tag.root).or_insert_with(|| pool.pop().unwrap_or_default()).insert(tag_id);
            self.watched_by_root.entry(tag.root).or_insert_with(|| pool.pop().unwrap_or_default()).insert(tag_id);
        }
        self.tags.insert(tag_id, tag);
        let tags = &self.tags;
        let frame = if on_top { self.frames.top() } else { self.frames.current() };
        frame.owned.insert(tag_id);
        // Tags freed early stay in `owned` (`free_unheld`); compact it when
        // it has doubled since the last time, so it stays proportional to
        // the frame's live tags.
        if frame.owned.len() >= frame.compact_owned_at {
            frame.owned.retain(|id| tags.contains_key(id));
            frame.compact_owned_at = (2 * frame.owned.len()).max(64);
        }
        tag_id
    }

    fn root_frame(&mut self, lhs: bool) -> &mut Frame {
        if lhs {
            self.frames.top()
        } else {
            self.frames.current()
        }
    }

    fn fresh_root(&mut self, metadata: Metadata, on_top: bool) -> TagId {
        let frame = self.root_frame(on_top).id;
        let extent_site = metadata.site.location;
        self.register_tag(
            Tag {
                root: TagId::default(),
                extent: Range::ALL,
                extent_site,
                parent: None,
                invby: None,
                path: Path::EMPTY,
                written: false,
                foreign_read: None,
                metadata,
                frame,
                holds: 0,
                children: 0,
            },
            true,
            on_top,
        )
    }

    fn root(&mut self, loc: &NamedLocal, site: &Site, lhs: bool) -> TagId {
        if let Some(&id) = self.root_frame(lhs).roots.get(&loc.local) {
            return id;
        }

        let id = self.fresh_root(loc.metadata(site.clone()), lhs);
        self.root_frame(lhs).roots.insert(loc.local, id);
        self.retain(id);
        id
    }

    /// Derives a child of `src_id` for `dst`, at `extra` below the source's
    /// path, covering `extent`, or the same bytes as its parent if `None`.
    fn derive(&mut self, src_id: TagId, extra: Path, dst: &NamedLocal, site: Site, extent: Option<Range>) {
        let mut metadata = dst.metadata(site);
        let frame = self.frames.top().id;

        let derived = match self.tags.get(&src_id) {
            Some(src) => {
                if metadata.name == TEMP {
                    metadata.from = self.named_ancestor(src_id, frame);
                }
                let (root, invby, path) = (src.root, src.inherited_invalidation(), src.path.join(extra));
                let extent_site = if extent.is_some() { metadata.site.location } else { src.extent_site };
                let extent = extent.unwrap_or(src.extent);
                self.register_tag(
                    Tag {
                        root,
                        extent,
                        extent_site,
                        parent: Some(src_id),
                        invby,
                        path,
                        written: false,
                        foreign_read: None,
                        metadata,
                        frame,
                        holds: 0,
                        children: 0,
                    },
                    false,
                    true,
                )
            }
            None => self.fresh_root(metadata, true),
        };

        self.track(true, dst.slot(), derived);
    }

    /// `derive` into the frame at `index` (an address-taken pointer local of
    /// a caller, assigned through memory): the child is that frame's.
    fn derive_in(&mut self, index: usize, src_id: TagId, dst: &NamedLocal, site: Site) -> Option<TagId> {
        if !self.tags.contains_key(&src_id) {
            return None;
        }
        let frame_id = self.frames.at(index).id;
        let src = &self.tags[&src_id];
        let tag = Tag {
            root: src.root,
            extent: src.extent,
            extent_site: src.extent_site,
            parent: Some(src_id),
            invby: src.inherited_invalidation(),
            path: src.path,
            written: false,
            foreign_read: None,
            metadata: dst.metadata(site),
            frame: frame_id,
            holds: 0,
            children: 0,
        };
        let id = self.register_tag(tag, false, true);
        self.frames.top().owned.remove(&id);
        self.frames.at(index).owned.insert(id);
        self.retain(id);
        if let Some(replaced) = self.frames.at(index).track(dst.slot(), id) {
            self.release(replaced);
        }
        Some(id)
    }

    /// A frame entry or shadow-memory entry now holds `tag_id`.
    fn retain(&mut self, tag_id: TagId) {
        if let Some(tag) = self.tags.get_mut(&tag_id) {
            tag.holds += 1;
        }
    }

    /// A frame entry or shadow-memory entry no longer holds `tag_id`.
    /// A tag freed with its frame (`free_frame`) is ignored.
    fn release(&mut self, tag_id: TagId) {
        if let Some(tag) = self.tags.get_mut(&tag_id) {
            tag.holds = tag.holds.saturating_sub(1);
            self.free_unheld(tag_id);
        }
    }

    /// Frees `tag_id` if nothing holds it and no child links to it, then
    /// each ancestor this left in the same state. Such a tag is unreachable:
    /// only frame entries and shadow memory lead to tags, and parent links
    /// only to the ancestors of live ones (issue 4, R2; issue 5, 5.1).
    fn free_unheld(&mut self, tag_id: TagId) {
        let mut next = Some(tag_id);
        while let Some(id) = next {
            match self.tags.get(&id) {
                Some(tag) if tag.holds == 0 && tag.children == 0 => {}
                _ => return,
            }
            // Left in its frame's `owned`: a freed id never names a live tag
            // again (`TagId`), `free_frame` skips it, and `register_tag`
            // compacts `owned` as it grows.
            next = self.free_tag(id);
        }
    }

    /// Removes `tag_id` and unlinks it from its parent; returns the parent
    /// if it may now be unheld.
    fn free_tag(&mut self, tag_id: TagId) -> Option<TagId> {
        let tag = self.tags.remove(&tag_id)?;
        if let Some(valid) = self.valid_by_root.get_mut(&tag.root) {
            valid.remove(&tag_id);
            if valid.is_empty() {
                let set = self.valid_by_root.remove(&tag.root);
                self.recycle_set(set);
            }
        }
        self.unwatch(tag.root, tag_id);
        let parent = tag.parent?;
        let parent_tag = self.tags.get_mut(&parent)?;
        parent_tag.children = parent_tag.children.saturating_sub(1);
        Some(parent)
    }

    /// `slot` of the top frame (or the current one) now holds `tag_id`.
    fn track(&mut self, top: bool, slot: Slot, tag_id: TagId) {
        self.retain(tag_id);
        let frame = if top { self.frames.top() } else { self.frames.current() };
        if let Some(replaced) = frame.track(slot, tag_id) {
            self.release(replaced);
        }
    }

    /// `Frame::untrack_range` on the top frame, releasing the tags it held.
    fn untrack_range(&mut self, local: Local, path: Path, origin: Origin) {
        let mut removed = std::mem::take(&mut self.scratch);
        self.frames.top().untrack_range(local, path, origin, &mut removed);
        for &id in &removed {
            self.release(id);
        }
        removed.clear();
        self.scratch = removed;
    }

    fn heap_insert(&mut self, addr: usize, entry: HeapEntry) {
        self.retain(entry.tag);
        if let Some(old) = self.heap.insert(addr, entry) {
            self.release(old.tag);
        }
    }

    fn heap_remove(&mut self, addr: usize) {
        if let Some(old) = self.heap.remove(&addr) {
            self.release(old.tag);
        }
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

    /// `tag_id` and its ancestors that something still holds. An ancestor
    /// nothing holds cannot be accessed again: its child is relinked to its
    /// parent, and it is freed once no child needs it (issue 4, P1).
    /// Collected into a reused buffer (`lineage_buf`): lineages are short,
    /// so a linear `contains` beats hashing, and nothing is allocated.
    fn lineage(&mut self, tag_id: TagId) -> Vec<TagId> {
        let mut lineage = std::mem::take(&mut self.lineage_buf);
        lineage.clear();
        let mut cur = tag_id;
        lineage.push(cur);
        while let Some(parent) = self.live_parent(cur) {
            lineage.push(parent);
            cur = parent;
        }
        lineage
    }

    /// The parent of `tag_id`, skipping (and unlinking) ancestors that
    /// nothing holds.
    fn live_parent(&mut self, tag_id: TagId) -> Option<TagId> {
        loop {
            let parent = self.tags.get(&tag_id)?.parent?;
            let Some(p) = self.tags.get(&parent) else {
                return None;
            };
            if p.holds > 0 {
                return Some(parent);
            }
            let Some(grandparent) = p.parent.filter(|gp| self.tags.contains_key(gp)) else {
                return Some(parent);
            };
            self.tags.get_mut(&tag_id).unwrap().parent = Some(grandparent);
            self.tags.get_mut(&grandparent).unwrap().children += 1;
            let p = self.tags.get_mut(&parent).unwrap();
            p.children = p.children.saturating_sub(1);
            self.free_unheld(parent);
        }
    }

    fn access(&mut self, tag_id: TagId, site: &Site, action: ActionKind) -> bool {
        let Some(tag) = self.tags.get(&tag_id) else {
            return true;
        };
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

    /// Reports an access to bytes outside the extent of the pointer's tag:
    /// the pointer left the field it was borrowed from (`container_of`, a
    /// header before the data), which a reference to the field cannot do
    /// (issue 4, 4.2 (d)). Once per access, pointer and extent site.
    fn check_extent(&mut self, tag_id: TagId, at: Range, site: &Site, action: ActionKind) {
        let Some(tag) = self.tags.get(&tag_id) else {
            return;
        };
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

    fn read_tag(&mut self, tag_id: TagId, rel: Path, site: &Site) {
        if !self.access(tag_id, site, ActionKind::Read) {
            return;
        }

        let Some(tag) = self.tags.get(&tag_id) else {
            return;
        };
        let (root, metadata, accessed) = (tag.root, tag.metadata.clone(), tag.path.join(rel));

        let lineage = self.lineage(tag_id);
        let mut invalid_tags = Vec::new();
        let mut to_mark = Vec::new();

        // Each watched tag the read reaches leaves the watched set: a written
        // one is invalidated, an unwritten one is marked.
        if let Some(watched) = self.watched_by_root.get_mut(&root) {
            let tags = &self.tags;
            watched.retain(|id| {
                if lineage.contains(id) {
                    return true;
                }
                match tags.get(id) {
                    Some(t) if t.path.overlaps(accessed) => {
                        if t.written {
                            invalid_tags.push(*id);
                        } else if t.foreign_read.is_none() {
                            to_mark.push(*id);
                        }
                        false
                    }
                    Some(_) => true,
                    None => false,
                }
            });
            if watched.is_empty() {
                let set = self.watched_by_root.remove(&root);
                self.recycle_set(set);
            }
        }
        self.lineage_buf = lineage;
        if let Some(valid) = self.valid_by_root.get_mut(&root) {
            for id in &invalid_tags {
                valid.remove(id);
            }
            if valid.is_empty() {
                let set = self.valid_by_root.remove(&root);
                self.recycle_set(set);
            }
        }

        for id in invalid_tags {
            if let Some(other) = self.tags.get_mut(&id) {
                other.invalidate(metadata.clone(), site.clone());
            }
        }
        for id in to_mark {
            if let Some(other) = self.tags.get_mut(&id) {
                other.foreign_read = Some((metadata.clone(), site.clone()));
            }
        }
    }

    fn write_tag(&mut self, tag_id: TagId, rel: Path, site: &Site) {
        if !self.access(tag_id, site, ActionKind::Write) {
            return;
        }

        if let Some((by_metadata, by_site)) =
            self.tags.get_mut(&tag_id).and_then(|t| t.foreign_read.take())
        {
            if let Some(tag) = self.tags.get(&tag_id) {
                self.violations.push(Violation::new(
                    tag.metadata.clone(),
                    ActionKind::Write,
                    Site::with_backtrace(site),
                    by_metadata,
                    by_site,
                    None,
                ));
            }
        }

        let Some(tag) = self.tags.get(&tag_id) else {
            return;
        };
        let (root, metadata, written) = (tag.root, tag.metadata.clone(), tag.path.join(rel));

        let lineage = self.lineage(tag_id);
        let mut invalid_tags = Vec::new();

        if let Some(valid) = self.valid_by_root.get_mut(&root) {
            let tags = &self.tags;
            valid.retain(|id| {
                let keep = lineage.contains(id)
                    || !tags.get(id).map_or(true, |t| t.path.overlaps(written));
                if !keep {
                    invalid_tags.push(*id);
                }
                keep
            });
        }

        for id in invalid_tags {
            self.unwatch(root, id);
            if let Some(other) = self.tags.get_mut(&id) {
                other.invalidate(metadata.clone(), site.clone());
            }
        }

        // Written through: a read through another pointer now invalidates
        // them, so they are watched again.
        for &id in &lineage {
            if let Some(t) = self.tags.get_mut(&id) {
                t.written = true;
                if t.is_valid() {
                    let pool = &mut self.set_pool;
                    self.watched_by_root.entry(t.root).or_insert_with(|| pool.pop().unwrap_or_default()).insert(id);
                }
            }
        }
        self.lineage_buf = lineage;
    }

    fn unwatch(&mut self, root: TagId, tag_id: TagId) {
        if let Some(watched) = self.watched_by_root.get_mut(&root) {
            watched.remove(&tag_id);
            if watched.is_empty() {
                let set = self.watched_by_root.remove(&root);
                self.recycle_set(set);
            }
        }
    }

    /// Keeps an emptied per-root set for reuse (`set_pool`), unless it grew
    /// large: clearing costs its capacity.
    fn recycle_set(&mut self, set: Option<FastSet<TagId>>) {
        if let Some(mut set) = set {
            if self.set_pool.len() < 1024 && set.capacity() <= 64 {
                set.clear();
                self.set_pool.push(set);
            }
        }
    }
}

impl Engine {
    /// `callee` is the instrumenter's encoding of `CalleeKind`.
    pub fn call_begin(&mut self, _nargs: usize, callee: usize) {
        self.frames.push(CalleeKind::from_code(callee));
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
        for index in 1..=arg_count {
            let param = Local::new(index as u32);
            if !self.frames.top().has_local(param) {
                self.untrack_range(param, Path::EMPTY, Origin { reason, location });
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
        let mut callee = self.frames.pop();
        let ret_local = Local::new(0);

        if let Some(rel) = dst.deref {
            let tag = self.get_or_create_ptr_tag(&dst, &site);
            self.write_tag(tag, rel, &site);
            self.free_frame(callee);
            return;
        }

        let leaves = callee.shadow.entries(ret_local);
        // An instrumented callee records why its return value is untracked;
        // otherwise the callee kind tells.
        let origin = callee
            .origins
            .nearest(Slot { local: ret_local, path: Path::EMPTY })
            .unwrap_or(Origin {
                reason: callee.callee.untracked_return(),
                location: site.location,
            });

        if let Some(&root) = self.frames.top().roots.get(&dst.local) {
            self.write_tag(root, dst.path, &site);
        }
        self.untrack_range(dst.local, dst.path, origin);

        for (leaf, tag) in leaves {
            self.adopt(&mut callee, tag);
            self.derive(tag, Path::EMPTY, &dst.with_path(dst.path.join(leaf)), site.clone(), None);
        }

        self.free_frame(callee);
    }

    pub fn call_end(&mut self) {
        let frame = self.frames.pop();
        self.free_frame(frame);
    }

    /// Moves `tag`, and the ancestors only the callee's frame owned, to the
    /// caller's frame, so that a returned pointer outlives the callee.
    fn adopt(&mut self, callee: &mut Frame, tag: TagId) {
        let mut cur = Some(tag);
        while let Some(id) = cur {
            if !callee.owned.remove(&id) {
                break;
            }
            self.frames.top().owned.insert(id);
            cur = self.tags.get(&id).and_then(|t| t.parent);
        }
    }

    /// Releases what the popped `frame`'s entries held, then frees the tags
    /// it still owns.
    fn free_frame(&mut self, mut frame: Frame) {
        for id in frame.held() {
            self.release(id);
        }
        for id in frame.owned.drain() {
            if let Some(parent) = self.free_tag(id) {
                self.free_unheld(parent);
            }
        }
        self.frames.recycle(frame);
    }
}

impl Engine {
    /// Tag of pointer `var`, creating a fresh root (and reporting the lost
    /// lineage) if its value is untracked in the current frame.
    fn get_or_create_ptr_tag(&mut self, var: &NamedLocal, site: &Site) -> TagId {
        let slot = var.slot();
        let frame = self.frames.current();
        if let Some(id) = frame.shadow.get(slot) {
            return id;
        }

        let origin = frame.origins.nearest(slot).unwrap_or(Origin {
            reason: Reason::Unknown,
            location: site.location,
        });
        self.report_lost_lineage(var.name, origin, site);

        let tag_id = self.fresh_root(var.metadata(site.clone()), false);
        self.track(false, slot, tag_id);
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
    fn assign_untracked(&mut self, loc: NamedLocal, site: Site, reason: Reason) {
        if let Some(&root) = self.frames.top().roots.get(&loc.local) {
            self.write_tag(root, loc.path, &site);
        }
        self.untrack_range(loc.local, loc.path, Origin { reason, location: site.location });
    }

    /// `dst = &loc..`, covering `extent` of `loc` (`Range::ALL`: the same
    /// bytes as the pointer `loc` derives from, or the whole object).
    pub fn addr_of(&mut self, dst: NamedLocal, loc: NamedLocal, extent: Range, site: Site) {
        let extent = (extent != Range::ALL).then_some(extent);
        match loc.deref {
            None => {
                let root_id = self.root(&loc, &site, false);
                self.derive(root_id, loc.path, &dst, site, extent);
            }
            Some(rel) => {
                let src_tag = self.get_or_create_ptr_tag(&loc, &site);
                self.derive(src_tag, rel, &dst, site, extent);
            }
        }
    }

    pub fn ptr_copy(&mut self, dst: NamedLocal, src: NamedLocal, site: Site) {
        let src_tag = self.get_or_create_ptr_tag(&src, &site);
        self.derive(src_tag, src.deref.unwrap_or(Path::EMPTY), &dst, site, None);
    }

    /// `.. = *var..`, reading the bytes `at`.
    pub fn read(&mut self, var: NamedLocal, at: Range, site: Site) {
        let tag_id = self.get_or_create_ptr_tag(&var, &site);
        self.check_extent(tag_id, at, &site, ActionKind::Read);
        self.read_tag(tag_id, var.deref.unwrap_or(Path::EMPTY), &site);
    }

    /// `*var.. = ..`, writing the bytes `at`.
    pub fn write(&mut self, var: NamedLocal, at: Range, site: Site) {
        let tag_id = self.get_or_create_ptr_tag(&var, &site);
        self.check_extent(tag_id, at, &site, ActionKind::Write);
        self.write_tag(tag_id, var.deref.unwrap_or(Path::EMPTY), &site);
    }

    pub fn direct_write(&mut self, loc: NamedLocal, site: Site) {
        self.assign_untracked(loc, site, Reason::Assign);
    }

    /// `x = *p`: the value read from memory has no tag.
    pub fn load(&mut self, dst: NamedLocal, site: Site) {
        self.assign_untracked(dst, site, Reason::Load);
    }

    /// `p = a as *mut T`: a pointer made from an integer has no tag.
    pub fn from_int(&mut self, dst: NamedLocal, site: Site) {
        self.assign_untracked(dst, site, Reason::Integer);
    }

    /// `p = *q`, `p = (*q).f`: a pointer read from memory at `addr`, whose
    /// value is `value`. Derives from the tag stored there; with none, or a
    /// stale one, `p` is untracked, as by `load`.
    pub fn load_ptr(&mut self, dst: NamedLocal, addr: usize, value: usize, site: Site) {
        match self.heap_lookup(addr, value) {
            Entry::Current(tag) => self.derive(tag, Path::EMPTY, &dst, site, None),
            Entry::Stale => self.assign_untracked(dst, site, Reason::StaleMemory),
            Entry::None => match self.ptr_local_tag(addr, value, &site) {
                Some(tag) => self.derive(tag, Path::EMPTY, &dst, site, None),
                None => self.assign_untracked(dst, site, Reason::Load),
            },
        }
    }

    /// For a load at `addr` that shadow memory has nothing for: if `addr`
    /// is an address-taken pointer local's, the load is a use of that local
    /// (as `get_or_create_ptr_tag`, in the local's frame), and its tag is
    /// stored at `addr` for the loads that follow. `node = *begin` in a
    /// callee then shares the caller's `begin` (issue 5, changes.md 15).
    fn ptr_local_tag(&mut self, addr: usize, value: usize, site: &Site) -> Option<TagId> {
        let &(frame_id, local) = self.ptr_locals.get(&addr)?;
        let Some(index) = self.frames.index_of(frame_id) else {
            self.ptr_locals.remove(&addr);
            return None;
        };
        let slot = local.slot();
        let tag = match self.frames.at(index).shadow.get(slot) {
            Some(tag) => tag,
            None => {
                let origin = self.frames.at(index).origins.nearest(slot).unwrap_or(Origin {
                    reason: Reason::Unknown,
                    location: site.location,
                });
                self.report_lost_lineage(local.name, origin, site);
                let id = self.fresh_root(local.metadata(site.clone()), true);
                self.frames.top().owned.remove(&id);
                self.frames.at(index).owned.insert(id);
                self.retain(id);
                if let Some(replaced) = self.frames.at(index).track(slot, id) {
                    self.release(replaced);
                }
                id
            }
        };
        self.escape(tag);
        self.heap_insert(addr, HeapEntry { tag, value });
        Some(tag)
    }

    pub fn store_ptr(&mut self, addr: usize, value: usize, src: NamedLocal, site: Site) {
        let stored = self.store_ptr_in_memory(addr, value, src);
        self.assign_ptr_local(addr, stored, &site);
    }

    /// `store_ptr` of the address-taken pointer local `src` to its own
    /// address, after each assignment to it: the address is `src`'s.
    pub fn spill_ptr(&mut self, addr: usize, value: usize, src: NamedLocal, _site: Site) {
        let frame = self.frames.current().id;
        self.ptr_locals.insert(addr, (frame, src));
        self.store_ptr_in_memory(addr, value, src);
    }

    /// Records the tag of `src` at `addr`; returns it, if `src` has one.
    fn store_ptr_in_memory(&mut self, addr: usize, value: usize, src: NamedLocal) -> Option<TagId> {
        let tag = self.frames.current().shadow.get(src.slot());
        match tag {
            Some(tag) if self.tags.contains_key(&tag) => {
                self.escape(tag);
                self.heap_insert(addr, HeapEntry { tag, value });
                Some(tag)
            }
            _ => {
                self.heap_remove(addr);
                None
            }
        }
    }

    /// A pointer was stored at `addr` through memory: if `addr` is an
    /// address-taken pointer local's, the local now holds a child of
    /// `stored` (named after the local, in the local's frame), or nothing
    /// tracked if `stored` is `None`. `init(&raw mut q, p)` then gives `q`
    /// `p`'s lineage, and `*pp = &raw mut y` retargets `p`.
    fn assign_ptr_local(&mut self, addr: usize, stored: Option<TagId>, site: &Site) {
        let Some(&(frame_id, local)) = self.ptr_locals.get(&addr) else {
            return;
        };
        let Some(index) = self.frames.index_of(frame_id) else {
            self.ptr_locals.remove(&addr);
            return;
        };
        match stored {
            Some(src) => {
                // The local and its address are one pointer: loads from the
                // address must see the local's tag, not the stored one, or
                // the two views are siblings and a write through one
                // invalidates the other (issue 5, changes.md 25).
                let Some(id) = self.derive_in(index, src, &local, site.clone()) else {
                    return;
                };
                if let Some(value) = self.heap.get(&addr).map(|entry| entry.value) {
                    self.escape(id);
                    self.heap_insert(addr, HeapEntry { tag: id, value });
                }
            }
            None => {
                let origin = Origin { reason: Reason::Assign, location: site.location };
                let mut removed = Vec::new();
                self.frames.at(index).untrack_range(local.local, local.path, origin, &mut removed);
                for id in removed {
                    self.release(id);
                }
            }
        }
    }

    /// The address-taken pointer locals at addresses in `range`.
    fn ptr_locals_in(&self, lo: usize, hi: usize) -> Vec<usize> {
        self.ptr_locals.range(lo..hi).map(|(addr, _)| *addr).collect()
    }

    pub fn heap_copy(&mut self, dst_addr: usize, src_addr: usize, value: usize, _site: Site) {
        match self.heap_lookup(src_addr, value) {
            Entry::Current(tag) => {
                self.heap_insert(dst_addr, HeapEntry { tag, value });
                self.assign_ptr_local(dst_addr, Some(tag), &_site);
            }
            _ => {
                self.heap_remove(dst_addr);
                self.assign_ptr_local(dst_addr, None, &_site);
            }
        }
    }

    pub fn slot_copy(&mut self, dst: NamedLocal, src: NamedLocal, site: Site) {
        let (tracked, origins, fallback) = {
            let frame = self.frames.current();
            let below = |p: &Path| src.path.is_prefix_of(*p);
            (
                frame.shadow.entries(src.local).into_iter().filter(|(p, _)| below(p)).collect::<Vec<_>>(),
                frame.origins.entries(src.local).into_iter().filter(|(p, _)| below(p)).collect::<Vec<_>>(),
                frame.origins.nearest(src.slot()),
            )
        };

        let rel = |p: Path| dst.path.join(p.suffix_after(src.path));
        if tracked.is_empty() && origins.is_empty() {
            if let Some(origin) = fallback {
                self.untrack_range(dst.local, dst.path, origin);
            }
            return;
        }
        for (p, origin) in origins {
            self.frames.top().origins.insert(Slot { local: dst.local, path: rel(p) }, origin);
        }
        for (p, tag) in tracked {
            self.derive(tag, Path::EMPTY, &dst.with_path(rel(p)), site.clone(), None);
        }
    }

    pub fn extern_access(&mut self, var: NamedLocal, value: usize, kind: usize, site: Site) {
        if value == 0 {
            return;
        }
        match kind {
            0 => self.read(var, Range::ALL, site),
            1 => self.write(var, Range::ALL, site),
            _ => {
                if let Some(tag) = self.frames.current().shadow.get(var.slot()) {
                    self.access(tag, &site, ActionKind::Read);
                }
            }
        }
    }

    pub fn extern_free(&mut self, var: NamedLocal, value: usize, site: Site) {
        if value == 0 {
            return;
        }
        let Some(tag) = self.frames.current().shadow.get(var.slot()) else {
            return;
        };
        let Some(root) = self.tags.get(&tag).map(|t| t.root) else {
            return;
        };
        if !self.access(tag, &site, ActionKind::Write) {
            return;
        }

        let by = Metadata { name: "free", from: "free", site: site.clone() };
        self.watched_by_root.remove(&root);
        let victims: Vec<TagId> = self
            .valid_by_root
            .remove(&root)
            .map(|set| set.into_iter().collect())
            .unwrap_or_default();
        for id in victims {
            if let Some(tag) = self.tags.get_mut(&id) {
                tag.invalidate(by.clone(), site.clone());
            }
        }
    }

    pub fn fresh_ptr(&mut self, dst: NamedLocal, site: Site) {
        if let Some(&root) = self.frames.top().roots.get(&dst.local) {
            self.write_tag(root, dst.path, &site);
        }
        self.untrack_range(dst.local, dst.path, Origin { reason: Reason::Assign, location: site.location });
        let id = self.fresh_root(dst.metadata(site), true);
        self.escape(id);
        self.track(true, dst.slot(), id);
    }

    pub fn fresh_ptr_ptr(&mut self, dst: NamedLocal, addr: usize, inner_value: usize, site: Site) {
        let metadata = dst.metadata(site.clone());
        self.fresh_ptr(dst, site);
        let inner = self.fresh_root(metadata, true);
        self.escape(inner);
        self.heap_insert(addr, HeapEntry { tag: inner, value: inner_value });
    }

    pub fn foreign_ret(&mut self, dst: NamedLocal, site: Site) {
        self.assign_untracked(dst, site, Reason::ForeignCall);
    }

    pub fn mem_copy(&mut self, dst: usize, src: usize, n: usize, site: Site) {
        if n == 0 || dst == src {
            return;
        }
        let moved: Vec<(usize, HeapEntry)> =
            self.heap.range(src..src.saturating_add(n)).map(|(a, e)| (a - src, *e)).collect();
        let stale: Vec<usize> = self.heap.range(dst..dst.saturating_add(n)).map(|(a, _)| *a).collect();
        for addr in stale {
            self.heap_remove(addr);
        }
        for &(off, entry) in &moved {
            self.heap_insert(dst + off, entry);
        }
        // Pointer locals in the copied bytes take what was copied over them.
        for addr in self.ptr_locals_in(dst, dst.saturating_add(n)) {
            let stored = moved.iter().find(|(off, _)| dst + off == addr).map(|(_, e)| e.tag);
            self.assign_ptr_local(addr, stored, &site);
        }
    }

    /// The entry at `addr`, for the pointer `value` read there. A stale
    /// entry is dropped, so it is found stale once.
    fn heap_lookup(&mut self, addr: usize, value: usize) -> Entry {
        let Some(&entry) = self.heap.get(&addr) else {
            return Entry::None;
        };
        if !self.tags.contains_key(&entry.tag) {
            return Entry::None;
        }
        if entry.value == value {
            return Entry::Current(entry.tag);
        }
        self.heap_remove(addr);
        Entry::Stale
    }

    /// `tag` and its ancestors are now reachable from memory: the base frame
    /// owns them, so they outlive the frame that created them.
    fn escape(&mut self, tag: TagId) {
        let mut cur = Some(tag);
        while let Some(id) = cur {
            if self.frames.base().owned.contains(&id) {
                break;
            }
            for frame in self.frames.iter_mut() {
                frame.owned.remove(&id);
            }
            self.frames.base().owned.insert(id);
            cur = self.tags.get(&id).and_then(|t| t.parent);
        }
    }
}
