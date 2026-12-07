//! Zero-solver, zero-SQLite, zero-filesystem, `wasm32`-ready verification kernel.

pub mod explorer_cert;
pub mod minplus_cert;
pub mod paige_tarjan;
pub mod quotient;

pub use desmo_contract::{
    canonical_json, contract_sha256, digest_json, digest_serializable, sha256_hex, CrashEdge,
    CrashCounterexampleV1, FiniteTransitionSystem, MinPlusCertV1, ObservedStepV1,
    ObstructionKind, OutcomeFilter, QuotientObstructionV1, QuotientSpecV1, QuotientVerdictV1,
    ReachabilityCertV1, RecoveryLaw, TraceConformanceReportV1, AUTHORITY_NONE,
    CRASH_COUNTEREXAMPLE_SCHEMA, GRAPH_SCHEMA, MINPLUS_CERT_SCHEMA, QUOTIENT_SCHEMA,
    REACHABILITY_CERT_SCHEMA, TRACE_CONFORMANCE_SCHEMA,
};
pub use explorer_cert::verify_reachability_cert;
pub use minplus_cert::{shortest_failing_crash_trace, shortest_path_with_cert, verify_minplus_cert};
pub use paige_tarjan::{
    synthesize_coarsest_bisimulation, PaigeTarjanError, SynthesizedQuotient,
};
pub use quotient::{
    verify_quotient, AdmittedReduction, QuotientAdmission, QuotientRejection, ReductionKind,
};

use sha2::{Digest, Sha256};

/// Source-file SHA-256 identity covering EVERY `.rs` module in `crates/desmo-verify/src/`.
pub fn checker_sha256() -> String {
    let mut hasher = Sha256::new();
    for (name, bytes) in [
        ("explorer_cert.rs", include_bytes!("explorer_cert.rs").as_slice()),
        ("lib.rs", include_bytes!("lib.rs").as_slice()),
        ("minplus_cert.rs", include_bytes!("minplus_cert.rs").as_slice()),
        ("paige_tarjan.rs", include_bytes!("paige_tarjan.rs").as_slice()),
        ("quotient.rs", include_bytes!("quotient.rs").as_slice()),
    ] {
        hasher.update(name.as_bytes());
        hasher.update(b"\0");
        hasher.update(bytes);
        hasher.update(b"\0");
    }
    format!("{:x}", hasher.finalize())
}
