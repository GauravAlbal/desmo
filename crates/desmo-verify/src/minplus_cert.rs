//! Certified min-plus shortest path & crash-interleaving counterexample verifier.
//!
//! Exact for nonnegative additive single-scalar edge weights (`checked_add`, fails closed
//! on overflow) with deterministic lexicographic tie-breaking and O(|V|+|E|)
//! Bellman-potential optimality/unreachability certificates.

use crate::checker_sha256;
use desmo_contract::{
    contract_sha256, CrashCounterexampleV1, CrashEdge, FiniteTransitionSystem, MinPlusCertV1,
    AUTHORITY_NONE, CRASH_COUNTEREXAMPLE_SCHEMA, MINPLUS_CERT_SCHEMA,
};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};

#[derive(Clone, Eq, PartialEq)]
struct QueueItem {
    cost: u64,
    state: String,
}

impl Ord for QueueItem {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .cost
            .cmp(&self.cost)
            .then_with(|| other.state.cmp(&self.state))
    }
}

impl PartialOrd for QueueItem {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Compute the minimum-weight path from `fts.initial` to any state in `target_states`
/// over nonnegative `weights` (default weight `1` per edge if absent), returning an
/// independently checkable [`MinPlusCertV1`] Bellman-potential certificate.
pub fn shortest_path_with_cert(
    fts: &FiniteTransitionSystem,
    weights: &BTreeMap<String, u64>,
    target_states: &BTreeSet<String>,
) -> Result<MinPlusCertV1, String> {
    if !fts.states.contains(&fts.initial) {
        return Err(format!("initial state `{}` missing", fts.initial));
    }
    let mut dist: BTreeMap<String, u64> = BTreeMap::from([(fts.initial.clone(), 0)]);
    let mut prev: BTreeMap<String, (String, String)> = BTreeMap::new();
    let mut heap = BinaryHeap::from([QueueItem {
        cost: 0,
        state: fts.initial.clone(),
    }]);

    while let Some(QueueItem { cost, state }) = heap.pop() {
        if dist.get(&state).copied().is_some_and(|c| c < cost) {
            continue;
        }
        for ((src, ev), dst) in &fts.transitions {
            if src != &state {
                continue;
            }
            let w = weights.get(ev).copied().unwrap_or(1);
            let next_cost = cost
                .checked_add(w)
                .ok_or_else(|| format!("min-plus weight overflow at ({src}, {ev})"))?;
            let cur = dist.get(dst).copied();
            let better = match cur {
                None => true,
                Some(c) if next_cost < c => true,
                Some(c) if next_cost == c => {
                    prev.get(dst)
                        .is_some_and(|(p_s, p_e)| (&state, ev) < (p_s, p_e))
                }
                _ => false,
            };
            if better {
                dist.insert(dst.clone(), next_cost);
                prev.insert(dst.clone(), (state.clone(), ev.clone()));
                heap.push(QueueItem {
                    cost: next_cost,
                    state: dst.clone(),
                });
            }
        }
    }

    let potentials: BTreeMap<String, Option<u64>> = fts
        .states
        .iter()
        .map(|s| (s.clone(), dist.get(s).copied()))
        .collect();

    let best_target = target_states
        .iter()
        .filter_map(|t| dist.get(t).map(|&c| (c, t.clone())))
        .min();

    let (shortest_weight, shortest_path) = match best_target {
        Some((w, end)) => (Some(w), reconstruct_actions(&prev, &end)),
        None => (None, Vec::new()),
    };

    Ok(MinPlusCertV1 {
        schema: MINPLUS_CERT_SCHEMA.to_string(),
        authority: AUTHORITY_NONE.to_string(),
        checker_sha256: checker_sha256(),
        contract_sha256: contract_sha256(),
        graph_sha256: fts.graph_sha256(),
        initial: fts.initial.clone(),
        target_states: target_states.clone(),
        potentials,
        shortest_weight,
        shortest_path,
    })
}

/// Independently verify a [`MinPlusCertV1`] in O(|V| + |E|):
/// - `d[initial] == Some(0)`
/// - `forall (u, ev, v): d[u] + w(ev) >= d[v]` (no unrelaxed edge / valid Bellman potential)
/// - `shortest_path` replays from `initial` to a `target_state` with exact weight `d[end] == shortest_weight`,
///   or if `shortest_weight == None`, every `t in target_states` has `d[t] == None`.
pub fn verify_minplus_cert(
    fts: &FiniteTransitionSystem,
    weights: &BTreeMap<String, u64>,
    cert: &MinPlusCertV1,
) -> Result<(), String> {
    if cert.schema != MINPLUS_CERT_SCHEMA || cert.authority != AUTHORITY_NONE {
        return Err("invalid min-plus certificate schema or authority".to_string());
    }
    if cert.graph_sha256 != fts.graph_sha256() {
        return Err("graph_sha256 mismatch".to_string());
    }
    if cert.initial != fts.initial {
        return Err("initial state mismatch".to_string());
    }
    if cert.potentials.get(&cert.initial).copied().flatten() != Some(0) {
        return Err("potential at initial state must be Some(0)".to_string());
    }
    // Check Bellman potential feasibility on every edge: d[u] + w >= d[v].
    for ((u, ev), v) in &fts.transitions {
        let Some(du) = cert.potentials.get(u).copied().flatten() else {
            continue;
        };
        let w = weights.get(ev).copied().unwrap_or(1);
        let relaxed = du
            .checked_add(w)
            .ok_or_else(|| "potential overflow".to_string())?;
        match cert.potentials.get(v).copied().flatten() {
            None => return Err(format!("edge ({u}, {ev}) -> {v} reaches state with +inf potential")),
            Some(dv) if dv > relaxed => {
                return Err(format!(
                    "Bellman potential violated on ({u}, {ev}) -> {v}: d[v]={dv} > d[u]+w={relaxed}"
                ));
            }
            _ => {}
        }
    }

    match cert.shortest_weight {
        None => {
            for t in &cert.target_states {
                if cert.potentials.get(t).copied().flatten().is_some() {
                    return Err(format!("claimed unreachable target `{t}` has finite potential"));
                }
            }
            if !cert.shortest_path.is_empty() {
                return Err("unreachable certificate must have empty shortest_path".to_string());
            }
        }
        Some(expected_w) => {
            let mut cur = cert.initial.clone();
            let mut acc = 0u64;
            for ev in &cert.shortest_path {
                let next = fts
                    .transitions
                    .get(&(cur.clone(), ev.clone()))
                    .ok_or_else(|| format!("witness step ({cur}, {ev}) not in graph"))?;
                let w = weights.get(ev).copied().unwrap_or(1);
                acc = acc
                    .checked_add(w)
                    .ok_or_else(|| "witness weight overflow".to_string())?;
                cur = next.clone();
            }
            if !cert.target_states.contains(&cur) {
                return Err(format!("witness ended at `{cur}`, not in target_states"));
            }
            if acc != expected_w {
                return Err(format!("witness weight {acc} != shortest_weight {expected_w}"));
            }
            if cert.potentials.get(&cur).copied().flatten() != Some(expected_w) {
                return Err("witness weight disagrees with Bellman potential at target".to_string());
            }
            for t in &cert.target_states {
                if let Some(dt) = cert.potentials.get(t).copied().flatten() {
                    if dt < expected_w {
                        return Err(format!(
                            "target `{t}` has cheaper potential {dt} < shortest_weight {expected_w}"
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

/// Find the minimum-weight crash-interleaving path from `initial` to any edge
/// flagged with a `RecoveryLaw` violation, failing closed on `u64` weight overflow.
pub fn shortest_failing_crash_trace(
    initial: &str,
    edges: &[CrashEdge],
) -> Result<Option<CrashCounterexampleV1>, String> {
    let mut adj: BTreeMap<&str, Vec<&CrashEdge>> = BTreeMap::new();
    for edge in edges {
        adj.entry(edge.from.as_str()).or_default().push(edge);
    }

    let mut dist: BTreeMap<String, u64> = BTreeMap::from([(initial.to_string(), 0)]);
    let mut prev: BTreeMap<String, (String, String)> = BTreeMap::new();
    let mut heap = BinaryHeap::from([QueueItem {
        cost: 0,
        state: initial.to_string(),
    }]);
    let mut best_violation: Option<CrashCounterexampleV1> = None;

    while let Some(QueueItem { cost, state }) = heap.pop() {
        if best_violation
            .as_ref()
            .is_some_and(|best| cost >= best.total_weight)
        {
            break;
        }
        if dist.get(&state).copied().is_some_and(|c| c < cost) {
            continue;
        }
        if let Some(outgoing) = adj.get(state.as_str()) {
            relax_crash_edges(
                &state,
                cost,
                outgoing,
                &mut dist,
                &mut prev,
                &mut heap,
                &mut best_violation,
            )?;
        }
    }

    Ok(best_violation)
}

fn relax_crash_edges(
    state: &str,
    cost: u64,
    outgoing: &[&CrashEdge],
    dist: &mut BTreeMap<String, u64>,
    prev: &mut BTreeMap<String, (String, String)>,
    heap: &mut BinaryHeap<QueueItem>,
    best_violation: &mut Option<CrashCounterexampleV1>,
) -> Result<(), String> {
    for &edge in outgoing {
        let next_cost = cost
            .checked_add(edge.weight)
            .ok_or_else(|| format!("crash weight overflow at ({}, {})", edge.from, edge.action))?;
        if let Some(law) = edge.violates {
            let is_better = best_violation
                .as_ref()
                .is_none_or(|b| next_cost < b.total_weight);
            if is_better {
                let mut steps = reconstruct_actions(prev, state);
                steps.push(edge.action.clone());
                *best_violation = Some(CrashCounterexampleV1 {
                    schema: CRASH_COUNTEREXAMPLE_SCHEMA.to_string(),
                    authority: AUTHORITY_NONE.to_string(),
                    violated_law: law,
                    total_weight: next_cost,
                    steps,
                    failing_state: edge.to.clone(),
                });
            }
            continue;
        }

        let better = dist.get(&edge.to).copied().is_none_or(|c| next_cost < c);
        if better {
            dist.insert(edge.to.clone(), next_cost);
            prev.insert(edge.to.clone(), (state.to_string(), edge.action.clone()));
            heap.push(QueueItem {
                cost: next_cost,
                state: edge.to.clone(),
            });
        }
    }
    Ok(())
}

fn reconstruct_actions(prev: &BTreeMap<String, (String, String)>, end: &str) -> Vec<String> {
    let mut actions = Vec::new();
    let mut cur = end;
    while let Some((parent, action)) = prev.get(cur) {
        actions.push(action.clone());
        cur = parent.as_str();
    }
    actions.reverse();
    actions
}
