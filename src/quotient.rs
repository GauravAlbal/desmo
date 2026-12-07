//! Clean-room finite-lowering, state-space quotient, and bisimulation obstruction verifier.
//!
//! Checks the commuting-square preservation law `G(F(x, e)) = H(G(x), e')` and
//! two-state bisimulation consistency over finite transition tables (including
//! schema-2 compound parent commands, parallel/orthogonal regions, and atomic joints
//! lowered to [`Definition`]) as well as `ik.graph.v1` [`RuntimeGraph`] exports.
//!
//! This module is intentionally pure, zero-solver, zero-filesystem, and `wasm32`-ready.
//! Serialized [`QuotientSpecV1`] and [`QuotientVerdictV1`] envelopes carry
//! `authority: "none"` and never deserialize into [`QuotientAdmission`].

use crate::canonical::sha256_hex;
use crate::declarative::def::Definition;
use crate::declarative::explore::RuntimeGraph;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// Wire schema identifier for the quotient verification contract.
pub const QUOTIENT_SCHEMA: &str = "ik.quotient.v1";

/// Explicit non-authoritative marker required on serialized quotient envelopes.
pub const AUTHORITY_NONE: &str = "none";

/// SHA-256 digest of the pure quotient checker source (`src/quotient.rs`).
pub fn checker_sha256() -> String {
    sha256_hex(include_str!("quotient.rs").as_bytes())
}

/// SHA-256 digest of the canonical `ik.graph.v1` contract source (`src/graph_export.rs`).
pub fn contract_sha256() -> String {
    sha256_hex(include_str!("graph_export.rs").as_bytes())
}

/// Filter controlling which edges from an `ik.graph.v1` export enter the transition table.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeFilter {
    /// Only committed transitions (non-refusal, non-noop) are checked.
    #[default]
    CommittedOnly,
    /// All recorded edges (including refusals and no-ops) are checked.
    AllOutcomes,
}

/// Deterministic finite transition system `(S, s0, T, F)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FiniteTransitionSystem {
    pub initial: String,
    pub states: BTreeSet<String>,
    pub terminals: BTreeSet<String>,
    /// Deterministic transition table `(state, event) -> next_state`.
    pub transitions: BTreeMap<(String, String), String>,
}

impl FiniteTransitionSystem {
    /// Build a finite transition table directly from a compiled/lowered [`Definition`].
    ///
    /// Covers schema-1 machines as well as schema-2 machines with compound parent
    /// commands, parallel/orthogonal regions, and atomic joints after lowering.
    pub fn from_definition(def: &Definition) -> Result<Self, String> {
        let initial = def
            .states
            .iter()
            .find(|(_, s)| s.initial)
            .map(|(name, _)| name.clone())
            .ok_or_else(|| "definition has no initial state".to_string())?;
        let states: BTreeSet<String> = def.states.keys().cloned().collect();
        let terminals: BTreeSet<String> = def
            .states
            .iter()
            .filter(|(_, s)| s.terminal)
            .map(|(name, _)| name.clone())
            .collect();
        let mut transitions = BTreeMap::new();
        for (cmd_name, cmd) in &def.commands {
            for src in &cmd.from {
                if let Some(to) = resolve_command_target(cmd, src) {
                    transitions
                        .entry((src.clone(), cmd_name.clone()))
                        .or_insert_with(|| to.clone());
                }
            }
        }
        Ok(Self {
            initial,
            states,
            terminals,
            transitions,
        })
    }

    /// Build a finite transition table from an explorer [`RuntimeGraph`].
    pub fn from_runtime_graph(graph: &RuntimeGraph, filter: OutcomeFilter) -> Self {
        let mut states = BTreeSet::new();
        let mut terminals = BTreeSet::new();
        for node in &graph.nodes {
            states.insert(node.id.clone());
            if node.terminal {
                terminals.insert(node.id.clone());
            }
        }
        let mut transitions = BTreeMap::new();
        for edge in &graph.edges {
            if !edge_matches_filter(&edge.outcome, filter) {
                continue;
            }
            transitions
                .entry((edge.from.clone(), edge.command.clone()))
                .or_insert_with(|| edge.to.clone());
        }
        Self {
            initial: graph.initial.clone(),
            states,
            terminals,
            transitions,
        }
    }

