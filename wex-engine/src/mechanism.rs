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
    #[serde(rename = "clock-probe-v2")]
    Positive { inputs: Vec<[f64; 3]> },
    #[serde(rename = "capacity-probe-v2")]
    Receiver { capacity: f64, depth: usize, gain: f64, retain: f64, threshold: f64,
               inputs: Vec<[f64; 2]> },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Memory {
    Capacity(Receiver<2>),
    Clock(ClockPair),
    Positive(ClockPair<f64>),
    Receiver(ReceiverState),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReceiverState {
    fifo: Receiver<2>,
    output: f64,
    gain: f64,
    retain: f64,
    threshold: f64,
}

#[derive(Serialize)]
pub struct Reading {
    pub actual: [f64; 2],
    pub pending: [f64; 2],
    pub dropped: [f64; 2],
    pub served: [f64; 2],
    pub batches: usize,
    pub output: f64,
    pub clipped: bool,
}

impl ReceiverState {
    pub fn new(capacity: f64, depth: usize, gain: f64, retain: f64, threshold: f64)
        -> Result<Self, &'static str>
    {
        if depth > 1000 || !(0.0..=1e9).contains(&capacity) || !(-100.0..=100.0).contains(&gain)
            || !(0.0..=1.0).contains(&retain) || !(0.0..=1e9).contains(&threshold)
        {
            return Err("invalid receiver parameters");
        }
        // Unlimited service for zero capacity. No finite input batch can exceed MAX.
        let fifo = Receiver::new(if capacity == 0. { f64::MAX } else { capacity }, depth)?;
        Ok(Self { fifo, output: 0., gain, retain, threshold })
    }

    pub fn step(&mut self, input: [f64; 2]) -> Result<Reading, &'static str> {
        let mut served = [0.; 2];
        let mut net = 0.;
        // Accumulate in FIFO service order, including opposite signs on one line.
        let t = self.fifo.step_observed(input, |line, part| {
            served[line] += part.abs();
            net += part;
        })?;
        let raw = net * self.gain + self.retain * self.output;
        let limited = raw.clamp(-1e9, 1e9);
        self.output = if limited.abs() < self.threshold { 0. } else { limited };
        Ok(Reading { actual: t.actual, pending: t.pending, dropped: t.dropped, served,
            batches: self.fifo.waiting_batches(), output: self.output, clipped: raw != limited })
    }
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
            Self::Positive { inputs } => {
                if inputs.iter().flatten().any(|v| !v.is_finite() || v.abs() > 1e9) {
                    return Err("clock input outside bounds");
                }
                inputs.len()
            }
            Self::Receiver { capacity, depth, gain, retain, threshold, inputs } => {
                ReceiverState::new(*capacity, *depth, *gain, *retain, *threshold)?;
                if inputs.iter().flatten().any(|v| !v.is_finite() || v.abs() > 1e9) {
                    return Err("receiver input outside bounds");
                }
                inputs.len()
            }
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
            (Self::Positive { inputs }, Memory::Positive(state)) => {
                let edges = state.advance_positive(inputs[i]);
                let out = state.outputs();
                Ok(vec![i32::from(edges[0]) as f64, i32::from(edges[1]) as f64, out[0], out[1]])
            }
            (Self::Receiver { inputs, .. }, Memory::Receiver(state)) => {
                let t = state.step(inputs[i])?;
                Ok(vec![t.actual[0], t.actual[1], t.pending[0], t.pending[1],
                    t.dropped[0], t.dropped[1], t.batches as f64, t.served[0], t.served[1],
                    t.output, i32::from(t.clipped) as f64])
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
            Self::Positive { inputs } => (
                inputs.len(), Memory::Positive(ClockPair::default()),
                &["rising_1","rising_2","output_1","output_2"]),
            Self::Receiver { capacity, depth, gain, retain, threshold, inputs } => (
                inputs.len(), Memory::Receiver(ReceiverState::new(*capacity, *depth, *gain, *retain, *threshold)?),
                &["actual_1","actual_2","pending_1","pending_2","dropped_1","dropped_2","batches",
                  "served_1","served_2","output","clipped"]),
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
            if matches!(self, Self::Receiver { .. }) && values.last() == Some(&1.) {
                report.clipped_values += 1;
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_each_boundary_without_republishing_prefix() {
        for plan in [
            Plan::Positive { inputs: vec![[2.,0.5,0.], [3.,2.,1.], [4.,0.,0.], [5.,1.,1.]] },
            Plan::Receiver { capacity: 1., depth: 2, gain: 2., retain: 0.5, threshold: 0.25,
                inputs: vec![[2., -1.], [1., 2.], [0., -1.], [0.; 2], [0.; 2]] },
            Plan::Capacity { capacity: 0.75, depth: 2,
                inputs: vec![[2., -1.], [1., 2.], [0., -1.], [0.; 2], [0.; 2]] },
            Plan::Clock { inputs: vec![[2,1,0], [3,1,1], [4,0,0], [5,1,1], [6,0,0]] },
        ] {
            let mut frames = Vec::new();
            let full = plan.run(None, |round, values, report, state| {
                frames.push((graph::Checkpoint {
                    round, values: values.to_vec(), report: report.clone(),
                }, state.clone()));
            }).unwrap();
            for (mut cp, memory) in frames {
                let bytes = serde_json::to_vec(&(&cp, &memory)).unwrap();
                let mut calls = Vec::new();
                let resumed = plan.run(Some(serde_json::from_slice(&bytes).unwrap()),
                    |n, _, _, _| calls.push(n)).unwrap();
                assert_eq!(resumed, full);
                assert_eq!(calls, (cp.round + 1..=full.rounds).collect::<Vec<_>>());
                cp.report.observations[0].signal[0] += 1.;
                assert!(plan.run(Some((cp, memory)), |_, _, _, _| panic!()).is_err());
            }
        }
    }
}
