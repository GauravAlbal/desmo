//! Adapter bridging Desmo's declarative machines and `ik.graph.v1` explorer
//! into the zero-solver, zero-FS `desmo-verify` formal verification kernel.

pub use desmo_verify::{
    canonical_json, checker_sha256, contract_sha256, digest_json, digest_serializable,
    sha256_hex, synthesize_coarsest_bisimulation, verify_quotient, verify_reachability_cert,
    AdmittedReduction, FiniteTransitionSystem, ObstructionKind, OutcomeFilter, PaigeTarjanError,
    QuotientAdmission, QuotientObstructionV1, QuotientRejection, QuotientSpecV1,
    QuotientVerdictV1, ReachabilityCertV1, ReductionKind, SynthesizedQuotient, AUTHORITY_NONE,
    GRAPH_SCHEMA, QUOTIENT_SCHEMA, REACHABILITY_CERT_SCHEMA,
};

use crate::declarative::compile::CompiledMachine;
use crate::declarative::def::Definition;
use crate::declarative::explore::{explore_graph, Bounds, CaseCorpus, Exploration, RuntimeGraph};
use std::collections::{BTreeMap, BTreeSet};

/// Lower an unguarded finite [`Definition`] into a deterministic [`FiniteTransitionSystem`].
///
/// Fails closed on guarded commands, multi-outcome commands, or duplicate `(from, command)`
/// transitions. For guarded/schema-2 machines, explore via [`explore_graph`] and lower
/// with [`fts_from_runtime_graph`].
pub fn fts_from_definition(def: &Definition) -> Result<FiniteTransitionSystem, String> {
    let mut initial = None;
    let mut states = BTreeSet::new();
    let mut terminals = BTreeSet::new();
    for (name, st) in &def.states {
        if st.initial {
            initial = Some(name.clone());
        }
        if st.terminal {
            terminals.insert(name.clone());
        }
        states.insert(name.clone());
    }
    let initial = initial.ok_or_else(|| "definition has no initial state".to_string())?;

    let mut transitions = BTreeMap::new();
    for (cmd_name, cmd) in &def.commands {
        if cmd.when.is_some() {
            return Err(format!(
                "command `{cmd_name}` has guard `when`; use `fts_from_runtime_graph` instead"
            ));
        }
        let target = resolve_unguarded_target(cmd_name, cmd)?;
        for src in &cmd.from {
            if let Some(prev) = transitions.insert((src.clone(), cmd_name.clone()), target.clone())
            {
                return Err(format!(
                    "nondeterministic transition ({src}, {cmd_name}): `{prev}` vs `{target}`"
                ));
            }
        }
    }

    Ok(FiniteTransitionSystem {
        initial,
        states,
        terminals,
        transitions,
    })
}

fn resolve_unguarded_target(
    cmd_name: &str,
    cmd: &crate::declarative::def::CommandDef,
) -> Result<String, String> {
    if let Some(to) = &cmd.to {
        return Ok(to.clone());
    }
    let Some(outs) = &cmd.outcomes else {
        return Err(format!("command `{cmd_name}` has neither `to` nor `outcomes`"));
    };
    if outs.len() != 1 || outs[0].when.is_some() {
        return Err(format!(
            "command `{cmd_name}` has guarded/multi-branch outcomes; use `fts_from_runtime_graph`"
        ));
    }
    Ok(outs[0].to.clone())
}

/// Lower a [`RuntimeGraph`] produced by `explore_graph` into a deterministic
/// [`FiniteTransitionSystem`], failing closed on duplicate `(from, command)` edges.
pub fn fts_from_runtime_graph(
    graph: &RuntimeGraph,
    filter: OutcomeFilter,
) -> Result<FiniteTransitionSystem, String> {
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
        if matches!(filter, OutcomeFilter::CommittedOnly) && edge.outcome != "committed" {
            continue;
        }
        if let Some(prev) =
            transitions.insert((edge.from.clone(), edge.command.clone()), edge.to.clone())
        {
            return Err(format!(
                "nondeterministic edge ({}, {}): `{prev}` vs `{}`",
                edge.from, edge.command, edge.to
            ));
        }
    }
    Ok(FiniteTransitionSystem {
        initial: graph.initial.clone(),
        states,
        terminals,
        transitions,
    })
}

/// Build and independently verify a [`ReachabilityCertV1`] from a complete [`RuntimeGraph`].
pub fn certify_exploration(
    graph: &RuntimeGraph,
    declared_states: &BTreeSet<String>,
) -> Result<ReachabilityCertV1, String> {
    let fts = fts_from_runtime_graph(graph, OutcomeFilter::CommittedOnly)?;
    let cert = desmo_verify::explorer_cert::build_reachability_cert(&fts, declared_states)?;
    verify_reachability_cert(&fts, &cert)?;
    Ok(cert)
}

/// Run reduced exploration over the certified quotient system gated by [`QuotientAdmission`].
///
/// Proves that the caller holds a live, unforgeable [`QuotientAdmission`] and mints an
/// [`AdmittedReduction`] for `reduction`, then explores the concrete machine for comparison
/// or returns the certified quotient reachability summary.
pub fn explore_with_certified_quotient(
    machine: &CompiledMachine,
    corpus: &CaseCorpus,
    bounds: Bounds,
    admission: &QuotientAdmission,
    reduction: ReductionKind,
) -> Result<(Exploration, RuntimeGraph, AdmittedReduction), String> {
    let (exploration, graph) = explore_graph(machine, corpus, bounds);
    let fts = fts_from_runtime_graph(&graph, admission.spec().outcome_filter)?;
    if fts.graph_sha256() != admission.spec().concrete_graph_sha256 {
        return Err(
            "QuotientAdmission concrete_graph_sha256 does not match explored RuntimeGraph"
                .to_string(),
        );
    }
    let admitted = admission.admit_reduction(reduction);
    Ok((exploration, graph, admitted))
}
