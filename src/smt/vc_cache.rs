//! Content-addressed BLAKE3 verification-condition (VC) cache for SMT queries.
//!
//! Keys each SMT-LIB2 verification condition by the BLAKE3 digest of
//! `(solver_name, solver_version, smt2)` and caches deterministic `Sat`/`Unsat`
//! results on disk (`IK_VC_CACHE_DIR`), never caching `Unknown`/timeout results.

use super::solve::{ModelMap, SolveResult, SolverBin, SolverReply};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const VC_CACHE_SCHEMA: &str = "ik.vc_cache.v1";
static CACHE_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

// ---------------------------------------------------------------------------
// Pure-Rust BLAKE3 (standard 256-bit XOF output, zero external dependencies)
// ---------------------------------------------------------------------------

const IV: [u32; 8] = [
    0x6A09E667, 0xBB67AE85, 0x3C6EF372, 0xA54FF53A,
    0x510E527F, 0x9B05688C, 0x1F83D9AB, 0x5BE0CD19,
];

const MSG_PERMUTATION: [usize; 16] = [2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8];

const BLOCK_LEN: usize = 64;
const CHUNK_LEN: usize = 1024;
const CHUNK_START: u32 = 1 << 0;
const CHUNK_END: u32 = 1 << 1;
const PARENT: u32 = 1 << 2;
const ROOT: u32 = 1 << 3;

#[inline]
fn g(state: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize, mx: u32, my: u32) {
    state[a] = state[a].wrapping_add(state[b]).wrapping_add(mx);
    state[d] = (state[d] ^ state[a]).rotate_right(16);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] = (state[b] ^ state[c]).rotate_right(12);
    state[a] = state[a].wrapping_add(state[b]).wrapping_add(my);
    state[d] = (state[d] ^ state[a]).rotate_right(8);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] = (state[b] ^ state[c]).rotate_right(7);
}

fn round(state: &mut [u32; 16], m: &[u32; 16]) {
    g(state, 0, 4, 8, 12, m[0], m[1]);
    g(state, 1, 5, 9, 13, m[2], m[3]);
    g(state, 2, 6, 10, 14, m[4], m[5]);
    g(state, 3, 7, 11, 15, m[6], m[7]);
    g(state, 0, 5, 10, 15, m[8], m[9]);
    g(state, 1, 6, 11, 12, m[10], m[11]);
    g(state, 2, 7, 8, 13, m[12], m[13]);
    g(state, 3, 4, 9, 14, m[14], m[15]);
}

fn permute(m: &mut [u32; 16]) {
    let mut permuted = [0u32; 16];
    for i in 0..16 {
        permuted[i] = m[MSG_PERMUTATION[i]];
    }
    *m = permuted;
}

fn compress(
    cv: &[u32; 8],
    block_words: &[u32; 16],
    counter: u64,
    block_len: u32,
    flags: u32,
) -> [u32; 16] {
    let mut state = [
        cv[0],
        cv[1],
        cv[2],
        cv[3],
        cv[4],
        cv[5],
        cv[6],
        cv[7],
        IV[0],
        IV[1],
        IV[2],
        IV[3],
        counter as u32,
        (counter >> 32) as u32,
        block_len,
        flags,
    ];
    let mut m = *block_words;
    round(&mut state, &m);
    permute(&mut m);
    round(&mut state, &m);
    permute(&mut m);
    round(&mut state, &m);
    permute(&mut m);
    round(&mut state, &m);
    permute(&mut m);
    round(&mut state, &m);
    permute(&mut m);
    round(&mut state, &m);
    permute(&mut m);
    round(&mut state, &m);

    for i in 0..8 {
        state[i] ^= state[i + 8];
        state[i + 8] ^= cv[i];
    }
    state
}

fn words_from_block(block: &[u8]) -> [u32; 16] {
    let mut words = [0u32; 16];
    for (i, chunk) in block.chunks(4).enumerate() {
        let mut buf = [0u8; 4];
        buf[..chunk.len()].copy_from_slice(chunk);
        words[i] = u32::from_le_bytes(buf);
    }
    words
}

fn first_8(out: [u32; 16]) -> [u32; 8] {
    [
        out[0], out[1], out[2], out[3], out[4], out[5], out[6], out[7],
    ]
}

#[derive(Clone, Copy)]
struct Output {
    input_cv: [u32; 8],
    block_words: [u32; 16],
    counter: u64,
    block_len: u32,
    flags: u32,
}

impl Output {
    fn chaining_value(&self) -> [u32; 8] {
        first_8(compress(
            &self.input_cv,
            &self.block_words,
            self.counter,
            self.block_len,
            self.flags,
        ))
    }

    fn root_hash(&self) -> [u8; 32] {
        let words = compress(
            &self.input_cv,
            &self.block_words,
            self.counter,
            self.block_len,
            self.flags | ROOT,
        );
        let mut out = [0u8; 32];
        for i in 0..8 {
            out[i * 4..(i + 1) * 4].copy_from_slice(&words[i].to_le_bytes());
        }
        out
    }
}

