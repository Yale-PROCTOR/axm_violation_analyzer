use super::tag::TagId;
use super::target::Site;
use std::sync::Arc;

pub struct Violation {
    tag_id: TagId,
    access: ActionKind,
    site: Arc<Site>,
    by_tag: TagId,
    by_site: Arc<Site>,
}

impl Violation {
    pub(super) fn new(tag_id: TagId, access: ActionKind, site: Arc<Site>, by_tag: TagId, by_site: Arc<Site>) -> Self {
        Self {
            tag_id, access, site, by_tag, by_site
        }
    }
}

pub(super) enum ActionKind {
    Read,
    Write,
}
