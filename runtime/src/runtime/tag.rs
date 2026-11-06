use super::local::{Metadata, Site};
use std::sync::Arc;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TagId(u64);

impl TagId {
    pub(super) fn next(&mut self) -> Self {
        let current = *self;
        self.0 += 1;
        current
    }
}

pub struct Tag {
    pub(super) root: TagId,
    pub(super) parent: Option<TagId>,
    pub(super) invby: Option<(Metadata, Arc<Site>)>,
    pub metadata: Metadata,
    /// Frame entries (`shadow`, `roots`) holding this tag. At zero, nothing
    /// can access the tag any more: it only links its children to its parent.
    pub(super) holds: u32,
    /// Child tags whose `parent` is this tag. Freed when both counts are zero.
    pub(super) children: u32,
}

impl Tag {
    pub(super) fn is_valid(&self) -> bool {
        self.invby.is_none()
    }

    pub(super) fn invalidate(&mut self, by_metadata: Metadata, site: Arc<Site>) {
        self.invby = Some((by_metadata, site));
    }
}
