use super::tag::TagId;
use super::local::Local;
use super::violation::{Origin, Reason};
use super::hash::FastMap;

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

pub(super) struct Frame {
    pub args_left: usize,
    pub shadow: FastMap<Local, TagId>,
    pub roots: FastMap<Local, TagId>,
    /// Why each local without a `shadow` tag has none. A local is in at most
    /// one of `shadow` and `origins`.
    pub origins: FastMap<Local, Origin>,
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
    fn new(args_left: usize, callee: CalleeKind, pending: bool, foreign: bool) -> Self {
        Self {
            args_left,
            shadow: FastMap::default(),
            roots: FastMap::default(),
            origins: FastMap::default(),
            callee,
            pending,
            foreign,
        }
    }

    pub(super) fn bind(&mut self) {
        self.args_left = self.args_left.saturating_sub(1);
    }

    /// Returns the tag `local` held before, which the caller must release.
    #[must_use]
    pub(super) fn track(&mut self, local: Local, tag: TagId) -> Option<TagId> {
        self.origins.remove(&local);
        self.shadow.insert(local, tag)
    }

    /// Returns the tag `local` held before, which the caller must release.
    #[must_use]
    pub(super) fn untrack(&mut self, local: Local, origin: Origin) -> Option<TagId> {
        self.origins.insert(local, origin);
        self.shadow.remove(&local)
    }

    /// Every tag the frame holds, each once per entry.
    pub(super) fn held(self) -> impl Iterator<Item = TagId> {
        self.shadow.into_values().chain(self.roots.into_values())
    }
}

pub(super) struct Frames(Vec<Frame>);

impl Frames {
    pub(super) fn new() -> Self {
        Self(vec![Frame::new(0, CalleeKind::Instrumented, false, false)])
    }

    /// Frame for a call emitted by instrumented code (`call_begin`).
    pub(super) fn push(&mut self, args_left: usize, callee: CalleeKind) {
        self.0.push(Frame::new(args_left, callee, true, false));
    }

    /// Frame for an instrumented function entered from uninstrumented code.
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
