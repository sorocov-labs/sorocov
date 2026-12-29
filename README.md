# sorocov

Line coverage for Soroban contracts, measured on the compiled WASM that your tests actually run.

```text
$ sorocov report --map counter.wasm.sorocov.json . target/sorocov/events.jsonl
examples/counter/src/lib.rs: 25/33 lines (75.8%)
  not covered: 33, 51-55, 57-58
total: 25/33 lines (75.8%)
```

## Why

Soroban projects measure coverage with `cargo llvm-cov`, which only sees tests that call the contract as native Rust. Tests that load the compiled contract (`contractimport!`, `env.register(WASM, ..)`, upgrade tests, cross-contract tests against a real build) run inside the Soroban host's WASM engine, and they show up as zero. Projects exclude them from their coverage numbers, which means the tests that look most like production count least.

You can't add coverage from outside the engine either: wasmi, the interpreter Soroban uses, has no per-instruction hook. sorocov goes the other way and puts the counters inside the contract.

## How it works

1. **Instrument.** `sorocov instrument` rewrites the `.wasm` file so every basic block sets a bit in a mutable global. A `__sorocov_flush` function sends the bits out as a contract event with the topics `("sorocov", module_id)`. It builds the event with the `vec_new` and `vec_push_back` host functions, so it never touches the contract's linear memory. The flush runs when an exported function returns, and just before an `unreachable` or a `fail_with_error` call, so panics and contract errors still report what ran.
2. **Run the tests.** `sorocov test` runs `cargo test` against a copy of `soroban-env-host` with a few lines added. The test host clears its events at the start of every top-level call. The added lines save sorocov's events to `target/sorocov/events.jsonl` just before that happens. Your tests and contracts don't change, and `Cargo.lock` is put back afterwards.
3. **Report.** `sorocov report` merges the counters and maps each basic block back to Rust lines through the DWARF line tables of the original build. It prints a summary or writes an lcov file for Codecov, Coveralls or your editor.

[docs/how-it-works.md](docs/how-it-works.md) has the details, and [docs/limitations.md](docs/limitations.md) says what sorocov can't see. If something goes wrong, see [docs/troubleshooting.md](docs/troubleshooting.md).

## Quick start

Add a coverage profile to your workspace `Cargo.toml` ([docs/build-profile.md](docs/build-profile.md) explains each line):

```toml
[profile.coverage]
inherits = "release"
opt-level = 0
lto = false
debug = "line-tables-only"
strip = "none"
```

Then:

```sh
cargo install sorocov

# 1. Build the contract with line tables and instrument it in place
STELLAR_CLI_VERSION=30.0.0 cargo build --profile coverage --target wasm32v1-none -p counter
sorocov instrument target/wasm32v1-none/coverage/counter.wasm

# 2. Run the tests that import that file
sorocov test -- -p counter-tests

# 3. Report
sorocov report --map target/wasm32v1-none/coverage/counter.wasm.sorocov.json . target/sorocov/events.jsonl
sorocov report --map target/wasm32v1-none/coverage/counter.wasm.sorocov.json . target/sorocov/events.jsonl \
  --format lcov -o lcov.info
```

`STELLAR_CLI_VERSION` is the variable `stellar contract build` sets. soroban-sdk 30 refuses to build a contract without it, and the coverage build doesn't go through stellar-cli.

Your tests need to load the WASM file that sorocov instrumented, for example:

```rust
mod counter {
    soroban_sdk::contractimport!(file = "../target/wasm32v1-none/coverage/counter.wasm");
}
```

[examples/](examples/) is a complete workspace you can run: a counter contract and tests that only run the WASM.

## Commands

| Command | What it does |
|---|---|
| `sorocov instrument <wasm>... [-o out] [--map path] [--flush exit\|calls] [-v]` | Adds counters. Writes each WASM (in place by default) and a `.sorocov.json` coverage map. |
| `sorocov test [--workspace dir] [-- cargo test args]` | Runs `cargo test` with the recording host and writes `target/sorocov/events.jsonl`. |
| `sorocov report --map <map>... [inputs] [--format summary\|lcov] [-o file] [--fail-under N]` | Turns events from `events.jsonl` files and `test_snapshots` into coverage. |

Shell completions, exit codes and more examples are in [docs/cli.md](docs/cli.md).

## Status

Early, and part of the [Stellar Wave](https://www.drips.network/wave/stellar) program. The core works end to end on soroban-sdk 30. The open work is in [ISSUES.md](ISSUES.md): branch coverage, a GitHub Action, collecting from a local network for JS/TS integration tests, and [sorocov-web](https://github.com/sorocov-labs/sorocov-web), a browser viewer for the reports.

## Contributing

Read [CONTRIBUTING.md](CONTRIBUTING.md) for the module map and how to claim an issue. Security problems go through [SECURITY.md](SECURITY.md).

## License

Apache-2.0
