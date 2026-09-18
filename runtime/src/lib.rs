use std::fs::OpenOptions;
use std::io::{self, BufWriter, Write};
use std::{env, sync::LazyLock};

mod runtime;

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
