use super::named_local::NamedLocal;
use rustc_middle::mir::BasicBlock;
use rustc_span::def_id::DefId;
use rustc_span::Span;
use std::vec::IntoIter;

pub(super) struct HookSites(Vec<(BasicBlock, Vec<HookSite>)>);

impl HookSites {
    pub(super) fn new() -> Self {
        Self(Vec::new())
    }

    pub(super) fn push(&mut self, bb_idx: BasicBlock, bb_sites: Vec<HookSite>) {
        self.0.push((bb_idx, bb_sites));
    }
}

impl IntoIterator for HookSites {
    type Item = (BasicBlock, Vec<HookSite>);
    type IntoIter = IntoIter<Self::Item>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

pub(super) struct HookSite {
    hook_fn: DefId,
    args: ArgsKind,
    span: Span,
}

pub(super) enum ArgsKind {
    Identity(Vec<NamedLocal>),
    NumArgs(usize),
}

impl HookSite {
    pub(super) fn new(hook_fn: DefId, args: ArgsKind, span: Span) -> Self {
        Self { hook_fn, args, span }
    }

    pub(super) fn hook_fn(&self) -> DefId {
        self.hook_fn
    }

    pub(super) fn args(&self) -> &ArgsKind {
        &self.args
    }

    pub(super) fn span(&self) -> Span {
        self.span
    }
}
