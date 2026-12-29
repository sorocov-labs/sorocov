//! Runs `cargo test` against a lightly patched `soroban-env-host`.
//!
//! Soroban's test host clears its event buffer at the start of every
//! top-level contract call, and nothing outside the SDK can hook in before
//! that happens (the invocation hook is taken by the SDK and the trace
//! hook is crate-private). Without help, only the last call of each test
//! would report coverage, and a `try_` call that fails in the middle of a
//! test would be lost entirely.
//!
//! So, for the coverage run only, sorocov copies the `soroban-env-host`
//! version in `Cargo.lock` out of the local cargo registry, inserts a few
//! lines that append sorocov events to `$SOROCOV_EVENTS` just before the
//! buffer is cleared, and points cargo at the copy with `--config patch`.
//! The tests and contracts don't change, and `Cargo.lock` is restored
//! afterwards.

use std::{
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context as _, Result, bail};

/// The code inserted into the host.
const SNIPPET: &str = include_str!("snippet.rs");

/// The lines the snippet goes in front of, in
/// `src/host/invocation_metering.rs`. They are the same in
/// soroban-env-host 22 through 30.
const ANCHOR: &str =
    "            host.budget_ref().reset()?;\n            host.try_borrow_events_mut()?.clear();";

/// The soroban-env-host major versions [`ANCHOR`] has been checked
/// against, inclusive.
pub const HOST_VERSIONS: (u32, u32) = (22, 30);

const MARKER: &str = ".sorocov-patched";

/// Finds the single `soroban-env-host` version in a `Cargo.lock`.
pub fn locked_host_version(lockfile: &str) -> Result<String> {
    let mut versions = Vec::new();
    let mut lines = lockfile.lines();
    while let Some(line) = lines.next() {
        if line.trim() != "name = \"soroban-env-host\"" {
            continue;
        }
        if let Some(v) = lines
            .next()
            .and_then(|l| l.trim().strip_prefix("version = \""))
        {
            versions.push(v.trim_end_matches('"').to_string());
        }
    }
    versions.dedup();
    match versions.as_slice() {
        [v] => Ok(v.clone()),
        [] => bail!(
            "Cargo.lock has no soroban-env-host; run `cargo generate-lockfile` in a workspace that depends on soroban-sdk"
        ),
        many => bail!(
            "Cargo.lock has several soroban-env-host versions ({}); sorocov needs exactly one",
            many.join(", ")
        ),
    }
}

/// Inserts the snippet into the source of `invocation_metering.rs`.
pub fn patch_source(source: &str) -> Result<String> {
    if source.contains("sorocov: the host is about to clear events") {
        return Ok(source.to_string());
    }
    match source.matches(ANCHOR).count() {
        1 => Ok(source.replacen(ANCHOR, &format!("{SNIPPET}{ANCHOR}"), 1)),
        0 => bail!(
            "this soroban-env-host version doesn't have the code sorocov patches; \
             please open an issue with the version from Cargo.lock"
        ),
        _ => bail!(
            "the code sorocov patches appears more than once in this soroban-env-host version"
        ),
    }
}

fn cargo_home() -> PathBuf {
    std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".cargo"))
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_default()
}

