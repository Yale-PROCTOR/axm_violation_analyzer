#![feature(rustc_private)]
#![allow(internal_features)]
#![feature(rustc_attrs)]

use std::sync::{Mutex, LazyLock};

mod runtime;
use runtime::engine::Engine;

mod logger;
use logger::Logger;

static ENGINE: LazyLock<Mutex<Engine>> =
    LazyLock::new(|| Mutex::new(Engine::new()));

macro_rules! define_hook {
    ($name:ident; $( $var:ident ),+ $(,)?) => {
        #[track_caller]
        #[rustc_diagnostic_item = concat!("axm_", stringify!($name))]
        pub fn $name(
            $( $var: (u64, u64, u32, &'static str) ),+
        ) {
            let location = ::std::panic::Location::caller();
            let site = $crate::runtime::target::Site::get_site(location);

            $(
                let (hi, lo, local, name) = $var;
                let $var = $crate::runtime::target::NamedTarget {
                    name,
                    target: $crate::runtime::target::Target {
                        local: $crate::runtime::target::Local { def_path_hash: (hi, lo), local },
                        metadata: None,
                    }
                };
            )+

            let mut engine = $crate::ENGINE.lock().unwrap();
            engine.$name($( $var, )+ ::std::sync::Arc::new(site));
            log_violations(&mut *engine);
        }
    };
}

define_hook!(addr_of; dst, loc);
define_hook!(ptr_copy; dst, src);
define_hook!(read; var);
define_hook!(write; var);
define_hook!(direct_write; loc);

fn log_violations(engine: &mut Engine) {
    let violations = engine.flush_violations();
    if !violations.is_empty() {
        let logger = Logger::new(engine);
        for violation in &violations {
            logger.log_violation(violation);
        }
    }
}
