use rustc_span::def_id::DefId;
use rustc_span::sym;
use rustc_middle::ty::TyCtxt;
use rustc_middle::mir::BinOp;

pub fn instrument_def(tcx: TyCtxt<'_>, def: DefId) -> bool {
    if !matches!(tcx.crate_name(def.krate), sym::core | sym::alloc | sym::std) {
        return false;
    }

    let path = tcx.def_path(def);
    matches!(
        path.data.first().and_then(|segment| segment.data.get_opt_name()),
        Some(sym::ptr | sym::slice | sym::option)
    )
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
