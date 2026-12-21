//! Loopback graph jobs. The request can disconnect after the blocking operation starts.
use super::{fault, valid_id, Api, Reply};
use crate::graph_store as disk;
use axum::{
    body::Bytes,
    extract::{Path, State},
    http::{header, HeaderMap, StatusCode as Code},
    Json,
};
pub(super) use disk::GraphTasks;
use disk::{Record, State as Phase};
use serde_json::json;
use std::io::ErrorKind;
use wex_sp_parity::task_receipt::Outcome;

fn unavailable() -> Reply {
    fault(Code::INTERNAL_SERVER_ERROR, "graph_store_unavailable")
}

fn response(r: &Record, result: bool, mut code: Code) -> Reply {
    let outcome = match &r.state {
        Phase::Pending | Phase::Queued | Phase::Running { .. } => Outcome::Pending,
        Phase::Completed(report) => Outcome::Completed(report),
        Phase::Failed(_) => Outcome::Interrupted,
    };
    let receipt = outcome.receipt(&r.id);
    let mut value = json!({"id":receipt.task_id,"status":receipt.status.as_str()});
    match &r.state {
        Phase::Queued => value["phase"] = json!("queued"),
        Phase::Running {
            round,
            total,
            mode,
            revision,
        } => {
            value["phase"] = if *mode == disk::Mode::Batch {
                json!("running")
            } else {
                json!(mode)
            };
            value["revision"] = json!(revision);
            value["controllable"] = json!(*mode != disk::Mode::Batch && round < total);
            value["round"] = json!(round);
            value["total"] = json!(total);
        }
        _ => (),
    }
    if !r.edits.is_empty() { value["edits"] = json!(&r.edits); }
    if matches!(r.state, Phase::Running { mode: disk::Mode::Paused, .. }) {
        value["gain_enabled"] = json!(serde_json::from_str::<serde_json::Value>(&r.snapshot)
            .is_ok_and(|spec| matches!(spec["format"].as_str(), Some("fixed-pulse-v2" | "input-graph-v1"))));
    }
    if let Some(saved) = &r.checkpoint {
        value["checkpoint_round"] = json!(saved.frame.round);
    }
    if r.is_probe() {
        if let Some(saved) = &r.checkpoint {
            value["checkpoint_signals"] = json!(saved.frame.report.observations.iter()
                .zip(&saved.frame.values).map(|(o, v)| (&o.cell, v))
                .collect::<std::collections::BTreeMap<_, _>>());
        }
    }
    if let Phase::Failed(reason) = &r.state {
        value["error"] = json!(reason)
    }
    if result {
        if let Some(handoff) = outcome.result(&r.id) {
            value["result"] = json!(handoff.value);
            value["format"] = if r.is_probe() { json!("mechanism-http-result-v1") }
                else if r.is_input_graph() { json!("input-graph-http-result-v1") }
                else { json!("fixed-pulse-http-result-v1") };
        } else {
            code = Code::CONFLICT
        }
    }
    (code, Json(value))
}

pub(super) async fn submit(
    State(api): State<Api>,
    Path(id): Path<String>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Reply {
    if !valid_id(&id) {
        return fault(Code::BAD_REQUEST, "invalid_task_id");
    }
    if headers
        .get(header::CONTENT_TYPE)
        .is_none_or(|h| h.as_bytes() != b"application/json")
    {
        return fault(Code::UNSUPPORTED_MEDIA_TYPE, "expected_graph_json");
    }
    let Ok(snapshot) = String::from_utf8(bytes.to_vec()) else {
        return fault(Code::BAD_REQUEST, "invalid_graph_encoding");
    };
    tokio::task::spawn_blocking(move || {
        let accepted = match api.graphs.lock() {
            Ok(mut store) => store.accept(id, snapshot),
            Err(_) => return unavailable(),
        };
        let mut job = match accepted {
            Ok((r, false)) => return response(&r, false, Code::OK),
            Ok((r, true)) => r,
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                return fault(Code::CONFLICT, "graph_snapshot_conflict")
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                return fault(Code::SERVICE_UNAVAILABLE, "graph_task_capacity_reached")
            }
            Err(_) => return unavailable(),
        };
        let reply = response(&job, false, Code::ACCEPTED);
        if matches!(job.state, Phase::Queued) {
            return reply;
        }
        tokio::task::spawn_blocking(move || {
            let api = api;
            job.state = match std::panic::catch_unwind(|| disk::run_job(&job.snapshot, None, &mut Vec::new(), |_, _, _, _, _| {})) {
                Ok(Ok(report)) => Phase::Completed(report),
                Ok(Err(_)) => Phase::Failed("invalid_graph_spec".into()),
                Err(_) => Phase::Failed("graph_worker_failed".into()),
            };
            if let Ok(mut store) = api.graphs.lock() {
                if let Err(e) = store.finish(job) {
                    eprintln!("graph result commit failed: {e}")
                }
            };
        });
        reply
    })
    .await
    .unwrap_or_else(|_| unavailable())
}

