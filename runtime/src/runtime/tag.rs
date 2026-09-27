use super::target::{Target, Site};
use std::sync::Arc;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct TagId(u32);

impl TagId {
    pub(super) fn new() -> Self {
        Self(0)
    }
    
    pub(super) fn next(&mut self) -> Self {
        let current = *self;
        self.0 += 1;
        current
    }
}

pub(super) struct Tag {
    pub(super) target: Target,
    pub(super) parent: Option<TagId>,
    pub(super) invby: Option<(TagId, Arc<Site>)>,
}

impl Tag {
    pub(super) fn is_valid(&self) -> bool {
        self.invby.is_none()
    }

    pub(super) fn invalidate(&mut self, tag_id: TagId, site: Arc<Site>) {
        self.invby = Some((tag_id, site));
    }
}
