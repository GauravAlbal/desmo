//! Zero-dependency trace recording and coverage adapter for Desmo machines.
//!
//! Provides a pure-`std` [`TraceRecorder`], [`ObservedStep`], JSON/JSONL parser and
//! serializer, and coverage verification ([`check_coverage`]) supporting
//! `--require-all-actions` and per-step `--require-all-fields`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io;

pub const TRACE_COVERAGE_SCHEMA: &str = "ik.trace_coverage.v1";

/// Minimal dependency-free JSON value for trace args, fields, and payloads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TraceValue {
    Null,
    Bool(bool),
    Int(i64),
    Number(String),
    Str(String),
    Array(Vec<TraceValue>),
    Object(BTreeMap<String, TraceValue>),
}

impl TraceValue {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_object(&self) -> Option<&BTreeMap<String, TraceValue>> {
        match self {
            Self::Object(obj) => Some(obj),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[TraceValue]> {
        match self {
            Self::Array(arr) => Some(arr),
            _ => None,
        }
    }

    pub fn to_json_string(&self) -> String {
        let mut out = String::new();
        self.write_json(&mut out);
        out
    }

    fn write_json(&self, out: &mut String) {
        match self {
            Self::Null => out.push_str("null"),
            Self::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Self::Int(n) => {
                let _ = write!(out, "{n}");
            }
            Self::Number(raw) => out.push_str(raw),
            Self::Str(s) => write_escaped_str(out, s),
            Self::Array(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    item.write_json(out);
                }
                out.push(']');
            }
            Self::Object(map) => {
                out.push('{');
                for (i, (k, v)) in map.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write_escaped_str(out, k);
                    out.push(':');
                    v.write_json(out);
                }
                out.push('}');
            }
        }
    }
}

impl From<bool> for TraceValue {
    fn from(v: bool) -> Self {
        Self::Bool(v)
    }
}

impl From<i64> for TraceValue {
    fn from(v: i64) -> Self {
        Self::Int(v)
    }
}

impl From<&str> for TraceValue {
    fn from(v: &str) -> Self {
        Self::Str(v.to_string())
    }
}

impl From<String> for TraceValue {
    fn from(v: String) -> Self {
        Self::Str(v)
    }
}

/// One observed execution step emitted by a runtime or property test.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObservedStep {
    pub command: String,
    pub args: BTreeMap<String, TraceValue>,
    pub expected_state: String,
    pub expected_committed: bool,
    pub fields: BTreeMap<String, TraceValue>,
}

impl ObservedStep {
    pub fn to_json_string(&self) -> String {
        let mut obj = BTreeMap::new();
        obj.insert(
            "args".to_string(),
            TraceValue::Object(self.args.clone()),
        );
        obj.insert(
            "command".to_string(),
            TraceValue::Str(self.command.clone()),
        );
        obj.insert(
            "expected_committed".to_string(),
            TraceValue::Bool(self.expected_committed),
        );
        obj.insert(
            "expected_state".to_string(),
            TraceValue::Str(self.expected_state.clone()),
        );
        if !self.fields.is_empty() {
            obj.insert(
                "fields".to_string(),
                TraceValue::Object(self.fields.clone()),
            );
        }
        TraceValue::Object(obj).to_json_string()
    }

