
use std::env;
use std::fs::OpenOptions;
use std::io::{self, BufWriter, Write};
use std::sync::LazyLock;
use serde::Serialize;

use crate::runtime::engine::Engine;

use super::report::Violation;
use super::RuntimeViolation;

pub struct Logger<'a> {
    engine: &'a Engine,
}

impl<'a> Logger<'a> {
    pub fn new(engine: &'a Engine) -> Self {
        Self { engine }
    }

    pub fn log_violation(&self, violation: &RuntimeViolation) {
        let report = Violation::from_violation(self.engine, violation);
        let _ = write_log(&report);
    }
}

// TODO: Logging can be expensive. If performance becomes an issue, try
// skipping backtraces, buffering logs, using cheaper JSON serialization,
// or skipping hot paths.

static LOG_FILE: LazyLock<String> = LazyLock::new(|| {
    env::var("ANALYZER_LOG_FILE").unwrap_or_else(|_| "AXM_ANALYSIS.jsonl".into())
});

pub(super) fn write_log<T: Serialize>(value: &T) -> io::Result<()> {
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(LOG_FILE.as_str())?;

    let mut writer = BufWriter::new(file);
    serde_json::to_writer(&mut writer, value)?;
    writer.write_all(b"\n")?;
    writer.flush()?;

    Ok(())
}