    /// Parse an `ik.graph.v1` JSON document into a [`FiniteTransitionSystem`].
    pub fn from_graph_json(doc: &Value, filter: OutcomeFilter) -> Result<Self, String> {
        let schema = doc
            .get("schema")
            .and_then(Value::as_str)
            .ok_or_else(|| "graph document missing `schema`".to_string())?;
        if schema != "ik.graph.v1" {
            return Err(format!("expected schema `ik.graph.v1`, got `{schema}`"));
        }
        let initial = doc
            .get("initial")
            .and_then(Value::as_str)
            .ok_or_else(|| "graph document missing `initial`".to_string())?
            .to_string();
        let nodes = doc
            .get("nodes")
            .and_then(Value::as_array)
            .ok_or_else(|| "graph document missing `nodes` array".to_string())?;
        let edges = doc
            .get("edges")
            .and_then(Value::as_array)
            .ok_or_else(|| "graph document missing `edges` array".to_string())?;

        let mut states = BTreeSet::new();
        let mut terminals = BTreeSet::new();
        for node in nodes {
            let id = node
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| "graph node missing `id`".to_string())?;
            states.insert(id.to_string());
            if node.get("terminal").and_then(Value::as_bool) == Some(true) {
                terminals.insert(id.to_string());
            }
        }

        let mut transitions = BTreeMap::new();
        for edge in edges {
            let outcome = edge
                .get("outcome")
                .and_then(Value::as_str)
                .unwrap_or("committed");
            if !edge_matches_filter(outcome, filter) {
                continue;
            }
            let from = edge
                .get("from")
                .and_then(Value::as_str)
                .ok_or_else(|| "graph edge missing `from`".to_string())?;
            let command = edge
                .get("command")
                .and_then(Value::as_str)
                .ok_or_else(|| "graph edge missing `command`".to_string())?;
            let to = edge
                .get("to")
                .and_then(Value::as_str)
                .ok_or_else(|| "graph edge missing `to`".to_string())?;
            transitions
                .entry((from.to_string(), command.to_string()))
                .or_insert_with(|| to.to_string());
        }

        Ok(Self {
            initial,
            states,
            terminals,
            transitions,
        })
    }
}

fn resolve_command_target<'a>(
    cmd: &'a crate::declarative::def::CommandDef,
    src: &str,
) -> Option<&'a String> {
    if let Some(to) = &cmd.to {
        return Some(to);
    }
    let outs = cmd.outcomes.as_ref()?;
    let selector = format!("state == \"{src}\"");
    outs.iter()
        .find(|o| o.when.as_deref().is_none_or(|w| w.contains(&selector)))
        .map(|o| &o.to)
}

fn edge_matches_filter(outcome: &str, filter: OutcomeFilter) -> bool {
    match filter {
        OutcomeFilter::AllOutcomes => true,
        OutcomeFilter::CommittedOnly => {
            !outcome.starts_with("refused:") && outcome != "refused" && outcome != "noop"
        }
    }
}

/// Untrusted serialized quotient specification (`ik.quotient.v1`, `authority: "none"`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotientSpecV1 {
    pub schema: String,
    pub authority: String,
    pub concrete_spec_hash: String,
    pub concrete_graph_sha256: String,
    pub abstract_spec_hash: String,
    pub abstract_graph_sha256: String,
    /// Concrete state -> abstract quotient state (`G: S_concrete -> S_abstract`).
    pub state_map: BTreeMap<String, String>,
    /// Optional command/event projection (`e -> e'`); defaults to identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_map: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub outcome_filter: OutcomeFilter,
}

