//! Signed proportional FIFO receiver for synthetic experiments.
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, bound(serialize = "[f64; N]: Serialize", deserialize = "[f64; N]: Deserialize<'de>"))]
pub struct Receiver<const N: usize> {
    capacity: f64,
    depth: usize,
    transit: [f64; N],
    waiting: VecDeque<[f64; N]>,
}

#[derive(Debug, PartialEq)]
pub struct Tick<const N: usize> {
    pub actual: [f64; N],
    pub dropped: [f64; N],
    pub pending: [f64; N],
}

impl<const N: usize> Receiver<N> {
    pub fn new(capacity: f64, depth: usize) -> Result<Self, &'static str> {
        let state = Self { capacity, depth, transit: [0.; N], waiting: VecDeque::new() };
        state.validate()?;
        Ok(state)
    }

    pub fn waiting_batches(&self) -> usize {
        self.waiting.len()
    }

    fn validate(&self) -> Result<(), &'static str> {
        if N == 0 || !self.capacity.is_finite() || self.capacity < 0.
            || self.waiting.len() > self.depth
            || self.waiting.iter().any(|batch| *batch == [0.; N])
            || !self.waiting.iter().chain([&self.transit]).flatten()
                .map(|x| x.abs()).sum::<f64>().is_finite()
        {
            return Err("invalid receiver state");
        }
        Ok(())
    }

    /// Input arrives next round. Service precedes eviction of the newest excess batch.

    pub fn step(&mut self, input: [f64; N]) -> Result<Tick<N>, &'static str> {
        self.step_observed(input, |_, _| {})
    }

    pub(crate) fn step_observed(&mut self, input: [f64; N], mut on_part: impl FnMut(usize, f64))
        -> Result<Tick<N>, &'static str>
    {
        self.validate()?;
        if !input.iter().chain(self.waiting.iter().flatten()).chain(&self.transit)
            .map(|x| x.abs()).sum::<f64>().is_finite()
        {
            return Err("non-finite input or aggregate overflow");
        }
        let mut tick = Tick { actual: [0.; N], dropped: [0.; N], pending: [0.; N] };
        let ready = std::mem::replace(&mut self.transit, input);
        if ready != [0.0; N] {
            self.waiting.push_back(ready);
        }
        let mut budget = self.capacity;
        while budget > 0.0 {
            let Some(batch) = self.waiting.front_mut() else { break };
            let demand = batch.iter().map(|x| x.abs()).sum::<f64>();
            let fraction = (budget / demand).min(1.0);
            for (line, (out, left)) in tick.actual.iter_mut().zip(batch).enumerate() {
                let amount = *left * fraction;
                on_part(line, amount);
                *out += amount;
                *left -= amount;
            }
            if demand > budget { break; }
            budget -= demand;
            self.waiting.pop_front();
        }
        if self.waiting.len() > self.depth {
            tick.dropped = self.waiting.pop_back().unwrap().map(f64::abs);
        }
        for batch in &self.waiting {
            for (total, value) in tick.pending.iter_mut().zip(batch) {
                *total += value.abs();
            }
        }
        Ok(tick)
    }
}
