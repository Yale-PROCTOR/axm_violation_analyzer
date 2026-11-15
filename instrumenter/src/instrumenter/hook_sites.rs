use super::named_local::NamedLocal;
use rustc_middle::mir::{BasicBlock, Local, Operand, Place};
use rustc_span::def_id::DefId;
use rustc_span::Span;
use std::vec::IntoIter;

// Where in its basic block a hook must run
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Pos {
    At(usize),
    PostCall,
}

pub(super) struct HookSites<'tcx> {
    bb_sites: Vec<(BasicBlock, Vec<HookSite<'tcx>>)>,
    reserved: usize,
    /// Position of the sites pushed next in their block (see `HookSite::pos`).
    pos: Pos,
}

impl<'tcx> HookSites<'tcx> {
    pub(super) fn new() -> Self {
        Self {
            bb_sites: Vec::new(),
            reserved: 0,
            pos: Pos::At(0),
        }
    }

    pub(super) fn next_site(&mut self, bb_idx: BasicBlock) {
        self.bb_sites.push((bb_idx, Vec::new()));
        self.pos = Pos::At(0);
    }

    pub(super) fn set_pos(&mut self, pos: Pos) {
        self.pos = pos;
    }

    pub(super) fn push(&mut self, mut site: HookSite<'tcx>) {
        site.pos = self.pos;
        self.bb_sites.last_mut().unwrap().1.push(site)
    }

    pub(super) fn push_after(&mut self, mut site: HookSite<'tcx>) {
        site.pos = match self.pos {
            Pos::At(i) => Pos::At(i + 1),
            Pos::PostCall => Pos::PostCall,
        };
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
    args: ArgsKind<'tcx>,
    /// Last arguments giving ranges of memory, each as `(address, size)`.
    ranges: Vec<RangeArg<'tcx>>,
    span: Span,
    /// Where in its block the hook runs. The hook must run right before its
    /// statement, not earlier in the block: its range is computed from locals
    /// that earlier statements may assign.
    pos: Pos,
    /// Binds an argument of the call being made: the first local is the
    /// callee's parameter, not a local of the body being rewritten.
    binds_arg: bool,
}

pub(super) enum ArgsKind<'tcx> {
    Identity(Vec<NamedLocal>),
    /// Compile-time constants, passed as `usize`.
    Consts(Vec<usize>),
    Mixed(Vec<HookArg<'tcx>>),
}

pub(super) enum HookArg<'tcx> {
    Place(NamedLocal),
    Addr(Place<'tcx>),
    Value(Place<'tcx>),
    Int(Operand<'tcx>),
    Const(usize),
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
    pub(super) fn new(hook_fn: DefId, args: ArgsKind<'tcx>, span: Span, binds_arg: bool) -> Self {
        Self { hook_fn, args, ranges: Vec::new(), span, pos: Pos::At(0), binds_arg }
    }

    /// Marks the site as binding an argument of the call being made (see
    /// `binds_arg`), for sites built from several places.
    pub(super) fn binding(mut self, binds_arg: bool) -> Self {
        self.binds_arg = binds_arg;
        self
    }

    /// Appends a range argument, after the locals and earlier ranges.
    pub(super) fn with_range(mut self, range: RangeArg<'tcx>) -> Self {
        self.ranges.push(range);
        self
    }

    pub(super) fn ranges(&self) -> &[RangeArg<'tcx>] {
        &self.ranges
    }

    pub(super) fn hook_fn(&self) -> DefId {
        self.hook_fn
    }

    pub(super) fn args(&self) -> &ArgsKind<'tcx> {
        &self.args
    }

    pub(super) fn span(&self) -> Span {
        self.span
    }

    pub(super) fn pos(&self) -> Pos {
        self.pos
    }

    pub(super) fn binds_arg(&self) -> bool {
        self.binds_arg
    }

    /// The locals of the body being rewritten that the hook refers to.
    pub(super) fn body_locals(&self) -> impl Iterator<Item = Local> + '_ {
        let locals: Vec<Local> = match &self.args {
            ArgsKind::Identity(named) => named.iter().map(|n| n.local).collect(),
            ArgsKind::Consts(_) => Vec::new(),
            ArgsKind::Mixed(args) => args
                .iter()
                .filter_map(|arg| match arg {
                    HookArg::Place(named) => Some(named.local),
                    HookArg::Addr(place) | HookArg::Value(place) => Some(place.local),
                    HookArg::Int(Operand::Copy(place) | Operand::Move(place)) => Some(place.local),
                    HookArg::Int(Operand::Constant(_)) | HookArg::Const(_) => None,
                })
                .collect(),
        };
        locals.into_iter().skip(self.binds_arg as usize)
    }
}
