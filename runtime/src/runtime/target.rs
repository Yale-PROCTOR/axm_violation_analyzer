use std::panic::Location;
use std::backtrace::Backtrace;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

pub struct NamedTarget {
    pub name: &'static str,
    pub target: Target,
}

impl NamedTarget {
    pub(super) fn create_target(mut self, site: Arc<Site>) -> Target {
        self.target.metadata = Some(Metadata {
            name: self.name,
            site,
        });
        self.target
    }
}

// An explicit target for a tag, containing a local and metadata
#[derive(Clone)]
pub struct Target {
    pub local: Local,
    pub metadata: Option<Metadata>,
}

impl PartialEq for Target {
    fn eq(&self, other: &Self) -> bool {
        self.local == other.local
    }
}

impl Eq for Target {}

impl Hash for Target {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.local.hash(state);
    }
}

// The unique, canonicalized name of a local
#[derive(Clone, Hash, PartialEq, Eq)]
pub struct Local(u32);

impl Local {
    pub fn new(local: u32) -> Self {
        Self(local)
    }
}

// Optional metadata associated with the local, such as variable name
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
    pub(crate) fn get_site(location: &'static Location<'static>) -> Self {
        Self {
            location,
            bt: Backtrace::force_capture(),
        }
    }
}
