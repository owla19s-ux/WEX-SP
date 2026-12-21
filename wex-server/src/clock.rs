//! Two-stage synthetic latch. Only level 1 counts as high in this probe.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClockPair {
    round: usize,
    previous: [bool; 2],
    // Source, two clocks and two latched outputs at the last completed round.
    cells: [i32; 5],
}

impl ClockPair {
    pub fn round(&self) -> usize { self.round }

    pub fn outputs(&self) -> [i32; 2] { [self.cells[3], self.cells[4]] }

    /// Both edge detectors and latches read the last completed round.
    pub fn advance(&mut self, wave: [i32; 3]) -> [bool; 2] {
        let [data, first, second, stage, output] = self.cells;
        let high = [first == 1, second == 1];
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