/// Finds `soroban-env-host-<version>` in the cargo registry source cache.
fn find_registry_source(version: &str) -> Option<PathBuf> {
    let src = cargo_home().join("registry").join("src");
    let name = format!("soroban-env-host-{version}");
    std::fs::read_dir(src)
        .ok()?
        .flatten()
        .map(|index| index.path().join(&name))
        .find(|p| p.join("Cargo.toml").is_file())
}

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// Makes (or reuses) a patched copy of the host under `dir` and returns
/// its path.
pub fn prepare_patched_host(workspace: &Path, dir: &Path) -> Result<PathBuf> {
    let lock = std::fs::read_to_string(workspace.join("Cargo.lock"))
        .with_context(|| format!("reading {}/Cargo.lock", workspace.display()))?;
    let version = locked_host_version(&lock)?;
    let dest = dir.join(format!("soroban-env-host-{version}"));
    let stamp = format!("sorocov {} (lints allowed)\n", env!("CARGO_PKG_VERSION"));
    if std::fs::read_to_string(dest.join(MARKER)).ok().as_deref() == Some(stamp.as_str()) {
        return Ok(dest);
    }
    let source = match find_registry_source(&version) {
        Some(s) => s,
        None => {
            let status = Command::new("cargo")
                .arg("fetch")
                .current_dir(workspace)
                .status()?;
            if !status.success() {
                bail!("`cargo fetch` failed");
            }
            find_registry_source(&version).with_context(|| {
                format!("soroban-env-host {version} isn't in the cargo registry cache")
            })?
        }
    };
    if dest.exists() {
        std::fs::remove_dir_all(&dest)?;
    }
    copy_dir(&source, &dest)?;
    let file = dest.join("src/host/invocation_metering.rs");
    let patched = patch_source(&std::fs::read_to_string(&file)?)?;
    std::fs::write(&file, patched)?;
    // Cargo caps lints for registry crates but not for path dependencies,
    // so the copy would print the host's own warnings on every build.
    let lib = dest.join("src/lib.rs");
    let source = std::fs::read_to_string(&lib)?;
    std::fs::write(&lib, format!("#![allow(warnings)]\n{source}"))?;
    std::fs::write(dest.join(MARKER), stamp)?;
    Ok(dest)
}

pub struct TestRun<'a> {
    pub workspace: &'a Path,
    pub events: &'a Path,
    pub cargo_args: &'a [String],
}

/// Runs `cargo test` with the patched host and returns whether it passed.
/// `Cargo.lock` is restored even if the run fails.
pub fn run_tests(run: &TestRun) -> Result<bool> {
    let work = run.workspace.join("target").join("sorocov");
    let host = prepare_patched_host(run.workspace, &work.join("host"))?;
    if let Some(parent) = run.events.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(run.events, "")?;

    let lock_path = run.workspace.join("Cargo.lock");
    let lock = std::fs::read(&lock_path)?;
    let host_path = host.to_string_lossy().replace('\\', "/");
    let mut cmd = Command::new("cargo");
    cmd.arg("test")
        .arg("--config")
        .arg(format!(
            "patch.crates-io.soroban-env-host.path=\"{host_path}\""
        ))
        .args(run.cargo_args)
        .current_dir(run.workspace)
        .env("SOROCOV_EVENTS", run.events);
    // A separate target directory keeps the patched host from forcing a
    // full rebuild of the normal test build, and the other way round.
    if std::env::var_os("CARGO_TARGET_DIR").is_none() {
        cmd.env("CARGO_TARGET_DIR", work.join("cargo"));
    }
    let status = cmd.status().context("running cargo test");
    std::fs::write(&lock_path, lock).context("restoring Cargo.lock")?;
    Ok(status?.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_locked_host_version() {
        let lock = "[[package]]\nname = \"soroban-env-host\"\nversion = \"30.0.1\"\nsource = \"registry\"\n";
        assert_eq!(locked_host_version(lock).unwrap(), "30.0.1");
    }

    #[test]
    fn refuses_two_host_versions() {
        let lock = "name = \"soroban-env-host\"\nversion = \"29.0.1\"\nname = \"soroban-env-host\"\nversion = \"30.0.1\"\n";
        assert!(locked_host_version(lock).is_err());
    }

    #[test]
    fn patches_once_and_is_idempotent() {
        let src = format!("fn f() {{\n{ANCHOR}\n}}\n");
        let once = patch_source(&src).unwrap();
        assert!(once.contains("SOROCOV_EVENTS"));
        assert_eq!(patch_source(&once).unwrap(), once);
    }

    #[test]
    fn reports_a_missing_anchor() {
        assert!(patch_source("fn f() {}").is_err());
    }
}
