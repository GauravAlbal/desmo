//! Integer-indexed Paige-Tarjan coarsest-bisimulation synthesis with explicit step budget.

use crate::quotient::{verify_quotient, QuotientAdmission};
use desmo_contract::{FiniteTransitionSystem, QuotientSpecV1};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// Typed refusal from Paige-Tarjan quotient synthesis.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaigeTarjanError {
    InvalidSystem(String),
    BudgetExceeded { steps: usize, budget: usize },
    CertificationFailed(String),
}

/// Result of automated Paige-Tarjan coarsest-bisimulation synthesis.
#[derive(Clone, Debug)]
pub struct SynthesizedQuotient {
    pub abstract_sys: FiniteTransitionSystem,
    pub state_map: BTreeMap<String, String>,
    pub admission: QuotientAdmission,
    pub rounds: usize,
}

struct IndexedFts {
    state_names: Vec<String>,
    event_names: Vec<String>,
    /// `preds[ev][dst]` = list of `src` states with `F(src, ev) = dst`.
    preds: Vec<Vec<Vec<usize>>>,
    /// `enabled_counts[state]` = `(ev, target_state)` pairs.
    outgoing: Vec<Vec<(usize, usize)>>,
    terminals: Vec<bool>,
}

impl IndexedFts {
    fn build(fts: &FiniteTransitionSystem) -> Self {
        let state_names: Vec<String> = fts.states.iter().cloned().collect();
        let state_idx: BTreeMap<&str, usize> = state_names
            .iter()
            .enumerate()
            .map(|(i, s)| (s.as_str(), i))
            .collect();

        let event_set: BTreeSet<&str> = fts.transitions.keys().map(|(_, e)| e.as_str()).collect();
        let event_names: Vec<String> = event_set.into_iter().map(str::to_string).collect();
        let event_idx: BTreeMap<&str, usize> = event_names
            .iter()
            .enumerate()
            .map(|(i, e)| (e.as_str(), i))
            .collect();

        let n = state_names.len();
        let m = event_names.len();
        let mut preds = vec![vec![Vec::new(); n]; m];
        let mut outgoing = vec![Vec::new(); n];
        for ((src, ev), dst) in &fts.transitions {
            if let (Some(&si), Some(&ei), Some(&di)) = (
                state_idx.get(src.as_str()),
                event_idx.get(ev.as_str()),
                state_idx.get(dst.as_str()),
            ) {
                preds[ei][di].push(si);
                outgoing[si].push((ei, di));
            }
        }
        let terminals = state_names
            .iter()
            .map(|s| fts.terminals.contains(s))
            .collect();

        Self {
            state_names,
            event_names,
            preds,
            outgoing,
            terminals,
        }
    }
}

/// Synthesize the coarsest exact bisimulation quotient of `concrete` using integer-indexed
/// Paige-Tarjan worklist partition refinement under an explicit `step_budget`, then
/// independently certify it ONCE via [`verify_quotient`].
pub fn synthesize_coarsest_bisimulation(
    concrete: &FiniteTransitionSystem,
    concrete_spec_hash: &str,
    step_budget: usize,
) -> Result<SynthesizedQuotient, PaigeTarjanError> {
    if concrete.states.is_empty() || !concrete.states.contains(&concrete.initial) {
        return Err(PaigeTarjanError::InvalidSystem(
            "concrete transition system has missing or invalid initial state".to_string(),
        ));
    }

    let idx = IndexedFts::build(concrete);
    let (block_of, rounds) = refine_blocks(&idx, step_budget)?;

    let mut state_map = BTreeMap::new();
    for (s_id, &b_id) in block_of.iter().enumerate() {
        state_map.insert(idx.state_names[s_id].clone(), format!("q{b_id}"));
    }

    let abstract_sys = induce_quotient(concrete, &state_map);
    let c_hash = concrete.graph_sha256();
    let a_hash = abstract_sys.graph_sha256();
    let spec = QuotientSpecV1::new(
        concrete_spec_hash,
        c_hash,
        "quotient",
        a_hash,
        state_map.clone(),
    );

    let admission = verify_quotient(concrete, &abstract_sys, &spec)
        .map_err(|rej| PaigeTarjanError::CertificationFailed(rej.reason))?;

    Ok(SynthesizedQuotient {
        abstract_sys,
        state_map,
        admission,
        rounds,
    })
}

