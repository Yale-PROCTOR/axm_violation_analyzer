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

#[cfg(test)]
mod tests;

static ENGINE: LazyLock<Mutex<Engine>> =
    LazyLock::new(|| Mutex::new(Engine::new()));

macro_rules! define_hook {
    ($name:ident; $( $var:ident ),+ $(,)?) => {
        #[track_caller]
        #[rustc_diagnostic_item = concat!("axm_", stringify!($name))]
        pub fn $name(
            $( $var: (u32, &'static str) ),+
        ) {
            let location = ::std::panic::Location::caller();
            let site = $crate::runtime::local::Site::get_site(location);

            $(
                let (local, name) = $var;
                let $var = $crate::runtime::local::NamedLocal {
                    name,
                    local: $crate::runtime::local::Local::new(local),
                };
            )+

            $crate::ENGINE.lock().unwrap().$name($( $var, )+ ::std::sync::Arc::new(site));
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
    ENGINE.lock().unwrap().call_begin(nargs);
}

#[track_caller]
#[rustc_diagnostic_item = "axm_call_ret"]
pub fn call_ret(dst: (u32, &'static str)) {
    let name = dst.1;
    let local = Local::new(dst.0);

    let location = std::panic::Location::caller();
    let site = Arc::new(Site::get_site(location));
    
    let named = NamedLocal { name, local };

    let mut engine = ENGINE.lock().unwrap();
    log_violations(engine.call_ret(named, site), &mut *engine);
}

#[rustc_diagnostic_item = "axm_call_end"]
pub fn call_end() {
    let mut engine = ENGINE.lock().unwrap();
    log_violations(engine.call_end(), &mut *engine);
}


fn log_violations(violations: Vec<Violation>, engine: &mut Engine) {
    if !violations.is_empty() {
        let logger = Logger::new(engine);
        for violation in &violations {
            logger.log_violation(violation);
        }
    }
}
