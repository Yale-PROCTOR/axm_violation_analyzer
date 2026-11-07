use super::named_local::NamedLocal;
use rustc_middle::mir::{BasicBlock, Local};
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

    pub(super) fn iter(&self) -> impl Iterator<Item = &HookSite> {
        self.bb_sites.iter().flat_map(|(_, sites)| sites)
    }

    pub(super) fn retain(&mut self, mut keep: impl FnMut(&HookSite) -> bool) {
        for (_, sites) in &mut self.bb_sites {
            sites.retain(|site| keep(site));
        }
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
    /// Binds an argument of the call being made: the first local is the
    /// callee's parameter, not a local of the body being rewritten.
    binds_arg: bool,
}

pub(super) enum ArgsKind {
    Identity(Vec<NamedLocal>),
    /// Compile-time constants, passed as `usize`.
    Consts(Vec<usize>),
}

impl HookSite {
    pub(super) fn new(hook_fn: DefId, args: ArgsKind, span: Span, binds_arg: bool) -> Self {
        Self { hook_fn, args, span, binds_arg }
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

    pub(super) fn binds_arg(&self) -> bool {
        self.binds_arg
    }

    /// The locals of the body being rewritten that the hook refers to.
    pub(super) fn body_locals(&self) -> impl Iterator<Item = Local> {
        let locals = match &self.args {
            ArgsKind::Identity(locals) => &locals[..],
            ArgsKind::Consts(_) => &[],
        };
        locals.iter().skip(self.binds_arg as usize).map(|named| named.local)
    }
}
