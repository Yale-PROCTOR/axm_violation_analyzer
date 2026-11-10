use super::local::{Site, Metadata};
use std::panic::Location;
use std::sync::Arc;

pub struct Violation {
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

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Reason {
    Load,
    Assign,
    ForeignCall,
    UninstrumentedCall,
    IndirectCall,
    Param,
    ExternParam,
    Unknown,
}

#[derive(Clone, Copy)]
pub struct Origin {
    pub reason: Reason,
    pub location: &'static Location<'static>,
}

pub struct LostLineage {
    pub name: &'static str,
    pub origin: Origin,
    pub first_use: Arc<Site>,
}

pub enum ActionKind {
    Read,
    Write,
}
