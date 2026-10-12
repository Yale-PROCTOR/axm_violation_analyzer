use super::tag::TagId;
use super::local::{Site, Metadata};
use std::sync::Arc;

pub struct Violation {
    pub tag_id: TagId,
    pub access: ActionKind,
    pub site: Arc<Site>,
    pub by_metadata: Metadata,
    pub by_site: Arc<Site>,
}

impl Violation {
    pub(super) fn new(tag_id: TagId, access: ActionKind, site: Arc<Site>, by_metadata: Metadata, by_site: Arc<Site>) -> Self {
        Self {
            tag_id, access, site, by_metadata, by_site
        }
    }
}

pub enum ActionKind {
    Read,
    Write,
}
