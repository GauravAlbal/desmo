//! Checked finite-lowering / quotient & bisimulation obstruction verifier.
//!
//! Enforces:
//! - Non-authoritative serialized inputs (`authority == "none"`, `schema == "ik.quotient.v1"`).
//! - Cryptographic binding of `concrete.graph_sha256()` and `abstract_sys.graph_sha256()`.
//! - Two-way terminal preservation: `concrete.terminals.contains(s) == abstract.terminals.contains(G(s))`.
//! - Commuting square `G(F(x, e)) == H(G(x), map_event(e))` on all concrete transitions.
//! - Two-state fiber divergence: no two states in `G^{-1}(q)` disagree on enabledness or target quotient.
//! - True bisimulation (no spurious abstract edges): every abstract edge `(q, e') -> q2` is backed
//!   by `G^{-1}(q)` with all fiber members enabled on a concrete `e` mapping to `e'`.

use crate::checker_sha256;
use desmo_contract::{
    contract_sha256, FiniteTransitionSystem, ObstructionKind, QuotientObstructionV1,
    QuotientSpecV1, QuotientVerdictV1, AUTHORITY_NONE, QUOTIENT_SCHEMA,
};
use std::collections::{BTreeMap, BTreeSet};

/// Downstream reductions that may ONLY be admitted after [`verify_quotient`] succeeds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ReductionKind {
    S1StaleCapabilityFenced,
    S2EffectOutcomeBound,
    S3TerminalImmutable,
    R1PerScheduleReachability,
}

/// Unforgeable in-memory capability minted ONLY by [`verify_quotient`].
/// Has a private `_seal: ()` field and intentionally does NOT implement `Deserialize`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuotientAdmission {
    _seal: (),
    verdict: QuotientVerdictV1,
    spec: QuotientSpecV1,
    abstract_sys: FiniteTransitionSystem,
}

impl QuotientAdmission {
    pub fn verdict(&self) -> &QuotientVerdictV1 {
        &self.verdict
    }

    pub fn spec(&self) -> &QuotientSpecV1 {
        &self.spec
    }

    pub fn abstract_sys(&self) -> &FiniteTransitionSystem {
        &self.abstract_sys
    }

    /// Gate downstream S1/S2/S3 recovery safety or R1 reachability reductions behind
    /// this verified quotient admission.
    pub fn admit_reduction(&self, kind: ReductionKind) -> AdmittedReduction {
        AdmittedReduction {
            _seal: (),
            kind,
            checker_sha256: self.verdict.checker_sha256.clone(),
            contract_sha256: self.verdict.contract_sha256.clone(),
            concrete_graph_sha256: self.spec.concrete_graph_sha256.clone(),
            abstract_graph_sha256: self.spec.abstract_graph_sha256.clone(),
            quotient_states: self.verdict.quotient_states,
        }
    }
}

/// Unforgeable admission token for a specific downstream reduction class.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdmittedReduction {
    _seal: (),
    pub kind: ReductionKind,
    pub checker_sha256: String,
    pub contract_sha256: String,
    pub concrete_graph_sha256: String,
    pub abstract_graph_sha256: String,
    pub quotient_states: usize,
}

/// Typed refusal returned when a proposed quotient fails verification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuotientRejection {
    pub verdict: QuotientVerdictV1,
    pub reason: String,
}

/// Verify whether `spec` defines a sound bisimulation quotient from `concrete` to `abstract_sys`.
pub fn verify_quotient(
    concrete: &FiniteTransitionSystem,
    abstract_sys: &FiniteTransitionSystem,
    spec: &QuotientSpecV1,
) -> Result<QuotientAdmission, QuotientRejection> {
    let checker_hash = checker_sha256();
    let contract_hash = contract_sha256();
    let mut obstructions = Vec::new();

    validate_spec_and_digests(concrete, abstract_sys, spec, &mut obstructions);

    if obstructions.is_empty() {
        check_initial_and_terminals(concrete, abstract_sys, spec, &mut obstructions);
        check_commuting_squares(concrete, abstract_sys, spec, &mut obstructions);
        check_two_state_divergence(concrete, spec, &mut obstructions);
        check_no_spurious_abstract_edges(concrete, abstract_sys, spec, &mut obstructions);
    }

    let preserved = obstructions.is_empty();
    let verdict = QuotientVerdictV1 {
        schema: QUOTIENT_SCHEMA.to_string(),
        authority: AUTHORITY_NONE.to_string(),
        preserved,
        checker_sha256: checker_hash,
        contract_sha256: contract_hash,
        checked_transitions: concrete.transitions.len(),
        quotient_states: abstract_sys.states.len(),
        obstructions,
    };

    if preserved {
        Ok(QuotientAdmission {
            _seal: (),
            verdict,
            spec: spec.clone(),
            abstract_sys: abstract_sys.clone(),
        })
    } else {
        let count = verdict.obstructions.len();
        Err(QuotientRejection {
            verdict,
            reason: format!("quotient refuted with {count} obstruction(s)"),
        })
    }
}

