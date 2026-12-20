//! Versioned loopback HTTP adapter for the synthetic task backend.
use std::io::{self, Write};
use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::Path;
use std::sync::{Arc, Mutex, TryLockError};

use axum::{
    extract::{DefaultBodyLimit, Path as RoutePath, Request, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use wex_sp_parity::tasks::{Status, Store, Task};

#[derive(Clone)]
struct Api {
    host: String,
    store: Arc<Mutex<Store>>,
}

pub fn serve(dir: &Path, port: u16) -> io::Result<()> {
    let store = Store::open(dir)?;
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    rt.block_on(async move {
        // No bind address supplied by the caller, even for port 0.
        let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port)).await?;
        let host = listener.local_addr()?.to_string();
        let api = Api { host: host.clone(), store: Arc::new(Mutex::new(store)) };
        let app = Router::new()
            .route("/v1/tasks/{id}", get(status).put(submit))
            .route("/v1/tasks/{id}/run", post(execute))
            .route("/v1/tasks/{id}/result", get(result))
            .layer(DefaultBodyLimit::max(128))
            .layer(middleware::from_fn_with_state(api.clone(), local_only))
            .with_state(api);
        println!("listening http://{host}");
        io::stdout().flush()?;
        axum::serve(listener, app).await
    })
}

type Reply = (StatusCode, Json<Value>);

fn fault(status: StatusCode, code: &'static str) -> Reply {
    (status, Json(json!({ "error": code })))
}

async fn local_only(State(api): State<Api>, req: Request, next: Next) -> Response {
    let headers = req.headers();
    let mut hosts = headers.get_all(header::HOST).iter();
    let host_ok = hosts.next().and_then(|h| h.to_str().ok()) == Some(api.host.as_str())
        && hosts.next().is_none();
    let browser_request = headers.contains_key(header::ORIGIN)
        || headers.contains_key("sec-fetch-mode")
        || headers.contains_key("sec-fetch-site");
    let rejected = !host_ok || browser_request ||
        ((req.method() == Method::PUT || req.method() == Method::POST)
            && headers.get("x-wex-local").and_then(|h| h.to_str().ok()) != Some("1"));
    let mut response = if rejected {
        fault(StatusCode::FORBIDDEN, "loopback_client_required").into_response()
    } else {
        next.run(req).await
    };
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

async fn with_store(
    api: Api, id: String, op: impl FnOnce(&mut Store, &str) -> io::Result<Task> + Send + 'static,
) -> Result<Task, Reply> {
    if !valid_id(&id) {
        return Err(fault(StatusCode::BAD_REQUEST, "invalid_task_id"));
    }
    tokio::task::spawn_blocking(move || {
        let mut store = match api.store.try_lock() {
            Ok(s) => s,
            Err(TryLockError::WouldBlock) => return Err(fault(StatusCode::SERVICE_UNAVAILABLE, "store_busy")),
            Err(TryLockError::Poisoned(_)) => return Err(fault(StatusCode::INTERNAL_SERVER_ERROR, "store_unavailable")),
        };
        op(&mut store, &id).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => fault(StatusCode::NOT_FOUND, "unknown_task"),
            io::ErrorKind::AlreadyExists => fault(StatusCode::CONFLICT, "task_conflict"),
            io::ErrorKind::InvalidInput => fault(StatusCode::CONFLICT, "task_not_pending"),
            // Do not leak paths or misrepresent a post-rename sync error as success.
            _ => fault(StatusCode::INTERNAL_SERVER_ERROR, "storage_error_check_task_status"),
        })
    }).await.map_err(|_| fault(StatusCode::INTERNAL_SERVER_ERROR, "store_unavailable"))?
}

fn task_reply(task: Task, include_result: bool) -> Reply {
    let status = match &task.status {
        Status::Pending => "pending",
        Status::Interrupted => "interrupted",
        Status::Completed(_) => "completed",
    };
    let mut body = json!({ "id": task.id, "seed": task.seed, "status": status });
    if include_result {
        let Status::Completed(state) = task.status else {
            return fault(StatusCode::CONFLICT, "result_unavailable");
        };
        body["result"] = json!({
            "round": state.round, "rng_seed": state.seed,
            "cells": state.cells, "output": state.output(), "active": state.active(),
            "first_output": state.first_output, "peak": state.peak,
        });
    }
    (StatusCode::OK, Json(body))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Submission {
    seed: u32,
}

async fn submit(
    State(api): State<Api>, RoutePath(id): RoutePath<String>, Json(body): Json<Submission>,
) -> Result<Reply, Reply> {
    // Store::submit only succeeds once the accepted record has been synced.
    with_store(api, id, move |s, id| s.submit(id, body.seed)).await.map(|task| task_reply(task, false))
}

async fn status(State(api): State<Api>, RoutePath(id): RoutePath<String>) -> Result<Reply, Reply> {
    with_store(api, id, |s, id| s.status(id)).await.map(|task| task_reply(task, false))
}

async fn result(State(api): State<Api>, RoutePath(id): RoutePath<String>) -> Result<Reply, Reply> {
    with_store(api, id, |s, id| s.status(id)).await.map(|task| task_reply(task, true))
}

async fn execute(
    State(api): State<Api>, RoutePath(id): RoutePath<String>, headers: HeaderMap,
) -> Result<Reply, Reply> {
    if headers.contains_key(header::TRANSFER_ENCODING)
        || headers.get(header::CONTENT_LENGTH).is_some_and(|v| v.as_bytes() != b"0")
    {
        return Err(fault(StatusCode::BAD_REQUEST, "run_must_have_empty_body"));
    }
    with_store(api, id, |s, id| s.execute(id)).await.map(|task| task_reply(task, false))
}
