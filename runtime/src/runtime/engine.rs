use super::tag::{Tag, TagId};
use super::local::{NamedLocal, Site, Local};
use super::violation::{ActionKind, Violation};
use super::frames::{Frames, Frame};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub struct Engine {
    next_tag_id: TagId,
    tags: HashMap<TagId, Tag>,
    /// Valid tags of each root. A write can only invalidate tags sharing its
    /// root, and an invalidated tag never becomes valid again, so this is the
    /// complete set of candidates for invalidation.
    valid_by_root: HashMap<TagId, HashSet<TagId>>,
    frames: Frames,
    /// Violations detected since the last `take_violations`.
    violations: Vec<Violation>,
}

impl Engine {
    pub fn new() -> Self {
        Self {
            next_tag_id: TagId::default(),
            tags: HashMap::new(),
            valid_by_root: HashMap::new(),
            frames: Frames::new(),
            violations: Vec::new(),
        }
    }

    pub fn take_violations(&mut self) -> Vec<Violation> {
        std::mem::take(&mut self.violations)
    }
}

impl Engine {
    fn register_tag(&mut self, mut tag: Tag, set_root: bool) -> TagId {
        let tag_id = self.next_tag_id.next();
        
        if set_root { 
            tag.root = tag_id;
        }
        if tag.is_valid() {
            self.valid_by_root.entry(tag.root).or_default().insert(tag_id);
        }
        self.tags.insert(tag_id, tag);
        tag_id
    }

    fn root_frame(&mut self, lhs: bool) -> &mut Frame {
        if lhs {
            self.frames.top()
        } else {
            self.frames.current()
        }
    }

    fn root(&mut self, loc: NamedLocal, site: &Arc<Site>, lhs: bool) -> TagId {
        if let Some(&id) = self.root_frame(lhs).roots.get(&loc.local) {
            return id;
        }

        let metadata = loc.metadata(site.clone());

        let tag_id = self.register_tag(Tag {
            root: TagId::default(),
            parent: None,
            invby: None,
            metadata,
        }, true);

        self.root_frame(lhs).roots.insert(loc.local, tag_id);

        if lhs {
            self.frames.top().bind();
        }

        tag_id
    }

    fn derive(&mut self, src_id: TagId, dst: NamedLocal, site: Arc<Site>) {
        let src = &self.tags[&src_id];
        let root = src.root;
        let invby = src.invby.clone();

        let metadata = dst.metadata(site);
        
        let derived_tag = self.register_tag(Tag {
            root,
            parent: Some(src_id),
            invby,
            metadata,
        }, false);

        let frame = self.frames.top();
        frame.shadow.insert(dst.local, derived_tag);
        frame.bind();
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

    /// `tag_id` and all its ancestors.
    fn lineage(&self, tag_id: TagId) -> HashSet<TagId> {
        std::iter::successors(Some(tag_id), |id| self.tags[id].parent).collect()
    }

    fn access(&mut self, tag_id: TagId, site: &Arc<Site>, action: ActionKind) -> bool {
        let tag = &self.tags[&tag_id];

        if let Some((by_metadata, by_site)) = tag.invby.clone() {
            self.violations.push(
                Violation::new(tag.metadata.clone(), action, site.clone(), by_metadata, by_site)
            );
            return false;
        }
        true
    }

    fn read_tag(&mut self, tag_id: TagId, site: &Arc<Site>) {
        self.access(tag_id, site, ActionKind::Read);
    }

    fn write_tag(&mut self, tag_id: TagId, site: &Arc<Site>) {
        if !self.access(tag_id, site, ActionKind::Write) {
            return;
        }

        let (root, metadata) = {
            let tag = &self.tags[&tag_id];
            (tag.root, tag.metadata.clone())
        };

        let lineage = self.lineage(tag_id);
        let mut invalid_tags = Vec::new();

        if let Some(valid) = self.valid_by_root.get_mut(&root) {
            valid.retain(|id| lineage.contains(id) || {
                invalid_tags.push(*id);
                false
            });
        }

        for id in invalid_tags {
            if let Some(other) = self.tags.get_mut(&id) {
                other.invalidate(metadata.clone(), site.clone());
            }
        }
    }
}

impl Engine {
    pub fn call_begin(&mut self, nargs: usize) {
        self.frames.push(nargs);
    }

    /// Entry of an instrumented function. Claims the frame pushed by an
    /// instrumented caller's `call_begin`; otherwise the caller is not
    /// instrumented (FFI, function pointer, uninstrumented std code) and the
    /// function gets a fresh frame of its own.
    pub fn fn_entry(&mut self) {
        let top = self.frames.top();
        if top.pending {
            top.pending = false;
        } else {
            self.frames.push_foreign();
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

    pub fn call_ret(&mut self, dst: NamedLocal, site: Arc<Site>) {
        let mut callee = self.frames.pop();
        let ret_local = Local::new(0);

        let ret = callee.shadow.get(&ret_local).copied();

        match ret {
            Some(ret) => {
                self.adopt(&mut callee, ret);
                self.derive(ret, dst, site);
            }
            _ => {
                self.frames.top().shadow.remove(&dst.local);
            }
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
                }
            }
        }
    }
}

impl Engine {
    /// Tag of pointer `var`, creating a fresh root if it was never seen in
    /// the current frame (e.g. a parameter passed by an uninstrumented
    /// caller).
    fn get_or_create_ptr_tag(&mut self, var: &NamedLocal, site: &Arc<Site>) -> TagId {
        let frame = self.frames.current();
        if let Some(&id) = frame.shadow.get(&var.local) {
            return id;
        }

        let metadata = var.metadata(site.clone());
        let tag_id = self.register_tag(
            Tag {
                root: TagId::default(),
                parent: None,
                invby: None,
                metadata,
            },
            true,
        );

        let frame = self.frames.current();
        frame.shadow.insert(var.local, tag_id);
        tag_id
    }

    pub fn addr_of(&mut self, dst: NamedLocal, loc: NamedLocal, site: Arc<Site>) {
        let root_id = self.root(loc, &site, false);
        self.derive(root_id, dst, site);
    }

    pub fn ptr_copy(&mut self, dst: NamedLocal, src: NamedLocal, site: Arc<Site>) {
        let src_tag = self.get_or_create_ptr_tag(&src, &site);
        self.derive(src_tag, dst, site);
    }

    pub fn read(&mut self, var: NamedLocal, site: Arc<Site>) {
        let tag_id = self.get_or_create_ptr_tag(&var, &site);
        self.read_tag(tag_id, &site);
    }

    pub fn write(&mut self, var: NamedLocal, site: Arc<Site>) {
        let tag_id = self.get_or_create_ptr_tag(&var, &site);
        self.write_tag(tag_id, &site);
    }

    pub fn direct_write(&mut self, loc: NamedLocal, site: Arc<Site>) {
        let root_id = self.root(loc, &site, true);
        self.write_tag(root_id, &site);
    }
}
