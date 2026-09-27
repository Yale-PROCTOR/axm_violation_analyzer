use rustc_middle::mir::interpret::Allocation;
use rustc_middle::mir::{
    AggregateKind, BasicBlock, BasicBlockData, Body, CallSource, Const, ConstOperand, ConstValue,
    Local, LocalDecl, Operand, Place, Rvalue, SourceInfo, Statement, StatementKind, 
    Terminator, TerminatorKind, UnwindAction, VarDebugInfoContents,
};
use rustc_middle::ty::{self, Ty, TyCtxt};
use rustc_span::def_id::DefId;
use rustc_span::Span;
use rustc_abi::FieldIdx;
use rustc_index::IndexVec;
use rustc_span::source_map::Spanned;

pub struct HookInjector;

impl HookInjector {
    pub fn inject<'tcx>(tcx: TyCtxt<'tcx>, body: &mut Body<'tcx>, sites: &[(BasicBlock, DefId, Vec<Local>)]) {
        let enclosing_def_id = body.source.def_id();

        for (bb_idx, hook_def_id, locals) in sites.iter().rev() {
            let bb_data = std::mem::replace(&mut body.basic_blocks_mut()[*bb_idx], BasicBlockData::new(None, false));
            let new_bb_idx = body.basic_blocks_mut().push(bb_data);
            let hook_bb = Self::generate_hook(tcx, body, enclosing_def_id, *hook_def_id, locals, new_bb_idx);
            body.basic_blocks_mut()[*bb_idx] = hook_bb;
        }
    }

    fn generate_hook<'tcx>(tcx: TyCtxt<'tcx>, body: &mut Body<'tcx>, enclosing_def_id: DefId, def_id: DefId, locals: &[Local], target: BasicBlock) -> BasicBlockData<'tcx> {
        let span = body.span;
        let mut statements = Vec::new();

        let args: Vec<Spanned<Operand<'tcx>>> = locals
            .iter()
            .map(|&local| {
                let operand = Self::identity_operand(tcx, body, &mut statements, enclosing_def_id, local, span);
                Spanned { node: operand, span }
            })
            .collect();

        let ret_local = body.local_decls.push(LocalDecl::new(tcx.types.unit, span));
        let destination = Place::from(ret_local);
        let func = Operand::function_handle(tcx, def_id, [], span);

        let mut bb_data = BasicBlockData::new(
            Some(Terminator {
                source_info: SourceInfo::outermost(span),
                kind: TerminatorKind::Call {
                    func,
                    args: args.into(),
                    destination,
                    target: Some(target),
                    unwind: UnwindAction::Continue,
                    call_source: CallSource::Misc,
                    fn_span: span,
                },
            }),
            false,
        );
        bb_data.statements = statements;
        bb_data
    }

    fn identity_operand<'tcx>(tcx: TyCtxt<'tcx>, body: &mut Body<'tcx>, statements: &mut Vec<Statement<'tcx>>, enclosing_def_id: DefId, local: Local, span: Span) -> Operand<'tcx> {
        let (hi, lo) = Self::def_path_hash_parts(tcx, enclosing_def_id);
        let name = Self::local_name(body, local);

        let tuple_ty = Ty::new_tup(
            tcx,
            &[tcx.types.u64, tcx.types.u64, tcx.types.u32, Ty::new_static_str(tcx)],
        );
        let tmp = body.local_decls.push(LocalDecl::new(tuple_ty, span));

        let fields: IndexVec<FieldIdx, Operand<'tcx>> = [
            Self::uint_operand(tcx, tcx.types.u64, hi as u128),
            Self::uint_operand(tcx, tcx.types.u64, lo as u128),
            Self::uint_operand(tcx, tcx.types.u32, local.as_u32() as u128),
            Self::str_operand(tcx, name),
        ]
        .into_iter()
        .collect();

        statements.push(Statement {
            source_info: SourceInfo::outermost(span),
            kind: StatementKind::Assign(Box::new((
                Place::from(tmp),
                Rvalue::Aggregate(Box::new(AggregateKind::Tuple), fields),
            ))),
        });

        Operand::Move(Place::from(tmp))
    }

    fn def_path_hash_parts(tcx: TyCtxt<'_>, def_id: DefId) -> (u64, u64) {
        let (a, b) = tcx.def_path_hash(def_id).0.split();
        (a.as_u64(), b.as_u64())
    }

    fn local_name(body: &Body<'_>, local: Local) -> &'static str {
        body.var_debug_info
            .iter()
            .find_map(|vdi| match vdi.value {
                VarDebugInfoContents::Place(p) if p.local == local && p.projection.is_empty() => {
                    Some(Box::leak(vdi.name.as_str().to_string().into_boxed_str()) as &'static str)
                }
                _ => None,
            })
            .unwrap_or("<temp>")
    }

    fn str_operand<'tcx>(tcx: TyCtxt<'tcx>, s: &str) -> Operand<'tcx> {
        let alloc = Allocation::from_bytes_byte_aligned_immutable(s.as_bytes(), ());
        let alloc_id = tcx.reserve_and_set_memory_alloc(tcx.mk_const_alloc(alloc));
        let val = ConstValue::Slice {
            data: tcx.global_alloc(alloc_id).unwrap_memory(),
            meta: s.len() as u64,
        };
        Operand::Constant(Box::new(ConstOperand {
            span: rustc_span::DUMMY_SP,
            user_ty: None,
            const_: Const::Val(val, Ty::new_static_str(tcx)),
        }))
    }

    fn uint_operand<'tcx>(tcx: TyCtxt<'tcx>, ty: Ty<'tcx>, v: u128) -> Operand<'tcx> {
        Operand::Constant(Box::new(ConstOperand {
            span: rustc_span::DUMMY_SP,
            user_ty: None,
            const_: Const::from_bits(tcx, v, ty::TypingEnv::fully_monomorphized(), ty),
        }))
    }
}
