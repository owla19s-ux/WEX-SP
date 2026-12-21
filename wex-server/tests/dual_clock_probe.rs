use wex_sp_parity::clock::ClockPair;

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
        assert_eq!(continuous.outputs(), outputs[i], "round {round}");
        assert_eq!(continuous.round(), round);
        restored = serde_json::from_slice(&serde_json::to_vec(&restored).unwrap()).unwrap();
        assert_eq!(restored.advance(wave), edges);
        assert_eq!(restored, continuous);
    }
}

#[test]
fn unequal_periods_keep_history_across_pause() {
    let mut pair = ClockPair::default();
    let mut resumed = ClockPair::default();
    for i in 0..32 {
        let wave = [i, i32::from(i % 4 < 2), i32::from(i % 6 < 3)];
        let expected = [i % 4 == 1, i % 6 == 1];
        assert_eq!(pair.advance(wave), expected);
        if i == 2 {
            resumed = serde_json::from_slice(&serde_json::to_vec(&resumed).unwrap()).unwrap();
        }
        assert_eq!(resumed.advance(wave), expected);
        assert_eq!(resumed, pair);
    }
}
