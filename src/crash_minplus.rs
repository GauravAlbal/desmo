//! Adapter bridging Desmo's `RuntimeGraph` into `desmo-verify`'s certified
//! min-plus shortest path and crash-interleaving counterexample engine.

pub use desmo_verify::{
    shortest_failing_crash_trace, shortest_path_with_cert, verify_minplus_cert,
    CrashCounterexampleV1, CrashEdge, MinPlusCertV1, RecoveryLaw,
};

use crate::declarative::explore::RuntimeGraph;
use crate::quotient::fts_from_runtime_graph;
use desmo_verify::OutcomeFilter;
use std::collections::{BTreeMap, BTreeSet};

/// Compute a certified min-plus shortest path over a [`RuntimeGraph`] using
/// `desmo_verify::shortest_path_with_cert` and immediately verify the returned
/// Bellman-potential certificate.
pub fn shortest_path_on_runtime_graph(
    graph: &RuntimeGraph,
    weights: &BTreeMap<String, u64>,
    target_states: &BTreeSet<String>,
) -> Result<MinPlusCertV1, String> {
    let fts = fts_from_runtime_graph(graph, OutcomeFilter::CommittedOnly)?;
    let cert = shortest_path_with_cert(&fts, weights, target_states)?;
    verify_minplus_cert(&fts, weights, &cert)?;
    Ok(cert)
}