impl QuotientSpecV1 {
    /// Construct a new untrusted `ik.quotient.v1` specification with `authority: "none"`.
    pub fn new(
        concrete_spec_hash: impl Into<String>,
        concrete_graph_sha256: impl Into<String>,
        abstract_spec_hash: impl Into<String>,
        abstract_graph_sha256: impl Into<String>,
        state_map: BTreeMap<String, String>,
    ) -> Self {
        Self {
            schema: QUOTIENT_SCHEMA.to_string(),
            authority: AUTHORITY_NONE.to_string(),
            concrete_spec_hash: concrete_spec_hash.into(),
            concrete_graph_sha256: concrete_graph_sha256.into(),
            abstract_spec_hash: abstract_spec_hash.into(),
            abstract_graph_sha256: abstract_graph_sha256.into(),
            state_map,
            event_map: None,
            outcome_filter: OutcomeFilter::CommittedOnly,
        }
    }

    fn map_event<'a>(&'a self, event: &'a str) -> &'a str {
        self.event_map
            .as_ref()
            .and_then(|m| m.get(event).map(String::as_str))
            .unwrap_or(event)
    }
}

/// Classification of a quotient or bisimulation obstruction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObstructionKind {
    /// `G(F(x, e)) != H(G(x), e')` or `H(G(x), e')` is missing.
    CommutingSquareMismatch,
    /// Two concrete states `x1, x2` with `G(x1) == G(x2) == q` diverge on `e`.
    TwoStateDivergence,
}

/// Concrete counterexample refuting a proposed state-space quotient.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotientObstructionV1 {
    pub kind: ObstructionKind,
    pub quotient_state: String,
    pub event: String,
    pub state_a: String,
    pub target_a: Option<String>,
    pub state_b: Option<String>,
    pub target_b: Option<String>,
    pub detail: String,
}

/// Serialized quotient verification verdict (`authority: "none"`).
///
/// This is an inspectable report only; it cannot be deserialized into [`QuotientAdmission`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotientVerdictV1 {
    pub schema: String,
    pub authority: String,
    pub preserved: bool,
    pub checker_sha256: String,
    pub contract_sha256: String,
    pub checked_transitions: usize,
    pub quotient_states: usize,
    pub obstructions: Vec<QuotientObstructionV1>,
}

/// State-space reduction families gated by the independent quotient checker.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ReductionKind {
    S1RecoverySafety,
    S2RecoverySafety,
    S3RecoverySafety,
    R1PerScheduleReachability,
}

/// Proof-carrying token admitting a reduction under a verified [`QuotientAdmission`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdmittedReduction {
    kind: ReductionKind,
    checker_sha256: String,
    contract_sha256: String,
}

impl AdmittedReduction {
    pub fn kind(&self) -> ReductionKind {
        self.kind
    }

    pub fn checker_sha256(&self) -> &str {
        &self.checker_sha256
    }

    pub fn contract_sha256(&self) -> &str {
        &self.contract_sha256
    }
}

/// Unforgeable in-memory capability minted ONLY when [`verify_quotient`] succeeds.
///
/// Private `_seal` field and absence of `serde::Deserialize` guarantee that no
/// serialized `ik.quotient.v1` envelope (`authority: "none"`) can forge admission.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuotientAdmission {
    _seal: (),
    verdict: QuotientVerdictV1,
}

impl QuotientAdmission {
    /// Inspect the underlying verification verdict.
    pub fn verdict(&self) -> &QuotientVerdictV1 {
        &self.verdict
    }

    /// Admit a downstream S1/S2/S3 recovery safety or R1 reachability reduction.
    pub fn admit_reduction(&self, kind: ReductionKind) -> AdmittedReduction {
        AdmittedReduction {
            kind,
            checker_sha256: self.verdict.checker_sha256.clone(),
            contract_sha256: self.verdict.contract_sha256.clone(),
        }
    }
}

/// Structured rejection returned when a proposed quotient fails verification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuotientRejection {
    pub verdict: QuotientVerdictV1,
    pub reason: String,
}

