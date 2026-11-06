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
    /// Holders of this tag: frame entries (`shadow`, `roots`) and child tags.
    /// At zero the tag can never be reached again and is freed.
    pub(super) refs: u32,
}

impl Tag {
    pub(super) fn is_valid(&self) -> bool {
        self.invby.is_none()
    }

    pub(super) fn invalidate(&mut self, by_metadata: Metadata, site: Arc<Site>) {
        self.invby = Some((by_metadata, site));
    }
}
