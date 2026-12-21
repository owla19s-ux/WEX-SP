//! Synthetic synchronous three-cell parity exercise. Not the full sandbox engine.

pub mod capacity;
pub mod clock;
pub mod graph;
pub mod mechanism;
pub mod task_receipt;
pub mod tasks;
pub mod vault;

/// State sufficient to restart this fixed, unit-gain A -> B -> C fixture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChainState {
    pub round: u32,
    pub seed: u32,
    pub cells: [f64; 3],
    pub first_output: Option<u32>,
    pub peak: f64,
}

impl ChainState {
    pub fn new(seed: u32) -> Self {
        Self { round: 0, seed, cells: [0.0; 3], first_output: None, peak: 0.0 }
    }

    /// Advance until the limit, using previous-round values for both edges.
    pub fn advance(&mut self, round_limit: u32) -> bool {
        if self.round >= round_limit {
            return false;
        }
        let old = self.cells;
        self.seed = self.seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        self.cells = [f64::from(self.seed) / 4_294_967_296.0, old[0], old[1]];
        self.round += 1;
        let output = self.output();
        if output != 0.0 && self.first_output.is_none() {
            self.first_output = Some(self.round);
        }
        self.peak = self.peak.max(output.abs());
        true
    }

    pub fn output(&self) -> f64 { self.cells[2] }

    pub fn active(&self) -> usize {
        self.cells.iter().filter(|&&v| v != 0.0).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEEDS: [u32; 6] = [
        1_032_213_998, 1_186_735_221, 1_508_928_336, 322_324_079, 3_071_787_266, 3_636_235_385,
    ];
    const INPUTS: [f64; 6] = [
        0.2403310495428741, 0.2763083253521472, 0.35132475569844246,
        0.07504692277871072, 0.7152062063105404, 0.8466270251665264,
    ];
    const ACTIVE: [usize; 6] = [1, 2, 3, 3, 3, 3];

    #[test]
    fn six_rounds_match_node_trace() {
        let mut state = ChainState::new(11);
        for i in 0..6 {
            assert!(state.advance(6));
            assert_eq!(state.round, (i + 1) as u32);
            assert_eq!(state.seed, SEEDS[i]);
            assert_eq!(state.cells, [
                INPUTS[i],
                if i >= 1 { INPUTS[i - 1] } else { 0.0 },
                if i >= 2 { INPUTS[i - 2] } else { 0.0 },
            ]);
            assert_eq!(state.active(), ACTIVE[i]);
        }
        assert_eq!(state.first_output, Some(3));
        assert_eq!(state.peak, INPUTS[2]);
        assert!(!state.advance(6));
    }

    #[test]
    fn round_three_saved_state_matches_continuous_execution() {
        let mut continuous = ChainState::new(11);
        for _ in 0..3 { assert!(continuous.advance(6)); }
        let snapshot = continuous;
        let mut resumed = ChainState {
            round: snapshot.round, seed: snapshot.seed, cells: snapshot.cells,
            first_output: snapshot.first_output, peak: snapshot.peak,
        };
        for _ in 3..6 {
            assert!(continuous.advance(6));
            assert!(resumed.advance(6));
            assert_eq!(resumed, continuous);
        }
    }
}
