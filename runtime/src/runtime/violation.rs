use super::local::{Site, Metadata};
use std::sync::Arc;

pub struct Violation {
    /// Snapshot of the accessed tag, so reporting does not depend on the
    /// tag still being alive in the engine.
    pub tag: Metadata,
    pub access: ActionKind,
    pub site: Arc<Site>,
    pub by_metadata: Metadata,
    pub by_site: Arc<Site>,
}

impl Violation {
    pub(super) fn new(tag: Metadata, access: ActionKind, site: Arc<Site>, by_metadata: Metadata, by_site: Arc<Site>) -> Self {
        Self {
            tag, access, site, by_metadata, by_site
        }
    }
}

pub enum ActionKind {
    Read,
    Write,
}
