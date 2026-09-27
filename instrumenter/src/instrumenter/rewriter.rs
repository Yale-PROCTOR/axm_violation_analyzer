use super::hooks::HookInjector;
use rustc_middle::mir::{
    BasicBlock, BinOp, Body, Local, LocalDecls, Operand, Rvalue, Statement, StatementKind,
};
use rustc_middle::ty::{self, Ty, TyCtxt};
use rustc_span::def_id::DefId;
use rustc_span::Symbol;

pub struct OffsetRewriter {
    addr_of: DefId,
    ptr_copy: DefId,
    read: DefId,
    write: DefId,
    direct_write: DefId,
}

impl OffsetRewriter {
    pub fn new(tcx: TyCtxt<'_>) -> Self {
        let resolve = |name: &str| {
            tcx.get_diagnostic_item(Symbol::intern(name)).unwrap()
        };
        
        Self {
            addr_of: resolve("axm_addr_of"),
            ptr_copy: resolve("axm_ptr_copy"),
            read: resolve("axm_read"),
            write: resolve("axm_write"),
            direct_write: resolve("axm_direct_write"),
        }
    }

    pub fn run<'tcx>(&self, tcx: TyCtxt<'tcx>, body: &mut Body<'tcx>) {
        let mut sites: Vec<(BasicBlock, DefId, Vec<Local>)> = Vec::new();

        for (bb_idx, data) in body.basic_blocks.iter_enumerated() {
            for stmt in &data.statements {
                if let Some((hook_def_id, locals)) = self.classify_statement(tcx, &body.local_decls, stmt) {
                    sites.push((bb_idx, hook_def_id, locals));
                }
            }
        }

        HookInjector::inject(tcx, body, &sites);
    }

    fn classify_statement<'tcx>(&self, tcx: TyCtxt<'tcx>, local_decls: &LocalDecls<'tcx>, stmt: &Statement<'tcx>) -> Option<(DefId, Vec<Local>)> {
        match &stmt.kind {
            StatementKind::Assign(assign) => {
                let (place, rvalue) = &**assign;

                // *p = x
                if place.is_indirect() {
                    return Some((self.write, vec![place.local]));
                }

                match rvalue {
                    // p = &x, p = &mut x
                    Rvalue::Ref(_, _, referent) => 
                        Some((self.addr_of, vec![place.local, referent.local])),

                    // x = *p
                    Rvalue::Use(Operand::Copy(src) | Operand::Move(src)) if src.is_indirect() => {
                        Some((self.read, vec![place.local, src.local]))
                    }

                    // p = q
                    Rvalue::Use(Operand::Copy(src) | Operand::Move(src))
                        if Self::is_ptr_like(src.ty(local_decls, tcx).ty) =>
                    {
                        Some((self.ptr_copy, vec![place.local, src.local]))
                    }

                    // p = q.offset(i)
                    Rvalue::BinaryOp(BinOp::Offset, operands) => {
                        let (lhs, _rhs) = &**operands;
                        let src_local = match lhs {
                            Operand::Copy(src) | Operand::Move(src) => src.local,
                            Operand::Constant(_) => place.local,
                        };
                        Some((self.ptr_copy, vec![place.local, src_local]))
                    }

                    // x = 1
                    _ => Some((self.direct_write, vec![place.local])),
                }
            },
            _ => None,
        }
    }

    fn is_ptr_like(ty: Ty<'_>) -> bool {
        matches!(ty.kind(), ty::RawPtr(..) | ty::Ref(..))
    }
}
