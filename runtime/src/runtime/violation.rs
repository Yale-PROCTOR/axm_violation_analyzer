use super::tag::TagId;
use super::target::Site;
use std::sync::Arc;

pub struct Violation {
    pub tag_id: TagId,
    pub access: ActionKind,
    pub site: Arc<Site>,
    pub by_tag: TagId,
    pub by_site: Arc<Site>,
}

impl Violation {
    pub(super) fn new(tag_id: TagId, access: ActionKind, site: Arc<Site>, by_tag: TagId, by_site: Arc<Site>) -> Self {
        Self {
            tag_id, access, site, by_tag, by_site
        }
    }
}

pub enum ActionKind {
    Read,
    Write,
}
