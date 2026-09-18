use super::tag::{TagId, Tag};
use super::violation::{Violation, ActionKind};
use std::collections::HashMap;

#[derive(Default)]
pub struct Engine {
    next_tag_id: TagId,
    tags: HashMap<TagId, Tag>,
    roots: HashMap<String, TagId>,
    shadow: HashMap<String, TagId>,
    violations: Vec<Violation>,
}

impl Engine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn violations(&self) -> &Vec<Violation> {
        &self.violations
    }
}

impl Engine {
    fn register_tag(&mut self, tag: Tag) -> TagId {
        let tag_id = self.next_tag_id.next();
        self.tags.insert(tag_id, tag);
        tag_id
    }

    fn root(&mut self, loc: String) -> TagId {
        if let Some(&id) = self.roots.get(&loc) {
            return id;
        }

        let tag_id = self.register_tag(Tag {
            target: loc.clone(),
            created_at: "root".into(),
            ..Tag::default()
        });

        self.roots.insert(loc, tag_id);
        tag_id
    }

    fn derive(&mut self, src_id: TagId, site: String) -> TagId {
        let src = &self.tags[&src_id];

        self.register_tag(Tag {
            target: src.target.clone(),
            parent: Some(src_id),
            created_at: site,
            invby: src.invby.clone(),
            ..Tag::default()
        })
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

    fn access(&mut self, tag_id: TagId, site: String, action: ActionKind) -> bool {
        let tag = &self.tags[&tag_id];
        if let Some((wt, ws)) = tag.invby.clone() {
            self.violations.push(Violation::new(tag_id, action, site, wt, ws));
            return false;
        }
        true
    }

    fn read_tag(&mut self, tag_id: TagId, site: String) {
        self.access(tag_id, site, ActionKind::Read);
    }

    fn write_tag(&mut self, tag_id: TagId, site: String) {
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
    pub fn addr_of(&mut self, dst: String, loc: String, site: String) {
        let root_id = self.root(loc);
        let derived_tag = self.derive(root_id, site);
        
        self.shadow.insert(dst, derived_tag);
    }

    pub fn ptr_copy(&mut self, dst: String, src: String, site: String) {
        let src_tag = self.shadow[&src];
        let derived_tag = self.derive(src_tag, site);

        self.shadow.insert(dst, derived_tag);
    }

    pub fn read(&mut self, var: String, site: String) {
        let tag_id = self.shadow[&var];
        self.read_tag(tag_id, site);
    }

    pub fn write(&mut self, var: String, site: String) {
        let tag_id = self.shadow[&var];
        self.write_tag(tag_id, site);
    }

    pub fn direct_write(&mut self, loc: String, site: String) {
        let root_id = self.root(loc);
        self.write_tag(root_id, site);
    }
}
