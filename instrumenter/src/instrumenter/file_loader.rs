use std::sync::Arc;
use std::{fs, io};
use rustc_span::source_map::FileLoader;
use std::path::Path;

pub(super) struct VirtualFileLoader;

impl FileLoader for VirtualFileLoader {
    fn file_exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn read_file(&self, path: &Path) -> io::Result<String> {
        Rewriter::inject_epilogue(path)
    }

    fn read_binary_file(&self, path: &Path) -> io::Result<Arc<[u8]>> {
        Ok(fs::read(path)?.into())
    }
}

struct Rewriter;

impl Rewriter {
    const EXTERN_STMT: &str = "extern crate runtime_logger;";

    // TODO: `EXTERN_STMT` is not currently inserted into nested modules that require the runtime.
    // Add implementation here if C2Rust supports emitting nested modules.
    fn inject_epilogue(path: &Path) -> io::Result<String> {
        let mut content = fs::read_to_string(path)?;
        content.push_str(&format!("\n{}\n", Self::EXTERN_STMT));
        Ok(content)
    }
}
