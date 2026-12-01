#[path = "common/mod.rs"]
mod common;

use common::*;
use ik::checkpoint::{
    commitment_for, CheckpointEnvelope, CheckpointWitness, CommitmentTip, MmrState,
};
use ik::diagnostic::Diagnostic;
use ik::effect::EffectStatus;
use ik::identity::{AggregateId, MachineIdentity};
use ik::machine::{ApplyOutcome, Decision, DomainEvent, Machine};
use ik::protocol::TransactionStep;
use ik::runtime::{JournalEvent, Receipt};
use ik::store::{CommandRequest, Store, TransactionRequest};
use serde_json::{json, Value};
use std::path::Path;

struct AcceptWitness;

impl CheckpointWitness for AcceptWitness {
    fn verify(&self, _checkpoint: &CheckpointEnvelope) -> Result<(), Diagnostic> {
        Ok(())
    }
}

struct NoApplyMachine {
    identity: MachineIdentity,
}

impl Machine for NoApplyMachine {
    fn identity(&self) -> &MachineIdentity {
        &self.identity
    }

    fn initial_state(&self) -> Value {
        panic!("exact-tip checkpoint verification must not request initial state")
    }

    fn decide(
        &self,
        _state: &Value,
        _observation: Option<&Value>,
        _effect: &EffectStatus,
        _command: &Value,
    ) -> Result<Decision, Diagnostic> {
        panic!("exact-tip checkpoint verification must not decide")
    }

    fn apply(&self, _state: &Value, _event: &DomainEvent) -> Result<ApplyOutcome, Diagnostic> {
        panic!("exact-tip checkpoint verification must not replay the prefix")
    }
}

struct RejectEventMachine {
    inner: Box<dyn Machine>,
    forbidden: DomainEvent,
}

impl Machine for RejectEventMachine {
    fn identity(&self) -> &MachineIdentity {
        self.inner.identity()
    }

    fn initial_state(&self) -> Value {
        self.inner.initial_state()
    }

    fn decide(
        &self,
        state: &Value,
        observation: Option<&Value>,
        effect: &EffectStatus,
        command: &Value,
    ) -> Result<Decision, Diagnostic> {
        self.inner.decide(state, observation, effect, command)
    }

    fn apply(&self, state: &Value, event: &DomainEvent) -> Result<ApplyOutcome, Diagnostic> {
        if event == &self.forbidden {
            panic!("checkpoint verifier replayed an event before its boundary");
        }
        self.inner.apply(state, event)
    }
}

fn read_pairs(path: &Path, aggregate_id: &AggregateId) -> Vec<(JournalEvent, Receipt)> {
    let conn = rusqlite::Connection::open(path).expect("open store database");
    let mut events_stmt = conn
        .prepare("SELECT event_json FROM journal WHERE aggregate_id = ?1 ORDER BY sequence")
        .expect("prepare events");
    let events = events_stmt
        .query_map([&aggregate_id.0], |row| {
            let json: String = row.get(0)?;
            Ok(serde_json::from_str::<JournalEvent>(&json).expect("decode event"))
        })
        .expect("query events")
        .collect::<Result<Vec<_>, _>>()
        .expect("read events");
    let mut receipts_stmt = conn
        .prepare("SELECT receipt_json FROM receipts WHERE aggregate_id = ?1 ORDER BY sequence")
        .expect("prepare receipts");
    let receipts = receipts_stmt
        .query_map([&aggregate_id.0], |row| {
            let json: String = row.get(0)?;
            Ok(serde_json::from_str::<Receipt>(&json).expect("decode receipt"))
        })
        .expect("query receipts")
        .collect::<Result<Vec<_>, _>>()
        .expect("read receipts");
    assert_eq!(events.len(), receipts.len());
    events.into_iter().zip(receipts).collect()
}

