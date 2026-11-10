use super::frames::{CalleeKind, Frame, Frames};
use super::local::{Local, Metadata, NamedLocal, Site, Slot};
use super::path::Path;
use super::tag::{Tag, TagId};
use super::violation::{ActionKind, LostLineage, Origin, Reason, Violation};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::panic::Location;
use std::sync::Arc;

#[derive(Clone, Copy)]
struct HeapEntry {
    tag: TagId,
    value: usize,
}

pub struct Engine {
    next_tag_id: TagId,
    tags: HashMap<TagId, Tag>,
    valid_by_root: HashMap<TagId, HashSet<TagId>>,
    frames: Frames,
    violations: Vec<Violation>,
    lost_lineage: Vec<LostLineage>,
    reported: HashSet<(Reason, &'static Location<'static>)>,
    heap: BTreeMap<usize, HeapEntry>,
}

impl Engine {
    pub fn new() -> Self {
        Self {
            next_tag_id: TagId::default(),
            tags: HashMap::new(),
            valid_by_root: HashMap::new(),
            frames: Frames::new(),
            violations: Vec::new(),
            lost_lineage: Vec::new(),
            reported: HashSet::new(),
            heap: BTreeMap::new(),
        }
    }

    pub fn take_violations(&mut self) -> Vec<Violation> {
        std::mem::take(&mut self.violations)
    }

    pub fn take_lost_lineage(&mut self) -> Vec<LostLineage> {
        std::mem::take(&mut self.lost_lineage)
    }

    pub fn live_tags(&self) -> usize {
        self.tags.len()
    }
}

impl Engine {
    fn register_tag(&mut self, mut tag: Tag, set_root: bool, on_top: bool) -> TagId {
        let tag_id = self.next_tag_id.next();
        
        if set_root { 
            tag.root = tag_id;
        }
        if tag.is_valid() {
            self.valid_by_root.entry(tag.root).or_default().insert(tag_id);
        }
        self.tags.insert(tag_id, tag);
        self.root_frame(on_top).owned.insert(tag_id);
        tag_id
    }

    fn root_frame(&mut self, lhs: bool) -> &mut Frame {
        if lhs {
            self.frames.top()
        } else {
            self.frames.current()
        }
    }

    fn fresh_root(&mut self, metadata: super::local::Metadata, on_top: bool) -> TagId {
        self.register_tag(
            Tag {
                root: TagId::default(),
                parent: None,
                invby: None,
                path: Path::EMPTY,
                written: false,
                foreign_read: None,
                metadata,
            },
            true,
            on_top,
        )
    }

    fn root(&mut self, loc: &NamedLocal, site: &Arc<Site>, lhs: bool) -> TagId {
        if let Some(&id) = self.root_frame(lhs).roots.get(&loc.local) {
            return id;
        }

        let id = self.fresh_root(loc.metadata(site.clone()), lhs);
        self.root_frame(lhs).roots.insert(loc.local, id);
        id
    }

    fn derive(&mut self, src_id: TagId, extra: Path, dst: &NamedLocal, site: Arc<Site>) {
        let metadata = dst.metadata(site);
        
        let derived = match self.tags.get(&src_id) {
            Some(src) => {
                let (root, invby, path) = (src.root, src.invby.clone(), src.path.join(extra));
                self.register_tag(
                    Tag { root, parent: Some(src_id), invby, path, written: false, foreign_read: None, metadata },
                    false,
                    true,
                )
            }
            None => self.fresh_root(metadata, true),
        };

        self.frames.top().track(dst.slot(), derived);
    }

    fn adopt(&mut self, callee: &mut Frame, ret: TagId) {
        let caller = self.frames.top();

        let mut cur = Some(ret);

        while let Some(id) = cur {
            if !callee.owned.remove(&id) {
                break;
            }
            caller.owned.insert(id);
            cur = self.tags.get(&id).and_then(|t| t.parent);
        }
    }

    fn lineage(&self, tag_id: TagId) -> HashSet<TagId> {
        std::iter::successors(Some(tag_id), |id| self.tags.get(id).and_then(|t| t.parent)).collect()
    }

    fn access(&mut self, tag_id: TagId, site: &Arc<Site>, action: ActionKind) -> bool {
        let Some(tag) = self.tags.get(&tag_id) else {
            return true;
        };

        if let Some((by_metadata, by_site)) = tag.invby.clone() {
            self.violations.push(Violation::new(
                tag.metadata.clone(),
                action,
                site.clone(),
                by_metadata,
                by_site,
            ));
            return false;
        }
        true
    }

