//! Maps code offsets in a WASM file to source lines using its DWARF
//! line tables.

use std::{borrow::Cow, collections::HashMap};

use anyhow::{Context as _, Result};
use wasmparser::{Parser, Payload};

/// Source lines for code offsets in one WASM file.
pub struct LineTable {
    /// Byte offset where the code section's contents start. DWARF
    /// addresses are relative to it.
    code_start: u64,
    ctx: Option<addr2line::Context<gimli::EndianSlice<'static, gimli::LittleEndian>>>,
}

impl LineTable {
    /// Reads the code section offset and DWARF sections from `wasm`. A
    /// file with no DWARF gives a table that maps nothing.
    pub fn new(wasm: &[u8]) -> Result<Self> {
        let mut code_start = None;
        let mut sections: HashMap<String, Vec<u8>> = HashMap::new();
        for payload in Parser::new(0).parse_all(wasm) {
            match payload.context("reading WASM sections")? {
                Payload::CodeSectionStart { range, .. } => code_start = Some(range.start as u64),
                Payload::CustomSection(reader) if reader.name().starts_with(".debug_") => {
                    sections.insert(reader.name().to_string(), reader.data().to_vec());
                }
                _ => {}
            }
        }
        let code_start = code_start.unwrap_or(0);
        if !sections.contains_key(".debug_line") {
            return Ok(Self {
                code_start,
                ctx: None,
            });
        }
        // The table lives as long as the process; leaking keeps the
        // borrowed gimli types simple.
        let sections: &'static HashMap<String, Vec<u8>> = Box::leak(Box::new(sections));
        let dwarf = gimli::Dwarf::load(|id| -> Result<_, gimli::Error> {
            let data = sections.get(id.name()).map(|d| d.as_slice()).unwrap_or(&[]);
            Ok(gimli::EndianSlice::new(data, gimli::LittleEndian))
        })?;
        let ctx = addr2line::Context::from_dwarf(dwarf).context("reading DWARF line tables")?;
        Ok(Self {
            code_start,
            ctx: Some(ctx),
        })
    }

    /// True when the file had DWARF line tables.
    pub fn has_lines(&self) -> bool {
        self.ctx.is_some()
    }

    /// The source file and line for the instruction at `offset`, a byte
    /// offset in the WASM file.
    pub fn lookup(&self, offset: u32) -> Option<(Cow<'static, str>, u32)> {
        let ctx = self.ctx.as_ref()?;
        let addr = (offset as u64).checked_sub(self.code_start)?;
        let loc = ctx.find_location(addr).ok()??;
        Some((Cow::Owned(normalize_path(loc.file?)), loc.line?))
    }
}

/// Uses `/` as the separator, so paths from contracts built on Windows
/// match the same patterns as Unix ones (dependency filters, sorocov-web,
/// lcov consumers).
pub fn normalize_path(path: &str) -> String {
    // `\\?\C:\...` paths come from tools that canonicalize on Windows.
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    path.replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::is_dependency;

    #[test]
    fn windows_paths_use_forward_slashes() {
        assert_eq!(
            normalize_path(r"C:\work\counter\src\lib.rs"),
            "C:/work/counter/src/lib.rs"
        );
        assert_eq!(normalize_path(r"\\?\C:\work\lib.rs"), "C:/work/lib.rs");
        assert_eq!(normalize_path("/home/u/lib.rs"), "/home/u/lib.rs");
    }

    #[test]
    fn windows_dependency_paths_are_left_out() {
        for p in [
            r"C:\Users\x\.cargo\registry\src\index.crates.io-1\soroban-sdk-30.0.0\src\env.rs",
            r"C:\Users\x\.cargo\git\checkouts\dep\src\lib.rs",
            r"C:\Users\x\.rustup\toolchains\stable\lib\rustlib\src\rust\library\core\src\num.rs",
        ] {
            assert!(is_dependency(&normalize_path(p)), "{p}");
        }
        assert!(!is_dependency(&normalize_path(
            r"C:\work\counter\src\lib.rs"
        )));
    }
}
