use std::backtrace::Backtrace;
use std::panic::Location;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct Local(u32);

impl Local {
    pub fn new(local: u32) -> Self {
        Self(local)
    }
}

#[derive(Clone, Copy)]
pub struct NamedLocal {
    pub name: &'static str,
    pub local: Local,
}

impl NamedLocal {
    pub(super) fn metadata(&self, site: Arc<Site>) -> Metadata {
        Metadata {
            name: self.name,
            site,
        }
    }
}

#[derive(Clone)]
pub struct Metadata {
    pub name: &'static str,
    pub site: Arc<Site>,
}

pub struct Site {
    pub location: &'static Location<'static>,
    pub bt: Backtrace,
}

impl Site {
    #[inline(never)]
    #[track_caller]
    pub(crate) fn get_site() -> Self {
        Self {
            location: Location::caller(),
            bt: Backtrace::force_capture(),
        }
    }
}
