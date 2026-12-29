//! The coverage map written next to an instrumented contract.
//!
//! `sorocov instrument` writes it and `sorocov report` reads it. It holds
//! everything needed to turn counter words back into source lines, so a
//! report never needs the original WASM file.

use serde::{Deserialize, Serialize};

/// Bump when the layout changes in a way old readers can't handle.
pub const MAP_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(try_from = "MapFields")]
pub struct CoverageMap {
    /// Always [`MAP_VERSION`] for maps this build writes.
    pub sorocov: u32,
    /// Sent as the second event topic so reports can tell contracts apart.
    pub module_id: u32,
    /// SHA-256 of the WASM file before instrumentation, hex encoded.
    pub wasm_sha256: String,
    /// Number of 32-bit counter words the contract reports.
    pub words: u32,
    /// Where the contract flushes its counters.
    pub flush: FlushMode,
    /// Source files, referenced by index from [`Probe::lines`].
    pub files: Vec<String>,
    /// Function names, referenced by index from [`Probe::function`].
    pub functions: Vec<String>,
    /// One entry per probe. Probe `i` is bit `i % 32` of word `i / 32`.
    pub probes: Vec<Probe>,
}

/// [`CoverageMap`] as read from JSON, before [`CoverageMap::validate`].
#[derive(Deserialize)]
struct MapFields {
    sorocov: u32,
    module_id: u32,
    wasm_sha256: String,
    words: u32,
    flush: FlushMode,
    files: Vec<String>,
    functions: Vec<String>,
    probes: Vec<Probe>,
}

impl TryFrom<MapFields> for CoverageMap {
    type Error = String;

    fn try_from(f: MapFields) -> Result<Self, String> {
        let map = CoverageMap {
            sorocov: f.sorocov,
            module_id: f.module_id,
            wasm_sha256: f.wasm_sha256,
            words: f.words,
            flush: f.flush,
            files: f.files,
            functions: f.functions,
            probes: f.probes,
        };
        map.validate()?;
        Ok(map)
    }
}

impl CoverageMap {
    /// Checks that this build can read the map and that its indexes are
    /// consistent, so a hand-edited or truncated map gives an error when
    /// it is loaded instead of a panic in the report.
    pub fn validate(&self) -> Result<(), String> {
        if self.sorocov != MAP_VERSION {
            return Err(format!(
                "this is a version {} coverage map; this sorocov reads version {MAP_VERSION}",
                self.sorocov
            ));
        }
        let need = self.probes.len().div_ceil(32).max(1);
        if self.words as usize != need {
            return Err(format!(
                "the map says {} counter words, but its {} probes need {need}",
                self.words,
                self.probes.len()
            ));
        }
        for (i, p) in self.probes.iter().enumerate() {
            if p.function as usize >= self.functions.len() {
                return Err(format!(
                    "probe {i} refers to function {}, but the map lists {}",
                    p.function,
                    self.functions.len()
                ));
            }
            if let Some(&(f, _)) = p
                .lines
                .iter()
                .find(|(f, _)| *f as usize >= self.files.len())
            {
                return Err(format!(
                    "probe {i} refers to file {f}, but the map lists {}",
                    self.files.len()
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Probe {
    /// Index into [`CoverageMap::functions`].
    pub function: u32,
    /// `(file index, line)` pairs of the instructions this probe covers.
    pub lines: Vec<(u32, u32)>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum FlushMode {
    /// Flush when an exported function returns and just before a trap.
    #[default]
    Exit,
    /// Also flush before every host function call, so code that runs
    /// before a host function fails (for example `require_auth`) counts.
    Calls,
}

impl std::str::FromStr for FlushMode {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "exit" => Ok(FlushMode::Exit),
            "calls" => Ok(FlushMode::Calls),
            _ => Err(format!(
                "unknown flush mode `{s}` (expected `exit` or `calls`)"
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map() -> serde_json::Value {
        serde_json::json!({
            "sorocov": 1, "module_id": 1, "wasm_sha256": "", "words": 1, "flush": "exit",
            "files": ["a.rs"], "functions": ["f"],
            "probes": [{"function": 0, "lines": [[0, 3]]}]
        })
    }

    fn load(v: serde_json::Value) -> Result<CoverageMap, String> {
        serde_json::from_value(v).map_err(|e| e.to_string())
    }

    #[test]
    fn accepts_a_consistent_map() {
        assert!(load(map()).is_ok());
    }

    #[test]
    fn rejects_inconsistent_maps() {
        let mut v = map();
        v["probes"][0]["lines"][0][0] = 5.into();
        assert!(load(v).unwrap_err().contains("file 5"));
        let mut v = map();
        v["probes"][0]["function"] = 2.into();
        assert!(load(v).unwrap_err().contains("function 2"));
        let mut v = map();
        v["words"] = 3.into();
        assert!(load(v).unwrap_err().contains("counter words"));
        let mut v = map();
        v["sorocov"] = 9.into();
        assert!(load(v).unwrap_err().contains("version 9"));
    }
}