fn push_invalid(obstructions: &mut Vec<QuotientObstructionV1>, detail: String) {
    obstructions.push(QuotientObstructionV1 {
        kind: ObstructionKind::InvalidSpec,
        quotient_state: String::new(),
        event: String::new(),
        state_a: String::new(),
        target_a: None,
        state_b: None,
        target_b: None,
        detail,
    });
}

fn validate_spec_and_digests(
    concrete: &FiniteTransitionSystem,
    abstract_sys: &FiniteTransitionSystem,
    spec: &QuotientSpecV1,
    obstructions: &mut Vec<QuotientObstructionV1>,
) {
    if spec.schema != QUOTIENT_SCHEMA {
        push_invalid(
            obstructions,
            format!("expected schema `{QUOTIENT_SCHEMA}`, got `{}`", spec.schema),
        );
    }
    if spec.authority != AUTHORITY_NONE {
        push_invalid(
            obstructions,
            format!(
                "serialized quotient envelope must have authority=\"{AUTHORITY_NONE}\", got `{}`",
                spec.authority
            ),
        );
    }
    let actual_c_hash = concrete.graph_sha256();
    if spec.concrete_graph_sha256 != actual_c_hash {
        obstructions.push(QuotientObstructionV1 {
            kind: ObstructionKind::GraphDigestMismatch,
            quotient_state: String::new(),
            event: String::new(),
            state_a: "concrete".to_string(),
            target_a: Some(actual_c_hash),
            state_b: None,
            target_b: Some(spec.concrete_graph_sha256.clone()),
            detail: "concrete_graph_sha256 does not match concrete transition system".to_string(),
        });
    }
    let actual_a_hash = abstract_sys.graph_sha256();
    if spec.abstract_graph_sha256 != actual_a_hash {
        obstructions.push(QuotientObstructionV1 {
            kind: ObstructionKind::GraphDigestMismatch,
            quotient_state: String::new(),
            event: String::new(),
            state_a: "abstract".to_string(),
            target_a: Some(actual_a_hash),
            state_b: None,
            target_b: Some(spec.abstract_graph_sha256.clone()),
            detail: "abstract_graph_sha256 does not match abstract transition system".to_string(),
        });
    }
    validate_total_surjective_map(concrete, abstract_sys, spec, obstructions);
}

fn validate_total_surjective_map(
    concrete: &FiniteTransitionSystem,
    abstract_sys: &FiniteTransitionSystem,
    spec: &QuotientSpecV1,
    obstructions: &mut Vec<QuotientObstructionV1>,
) {
    for s in &concrete.states {
        match spec.state_map.get(s) {
            None => push_invalid(obstructions, format!("state_map missing concrete state `{s}`")),
            Some(q) if !abstract_sys.states.contains(q) => push_invalid(
                obstructions,
                format!("state_map maps `{s}` to unknown abstract state `{q}`"),
            ),
            _ => {}
        }
    }
    let covered: BTreeSet<&str> = spec.state_map.values().map(String::as_str).collect();
    for q in &abstract_sys.states {
        if !covered.contains(q.as_str()) {
            push_invalid(
                obstructions,
                format!("abstract state `{q}` has empty fiber G^-1({q})"),
            );
        }
    }
}

