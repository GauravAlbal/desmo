//! Pure wire schemas, canonical JSON, and cryptographic digests for Desmo.
//!
//! Zero filesystem, zero SQLite, zero solver, pure-Rust `wasm32`-ready.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// Explicit non-authoritative marker required on all serialized verification envelopes.
pub const AUTHORITY_NONE: &str = "none";

/// Wire schema identifiers.
pub const GRAPH_SCHEMA: &str = "ik.graph.v1";
pub const QUOTIENT_SCHEMA: &str = "ik.quotient.v1";
pub const REACHABILITY_CERT_SCHEMA: &str = "ik.reachability_cert.v1";
pub const MINPLUS_CERT_SCHEMA: &str = "ik.minplus_cert.v1";
pub const TRACE_CONFORMANCE_SCHEMA: &str = "ik.trace_conformance.v1";
pub const CRASH_COUNTEREXAMPLE_SCHEMA: &str = "ik.crash_counterexample.v1";

/// Source-file SHA-256 identity covering every `.rs` module in `crates/desmo-contract/src/`.
pub fn contract_sha256() -> String {
    let mut hasher = Sha256::new();
    for (name, bytes) in [("lib.rs", include_bytes!("lib.rs").as_slice())] {
        hasher.update(name.as_bytes());
        hasher.update(b"\0");
        hasher.update(bytes);
        hasher.update(b"\0");
    }
    format!("{:x}", hasher.finalize())
}

/// Lowercase hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

/// Deterministic canonical JSON (sorted object keys, no extra whitespace).
pub fn canonical_json(value: &Value) -> String {
    let mut buf = String::new();
    write_canonical(value, &mut buf);
    buf
}

fn write_canonical(value: &Value, buf: &mut String) {
    match value {
        Value::Null => buf.push_str("null"),
        Value::Bool(b) => buf.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                buf.push_str(itoa::Buffer::new().format(i));
            } else if let Some(u) = n.as_u64() {
                buf.push_str(itoa::Buffer::new().format(u));
            } else {
                buf.push_str(&n.to_string());
            }
        }
        Value::String(s) => {
            buf.push_str(&serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string()));
        }
        Value::Array(arr) => {
            buf.push('[');
            for (i, item) in arr.iter().enumerate() {
                if i > 0 {
                    buf.push(',');
                }
                write_canonical(item, buf);
            }
            buf.push(']');
        }
        Value::Object(map) => {
            let sorted: BTreeMap<&str, &Value> =
                map.iter().map(|(k, v)| (k.as_str(), v)).collect();
            buf.push('{');
            for (i, (k, v)) in sorted.iter().enumerate() {
                if i > 0 {
                    buf.push(',');
                }
                buf.push_str(&serde_json::to_string(k).unwrap_or_else(|_| "\"\"".to_string()));
                buf.push(':');
                write_canonical(v, buf);
            }
            buf.push('}');
        }
    }
}

/// Canonical SHA-256 digest of a JSON value.
pub fn digest_json(value: &Value) -> String {
    sha256_hex(canonical_json(value).as_bytes())
}

/// Canonical SHA-256 digest of any `Serialize` value.
pub fn digest_serializable<T: Serialize>(value: &T) -> Result<String, String> {
    let val = serde_json::to_value(value).map_err(|e| e.to_string())?;
    Ok(digest_json(&val))
}

/// Which `ik.graph.v1` edges are included when lowering to a finite transition table.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeFilter {
    #[default]
    CommittedOnly,
    AllOutcomes,
}

/// Pure deterministic finite transition system: `(S, s0, E, F: S x E -> S)`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FiniteTransitionSystem {
    pub initial: String,
    pub states: BTreeSet<String>,
    pub terminals: BTreeSet<String>,
    /// Deterministic partial transition map: `(source_state, event_name) -> target_state`.
    #[serde(with = "transitions_serde")]
    pub transitions: BTreeMap<(String, String), String>,
}

mod transitions_serde {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::collections::BTreeMap;

    pub fn serialize<S: Serializer>(
        map: &BTreeMap<(String, String), String>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let triples: Vec<(&str, &str, &str)> = map
            .iter()
            .map(|((s, e), t)| (s.as_str(), e.as_str(), t.as_str()))
            .collect();
        triples.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<(String, String), String>, D::Error> {
        let triples = Vec::<(String, String, String)>::deserialize(deserializer)?;
        let mut map = BTreeMap::new();
        for (s, e, t) in triples {
            if map.insert((s.clone(), e.clone()), t).is_some() {
                return Err(serde::de::Error::custom(format!(
                    "duplicate transition ({s}, {e})"
                )));
            }
        }
        Ok(map)
    }
}

impl FiniteTransitionSystem {
    /// Cryptographic SHA-256 binding of this exact transition system.
    pub fn graph_sha256(&self) -> String {
        let mut obj = Map::new();
        obj.insert("initial".into(), Value::String(self.initial.clone()));
        obj.insert(
            "states".into(),
            Value::Array(self.states.iter().cloned().map(Value::String).collect()),
        );
        obj.insert(
            "terminals".into(),
            Value::Array(self.terminals.iter().cloned().map(Value::String).collect()),
        );
        let edges: Vec<Value> = self
            .transitions
            .iter()
            .map(|((s, e), t)| {
                Value::Array(vec![
                    Value::String(s.clone()),
                    Value::String(e.clone()),
                    Value::String(t.clone()),
                ])
            })
            .collect();
        obj.insert("transitions".into(), Value::Array(edges));
        digest_json(&Value::Object(obj))
    }

