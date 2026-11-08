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
    /// Unique among the frames of a run: tells a frame from a later one at
    /// the same depth.
    pub id: u64,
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
    fn new(id: u64, args_left: usize, callee: CalleeKind, pending: bool, foreign: bool) -> Self {
        Self {
            id,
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

pub(super) struct Frames {
    frames: Vec<Frame>,
    next_id: u64,
}

/// Where a frame is: its depth and its `id`, so that a frame popped since is
/// not mistaken for a later one at the same depth.
#[derive(Clone, Copy)]
pub(super) struct FrameRef {
    depth: usize,
    pub(super) id: u64,
}

impl Frames {
    pub(super) fn new() -> Self {
        Self { frames: vec![Frame::new(0, 0, CalleeKind::Instrumented, false, false)], next_id: 1 }
    }

    fn next_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// Frame for a call emitted by instrumented code (`call_begin`).
    pub(super) fn push(&mut self, args_left: usize, callee: CalleeKind) {
        let id = self.next_id();
        self.frames.push(Frame::new(id, args_left, callee, true, false));
    }

    /// Frame for an instrumented function entered from uninstrumented code.
    pub(super) fn push_foreign(&mut self) {
        let id = self.next_id();
        self.frames.push(Frame::new(id, 0, CalleeKind::Indirect, false, true));
    }

    pub(super) fn pop(&mut self) -> Frame {
        self.frames.pop().unwrap()
    }

    pub(super) fn top(&mut self) -> &mut Frame {
        self.frames.last_mut().unwrap()
    }

    pub(super) fn current(&mut self) -> &mut Frame {
        let depth = self.current_depth();
        &mut self.frames[depth]
    }

    /// The frame `current` returns, as a reference that outlives the borrow.
    pub(super) fn current_ref(&self) -> FrameRef {
        let depth = self.current_depth();
        FrameRef { depth, id: self.frames[depth].id }
    }

    /// The frame `frame` refers to, unless it has been popped.
    pub(super) fn get(&mut self, frame: FrameRef) -> Option<&mut Frame> {
        self.frames.get_mut(frame.depth).filter(|f| f.id == frame.id)
    }

    fn current_depth(&self) -> usize {
        let n = self.frames.len();
        if n >= 2 && self.frames[n - 1].args_left > 0 { n - 2 } else { n - 1 }
    }
}
