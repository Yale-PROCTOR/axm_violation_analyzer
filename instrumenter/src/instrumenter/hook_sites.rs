use rustc_middle::mir::{BasicBlock, Local};
use rustc_span::def_id::DefId;
use rustc_span::Span;
use std::vec::IntoIter;

pub(super) struct HookSites(Vec<(BasicBlock, HookSite)>);

impl HookSites {
    pub(super) fn new() -> Self {
        Self(Vec::new())
    }

    pub(super) fn push(&mut self, bb: BasicBlock, sites: Vec<HookSite>) {
        self.0.extend(sites.into_iter().map(|x| (bb, x)));
    }
}

impl IntoIterator for HookSites {
    type Item = (BasicBlock, HookSite);
    type IntoIter = IntoIter<Self::Item>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

pub(super) struct HookSite {
    hook_fn: DefId,
    args: Vec<Local>,
    span: Span,
}

impl HookSite {
    pub(super) fn new(hook_fn: DefId, args: Vec<Local>, span: Span) -> Self {
        Self { hook_fn, args, span }
    }

    pub(super) fn hook_fn(&self) -> DefId {
        self.hook_fn
    }

    pub(super) fn args(&self) -> &[Local] {
        &self.args
    }

    pub(super) fn span(&self) -> Span {
        self.span
    }
}