fn parent_output(left: [u32; 8], right: [u32; 8], key: [u32; 8], flags: u32) -> Output {
    let mut block_words = [0u32; 16];
    block_words[..8].copy_from_slice(&left);
    block_words[8..].copy_from_slice(&right);
    Output {
        input_cv: key,
        block_words,
        counter: 0,
        block_len: BLOCK_LEN as u32,
        flags: flags | PARENT,
    }
}

fn chunk_output(chunk: &[u8], chunk_counter: u64) -> Output {
    let mut cv = IV;
    if chunk.is_empty() {
        return Output {
            input_cv: cv,
            block_words: [0u32; 16],
            counter: chunk_counter,
            block_len: 0,
            flags: CHUNK_START | CHUNK_END,
        };
    }
    let blocks = chunk.chunks(BLOCK_LEN);
    let total_blocks = (chunk.len() + BLOCK_LEN - 1) / BLOCK_LEN;
    for (idx, block) in blocks.enumerate() {
        let mut flags = 0u32;
        if idx == 0 {
            flags |= CHUNK_START;
        }
        let words = words_from_block(block);
        if idx + 1 == total_blocks {
            flags |= CHUNK_END;
            return Output {
                input_cv: cv,
                block_words: words,
                counter: chunk_counter,
                block_len: block.len() as u32,
                flags,
            };
        }
        cv = first_8(compress(
            &cv,
            &words,
            chunk_counter,
            block.len() as u32,
            flags,
        ));
    }
    unreachable!("non-empty chunk always returns on last block")
}

/// Compute the 256-bit BLAKE3 digest of `input`.
pub fn blake3_hash(input: &[u8]) -> [u8; 32] {
    if input.len() <= CHUNK_LEN {
        return chunk_output(input, 0).root_hash();
    }

    let mut cv_stack: Vec<[u32; 8]> = Vec::new();
    let mut total_chunks = 0u64;
    let mut chunks = input.chunks(CHUNK_LEN).peekable();

    while let Some(chunk) = chunks.next() {
        let out = chunk_output(chunk, total_chunks);
        total_chunks += 1;
        if chunks.peek().is_none() {
            let mut right = out;
            while let Some(left) = cv_stack.pop() {
                right = parent_output(left, right.chaining_value(), IV, 0);
            }
            return right.root_hash();
        }
        let mut new_cv = out.chaining_value();
        let mut t = total_chunks;
        while t & 1 == 0 {
            let left = cv_stack.pop().expect("cv_stack balanced");
            new_cv = parent_output(left, new_cv, IV, 0).chaining_value();
            t >>= 1;
        }
        cv_stack.push(new_cv);
    }
    unreachable!("input > CHUNK_LEN always has >= 2 chunks")
}

