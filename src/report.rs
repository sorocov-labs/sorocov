//! Reads counter events and turns them into line coverage.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fmt::Write as _,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result};
use serde_json::{Value, json};

use crate::{instrument::TOPIC, map::CoverageMap};

/// Counter words seen for one contract, OR-ed across every event.
#[derive(Debug, Default, Clone)]
pub struct Hits {
    pub words: Vec<u32>,
    pub events: usize,
    pub failed_events: usize,
}

impl Hits {
    pub fn merge(&mut self, words: &[u32], failed: bool) {
        if self.words.len() < words.len() {
            self.words.resize(words.len(), 0);
        }
        for (a, b) in self.words.iter_mut().zip(words) {
            *a |= b;
        }
        self.events += 1;
        if failed {
            self.failed_events += 1;
        }
    }

    pub fn probe_hit(&self, probe: usize) -> bool {
        self.words
            .get(probe / 32)
            .is_some_and(|w| w & (1 << (probe % 32)) != 0)
    }
}

/// Finds Soroban test snapshot files (`test_snapshots/**/*.json`) under
/// `root`, skipping `target` directories.
pub fn find_snapshots(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            let name = e.file_name();
            if p.is_dir() {
                if name != "target" && name != ".git" && name != "node_modules" {
                    stack.push(p);
                }
            } else if p.extension().is_some_and(|x| x == "json")
                && p.components().any(|c| c.as_os_str() == "test_snapshots")
            {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

/// Collects counter events from snapshot (or event list) JSON files,
/// keyed by module id.
pub fn collect(files: &[PathBuf]) -> Result<HashMap<u32, Hits>> {
    let mut hits: HashMap<u32, Hits> = HashMap::new();
    for f in files {
        let text =
            std::fs::read_to_string(f).with_context(|| format!("reading {}", f.display()))?;
        if f.extension().is_some_and(|x| x == "jsonl") {
            // One `{"module_id", "words", "failed_call"}` object per line,
            // written by the patched host during `sorocov test`.
            for (n, line) in text
                .lines()
                .enumerate()
                .filter(|(_, l)| !l.trim().is_empty())
            {
                let v: Value = serde_json::from_str(line)
                    .with_context(|| format!("parsing {} line {}", f.display(), n + 1))?;
                if let Some((id, words, failed)) = parse_recorded(&v) {
                    hits.entry(id).or_default().merge(&words, failed);
                }
            }
            continue;
        }
        let json: Value =
            serde_json::from_str(&text).with_context(|| format!("parsing {}", f.display()))?;
        let events = json
            .get("events")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for e in &events {
            if let Some((module_id, words, failed)) = parse_event(e) {
                hits.entry(module_id).or_default().merge(&words, failed);
            }
        }
    }
    Ok(hits)
}

/// Pulls `(module_id, words, failed_call)` out of one snapshot event, or
/// `None` if it isn't a sorocov event.
fn parse_event(e: &Value) -> Option<(u32, Vec<u32>, bool)> {
    let failed = e
        .get("failed_call")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let event = e.get("event").unwrap_or(e);
    let body = event.get("body")?.get("v0")?;
    let topics = body.get("topics")?.as_array()?;
    if topics.len() != 2 || topics[0].get("symbol")?.as_str()? != TOPIC {
        return None;
    }
    let module_id = topics[1].get("u32")?.as_u64()? as u32;
    let words = body
        .get("data")?
        .get("vec")?
        .as_array()?
        .iter()
        .map(|v| v.get("u32").and_then(Value::as_u64).map(|n| n as u32))
        .collect::<Option<Vec<_>>>()?;
    Some((module_id, words, failed))
}

fn parse_recorded(v: &Value) -> Option<(u32, Vec<u32>, bool)> {
    let id = v.get("module_id")?.as_u64()? as u32;
    let words = v
        .get("words")?
        .as_array()?
        .iter()
        .map(|w| w.as_u64().map(|n| n as u32))
        .collect::<Option<Vec<_>>>()?;
    Some((
        id,
        words,
        v.get("failed_call")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    ))
}

/// How reports order their files.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum SortBy {
    /// Alphabetically by path.
    #[default]
    Name,
    /// Least covered first, then by path.
    Coverage,
}

/// Options for [`LineCoverage::summary_with`].
#[derive(Debug, Clone, Copy, Default)]
pub struct SummaryOptions {
    pub sort: SortBy,
    /// Print the source of uncovered lines under each file.
    pub show_source: bool,
}

/// One file's numbers, as every report format shows them.
#[derive(Debug, Clone, PartialEq)]
pub struct FileRow {
    pub path: String,
    pub hit: usize,
    pub total: usize,
    /// Uncovered lines as inclusive `(first, last)` runs.
    pub missed: Vec<(u32, u32)>,
}

impl FileRow {
    pub fn percent(&self) -> f64 {
        pct(self.hit, self.total)
    }
}

/// Line coverage for one contract.
pub struct LineCoverage {
    /// file -> line -> covered
    pub files: BTreeMap<String, BTreeMap<u32, bool>>,
    /// function name -> (probes hit, probes total)
    pub functions: BTreeMap<String, (usize, usize)>,
}

/// Paths that belong to dependencies or the Rust toolchain, which reports
/// leave out unless `--all-files` is given.
pub fn is_dependency(path: &str) -> bool {
    path.contains("/.cargo/registry/")
        || path.contains("/.cargo/git/")
        || path.starts_with("/rustc/")
        || path.contains("/.rustup/")
        || path.contains("/rustlib/")
}

pub fn line_coverage(map: &CoverageMap, hits: &Hits, all_files: bool) -> LineCoverage {
    let mut files: BTreeMap<String, BTreeMap<u32, bool>> = BTreeMap::new();
    let mut functions: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut fn_has_own_lines: BTreeSet<u32> = BTreeSet::new();
    for (i, p) in map.probes.iter().enumerate() {
        let hit = hits.probe_hit(i);
        let mut own = false;
        for &(f, line) in &p.lines {
            let path = &map.files[f as usize];
            if !all_files && is_dependency(path) {
                continue;
            }
            own = true;
            let e = files
                .entry(path.clone())
                .or_default()
                .entry(line)
                .or_insert(false);
            *e |= hit;
        }
        if own {
            fn_has_own_lines.insert(p.function);
            let e = functions
                .entry(map.functions[p.function as usize].clone())
                .or_insert((0, 0));
            e.1 += 1;
            if hit {
                e.0 += 1;
            }
        }
    }
    LineCoverage { files, functions }
}

impl LineCoverage {
    pub fn totals(&self) -> (usize, usize) {
        let mut hit = 0;
        let mut total = 0;
        for lines in self.files.values() {
            total += lines.len();
            hit += lines.values().filter(|&&h| h).count();
        }
        (hit, total)
    }

    /// One row per file, ordered by `sort`.
    pub fn rows(&self, sort: SortBy) -> Vec<FileRow> {
        let mut rows: Vec<FileRow> = self
            .files
            .iter()
            .map(|(path, lines)| FileRow {
                path: path.clone(),
                hit: lines.values().filter(|&&h| h).count(),
                total: lines.len(),
                missed: ranges(lines.iter().filter(|(_, h)| !**h).map(|(l, _)| *l)),
            })
            .collect();
        if sort == SortBy::Coverage {
            rows.sort_by(|a, b| {
                a.percent()
                    .total_cmp(&b.percent())
                    .then(a.path.cmp(&b.path))
            });
        }
        rows
    }

    /// This contract's coverage as a JSON object (see
    /// docs/report-formats.md). `map` is the coverage map it came from.
    pub fn to_json(&self, map: &str) -> Value {
        let files: Vec<Value> = self
            .rows(SortBy::Name)
            .into_iter()
            .map(|r| {
                let lines: serde_json::Map<String, Value> = self.files[&r.path]
                    .iter()
                    .map(|(l, h)| (l.to_string(), Value::Bool(*h)))
                    .collect();
                json!({
                    "path": r.path,
                    "lines_hit": r.hit,
                    "lines_total": r.total,
                    "percent": r.percent(),
                    "uncovered": r.missed.iter().map(|&(a, b)| [a, b]).collect::<Vec<_>>(),
                    "lines": lines,
                })
            })
            .collect();
        let functions: Vec<Value> = self
            .functions
            .iter()
            .map(|(name, (hit, total))| json!({"name": name, "blocks_hit": hit, "blocks_total": total}))
            .collect();
        let (hit, total) = self.totals();
        json!({"map": map, "files": files, "functions": functions, "total": totals_json(hit, total)})
    }

    /// Files whose line coverage is below `min` percent, least covered
    /// first.
    pub fn files_below(&self, min: f64) -> Vec<FileRow> {
        self.rows(SortBy::Coverage)
            .into_iter()
            .filter(|r| r.percent() < min)
            .collect()
    }

    /// A Markdown table of files, then the uncovered lines, linked to the
    /// source on GitHub when `links` is given.
    pub fn to_markdown(&self, sort: SortBy, links: Option<&Links>) -> String {
        let name = |p: &str| links.and_then(|l| l.relative(p)).unwrap_or(p).to_string();
        let rows = self.rows(sort);
        let mut s = String::from("| File | Lines | Coverage |\n|---|---:|---:|\n");
        for r in &rows {
            let _ = writeln!(
                s,
                "| `{}` | {}/{} | {:.1}% |",
                name(&r.path),
                r.hit,
                r.total,
                r.percent()
            );
        }
        let (hit, total) = self.totals();
        let _ = writeln!(
            s,
            "| **Total** | **{hit}/{total}** | **{:.1}%** |",
            pct(hit, total)
        );
        let missed: Vec<&FileRow> = rows.iter().filter(|r| !r.missed.is_empty()).collect();
        if !missed.is_empty() {
            s.push_str("\n**Not covered**\n\n");
            for r in missed {
                let parts: Vec<String> = r
                    .missed
                    .iter()
                    .map(|&(a, b)| match links.and_then(|l| l.url(&r.path, a, b)) {
                        Some(u) => format!("[{}]({u})", range_text(a, b)),
                        None => range_text(a, b),
                    })
                    .collect();
                let _ = writeln!(s, "- `{}`: {}", name(&r.path), parts.join(", "));
            }
        }
        s
    }

    /// Writes an lcov tracefile (`TN`/`SF`/`DA`/`LF`/`LH` records).
    pub fn to_lcov(&self) -> String {
        let mut s = String::new();
        for (file, lines) in &self.files {
            let _ = writeln!(s, "TN:sorocov\nSF:{file}");
            for (line, hit) in lines {
                let _ = writeln!(s, "DA:{line},{}", u8::from(*hit));
            }
            let lh = lines.values().filter(|&&h| h).count();
            let _ = writeln!(s, "LF:{}\nLH:{lh}\nend_of_record", lines.len());
        }
        s
    }

    pub fn summary(&self) -> String {
        self.summary_with(&SummaryOptions::default())
    }

    /// The plain-text summary. With more than one file it ends with a
    /// table of files and percentages.
    pub fn summary_with(&self, opts: &SummaryOptions) -> String {
        let mut s = String::new();
        let rows = self.rows(opts.sort);
        for r in &rows {
            let _ = writeln!(
                s,
                "{}: {}/{} lines ({:.1}%)",
                r.path,
                r.hit,
                r.total,
                r.percent()
            );
            if !r.missed.is_empty() {
                let list: Vec<String> = r.missed.iter().map(|&(a, b)| range_text(a, b)).collect();
                let _ = writeln!(s, "  not covered: {}", list.join(", "));
                if opts.show_source {
                    s.push_str(&source_excerpt(&r.path, &r.missed));
                }
            }
        }
        if rows.len() > 1 {
            let w = rows.iter().map(|r| r.path.len()).max().unwrap_or(0).max(4);
            let _ = writeln!(s, "\n{:<w$}  {:>11}  {:>6}", "file", "lines", "cover");
            for r in &rows {
                let _ = writeln!(
                    s,
                    "{:<w$}  {:>11}  {:>5.1}%",
                    r.path,
                    format!("{}/{}", r.hit, r.total),
                    r.percent()
                );
            }
        }
        let (hit, total) = self.totals();
        let _ = writeln!(s, "total: {hit}/{total} lines ({:.1}%)", pct(hit, total));
        s
    }
}

fn totals_json(hit: usize, total: usize) -> Value {
    json!({"lines_hit": hit, "lines_total": total, "percent": pct(hit, total)})
}

/// The whole `--format json` document: one entry per coverage map and
/// the overall totals.
pub fn json_report(contracts: Vec<Value>, hit: usize, total: usize) -> Value {
    json!({"sorocov_report": 1, "contracts": contracts, "total": totals_json(hit, total)})
}

/// The source of each run in `missed`, numbered, or nothing when `path`
/// can't be read from here (for example a report made on another machine).
pub fn source_excerpt(path: &str, missed: &[(u32, u32)]) -> String {
    let Ok(text) = std::fs::read_to_string(path) else {
        return String::new();
    };
    let lines: Vec<&str> = text.lines().collect();
    let mut s = String::new();
    for &(a, b) in missed {
        for n in a..=b {
            if let Some(l) = n.checked_sub(1).and_then(|i| lines.get(i as usize)) {
                let _ = writeln!(s, "    {n:>5} | {l}");
            }
        }
    }
    s
}

/// Builds `blob/<sha>/<file>#L<n>` links for Markdown reports on GitHub.
pub struct Links {
    server: String,
    repo: String,
    sha: String,
    workspace: Option<String>,
}

impl Links {
    /// Reads `GITHUB_REPOSITORY` and `GITHUB_SHA` (plus `GITHUB_SERVER_URL`
    /// and `GITHUB_WORKSPACE` when set). `None` outside GitHub Actions.
    pub fn from_env() -> Option<Self> {
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        Some(Self {
            repo: var("GITHUB_REPOSITORY")?,
            sha: var("GITHUB_SHA")?,
            server: var("GITHUB_SERVER_URL").unwrap_or_else(|| "https://github.com".into()),
            workspace: var("GITHUB_WORKSPACE"),
        })
    }

    /// `path` relative to the repository, when it is inside it.
    pub fn relative<'a>(&self, path: &'a str) -> Option<&'a str> {
        let p = path.trim_start_matches("./");
        if !p.starts_with('/') && !p.contains(':') {
            return Some(p);
        }
        let ws = self.workspace.as_deref()?.trim_end_matches('/');
        p.strip_prefix(ws)?.strip_prefix('/')
    }

    /// A link to lines `a..=b` of `path`, when `path` is in the repository.
    pub fn url(&self, path: &str, a: u32, b: u32) -> Option<String> {
        let rel = self.relative(path)?;
        let anchor = if a == b {
            format!("L{a}")
        } else {
            format!("L{a}-L{b}")
        };
        Some(format!(
            "{}/{}/blob/{}/{rel}#{anchor}",
            self.server.trim_end_matches('/'),
            self.repo,
            self.sha
        ))
    }
}