async fn lookup(api: Api, id: String, result: bool) -> Reply {
    if !valid_id(&id) {
        return fault(Code::BAD_REQUEST, "invalid_task_id");
    }
    tokio::task::spawn_blocking(move || {
        let api = api;
        let Ok(store) = api.graphs.lock() else {
            return unavailable();
        };
        let record = store.read(&id);
        drop(store);
        match record {
            Ok(Some(r)) => response(&r, result, Code::OK),
            Ok(None) => fault(Code::NOT_FOUND, "unknown_graph_task"),
            Err(_) => unavailable(),
        }
    })
    .await
    .unwrap_or_else(|_| unavailable())
}
pub(super) async fn status(State(api): State<Api>, Path(id): Path<String>) -> Reply {
    lookup(api, id, false).await
}
pub(super) async fn result(State(api): State<Api>, Path(id): Path<String>) -> Reply {
    lookup(api, id, true).await
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Control {
    action: String,
    revision: u64,
}

pub(super) async fn control(
    State(api): State<Api>,
    Path(id): Path<String>,
    Json(cmd): Json<Control>,
) -> Reply {
    if !valid_id(&id) || !matches!(cmd.action.as_str(), "pause" | "step" | "resume") {
        return fault(Code::BAD_REQUEST, "unsupported_control");
    }
    tokio::task::spawn_blocking(move || {
        let Ok(tasks) = api.graphs.lock() else {
            return unavailable();
        };
        match tasks.control(&id, cmd.revision, &cmd.action) {
            Ok(job) => response(&job, false, Code::ACCEPTED),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                fault(Code::CONFLICT, "refresh_graph_state")
            }
            Err(_) => unavailable(),
        }
    })
    .await
    .unwrap_or_else(|_| unavailable())
}


#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Gain { cell: String, gain: f64, revision: u64 }

pub(super) async fn gain(State(api): State<Api>, Path(id): Path<String>, Json(cmd): Json<Gain>) -> Reply {
    if !valid_id(&id) { return fault(Code::BAD_REQUEST, "invalid_task_id"); }
    tokio::task::spawn_blocking(move || {
        let source = if api.store.is_some() { "manager" } else { "engine-page" };
        let Ok(tasks) = api.graphs.lock() else { return unavailable() };
        match tasks.set_gain(&id, cmd.revision, cmd.cell, cmd.gain, source) {
            Ok(r) => response(&r, false, Code::OK),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => fault(Code::CONFLICT,"refresh_graph_state"),
            Err(e) if e.kind() == ErrorKind::InvalidData => fault(Code::BAD_REQUEST,"invalid_gain_edit"),
            Err(_) => unavailable(),
        }
    }).await.unwrap_or_else(|_| unavailable())
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Recovery { target: String }

pub(super) async fn recover(State(api): State<Api>, Path(id): Path<String>, Json(cmd): Json<Recovery>) -> Reply {
    if !valid_id(&id) || !valid_id(&cmd.target) || id == cmd.target {
        return fault(Code::BAD_REQUEST, "invalid_recovery_id");
    }
    tokio::task::spawn_blocking(move || {
        let Ok(tasks) = api.graphs.lock() else { return unavailable() };
        if !tasks.external { return fault(Code::CONFLICT,"independent_engine_required"); }
        match tasks.recover_as(&id, &cmd.target) {
            Ok(round) => (Code::ACCEPTED, Json(json!({"id":id, "target":cmd.target, "checkpoint_round":round}))),
            Err(e) if e.kind() == ErrorKind::AlreadyExists =>
                fault(Code::CONFLICT, "recovery_target_exists"),
            Err(e) if e.kind() == ErrorKind::WouldBlock =>
                fault(Code::CONFLICT, "recovery_slot_busy"),
            Err(e) if e.kind() == ErrorKind::InvalidInput =>
                fault(Code::CONFLICT, "recovery_unavailable"),
            Err(e) if e.kind() == ErrorKind::InvalidData =>
                fault(Code::UNPROCESSABLE_ENTITY, "invalid_checkpoint"),
            Err(_) => unavailable(),
        }
    }).await.unwrap_or_else(|_| unavailable())
}

async fn batch(api: Api, id: String, body: Option<String>) -> Reply {
    if !valid_id(&id) || id.len() > 61 {
        return fault(Code::BAD_REQUEST, "invalid_batch_id");
    }
    tokio::task::spawn_blocking(move || {
        let Ok(store) = api.graphs.lock() else { return unavailable() };
        if !store.external {
            return fault(Code::CONFLICT, "independent_engine_required");
        }
        match disk::batch_request(&store, &id, body.as_deref()) {
            Ok(value) => {
                let code = if value["new"] == true { Code::ACCEPTED } else { Code::OK };
                (code, Json(value))
            }
            Err(e) => match e.kind() {
                ErrorKind::InvalidInput => fault(Code::BAD_REQUEST, "invalid_batch"),
                ErrorKind::NotFound => fault(Code::NOT_FOUND, "unknown_batch"),
                ErrorKind::AlreadyExists => fault(Code::CONFLICT, "batch_conflict"),
                ErrorKind::WouldBlock => fault(Code::SERVICE_UNAVAILABLE, "graph_runtime_busy"),
                _ => unavailable(),
            },
        }
    }).await.unwrap_or_else(|_| unavailable())
}

pub(super) async fn batch_status(State(api): State<Api>, Path(id): Path<String>) -> Reply {
    batch(api, id, None).await
}

pub(super) async fn batch_submit(
    State(api): State<Api>, Path(id): Path<String>, headers: HeaderMap, bytes: Bytes,
) -> Reply {
    if headers.get(header::CONTENT_TYPE).is_none_or(|h| h.as_bytes() != b"application/json") {
        return fault(Code::UNSUPPORTED_MEDIA_TYPE, "expected_graph_json");
    }
    let Ok(raw) = String::from_utf8(bytes.to_vec()) else {
        return fault(Code::BAD_REQUEST, "invalid_batch");
    };
    batch(api, id, Some(raw)).await
}