fn build_checkpoint(
    store: &mut Store,
    path: &Path,
    aggregate_id: &AggregateId,
    machine: &dyn Machine,
) -> (CheckpointEnvelope, CommitmentTip) {
    let projection = store.show(aggregate_id).expect("show projection");
    let pairs = read_pairs(path, aggregate_id);
    let commitment =
        commitment_for(pairs.iter().map(|(event, receipt)| (event, receipt))).expect("commitment");
    let checkpoint = CheckpointEnvelope {
        schema_version: ik::checkpoint::CHECKPOINT_SCHEMA_VERSION,
        commitment_version: ik::checkpoint::CHECKPOINT_COMMITMENT_VERSION,
        store_id: store.store_id().0.clone(),
        aggregate_id: aggregate_id.0.clone(),
        machine: machine.identity().clone(),
        sequence: projection.sequence,
        generation: projection.generation,
        terminal: projection.terminal,
        nonce: projection.capability.nonce.clone(),
        effect: projection.effect.clone(),
        state: projection.state.clone(),
        state_digest: ik::canonical::digest_json(&projection.state),
        last_event_hash: projection.last_event_hash.clone(),
        commitment: commitment.clone(),
        witness_key_id: "test".into(),
        witness_key_epoch: 1,
        witness_sequence: projection.sequence + 1,
        signature: "test".into(),
    };
    let tip = CommitmentTip {
        store_id: store.store_id().0.clone(),
        aggregate_id: aggregate_id.0.clone(),
        sequence: projection.sequence,
        generation: projection.generation,
        last_event_hash: projection.last_event_hash,
        commitment,
    };
    (checkpoint, tip)
}

fn setup(dir: &tempfile::TempDir) -> (Store, AggregateId, Box<dyn Machine>) {
    let machine = Box::new(load_machine("verification_attempt"));
    let identity = machine.identity().clone();
    let mut store = Store::create(&dir.path().join("s.db")).expect("create store");
    let aggregate_id = AggregateId("agg-checkpoint".into());
    store
        .create_aggregate(machine.as_ref(), &aggregate_id, &identity)
        .expect("create aggregate");
    (store, aggregate_id, machine)
}

#[test]
fn exact_tip_checkpoint_skips_prefix_replay() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("s.db");
    let (mut store, aggregate_id, machine) = setup(&dir);
    let (checkpoint, tip) = build_checkpoint(&mut store, &path, &aggregate_id, machine.as_ref());
    let no_apply = NoApplyMachine {
        identity: machine.identity().clone(),
    };
    let result = store
        .verify_from_checkpoint(&no_apply, &aggregate_id, &checkpoint, &AcceptWitness)
        .expect("exact checkpoint verifies");
    assert_eq!(
        store
            .commitment_tip(&aggregate_id)
            .expect("persisted commitment tip"),
        tip
    );
    assert!(result.verified);
}

#[test]
fn bounded_suffix_replays_only_after_checkpoint_boundary() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("s.db");
    let (mut store, aggregate_id, machine) = setup(&dir);
    let capability = store.show(&aggregate_id).expect("show").capability;
    store
        .command(
            machine.as_ref(),
            &CommandRequest {
                aggregate_id: aggregate_id.clone(),
                machine: machine.identity().clone(),
                capability,
                command: json!({"name": "start"}),
                observation: None,
            },
        )
        .expect("append checkpoint-boundary event");
    let forbidden = read_pairs(&path, &aggregate_id)[1].0.clone();
    let forbidden = DomainEvent::new(
        forbidden.event_type,
        forbidden.event_version,
        forbidden.payload,
    );
    let (checkpoint, _) = build_checkpoint(&mut store, &path, &aggregate_id, machine.as_ref());
    let capability = store.show(&aggregate_id).expect("show").capability;
    store
        .command(
            machine.as_ref(),
            &CommandRequest {
                aggregate_id: aggregate_id.clone(),
                machine: machine.identity().clone(),
                capability,
                command: json!({"name": "submit", "args": {
                    "artifact_digest": "a1",
                    "baseline_digest": "b1"
                }}),
                observation: None,
            },
        )
        .expect("append suffix event");
    let (_, tip) = build_checkpoint(&mut store, &path, &aggregate_id, machine.as_ref());
    let guarded = RejectEventMachine {
        inner: machine,
        forbidden,
    };
    let result = store
        .verify_from_checkpoint(&guarded, &aggregate_id, &checkpoint, &AcceptWitness)
        .expect("suffix checkpoint verifies");
    assert_eq!(
        store
            .commitment_tip(&aggregate_id)
            .expect("persisted commitment tip"),
        tip
    );
    assert!(result.verified);
}

