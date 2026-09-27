#![feature(rustc_private)]

extern crate rustc_driver;
extern crate rustc_hir;
extern crate rustc_interface;
extern crate rustc_middle;
extern crate rustc_span;
extern crate rustc_index;
extern crate rustc_abi;

mod instrumenter;
use instrumenter::{MirRewriterCallbacks, PassthroughCallbacks};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    
    if args.len() < 2 {
        eprintln!("Usage: axm_violation_analyzer [OPTIONS] <PROJECT_PATH>");
        std::process::exit(1);
    }

    if args.iter().any(|a| a.starts_with("--print")) {
        let mut passthrough = PassthroughCallbacks;
        rustc_driver::run_compiler(&args[1..], &mut passthrough);
        return;
    }
    
    // Analyze and instrument source
    let mut rewriter = MirRewriterCallbacks;
    rustc_driver::run_compiler(&args[1..], &mut rewriter);
}
