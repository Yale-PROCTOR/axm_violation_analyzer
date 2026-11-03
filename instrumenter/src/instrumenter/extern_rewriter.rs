use super::rewriter::OffsetRewriter;
use super::hook_sites::HookSites;
use rustc_span::def_id::DefId;
use rustc_span::{sym, Symbol};
use rustc_middle::ty::TyCtxt;
use rustc_middle::mir::{Body, BinOp};

pub struct ExternRewriter<'tcx, 'a> {
    tcx: TyCtxt<'tcx>,
    rewriter: OffsetRewriter<'tcx, 'a>,
    blacklist: Vec<(Symbol, Symbol)>,
}

impl<'tcx, 'a> ExternRewriter<'tcx, 'a> {
    pub fn new(tcx: TyCtxt<'tcx>, body: &'a mut Body<'tcx>) -> Self {
        Self {
            tcx,
            rewriter: OffsetRewriter::new(tcx, body),
            blacklist: vec![
                (sym::std, Symbol::intern("lang_start")),
                (sym::std, Symbol::intern("__rust_begin_short_backtrace")),
            ]
        }
    }

    pub fn run(&self, def: DefId) -> HookSites {
        let Some(item_name) = self.tcx.opt_item_name(def) else {
            return HookSites::new();
        };

        let crate_name = self.tcx.crate_name(def.krate);
        
        if !self.blacklist.contains(&(crate_name, item_name)) {
            self.rewriter.run()
        }
        else {
            HookSites::new()
        }
    }
}

pub fn intrinsic_effect(op: BinOp) -> IntrinsicEffect {
    match op {
        // Offset
        BinOp::Offset => IntrinsicEffect::DerivesPtr,

        // Integer/float arithmetic
        BinOp::Add | BinOp::AddUnchecked | BinOp::AddWithOverflow |
        BinOp::Sub | BinOp::SubUnchecked | BinOp::SubWithOverflow |
        BinOp::Mul | BinOp::MulUnchecked | BinOp::MulWithOverflow |
        BinOp::Div | BinOp::Rem |
        BinOp::BitXor | BinOp::BitAnd | BinOp::BitOr |
        BinOp::Shl | BinOp::ShlUnchecked | BinOp::Shr | BinOp::ShrUnchecked |
        // Comparisons
        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge |
        BinOp::Cmp => IntrinsicEffect::Scalar,
    }
}

pub enum IntrinsicEffect {
    DerivesPtr,
    Scalar,
}