    fn read_tag(&mut self, tag_id: TagId, rel: Path, site: &Arc<Site>) {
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

        if let Some(valid) = self.valid_by_root.get_mut(&root) {
            let tags = &self.tags;
            valid.retain(|id| {
                if lineage.contains(id) {
                    return true;
                }
                match tags.get(id) {
                    Some(t) if t.path.overlaps(accessed) => {
                        if t.written {
                            invalid_tags.push(*id);
                            false
                        } else {
                            if t.foreign_read.is_none() {
                                to_mark.push(*id);
                            }
                            true
                        }
                    }
                    _ => true,
                }
            });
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

    fn write_tag(&mut self, tag_id: TagId, rel: Path, site: &Arc<Site>) {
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
                    site.clone(),
                    by_metadata,
                    by_site,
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
            if let Some(other) = self.tags.get_mut(&id) {
                other.invalidate(metadata.clone(), site.clone());
            }
        }

        for id in lineage {
            if let Some(t) = self.tags.get_mut(&id) {
                t.written = true;
            }
        }
    }
}

impl Engine {
    pub fn call_begin(&mut self, _nargs: usize, callee: usize) {
        self.frames.push(CalleeKind::from_code(callee));
    }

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
            if !frame.has_local(param) {
                frame.untrack_range(param, Path::EMPTY, Origin { reason, location });
            }
        }
    }

    pub fn fn_exit(&mut self) {
        if self.frames.top().foreign {
            let frame = self.frames.pop();
            self.free_frame(frame);
        }
    }

    pub fn call_ret(&mut self, dst: NamedLocal, site: Arc<Site>) {
        let mut callee = self.frames.pop();
        let ret_local = Local::new(0);

        if let Some(rel) = dst.deref {
            let tag = self.get_or_create_ptr_tag(&dst, &site);
            self.write_tag(tag, rel, &site);
            self.free_frame(callee);
            return;
        }

        let leaves = callee.shadow.entries(ret_local);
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
        self.frames.top().untrack_range(dst.local, dst.path, origin);

        for (leaf, tag) in leaves {
            self.adopt(&mut callee, tag);
            self.derive(tag, Path::EMPTY, &dst.with_path(dst.path.join(leaf)), site.clone());
        }

        self.free_frame(callee);
    }

    pub fn call_end(&mut self) {
        let frame = self.frames.pop();
        self.free_frame(frame);
    }

    fn free_frame(&mut self, frame: Frame) {
        for id in frame.owned {
            if let Some(tag) = self.tags.remove(&id) {
                if let Some(valid) = self.valid_by_root.get_mut(&tag.root) {
                    valid.remove(&id);
                    if valid.is_empty() {
                        self.valid_by_root.remove(&tag.root);
                    }
                }
            }
        }
    }
}

impl Engine {
    fn get_or_create_ptr_tag(&mut self, var: &NamedLocal, site: &Arc<Site>) -> TagId {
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
        self.frames.current().track(slot, tag_id);
        tag_id
    }

    fn report_lost_lineage(&mut self, name: &'static str, origin: Origin, first_use: &Arc<Site>) {
        if origin.reason == Reason::ExternParam {
            return;
        }
        if self.reported.insert((origin.reason, origin.location)) {
            self.lost_lineage.push(LostLineage { name, origin, first_use: first_use.clone() });
        }
    }

    fn assign_untracked(&mut self, loc: NamedLocal, site: Arc<Site>, reason: Reason) {
        if let Some(&root) = self.frames.top().roots.get(&loc.local) {
            self.write_tag(root, loc.path, &site);
        }
        self.frames
            .top()
            .untrack_range(loc.local, loc.path, Origin { reason, location: site.location });
    }

    pub fn addr_of(&mut self, dst: NamedLocal, loc: NamedLocal, site: Arc<Site>) {
        match loc.deref {
            None => {
                let root_id = self.root(&loc, &site, false);
                self.derive(root_id, loc.path, &dst, site);
            }
            Some(rel) => {
                let src_tag = self.get_or_create_ptr_tag(&loc, &site);
                self.derive(src_tag, rel, &dst, site);
            }
        }
    }

    pub fn ptr_copy(&mut self, dst: NamedLocal, src: NamedLocal, site: Arc<Site>) {
        let src_tag = self.get_or_create_ptr_tag(&src, &site);
        self.derive(src_tag, src.deref.unwrap_or(Path::EMPTY), &dst, site);
    }

    pub fn leaf_copy(&mut self, dst: NamedLocal, src: NamedLocal, site: Arc<Site>) {
        let slot = src.slot();
        let frame = self.frames.current();
        match frame.shadow.get(slot) {
            Some(tag) => self.derive(tag, Path::EMPTY, &dst, site),
            None => {
                let origin = frame.origins.nearest(slot).unwrap_or(Origin {
                    reason: Reason::Unknown,
                    location: site.location,
                });
                self.frames.top().untrack_range(dst.local, dst.path, origin);
            }
        }
    }

    pub fn read(&mut self, var: NamedLocal, site: Arc<Site>) {
        let tag_id = self.get_or_create_ptr_tag(&var, &site);
        self.read_tag(tag_id, var.deref.unwrap_or(Path::EMPTY), &site);
    }

