use std::panic::Location;

use super::local::{Metadata, Site};
use super::path::Path;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TagId(u64);

impl TagId {
    pub(super) fn next(&mut self) -> Self {
        let current = *self;
        self.0 += 1;
        current
    }
}

/// A range of addresses `[lo, hi)`: the bytes an access touches, or the part
/// of an object a tag covers (its extent, issue 4, 4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Range {
    lo: usize,
    hi: usize,
}

impl Range {
    /// Every address: the extent of a root, and of a pointer whose object
    /// is not known.
    pub const ALL: Self = Self { lo: 0, hi: usize::MAX };

    /// `size` bytes from `addr`; a size of `usize::MAX` reaches the end of
    /// the address space.
    pub fn new(addr: usize, size: usize) -> Self {
        Self { lo: addr, hi: addr.saturating_add(size) }
    }

    pub fn lo(&self) -> usize {
        self.lo
    }

    pub fn hi(&self) -> usize {
        self.hi
    }

    pub fn overlaps(&self, other: &Self) -> bool {
        self.lo < other.hi && other.lo < self.hi
    }

    /// Whether every byte of `other` is in `self`.
    pub fn contains(&self, other: &Self) -> bool {
        self.lo <= other.lo && other.hi <= self.hi
    }
}

pub struct Tag {
    pub(super) root: TagId,
    /// The bytes the pointer may access without conflicting with pointers
    /// to other bytes: what it was borrowed from, narrowed by fields only.
    pub(super) extent: Range,
    /// Where `extent` was set: the borrow that narrowed it (a field), or the
    /// tag's creation for a root.
    pub(super) extent_site: &'static Location<'static>,
    pub(super) parent: Option<TagId>,
    pub(super) invby: Option<Invalidation>,
    pub(super) path: Path,
    pub(super) written: bool,
    pub(super) foreign_read: Option<(Metadata, Site)>,
    pub metadata: Metadata,
    /// Id of the frame the tag was created in (names temporaries, see
    /// `Engine::named_ancestor`).
    pub(super) frame: u64,
    /// Frame entries (`shadow`, `roots`) and shadow-memory entries (`heap`)
    /// holding this tag. At zero, nothing can access the tag any more: it
    /// only links its children to its parent (`Engine::lineage` skips it).
    pub(super) holds: u32,
    /// Child tags whose `parent` is this tag. A tag is freed once both
    /// counts are zero.
    pub(super) children: u32,
}

impl Tag {
    pub(super) fn is_valid(&self) -> bool {
        self.invby.is_none()
    }

    pub(super) fn invalidate(&mut self, by: Metadata, site: Site) {
        self.invby = Some(Invalidation { by, site, hit: None });
    }

    /// The invalidation a child of this tag is born with: this tag's, which
    /// then names this tag as the one hit, unless an ancestor was.
    pub(super) fn inherited_invalidation(&self) -> Option<Invalidation> {
        let mut invby = self.invby.clone()?;
        invby.hit.get_or_insert_with(|| self.metadata.clone());
        Some(invby)
    }
}

/// Why a tag is invalid: the write through `by` at `site`.
#[derive(Clone)]
pub(super) struct Invalidation {
    pub(super) by: Metadata,
    pub(super) site: Site,
    /// The tag the write invalidated, which this one derives from; `None` if
    /// it is this one.
    pub(super) hit: Option<Metadata>,
}