fn check_initial_and_terminals(
    concrete: &FiniteTransitionSystem,
    abstract_sys: &FiniteTransitionSystem,
    spec: &QuotientSpecV1,
    obstructions: &mut Vec<QuotientObstructionV1>,
) {
    if let Some(q0) = spec.state_map.get(&concrete.initial) {
        if q0 != &abstract_sys.initial {
            obstructions.push(QuotientObstructionV1 {
                kind: ObstructionKind::InitialMismatch,
                quotient_state: abstract_sys.initial.clone(),
                event: String::new(),
                state_a: concrete.initial.clone(),
                target_a: Some(q0.clone()),
                state_b: None,
                target_b: Some(abstract_sys.initial.clone()),
                detail: format!(
                    "G({}) = `{q0}`, expected abstract initial `{}`",
                    concrete.initial, abstract_sys.initial
                ),
            });
        }
    }
    // Two-way terminal preservation: concrete terminal iff abstract G(s) terminal.
    for s in &concrete.states {
        let Some(q) = spec.state_map.get(s) else {
            continue;
        };
        let c_term = concrete.terminals.contains(s);
        let a_term = abstract_sys.terminals.contains(q);
        if c_term != a_term {
            obstructions.push(QuotientObstructionV1 {
                kind: ObstructionKind::TerminalMismatch,
                quotient_state: q.clone(),
                event: String::new(),
                state_a: s.clone(),
                target_a: Some(if c_term { "terminal" } else { "non_terminal" }.to_string()),
                state_b: None,
                target_b: Some(if a_term { "terminal" } else { "non_terminal" }.to_string()),
                detail: format!(
                    "terminal mismatch: concrete `{s}` (terminal={c_term}) maps to `{q}` (terminal={a_term})"
                ),
            });
        }
    }
}

fn check_commuting_squares(
    concrete: &FiniteTransitionSystem,
    abstract_sys: &FiniteTransitionSystem,
    spec: &QuotientSpecV1,
    obstructions: &mut Vec<QuotientObstructionV1>,
) {
    for ((src, ev), dst) in &concrete.transitions {
        let (Some(q_src), Some(q_dst)) = (spec.state_map.get(src), spec.state_map.get(dst)) else {
            continue;
        };
        let abs_ev = spec.map_event(ev);
        let abs_target = abstract_sys
            .transitions
            .get(&(q_src.clone(), abs_ev.to_string()));
        if abs_target.map(String::as_str) != Some(q_dst.as_str()) {
            obstructions.push(QuotientObstructionV1 {
                kind: ObstructionKind::CommutingSquareMismatch,
                quotient_state: q_src.clone(),
                event: ev.clone(),
                state_a: src.clone(),
                target_a: Some(q_dst.clone()),
                state_b: None,
                target_b: abs_target.cloned(),
                detail: format!(
                    "G(F({src}, {ev})) = {q_dst}, but H({q_src}, {abs_ev}) = {}",
                    abs_target.map(String::as_str).unwrap_or("<none>")
                ),
            });
        }
    }
}

fn check_two_state_divergence(
    concrete: &FiniteTransitionSystem,
    spec: &QuotientSpecV1,
    obstructions: &mut Vec<QuotientObstructionV1>,
) {
    let fibers = build_fibers(concrete, spec);
    for (q, members) in fibers {
        if members.len() < 2 {
            continue;
        }
        for ev in fiber_events(concrete, &members) {
            if let Some(obs) = first_fiber_divergence(concrete, spec, q, &members, ev) {
                obstructions.push(obs);
            }
        }
    }
}

fn build_fibers<'a>(
    concrete: &'a FiniteTransitionSystem,
    spec: &'a QuotientSpecV1,
) -> BTreeMap<&'a str, Vec<&'a str>> {
    let mut fibers: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for s in &concrete.states {
        if let Some(q) = spec.state_map.get(s) {
            fibers.entry(q.as_str()).or_default().push(s.as_str());
        }
    }
    fibers
}

fn fiber_events<'a>(concrete: &'a FiniteTransitionSystem, members: &[&str]) -> BTreeSet<&'a str> {
    let member_set: BTreeSet<&str> = members.iter().copied().collect();
    concrete
        .transitions
        .keys()
        .filter(|(s, _)| member_set.contains(s.as_str()))
        .map(|(_, ev)| ev.as_str())
        .collect()
}

