use super::tag::{TagId, Tag};
use super::violation::{Violation, ActionKind};
use super::target::{NamedTarget, Target, Site};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Default)]
pub struct Engine {
    next_tag_id: TagId,
    tags: HashMap<TagId, Tag>,
    roots: HashMap<Target, TagId>,
    shadow: HashMap<Target, TagId>,
    violations: Vec<Violation>,
}

impl Engine {
    pub fn new() -> Self {
        Self::default()
    }
    
    pub fn flush_violations(&mut self) -> Vec<Violation> {
        std::mem::take(&mut self.violations)
    }

    // Get a target from a given TagId, used for logging
    // O(n) over all targets (shadow + roots) (possibly optimize in the future)
    pub fn get_target(&self, tag_id: TagId) -> Option<&Target> {
        self.shadow
            .iter()
            .chain(self.roots.iter())
            .find(|&(_, &shadow_id)| shadow_id == tag_id)
            .map(|(target, _)| target)
    }
}

impl Engine {
    fn register_tag(&mut self, tag: Tag) -> TagId {
        let tag_id = self.next_tag_id.next();
        self.tags.insert(tag_id, tag);
        tag_id
    }

    fn root(&mut self, loc: NamedTarget, site: &Arc<Site>) -> TagId {
        if let Some(&id) = self.roots.get(&loc.target) {
            return id;
        }

        let loc = loc.create_target(site.clone());

        let tag_id = self.register_tag(Tag {
            target: loc.clone(),
            parent: None,
            invby: None,
        });

        self.roots.insert(loc, tag_id);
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
        self.shadow.insert(dst, derived_tag);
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
        let tag = &self.tags[&tag_id];
        if let Some((wt, ws)) = tag.invby.clone() {
            self.violations.push(Violation::new(tag_id, action, site, wt, ws));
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
                other.invalidate(tag_id, site.clone());
            }
        }
    }
}

impl Engine {
    pub fn addr_of(&mut self, dst: NamedTarget, loc: NamedTarget, site: Arc<Site>) {
        let root_id = self.root(loc, &site);
        self.derive(root_id, dst, site);
    }

    pub fn ptr_copy(&mut self, dst: NamedTarget, src: NamedTarget, site: Arc<Site>) {
        let src_tag = self.shadow[&src.target];
        self.derive(src_tag, dst, site);
    }

    pub fn read(&mut self, var: NamedTarget, site: Arc<Site>) {
        let tag_id = self.shadow[&var.target];
        self.read_tag(tag_id, &site);
    }

    pub fn write(&mut self, var: NamedTarget, site: Arc<Site>) {
        let tag_id = self.shadow[&var.target];
        self.write_tag(tag_id, &site);
    }

    pub fn direct_write(&mut self, loc: NamedTarget, site: Arc<Site>) {
        let root_id = self.root(loc, &site);
        self.write_tag(root_id, &site);
    }
}
