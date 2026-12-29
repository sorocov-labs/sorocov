# Troubleshooting

Each entry starts with the message you see.

## Building

### `soroban-sdk ... requires stellar-cli` (or a build script error mentioning `STELLAR_CLI_VERSION`)

soroban-sdk 30 checks that the contract is built by `stellar contract build`. Set the variable yourself for the coverage build: `STELLAR_CLI_VERSION=30.0.0 cargo build --profile coverage ...`. See [build-profile.md](build-profile.md).

### `can't find crate for core` / `the wasm32v1-none target may not be installed`

Run `rustup target add wasm32v1-none` (for the toolchain your workspace uses, if it has a `rust-toolchain.toml`).

## `sorocov instrument`

### `the WASM file has no DWARF line tables`

The file was built without line tables, or they were stripped. Build with the `coverage` profile from [build-profile.md](build-profile.md): `debug = "line-tables-only"` and `strip = "none"`. Files from `stellar contract build` or `stellar contract optimize` never have them.

### `this WASM file is already instrumented`

`instrument` rewrites the file in place, and you ran it twice. Rebuild the contract first. Cargo doesn't notice that its output changed, so touch a source file (or `cargo clean -p <contract> --profile coverage --target wasm32v1-none`) to force the rebuild.

### `parsing the WASM module`

The file isn't a WASM module (check the path), or it uses a feature walrus can't read. Please open an issue with the contract.

## `sorocov test`

### `Cargo.lock has no soroban-env-host`

Run `sorocov test` in (or with `--workspace` pointing at) the workspace that holds the tests, and make sure it depends on soroban-sdk. Run `cargo generate-lockfile` if there's no lock file yet.

### `Cargo.lock has several soroban-env-host versions`

Two soroban-sdk major versions ended up in one workspace. sorocov patches one host, so align the versions (`cargo tree -i soroban-env-host` shows who pulls in which).

### `this soroban-env-host version doesn't have the code sorocov patches`

The host's event handling changed in a version sorocov doesn't know yet. `sorocov --version` lists the versions it has been checked against. Please open an issue with the version from `Cargo.lock`.

### `soroban-env-host X isn't in the cargo registry cache`

sorocov copies the host's source from `~/.cargo/registry`. Run `cargo fetch` in the workspace (sorocov tries this itself) and check that you're online, or that `CARGO_HOME` points at the right place.

### `` `--locked` can't be used with `sorocov test` ``

The patch changes `Cargo.lock` while the tests run. Leave `--locked`/`--frozen` out of the coverage run and check the lock file in a separate step.

### `restored Cargo.lock from an interrupted sorocov run`

Not an error: a previous run was stopped before it could restore `Cargo.lock`, and this run put it back.

### `cargo test failed`

A test failed. The coverage events up to that point are still in `target/sorocov/events.jsonl`, so you can still run `sorocov report`.

## `sorocov report`

### `warning: no counter events for <map>`

The tests didn't run the instrumented file. Check that `contractimport!` points at the coverage build, that you instrumented it before building the tests, and that you passed `target/sorocov/events.jsonl` (or the directory with `test_snapshots`) to `report`.

### `is a version N map; this sorocov reads version M`

The map was written by a different sorocov version. Instrument again with the version you report with.

### `line coverage X% is below --fail-under Y%`

Coverage dropped below your threshold. The summary above the message lists the uncovered lines.