fn refine_blocks(idx: &IndexedFts, step_budget: usize) -> Result<(Vec<usize>, usize), PaigeTarjanError> {
    let n = idx.state_names.len();
    let mut blocks: Vec<Vec<usize>> = Vec::new();
    let mut non_term = Vec::new();
    let mut term = Vec::new();
    for s in 0..n {
        if idx.terminals[s] {
            term.push(s);
        } else {
            non_term.push(s);
        }
    }
    if !non_term.is_empty() {
        blocks.push(non_term);
    }
    if !term.is_empty() {
        blocks.push(term);
    }

    let mut block_of = vec![0usize; n];
    for (b_id, members) in blocks.iter().enumerate() {
        for &s in members {
            block_of[s] = b_id;
        }
    }

    // Initial worklist contains all blocks; we also split on enabledness-set first.
    let mut worklist: VecDeque<usize> = (0..blocks.len()).collect();
    let mut in_queue: Vec<bool> = vec![true; blocks.len()];
    let mut steps = 0usize;
    let mut rounds = 0usize;

    // First pass: split by enabled event set so states with distinct enabledness never share a block.
    split_by_enabledness(&mut blocks, &mut block_of, &mut worklist, &mut in_queue, idx);

    while let Some(splitter_id) = worklist.pop_front() {
        in_queue[splitter_id] = false;
        rounds += 1;
        for ev in 0..idx.event_names.len() {
            steps += 1;
            if steps > step_budget {
                return Err(PaigeTarjanError::BudgetExceeded {
                    steps,
                    budget: step_budget,
                });
            }
            let splitter_members = blocks[splitter_id].clone();
            let pre_states = collect_predecessors(idx, ev, &splitter_members);
            if pre_states.is_empty() {
                continue;
            }
            apply_splitter(
                &pre_states,
                &mut blocks,
                &mut block_of,
                &mut worklist,
                &mut in_queue,
            );
        }
    }

    Ok((block_of, rounds))
}

fn split_by_enabledness(
    blocks: &mut Vec<Vec<usize>>,
    block_of: &mut [usize],
    worklist: &mut VecDeque<usize>,
    in_queue: &mut Vec<bool>,
    idx: &IndexedFts,
) {
    let mut next_blocks: Vec<Vec<usize>> = Vec::new();
    for members in blocks.iter() {
        let mut by_sig: BTreeMap<Vec<usize>, Vec<usize>> = BTreeMap::new();
        for &s in members {
            let mut evs: Vec<usize> = idx.outgoing[s].iter().map(|&(e, _)| e).collect();
            evs.sort_unstable();
            evs.dedup();
            by_sig.entry(evs).or_default().push(s);
        }
        for (_, group) in by_sig {
            next_blocks.push(group);
        }
    }
    *blocks = next_blocks;
    for (b_id, members) in blocks.iter().enumerate() {
        for &s in members {
            block_of[s] = b_id;
        }
    }
    worklist.clear();
    *in_queue = vec![true; blocks.len()];
    for b_id in 0..blocks.len() {
        worklist.push_back(b_id);
    }
}

fn collect_predecessors(idx: &IndexedFts, ev: usize, targets: &[usize]) -> Vec<usize> {
    let mut pre = Vec::new();
    for &t in targets {
        pre.extend_from_slice(&idx.preds[ev][t]);
    }
    pre
}

fn apply_splitter(
    pre_states: &[usize],
    blocks: &mut Vec<Vec<usize>>,
    block_of: &mut [usize],
    worklist: &mut VecDeque<usize>,
    in_queue: &mut Vec<bool>,
) {
    let mut touched: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for &s in pre_states {
        touched.entry(block_of[s]).or_default().push(s);
    }
    for (b_id, hit) in touched {
        if hit.len() == blocks[b_id].len() {
            continue;
        }
        let hit_set: BTreeSet<usize> = hit.iter().copied().collect();
        let (in_hit, out_hit): (Vec<usize>, Vec<usize>) =
            blocks[b_id].iter().copied().partition(|s| hit_set.contains(s));
        if in_hit.is_empty() || out_hit.is_empty() {
            continue;
        }
        // Keep the larger half in `b_id`, move the smaller half to `new_id` (O(m log n)).
        let (keep, move_out) = if out_hit.len() >= in_hit.len() {
            (out_hit, in_hit)
        } else {
            (in_hit, out_hit)
        };
        blocks[b_id] = keep;
        let new_id = blocks.len();
        for &s in &move_out {
            block_of[s] = new_id;
        }
        blocks.push(move_out);
        if in_queue[b_id] {
            worklist.push_back(new_id);
            in_queue.push(true);
        } else {
            worklist.push_back(new_id);
            in_queue.push(true);
        }
    }
}

fn induce_quotient(
    concrete: &FiniteTransitionSystem,
    partition: &BTreeMap<String, String>,
) -> FiniteTransitionSystem {
    let initial = partition[&concrete.initial].clone();
    let states: BTreeSet<String> = partition.values().cloned().collect();
    let terminals: BTreeSet<String> = concrete
        .terminals
        .iter()
        .filter_map(|t| partition.get(t).cloned())
        .collect();
    let mut transitions = BTreeMap::new();
    for ((src, ev), dst) in &concrete.transitions {
        transitions
            .entry((partition[src].clone(), ev.clone()))
            .or_insert_with(|| partition[dst].clone());
    }
    FiniteTransitionSystem {
        initial,
        states,
        terminals,
        transitions,
    }
}
