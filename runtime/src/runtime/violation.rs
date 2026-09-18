use super::tag::TagId;
use std::fmt;

pub struct Violation {
    tag_id: TagId,
    access: ActionKind,
    site: String,
    by_tag: TagId,
    by_site: String,
}

impl Violation {
    pub(super) fn new(tag_id: TagId, access: ActionKind, site: String, by_tag: TagId, by_site: String) -> Self {
        Self {
            tag_id, access, site, by_tag, by_site
        }
    }
}

impl fmt::Display for Violation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "[AXM] {} at {} through {} invalidated by write through {} at {}",
            self.access, self.site, self.tag_id, self.by_tag, self.by_site
        )
    }
}

pub(super) enum ActionKind {
    Read,
    Write,
}

impl fmt::Display for ActionKind {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            ActionKind::Read => write!(f, "Read"),
            ActionKind::Write => write!(f, "Write"),
        }
    }
}
