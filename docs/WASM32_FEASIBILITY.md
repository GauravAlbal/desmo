# `wasm32-unknown-unknown` Core & Verifier Feasibility Probe

This document records the dependency and module-boundary audit for compiling Desmo's (`invariant-kernel`) pure kernel and verifier stack to `wasm32-unknown-unknown` (for a future `< 1 MB` gzipped interactive Web Worker).

## 1. Pure `wasm32`-Ready Modules (Zero FS / Process / SQLite / Network)

The following modules have **zero** `std::fs`, `std::process`, `std::net`, `std::os`, or `rusqlite` dependencies today:

- **Core Contract & Identities:** `src/canonical.rs`, `src/checkpoint.rs`, `src/diagnostic.rs`, `src/effect.rs`, `src/identity.rs`, `src/machine.rs`
- **Stage 1–2 Pure Verifier Stack:**
  - `src/quotient.rs` (`verify_quotient`, `synthesize_coarsest_bisimulation`, `verify_por_independence`)
  - `src/trace_conformance.rs` (`check_trace_conformance`)
  - `src/crash_minplus.rs` (`shortest_failing_crash_trace`)
- **Declarative Frontend & Explorer:** `src/declarative/{def,expr,evaluate,region,schema,explore,analyze}.rs`

Verified by `scripts/check-verifier-dependencies.py` (non-dev dependency closure contains only `serde`, `serde_json`, `sha2`, `itoa`, `toml`, `uuid`, `rusqlite` — zero SMT solvers, async runtimes, or HTTP clients).

## 2. Host-Coupled Dependencies & Separation Plan

| Blocker | Location | Resolution for `wasm32-unknown-unknown` |
|---|---|---|
| `rusqlite` (`bundled` C SQLite) | `Cargo.toml`, `src/store.rs`, `src/store_verify.rs`, `src/runtime/` | Gate behind `default = ["std-runtime"]` Cargo feature; `wasm32` builds with `--no-default-features --features wasm-verifier`. |
| `uuid` (`features = ["v4"]`) | `Cargo.toml` (`getrandom` entropy) | Keep `uuid` without `v4` in pure core (or enable `uuid/js` only for browser targets); `quotient`/`trace_conformance`/`crash_minplus` do not require `Uuid::new_v4()`. |
| `load_def` / `load_definition` | `src/declarative/compile.rs` (`std::fs::read_to_string`) | Gate file-loading helpers behind `#[cfg(not(target_arch = "wasm32"))]`; keep `parse_and_compile(&str)` and `compile(Definition)` unconditionally available. |
| CLI, SMT process runner, analysis runner | `src/cli.rs`, `src/bin/ik.rs`, `src/smt/{solve,query,config,score}.rs`, `src/analysis/runner.rs`, `src/external.rs` | Gate behind `std-runtime` feature. |

## 3. Expected Artifact Size Budget

- Pure Rust dependencies for `wasm-verifier` (`serde`, `serde_json`, `sha2`, `itoa`, `toml`): ~180–350 KB `.wasm` after `wasm-opt -Oz`, **~70–140 KB gzipped** (well under the `< 1 MB` gzipped Web Worker target).
- **Probe status:** Static audit complete; `cargo check --target wasm32-unknown-unknown` is ready to run once the `std-runtime` feature split is enabled in `Cargo.toml`.
