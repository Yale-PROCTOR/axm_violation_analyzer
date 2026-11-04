use super::named_local::NamedLocal;
use rustc_middle::mir::BasicBlock;
use rustc_span::def_id::DefId;
use rustc_span::Span;
use std::vec::IntoIter;

pub(super) struct HookSites {
    bb_sites: Vec<(BasicBlock, Vec<HookSite>)>,
    reserved: usize,
}

impl HookSites {
    pub(super) fn new() -> Self {
        Self {
            bb_sites: Vec::new(),
            reserved: 0,
        }
    }

    pub(super) fn next_site(&mut self, bb_idx: BasicBlock) {
        self.bb_sites.push((bb_idx, Vec::new()));
    }

    pub(super) fn push(&mut self, site: HookSite) {
        self.bb_sites.last_mut().unwrap().1.push(site)
    }

    pub(super) fn num_reserved(&mut self) -> &mut usize {
        &mut self.reserved
    }
}

impl IntoIterator for HookSites {
    type Item = (BasicBlock, Vec<HookSite>);
    type IntoIter = IntoIter<Self::Item>;

    fn into_iter(self) -> Self::IntoIter {
        self.bb_sites.into_iter()
    }
}

pub(super) struct HookSite {
    hook_fn: DefId,
    args: ArgsKind,
    span: Span,
}

pub(super) enum ArgsKind {
    Identity(Vec<NamedLocal>),
    /// Compile-time constants, passed as `usize`.
    Consts(Vec<usize>),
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