/// Verify that `spec` defines a transition-preserving quotient (`G(F(x, e)) = H(G(x), e')`)
/// and bisimulation-consistent equivalence classes from `concrete` to `abstract_sys`.
///
/// Returns an unforgeable [`QuotientAdmission`] on success, or a [`QuotientRejection`]
/// containing concrete [`QuotientObstructionV1`] counterexamples on failure.
pub fn verify_quotient(
    concrete: &FiniteTransitionSystem,
    abstract_sys: &FiniteTransitionSystem,
    spec: &QuotientSpecV1,
) -> Result<QuotientAdmission, QuotientRejection> {
    let checker_hash = checker_sha256();
    let contract_hash = contract_sha256();

    if let Err(reason) = validate_envelope(concrete, abstract_sys, spec) {
        return Err(QuotientRejection {
            verdict: QuotientVerdictV1 {
                schema: QUOTIENT_SCHEMA.to_string(),
                authority: AUTHORITY_NONE.to_string(),
                preserved: false,
                checker_sha256: checker_hash,
                contract_sha256: contract_hash,
                checked_transitions: 0,
                quotient_states: 0,
                obstructions: Vec::new(),
            },
            reason,
        });
    }

    let mut obstructions = Vec::new();
    let checked_transitions = check_commuting_squares(concrete, abstract_sys, spec, &mut obstructions);
    check_two_state_divergence(concrete, spec, &mut obstructions);

    let quotient_states: BTreeSet<&String> = spec.state_map.values().collect();
    let preserved = obstructions.is_empty();
    let verdict = QuotientVerdictV1 {
        schema: QUOTIENT_SCHEMA.to_string(),
        authority: AUTHORITY_NONE.to_string(),
        preserved,
        checker_sha256: checker_hash,
        contract_sha256: contract_hash,
        checked_transitions,
        quotient_states: quotient_states.len(),
        obstructions,
    };

    if preserved {
        Ok(QuotientAdmission { _seal: (), verdict })
    } else {
        let count = verdict.obstructions.len();
        Err(QuotientRejection {
            verdict,
            reason: format!("quotient refuted with {count} obstruction(s)"),
        })
    }
}

fn validate_envelope(
    concrete: &FiniteTransitionSystem,
    abstract_sys: &FiniteTransitionSystem,
    spec: &QuotientSpecV1,
) -> Result<(), String> {
    if spec.schema != QUOTIENT_SCHEMA {
        return Err(format!(
            "invalid quotient schema `{}` (expected `{QUOTIENT_SCHEMA}`)",
            spec.schema
        ));
    }
    if spec.authority != AUTHORITY_NONE {
        return Err(format!(
            "serialized quotient envelope must declare authority=\"{AUTHORITY_NONE}\", got `{}`",
            spec.authority
        ));
    }
    for state in &concrete.states {
        let Some(mapped) = spec.state_map.get(state) else {
            return Err(format!("state_map missing concrete state `{state}`"));
        };
        if !abstract_sys.states.contains(mapped) {
            return Err(format!(
                "state_map maps `{state}` -> `{mapped}`, which is not in abstract states"
            ));
        }
    }
    let init_mapped = spec
        .state_map
        .get(&concrete.initial)
        .ok_or_else(|| format!("state_map missing initial state `{}`", concrete.initial))?;
    if init_mapped != &abstract_sys.initial {
        return Err(format!(
            "initial state mismatch: G({}) = `{init_mapped}` != `{}`",
            concrete.initial, abstract_sys.initial
        ));
    }
    for term in &concrete.terminals {
        if let Some(mapped) = spec.state_map.get(term) {
            if !abstract_sys.terminals.contains(mapped) {
                return Err(format!(
                    "terminal state `{term}` maps to non-terminal abstract state `{mapped}`"
                ));
            }
        }
    }
    Ok(())
}

