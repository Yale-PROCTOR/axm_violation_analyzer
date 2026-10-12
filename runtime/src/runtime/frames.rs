use super::tag::TagId;
use super::violation::Violation;
use super::target::Target;
use std::collections::{HashMap, HashSet};

pub(super) struct Frame {
    pub shadow: HashMap<Target, TagId>,
    pub roots: HashMap<Target, TagId>,
    pub owned: HashSet<TagId>,
    pub violations: Vec<Violation>,
}

impl Frame {
    pub(super) fn new() -> Self {
        Self {
            shadow: HashMap::new(),
            roots: HashMap::new(),
            owned: HashSet::new(),
            violations: Vec::new(),
        }
    }
}

pub(super) struct Frames(pub(super) Vec<Frame>);

impl Frames {
    pub(super) fn new() -> Self {
        Self(vec![Frame::new()])
    }

    pub(super) fn push(&mut self) {
        self.0.push(Frame::new());
    }

    pub(super) fn pop(&mut self) -> Frame {
        self.0.pop().unwrap()
    }

    pub(super) fn top(&mut self) -> &mut Frame {
        self.0.last_mut().unwrap()
    }
}
