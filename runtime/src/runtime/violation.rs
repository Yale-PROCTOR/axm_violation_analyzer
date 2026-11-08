use super::local::{Site, Metadata};
use std::panic::Location;

pub struct Violation {
    /// Snapshot of the accessed tag, so reporting does not depend on the
    /// tag still being alive in the engine.
    pub tag: Metadata,
    pub access: ActionKind,
    pub site: Site,
    pub cause: ViolationCause,
}

/// Why an access is a violation.
pub enum ViolationCause {
    /// The tag was invalidated by the write through `by_metadata` at
    /// `by_site`.
    Write {
        by_metadata: Metadata,
        by_site: Site,
        /// The tag the write invalidated, when the accessed one only derives
        /// from it (e.g. a pointer passed to the callee where it is used).
        hit: Option<Metadata>,
    },
    /// The access reaches bytes outside the extent the pointer was borrowed
    /// for (a field), set at `extent_site`.
    OutOfExtent { extent_site: &'static Location<'static> },
}

impl Violation {
    pub(super) fn new(
        tag: Metadata, access: ActionKind, site: Site, by_metadata: Metadata, by_site: Site,
        hit: Option<Metadata>,
    ) -> Self {
        Self { tag, access, site, cause: ViolationCause::Write { by_metadata, by_site, hit } }
    }

    pub(super) fn out_of_extent(
        tag: Metadata, access: ActionKind, site: Site, extent_site: &'static Location<'static>,
    ) -> Self {
        Self { tag, access, site, cause: ViolationCause::OutOfExtent { extent_site } }
    }
}

/// Why a local holds a value without a tag, recorded where the value is
/// produced.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Reason {
    /// Read from memory (`x = *p`, `x = (*s).f`): pointers stored in memory
    /// carry no tag.
    Load,
    /// Read from memory whose shadow entry was for another pointer: the
    /// memory was rewritten without a hook (uninstrumented code, `memmove`,
    /// a dropped assignment hook), so its lineage is unknown.
    StaleMemory,
    /// Assigned by a statement not classified as a pointer derivation (e.g.
    /// a copy of a generic `T`, an aggregate, an integer).
    Assign,
    /// Made from an integer (`a as *mut T`, a transmute): whatever pointer
    /// the integer came from, its lineage does not follow it.
    Integer,
    /// Returned by a foreign (C) function. A fresh root is correct for
    /// allocators, not for functions returning a pointer into an argument.
    ForeignCall,
    /// Returned by a Rust function whose MIR is not rewritten.
    UninstrumentedCall,
    /// Returned by a callee not known statically, which was not rewritten.
    IndirectCall,
    /// Parameter of a Rust-ABI function entered from uninstrumented code
    /// (e.g. a whitelisted function or a closure called from std).
    Param,
    /// Parameter of a non-Rust-ABI function entered from uninstrumented
    /// code (FFI entry point). Expected, not reported.
    ExternParam,
    /// No hook defined the local.
    Unknown,
}

#[derive(Clone, Copy)]
pub struct Origin {
    pub reason: Reason,
    /// Where the untracked value was produced.
    pub location: &'static Location<'static>,
}

/// A pointer that got a fresh root because its value had no tag: reads and
/// writes through it are not checked against its real lineage. Reported
/// once per origin site and reason.
pub struct LostLineage {
    pub name: &'static str,
    pub origin: Origin,
    /// First use of the pointer, where the fresh root was created.
    pub first_use: Site,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActionKind {
    Read,
    Write,
}
