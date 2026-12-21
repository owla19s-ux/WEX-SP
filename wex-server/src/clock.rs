//! Two-stage synchronous latches with versioned level predicates.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClockPair<T = i32> {
    round: usize,
    previous: [bool; 2],
    // Source, two clocks and two latched outputs at the last completed round.
    cells: [T; 5],
}

impl<T: Copy> ClockPair<T> {
    pub fn round(&self) -> usize { self.round }

    pub fn outputs(&self) -> [T; 2] { [self.cells[3], self.cells[4]] }

    /// Both edge detectors and latches read the last completed round.
    fn sample(&mut self, wave: [T; 3], high_level: impl Fn(T) -> bool) -> [bool; 2] {
        let [data, first, second, stage, output] = self.cells;
        let high = [high_level(first), high_level(second)];
        let rising = [high[0] && !self.previous[0], high[1] && !self.previous[1]];
        self.cells = [
            wave[0], wave[1], wave[2],
            if rising[0] { data } else { stage },
            if rising[1] { stage } else { output },
        ];
        self.previous = high;
        self.round += 1;
        rising
    }
}

impl ClockPair<i32> {
    pub fn advance(&mut self, wave: [i32; 3]) -> [bool; 2] {
        self.sample(wave, |x| x == 1)
    }
}

impl ClockPair<f64> {
    pub fn advance_positive(&mut self, wave: [f64; 3]) -> [bool; 2] {
        self.sample(wave, |x| x > 0.)
    }
}
