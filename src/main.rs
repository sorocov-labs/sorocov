use std::{
    path::{Path, PathBuf},
    process::ExitCode,
};

use anyhow::{Context as _, Result, bail};
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum};
use sorocov::{
    instrument::{Options, instrument},
    map::{CoverageMap, FlushMode, MAP_VERSION},
    report,
};

#[derive(Parser)]
#[command(
    name = "sorocov",
    version,
    about = "Line coverage for Soroban contracts, measured on the compiled WASM"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Add coverage counters to a contract built with DWARF line tables.
    Instrument {
        /// The contract WASM files (built with the `coverage` profile).
        #[arg(required = true)]
        wasm: Vec<PathBuf>,
        /// Where to write the instrumented WASM. Defaults to overwriting
        /// the input, so tests that import it pick it up unchanged.
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Where to write the coverage map. Defaults to
        /// `<output>.sorocov.json`.
        #[arg(long)]
        map: Option<PathBuf>,
        /// When the contract reports its counters: `exit` (returns, panics
        /// and contract errors) or `calls` (also before every host call).
        #[arg(long, default_value = "exit")]
        flush: FlushMode,
        /// Also print how many probes each function got, largest first.
        #[arg(short, long)]
        verbose: bool,
    },
    /// Print a shell completion script to stdout.
    Completions {
        /// The shell to generate completions for.
        shell: clap_complete::Shell,
    },
    /// Run `cargo test` with a patched Soroban host that records coverage
    /// events from every contract call, including failed ones.
    Test {
        /// The workspace that holds the tests and `Cargo.lock`.
        #[arg(long, default_value = ".")]
        workspace: PathBuf,
        /// Where to write recorded events.
        #[arg(long, default_value = "target/sorocov/events.jsonl")]
        events: PathBuf,
        /// Extra arguments for `cargo test`, after `--`.
        #[arg(last = true)]
        cargo_args: Vec<String>,
    },
    /// Turn counter events from test snapshots into a coverage report.
    Report {
        /// Coverage maps written by `sorocov instrument`.
        #[arg(long = "map", required = true)]
        maps: Vec<PathBuf>,
        /// Directory to search for `test_snapshots/**/*.json`, or snapshot
        /// files to read directly.
        #[arg(default_value = ".")]
        inputs: Vec<PathBuf>,
        #[arg(long, value_enum, default_value = "summary")]
        format: Format,
        /// Write the report here instead of stdout.
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Include lines from dependencies and the Rust toolchain.
        #[arg(long)]
        all_files: bool,
        /// Fail when line coverage is below this percentage.
        #[arg(long)]
        fail_under: Option<f64>,
        /// Order of files in the summary and Markdown reports.
        #[arg(long, value_enum, default_value = "name")]
        sort: report::SortBy,
        /// Print the source of uncovered lines in the summary (when the
        /// files exist on this machine).
        #[arg(long)]
        show_source: bool,
        /// Fail when any single file's line coverage is below this
        /// percentage, and list those files.
        #[arg(long)]
        fail_under_file: Option<f64>,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Format {
    Summary,
    Lcov,
    Json,
    Markdown,
}

fn run() -> Result<()> {
    match parse_cli().cmd {
        Cmd::Instrument {
            wasm,
            output,
            map,
            flush,
            verbose,
        } => {
            if wasm.len() > 1 && (output.is_some() || map.is_some()) {
                return Err(UsageError(
                    "-o/--output and --map need a single input WASM; with several, each file \
                     is instrumented in place"
                        .into(),
                )
                .into());
            }
            for w in &wasm {
                instrument_one(w, output.clone(), map.clone(), flush, verbose)?;
            }
        }
        Cmd::Completions { shell } => {
            clap_complete::generate(
                shell,
                &mut Cli::command(),
                "sorocov",
                &mut std::io::stdout(),
            );
        }
        Cmd::Test {
            workspace,
            events,
            cargo_args,
        } => {
            // Test binaries run from their package directory, so hand them
            // an absolute path.
            let workspace = std::fs::canonicalize(&workspace)
                .with_context(|| format!("finding {}", workspace.display()))?;
            let events = if events.is_absolute() {
                events
            } else {
                workspace.join(events)
            };
            let ok = sorocov::host_patch::run_tests(&sorocov::host_patch::TestRun {
                workspace: &workspace,
                events: &events,
                cargo_args: &cargo_args,
            })?;
            eprintln!("recorded coverage events in {}", events.display());
            if !ok {
                bail!("cargo test failed");
            }
        }
        Cmd::Report {
            maps,
            inputs,
            format,
            output,
            all_files,
            fail_under,
            sort,
            show_source,
            fail_under_file,
        } => {
            let mut files = Vec::new();
            for i in &inputs {
                if i.is_dir() {
                    files.extend(report::find_snapshots(i));
                } else {
                    files.push(i.clone());
                }
            }
            let hits = report::collect(&files)?;
            let opts = report::SummaryOptions { sort, show_source };
            let mut text = String::new();
            let mut contracts = Vec::new();
            let links = report::Links::from_env();
            let mut below = Vec::new();
            let (mut hit, mut total) = (0, 0);
            for m in &maps {
                let map: CoverageMap = serde_json::from_str(
                    &std::fs::read_to_string(m)
                        .with_context(|| format!("reading {}", m.display()))?,
                )
                .with_context(|| format!("parsing {}", m.display()))?;
                if map.sorocov != MAP_VERSION {
                    bail!(
                        "{} is a version {} map; this sorocov reads version {MAP_VERSION}",
                        m.display(),
                        map.sorocov
                    );
                }
                let h = hits.get(&map.module_id).cloned().unwrap_or_default();
                if h.events == 0 {
                    eprintln!(
                        "warning: no counter events for {} in {} snapshot files; did the tests run the instrumented WASM?",
                        m.display(),
                        files.len()
                    );
                }
                let cov = report::line_coverage(&map, &h, all_files);
                let (a, b) = cov.totals();
                hit += a;
                total += b;
                if let Some(min) = fail_under_file {
                    below.extend(cov.files_below(min));
                }
                match format {
                    Format::Summary => text.push_str(&cov.summary_with(&opts)),
                    Format::Lcov => text.push_str(&cov.to_lcov()),
                    Format::Json => contracts.push(cov.to_json(&m.display().to_string())),
                    Format::Markdown => text.push_str(&cov.to_markdown(sort, links.as_ref())),
                }
            }
            if let Format::Json = format {
                text = serde_json::to_string_pretty(&report::json_report(contracts, hit, total))?;
                text.push('\n');
            }
            match output {
                Some(p) => {
                    std::fs::write(&p, &text).with_context(|| format!("writing {}", p.display()))?
                }
                None => print!("{text}"),
            }
            if let Some(min) = fail_under {
                let got = report::pct(hit, total);
                if got < min {
                    bail!("line coverage {got:.1}% is below --fail-under {min}%");
                }
            }
            if let (Some(min), false) = (fail_under_file, below.is_empty()) {
                let list: Vec<String> = below
                    .iter()
                    .map(|r| format!("  {}: {:.1}%", r.path, r.percent()))
                    .collect();
                bail!(
                    "{} file(s) below --fail-under-file {min}%:\n{}",
                    below.len(),
                    list.join("\n")
                );
            }
        }
    }
    Ok(())
}

fn default_map_path(output: &std::path::Path) -> PathBuf {
    let mut s = output.as_os_str().to_owned();
    s.push(".sorocov.json");
    PathBuf::from(s)
}

/// Probes per function in `map`, largest first, then by name.
fn probe_counts(map: &CoverageMap) -> Vec<(&str, usize)> {
    let mut counts = vec![0usize; map.functions.len()];
    for p in &map.probes {
        if let Some(c) = counts.get_mut(p.function as usize) {
            *c += 1;
        }
    }
    let mut out: Vec<(&str, usize)> = map
        .functions
        .iter()
        .map(String::as_str)
        .zip(counts)
        .collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    out
}

/// Instruments one WASM file and writes it with its coverage map.
fn instrument_one(
    wasm: &Path,
    output: Option<PathBuf>,
    map: Option<PathBuf>,
    flush: FlushMode,
    verbose: bool,
) -> Result<()> {
    let bytes = std::fs::read(wasm).with_context(|| format!("reading {}", wasm.display()))?;
    let out = instrument(&bytes, &Options { flush })?;
    let output = output.unwrap_or_else(|| wasm.to_path_buf());
    let map_path = map.unwrap_or_else(|| default_map_path(&output));
    std::fs::write(&output, &out.wasm).with_context(|| format!("writing {}", output.display()))?;
    std::fs::write(&map_path, serde_json::to_string_pretty(&out.map)?)
        .with_context(|| format!("writing {}", map_path.display()))?;
    eprintln!(
        "instrumented {}: {} probes in {} functions, {} -> {} bytes; map at {}",
        wasm.display(),
        out.map.probes.len(),
        out.map.functions.len(),
        bytes.len(),
        out.wasm.len(),
        map_path.display()
    );
    if verbose {
        for (name, n) in probe_counts(&out.map).into_iter().filter(|(_, n)| *n > 0) {
            eprintln!("  {n:>6}  {name}");
        }
    }
    Ok(())
}

/// A problem with the arguments or inputs, as opposed to a check that
/// failed (tests, `--fail-under`).
#[derive(Debug)]
struct UsageError(String);

impl std::fmt::Display for UsageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for UsageError {}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Error: {e:?}");
            ExitCode::from(exit_code(&e))
        }
    }
}

