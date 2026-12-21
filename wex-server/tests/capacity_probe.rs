//! Isolated migration probe: two signed input lines, one receiver.
//! Unit delay, unit service budget, two waiting batches. No HTTP format changes.
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

#[derive(Default, Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Receiver {
    transit: [f64; 2],
    waiting: VecDeque<[f64; 2]>,
}

#[derive(Debug, Default, PartialEq)]
struct Tick {
    actual: [f64; 2],
    dropped: [f64; 2],
    pending: [f64; 2],
}

impl Receiver {
    fn step(&mut self, input: [f64; 2]) -> Tick {
        let mut tick = Tick::default();
        let ready = std::mem::replace(&mut self.transit, input);
        if ready != [0.0; 2] {
            self.waiting.push_back(ready);
        }
        let mut budget = 1.0;
        while budget > 0.0 {
            let Some(batch) = self.waiting.front_mut() else { break };
            let demand = batch[0].abs() + batch[1].abs();
            let fraction = (budget / demand).min(1.0);
            for (out, left) in tick.actual.iter_mut().zip(batch) {
                let amount = *left * fraction;
                *out += amount;
                *left -= amount;
            }
            if demand > budget { break; }
            budget -= demand;
            self.waiting.pop_front();
        }
        if self.waiting.len() > 2 {
            tick.dropped = self.waiting.pop_back().unwrap().map(f64::abs);
        }
        for batch in &self.waiting {
            for (total, value) in tick.pending.iter_mut().zip(batch) {
                *total += value.abs();
            }
        }
        tick
    }
}

#[test]
fn signed_contention_overflow_and_restart() {
    let mut receiver = Receiver::default();
    let mut resumed = Receiver::default();
    let pending = [
        [0.,0.], [2.25,0.75], [3.5,2.5], [2.75,2.25], [2.,2.],
        [1.5,1.5], [1.,1.], [0.5,0.5], [0.,0.], [0.,0.]
    ];
    for round in 1..=10 {
        let input = match round {
            1 => [3.,-1.], 2 => [2.,-2.], 3 => [7.,-3.], _ => [0.;2],
        };
        let result = receiver.step(input);
        let actual = match round {
            2..=5 => [0.75,-0.25], 6..=9 => [0.5,-0.5], _ => [0.;2],
        };
        let dropped = if round == 4 { [7.,3.] } else { [0.;2] };
        assert_eq!(result, Tick { actual, dropped, pending:pending[round-1] }, "round {round}");
        assert_eq!(receiver.waiting.len(), [0,1,2,2,1,1,1,1,0,0][round-1]);
        assert_eq!(resumed.step(input), result);
        assert_eq!(resumed, receiver);
        resumed = serde_json::from_slice(&serde_json::to_vec(&resumed).unwrap()).unwrap();
    }
}

#[test]
fn leftover_budget_crosses_batch_boundary_without_delaying_output() {
    let mut receiver = Receiver::default();
    let expected = [
        [0.,0.], [5./6.,-1./6.], [2./3.,-1./3.], [0.5,-0.5], [0.25,-0.25]
    ];
    for (i, pair) in expected.into_iter().enumerate() {
        let input = match i { 0 => [1.25,-0.25], 1 => [1.,-1.], _ => [0.;2] };
        let result = receiver.step(input);
        assert_eq!(result.dropped, [0.;2]);
        for (got, want) in result.actual.into_iter().zip(pair) {
            assert_eq!(got == 0., want == 0.);
            assert!((got - want).abs() <= f64::EPSILON, "round {}", i+1);
        }
    }
    assert!(receiver.waiting.is_empty());
}
