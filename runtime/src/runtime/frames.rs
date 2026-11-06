use super::tag::TagId;
use super::local::Local;
use std::collections::{HashMap, HashSet};

pub(super) struct Frame {
    pub args_left: usize,
    pub shadow: HashMap<Local, TagId>,
    pub roots: HashMap<Local, TagId>,
    pub owned: HashSet<TagId>,
    pub pending: bool,
    pub foreign: bool,
}

impl Frame {
    fn new(args_left: usize, pending: bool, foreign: bool) -> Self {
        Self {
            args_left,
            shadow: HashMap::new(),
            roots: HashMap::new(),
            owned: HashSet::new(),
            pending,
            foreign,
        }
    }

    pub(super) fn bind(&mut self) {
        self.args_left = self.args_left.saturating_sub(1);
    }
}

pub(super) struct Frames(Vec<Frame>);

impl Frames {
    pub(super) fn new() -> Self {
        Self(vec![Frame::new(0, false, false)])
    }

    pub(super) fn push(&mut self, args_left: usize) {
        self.0.push(Frame::new(args_left, true, false));
    }

    pub(super) fn push_foreign(&mut self) {
        self.0.push(Frame::new(0, false, true));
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
