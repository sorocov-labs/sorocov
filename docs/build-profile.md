# The coverage build profile

sorocov needs a build of your contract that keeps line tables and isn't optimized. Add this to the workspace `Cargo.toml`:

```toml
[profile.coverage]
inherits = "release"
opt-level = 0
lto = false
debug = "line-tables-only"
strip = "none"
```

| Setting | Why |
|---|---|
| `inherits = "release"` | Keeps everything else from your release profile (`panic = "abort"`, `overflow-checks`, `codegen-units`), so the contract behaves like the one you deploy. |
| `opt-level = 0` | At `"z"` or `"s"`, the optimizer merges blocks that look alike. Two `return Err(...)` lines can become one block, and a test that hits one marks both covered. See [limitations.md](limitations.md). |
| `lto = false` | Link-time optimization merges and inlines across crates for the same effect. |
| `debug = "line-tables-only"` | sorocov maps instructions to lines through the DWARF line tables. Full debug info works too but makes the file much bigger. Without line tables, `sorocov instrument` stops with an error pointing here. |
| `strip = "none"` | Release profiles often strip debug info, which removes the line tables. |

The coverage WASM is bigger and slower than the release build. Use it only for coverage runs: don't deploy it, and don't use it for budget or event-count assertions.

## Building it

```sh
STELLAR_CLI_VERSION=30.0.0 cargo build --profile coverage --target wasm32v1-none -p <contract>
sorocov instrument target/wasm32v1-none/coverage/<contract>.wasm
```

- `wasm32v1-none` is the target soroban-sdk 22 and later build for. Install it with `rustup target add wasm32v1-none`.
- `STELLAR_CLI_VERSION` is normally set by `stellar contract build`. soroban-sdk 30 refuses to build a contract without it, and this build doesn't go through stellar-cli, so set it yourself. Any value works; use your stellar-cli version.

## Pointing the tests at the coverage build

Tests only report coverage when they run the instrumented file. Import it from the coverage directory:

```rust
mod counter {
    soroban_sdk::contractimport!(file = "../target/wasm32v1-none/coverage/counter.wasm");
}
```

and register it with `env.register(counter::WASM, ...)`. Tests that call the contract's Rust code natively (`env.register(Counter, ...)`) don't run the WASM, so sorocov doesn't see them; use `cargo llvm-cov` for those.

`contractimport!` reads the file at compile time, so build and instrument the contract before running `sorocov test`.
