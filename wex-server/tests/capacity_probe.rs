use wex_sp_parity::capacity::{Receiver, Tick};

#[test]
fn signed_contention_overflow_and_restart() {
    let mut receiver = Receiver::new(1., 2).unwrap();
    let mut resumed = Receiver::new(1., 2).unwrap();
    let pending = [
        [0.,0.], [2.25,0.75], [3.5,2.5], [2.75,2.25], [2.,2.],
        [1.5,1.5], [1.,1.], [0.5,0.5], [0.,0.], [0.,0.]
    ];
    for round in 1..=10 {
        let input = match round {
            1 => [3.,-1.], 2 => [2.,-2.], 3 => [7.,-3.], _ => [0.;2],
        };
        let result = receiver.step(input).unwrap();
        let actual = match round {
            2..=5 => [0.75,-0.25], 6..=9 => [0.5,-0.5], _ => [0.;2],
        };
        let dropped = if round == 4 { [7.,3.] } else { [0.;2] };
        assert_eq!(result, Tick { actual, dropped, pending:pending[round-1] }, "round {round}");
        assert_eq!(receiver.waiting_batches(), [0,1,2,2,1,1,1,1,0,0][round-1]);
        assert_eq!(resumed.step(input).unwrap(), result);
        assert_eq!(resumed, receiver);
        resumed = serde_json::from_slice(&serde_json::to_vec(&resumed).unwrap()).unwrap();
    }
}

#[test]
fn leftover_budget_crosses_batch_boundary_without_delaying_output() {
    let mut receiver = Receiver::new(1., 2).unwrap();
    let expected = [
        [0.,0.], [5./6.,-1./6.], [2./3.,-1./3.], [0.5,-0.5], [0.25,-0.25]
    ];
    for (i, pair) in expected.into_iter().enumerate() {
        let input = match i { 0 => [1.25,-0.25], 1 => [1.,-1.], _ => [0.;2] };
        let result = receiver.step(input).unwrap();
        assert_eq!(result.dropped, [0.;2]);
        for (got, want) in result.actual.into_iter().zip(pair) {
            assert_eq!(got == 0., want == 0.);
            assert!((got - want).abs() <= f64::EPSILON, "round {}", i+1);
        }
    }
    assert!(receiver.waiting_batches() == 0);
}

#[test]
fn three_lines_no_buffer_and_invalid_input_is_atomic() {
    let mut state = Receiver::new(2., 0).unwrap();
    state.step([1., -2., 1.]).unwrap();
    let before = state.clone();
    assert!(state.step([0., f64::NAN, 0.]).is_err());
    assert_eq!(state, before);
    let tick = state.step([0.; 3]).unwrap();
    assert_eq!(tick.actual, [0.5, -1., 0.5]);
    assert_eq!(tick.dropped, [0.5, 1., 0.5]);
    assert_eq!(tick.pending, [0.; 3]);
    assert!(Receiver::<1>::new(-1., 0).is_err());
}

#[test]
fn zero_budget_preserves_oldest_batch() {
    let mut state = Receiver::new(0., 1).unwrap();
    state.step([-2.]).unwrap();
    state.step([3.]).unwrap();
    let tick = state.step([0.]).unwrap();
    assert_eq!(tick.pending, [2.]);
    assert_eq!(tick.dropped, [3.]);
    assert_eq!(tick.actual, [0.]);
}