fn check_commuting_squares(
    concrete: &FiniteTransitionSystem,
    abstract_sys: &FiniteTransitionSystem,
    spec: &QuotientSpecV1,
    obstructions: &mut Vec<QuotientObstructionV1>,
) -> usize {
    let mut checked = 0;
    for ((src, event), dst) in &concrete.transitions {
        checked += 1;
        let q_src = &spec.state_map[src];
        let q_dst = &spec.state_map[dst];
        let abs_event = spec.map_event(event);
        let h_target = abstract_sys
            .transitions
            .get(&(q_src.clone(), abs_event.to_string()));
        if h_target != Some(q_dst) {
            obstructions.push(QuotientObstructionV1 {
                kind: ObstructionKind::CommutingSquareMismatch,
                quotient_state: q_src.clone(),
                event: event.clone(),
                state_a: src.clone(),
                target_a: Some(q_dst.clone()),
                state_b: None,
                target_b: h_target.cloned(),
                detail: format!(
                    "G(F({src}, {event})) = {q_dst}, but H({q_src}, {abs_event}) = {}",
                    h_target.map(String::as_str).unwrap_or("<none>")
                ),
            });
        }
    }
    checked
}

fn check_two_state_divergence(
    concrete: &FiniteTransitionSystem,
    spec: &QuotientSpecV1,
    obstructions: &mut Vec<QuotientObstructionV1>,
) {
    let mut fibers: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for state in &concrete.states {
        if let Some(q) = spec.state_map.get(state) {
            fibers.entry(q.as_str()).or_default().push(state.as_str());
        }
    }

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
            .map(|dst| spec.state_map[dst].as_str());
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

/// Result of automated CEGAR / Paige-Tarjan coarsest-bisimulation synthesis.
#[derive(Clone, Debug)]
pub struct SynthesizedQuotient {
    pub abstract_sys: FiniteTransitionSystem,
    pub state_map: BTreeMap<String, String>,
    pub admission: QuotientAdmission,
    pub cegar_rounds: usize,
}

/// Synthesize the coarsest exact bisimulation quotient of `concrete` using an
/// obstruction-guided CEGAR / Paige-Tarjan partition-refinement loop.
///
/// If `initial_partition` is `None`, starts from `{terminal, non_terminal}`.
/// Every returned [`SynthesizedQuotient`] is independently certified by [`verify_quotient`].
pub fn synthesize_coarsest_bisimulation(
    concrete: &FiniteTransitionSystem,
    concrete_spec_hash: &str,
    concrete_graph_sha256: &str,
    initial_partition: Option<&BTreeMap<String, String>>,
) -> Result<SynthesizedQuotient, String> {
    if concrete.states.is_empty() || !concrete.states.contains(&concrete.initial) {
        return Err("concrete transition system has missing or invalid initial state".to_string());
    }

    let mut partition: BTreeMap<String, String> = match initial_partition {
        Some(seed) => {
            for s in &concrete.states {
                if !seed.contains_key(s) {
                    return Err(format!("initial_partition missing concrete state `{s}`"));
                }
            }
            seed.clone()
        }
        None => concrete
            .states
            .iter()
            .map(|s| {
                let cls = if concrete.terminals.contains(s) {
                    "q_term"
                } else {
                    "q_live"
                };
                (s.clone(), cls.to_string())
            })
            .collect(),
    };

    // Enforce terminal-respecting initial split so terminal/non-terminal never share a block.
    partition = canonicalize_partition(concrete, &partition, true);

    let max_rounds = concrete.states.len().max(1) + 1;
    for round in 1..=max_rounds {
        let abstract_sys = induce_quotient_system(concrete, &partition);
        let spec = QuotientSpecV1::new(
            concrete_spec_hash,
            concrete_graph_sha256,
            "synthesized",
            "synthesized",
            partition.clone(),
        );
        match verify_quotient(concrete, &abstract_sys, &spec) {
            Ok(admission) => {
                return Ok(SynthesizedQuotient {
                    abstract_sys,
                    state_map: partition,
                    admission,
                    cegar_rounds: round,
                });
            }
            Err(_) => {
                let refined = refine_partition_by_signatures(concrete, &partition);
                if refined == partition {
                    return Err("CEGAR refinement reached fixed point without valid quotient".to_string());
                }
                partition = refined;
            }
        }
    }
    Err("CEGAR refinement exceeded state-count bound".to_string())
}

fn induce_quotient_system(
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
        let q_src = partition[src].clone();
        let q_dst = partition[dst].clone();
        transitions.entry((q_src, ev.clone())).or_insert(q_dst);
    }
    FiniteTransitionSystem {
        initial,
        states,
        terminals,
        transitions,
    }
}

