//! Five logical boards, two cells each, four inter-board links.
//! Synthetic oracle: one initial pulse, previous upstream value plus half
//! the prior local value, dropping magnitudes strictly below one quarter.
//! All values are dyadic; exact equality catches even one-round shifts.
use serde_json::json;
use wex_sp_parity::graph::{run_from, Checkpoint};

#[test]
fn five_board_retention_matches_every_round_and_every_restart_boundary() {
    let expected: [[f64; 10]; 15] = [
        [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        [0.5, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        [0.25, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        [0.0, 0.75, 1.5, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        [0.0, 0.375, 1.5, 2.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        [0.0, 0.0, 1.125, 2.5, 2.5, 1.0, 0.0, 0.0, 0.0, 0.0],
        [0.0, 0.0, 0.5625, 2.375, 3.75, 3.0, 1.0, 0.0, 0.0, 0.0],
        [0.0, 0.0, 0.28125, 1.75, 4.25, 5.25, 3.5, 1.0, 0.0, 0.0],
        [0.0, 0.0, 0.0, 1.15625, 3.875, 6.875, 7.0, 4.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 0.578125, 3.09375, 7.3125, 10.375, 9.0, 4.5, 1.0],
        [0.0, 0.0, 0.0, 0.2890625, 2.125, 6.75, 12.5, 14.875, 11.25, 5.0],
        [0.0, 0.0, 0.0, 0.0, 1.3515625, 5.5, 13.0, 19.9375, 20.5, 13.75],
        [0.0, 0.0, 0.0, 0.0, 0.67578125, 4.1015625, 12.0, 22.96875, 30.1875, 27.375],
        [0.0, 0.0, 0.0, 0.0, 0.337890625, 2.7265625, 10.1015625, 23.484375, 38.0625, 43.875],
        [0.0, 0.0, 0.0, 0.0, 0.0, 1.701171875, 7.77734375, 21.84375, 42.515625, 60.0],
    ];
    let (nodes, config) = chain(1.0, 0.5, 0.25);
    let mut frames = Vec::new();
    let full = run_from(&config, None, |round, values, report| {
        assert_eq!(values, &expected[round-1][..], "round {round}");
        if round < expected.len() {
            let frame = Checkpoint { round, values:values.to_vec(), report:report.clone() };
            frames.push(serde_json::to_vec(&frame).unwrap());
        }
    }).unwrap();
    assert_eq!(frames.len(), 14);
    assert_eq!(full.observations.len(), nodes.len());
    for (i, obs) in full.observations.iter().enumerate() {
        assert_eq!(obs.cell, nodes[i]);
        assert_eq!(obs.signal, expected.iter().map(|row| row[i]).collect::<Vec<_>>());
    }
    for bytes in frames {
        let frame: Checkpoint = serde_json::from_slice(&bytes).unwrap();
        let mut last = frame.round;
        let resumed = run_from(&config, Some(frame), |round, values, _| {
            assert_eq!(round, last + 1);
            assert_eq!(values, &expected[round-1][..]);
            last = round;
        }).unwrap();
        assert_eq!(last, expected.len());
        assert_eq!(resumed, full);
    }
}

fn chain(gain: f64, retain: f64, threshold: f64) -> (Vec<String>, String) {
    let nodes: Vec<_> = (0..10).map(|i| format!("board{}_cell{}", i / 2, i % 2)).collect();
    let edges: Vec<_> = nodes.windows(2).map(|pair| json!({
        "from":pair[0], "to":pair[1], "weight":1
    })).collect();
    let config = json!({
        "format":"fixed-pulse-v2", "nodes":nodes, "edges":edges,
        "source":nodes[0], "route":"split", "amount":1, "rounds":15,
        "observers":nodes, "parameters":{"retain":retain, "threshold":threshold, "gains":vec![gain;10]}
    }).to_string();
    (nodes, config)
}

#[test]
fn signed_gain_and_threshold_matrix_matches_every_observer() {
    for gain in [-1.0, 0.0, 0.5, 1.0, 2.0] {
        for retain in [0.0, 0.5, 1.0] {
            for threshold in [0.0, 0.25, 1.0] {
                let (_, config) = chain(gain, retain, threshold);
                let report = wex_sp_parity::graph::run(&config).unwrap();
                assert_eq!(report.observations.len(), 10);
                assert_eq!(report.clipped_values, 0);
                let mut cells = [0.0_f64; 10];
                for t in 0..15 {
                    // Reverse order keeps the upstream cell at its old value.
                    for i in (0..10).rev() {
                        let source = if i > 0 { cells[i-1] } else if t == 0 { 1.0 } else { 0.0 };
                        let v = retain * cells[i] + gain * source;
                        cells[i] = if v.abs() < threshold { 0.0 } else { v };
                        assert_eq!(report.observations[i].signal[t], cells[i],
                            "gain={gain} retain={retain} threshold={threshold} cell={i} round={}", t+1);
                    }
                }
            }
        }
    }
}
