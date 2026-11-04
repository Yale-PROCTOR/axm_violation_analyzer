#![feature(rustc_private)]
#![allow(internal_features)]
#![feature(rustc_attrs)]

use std::panic::Location;
use std::sync::{Mutex, LazyLock, Arc};

mod runtime;
use runtime::engine::Engine;
use runtime::local::{NamedLocal, Local, Site};

mod logger;
use logger::Logger;

static ENGINE: LazyLock<Mutex<Engine>> =
    LazyLock::new(|| Mutex::new(Engine::new()));

/// Runs `f` on the engine, then logs every violation it detected. Logging
/// right away (rather than when a frame is popped) keeps violations raised in
/// frames that are never popped by an instrumented caller, and survives an
/// abnormal process exit.
fn with_engine(f: impl FnOnce(&mut Engine)) {
    let mut engine = ENGINE.lock().unwrap();
    f(&mut engine);
    for violation in &engine.take_violations() {
        Logger::log_violation(violation);
    }
    for lost in &engine.take_lost_lineage() {
        Logger::log_lost_lineage(lost);
    }
}

macro_rules! define_hook {
    ($name:ident; $( $var:ident ),+ $(,)?) => {
        #[track_caller]
        #[rustc_diagnostic_item = concat!("axm_", stringify!($name))]
        pub fn $name(
            $( $var: (u32, &'static str) ),+
        ) {
            let site = $crate::runtime::local::Site::get_site();

            $(
                let (local, name) = $var;
                let $var = $crate::runtime::local::NamedLocal {
                    name,
                    local: $crate::runtime::local::Local::new(local),
                };
            )+

            $crate::with_engine(|engine| engine.$name($( $var, )+ ::std::sync::Arc::new(site)));
        }
    };
}

define_hook!(addr_of; dst, loc);
define_hook!(ptr_copy; dst, src);
define_hook!(read; var);
define_hook!(write; var);
define_hook!(direct_write; loc);
define_hook!(load; dst);


#[rustc_diagnostic_item = "axm_call_begin"]
pub fn call_begin(nargs: usize, callee: usize) {
    with_engine(|engine| engine.call_begin(nargs, callee));
}

#[track_caller]
#[rustc_diagnostic_item = "axm_call_ret"]
pub fn call_ret(dst: (u32, &'static str)) {
    let name = dst.1;
    let local = Local::new(dst.0);

    let site = Arc::new(Site::get_site());
    
    let named = NamedLocal { name, local };

    with_engine(|engine| engine.call_ret(named, site));
}

#[rustc_diagnostic_item = "axm_call_end"]
pub fn call_end() {
    with_engine(|engine| engine.call_end());
}

#[track_caller]
#[rustc_diagnostic_item = "axm_fn_entry"]
pub fn fn_entry(nargs: usize, extern_abi: usize) {
    let location = Location::caller();
    with_engine(|engine| engine.fn_entry(nargs, extern_abi != 0, location));
}

#[rustc_diagnostic_item = "axm_fn_exit"]
pub fn fn_exit() {
    with_engine(|engine| engine.fn_exit());
}