    pub fn from_json_value(value: &TraceValue) -> Result<Self, String> {
        let obj = value
            .as_object()
            .ok_or_else(|| "trace step must be a JSON object".to_string())?;
        let command = obj
            .get("command")
            .and_then(TraceValue::as_str)
            .ok_or_else(|| "trace step missing string `command`".to_string())?
            .to_string();
        let expected_state = obj
            .get("expected_state")
            .and_then(TraceValue::as_str)
            .ok_or_else(|| "trace step missing string `expected_state`".to_string())?
            .to_string();
        let expected_committed = obj
            .get("expected_committed")
            .and_then(TraceValue::as_bool)
            .ok_or_else(|| "trace step missing bool `expected_committed`".to_string())?;
        let args = match obj.get("args") {
            None | Some(TraceValue::Null) => BTreeMap::new(),
            Some(TraceValue::Object(map)) => map.clone(),
            Some(_) => return Err("trace step `args` must be a JSON object".to_string()),
        };
        let fields = match obj.get("fields").or_else(|| obj.get("state_fields")) {
            None | Some(TraceValue::Null) => BTreeMap::new(),
            Some(TraceValue::Object(map)) => map.clone(),
            Some(_) => return Err("trace step `fields` must be a JSON object".to_string()),
        };
        Ok(Self {
            command,
            args,
            expected_state,
            expected_committed,
            fields,
        })
    }
}

/// In-memory recorder for observed steps that serializes to JSON / JSONL with zero deps.
#[derive(Clone, Debug, Default)]
pub struct TraceRecorder {
    steps: Vec<ObservedStep>,
}

impl TraceRecorder {
    pub fn new() -> Self {
        Self { steps: Vec::new() }
    }

    pub fn record(&mut self, step: ObservedStep) {
        self.steps.push(step);
    }

    pub fn record_step(
        &mut self,
        command: impl Into<String>,
        args: BTreeMap<String, TraceValue>,
        expected_state: impl Into<String>,
        expected_committed: bool,
        fields: BTreeMap<String, TraceValue>,
    ) {
        self.steps.push(ObservedStep {
            command: command.into(),
            args,
            expected_state: expected_state.into(),
            expected_committed,
            fields,
        });
    }

    pub fn steps(&self) -> &[ObservedStep] {
        &self.steps
    }

    pub fn to_jsonl(&self) -> String {
        let mut out = String::new();
        for step in &self.steps {
            out.push_str(&step.to_json_string());
            out.push('\n');
        }
        out
    }

    pub fn to_json_array(&self) -> String {
        let arr = TraceValue::Array(
            self.steps
                .iter()
                .map(|s| parse_json(&s.to_json_string()).expect("valid step json"))
                .collect(),
        );
        arr.to_json_string()
    }

    pub fn write_jsonl(&self, writer: &mut impl io::Write) -> io::Result<()> {
        for step in &self.steps {
            writeln!(writer, "{}", step.to_json_string())?;
        }
        Ok(())
    }

    pub fn write_json(&self, writer: &mut impl io::Write) -> io::Result<()> {
        writeln!(writer, "{}", self.to_json_array())
    }
}

/// Coverage requirements for an observed trace.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CoverageSpec {
    pub required_actions: Vec<String>,
    pub required_fields: Vec<String>,
    pub require_all_actions: bool,
    pub require_all_fields: bool,
}

/// Result of checking a trace against [`CoverageSpec`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoverageReport {
    pub schema: String,
    pub ok: bool,
    pub step_count: usize,
    pub seen_actions: BTreeSet<String>,
    pub missing_actions: Vec<String>,
    pub missing_fields_by_step: Vec<(usize, Vec<String>)>,
}

impl CoverageReport {
    pub fn to_json_string(&self) -> String {
        let mut root = BTreeMap::new();
        root.insert(
            "schema".to_string(),
            TraceValue::Str(self.schema.clone()),
        );
        root.insert("ok".to_string(), TraceValue::Bool(self.ok));
        root.insert(
            "step_count".to_string(),
            TraceValue::Int(self.step_count as i64),
        );
        root.insert(
            "seen_actions".to_string(),
            TraceValue::Array(
                self.seen_actions
                    .iter()
                    .map(|a| TraceValue::Str(a.clone()))
                    .collect(),
            ),
        );
        root.insert(
            "missing_actions".to_string(),
            TraceValue::Array(
                self.missing_actions
                    .iter()
                    .map(|a| TraceValue::Str(a.clone()))
                    .collect(),
            ),
        );
        root.insert(
            "missing_fields_by_step".to_string(),
            TraceValue::Array(
                self.missing_fields_by_step
                    .iter()
                    .map(|(step_idx, fields)| {
                        let mut entry = BTreeMap::new();
                        entry.insert("step".to_string(), TraceValue::Int(*step_idx as i64));
                        entry.insert(
                            "missing_fields".to_string(),
                            TraceValue::Array(
                                fields.iter().map(|f| TraceValue::Str(f.clone())).collect(),
                            ),
                        );
                        TraceValue::Object(entry)
                    })
                    .collect(),
            ),
        );
        TraceValue::Object(root).to_json_string()
    }
}

