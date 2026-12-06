//! Streaming comparison for the bounded Soldier range gameplay trace profile.
//! Only validated semantic field values are retained for optional local diagnostics.

#![forbid(unsafe_code)]

mod reader;
mod schema;
mod state;

use std::fmt;
use std::io::BufRead;

use reader::Stream;
use schema::HEADER;
use serde_json::Value;

type Invalid<T> = Result<T, &'static str>;

#[derive(Debug, PartialEq)]
pub struct Difference {
    pub tick: u32,
    pub phase: &'static str,
    pub entity: Option<String>,
    pub field: String,
    pub expected: Option<Value>,
    pub actual: Option<Value>,
}

#[derive(Debug)]
pub struct TraceError {
    side: &'static str,
    line: u32,
    reason: &'static str,
}

impl fmt::Display for TraceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} line {}: {}", self.side, self.line, self.reason)
    }
}

impl std::error::Error for TraceError {}

fn require(ok: bool, reason: &'static str) -> Invalid<()> {
    if ok { Ok(()) } else { Err(reason) }
}

#[derive(Debug)]
struct Field {
    entity: String,
    name: &'static str,
    value: Value,
}

type EffectGroups = Vec<Vec<Vec<Value>>>;

struct Frame {
    tick: u32,
    fields: Vec<Field>,
    effects: EffectGroups,
}

fn difference(
    tick: u32,
    phase: &'static str,
    entity: Option<&str>,
    field: String,
    expected: Option<&Value>,
    actual: Option<&Value>,
) -> Difference {
    Difference {
        tick,
        phase,
        entity: entity.map(str::to_owned),
        field,
        expected: expected.cloned(),
        actual: actual.cloned(),
    }
}

fn effects_difference(tick: u32, left: &EffectGroups, right: &EffectGroups) -> Option<Difference> {
    for group in 0..left.len().max(right.len()) {
        let a = left.get(group).map(Vec::as_slice).unwrap_or_default();
        let b = right.get(group).map(Vec::as_slice).unwrap_or_default();
        for event in 0..a.len().max(b.len()) {
            let x = a.get(event);
            let y = b.get(event);
            let entity = x.or(y).and_then(|e| e[2].as_str());
            for (index, name) in ["recipient", "kind", "entity", "value"]
                .into_iter()
                .enumerate()
            {
                let expected = x.map(|e| &e[index]);
                let actual = y.map(|e| &e[index]);
                if expected != actual {
                    return Some(difference(
                        tick,
                        "effects",
                        entity,
                        format!("groups[{group}][{event}].{name}"),
                        expected,
                        actual,
                    ));
                }
            }
        }
    }
    None
}

fn first_difference(left: &Frame, right: &Frame) -> Option<Difference> {
    let accepted = |f: &Field| f.name == "accepted_frame";
    if let (Some(a), Some(b)) = (
        left.fields.iter().find(|f| accepted(f)),
        right.fields.iter().find(|f| accepted(f)),
    ) {
        if a.entity == b.entity && a.value != b.value {
            return Some(difference(
                left.tick,
                "acceptance",
                Some(&a.entity),
                a.name.to_owned(),
                Some(&a.value),
                Some(&b.value),
            ));
        }
    }
    // A changed slot identity is sorted before all of the optional fields it controls.
    for (a, b) in left.fields.iter().zip(&right.fields) {
        if a.value != b.value {
            return Some(difference(
                left.tick,
                "state",
                Some(&a.entity),
                a.name.to_owned(),
                Some(&a.value),
                Some(&b.value),
            ));
        }
    }
    effects_difference(left.tick, &left.effects, &right.effects)
}

#[derive(Debug)]
pub enum Comparison {
    Match,
    Mismatch(Difference),
    Incompatible(Vec<String>),
}

fn incompatible_fields(left: &Value, right: &Value) -> Vec<String> {
    let mut fields: Vec<_> = HEADER
        .iter()
        .copied()
        .filter(|key| {
            !["role", "source_rev", "adapter_rev", "toolchain"].contains(key)
                && left[*key] != right[*key]
        })
        .map(str::to_owned)
        .collect();
    match (left["setup"].as_object(), right["setup"].as_object()) {
        (Some(a), Some(b)) => {
            let keys: std::collections::BTreeSet<_> = a.keys().chain(b.keys()).collect();
            for key in keys {
                if a.get(key) != b.get(key) {
                    fields.push(format!("setup.{key}"));
                }
            }
        }
        _ if left["setup"] != right["setup"] => fields.push("setup".into()),
        _ => (),
    }
    fields
}