    pub fn write(&mut self, var: NamedLocal, site: Arc<Site>) {
        let tag_id = self.get_or_create_ptr_tag(&var, &site);
        self.write_tag(tag_id, var.deref.unwrap_or(Path::EMPTY), &site);
    }

    pub fn direct_write(&mut self, loc: NamedLocal, site: Arc<Site>) {
        self.assign_untracked(loc, site, Reason::Assign);
    }

    pub fn load(&mut self, dst: NamedLocal, site: Arc<Site>) {
        self.assign_untracked(dst, site, Reason::Load);
    }

    pub fn load_ptr(&mut self, dst: NamedLocal, addr: usize, value: usize, site: Arc<Site>) {
        match self.heap_lookup(addr, value) {
            Some(tag) => self.derive(tag, Path::EMPTY, &dst, site),
            None => self.assign_untracked(dst, site, Reason::Load),
        }
    }

    pub fn store_ptr(&mut self, addr: usize, value: usize, src: NamedLocal, _site: Arc<Site>) {
        let tag = self.frames.current().shadow.get(src.slot());
        match tag {
            Some(tag) if self.tags.contains_key(&tag) => {
                self.escape(tag);
                self.heap.insert(addr, HeapEntry { tag, value });
            }
            _ => {
                self.heap.remove(&addr);
            }
        }
    }

    pub fn heap_copy(&mut self, dst_addr: usize, src_addr: usize, value: usize, _site: Arc<Site>) {
        match self.heap_lookup(src_addr, value) {
            Some(tag) => {
                self.heap.insert(dst_addr, HeapEntry { tag, value });
            }
            None => {
                self.heap.remove(&dst_addr);
            }
        }
    }

    pub fn slot_copy(&mut self, dst: NamedLocal, src: NamedLocal, site: Arc<Site>) {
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
                self.frames.top().untrack_range(dst.local, dst.path, origin);
            }
            return;
        }
        for (p, origin) in origins {
            self.frames.top().origins.insert(Slot { local: dst.local, path: rel(p) }, origin);
        }
        for (p, tag) in tracked {
            self.derive(tag, Path::EMPTY, &dst.with_path(rel(p)), site.clone());
        }
    }

    pub fn extern_access(&mut self, var: NamedLocal, value: usize, kind: usize, site: Arc<Site>) {
        if value == 0 {
            return;
        }
        match kind {
            0 => self.read(var, site),
            1 => self.write(var, site),
            _ => {
                if let Some(tag) = self.frames.current().shadow.get(var.slot()) {
                    self.access(tag, &site, ActionKind::Read);
                }
            }
        }
    }

    pub fn extern_free(&mut self, var: NamedLocal, value: usize, site: Arc<Site>) {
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

        let by = Metadata { name: "free", site: site.clone() };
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

    pub fn fresh_ptr(&mut self, dst: NamedLocal, site: Arc<Site>) {
        if let Some(&root) = self.frames.top().roots.get(&dst.local) {
            self.write_tag(root, dst.path, &site);
        }
        self.frames.top().untrack_range(
            dst.local,
            dst.path,
            Origin { reason: Reason::Assign, location: site.location },
        );
        let id = self.fresh_root(dst.metadata(site), true);
        self.escape(id);
        self.frames.top().track(dst.slot(), id);
    }

    pub fn fresh_ptr_ptr(&mut self, dst: NamedLocal, addr: usize, inner_value: usize, site: Arc<Site>) {
        let metadata = dst.metadata(site.clone());
        self.fresh_ptr(dst, site);
        let inner = self.fresh_root(metadata, true);
        self.escape(inner);
        self.heap.insert(addr, HeapEntry { tag: inner, value: inner_value });
    }

    pub fn foreign_ret(&mut self, dst: NamedLocal, site: Arc<Site>) {
        self.assign_untracked(dst, site, Reason::ForeignCall);
    }

    pub fn mem_copy(&mut self, dst: usize, src: usize, n: usize, _site: Arc<Site>) {
        if n == 0 || dst == src {
            return;
        }
        let moved: Vec<(usize, HeapEntry)> =
            self.heap.range(src..src.saturating_add(n)).map(|(a, e)| (a - src, *e)).collect();
        let stale: Vec<usize> = self.heap.range(dst..dst.saturating_add(n)).map(|(a, _)| *a).collect();
        for addr in stale {
            self.heap.remove(&addr);
        }
        for (off, entry) in moved {
            self.heap.insert(dst + off, entry);
        }
    }

    fn heap_lookup(&self, addr: usize, value: usize) -> Option<TagId> {
        let entry = self.heap.get(&addr)?;
        (entry.value == value && self.tags.contains_key(&entry.tag)).then_some(entry.tag)
    }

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