#[test]
fn transaction_updates_checkpoint_commitment_tip_atomically() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("s.db");
    let (mut store, aggregate_id, machine) = setup(&dir);
    let (checkpoint, _) = build_checkpoint(&mut store, &path, &aggregate_id, machine.as_ref());
    let capability = store.show(&aggregate_id).expect("show").capability;
    let results = store
        .transaction(
            machine.as_ref(),
            &TransactionRequest {
                aggregate_id: aggregate_id.clone(),
                machine: machine.identity().clone(),
                capability,
                steps: vec![
                    TransactionStep {
                        command: json!({"name": "start"}),
                        observation: None,
                    },
                    TransactionStep {
                        command: json!({"name": "submit", "args": {
                            "artifact_digest": "a2",
                            "baseline_digest": "b2"
                        }}),
                        observation: None,
                    },
                ],
            },
        )
        .expect("transaction commits");
    assert_eq!(results.len(), 2);
    let (_, expected_tip) = build_checkpoint(&mut store, &path, &aggregate_id, machine.as_ref());
    assert_eq!(
        store
            .commitment_tip(&aggregate_id)
            .expect("transaction commitment tip"),
        expected_tip
    );
    let result = store
        .verify_from_checkpoint(machine.as_ref(), &aggregate_id, &checkpoint, &AcceptWitness)
        .expect("checkpoint verifies across multi-step transaction suffix");
    assert!(result.verified);
}

#[test]
fn invalid_witness_never_enables_checkpoint_verification() {
    struct RejectWitness;
    impl CheckpointWitness for RejectWitness {
        fn verify(&self, _checkpoint: &CheckpointEnvelope) -> Result<(), Diagnostic> {
            Err(Diagnostic::new(
                ik::diagnostic::DiagnosticCode::IkReplayMismatch,
                Some("checkpoint.witness"),
                "test witness rejected",
            ))
        }
    }
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("s.db");
    let (mut store, aggregate_id, machine) = setup(&dir);
    let (checkpoint, _tip) = build_checkpoint(&mut store, &path, &aggregate_id, machine.as_ref());
    let error = store
        .verify_from_checkpoint(machine.as_ref(), &aggregate_id, &checkpoint, &RejectWitness)
        .expect_err("rejected witness must fail closed");
    assert_eq!(error.rule.as_deref(), Some("checkpoint.witness"));
}

#[test]
fn mmr_append_preserves_order_and_peak_carries() {
    let empty = MmrState::empty();
    let a = "a".repeat(64);
    let b = "b".repeat(64);
    let first = empty.append(&a).expect("first leaf");
    let second = first.append(&b).expect("second leaf");
    let reordered = empty
        .append(&b)
        .expect("first reordered leaf")
        .append(&a)
        .expect("second reordered leaf");

    assert_eq!(second.leaf_count, 2);
    assert_eq!(second.peaks.iter().flatten().count(), 1);
    assert_ne!(second.root, empty.root);
    assert_ne!(second.root, reordered.root);
}

#[test]
fn malformed_checkpoint_commitment_fails_closed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("s.db");
    let (mut store, aggregate_id, machine) = setup(&dir);
    let (mut checkpoint, _tip) =
        build_checkpoint(&mut store, &path, &aggregate_id, machine.as_ref());
    checkpoint.commitment.journal.root = "f".repeat(64);

    let error = store
        .verify_from_checkpoint(machine.as_ref(), &aggregate_id, &checkpoint, &AcceptWitness)
        .expect_err("malformed commitment must fail closed");
    assert_eq!(error.rule.as_deref(), Some("checkpoint.mmr.root"));
}