/// Observations from a fully validated pair with different RNG setup.
#[derive(Debug)]
pub struct RngSetupDiagnostic {
    pub compared_ticks: u32,
    pub first_observed_difference: Option<Difference>,
}

const RNG_SETUP_FIELDS: &[&str] = &[
    "setup.host_initial_seed",
    "setup.host_random_model",
    "setup.player_vm_initial_seed",
    "setup.player_vm_random_model",
];

/// Validate both complete traces (including all checksums) before exposing the first semantic difference.
pub fn compare_bound<R: BufRead, S: BufRead>(
    reference: R,
    candidate: S,
) -> Result<Comparison, TraceError> {
    compare_traces(reference, candidate, false).map(|(comparison, _)| comparison)
}

/// Also inspect recorded ticks when the only incompatibilities are RNG setup fields.
/// The compatibility result follows the same rules as `compare_bound`.
pub fn compare_with_rng_setup_diagnostic<R: BufRead, S: BufRead>(
    reference: R,
    candidate: S,
) -> Result<(Comparison, Option<RngSetupDiagnostic>), TraceError> {
    compare_traces(reference, candidate, true)
}

fn compare_traces<R: BufRead, S: BufRead>(
    reference: R,
    candidate: S,
    diagnose_rng_setup: bool,
) -> Result<(Comparison, Option<RngSetupDiagnostic>), TraceError> {
    let mut left = Stream::new(reference, "reference")?;
    let mut right = Stream::new(candidate, "candidate")?;
    let differences = incompatible_fields(&left.header, &right.header);
    let scan_together = differences.is_empty()
        || (diagnose_rng_setup
            && differences
                .iter()
                .all(|field| RNG_SETUP_FIELDS.contains(&field.as_str())));
    if !scan_together {
        while left.next()?.is_some() {}
        while right.next()?.is_some() {}
        return Ok((Comparison::Incompatible(differences), None));
    }
    let mut first_observed_difference = None;
    let mut compared_ticks = 0;
    loop {
        match (left.next()?, right.next()?) {
            (Some(a), Some(b)) => {
                compared_ticks += 1;
                if first_observed_difference.is_none() {
                    first_observed_difference = first_difference(&a, &b);
                }
            }
            (None, None) => break,
            _ => {
                return Err(TraceError {
                    side: "comparison",
                    line: left.line,
                    reason: "different tick counts",
                });
            }
        }
    }
    if differences.is_empty() {
        let result = first_observed_difference.map_or(Comparison::Match, Comparison::Mismatch);
        Ok((result, None))
    } else {
        Ok((
            Comparison::Incompatible(differences),
            Some(RngSetupDiagnostic {
                compared_ticks,
                first_observed_difference,
            }),
        ))
    }
}

/// Compare traces for callers that treat any incompatible setup as an error.
pub fn compare<R: BufRead, S: BufRead>(
    reference: R,
    candidate: S,
) -> Result<Option<Difference>, TraceError> {
    match compare_bound(reference, candidate)? {
        Comparison::Match => Ok(None),
        Comparison::Mismatch(diff) => Ok(Some(diff)),
        Comparison::Incompatible(_) => Err(TraceError {
            side: "comparison",
            line: 1,
            reason: "incompatible trace headers",
        }),
    }
}

/// Validate a standalone Python recording through its footer and scenario coverage.
pub fn validate_reference<R: BufRead>(source: R) -> Result<(), TraceError> {
    validate_role(source, "reference")
}

/// Validate an independent native recording, including its schedule and footer.
pub fn validate_candidate<R: BufRead>(source: R) -> Result<(), TraceError> {
    validate_role(source, "candidate")
}

fn validate_role<R: BufRead>(source: R, role: &'static str) -> Result<(), TraceError> {
    let mut stream = Stream::new(source, role)?;
    while stream.next()?.is_some() {}
    Ok(())
}
