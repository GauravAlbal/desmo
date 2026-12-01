//! Authenticated checkpoint commitments for bounded journal verification.
//!
//! The kernel owns the commitment format and verification protocol, while a
//! caller supplies the externally provisioned witness implementation. The
//! witness is deliberately a trait: key storage and signature policy belong to
//! the authority deployment, never to the mutable WorkGraph database.

use crate::canonical::{canonical_json, sha256_hex};
use crate::diagnostic::{Diagnostic, DiagnosticCode};
use crate::effect::EffectStatus;
use crate::identity::MachineIdentity;
use crate::runtime::{JournalEvent, Receipt};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const CHECKPOINT_SCHEMA_VERSION: u64 = 1;
pub const CHECKPOINT_COMMITMENT_VERSION: u64 = 1;
pub const MAX_CHECKPOINT_SUFFIX_EVENTS: u64 = 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MmrState {
    pub version: u64,
    pub leaf_count: u64,
    pub peaks: Vec<Option<String>>,
    pub root: String,
}

impl MmrState {
    pub fn empty() -> Self {
        Self {
            version: CHECKPOINT_COMMITMENT_VERSION,
            leaf_count: 0,
            peaks: Vec::new(),
            root: mmr_root(&[]),
        }
    }

    pub fn validate(&self) -> Result<(), Diagnostic> {
        if self.version != CHECKPOINT_COMMITMENT_VERSION {
            return Err(checkpoint_error(
                "checkpoint.mmr.version",
                "unsupported MMR commitment version",
            ));
        }
        let expected_peak_count = if self.leaf_count == 0 {
            0
        } else {
            (u64::BITS - self.leaf_count.leading_zeros()) as usize
        };
        if self.peaks.len() != expected_peak_count
            || self
                .peaks
                .iter()
                .enumerate()
                .any(|(height, peak)| peak.is_some() != ((self.leaf_count >> height) & 1 == 1))
        {
            return Err(checkpoint_error(
                "checkpoint.mmr.peaks",
                "MMR peaks do not match the committed leaf count",
            ));
        }
        if !is_sha256_hex(&self.root)
            || self.peaks.iter().flatten().any(|peak| !is_sha256_hex(peak))
        {
            return Err(checkpoint_error(
                "checkpoint.mmr.digest",
                "MMR peaks and root must be canonical SHA-256 digests",
            ));
        }
        if self.root != mmr_root(&self.peaks) {
            return Err(checkpoint_error(
                "checkpoint.mmr.root",
                "MMR root does not match its peaks",
            ));
        }
        Ok(())
    }

    pub fn append(&self, leaf: &str) -> Result<Self, Diagnostic> {
        self.validate()?;
        let mut peaks = self.peaks.clone();
        let mut node = leaf.to_string();
        let mut height = 0usize;
        loop {
            if peaks.len() <= height {
                peaks.resize(height + 1, None);
            }
            match peaks[height].take() {
                Some(left) => {
                    node = mmr_parent(&left, &node);
                    height += 1;
                }
                None => {
                    peaks[height] = Some(node);
                    break;
                }
            }
        }
        let leaf_count = self
            .leaf_count
            .checked_add(1)
            .ok_or_else(|| checkpoint_error("checkpoint.mmr.count", "MMR leaf count overflow"))?;
        Ok(Self {
            version: self.version,
            leaf_count,
            root: mmr_root(&peaks),
            peaks,
        })
    }

