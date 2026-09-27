use rustc_middle::mir::{
    BasicBlock, BasicBlockData, Body, CallSource, LocalDecl, Operand, Place, SourceInfo,
    Terminator, TerminatorKind, UnwindAction,
};
use rustc_middle::ty::TyCtxt;
use rustc_span::def_id::DefId;

pub struct HookInjector;

impl HookInjector {
    pub fn inject<'tcx>(tcx: TyCtxt<'tcx>, body: &mut Body<'tcx>, sites: &[(BasicBlock, DefId)]) {
        for &(bb_idx, hook_def_id) in sites.iter().rev() {
            let bb_data = std::mem::replace(&mut body.basic_blocks_mut()[bb_idx], BasicBlockData::new(None, false));
            let new_bb_idx = body.basic_blocks_mut().push(bb_data);
            body.basic_blocks_mut()[bb_idx] = Self::generate_hook(tcx, body, hook_def_id, new_bb_idx);
        }
    }

    fn generate_hook<'tcx>(tcx: TyCtxt<'tcx>, body: &mut Body<'tcx>, def_id: DefId, target: BasicBlock) -> BasicBlockData<'tcx> {
        let span = body.span;
        let ret_local = body.local_decls.push(LocalDecl::new(tcx.types.unit, span));
        let destination = Place::from(ret_local);
        let func = Operand::function_handle(tcx, def_id, [], span);

        BasicBlockData::new(
            Some(Terminator {
                source_info: SourceInfo::outermost(span),
                kind: TerminatorKind::Call {
                    func,
                        // TODO: Pass args to the runtime
                    args: Vec::new().into(),
                    destination,
                    target: Some(target),
                    unwind: UnwindAction::Continue,
                    call_source: CallSource::Misc,
                    fn_span: span,
                },
            }),
            false
        )
    }
}
