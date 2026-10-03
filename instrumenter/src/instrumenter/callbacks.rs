use super::file_loader::VirtualFileLoader;
use super::rewriter::OffsetRewriter;
use super::hooks::HookInjector;
use rustc_driver::{Callbacks, Compilation};
use rustc_interface::{DEFAULT_QUERY_PROVIDERS, interface::Compiler, Config};
use rustc_middle::ty::TyCtxt;
use rustc_span::def_id::LocalDefId;

// Probe cargo invocations and noop if needed (e.g. rustc --print=cfg)
pub struct PassthroughCallbacks;
impl rustc_driver::Callbacks for PassthroughCallbacks {}

pub struct MirRewriterCallbacks;

impl MirRewriterCallbacks {
    const REWRITTEN_MIR: for<'tcx> fn(TyCtxt<'tcx>, LocalDefId) -> &'tcx rustc_middle::mir::Body<'tcx> = |tcx, def| {
        let mut body = (DEFAULT_QUERY_PROVIDERS.optimized_mir)(tcx, def).clone();
        
        let hook_sites = OffsetRewriter::new(tcx, &mut body).run();
        HookInjector::new(tcx, &mut body).inject(hook_sites);

        tcx.arena.alloc(body)
    };
}

impl Callbacks for MirRewriterCallbacks {
    fn config(&mut self, config: &mut Config) {
        config.opts.unstable_opts.mir_opt_level = Some(0);
        config.file_loader = Some(Box::new(VirtualFileLoader {}));
        config.override_queries = Some(|_session, queries| {
            queries.optimized_mir = Self::REWRITTEN_MIR;
        });
    }

    fn after_analysis<'tcx>(&mut self, _compiler: &Compiler, _tcx: TyCtxt<'tcx>) -> Compilation {
        Compilation::Continue
    }
}
