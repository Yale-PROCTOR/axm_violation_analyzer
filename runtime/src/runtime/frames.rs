use super::local::{Local, Slot};
use super::path::Path;
use super::tag::TagId;
use super::violation::{Origin, Reason};
use std::collections::{HashMap, HashSet};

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
    map: HashMap<Local, Vec<(Path, T)>>,
}

impl<T: Copy> PerLocal<T> {
    fn new() -> Self {
        Self { map: HashMap::new() }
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

    pub(super) fn insert(&mut self, slot: Slot, value: T) {
        let entries = self.map.entry(slot.local).or_default();
        match entries.iter_mut().find(|(p, _)| *p == slot.path) {
            Some(entry) => entry.1 = value,
            None => entries.push((slot.path, value)),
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

    // Drop every entry at or below the specified path
    pub(super) fn remove_under(&mut self, local: Local, path: Path) {
        if let Some(entries) = self.map.get_mut(&local) {
            entries.retain(|(p, _)| !path.is_prefix_of(*p));
            if entries.is_empty() {
                self.map.remove(&local);
            }
        }
    }

    pub(super) fn contains_local(&self, local: Local) -> bool {
        self.map.contains_key(&local)
    }

    pub(super) fn entries(&self, local: Local) -> Vec<(Path, T)> {
        self.map.get(&local).cloned().unwrap_or_default()
    }
}

pub(super) struct Frame {
    pub shadow: PerLocal<TagId>,
    pub roots: HashMap<Local, TagId>,
    pub owned: HashSet<TagId>,
    pub origins: PerLocal<Origin>,
    pub callee: CalleeKind,
    pub pending: bool,
    pub foreign: bool,
}

impl Frame {
    fn new(callee: CalleeKind, pending: bool, foreign: bool) -> Self {
        Self {
            shadow: PerLocal::new(),
            roots: HashMap::new(),
            owned: HashSet::new(),
            origins: PerLocal::new(),
            callee,
            pending,
            foreign,
        }
    }

    pub(super) fn track(&mut self, slot: Slot, tag: TagId) {
        self.origins.remove(slot);
        self.shadow.insert(slot, tag);
    }

    pub(super) fn untrack_range(&mut self, local: Local, path: Path, origin: Origin) {
        self.shadow.remove_under(local, path);
        self.origins.remove_under(local, path);
        self.origins.insert(Slot { local, path }, origin);
    }

    pub(super) fn has_local(&self, local: Local) -> bool {
        self.shadow.contains_local(local) || self.origins.contains_local(local)
    }
}

pub(super) struct Frames(Vec<Frame>);

impl Frames {
    pub(super) fn new() -> Self {
        Self(vec![Frame::new(CalleeKind::Instrumented, false, false)])
    }

    pub(super) fn push(&mut self, callee: CalleeKind) {
        self.0.push(Frame::new(callee, true, false));
    }

    pub(super) fn push_foreign(&mut self) {
        self.0.push(Frame::new(CalleeKind::Indirect, false, true));
    }

    pub(super) fn base(&mut self) -> &mut Frame {
        &mut self.0[0]
    }

    pub(super) fn iter_mut(&mut self) -> std::slice::IterMut<'_, Frame> {
        self.0.iter_mut()
    }

    pub(super) fn pop(&mut self) -> Frame {
        self.0.pop().unwrap()
    }

    pub(super) fn top(&mut self) -> &mut Frame {
        self.0.last_mut().unwrap()
    }

    pub(super) fn current(&mut self) -> &mut Frame {
        let n = self.0.len();

        if n >= 2 && self.0[n - 1].pending {
            &mut self.0[n - 2]
        } else {
            self.top()
        }
    }
}
