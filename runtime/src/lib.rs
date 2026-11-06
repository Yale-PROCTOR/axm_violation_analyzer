#![feature(rustc_private)]
#![allow(internal_features)]
#![feature(rustc_attrs)]

use std::sync::{Mutex, LazyLock, Arc};

mod runtime;
use runtime::engine::Engine;
use runtime::violation::Violation;
use runtime::local::{NamedLocal, Local, Site};

mod logger;
use logger::Logger;

static ENGINE: LazyLock<Mutex<Engine>> =
    LazyLock::new(|| Mutex::new(Engine::new()));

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


#[rustc_diagnostic_item = "axm_call_begin"]
pub fn call_begin(nargs: usize) {
    with_engine(|engine| engine.call_begin(nargs));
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

#[rustc_diagnostic_item = "axm_fn_entry"]
pub fn fn_entry() {
    with_engine(|engine| engine.fn_entry());
}

#[rustc_diagnostic_item = "axm_fn_exit"]
pub fn fn_exit() {
    with_engine(|engine| engine.fn_exit());
}


fn with_engine(f: impl FnOnce(&mut Engine)) {
    let mut engine = ENGINE.lock().unwrap();
    f(&mut engine);
    log_violations(&engine.take_violations());
    
}

fn log_violations(violations: &Vec<Violation>) {
    for violation in violations {
        Logger::log_violation(violation);
    }
}
