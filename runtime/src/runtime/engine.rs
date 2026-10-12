use super::tag::{Tag, TagId};
use super::target::{NamedTarget, Site, Local, Target};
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

    // Get a target from a given TagId, used for logging
    // O(n) over all targets (shadow + roots) (possibly optimize in the future)
    pub fn get_target(&self, tag_id: TagId) -> Option<&Target> {
        for frame in &self.frames.0 {
            let result = frame.shadow
                .iter()
                .chain(frame.roots.iter())
                .find(|&(_, &shadow_id)| shadow_id == tag_id)
                .map(|(target, _)| target);

            if result.is_some() {
                return result;
            }
        }
        None
    }
}

impl Engine {
    fn register_tag(&mut self, tag: Tag) -> TagId {
        let tag_id = self.next_tag_id.next();
        self.tags.insert(tag_id, tag);
        tag_id
    }

    fn root(&mut self, loc: NamedTarget, site: &Arc<Site>) -> TagId {
        if let Some(&id) = self.frames.top().roots.get(&loc.target) {
            return id;
        }

        let loc = loc.create_target(site.clone());

        let tag_id = self.register_tag(Tag {
            target: loc.clone(),
            parent: None,
            invby: None,
        });

        let frame = self.frames.top();
        frame.roots.insert(loc, tag_id);
        frame.bind();

        tag_id
    }


    fn derive(&mut self, src_id: TagId, dst: NamedTarget, site: Arc<Site>) {
        let src = &self.tags[&src_id];
        
        let derived_tag = self.register_tag(Tag {
            target: src.target.clone(),
            parent: Some(src_id),
            invby: src.invby.clone()
        });

        let dst = dst.create_target(site);

        let frame = self.frames.top();
        frame.shadow.insert(dst, derived_tag);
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

    fn access(&mut self, tag_id: TagId, site: Arc<Site>, action: ActionKind) -> bool {
        let frame = self.frames.top();

        let tag = &self.tags[&tag_id];
        if let Some((wt, ws)) = tag.invby.clone() {
            frame.violations.push(
                Violation::new(tag_id, action, site, wt, ws)
            );
            return false;
        }
        true
    }

    fn read_tag(&mut self, tag_id: TagId, site: &Arc<Site>) {
        self.access(tag_id, site.clone(), ActionKind::Read);
    }

    fn write_tag(&mut self, tag_id: TagId, site: &Arc<Site>) {
        let target = self.tags[&tag_id].target.clone();
        if !self.access(tag_id, site.clone(), ActionKind::Write) {
            return;
        }

        let invalid_tags: Vec<TagId> = self.tags
            .iter()
            .filter(|&(&other_id, other)| {
                other_id != tag_id
                    && other.is_valid()
                    && other.target == target
                    && !self.is_ancestor(other_id, tag_id)
            })
            .map(|(&other_id, _)| other_id)
            .collect();


        for id in invalid_tags {
            if let Some(other) = self.tags.get_mut(&id) {
                // TODO: tag_id could be an invalid reference here. Either adopt the tag or pass metadata by value
                other.invalidate(tag_id, site.clone());
            }
        }
    }
}

impl Engine {
    pub fn call_begin(&mut self, nargs: u32) {
        self.frames.push(nargs);
    }

    pub fn call_ret(&mut self, dst: NamedTarget, site: Arc<Site>) -> Vec<Violation> {
        let mut callee = self.frames.pop();
        let ret_target = Target { local: Local::new(0), metadata: None };

        let ret = callee.shadow.get(&ret_target).copied();

        match ret {
            Some(ret) => {
                self.adopt(&mut callee, ret);
                self.derive(ret, dst, site);
            }
            _ => {
                self.frames.top().shadow.remove(&dst.target);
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
    pub fn addr_of(&mut self, dst: NamedTarget, loc: NamedTarget, site: Arc<Site>) {
        let frame = self.frames.current();
        let root_id = frame.roots[&loc.target];
        self.derive(root_id, dst, site);
    }

    pub fn ptr_copy(&mut self, dst: NamedTarget, src: NamedTarget, site: Arc<Site>) {
        let frame = self.frames.current();
        let src_tag = frame.shadow[&src.target];
        self.derive(src_tag, dst, site);
    }

    pub fn read(&mut self, var: NamedTarget, site: Arc<Site>) {
        let frame = self.frames.current();
        let tag_id = frame.shadow[&var.target];
        self.read_tag(tag_id, &site);
    }

    pub fn write(&mut self, var: NamedTarget, site: Arc<Site>) {
        let frame = self.frames.current();
        let tag_id = frame.shadow[&var.target];
        self.write_tag(tag_id, &site);
    }

    pub fn direct_write(&mut self, loc: NamedTarget, site: Arc<Site>) {
        let root_id = self.root(loc, &site);
        self.write_tag(root_id, &site);
    }
}