/// 2 when the arguments or inputs are wrong (clap uses 2 for its own
/// errors too), 1 when sorocov ran and a check failed.
fn exit_code(e: &anyhow::Error) -> u8 {
    let usage = e
        .chain()
        .any(|c| c.is::<UsageError>() || c.is::<std::io::Error>() || c.is::<serde_json::Error>());
    if usage { 2 } else { 1 }
}

/// Parses the arguments, with a long version that names the
/// soroban-env-host versions `sorocov test` can patch.
fn parse_cli() -> Cli {
    let (lo, hi) = sorocov::host_patch::HOST_VERSIONS;
    let long = format!(
        "{} (patches soroban-env-host {lo}-{hi})",
        env!("CARGO_PKG_VERSION")
    );
    // clap wants a `&'static str`; this runs once per process.
    let long: &'static str = Box::leak(long.into_boxed_str());
    let matches = Cli::command().long_version(long).get_matches();
    Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sorocov::map::Probe;

    fn map(functions: &[&str], probes: &[u32]) -> CoverageMap {
        CoverageMap {
            sorocov: MAP_VERSION,
            module_id: 0,
            wasm_sha256: String::new(),
            words: 1,
            flush: FlushMode::Exit,
            files: vec![],
            functions: functions.iter().map(|s| s.to_string()).collect(),
            probes: probes
                .iter()
                .map(|&function| Probe {
                    function,
                    lines: vec![],
                })
                .collect(),
        }
    }

    #[test]
    fn probe_counts_are_largest_first_then_by_name() {
        let m = map(&["b", "a", "c"], &[2, 0, 2, 1, 0]);
        assert_eq!(probe_counts(&m), [("b", 2), ("c", 2), ("a", 1)]);
    }

    #[test]
    fn usage_and_input_errors_exit_2() {
        let missing = std::fs::read("definitely/not/here.json")
            .context("reading the map")
            .unwrap_err();
        assert_eq!(exit_code(&missing), 2);
        assert_eq!(exit_code(&UsageError("bad".into()).into()), 2);
        assert_eq!(
            exit_code(&anyhow::anyhow!("line coverage 10% is below 80%")),
            1
        );
    }
}
