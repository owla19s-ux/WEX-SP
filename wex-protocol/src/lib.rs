//! Shared task receipts and serializable graph output types.
use serde::{Deserialize, Serialize};

pub mod task_receipt;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Observation {
    pub cell: String,
    /// Values after each completed round. Index 0 is round 1.
    pub signal: Vec<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub rounds: usize,
    pub clipped_values: usize,
    pub observations: Vec<Observation>,
}

/// State at a completed round. The next round reads only these values.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Checkpoint {
    pub round: usize,
    pub values: Vec<f64>,
    pub report: Report,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GainEdit {
    pub cell: String,
    pub after_round: usize,
    pub before: f64,
    pub gain: f64,
    pub revision: u64,
    pub source: String,
}
