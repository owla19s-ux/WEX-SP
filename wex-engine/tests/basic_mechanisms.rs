//! Discrimination experiments for docs/research/basic-mechanisms.md.
//! Only C09 and C16/C24 exercise the existing engine. Other models stay local.
use wex_engine::{clock::ClockPair, mechanism::ReceiverState};

#[test]
fn c09_hidden_sample_changes_later_commit() {
    for sample in [-2., 0.5, 3.] {
        let mut held = ClockPair::<f64>::default();
        let mut empty = ClockPair::<f64>::default();
        held.advance_positive([sample, 1., 0.]);
        empty.advance_positive([0., 1., 0.]);
        for pair in [&mut held, &mut empty] {
            pair.advance_positive([0., 0., 1.]);
        }
        assert_eq!(held.outputs(), [sample, 0.]);
        assert_eq!(empty.outputs(), [0., 0.]);
        let mut restored: ClockPair<f64> =
            serde_json::from_slice(&serde_json::to_vec(&held).unwrap()).unwrap();
        for pair in [&mut held, &mut empty, &mut restored] {
            assert_eq!(pair.advance_positive([0.; 3]), [false, true]);
        }
        assert_eq!(held.outputs()[1], sample);
        assert_eq!(empty.outputs()[1], 0.);
        assert_eq!(held, restored);
    }
}

#[test]
fn c16_c24_equal_net_different_queue_and_future() {
    for depth in [0, 1] {
        let mut busy = ReceiverState::new(2., depth, 1., 0., 0.).unwrap();
        let mut idle = busy.clone();
        busy.step([2., -2.]).unwrap();
        idle.step([0.; 2]).unwrap();
        let a = busy.step([1., 0.]).unwrap();
        let b = idle.step([1., 0.]).unwrap();
        assert_eq!(a.output, b.output);
        assert_eq!(a.served, [1., 1.]);
        assert_eq!(b.served, [0.; 2]);
        assert_eq!(a.pending, [depth as f64; 2]);
        assert_eq!(a.dropped, [(1 - depth) as f64; 2]);
        assert_eq!(busy.step([0.; 2]).unwrap().output, (1 - depth) as f64);
        assert_eq!(idle.step([0.; 2]).unwrap().output, 1.);
    }
}

#[test]
fn c10_c24_drive_and_sample_are_distinct() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Drive { Low, High, Released }
    use Drive::*;
    // Ideal digital line. No analog timing, strength or pull-down model.
    let resolve = |a, b, pull_up| match (a, b) {
        (High, Low) | (Low, High) => Err("conflict"),
        (Released, Released) if pull_up => Ok(High),
        (Released, v) | (v, Released) => Ok(v),
        (v, _) => Ok(v),
    };
    for a in [Low, High, Released] {
        for b in [Low, High, Released] {
            for pull in [false, true] {
                assert_eq!(resolve(a, b, pull), resolve(b, a, pull));
            }
        }
    }
    assert_eq!(resolve(Released, Released, false), Ok(Released));
    assert_eq!(resolve(Released, Released, true), Ok(High));
    assert_eq!(resolve(Low, Released, true), Ok(Low));
    assert!(resolve(Low, High, true).is_err());
    // Open-drain participants can only pull low or release.
    for a in [Low, Released] {
        for b in [Low, Released] {
            assert_eq!(resolve(a, b, true), Ok(if a == Low || b == Low { Low } else { High }));
        }
    }
}

#[test]
fn c20_switching_depends_on_feedback_and_threshold_gap() {
    // Discrete unit steps are an experimental assumption, not an RC circuit.
    for upper in 2..=4 {
        for feedback in [false, true] {
            let (mut level, mut step) = (0, 1);
            let mut switches = Vec::new();
            for round in 1..=24 {
                level = (level + step).clamp(0, upper);
                if feedback && (level == upper || level == 0) {
                    step = -step;
                    switches.push(round);
                }
            }
            if feedback {
                assert_eq!(switches, (1..=24).filter(|n| n % upper == 0).collect::<Vec<_>>());
            } else {
                assert!(switches.is_empty());
                assert_eq!(level, upper);
            }
        }
    }
}
