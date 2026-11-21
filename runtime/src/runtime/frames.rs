use super::hash::FastSet;
use super::local::{Local, Slot};
use super::path::Path;
use super::tag::TagId;
use super::violation::{Origin, Reason};

/// What a call site calls (the `callee` argument of `call_begin`). Must
/// match the encoding in the instrumenter's rewriter.
#[derive(Clone, Copy)]
pub(super) enum CalleeKind {
    Instrumented,
    Foreign,
    Uninstrumented,
    Indirect,
}

impl CalleeKind {
    pub(super) fn from_code(code: usize) -> Self {
        match code {
            0 => Self::Instrumented,
            1 => Self::Foreign,
            2 => Self::Uninstrumented,
            _ => Self::Indirect,
        }
    }

    /// Why a value returned by this callee without a tag has none, when the
    /// callee did not record it itself.
    pub(super) fn untracked_return(self) -> Reason {
        match self {
            Self::Instrumented => Reason::Unknown,
            Self::Foreign => Reason::ForeignCall,
            Self::Uninstrumented => Reason::UninstrumentedCall,
            Self::Indirect => Reason::IndirectCall,
        }
    }
}

// Per-local, path-indexed map, indexed by the local's MIR index (dense from
// 0 in each body). `touched` lists the locals given entries since the last
// `clear`, so that clearing and iterating a frame costs what it used, not the
// largest body it was ever recycled for (`Frames::recycle`; issue 5,
// changes.md 23).
pub(super) struct PerLocal<T: Copy> {
    slots: Vec<Vec<(Path, T)>>,
    touched: Vec<u32>,
    marked: Vec<bool>,
}

impl<T: Copy> PerLocal<T> {
    fn new() -> Self {
        Self { slots: Vec::new(), touched: Vec::new(), marked: Vec::new() }
    }

    fn entries_of(&self, local: Local) -> &[(Path, T)] {
        self.slots.get(local.index()).map_or(&[], |entries| entries.as_slice())
    }

    pub(super) fn get(&self, slot: Slot) -> Option<T> {
        self.entries_of(slot.local).iter().find(|(p, _)| *p == slot.path).map(|(_, v)| *v)
    }

    // Entry whose path is the longest prefix of slot.path
    pub(super) fn nearest(&self, slot: Slot) -> Option<T> {
        self.entries_of(slot.local)
            .iter()
            .filter(|(p, _)| p.is_prefix_of(slot.path))
            .max_by_key(|(p, _)| p.len())
            .map(|(_, v)| *v)
    }

    /// Sets the entry of `slot`; returns the value it replaced.
    pub(super) fn insert(&mut self, slot: Slot, value: T) -> Option<T> {
        let index = slot.local.index();
        if index >= self.slots.len() {
            self.slots.resize_with(index + 1, Vec::new);
            self.marked.resize(index + 1, false);
        }
        if !self.marked[index] {
            self.marked[index] = true;
            self.touched.push(index as u32);
        }
        let entries = &mut self.slots[index];
        match entries.iter_mut().find(|(p, _)| *p == slot.path) {
            Some(entry) => Some(std::mem::replace(&mut entry.1, value)),
            None => {
                entries.push((slot.path, value));
                None
            }
        }
    }

    pub(super) fn remove(&mut self, slot: Slot) {
        if let Some(entries) = self.slots.get_mut(slot.local.index()) {
            entries.retain(|(p, _)| *p != slot.path);
        }
    }

    // Drop every entry at or below the specified path; their values go to
    // `removed`.
    pub(super) fn remove_under(&mut self, local: Local, path: Path, removed: &mut Vec<T>) {
        if let Some(entries) = self.slots.get_mut(local.index()) {
            entries.retain(|(p, v)| {
                let keep = !path.is_prefix_of(*p);
                if !keep {
                    removed.push(*v);
                }
                keep
            });
        }
    }

    /// Every value, of every local.
    pub(super) fn values(&self) -> impl Iterator<Item = T> + '_ {
        self.touched.iter().flat_map(|&i| self.slots[i as usize].iter().map(|(_, v)| *v))
    }

    pub(super) fn contains_local(&self, local: Local) -> bool {
        !self.entries_of(local).is_empty()
    }

    pub(super) fn entries(&self, local: Local) -> Vec<(Path, T)> {
        self.entries_of(local).to_vec()
    }

    /// Empties the entries of the touched locals, keeping the allocations.
    fn clear(&mut self) {
        for &i in &self.touched {
            self.slots[i as usize].clear();
            self.marked[i as usize] = false;
        }
        self.touched.clear();
    }
}

/// The root tag of each local whose address was taken, indexed by the
/// local's MIR index, cleared as `PerLocal` is.
pub(super) struct Roots {
    slots: Vec<Option<TagId>>,
    touched: Vec<u32>,
}

impl Roots {
    fn new() -> Self {
        Self { slots: Vec::new(), touched: Vec::new() }
    }

    pub(super) fn get(&self, local: &Local) -> Option<&TagId> {
        self.slots.get(local.index())?.as_ref()
    }

    pub(super) fn insert(&mut self, local: Local, tag: TagId) {
        let index = local.index();
        if index >= self.slots.len() {
            self.slots.resize(index + 1, None);
        }
        if self.slots[index].replace(tag).is_none() {
            self.touched.push(index as u32);
        }
    }

    pub(super) fn values(&self) -> impl Iterator<Item = &TagId> + '_ {
        self.touched.iter().filter_map(|&i| self.slots[i as usize].as_ref())
    }

    fn clear(&mut self) {
        for &i in &self.touched {
            self.slots[i as usize] = None;
        }
        self.touched.clear();
    }
}

