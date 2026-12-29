# How sorocov works

## The problem

A Soroban contract test can run the contract two ways:

- **Natively.** `env.register(Counter, ())` calls the contract's Rust functions directly. `cargo llvm-cov` instruments this code like any other Rust.
- **As WASM.** `env.register(counter::WASM, ())`, with the bytes from `contractimport!`, runs the compiled contract inside the Soroban host's WASM interpreter (wasmi). This is the code that gets deployed, and it's the only way to test upgrades, cross-contract calls against real builds, size limits and metering. LLVM coverage can't see it: the WASM has no instrumentation, and wasmi exposes no hook to observe instructions.

## Instrumentation

`sorocov instrument` parses the module with [walrus](https://crates.io/crates/walrus) and:

1. **Plans probes.** For every function in the module it walks the instruction tree and starts a new basic block at the start of each function body, block, loop and `if`/`else` arm, and after every `block`, `loop`, `if`, `br_if` and call. Each block becomes probe `i`, which is bit `i % 32` of counter word `i / 32`.
2. **Records offsets.** Each probe records the original byte offsets of the instructions in its block. walrus keeps these offsets as `InstrLocId`s.
3. **Adds counters.** It adds one mutable `i32` global per 32 probes and inserts `global.get; i32.const bit; i32.or; global.set` at each probe.
4. **Adds the flush.** It adds an exported `__sorocov_flush` function. If any counter bit is set, the function builds two vectors with the host functions `vec_new` (`v._`) and `vec_push_back` (`v.6`): the topics `[Symbol("sorocov"), U32(module_id)]`, and the data, one `U32` per counter word. Then it calls `contract_event` (`x.1`) and clears the words. Because the values are built from `Val` bit patterns, the flush never reads or writes linear memory, so it can't collide with the contract's allocator.
5. **Flushes at exits.** It points every exported function at a small wrapper that calls the original and then the flush. It also inserts a flush before every `unreachable` and every call to `fail_with_error` (`x.5`), so a panic or `panic_with_error!` still reports what ran up to that point.
6. **Maps lines.** It looks up each recorded offset in the DWARF line tables of the original build (offset minus the start of the code section gives the DWARF address) and stores `(file, line)` pairs per probe in the coverage map. Then it strips the `.debug_*` sections from the output.

`module_id` is the first four bytes of the SHA-256 of the original file. It lets one test run cover several contracts.

## Collection

Soroban's test host keeps contract events, including those from failed calls (marked `failed_call`). But at the start of every top-level invocation, `InvocationMeter::push_invocation` resets the budget and clears the event buffer. A test that makes five calls only keeps the events of the fifth.

Nothing outside the SDK can hook in before that. The SDK already uses the host's only public invocation hook to build `env.auths()`, and the trace hook is `pub(crate)`. So `sorocov test`:

1. reads the `soroban-env-host` version from `Cargo.lock`;
2. copies that version's source from the local cargo registry to `target/sorocov/host/`;
3. inserts the code in [`src/host_patch/snippet.rs`](../src/host_patch/snippet.rs) just before the buffer is cleared. The code finds sorocov events and appends them as JSON lines to the file in `$SOROCOV_EVENTS`;
4. runs `cargo test --config 'patch.crates-io.soroban-env-host.path="…"'` with its own target directory, and restores `Cargo.lock` afterwards.

The events of each test's last call are never cleared, so they end up in the test snapshot under `test_snapshots/`. `sorocov report` reads both places.

## Reporting

For every probe whose bit is set in any event, the probe's lines count as covered. A line counts as instrumented if any probe maps to it, so lines with no code of their own (blank lines, `}`, `use`) are left out. Lines from dependencies and the Rust toolchain are left out unless you pass `--all-files`.

## Reading an instrumented module

Everything sorocov adds has a name, so `wasm-tools print` output is easy to follow:

- `__sorocov_word_N`: the counter globals. Probe `i` is bit `i % 32` of word `i / 32`.
- `__sorocov_flush`: reports the words as an event and clears them.
- `__sorocov_wrap_<export>`: calls the original exported function, then the flush.

Before writing the file, sorocov validates the instrumented module with wasmparser, so a bug in the instrumentation is reported there and not as a host error in a test. It also refuses a module that already imports `v._`, `v.6` or `x.1` with a type other than Soroban's.

Function names in the coverage map are demangled (`counter::Counter::increment`, without the hash). Source paths use `/` even for contracts built on Windows.

When `sorocov report` loads a map it checks the format version, that `words` matches the number of probes, and that every probe's function and file indexes exist, so a damaged map gives an error instead of a crash.
