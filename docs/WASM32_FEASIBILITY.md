# `wasm32-unknown-unknown` Core & Verifier Feasibility

This document records the physical crate separation and `wasm32-unknown-unknown` verification for Desmo's pure verification TCB (`desmo-contract` + `desmo-verify`).

## 1. Physical Crate Separation

- **`crates/desmo-contract`**: Pure wire schemas (`FiniteTransitionSystem`, `QuotientSpecV1`, `QuotientVerdictV1`, `QuotientObstructionV1`, `ReachabilityCertV1`, `MinPlusCertV1`, `ObservedStepV1`, `TraceConformanceReportV1`, `CrashEdge`, `CrashCounterexampleV1`), canonical JSON, and SHA-256 digests (`contract_sha256()`). Dependencies: `serde`, `serde_json`, `sha2`, `itoa`.
- **`crates/desmo-verify`**: Pure, zero-solver, zero-SQLite, zero-FS, zero-`uuid` formal verification kernel (`verify_quotient`, `synthesize_coarsest_bisimulation`, `verify_reachability_cert`, `shortest_path_with_cert`, `verify_minplus_cert`, `shortest_failing_crash_trace`, `checker_sha256()`). Dependencies: `desmo-contract`, `serde`, `serde_json`, `sha2`, `itoa`.
- **`invariant-kernel` (root crate)**: Retains the full CLI, SQLite durable store, declarative compiler/explorer, and optional SMT solver integrations, re-exporting `desmo-contract` and `desmo-verify`.

## 2. `wasm32-unknown-unknown` Build Status

- `cargo check -p desmo-verify --target wasm32-unknown-unknown` **passes cleanly** with zero OS, filesystem, SQLite, or `getrandom`/`uuid` blockers.
- Enforced continuously by `scripts/check-verifier-dependencies.py` (strict allowlisted Cargo metadata closure for `desmo-contract` and `desmo-verify`).