    /// Lower an `ik.graph.v1` JSON document into a deterministic [`FiniteTransitionSystem`].
    ///
    /// Fails closed on missing fields, non-`ik.graph.v1` schema, or duplicate/nondeterministic
    /// `(from, command)` transitions.
    pub fn from_graph_json(doc: &Value, filter: OutcomeFilter) -> Result<Self, String> {
        if let Some(schema) = doc.get("schema").and_then(Value::as_str) {
            if schema != GRAPH_SCHEMA {
                return Err(format!(
                    "expected `{GRAPH_SCHEMA}` graph schema, got `{schema}`"
                ));
            }
        }
        let initial = doc
            .get("initial")
            .and_then(Value::as_str)
            .ok_or_else(|| "graph missing `initial` string".to_string())?
            .to_string();

        let nodes = doc
            .get("nodes")
            .and_then(Value::as_array)
            .ok_or_else(|| "graph missing `nodes` array".to_string())?;
        let mut states = BTreeSet::new();
        let mut terminals = BTreeSet::new();
        for node in nodes {
            let id = node
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| "graph node missing `id`".to_string())?
                .to_string();
            if node.get("terminal").and_then(Value::as_bool).unwrap_or(false) {
                terminals.insert(id.clone());
            }
            states.insert(id);
        }

        let edges = doc
            .get("edges")
            .and_then(Value::as_array)
            .ok_or_else(|| "graph missing `edges` array".to_string())?;
        let mut transitions = BTreeMap::new();
        for edge in edges {
            let outcome = edge
                .get("outcome")
                .and_then(Value::as_str)
                .unwrap_or("committed");
            if matches!(filter, OutcomeFilter::CommittedOnly) && outcome != "committed" {
                continue;
            }
            let from = edge
                .get("from")
                .and_then(Value::as_str)
                .ok_or_else(|| "graph edge missing `from`".to_string())?
                .to_string();
            let command = edge
                .get("command")
                .and_then(Value::as_str)
                .ok_or_else(|| "graph edge missing `command`".to_string())?
                .to_string();
            let to = edge
                .get("to")
                .and_then(Value::as_str)
                .ok_or_else(|| "graph edge missing `to`".to_string())?
                .to_string();
            if let Some(prev_to) = transitions.insert((from.clone(), command.clone()), to.clone()) {
                return Err(format!(
                    "nondeterministic edge ({from}, {command}): `{prev_to}` vs `{to}`"
                ));
            }
        }

        Ok(Self {
            initial,
            states,
            terminals,
            transitions,
        })
    }
}

/// Canonical specification of a proposed finite quotient `G: S -> Q` and optional event map.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotientSpecV1 {
    pub schema: String,
    pub authority: String,
    pub concrete_spec_hash: String,
    pub concrete_graph_sha256: String,
    pub abstract_spec_hash: String,
    pub abstract_graph_sha256: String,
    pub state_map: BTreeMap<String, String>,
    #[serde(default)]
    pub event_map: BTreeMap<String, String>,
    #[serde(default)]
    pub outcome_filter: OutcomeFilter,
}

impl QuotientSpecV1 {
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
            event_map: BTreeMap::new(),
            outcome_filter: OutcomeFilter::CommittedOnly,
        }
    }

    pub fn with_event_map(mut self, event_map: BTreeMap<String, String>) -> Self {
        self.event_map = event_map;
        self
    }

    pub fn map_event<'a>(&'a self, concrete_event: &'a str) -> &'a str {
        self.event_map
            .get(concrete_event)
            .map(String::as_str)
            .unwrap_or(concrete_event)
    }
}

/// Classification of a quotient/bisimulation obstruction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObstructionKind {
    InvalidSpec,
    GraphDigestMismatch,
    InitialMismatch,
    TerminalMismatch,
    CommutingSquareMismatch,
    TwoStateDivergence,
    SpuriousAbstractTransition,
}

/// Concrete counterexample witnessing why a proposed quotient is unsound.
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

/// Replayable closed-frontier completeness certificate for `explore_graph` (`authority: "none"`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReachabilityCertV1 {
    pub schema: String,
    pub authority: String,
    pub checker_sha256: String,
    pub contract_sha256: String,
    pub graph_sha256: String,
    pub initial: String,
    pub certified_states: BTreeSet<String>,
    pub certified_terminals: BTreeSet<String>,
    pub unreachable_states: BTreeSet<String>,
    pub edge_count: usize,
}

/// Bellman-potential optimality / unreachability certificate for min-plus shortest paths.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MinPlusCertV1 {
    pub schema: String,
    pub authority: String,
    pub checker_sha256: String,
    pub contract_sha256: String,
    pub graph_sha256: String,
    pub initial: String,
    pub target_states: BTreeSet<String>,
    /// `None` encodes `+inf` (unreachable under nonnegative weights).
    pub potentials: BTreeMap<String, Option<u64>>,
    pub shortest_weight: Option<u64>,
    pub shortest_path: Vec<String>,
}

/// One observed runtime step to verify against the authoritative machine model.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ObservedStepV1 {
    pub command: String,
    #[serde(default)]
    pub args: Value,
    pub expected_state: String,
    pub expected_committed: bool,
}

/// Trace conformance report (`authority: "none"`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceConformanceReportV1 {
    pub schema: String,
    pub authority: String,
    pub conformed: bool,
    pub checked_steps: usize,
    pub quotient_checked: bool,
    pub mismatch: Option<String>,
}

/// Crash-recovery safety laws checked by the min-plus interleaving search.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryLaw {
    S1StaleCapabilityFenced,
    S2EffectOutcomeBound,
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
