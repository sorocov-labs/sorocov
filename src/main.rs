use std::path::PathBuf;

use anyhow::{Context as _, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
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
        /// The contract WASM file (built with the `coverage` profile).
        wasm: PathBuf,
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

fn main() -> Result<()> {
    match Cli::parse().cmd {
        Cmd::Instrument {
            wasm,
            output,
            map,
            flush,
        } => {
            let bytes =
                std::fs::read(&wasm).with_context(|| format!("reading {}", wasm.display()))?;
            let out = instrument(&bytes, &Options { flush })?;
            let output = output.unwrap_or_else(|| wasm.clone());
            let map_path = map.unwrap_or_else(|| default_map_path(&output));
            std::fs::write(&output, &out.wasm)
                .with_context(|| format!("writing {}", output.display()))?;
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