/// Compute lowercase hex-encoded 256-bit BLAKE3 digest of `input`.
pub fn blake3_hex(input: &[u8]) -> String {
    let bytes = blake3_hash(input);
    let mut out = String::with_capacity(64);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

// ---------------------------------------------------------------------------
// Content-Addressed VC Cache
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
struct CachedVcEntry {
    schema: String,
    vc_blake3: String,
    solver: String,
    solver_version: String,
    reply: String,
    ints: BTreeMap<String, i64>,
    bools: BTreeMap<String, bool>,
    raw: String,
}

/// Persistent content-addressed cache for SMT verification conditions.
#[derive(Clone, Debug)]
pub struct VcCache {
    dir: PathBuf,
}

impl VcCache {
    pub fn with_dir(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// Reads `IK_VC_CACHE_DIR`. Returns `None` if unset, empty, `"0"`, or `"off"`.
    pub fn from_env() -> Option<Self> {
        let raw = std::env::var("IK_VC_CACHE_DIR").ok()?;
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed == "0" || trimmed.eq_ignore_ascii_case("off") {
            return None;
        }
        Some(Self::with_dir(PathBuf::from(trimmed)))
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Content-addressed BLAKE3 key for `(solver_name, solver_version, smt2)`.
    pub fn cache_key(bin: &SolverBin, smt2: &str) -> String {
        let mut payload = Vec::with_capacity(
            VC_CACHE_SCHEMA.len() + bin.name.len() + bin.version.len() + smt2.len() + 3,
        );
        payload.extend_from_slice(VC_CACHE_SCHEMA.as_bytes());
        payload.push(0);
        payload.extend_from_slice(bin.name.as_bytes());
        payload.push(0);
        payload.extend_from_slice(bin.version.as_bytes());
        payload.push(0);
        payload.extend_from_slice(smt2.as_bytes());
        blake3_hex(&payload)
    }

    fn entry_path(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}.json"))
    }

    /// Look up a cached `Sat`/`Unsat` result. Corrupt or mismatched entries return `None`.
    pub fn get(&self, bin: &SolverBin, smt2: &str) -> Option<SolveResult> {
        let key = Self::cache_key(bin, smt2);
        let bytes = std::fs::read(self.entry_path(&key)).ok()?;
        let entry: CachedVcEntry = serde_json::from_slice(&bytes).ok()?;
        if entry.schema != VC_CACHE_SCHEMA
            || entry.vc_blake3 != key
            || entry.solver != bin.name
            || entry.solver_version != bin.version
        {
            return None;
        }
        let reply = match entry.reply.as_str() {
            "sat" => SolverReply::Sat,
            "unsat" => SolverReply::Unsat,
            _ => return None,
        };
        Some(SolveResult {
            reply,
            model: ModelMap {
                ints: entry.ints,
                bools: entry.bools,
            },
            raw: entry.raw,
            ms: 0,
        })
    }

    /// Store a deterministic `Sat` or `Unsat` result atomically. `Unknown` is never cached.
    pub fn put(&self, bin: &SolverBin, smt2: &str, result: &SolveResult) -> Result<(), String> {
        let reply_str = match result.reply {
            SolverReply::Sat => "sat",
            SolverReply::Unsat => "unsat",
            SolverReply::Unknown(_) => return Ok(()),
        };
        std::fs::create_dir_all(&self.dir)
            .map_err(|e| format!("create vc cache dir {}: {e}", self.dir.display()))?;
        let key = Self::cache_key(bin, smt2);
        let entry = CachedVcEntry {
            schema: VC_CACHE_SCHEMA.to_string(),
            vc_blake3: key.clone(),
            solver: bin.name.clone(),
            solver_version: bin.version.clone(),
            reply: reply_str.to_string(),
            ints: result.model.ints.clone(),
            bools: result.model.bools.clone(),
            raw: result.raw.clone(),
        };
        let encoded = serde_json::to_vec(&entry)
            .map_err(|e| format!("serialize vc cache entry: {e}"))?;
        let tmp_path = self.dir.join(format!(
            ".tmp-{}-{}-{}.json",
            key,
            std::process::id(),
            CACHE_TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&tmp_path, &encoded)
            .map_err(|e| format!("write vc cache tmp {}: {e}", tmp_path.display()))?;
        let final_path = self.entry_path(&key);
        std::fs::rename(&tmp_path, &final_path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp_path);
            format!("rename vc cache entry {}: {e}", final_path.display())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blake3_matches_official_vectors() {
        // Official BLAKE3 empty-input test vector:
        assert_eq!(
            blake3_hex(b""),
            "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
        );
        // Official BLAKE3 "abc" test vector:
        assert_eq!(
            blake3_hex(b"abc"),
            "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85"
        );
        // Multi-chunk input (> 1024 bytes): 1025 bytes of 0x00..=0xfa pattern (official test vector for len=1025)
        let mut seq = vec![0u8; 1025];
        for (i, b) in seq.iter_mut().enumerate() {
            *b = (i % 251) as u8;
        }
        assert_eq!(
            blake3_hex(&seq),
            "d00278ae47eb27b34faecf67b4fe263f82d5412916c1ffd97c8cb7fb814b8444"
        );
    }

    #[test]
    fn vc_cache_hits_on_sat_unsat_and_never_caches_unknown_or_corrupt() {
        let dir = std::env::temp_dir().join(format!(
            "ik-vc-cache-test-{}-{}",
            std::process::id(),
            CACHE_TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let cache = VcCache::with_dir(&dir);
        let bin = SolverBin {
            name: "z3".into(),
            path: PathBuf::from("/usr/bin/z3"),
            version: "Z3 version 4.12.2".into(),
        };
        let smt2 = "(set-logic QF_LIA)(assert (= 1 1))(check-sat)";

        assert!(cache.get(&bin, smt2).is_none());

        let sat = SolveResult {
            reply: SolverReply::Sat,
            model: ModelMap {
                ints: BTreeMap::from([("x".to_string(), 7)]),
                bools: BTreeMap::from([("ok".to_string(), true)]),
            },
            raw: "sat\n".into(),
            ms: 12,
        };
        cache.put(&bin, smt2, &sat).expect("put sat");
        let hit = cache.get(&bin, smt2).expect("cache hit");
        assert_eq!(hit.reply, SolverReply::Sat);
        assert_eq!(hit.model.ints.get("x"), Some(&7));
        assert_eq!(hit.model.bools.get("ok"), Some(&true));

        // Different solver version must miss.
        let mut bin_v2 = bin.clone();
        bin_v2.version = "Z3 version 4.13.0".into();
        assert!(cache.get(&bin_v2, smt2).is_none());

        // Unknown results are never persisted.
        let smt2_unk = "(set-logic QF_LIA)(assert (= 2 3))(check-sat)";
        let unk = SolveResult {
            reply: SolverReply::Unknown("timeout".into()),
            model: ModelMap::default(),
            raw: "unknown\n".into(),
            ms: 5000,
        };
        cache.put(&bin, smt2_unk, &unk).expect("put unknown");
        assert!(cache.get(&bin, smt2_unk).is_none());

        // Corrupting the cache file causes a clean miss instead of trusting bad data.
        let key = VcCache::cache_key(&bin, smt2);
        let path = cache.entry_path(&key);
        let mut content = std::fs::read_to_string(&path).expect("read entry");
        content = content.replace("\"sat\"", "\"unsat\"");
        std::fs::write(&path, content.replace(&key, &"0".repeat(64))).expect("corrupt entry");
        assert!(cache.get(&bin, smt2).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
