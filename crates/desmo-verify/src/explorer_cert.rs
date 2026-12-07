//! Independent verifier for Explorer closed-frontier completeness certificates.

use crate::checker_sha256;
use desmo_contract::{
    contract_sha256, FiniteTransitionSystem, ReachabilityCertV1, AUTHORITY_NONE,
    REACHABILITY_CERT_SCHEMA,
};
use std::collections::{BTreeSet, VecDeque};

/// Mint a [`ReachabilityCertV1`] from a complete finite transition system.
pub fn build_reachability_cert(
    fts: &FiniteTransitionSystem,
    all_declared_states: &BTreeSet<String>,
) -> Result<ReachabilityCertV1, String> {
    if !fts.states.contains(&fts.initial) {
        return Err(format!("initial state `{}` not in fts.states", fts.initial));
    }
    let reachable = bfs_reachable(fts);
    let certified_terminals: BTreeSet<String> = fts
        .terminals
        .intersection(&reachable)
        .cloned()
        .collect();
    let unreachable_states: BTreeSet<String> = all_declared_states
        .difference(&reachable)
        .cloned()
        .collect();

    Ok(ReachabilityCertV1 {
        schema: REACHABILITY_CERT_SCHEMA.to_string(),
        authority: AUTHORITY_NONE.to_string(),
        checker_sha256: checker_sha256(),
        contract_sha256: contract_sha256(),
        graph_sha256: fts.graph_sha256(),
        initial: fts.initial.clone(),
        certified_states: reachable,
        certified_terminals,
        unreachable_states,
        edge_count: fts.transitions.len(),
    })
}

/// Independently verify a [`ReachabilityCertV1`] against `fts`:
/// checks schema, authority, `graph_sha256`, initial inclusion, transition closure,
/// terminal consistency, exact edge count, and absence of `unreachable_states` from `initial`.
pub fn verify_reachability_cert(
    fts: &FiniteTransitionSystem,
    cert: &ReachabilityCertV1,
) -> Result<(), String> {
    if cert.schema != REACHABILITY_CERT_SCHEMA {
        return Err(format!("unexpected schema `{}`", cert.schema));
    }
    if cert.authority != AUTHORITY_NONE {
        return Err(format!("authority must be `{AUTHORITY_NONE}`"));
    }
    let expected_hash = fts.graph_sha256();
    if cert.graph_sha256 != expected_hash {
        return Err("graph_sha256 mismatch".to_string());
    }
    if cert.initial != fts.initial || !cert.certified_states.contains(&cert.initial) {
        return Err("initial state missing or mismatched in certificate".to_string());
    }
    if cert.edge_count != fts.transitions.len() {
        return Err(format!(
            "edge_count mismatch: cert={} vs fts={}",
            cert.edge_count,
            fts.transitions.len()
        ));
    }
    // Check transition closure inside `certified_states`.
    for ((src, _ev), dst) in &fts.transitions {
        if cert.certified_states.contains(src) && !cert.certified_states.contains(dst) {
            return Err(format!(
                "transition `{src}` -> `{dst}` escapes certified_states"
            ));
        }
    }
    // Recompute exact BFS reachability and verify certified_states / terminals / unreachable_states.
    let actual_reachable = bfs_reachable(fts);
    if actual_reachable != cert.certified_states {
        return Err("certified_states does not match exact reachable closure".to_string());
    }
    let actual_terminals: BTreeSet<String> = fts
        .terminals
        .intersection(&actual_reachable)
        .cloned()
        .collect();
    if actual_terminals != cert.certified_terminals {
        return Err("certified_terminals mismatch".to_string());
    }
    for u in &cert.unreachable_states {
        if actual_reachable.contains(u) {
            return Err(format!("state `{u}` claimed unreachable is actually reachable"));
        }
    }
    Ok(())
}

fn bfs_reachable(fts: &FiniteTransitionSystem) -> BTreeSet<String> {
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    if fts.states.contains(&fts.initial) {
        visited.insert(fts.initial.clone());
        queue.push_back(fts.initial.as_str());
    }
    while let Some(s) = queue.pop_front() {
        for ((src, _), dst) in &fts.transitions {
            if src == s && visited.insert(dst.clone()) {
                queue.push_back(dst.as_str());
            }
        }
    }
    visited
}