pub(super) struct Frame {
    /// Unique among the frames of a run: tells a frame from a later one at
    /// the same depth.
    pub id: u64,
    pub shadow: PerLocal<TagId>,
    pub roots: Roots,
    pub owned: FastSet<TagId>,
    /// `owned`'s size at which `Engine::register_tag` drops its freed ids.
    pub compact_owned_at: usize,
    /// Why each slot without a `shadow` tag has none.
    pub origins: PerLocal<Origin>,
    /// Callee of the call that pushed this frame.
    pub callee: CalleeKind,
    /// Pushed by an instrumented caller's `call_begin`, not yet claimed by
    /// the callee's `fn_entry`.
    pub pending: bool,
    /// Pushed by `fn_entry` because the caller was not instrumented; popped
    /// by the matching `fn_exit`.
    pub foreign: bool,
}

impl Frame {
    fn new(id: u64, callee: CalleeKind, pending: bool, foreign: bool) -> Self {
        Self {
            id,
            shadow: PerLocal::new(),
            roots: Roots::new(),
            owned: FastSet::default(),
            compact_owned_at: 64,
            origins: PerLocal::new(),
            callee,
            pending,
            foreign,
        }
    }

    /// Returns the tag `slot` held before, which the caller releases
    /// (`Engine::track`).
    pub(super) fn track(&mut self, slot: Slot, tag: TagId) -> Option<TagId> {
        self.origins.remove(slot);
        self.shadow.insert(slot, tag)
    }

    /// The tags the range held go to `removed`, which the caller releases
    /// (`Engine::untrack_range`).
    pub(super) fn untrack_range(&mut self, local: Local, path: Path, origin: Origin, removed: &mut Vec<TagId>) {
        self.shadow.remove_under(local, path, removed);
        let mut origins = Vec::new();
        self.origins.remove_under(local, path, &mut origins);
        self.origins.insert(Slot { local, path }, origin);
    }

    /// The tags this frame's entries hold (`shadow` and `roots`).
    pub(super) fn held(&self) -> impl Iterator<Item = TagId> + '_ {
        self.shadow.values().chain(self.roots.values().copied())
    }

    /// A popped frame, emptied for reuse with its allocations
    /// (`Frames::recycle`).
    fn reset(&mut self, id: u64, callee: CalleeKind, pending: bool, foreign: bool) {
        self.id = id;
        self.shadow.clear();
        self.roots.clear();
        self.owned.clear();
        self.compact_owned_at = 64;
        self.origins.clear();
        self.callee = callee;
        self.pending = pending;
        self.foreign = foreign;
    }

    pub(super) fn has_local(&self, local: Local) -> bool {
        self.shadow.contains_local(local) || self.origins.contains_local(local)
    }
}

pub(super) struct Frames {
    frames: Vec<Frame>,
    next_id: u64,
    /// Popped frames kept for reuse: a call then allocates nothing for its
    /// frame's maps (issue 5, changes.md 23).
    pool: Vec<Frame>,
}

/// Frames kept for reuse at most: bounds what deep recursion leaves behind.
const POOL_SIZE: usize = 256;

impl Frames {
    pub(super) fn new() -> Self {
        Self {
            frames: vec![Frame::new(0, CalleeKind::Instrumented, false, false)],
            next_id: 1,
            pool: Vec::new(),
        }
    }

    fn next_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// Frame for a call emitted by instrumented code (`call_begin`).
    pub(super) fn push(&mut self, callee: CalleeKind) {
        let id = self.next_id();
        let frame = self.fresh(id, callee, true, false);
        self.frames.push(frame);
    }

    /// Frame for an instrumented function entered from uninstrumented code.
    pub(super) fn push_foreign(&mut self) {
        let id = self.next_id();
        let frame = self.fresh(id, CalleeKind::Indirect, false, true);
        self.frames.push(frame);
    }

    fn fresh(&mut self, id: u64, callee: CalleeKind, pending: bool, foreign: bool) -> Frame {
        match self.pool.pop() {
            Some(mut frame) => {
                frame.reset(id, callee, pending, foreign);
                frame
            }
            None => Frame::new(id, callee, pending, foreign),
        }
    }

    /// A popped frame, done with (`Engine::free_frame`), kept for reuse.
    pub(super) fn recycle(&mut self, mut frame: Frame) {
        // An owned set that grew large is replaced, not kept: clearing a
        // large hash set costs its capacity on every reuse. The rest of the
        // frame is kept, so its slot maps are not allocated again.
        if self.pool.len() < POOL_SIZE {
            if frame.owned.capacity() > 256 {
                frame.owned = FastSet::default();
            }
            self.pool.push(frame);
        }
    }

    pub(super) fn base(&mut self) -> &mut Frame {
        &mut self.frames[0]
    }

    pub(super) fn iter_mut(&mut self) -> std::slice::IterMut<'_, Frame> {
        self.frames.iter_mut()
    }

    /// Index of the live frame with id `id`, from the base.
    pub(super) fn index_of(&self, id: u64) -> Option<usize> {
        self.frames.iter().rposition(|frame| frame.id == id)
    }

    pub(super) fn at(&mut self, index: usize) -> &mut Frame {
        &mut self.frames[index]
    }

    pub(super) fn pop(&mut self) -> Frame {
        self.frames.pop().unwrap()
    }

    pub(super) fn top(&mut self) -> &mut Frame {
        self.frames.last_mut().unwrap()
    }

    /// The frame whose locals the running hook reads: the caller's while the
    /// callee's frame is still pending (its arguments are being bound).
    pub(super) fn current(&mut self) -> &mut Frame {
        let n = self.frames.len();

        if n >= 2 && self.frames[n - 1].pending {
            &mut self.frames[n - 2]
        } else {
            self.top()
        }
    }
}