fn first_fiber_divergence(
    concrete: &FiniteTransitionSystem,
    spec: &QuotientSpecV1,
    q: &str,
    members: &[&str],
    ev: &str,
) -> Option<QuotientObstructionV1> {
    let mut baseline: Option<(&str, Option<&str>)> = None;
    for &m in members {
        let target_q = concrete
            .transitions
            .get(&(m.to_string(), ev.to_string()))
            .and_then(|dst| spec.state_map.get(dst).map(String::as_str));
        match baseline {
            None => baseline = Some((m, target_q)),
            Some((first_state, first_target)) if target_q != first_target => {
                return Some(QuotientObstructionV1 {
                    kind: ObstructionKind::TwoStateDivergence,
                    quotient_state: q.to_string(),
                    event: ev.to_string(),
                    state_a: first_state.to_string(),
                    target_a: first_target.map(str::to_string),
                    state_b: Some(m.to_string()),
                    target_b: target_q.map(str::to_string),
                    detail: format!(
                        "states `{first_state}` and `{m}` in quotient `{q}` diverge on `{ev}`: {} vs {}",
                        first_target.unwrap_or("<none>"),
                        target_q.unwrap_or("<none>")
                    ),
                });
            }
            _ => {}
        }
    }
    None
}

fn check_no_spurious_abstract_edges(
    concrete: &FiniteTransitionSystem,
    abstract_sys: &FiniteTransitionSystem,
    spec: &QuotientSpecV1,
    obstructions: &mut Vec<QuotientObstructionV1>,
) {
    let fibers = build_fibers(concrete, spec);
    for ((q_src, abs_ev), q_dst) in &abstract_sys.transitions {
        let Some(members) = fibers.get(q_src.as_str()) else {
            continue;
        };
        let backed = members.iter().any(|&m| {
            concrete.transitions.iter().any(|((s, ev), dst)| {
                s == m
                    && spec.map_event(ev) == abs_ev
                    && spec.state_map.get(dst).map(String::as_str) == Some(q_dst.as_str())
            })
        });
        if !backed {
            obstructions.push(QuotientObstructionV1 {
                kind: ObstructionKind::SpuriousAbstractTransition,
                quotient_state: q_src.clone(),
                event: abs_ev.clone(),
                state_a: q_src.clone(),
                target_a: Some(q_dst.clone()),
                state_b: None,
                target_b: None,
                detail: format!(
                    "abstract edge ({q_src}, {abs_ev}) -> {q_dst} has no backing transition in fiber G^-1({q_src})"
                ),
            });
        }
    }
}

#[cfg(kani)]
mod kani_proofs {
    use super::*;

    fn state_name(idx: u8) -> String {
        match idx % 3 {
            0 => "s0".to_string(),
            1 => "s1".to_string(),
            _ => "s2".to_string(),
        }
    }

    #[kani::proof]
    fn symbolic_quotient_never_mints_unsound_admission() {
        let t0: u8 = kani::any();
        let t1: u8 = kani::any();
        let term_s2: bool = kani::any();
        let term_qb: bool = kani::any();
        let spurious: bool = kani::any();

        let dst0 = state_name(t0);
        let dst1 = state_name(t1);

        let mut terminals = BTreeSet::new();
        if term_s2 {
            terminals.insert("s2".to_string());
        }
        let concrete = FiniteTransitionSystem {
            initial: "s0".to_string(),
            states: ["s0", "s1", "s2"].into_iter().map(str::to_string).collect(),
            terminals,
            transitions: BTreeMap::from([
                (("s0".to_string(), "go".to_string()), dst0.clone()),
                (("s1".to_string(), "go".to_string()), dst1.clone()),
            ]),
        };

        let mut abs_terminals = BTreeSet::new();
        if term_qb {
            abs_terminals.insert("qb".to_string());
        }
        let mut abs_tx = BTreeMap::from([(("qa".to_string(), "go".to_string()), "qb".to_string())]);
        if spurious {
            abs_tx.insert(("qb".to_string(), "ghost".to_string()), "qa".to_string());
        }
        let abstract_sys = FiniteTransitionSystem {
            initial: "qa".to_string(),
            states: ["qa", "qb"].into_iter().map(str::to_string).collect(),
            terminals: abs_terminals,
            transitions: abs_tx,
        };

        let state_map = BTreeMap::from([
            ("s0".to_string(), "qa".to_string()),
            ("s1".to_string(), "qa".to_string()),
            ("s2".to_string(), "qb".to_string()),
        ]);
        let spec = QuotientSpecV1::new(
            "c",
            concrete.graph_sha256(),
            "a",
            abstract_sys.graph_sha256(),
            state_map,
        );

        let res = verify_quotient(&concrete, &abstract_sys, &spec);
        let sound = dst0 == "s2" && dst1 == "s2" && term_s2 == term_qb && !spurious;
        assert_eq!(res.is_ok(), sound);
    }
}
