//! Synthetic two-stage clock migration probe. No public protocol additions.
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
struct ClockPair {
    round: usize,
    previous: [bool; 2],
    // Source, two clocks and two latched outputs at the last completed round.
    cells: [i32; 5],
}

impl ClockPair {
    fn advance(&mut self, wave: [i32; 3]) -> [bool; 2] {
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

#[test]
fn simultaneous_edges_sample_old_stage_and_held_clocks_do_not_retrigger() {
    let waves = [
        [2,0,0], [3,1,0], [4,1,1], [5,0,0], [6,1,1], [7,0,1],
        [8,1,0], [9,0,1], [0;3], [0;3], [0;3], [0;3],
    ];
    let outputs = [
        [0,0], [0,0], [3,0], [3,3], [3,3], [6,3],
        [6,3], [8,3], [8,8], [8,8], [8,8], [8,8],
    ];
    let mut continuous = ClockPair::default();
    let mut restored = ClockPair::default();
    for (i, wave) in waves.into_iter().enumerate() {
        let round = i + 1;
        let edges = [matches!(round, 3 | 6 | 8), matches!(round, 4 | 6 | 9)];
        assert_eq!(continuous.advance(wave), edges, "round {round}");
        assert_eq!(continuous.cells[3..], outputs[i], "round {round}");
        assert_eq!(continuous.round, round);
        restored = serde_json::from_slice(&serde_json::to_vec(&restored).unwrap()).unwrap();
        assert_eq!(restored.advance(wave), edges);
        assert_eq!(restored, continuous);
    }
}