fn refine_partition_by_signatures(
    concrete: &FiniteTransitionSystem,
    partition: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut raw: BTreeMap<String, String> = BTreeMap::new();
    for state in &concrete.states {
        let cur_block = &partition[state];
        let mut sig: Vec<(String, String)> = Vec::new();
        for ((src, ev), dst) in &concrete.transitions {
            if src == state {
                sig.push((ev.clone(), partition[dst].clone()));
            }
        }
        let sig_key = format!(
            "{cur_block}|{}|{}",
            concrete.terminals.contains(state),
            sig.into_iter()
                .map(|(e, t)| format!("{e}->{t}"))
                .collect::<Vec<_>>()
                .join(",")
        );
        raw.insert(state.clone(), sig_key);
    }
    canonicalize_partition(concrete, &raw, false)
}

fn canonicalize_partition(
    concrete: &FiniteTransitionSystem,
    raw: &BTreeMap<String, String>,
    split_terminals: bool,
) -> BTreeMap<String, String> {
    let mut key_to_id: BTreeMap<String, String> = BTreeMap::new();
    let mut next_idx = 0usize;
    let mut out = BTreeMap::new();
    for state in &concrete.states {
        let key = if split_terminals {
            format!("{}|{}", raw[state], concrete.terminals.contains(state))
        } else {
            raw[state].clone()
        };
        let label = key_to_id.entry(key).or_insert_with(|| {
            let id = format!("q{next_idx}");
            next_idx += 1;
            id
        });
        out.insert(state.clone(), label.clone());
    }
    out
}

/// Concrete counterexample refuting Partial-Order Reduction (POR) independence.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PorObstructionV1 {
    pub state: String,
    pub event_a: String,
    pub event_b: String,
    pub detail: String,
}

/// Serialized POR independence certificate (`authority: "none"`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PorCertificateV1 {
    pub schema: String,
    pub authority: String,
    pub independent: bool,
    pub checker_sha256: String,
    pub checked_diamonds: usize,
    pub certified_pairs: Vec<(String, String)>,
    pub obstructions: Vec<PorObstructionV1>,
}

/// Unforgeable in-memory POR capability minted only by [`verify_por_independence`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PorAdmission {
    _seal: (),
    certificate: PorCertificateV1,
    independent_edges: BTreeSet<(String, String)>,
}

impl PorAdmission {
    pub fn certificate(&self) -> &PorCertificateV1 {
        &self.certificate
    }

    pub fn are_independent(&self, a: &str, b: &str) -> bool {
        self.independent_edges
            .contains(&(a.to_string(), b.to_string()))
            || self
                .independent_edges
                .contains(&(b.to_string(), a.to_string()))
    }

    /// Return a deterministic ample subset of enabled events at `state`, keeping
    /// all non-independent events and at most one representative from mutually
    /// independent enabled sets.
    pub fn ample_events(&self, fts: &FiniteTransitionSystem, state: &str) -> Vec<String> {
        let enabled: Vec<String> = fts
            .transitions
            .keys()
            .filter(|(s, _)| s == state)
            .map(|(_, ev)| ev.clone())
            .collect();
        let mut kept: Vec<String> = Vec::new();
        for ev in enabled {
            let redundant = kept.iter().any(|k| self.are_independent(k, &ev));
            if !redundant {
                kept.push(ev);
            }
        }
        kept
    }
}

