use super::named_local::NamedLocal;
use rustc_middle::mir::{BasicBlock, Operand, Place};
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
    span: Span,
    pos: Pos,
}

pub(super) enum ArgsKind<'tcx> {
    Identity(Vec<NamedLocal>),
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

impl<'tcx> HookSite<'tcx> {
    pub(super) fn new(hook_fn: DefId, args: ArgsKind<'tcx>, span: Span) -> Self {
        Self { hook_fn, args, span, pos: Pos::At(0) }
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
}