pub fn pct(hit: usize, total: usize) -> f64 {
    if total == 0 {
        100.0
    } else {
        hit as f64 * 100.0 / total as f64
    }
}

/// Turns sorted line numbers into inclusive `(first, last)` runs.
pub fn ranges(lines: impl Iterator<Item = u32>) -> Vec<(u32, u32)> {
    let mut out: Vec<(u32, u32)> = Vec::new();
    for l in lines {
        match out.last_mut() {
            Some((_, b)) if l == *b + 1 => *b = l,
            _ => out.push((l, l)),
        }
    }
    out
}

/// `12` or `12-14`.
fn range_text(a: u32, b: u32) -> String {
    if a == b {
        a.to_string()
    } else {
        format!("{a}-{b}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_join_consecutive_lines() {
        assert_eq!(
            ranges([1, 2, 3, 5, 7, 8].into_iter()),
            [(1, 3), (5, 5), (7, 8)]
        );
        assert_eq!(range_text(5, 5), "5");
        assert_eq!(range_text(7, 8), "7-8");
    }

    fn two_files() -> LineCoverage {
        let mut files = BTreeMap::new();
        files.insert("a.rs".to_string(), BTreeMap::from([(1, true), (2, true)]));
        files.insert("b.rs".to_string(), BTreeMap::from([(1, true), (2, false)]));
        LineCoverage {
            files,
            functions: BTreeMap::new(),
        }
    }

    #[test]
    fn sorts_least_covered_first() {
        let cov = two_files();
        let names = |s| cov.rows(s).into_iter().map(|r| r.path).collect::<Vec<_>>();
        assert_eq!(names(SortBy::Name), ["a.rs", "b.rs"]);
        assert_eq!(names(SortBy::Coverage), ["b.rs", "a.rs"]);
        let summary = cov.summary_with(&SummaryOptions {
            sort: SortBy::Coverage,
            show_source: false,
        });
        assert!(
            summary
                .lines()
                .any(|l| l.starts_with("b.rs ") && l.ends_with(" 50.0%")),
            "{summary}"
        );
    }

    #[test]
    fn finds_files_below_a_threshold() {
        let below = two_files().files_below(80.0);
        assert_eq!(below.len(), 1);
        assert_eq!(below[0].path, "b.rs");
        assert!(two_files().files_below(50.0).is_empty());
    }

    #[test]
    fn markdown_links_uncovered_lines() {
        let links = Links {
            server: "https://github.com".into(),
            repo: "o/r".into(),
            sha: "abc".into(),
            workspace: Some("/w".into()),
        };
        let mut cov = two_files();
        let b = cov.files.remove("b.rs").unwrap();
        cov.files.insert("/w/src/b.rs".into(), b);
        let md = cov.to_markdown(SortBy::Name, Some(&links));
        assert!(md.contains("| `src/b.rs` | 1/2 | 50.0% |"), "{md}");
        assert!(
            md.contains("[2](https://github.com/o/r/blob/abc/src/b.rs#L2)"),
            "{md}"
        );
        assert!(md.contains("| **Total** | **3/4** | **75.0%** |"), "{md}");
        assert_eq!(links.url("/elsewhere/x.rs", 1, 3), None);
        assert_eq!(
            links.url("src/x.rs", 1, 3).as_deref(),
            Some("https://github.com/o/r/blob/abc/src/x.rs#L1-L3")
        );
    }

    #[test]
    fn parses_a_snapshot_event() {
        let e: Value = serde_json::json!({
            "event": {"ext": "v0", "contract_id": "C", "type_": "contract",
                "body": {"v0": {"topics": [{"symbol": "sorocov"}, {"u32": 7}],
                    "data": {"vec": [{"u32": 5}, {"u32": 0}]}}}},
            "failed_call": true
        });
        assert_eq!(parse_event(&e), Some((7, vec![5, 0], true)));
    }
}
