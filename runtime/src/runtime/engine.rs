use super::tag::{Tag, TagId};
use super::local::{NamedLocal, Site, Local};
use super::violation::{ActionKind, Violation};
use super::frames::{Frames, Frame};
use std::collections::HashMap;
use std::sync::Arc;

pub struct Engine {
    next_tag_id: TagId,
    tags: HashMap<TagId, Tag>,
    frames: Frames,
}

impl Engine {
    pub fn new() -> Self {
        Self {
            next_tag_id: TagId::default(),
            tags: HashMap::new(),
            frames: Frames::new(),
        }
    }

    pub fn get_tag(&self, tag_id: TagId) -> Option<&Tag> {
        self.tags.get(&tag_id)
    }
}

impl Engine {
    fn register_tag(&mut self, mut tag: Tag, set_root: bool) -> TagId {
        let tag_id = self.next_tag_id.next();
        
        if set_root { 
            tag.root = tag_id;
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

    fn is_ancestor(&self, tag_id: TagId, other_id: TagId) -> bool {
        let mut current = Some(other_id);
        while let Some(current_tag) = current {
            if current_tag == tag_id {
                return true;
            }
            current = self.tags[&current_tag].parent;
        }
        false
    }

    fn access(&mut self, tag_id: TagId, site: &Arc<Site>, action: ActionKind) -> bool {
        let frame = self.frames.top();

        let tag = &self.tags[&tag_id];

        if let Some((by_metadata, by_site)) = tag.invby.clone() {
            frame.violations.push(
                Violation::new(tag_id, action, site.clone(), by_metadata, by_site)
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

        let invalid_tags: Vec<TagId> = self.tags
            .iter()
            .filter(|&(&other_id, other)| {
                other_id != tag_id
                    && other.is_valid()
                    && other.root == root
                    && !self.is_ancestor(other_id, tag_id)
            })
            .map(|(&other_id, _)| other_id)
            .collect();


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

    pub fn call_ret(&mut self, dst: NamedLocal, site: Arc<Site>) -> Vec<Violation> {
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

        self.free_frame(callee)
    }

    pub fn call_end(&mut self) -> Vec<Violation> {
        let frame = self.frames.pop();
        self.free_frame(frame)
    }

    fn free_frame(&mut self, frame: Frame) -> Vec<Violation> {
        for id in frame.owned {
            self.tags.remove(&id);
        }
        frame.violations
    }
}

impl Engine {
    pub fn addr_of(&mut self, dst: NamedLocal, loc: NamedLocal, site: Arc<Site>) {
        let root_id = self.root(loc, &site, false);
        self.derive(root_id, dst, site);
    }

    pub fn ptr_copy(&mut self, dst: NamedLocal, src: NamedLocal, site: Arc<Site>) {
        let frame = self.frames.current();
        let src_tag = frame.shadow[&src.local];
        self.derive(src_tag, dst, site);
    }

    pub fn read(&mut self, var: NamedLocal, site: Arc<Site>) {
        let frame = self.frames.current();
        let tag_id = frame.shadow[&var.local];
        self.read_tag(tag_id, &site);
    }

    pub fn write(&mut self, var: NamedLocal, site: Arc<Site>) {
        let frame = self.frames.current();
        let tag_id = frame.shadow[&var.local];
        self.write_tag(tag_id, &site);
    }

    pub fn direct_write(&mut self, loc: NamedLocal, site: Arc<Site>) {
        let root_id = self.root(loc, &site, true);
        self.write_tag(root_id, &site);
    }
}