/// Rejection returned when a proposed POR independence claim fails diamond checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PorRejection {
    pub certificate: PorCertificateV1,
    pub reason: String,
}

/// Verify that every declared `(event_a, event_b)` pair satisfies the POR diamond
/// and mutual-enabledness laws across all states in `fts`.
pub fn verify_por_independence(
    fts: &FiniteTransitionSystem,
    pairs: &[(String, String)],
) -> Result<PorAdmission, PorRejection> {
    let checker_hash = checker_sha256();
    let mut obstructions = Vec::new();
    let mut checked_diamonds = 0usize;

    for (a, b) in pairs {
        if a == b {
            continue;
        }
        for state in &fts.states {
            let Some(sa) = fts.transitions.get(&(state.clone(), a.clone())) else {
                continue;
            };
            let Some(sb) = fts.transitions.get(&(state.clone(), b.clone())) else {
                continue;
            };
            checked_diamonds += 1;
            let sab = fts.transitions.get(&(sa.clone(), b.clone()));
            let sba = fts.transitions.get(&(sb.clone(), a.clone()));
            if sab.is_none() || sba.is_none() || sab != sba {
                obstructions.push(PorObstructionV1 {
                    state: state.clone(),
                    event_a: a.clone(),
                    event_b: b.clone(),
                    detail: format!(
                        "diamond failure at `{state}`: F(F({state},{a}),{b})={} vs F(F({state},{b}),{a})={}",
                        sab.map(String::as_str).unwrap_or("<none>"),
                        sba.map(String::as_str).unwrap_or("<none>")
                    ),
                });
            }
        }
    }

    let independent = obstructions.is_empty();
    let certificate = PorCertificateV1 {
        schema: "ik.por.v1".to_string(),
        authority: AUTHORITY_NONE.to_string(),
        independent,
        checker_sha256: checker_hash,
        checked_diamonds,
        certified_pairs: pairs.to_vec(),
        obstructions,
    };

    if independent {
        let mut independent_edges = BTreeSet::new();
        for (a, b) in pairs {
            if a != b {
                independent_edges.insert((a.clone(), b.clone()));
            }
        }
        Ok(PorAdmission {
            _seal: (),
            certificate,
            independent_edges,
        })
    } else {
        let count = certificate.obstructions.len();
        Err(PorRejection {
            certificate,
            reason: format!("POR independence refuted with {count} diamond obstruction(s)"),
        })
    }
}

#[cfg(kani)]
mod kani_proofs {
    use super::*;

    #[kani::proof]
    fn illegal_quotient_transition_never_mints_admission() {
        let diverge: bool = kani::any();
        let concrete_target = if diverge { "c" } else { "b" };
        let concrete = FiniteTransitionSystem {
            initial: "a".to_string(),
            states: ["a", "b", "c"].into_iter().map(str::to_string).collect(),
            terminals: Default::default(),
            transitions: BTreeMap::from([(
                ("a".to_string(), "step".to_string()),
                concrete_target.to_string(),
            )]),
        };
        let abstract_sys = FiniteTransitionSystem {
            initial: "qa".to_string(),
            states: ["qa", "qb"].into_iter().map(str::to_string).collect(),
            terminals: Default::default(),
            transitions: BTreeMap::from([(
                ("qa".to_string(), "step".to_string()),
                "qb".to_string(),
            )]),
        };
        let state_map = BTreeMap::from([
            ("a".to_string(), "qa".to_string()),
            ("b".to_string(), "qb".to_string()),
            ("c".to_string(), "qa".to_string()),
        ]);
        let spec = QuotientSpecV1::new("c", "cg", "a", "ag", state_map);
        let res = verify_quotient(&concrete, &abstract_sys, &spec);
        if diverge {
            assert!(res.is_err());
        } else {
            assert!(res.is_ok());
        }
    }
}
