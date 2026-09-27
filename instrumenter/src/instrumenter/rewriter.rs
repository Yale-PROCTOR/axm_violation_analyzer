use super::hooks::HookInjector;
use rustc_middle::mir::{BasicBlock, Body, Statement};
use rustc_middle::ty::TyCtxt;
use rustc_span::def_id::DefId;
use rustc_span::Symbol;


pub struct OffsetRewriter {
    _addr_of: DefId,
    _ptr_copy: DefId,
    _read: DefId,
    _write: DefId,
    _direct_write: DefId,
}

impl OffsetRewriter {
    pub fn new(tcx: TyCtxt<'_>) -> Self {
        let resolve = |name: &str| {
            tcx.get_diagnostic_item(Symbol::intern(name)).unwrap()
        };
        
        Self {
            _addr_of: resolve("axm_addr_of"),
            _ptr_copy: resolve("axm_ptr_copy"),
            _read: resolve("axm_read"),
            _write: resolve("axm_write"),
            _direct_write: resolve("axm_direct_write"),
        }
    }

    pub fn run<'tcx>(&self, tcx: TyCtxt<'tcx>, body: &mut Body<'tcx>) {
        let mut sites: Vec<(BasicBlock, DefId)> = Vec::new();

        for (bb_idx, data) in body.basic_blocks.iter_enumerated() {
            for stmt in &data.statements {
                if let Some(hook_def_id) = self.classify_statement(stmt) {
                    sites.push((bb_idx, hook_def_id));
                }
            }
        }

        // TODO: inject hooks at sites
    }

    
    fn classify_statement<'tcx>(&self, _stmt: &Statement<'tcx>) -> Option<DefId> {
        todo!();
    }
}