/// Verify action coverage (`--require-all-actions`) and per-step field coverage
/// (`--require-all-fields`) over a slice of observed steps.
pub fn check_coverage(steps: &[ObservedStep], spec: &CoverageSpec) -> CoverageReport {
    let seen_actions: BTreeSet<String> = steps.iter().map(|s| s.command.clone()).collect();

    let missing_actions = if spec.require_all_actions {
        spec.required_actions
            .iter()
            .filter(|a| !seen_actions.contains(a.as_str()))
            .cloned()
            .collect()
    } else {
        Vec::new()
    };

    let mut missing_fields_by_step = Vec::new();
    if spec.require_all_fields && !spec.required_fields.is_empty() {
        for (idx, step) in steps.iter().enumerate() {
            let missing: Vec<String> = spec
                .required_fields
                .iter()
                .filter(|f| !step.fields.contains_key(f.as_str()))
                .cloned()
                .collect();
            if !missing.is_empty() {
                missing_fields_by_step.push((idx, missing));
            }
        }
    }

    let ok = missing_actions.is_empty() && missing_fields_by_step.is_empty();
    CoverageReport {
        schema: TRACE_COVERAGE_SCHEMA.to_string(),
        ok,
        step_count: steps.len(),
        seen_actions,
        missing_actions,
        missing_fields_by_step,
    }
}

/// Parse observed steps from either JSON (`[...]` or `{"steps": [...]}`) or JSONL.
pub fn parse_trace(input: &str) -> Result<Vec<ObservedStep>, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    if trimmed.starts_with('[') {
        let val = parse_json(trimmed)?;
        let items = val
            .as_array()
            .ok_or_else(|| "expected JSON array of trace steps".to_string())?;
        return items.iter().map(ObservedStep::from_json_value).collect();
    }
    if trimmed.starts_with('{') && !trimmed.contains('\n') {
        let val = parse_json(trimmed)?;
        if let Some(steps_val) = val.as_object().and_then(|o| o.get("steps")) {
            let items = steps_val
                .as_array()
                .ok_or_else(|| "`steps` field must be a JSON array".to_string())?;
            return items.iter().map(ObservedStep::from_json_value).collect();
        }
        return Ok(vec![ObservedStep::from_json_value(&val)?]);
    }
    if trimmed.starts_with('{') {
        // Could be a multi-line JSON object `{"steps": [...]}` or JSONL.
        if let Ok(val) = parse_json(trimmed) {
            if let Some(steps_val) = val.as_object().and_then(|o| o.get("steps")) {
                let items = steps_val
                    .as_array()
                    .ok_or_else(|| "`steps` field must be a JSON array".to_string())?;
                return items.iter().map(ObservedStep::from_json_value).collect();
            }
            return Ok(vec![ObservedStep::from_json_value(&val)?]);
        }
    }
    let mut steps = Vec::new();
    for (line_idx, line) in trimmed.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let val = parse_json(line)
            .map_err(|e| format!("line {}: {e}", line_idx + 1))?;
        let step = ObservedStep::from_json_value(&val)
            .map_err(|e| format!("line {}: {e}", line_idx + 1))?;
        steps.push(step);
    }
    Ok(steps)
}