    pub fn append_many<'a, I>(&self, leaves: I) -> Result<Self, Diagnostic>
    where
        I: IntoIterator<Item = &'a str>,
    {
        leaves
            .into_iter()
            .try_fold(self.clone(), |state, leaf| state.append(leaf))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointCommitment {
    pub journal: MmrState,
    pub receipts: MmrState,
    pub pairs: MmrState,
}

impl CheckpointCommitment {
    pub fn validate(&self) -> Result<(), Diagnostic> {
        self.journal.validate()?;
        self.receipts.validate()?;
        self.pairs.validate()?;
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointEnvelope {
    pub schema_version: u64,
    pub commitment_version: u64,
    pub store_id: String,
    pub aggregate_id: String,
    pub machine: MachineIdentity,
    pub sequence: u64,
    pub generation: u64,
    pub terminal: bool,
    pub nonce: String,
    pub effect: EffectStatus,
    pub state: Value,
    pub state_digest: String,
    pub last_event_hash: String,
    pub commitment: CheckpointCommitment,
    pub witness_key_id: String,
    pub witness_key_epoch: u64,
    pub witness_sequence: u64,
    pub signature: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitmentTip {
    pub store_id: String,
    pub aggregate_id: String,
    pub sequence: u64,
    pub generation: u64,
    pub last_event_hash: String,
    pub commitment: CheckpointCommitment,
}

pub trait CheckpointWitness {
    fn verify(&self, checkpoint: &CheckpointEnvelope) -> Result<(), Diagnostic>;
}

pub fn canonical_unsigned_checkpoint(checkpoint: &CheckpointEnvelope) -> String {
    let mut value = serde_json::to_value(checkpoint).expect("checkpoint is serializable");
    if let Value::Object(object) = &mut value {
        object.insert("signature".to_string(), Value::String(String::new()));
    }
    canonical_json(&value)
}

pub fn journal_leaf(event: &JournalEvent) -> String {
    commitment_leaf("ik.checkpoint.journal.v1", event)
}

pub fn receipt_leaf(receipt: &Receipt) -> String {
    commitment_leaf("ik.checkpoint.receipt.v1", receipt)
}

pub fn pair_leaf(event: &JournalEvent, receipt: &Receipt) -> String {
    let event_json = canonical_json(event);
    let receipt_json = canonical_json(receipt);
    let input = format!(
        "ik.checkpoint.pair.v1\0{}:{}\0{}:{}",
        event_json.len(),
        event_json,
        receipt_json.len(),
        receipt_json
    );
    sha256_hex(input.as_bytes())
}

pub fn commitment_for<'a, I>(events: I) -> Result<CheckpointCommitment, Diagnostic>
where
    I: IntoIterator<Item = (&'a JournalEvent, &'a Receipt)>,
{
    let mut commitment = CheckpointCommitment {
        journal: MmrState::empty(),
        receipts: MmrState::empty(),
        pairs: MmrState::empty(),
    };
    for (event, receipt) in events {
        commitment.journal = commitment.journal.append(&journal_leaf(event))?;
        commitment.receipts = commitment.receipts.append(&receipt_leaf(receipt))?;
        commitment.pairs = commitment.pairs.append(&pair_leaf(event, receipt))?;
    }
    Ok(commitment)
}

pub fn checkpoint_error(rule: &'static str, message: impl Into<String>) -> Diagnostic {
    Diagnostic::new(DiagnosticCode::IkReplayMismatch, Some(rule), message.into())
}

fn commitment_leaf<T: Serialize>(domain: &str, value: &T) -> String {
    let encoded = canonical_json(value);
    let input = format!("{domain}\0{}:{}", encoded.len(), encoded);
    sha256_hex(input.as_bytes())
}

fn mmr_parent(left: &str, right: &str) -> String {
    sha256_hex(format!("ik.checkpoint.mmr.parent.v1\0{left}\0{right}").as_bytes())
}

fn mmr_root(peaks: &[Option<String>]) -> String {
    let mut root: Option<String> = None;
    for peak in peaks.iter().rev().flatten() {
        root = Some(match root {
            None => peak.clone(),
            Some(right) => {
                sha256_hex(format!("ik.checkpoint.mmr.bag.v1\0{peak}\0{right}").as_bytes())
            }
        });
    }
    root.unwrap_or_else(|| sha256_hex(b"ik.checkpoint.mmr.empty.v1"))
}
fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}
