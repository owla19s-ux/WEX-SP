use serde_json::json;
use wex_sp_parity::graph::{run, run_from, Checkpoint};

fn spec(input: serde_json::Value) -> serde_json::Value {
    json!({"format":"input-graph-v1","input":input,"source":"a","nodes":["a","b"],
        "edges":[{"from":"a","to":"b","weight":1}],"observers":["a","b"],
        "amount":1,"route":"copy","rounds":6,
        "parameters":{"gains":[1,1],"retain":0,"threshold":0}})
}

#[test]
fn periodic_and_seeded_arrivals_restart_at_every_boundary() {
    let random = [1032213998u32,1186735221,1508928336,322324079,3071787266,3636235385]
        .map(|n| f64::from(n) / 4294967296.);
    for (input, expected) in [
        (json!({"periodic":3}), [1.,0.,0.,1.,0.,0.]),
        (json!({"periodic":1}), [1.;6]),
        (json!({"random":11}), random),
    ] {
        let config = spec(input).to_string();
        let full = run(&config).unwrap();
        assert_eq!(full.observations[0].signal, expected);
        assert_eq!(&full.observations[1].signal[1..], &expected[..5]);
        run_from(&config, None, |round, values, report| {
            let frame = Checkpoint { round, values:values.to_vec(), report:report.clone() };
            let saved = serde_json::from_slice(&serde_json::to_vec(&frame).unwrap()).unwrap();
            let resumed = run_from(&config, Some(saved), |_,_,_| {}).unwrap();
            assert_eq!(resumed, full);
        }).unwrap();
    }
}

#[test]
fn input_contract_rejects_ambiguous_or_out_of_range_fields() {
    for bad in [json!(null),json!({"periodic":0}),json!({"periodic":1000001}),
                json!({"random":-1}),json!({"random":4294967296u64}),
                json!({"random":1,"periodic":2}), json!({"wave":[]})] {
        assert!(run(&spec(bad).to_string()).is_err());
    }
    let mut old = spec(json!({"periodic":2}));
    old["format"] = json!("fixed-pulse-v2");
    assert!(run(&old.to_string()).is_err());
    old["input"] = json!(null);
    assert!(run(&old.to_string()).is_err());
}