fn write_escaped_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Parse a JSON document into [`TraceValue`] with zero external dependencies.
pub fn parse_json(input: &str) -> Result<TraceValue, String> {
    let mut parser = JsonParser {
        bytes: input.as_bytes(),
        pos: 0,
    };
    let val = parser.parse_value()?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err(format!("trailing bytes at offset {}", parser.pos));
    }
    Ok(val)
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self) -> Result<TraceValue, String> {
        match self.peek() {
            Some(b'n') => self.parse_null(),
            Some(b't') | Some(b'f') => self.parse_bool(),
            Some(b'"') => Ok(TraceValue::Str(self.parse_string()?)),
            Some(b'[') => self.parse_array(),
            Some(b'{') => self.parse_object(),
            Some(b'-') | Some(b'0'..=b'9') => self.parse_number(),
            Some(b) => Err(format!("unexpected byte '{}' at offset {}", b as char, self.pos)),
            None => Err("unexpected end of JSON input".to_string()),
        }
    }

    fn parse_null(&mut self) -> Result<TraceValue, String> {
        if self.bytes[self.pos..].starts_with(b"null") {
            self.pos += 4;
            Ok(TraceValue::Null)
        } else {
            Err(format!("invalid literal at offset {}", self.pos))
        }
    }

    fn parse_bool(&mut self) -> Result<TraceValue, String> {
        if self.bytes[self.pos..].starts_with(b"true") {
            self.pos += 4;
            Ok(TraceValue::Bool(true))
        } else if self.bytes[self.pos..].starts_with(b"false") {
            self.pos += 5;
            Ok(TraceValue::Bool(false))
        } else {
            Err(format!("invalid boolean at offset {}", self.pos))
        }
    }

    fn parse_number(&mut self) -> Result<TraceValue, String> {
        let start = self.pos;
        if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        let mut is_float = false;
        let digits_start = self.pos;
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            self.pos += 1;
        }
        if self.pos == digits_start {
            return Err(format!("invalid number at offset {start}"));
        }
        if self.bytes.get(self.pos) == Some(&b'.') {
            is_float = true;
            self.pos += 1;
            let frac_start = self.pos;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
            if self.pos == frac_start {
                return Err(format!("invalid fraction at offset {start}"));
            }
        }
        if matches!(self.bytes.get(self.pos), Some(b'e' | b'E')) {
            is_float = true;
            self.pos += 1;
            if matches!(self.bytes.get(self.pos), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let exp_start = self.pos;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
            if self.pos == exp_start {
                return Err(format!("invalid exponent at offset {start}"));
            }
        }
        let raw = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "invalid utf-8 in number".to_string())?;
        if !is_float {
            if let Ok(n) = raw.parse::<i64>() {
                return Ok(TraceValue::Int(n));
            }
        }
        Ok(TraceValue::Number(raw.to_string()))
    }

    fn parse_string(&mut self) -> Result<String, String> {
        if self.bytes.get(self.pos) != Some(&b'"') {
            return Err(format!("expected '\"' at offset {}", self.pos));
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = self
                    .bytes
                    .get(self.pos)
                    .copied()
                    .ok_or_else(|| "unterminated escape".to_string())?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'b' => out.push('\x08'),
                    b'f' => out.push('\x0c'),
                    b'u' => {
                        if self.pos + 4 > self.bytes.len() {
                            return Err("truncated \\u escape".to_string());
                        }
                        let hex = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
                            .map_err(|_| "invalid \\u escape".to_string())?;
                        let code = u32::from_str_radix(hex, 16)
                            .map_err(|_| format!("invalid \\u hex `{hex}`"))?;
                        self.pos += 4;
                        let ch = char::from_u32(code)
                            .ok_or_else(|| format!("invalid unicode scalar U+{code:04X}"))?;
                        out.push(ch);
                    }
                    other => return Err(format!("unknown escape \\{}", other as char)),
                }
            } else {
                let s = std::str::from_utf8(&self.bytes[self.pos..])
                    .map_err(|_| "invalid utf-8 in string".to_string())?;
                let ch = s.chars().next().ok_or_else(|| "eof in string".to_string())?;
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err("unterminated string literal".to_string())
    }

    fn parse_array(&mut self) -> Result<TraceValue, String> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(TraceValue::Array(items));
        }
        loop {
            items.push(self.parse_value()?);
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(TraceValue::Array(items));
                }
                _ => return Err(format!("expected ',' or ']' at offset {}", self.pos)),
            }
        }
    }

    fn parse_object(&mut self) -> Result<TraceValue, String> {
        self.pos += 1; // '{'
        let mut map = BTreeMap::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(TraceValue::Object(map));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            if self.peek() != Some(b':') {
                return Err(format!("expected ':' at offset {}", self.pos));
            }
            self.pos += 1;
            let val = self.parse_value()?;
            map.insert(key, val);
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(TraceValue::Object(map));
                }
                _ => return Err(format!("expected ',' or '}}' at offset {}", self.pos)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recorder_roundtrips_jsonl_and_json_array() {
        let mut rec = TraceRecorder::new();
        let mut args = BTreeMap::new();
        args.insert("amount".to_string(), TraceValue::Int(42));
        let mut fields = BTreeMap::new();
        fields.insert("balance".to_string(), TraceValue::Int(42));
        fields.insert("locked".to_string(), TraceValue::Bool(false));

        rec.record_step("deposit", args, "active", true, fields);

        let jsonl = rec.to_jsonl();
        let parsed_jsonl = parse_trace(&jsonl).expect("parse jsonl");
        assert_eq!(parsed_jsonl, rec.steps());

        let arr = rec.to_json_array();
        let parsed_arr = parse_trace(&arr).expect("parse array");
        assert_eq!(parsed_arr, rec.steps());
    }

    #[test]
    fn coverage_enforces_require_all_actions_and_per_step_fields() {
        let mut rec = TraceRecorder::new();
        let mut fields_full = BTreeMap::new();
        fields_full.insert("balance".to_string(), TraceValue::Int(10));
        fields_full.insert("locked".to_string(), TraceValue::Bool(false));

        rec.record_step("deposit", BTreeMap::new(), "active", true, fields_full.clone());

        let mut fields_partial = BTreeMap::new();
        fields_partial.insert("balance".to_string(), TraceValue::Int(5));
        rec.record_step("withdraw", BTreeMap::new(), "active", true, fields_partial);

        let spec = CoverageSpec {
            required_actions: vec![
                "deposit".to_string(),
                "withdraw".to_string(),
                "close".to_string(),
            ],
            required_fields: vec!["balance".to_string(), "locked".to_string()],
            require_all_actions: true,
            require_all_fields: true,
        };

        let report = check_coverage(rec.steps(), &spec);
        assert!(!report.ok);
        assert_eq!(report.missing_actions, vec!["close".to_string()]);
        assert_eq!(
            report.missing_fields_by_step,
            vec![(1, vec!["locked".to_string()])]
        );

        let mut fields_close = BTreeMap::new();
        fields_close.insert("balance".to_string(), TraceValue::Int(0));
        fields_close.insert("locked".to_string(), TraceValue::Bool(true));
        rec.record_step("close", BTreeMap::new(), "closed", true, fields_close);

        // Fix step 1's missing field in a fresh recorder to verify pass case.
        let mut rec_ok = TraceRecorder::new();
        rec_ok.record_step("deposit", BTreeMap::new(), "active", true, fields_full.clone());
        rec_ok.record_step("withdraw", BTreeMap::new(), "active", true, fields_full.clone());
        rec_ok.record_step("close", BTreeMap::new(), "closed", true, fields_full);
        let ok_report = check_coverage(rec_ok.steps(), &spec);
        assert!(ok_report.ok);
        assert!(ok_report.missing_actions.is_empty());
        assert!(ok_report.missing_fields_by_step.is_empty());
    }
}
