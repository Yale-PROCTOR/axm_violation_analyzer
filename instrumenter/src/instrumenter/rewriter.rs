use super::hooks::HookInjector;
use rustc_middle::mir::{
    BasicBlock, BinOp, Body, LocalDecls, Operand, Rvalue, Statement, StatementKind,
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
        let mut sites: Vec<(BasicBlock, DefId)> = Vec::new();

        for (bb_idx, data) in body.basic_blocks.iter_enumerated() {
            for stmt in &data.statements {
                if let Some(hook_def_id) = self.classify_statement(tcx, &body.local_decls, stmt) {
                    sites.push((bb_idx, hook_def_id));
                }
            }
        }

        HookInjector::inject(tcx, body, &sites);
    }

    fn classify_statement<'tcx>(&self, tcx: TyCtxt<'tcx>, local_decls: &LocalDecls<'tcx>, stmt: &Statement<'tcx>) -> Option<DefId> {
        match &stmt.kind {
            StatementKind::Assign(assign) => {
                let (place, rvalue) = &**assign;
 
                // *p = x
                if place.is_indirect() {
                    return Some(self.write);
                }
 
                match rvalue {
                    // p = &x, p = &mut x
                    Rvalue::Ref(..) => Some(self.addr_of),
 
                    // x = *p
                    Rvalue::Use(Operand::Copy(src) | Operand::Move(src)) if src.is_indirect() => {
                        Some(self.read)
                    }
 
                    // p = q
                    Rvalue::Use(Operand::Copy(src) | Operand::Move(src))
                        if Self::is_ptr_like(src.ty(local_decls, tcx).ty) =>
                    {
                        Some(self.ptr_copy)
                    }
 
                    // p = q.offset(i)
                    Rvalue::BinaryOp(BinOp::Offset, _) => Some(self.ptr_copy),
 
                    // x = 1
                    _ => Some(self.direct_write),
                }
            },
            _ => None,
        }
    }

    fn is_ptr_like(ty: Ty<'_>) -> bool {
        matches!(ty.kind(), ty::RawPtr(..) | ty::Ref(..))
    }
}
