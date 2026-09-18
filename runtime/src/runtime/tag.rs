use std::fmt;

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

impl fmt::Display for TagId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "tag#{}", self.0)
    }
}

#[derive(Default)]
pub(super) struct Tag {
    pub(super) target: String,
    pub(super) parent: Option<TagId>,
    pub(super) created_at: String,
    pub(super) invby: Option<(TagId, String)>,
}

impl Tag {
    pub(super) fn is_valid(&self) -> bool {
        self.invby.is_none()
    }

    pub(super) fn invalidate(&mut self, tag_id: TagId, site: String) {
        self.invby = Some((tag_id, site));
    }
}
