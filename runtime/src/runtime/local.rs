use std::backtrace::Backtrace;
use std::panic::Location;
use std::sync::{Arc, LazyLock};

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
    pub(super) fn metadata(&self, site: Site) -> Metadata {
        Metadata {
            name: self.name,
            site,
        }
    }
}

#[derive(Clone)]
pub struct Metadata {
    pub name: &'static str,
    pub site: Site,
}

/// Capture a backtrace at every hook, as upstream did, instead of only for
/// what is reported (`AXM_FULL_BACKTRACES=1`). Costly: a capture per hook,
/// kept by every tag created or invalidated there.
static FULL_BACKTRACES: LazyLock<bool> =
    LazyLock::new(|| std::env::var_os("AXM_FULL_BACKTRACES").is_some_and(|v| v != "0"));

/// Where a hook ran. A plain value, cloned into every tag and report that
/// needs it: without a backtrace it is a copy of the location, so a hook
/// allocates nothing for it.
#[derive(Clone)]
pub struct Site {
    pub location: &'static Location<'static>,
    /// Captured where the site is reported (`with_backtrace`), or at every
    /// hook under `AXM_FULL_BACKTRACES`; shared by the clones.
    pub bt: Option<Arc<Backtrace>>,
}

impl Site {
    #[inline(never)]
    #[track_caller]
    pub(crate) fn get_site() -> Self {
        Self {
            location: Location::caller(),
            bt: FULL_BACKTRACES.then(|| Arc::new(Backtrace::force_capture())),
        }
    }

    /// `site` with a backtrace, capturing it now if it has none. Only valid
    /// while the hook that produced `site` is running, so that the stack is
    /// still the site's own.
    pub(crate) fn with_backtrace(site: &Site) -> Site {
        if site.bt.is_some() {
            return site.clone();
        }
        Self { location: site.location, bt: Some(Arc::new(Backtrace::force_capture())) }
    }
}
