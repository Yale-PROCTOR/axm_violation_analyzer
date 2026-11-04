
use std::env;
use std::fs::OpenOptions;
use std::path::Path;
use std::io::{self, BufWriter, Write};
use std::sync::LazyLock;
use serde::Serialize;

use super::report::{LostLineage, Violation};
use super::{RuntimeLostLineage, RuntimeViolation};

pub struct Logger;

impl Logger {
    pub fn log_violation(violation: &RuntimeViolation) {
        let report = Violation::from_violation(violation);
        let _ = write_jsonl(LOG_FILE.as_str(), &report);
    }

    pub fn log_lost_lineage(lost: &RuntimeLostLineage) {
        let report = LostLineage::from_lost_lineage(lost);
        let _ = write_jsonl(LINEAGE_FILE.as_str(), &report);
    }
}

// TODO: Logging can be expensive. If performance becomes an issue, try
// skipping backtraces, buffering logs, using cheaper JSON serialization,
// or skipping hot paths.

static LOG_FILE: LazyLock<String> = LazyLock::new(|| {
    env::var("ANALYZER_LOG_FILE").unwrap_or_else(|_| "AXM_ANALYSIS.jsonl".into())
});

/// Lineage diagnostics go to their own file, so the violation log keeps a
/// single record shape. Defaults to `AXM_LINEAGE.jsonl` next to the log.
static LINEAGE_FILE: LazyLock<String> = LazyLock::new(|| {
    env::var("ANALYZER_LINEAGE_FILE").unwrap_or_else(|_| {
        Path::new(LOG_FILE.as_str())
            .with_file_name("AXM_LINEAGE.jsonl")
            .to_string_lossy()
            .into_owned()
    })
});

fn write_jsonl<T: Serialize>(path: &str, value: &T) -> io::Result<()> {
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;

    let mut writer = BufWriter::new(file);
    serde_json::to_writer(&mut writer, value)?;
    writer.write_all(b"\n")?;
    writer.flush()?;

    Ok(())
}
