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

#[rustc_diagnostic_item = "axm_addr_of"]
pub fn addr_of(dst: String, loc: String, site: String) {
    ENGINE.lock().unwrap().addr_of(dst, loc, site);
}

#[rustc_diagnostic_item = "axm_ptr_copy"]
pub fn ptr_copy(dst: String, src: String, site: String) {
    ENGINE.lock().unwrap().ptr_copy(dst, src, site);
}

#[rustc_diagnostic_item = "axm_read"]
pub fn read(var: String, site: String) {
    ENGINE.lock().unwrap().read(var, site);
}

#[rustc_diagnostic_item = "axm_write"]
pub fn write(var: String, site: String) {
    ENGINE.lock().unwrap().write(var, site);
}

#[rustc_diagnostic_item = "axm_direct_write"]
pub fn direct_write(loc: String, site: String) {
    ENGINE.lock().unwrap().direct_write(loc, site);
}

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
