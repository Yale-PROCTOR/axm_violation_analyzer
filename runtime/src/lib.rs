#![feature(rustc_private)]
#![allow(internal_features)]
#![feature(rustc_attrs)]

use std::sync::{Mutex, LazyLock, Arc};

mod runtime;
use runtime::engine::Engine;
use runtime::violation::Violation;
use runtime::target::{NamedTarget, Target, Local, Site};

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
            let location = ::std::panic::Location::caller();
            let site = $crate::runtime::target::Site::get_site(location);

            $(
                let (local, name) = $var;
                let $var = $crate::runtime::target::NamedTarget {
                    name,
                    target: $crate::runtime::target::Target {
                        local: $crate::runtime::target::Local::new(local),
                        metadata: None,
                    }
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
pub fn call_begin(nargs: u32) {
    ENGINE.lock().unwrap().call_begin(nargs);
}

#[track_caller]
#[rustc_diagnostic_item = "axm_call_ret"]
pub fn call_ret(dst: (u32, &'static str)) {
    let name = dst.1;
    let target = Target {
        local: Local::new(dst.0),
        metadata: None,
    };

    let location = std::panic::Location::caller();
    let site = Arc::new(Site::get_site(location));
    
    let named = NamedTarget { name, target };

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
