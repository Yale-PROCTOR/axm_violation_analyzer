use super::tag::TagId;
use super::local::Local;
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

pub(super) struct Frame {
    pub args_left: usize,
    pub shadow: HashMap<Local, TagId>,
    pub roots: HashMap<Local, TagId>,
    pub owned: HashSet<TagId>,
    pub origins: HashMap<Local, Origin>,
    pub callee: CalleeKind,
    pub pending: bool,
    pub foreign: bool,
}

impl Frame {
    fn new(args_left: usize, callee: CalleeKind, pending: bool, foreign: bool) -> Self {
        Self {
            args_left,
            shadow: HashMap::new(),
            roots: HashMap::new(),
            owned: HashSet::new(),
            origins: HashMap::new(),
            callee,
            pending,
            foreign,
        }
    }

    pub(super) fn bind(&mut self) {
        self.args_left = self.args_left.saturating_sub(1);
    }

    pub(super) fn track(&mut self, local: Local, tag: TagId) {
        self.origins.remove(&local);
        self.shadow.insert(local, tag);
    }

    pub(super) fn untrack(&mut self, local: Local, origin: Origin) {
        self.shadow.remove(&local);
        self.origins.insert(local, origin);
    }
}

pub(super) struct Frames(Vec<Frame>);

impl Frames {
    pub(super) fn new() -> Self {
        Self(vec![Frame::new(0, CalleeKind::Instrumented, false, false)])
    }

    pub(super) fn push(&mut self, args_left: usize, callee: CalleeKind) {
        self.0.push(Frame::new(args_left, callee, true, false));
    }

    pub(super) fn push_foreign(&mut self) {
        self.0.push(Frame::new(0, CalleeKind::Indirect, false, true));
    }

    pub(super) fn pop(&mut self) -> Frame {
        self.0.pop().unwrap()
    }

    pub(super) fn top(&mut self) -> &mut Frame {
        self.0.last_mut().unwrap()
    }

    pub(super) fn current(&mut self) -> &mut Frame {
        let n = self.0.len();

        if n >= 2 && self.0[n - 1].args_left > 0 {
            &mut self.0[n - 2]
        } else {
            self.top()
        }
    }
}
