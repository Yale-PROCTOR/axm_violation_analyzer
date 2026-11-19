use super::hash::{FastMap, FastSet};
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

// Per-local, path-indexed map
pub(super) struct PerLocal<T: Copy> {
    map: FastMap<Local, Vec<(Path, T)>>,
}

impl<T: Copy> PerLocal<T> {
    fn new() -> Self {
        Self { map: FastMap::default() }
    }

    pub(super) fn get(&self, slot: Slot) -> Option<T> {
        self.map
            .get(&slot.local)?
            .iter()
            .find(|(p, _)| *p == slot.path)
            .map(|(_, v)| *v)
    }

    // Entry whose path is the longest prefix of slot.path
    pub(super) fn nearest(&self, slot: Slot) -> Option<T> {
        self.map
            .get(&slot.local)?
            .iter()
            .filter(|(p, _)| p.is_prefix_of(slot.path))
            .max_by_key(|(p, _)| p.len())
            .map(|(_, v)| *v)
    }

    /// Sets the entry of `slot`; returns the value it replaced.
    pub(super) fn insert(&mut self, slot: Slot, value: T) -> Option<T> {
        let entries = self.map.entry(slot.local).or_default();
        match entries.iter_mut().find(|(p, _)| *p == slot.path) {
            Some(entry) => Some(std::mem::replace(&mut entry.1, value)),
            None => {
                entries.push((slot.path, value));
                None
            }
        }
    }

    pub(super) fn remove(&mut self, slot: Slot) {
        if let Some(entries) = self.map.get_mut(&slot.local) {
            entries.retain(|(p, _)| *p != slot.path);
            if entries.is_empty() {
                self.map.remove(&slot.local);
            }
        }
    }

    // Drop every entry at or below the specified path; returns their values.
    pub(super) fn remove_under(&mut self, local: Local, path: Path) -> Vec<T> {
        let mut removed = Vec::new();
        if let Some(entries) = self.map.get_mut(&local) {
            entries.retain(|(p, v)| {
                let keep = !path.is_prefix_of(*p);
                if !keep {
                    removed.push(*v);
                }
                keep
            });
            if entries.is_empty() {
                self.map.remove(&local);
            }
        }
        removed
    }

    /// Every value, of every local.
    pub(super) fn values(&self) -> Vec<T> {
        self.map.values().flatten().map(|(_, v)| *v).collect()
    }

    pub(super) fn contains_local(&self, local: Local) -> bool {
        self.map.contains_key(&local)
    }

    pub(super) fn entries(&self, local: Local) -> Vec<(Path, T)> {
        self.map.get(&local).cloned().unwrap_or_default()
    }
}

pub(super) struct Frame {
    /// Unique among the frames of a run: tells a frame from a later one at
    /// the same depth.
    pub id: u64,
    pub shadow: PerLocal<TagId>,
    pub roots: FastMap<Local, TagId>,
    pub owned: FastSet<TagId>,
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
            roots: FastMap::default(),
            owned: FastSet::default(),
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

    /// Returns the tags the range held, which the caller releases
    /// (`Engine::untrack_range`).
    #[must_use]
    pub(super) fn untrack_range(&mut self, local: Local, path: Path, origin: Origin) -> Vec<TagId> {
        let removed = self.shadow.remove_under(local, path);
        self.origins.remove_under(local, path);
        self.origins.insert(Slot { local, path }, origin);
        removed
    }

    /// The tags this frame's entries hold (`shadow` and `roots`).
    pub(super) fn held(&self) -> Vec<TagId> {
        let mut held = self.shadow.values();
        held.extend(self.roots.values().copied());
        held
    }

    pub(super) fn has_local(&self, local: Local) -> bool {
        self.shadow.contains_local(local) || self.origins.contains_local(local)
    }
}

pub(super) struct Frames {
    frames: Vec<Frame>,
    next_id: u64,
}

impl Frames {
    pub(super) fn new() -> Self {
        Self { frames: vec![Frame::new(0, CalleeKind::Instrumented, false, false)], next_id: 1 }
    }

    fn next_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// Frame for a call emitted by instrumented code (`call_begin`).
    pub(super) fn push(&mut self, callee: CalleeKind) {
        let id = self.next_id();
        self.frames.push(Frame::new(id, callee, true, false));
    }

    /// Frame for an instrumented function entered from uninstrumented code.
    pub(super) fn push_foreign(&mut self) {
        let id = self.next_id();
        self.frames.push(Frame::new(id, CalleeKind::Indirect, false, true));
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
