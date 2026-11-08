use super::named_local::NamedLocal;
use rustc_middle::mir::{BasicBlock, Local, Place};
use rustc_span::def_id::DefId;
use rustc_span::Span;
use std::vec::IntoIter;

pub(super) struct HookSites<'tcx> {
    bb_sites: Vec<(BasicBlock, Vec<HookSite<'tcx>>)>,
    reserved: usize,
    /// Position of the sites pushed next in their block (see `HookSite::position`).
    position: usize,
}

impl<'tcx> HookSites<'tcx> {
    pub(super) fn new() -> Self {
        Self {
            bb_sites: Vec::new(),
            reserved: 0,
            position: 0,
        }
    }

    pub(super) fn next_site(&mut self, bb_idx: BasicBlock) {
        self.bb_sites.push((bb_idx, Vec::new()));
        self.position = 0;
    }

    /// The sites pushed next run before statement `position` of the block,
    /// before its terminator if it is the number of statements, or after
    /// the terminator (a call) if it is one more.
    pub(super) fn at(&mut self, position: usize) {
        self.position = position;
    }

    /// The sites pushed next run after the terminator, a call, on its return
    /// edge. The position must be at the terminator.
    pub(super) fn after_terminator(&mut self) {
        self.position += 1;
    }

    pub(super) fn push(&mut self, mut site: HookSite<'tcx>) {
        site.position = self.position;
        self.bb_sites.last_mut().unwrap().1.push(site)
    }

    pub(super) fn num_reserved(&mut self) -> &mut usize {
        &mut self.reserved
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &HookSite<'tcx>> {
        self.bb_sites.iter().flat_map(|(_, sites)| sites)
    }

    pub(super) fn retain(&mut self, mut keep: impl FnMut(&HookSite<'tcx>) -> bool) {
        for (_, sites) in &mut self.bb_sites {
            sites.retain(|site| keep(site));
        }
    }
}

impl<'tcx> IntoIterator for HookSites<'tcx> {
    type Item = (BasicBlock, Vec<HookSite<'tcx>>);
    type IntoIter = IntoIter<Self::Item>;

    fn into_iter(self) -> Self::IntoIter {
        self.bb_sites.into_iter()
    }
}

pub(super) struct HookSite<'tcx> {
    hook_fn: DefId,
    args: ArgsKind,
    /// Last arguments giving ranges of memory, each as `(address, size)`.
    ranges: Vec<RangeArg<'tcx>>,
    /// Where in its block the hook runs (see `HookSites::at`). The hook must
    /// run right before its statement, not earlier in the block: its range
    /// is computed from locals that earlier statements may assign.
    position: usize,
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

/// The range of memory a hook refers to: the bytes an access touches, or the
/// part of an object a borrow covers (issue 4, 4.2).
#[derive(Clone)]
pub(super) enum RangeArg<'tcx> {
    /// The bytes of a place, taken at run time just before the statement.
    Place(Place<'tcx>),
    /// Any byte: what is accessed is not known (or is not memory of this
    /// body, such as a callee's parameter).
    Unbounded,
}

impl<'tcx> HookSite<'tcx> {
    pub(super) fn new(hook_fn: DefId, args: ArgsKind, span: Span, binds_arg: bool) -> Self {
        Self { hook_fn, args, ranges: Vec::new(), position: 0, span, binds_arg }
    }

    /// Appends a range argument, after the locals and earlier ranges.
    pub(super) fn with_range(mut self, range: RangeArg<'tcx>) -> Self {
        self.ranges.push(range);
        self
    }

    pub(super) fn ranges(&self) -> &[RangeArg<'tcx>] {
        &self.ranges
    }

    pub(super) fn position(&self) -> usize {
        self.position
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
