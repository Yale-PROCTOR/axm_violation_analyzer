use std::panic::Location;

use super::local::{Metadata, Site};
use super::path::Path;

/// A tag's slot in `Tags` (low 32 bits) and the slot's generation (high 32
/// bits, from 1). A freed slot's next tag has the next generation, so a stale
/// id never names a live tag. `TagId::default()` names none.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TagId(u64);

impl TagId {
    fn new(index: u32, generation: u32) -> Self {
        Self(((generation as u64) << 32) | index as u64)
    }

    fn index(self) -> usize {
        (self.0 & 0xffff_ffff) as usize
    }

    fn generation(self) -> u32 {
        (self.0 >> 32) as u32
    }
}

/// The live tags, in a slab indexed by `TagId` (issue 5, changes.md 24): a
/// lookup is an array index, and tags come and go without hashing.
pub(super) struct Tags {
    slots: Vec<(u32, Option<Tag>)>,
    free: Vec<u32>,
}

impl Tags {
    pub(super) fn new() -> Self {
        Self { slots: Vec::new(), free: Vec::new() }
    }

    /// A fresh id, for `insert`.
    pub(super) fn alloc_id(&mut self) -> TagId {
        match self.free.pop() {
            Some(index) => TagId::new(index, self.slots[index as usize].0),
            None => {
                self.slots.push((1, None));
                TagId::new((self.slots.len() - 1) as u32, 1)
            }
        }
    }

    pub(super) fn insert(&mut self, id: TagId, tag: Tag) {
        let slot = &mut self.slots[id.index()];
        debug_assert_eq!(slot.0, id.generation());
        slot.1 = Some(tag);
    }

    pub(super) fn get(&self, id: &TagId) -> Option<&Tag> {
        match self.slots.get(id.index())? {
            (generation, tag) if *generation == id.generation() => tag.as_ref(),
            _ => None,
        }
    }

    pub(super) fn get_mut(&mut self, id: &TagId) -> Option<&mut Tag> {
        match self.slots.get_mut(id.index())? {
            (generation, tag) if *generation == id.generation() => tag.as_mut(),
            _ => None,
        }
    }

    pub(super) fn contains_key(&self, id: &TagId) -> bool {
        self.get(id).is_some()
    }

    pub(super) fn remove(&mut self, id: &TagId) -> Option<Tag> {
        let slot = self.slots.get_mut(id.index())?;
        if slot.0 != id.generation() {
            return None;
        }
        let tag = slot.1.take()?;
        slot.0 = slot.0.wrapping_add(1).max(1);
        self.free.push(id.index() as u32);
        Some(tag)
    }
}

impl std::ops::Index<&TagId> for Tags {
    type Output = Tag;

    fn index(&self, id: &TagId) -> &Tag {
        self.get(id).expect("tag is alive")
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
