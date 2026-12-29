# Contributing to sorocov

sorocov is part of the [Stellar Wave](https://www.drips.network/wave/stellar) program on Drips. The work is split into six modules so several people can work at once without colliding, and every task is a scoped issue in [ISSUES.md](ISSUES.md).

Everyone taking part is expected to follow the [Code of Conduct](CODE_OF_CONDUCT.md).

## Setup

You need Rust 1.88 or later, and the `wasm32v1-none` target to build the example contract (`rustup target add wasm32v1-none`).

```sh
git clone https://github.com/<you>/sorocov && cd sorocov
cargo test
```

To see the whole flow on the example workspace:

```sh
cargo build
cd examples
STELLAR_CLI_VERSION=30.0.0 cargo build --profile coverage --target wasm32v1-none -p counter
../target/debug/sorocov instrument target/wasm32v1-none/coverage/counter.wasm
../target/debug/sorocov test -- -p counter-tests
../target/debug/sorocov report --map target/wasm32v1-none/coverage/counter.wasm.sorocov.json . target/sorocov/events.jsonl
```

The report must say `not covered: 33, 51-55, 57-58` for `counter/src/lib.rs`. CI checks this exact output, so a change that moves it is either a fix or a bug, and the PR has to say which.

Before you push:

```sh
cargo fmt --all
cargo clippy --all-targets -- -D warnings
cargo test
```

## Claiming an issue

1. Pick an open issue from [ISSUES.md](ISSUES.md) or the [issue list](https://github.com/sorocov-labs/sorocov/issues). New here? Look for [`good first issue`](https://github.com/sorocov-labs/sorocov/issues?q=is%3Aissue+is%3Aopen+label%3A%22good+first+issue%22).
2. **Comment on it to claim it, and wait until you are assigned** before you start. Unassigned PRs may be closed so that two people don't do the same work.
3. Open **one PR per issue**, with `Closes #N` in the description.
4. If an issue says it overlaps another (for example "Overlaps #12"), read both and say in your PR how you handled it.

If you go quiet for a week after being assigned, the issue may be reassigned. Just say so if you need more time.

## Module map

| Module | Paths | Label |
|---|---|---|
| 1 — Core & CLI | `src/main.rs`, `src/lib.rs` | `module:core` |
| 2 — Instrumentation | `src/instrument.rs` | `module:instrument` |
| 3 — Source lines & map | `src/dwarf.rs`, `src/map.rs` | `module:lines` |
| 4 — Collection | `src/host_patch/`, where events come from | `module:collect` |
| 5 — Report | `src/report.rs` | `module:report` |
| 6 — DX, CI & docs | `docs/`, `examples/`, `action.yml`, `.github/` | `module:dx` |

Stay inside one module where you can. Start PR titles with the module: `instrument: ...`, `report: ...`.

## Reading the code

The crate is small. Read it in the order a coverage run goes through it:

1. **`instrument::instrument`** (`src/instrument.rs`): parses the contract with walrus, plans a probe for every basic block, adds the counter globals and `__sorocov_flush`, wraps the exports, and maps each probe to source lines through `dwarf::LineTable`.
2. **`host_patch::run_tests`** (`src/host_patch/mod.rs`): copies and patches soroban-env-host, runs `cargo test` against it, and puts `Cargo.lock` back. The inserted code is `src/host_patch/snippet.rs`.
3. **`report::line_coverage`** (`src/report.rs`): ORs the counter words from all events and turns probes back into covered and uncovered lines. `report::collect` reads the events first.

`src/main.rs` only parses arguments and calls these. `src/map.rs` defines the coverage map that connects step 1 to step 3.

## Rules for instrumentation

The instrumented contract has to behave exactly like the original apart from the counters. Every change to `src/instrument.rs` must keep these true:

- **No linear memory.** sorocov never reads or writes the contract's memory, so it can't collide with its allocator or data. Pass values to the host as `Val` bit patterns.
- **Same results.** Exported functions return the same values and fail in the same places. The example tests must pass on the instrumented build.
- **Host functions by protocol name.** Imports use the short names from soroban-env's `env.json` (`v._`, `v.6`, `x.1`, `x.5`). If you add one, link the `env.json` entry in the PR.

**Don't invent Soroban behaviour.** If a change depends on how the host or the SDK behaves (events, rollbacks, invocation hooks), link the soroban-env-host or soroban-sdk source in the PR, or show a test.

## Public formats

The coverage map (`sorocov` version field), the event topics `("sorocov", module_id)` and the `events.jsonl` line format are public: other tools read them, sorocov-web among them. Adding a field is fine. Renaming or removing one needs a version bump and `breaking(...)` in the PR title.

## Security

Read [SECURITY.md](SECURITY.md). In short: keep PRs to the files the issue needs. Never add editor config, `build.rs`, `.cargo/config.toml`, or binaries. Dependencies come from crates.io.
