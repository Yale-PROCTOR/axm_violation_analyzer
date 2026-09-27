#![feature(rustc_private)]
#![allow(internal_features)]
#![feature(rustc_attrs)]

use std::fs::OpenOptions;
use std::io::{self, BufWriter, Write};
use std::{env, sync::{Mutex, LazyLock}};

mod runtime;
use runtime::engine::Engine;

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

            $crate::ENGINE.lock().unwrap().$name($( $var, )+ ::std::sync::Arc::new(site) );
        }
    };
}

define_hook!(addr_of; dst, loc);
define_hook!(ptr_copy; dst, src);
define_hook!(read; var);
define_hook!(write; var);
define_hook!(direct_write; loc);

// TODO: Logging can be expensive. If performance becomes an issue, try
// skipping backtraces, buffering logs, using cheaper JSON serialization,
// or skipping hot paths.

static _LOG_FILE: LazyLock<String> = LazyLock::new(|| {
    env::var("ANALYZER_LOG_FILE")
        .unwrap_or_else(|_| "AXM_ANALYSIS.jsonl".into())
});

fn _write_log(info: ()) -> io::Result<()> {
    let log_file = _LOG_FILE.as_str();

    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_file)?;

    let mut writer = BufWriter::new(file);

    serde_json::to_writer(&mut writer, &info)?;
    writer.write_all(b"\n")?;

    Ok(())
}
