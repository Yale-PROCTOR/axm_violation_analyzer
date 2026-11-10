use super::path::Path;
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

// A tracked storage location, e.g. (sub-)place of a local named by a field path
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct Slot {
    pub local: Local,
    pub path: Path,
}

#[derive(Clone, Copy)]
pub struct NamedLocal {
    pub name: &'static str,
    pub local: Local,
    pub path: Path,
    pub deref: Option<Path>,
}

impl NamedLocal {
    pub fn from_raw(raw: (u32, u64, u64, &'static str)) -> Self {
        let (local, path, deref, name) = raw;
        Self {
            name,
            local: Local::new(local),
            path: Path::from_raw(path),
            deref: Path::deref_from_raw(deref),
        }
    }

    pub fn slot(&self) -> Slot {
        Slot { local: self.local, path: self.path }
    }

    pub fn with_path(self, path: Path) -> Self {
        Self { path, ..self }
    }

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
