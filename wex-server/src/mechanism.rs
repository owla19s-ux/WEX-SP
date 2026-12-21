//! Bounded synthetic plans shared by the CLI and the independent engine.
use crate::{capacity::Receiver, clock::ClockPair, graph::{self, Observation, Report}};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(tag = "format", deny_unknown_fields)]
pub enum Plan {
    #[serde(rename = "capacity-probe-v1")]
    Capacity { capacity: f64, depth: usize, inputs: Vec<[f64; 2]> },
    #[serde(rename = "clock-probe-v1")]
    Clock { inputs: Vec<[i32; 3]> },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Memory {
    Capacity(Receiver<2>),
    Clock(ClockPair),
}

impl Plan {
    pub fn validate(&self) -> Result<(), &'static str> {
        let rounds = match self {
            Self::Capacity { capacity, depth, inputs } => {
                if *depth > 1000 || !(0.0..=1e9).contains(capacity)
                    || inputs.iter().flatten().any(|x| !x.is_finite() || x.abs() > 1e9)
                {
                    return Err("capacity plan outside bounds");
                }
                inputs.len()
            }
            Self::Clock { inputs } => inputs.len(),
        };
        if !(1..=1000).contains(&rounds) { return Err("invalid trace bounds"); }
        Ok(())
    }

    fn advance(&self, memory: &mut Memory, i: usize) -> Result<Vec<f64>, &'static str> {
        match (self, memory) {
            (Self::Capacity { inputs, .. }, Memory::Capacity(state)) => {
                let t = state.step(inputs[i])?;
                Ok(vec![t.actual[0], t.actual[1], t.pending[0], t.pending[1],
                        t.dropped[0], t.dropped[1], state.waiting_batches() as f64])
            }
            (Self::Clock { inputs }, Memory::Clock(state)) => {
                let edges = state.advance(inputs[i]);
                let out = state.outputs();
                Ok(vec![i32::from(edges[0]) as f64, i32::from(edges[1]) as f64,
                        out[0] as f64, out[1] as f64])
            }
            _ => Err("wrong mechanism state"),
        }
    }

    /// Rebuild the bounded prefix to validate all saved channels and hidden state.
    /// Control callbacks only see new rounds, including after a process restart.
    pub fn run(&self, saved: Option<(graph::Checkpoint, Memory)>,
               mut after: impl FnMut(usize, &[f64], &Report, &Memory))
        -> Result<Report, &'static str>
    {
        self.validate()?;
        let (rounds, mut memory, channels): (_, _, &[&str]) = match self {
            Self::Capacity { capacity, depth, inputs } => (
                inputs.len(), Memory::Capacity(Receiver::new(*capacity, *depth)?),
                &["actual_1","actual_2","pending_1","pending_2","dropped_1","dropped_2","batches"]),
            Self::Clock { inputs } => (
                inputs.len(), Memory::Clock(ClockPair::default()),
                &["rising_1","rising_2","output_1","output_2"]),
        };
        let mut report = Report {
            rounds, clipped_values: 0,
            observations: channels.iter().map(|name| Observation {
                cell: name.to_string(), signal: Vec::with_capacity(rounds),
            }).collect(),
        };
        let start = saved.as_ref().map_or(0, |(cp, _)| cp.round);
        if saved.is_some() && !(1..=rounds).contains(&start) {
            return Err("invalid mechanism round");
        }
        for i in 0..rounds {
            let values = self.advance(&mut memory, i)?;
            for (channel, value) in report.observations.iter_mut().zip(&values) {
                channel.signal.push(*value);
            }
            if i + 1 == start {
                let (cp, restored) = saved.as_ref().unwrap();
                if cp.values != values || cp.report != report || *restored != memory {
                    return Err("mechanism checkpoint differs from replay");
                }
                memory = restored.clone();
            }
            if i >= start { after(i + 1, &values, &report, &memory); }
        }
        Ok(report)
    }
}
