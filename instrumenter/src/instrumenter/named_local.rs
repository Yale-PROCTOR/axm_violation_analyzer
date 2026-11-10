use rustc_middle::ty::{self, TyCtxt};
use rustc_hir::def::DefKind;
use rustc_middle::mir::{
    Local, Body, Operand, VarDebugInfoContents
};

pub(super) struct NamedLocal {
    pub name: String,
    pub local: Local,
    pub slot: u64,
    pub deref: u64,
}

impl<'tcx> NamedLocal {
    const VAR_NOT_FOUND: &'static str = "<temp>";

    pub(super) fn new(
        tcx: TyCtxt<'tcx>,
        body: &Body<'tcx>,
        local: Local,
        slot: u64,
        deref: u64,
        func: &mut Option<&Operand<'tcx>>,
    ) -> Self {
        let name = 
            if let Some(operand) = func.take() {
                Self::callee_arg_name(tcx, body, local, operand)
            } else {
                Self::local_name(body, local)
            }.unwrap_or(Self::VAR_NOT_FOUND.into());

        Self { name, local, slot, deref }
    }

    fn local_name(body: &Body<'tcx>, local: Local) -> Option<String> {
        body.var_debug_info
            .iter()
            .find_map(|vdi| match vdi.value {
                VarDebugInfoContents::Place(p) if p.local == local && p.projection.is_empty() => {
                    Some(vdi.name.as_str().to_string())
                }
                _ => None,
            })
    }

    fn callee_arg_name(tcx: TyCtxt<'tcx>, body: &Body<'tcx>, local: Local, func: &Operand<'tcx>) -> Option<String> {
        if let ty::FnDef(callee_def_id, _) = *func.ty(&body.local_decls, tcx).kind() {
            if matches!(tcx.def_kind(callee_def_id), DefKind::Fn | DefKind::AssocFn) {
                let idx = local.as_usize() - 1;
                
                return tcx
                    .fn_arg_idents(callee_def_id)
                    .get(idx)
                    .and_then(|ident| *ident)
                    .map(|ident| ident.name.to_string())
            }
        }
        None
    }
}
