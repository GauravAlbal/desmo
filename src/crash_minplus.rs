//! Min-plus shortest failing crash-interleaving counterexample finder.
//!
//! Models S1 (stale capability fencing), S2 (pending effect outcome binding), and
//! S3 (terminal-state immutability across crash/restart) over a weighted state
//! transition graph and finds the minimum-weight failing interleaving via Dijkstra's
//! algorithm over the `(R+ U {inf}, min, +)` semiring.
//! Pure, zero-solver, zero-filesystem, `wasm32`-ready.

use crate::quotient::AUTHORITY_NONE;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BinaryHeap};

/// Crash-recovery safety laws checked by the min-plus interleaving search.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryLaw {
    /// S1: A stale capability generation must never commit after a crash/rotation.
    S1StaleCapabilityFenced,
    /// S2: A pending external effect must not be overwritten before outcome binding.
    S2EffectOutcomeBound,
    /// S3: A terminal state must remain immutable across crash/restart.
    S3TerminalImmutable,
}

/// One weighted step in a crash-interleaving model.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrashEdge {
    pub from: String,
    pub action: String,
    pub to: String,
    pub weight: u64,
    #[serde(default)]
    pub violates: Option<RecoveryLaw>,
}

/// Minimum-weight failing crash-interleaving counterexample (`authority: "none"`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrashCounterexampleV1 {
    pub schema: String,
    pub authority: String,
    pub violated_law: RecoveryLaw,
    pub total_weight: u64,
    pub steps: Vec<String>,
    pub failing_state: String,
}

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
            .then_with(|| self.state.cmp(&other.state))
    }
}

impl PartialOrd for QueueItem {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Find the minimum-weight crash-interleaving path from `initial` to any edge
/// flagged with a [`RecoveryLaw`] violation, or `None` if S1/S2/S3 hold.
pub fn shortest_failing_crash_trace(
    initial: &str,
    edges: &[CrashEdge],
) -> Option<CrashCounterexampleV1> {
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
        if dist.get(&state).copied().unwrap_or(u64::MAX) < cost {
            continue;
        }
        if let Some(outgoing) = adj.get(state.as_str()) {
            relax_outgoing_edges(
                &state,
                cost,
                outgoing,
                &mut dist,
                &mut prev,
                &mut heap,
                &mut best_violation,
            );
        }
    }

    best_violation
}

fn relax_outgoing_edges(
    state: &str,
    cost: u64,
    outgoing: &[&CrashEdge],
    dist: &mut BTreeMap<String, u64>,
    prev: &mut BTreeMap<String, (String, String)>,
    heap: &mut BinaryHeap<QueueItem>,
    best_violation: &mut Option<CrashCounterexampleV1>,
) {
    for &edge in outgoing {
        let next_cost = cost.saturating_add(edge.weight);
        if let Some(law) = edge.violates {
            let is_better = best_violation
                .as_ref()
                .is_none_or(|b| next_cost < b.total_weight);
            if is_better {
                let mut steps = reconstruct_steps(prev, state);
                steps.push(edge.action.clone());
                *best_violation = Some(CrashCounterexampleV1 {
                    schema: "ik.crash_counterexample.v1".to_string(),
                    authority: AUTHORITY_NONE.to_string(),
                    violated_law: law,
                    total_weight: next_cost,
                    steps,
                    failing_state: edge.to.clone(),
                });
            }
            continue;
        }

        let cur_best = dist.get(&edge.to).copied().unwrap_or(u64::MAX);
        if next_cost < cur_best {
            dist.insert(edge.to.clone(), next_cost);
            prev.insert(edge.to.clone(), (state.to_string(), edge.action.clone()));
            heap.push(QueueItem {
                cost: next_cost,
                state: edge.to.clone(),
            });
        }
    }
}

fn reconstruct_steps(
    prev: &BTreeMap<String, (String, String)>,
    end: &str,
) -> Vec<String> {
    let mut actions = Vec::new();
    let mut cur = end;
    while let Some((parent, action)) = prev.get(cur) {
        actions.push(action.clone());
        cur = parent.as_str();
    }
    actions.reverse();
    actions
}
