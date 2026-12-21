//! Versioned loopback HTTP adapter for the synthetic task backend.
#[path = "graph_http.rs"]
mod graph_http;

use std::io::{self, Write};
use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::Path;
use std::sync::{Arc, Mutex, TryLockError};

use axum::{
    extract::{DefaultBodyLimit, Path as RoutePath, Request, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use wex_sp_parity::tasks::{Store, Task};
use wex_sp_parity::vault::{disjoint_dirs, Vault};

#[derive(Clone)]
struct Api {
    host: String,
    store: Option<Arc<Mutex<Store>>>,
    graphs: Arc<Mutex<graph_http::GraphTasks>>,
    vault: Option<Arc<Mutex<Vault>>>,
}

pub fn serve(dir: &Path, port: u16, vault_dir: Option<&Path>) -> io::Result<()> {
    serve_mode(dir,port,vault_dir,false)
}

pub fn serve_mode(dir: &Path, port: u16, vault_dir: Option<&Path>, external: bool) -> io::Result<()> {
    let (store, vault) = if let Some(path) = vault_dir {
        let (dir, path) = disjoint_dirs(dir, path)?;
        (Store::open(dir)?, Some(Arc::new(Mutex::new(Vault::open(path)?))))
    } else {
        (Store::open(dir)?, None)
    };
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    rt.block_on(async move {
        // No bind address supplied by the caller, even for port 0.
        let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port)).await?;
        let host = listener.local_addr()?.to_string();
        let mut graphs = graph_http::GraphTasks::open(dir)?;
        graphs.external = external;
        if external { graphs.receive_events()?; }
        let api = Api { host: host.clone(), store: Some(Arc::new(Mutex::new(store))), graphs: Arc::new(Mutex::new(graphs)), vault };
        let mut app = Router::new()
            .route("/v1/tasks/{id}", get(status).put(submit))
            .route("/v1/tasks/{id}/run", post(execute))
            .route("/v1/tasks/{id}/result", get(result))
            .route("/demo", get(demo_page))
            .route("/demo/app.js", get(demo_script))
            .route("/demo/v1/tasks/{id}", get(status).put(submit))
            .route("/demo/v1/tasks/{id}/run", post(execute))
            .route("/demo/v1/tasks/{id}/result", get(result));
        if api.vault.is_some() {
            app = app.route("/demo/v1/tasks/{id}/archive", post(archive));
        }
        let graph_routes = graph_routes();
        let app = app.layer(DefaultBodyLimit::max(128)).merge(graph_routes)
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
    let path = req.uri().path();
    let demo = path == "/demo" || path.starts_with("/demo/");
    let is_write = req.method() == Method::PUT || req.method() == Method::POST;
    let marker = |name: &str| headers.get(name).and_then(|h| h.to_str().ok()) == Some("1");
    let fetch_site = headers.get("sec-fetch-site").and_then(|h| h.to_str().ok());
    let origin_ok = match headers.get(header::ORIGIN) {
        None => true,
        Some(origin) => origin.as_bytes() == format!("http://{}", api.host).as_bytes(),
    };
    let demo_ok = if path.starts_with("/demo/v1/") {
        // Browser API requests must originate from this exact loopback origin.
        // The marker is not authentication; local native programs are trusted.
        origin_ok && fetch_site == Some("same-origin") && marker("x-wex-demo")
    } else {
        origin_ok && matches!(fetch_site, None | Some("none" | "same-origin"))
    };
    let rejected = !host_ok || if demo {
        !demo_ok
    } else {
        browser_request || (is_write && !marker("x-wex-local"))
    };
    let mut response = if rejected {
        fault(StatusCode::FORBIDDEN, "loopback_client_required").into_response()
    } else {
        next.run(req).await
    };
    let out = response.headers_mut();
    out.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    out.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    out.insert("content-security-policy", HeaderValue::from_static(
        "default-src 'none'; script-src 'self'; connect-src 'self'; form-action 'none'; base-uri 'none'; frame-ancestors 'none'"
    ));
    response
}

async fn demo_page(State(api): State<Api>) -> Html<String> {
    let template = include_str!("../../wex-web/demo.html");
    Html(if api.vault.is_some() {
        template.replace("data-archive-enabled=\"false\"", "data-archive-enabled=\"true\"")
    } else {
        template.to_owned()
    })
}

async fn demo_script() -> ([(axum::http::HeaderName, &'static str); 1], &'static str) {
    ([(header::CONTENT_TYPE, "text/javascript; charset=utf-8")], include_str!("../../wex-web/demo.js"))
}

pub(crate) fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

async fn with_store<T: Send + 'static>(
    api: Api, id: String, op: impl FnOnce(&mut Store, &str) -> io::Result<T> + Send + 'static,
) -> Result<T, Reply> {
    if !valid_id(&id) {
        return Err(fault(StatusCode::BAD_REQUEST, "invalid_task_id"));
    }
    tokio::task::spawn_blocking(move || {
        let Some(owner) = api.store else { return Err(fault(StatusCode::NOT_FOUND,"no_management_store")); };
        let mut store = match owner.try_lock() {
            Ok(s) => s,
            Err(TryLockError::WouldBlock) => return Err(fault(StatusCode::SERVICE_UNAVAILABLE, "store_busy")),
            Err(TryLockError::Poisoned(_)) => return Err(fault(StatusCode::INTERNAL_SERVER_ERROR, "store_unavailable")),
        };
        op(&mut store, &id).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => fault(StatusCode::NOT_FOUND, "unknown_task"),
            io::ErrorKind::AlreadyExists => fault(StatusCode::CONFLICT, "task_conflict"),
            io::ErrorKind::InvalidInput => fault(StatusCode::CONFLICT, "task_not_pending"),
            io::ErrorKind::WouldBlock => fault(StatusCode::SERVICE_UNAVAILABLE, "store_busy"),
            // Do not leak paths or misrepresent a post-rename sync error as success.
            _ => fault(StatusCode::INTERNAL_SERVER_ERROR, "storage_error_check_task_status"),
        })
    }).await.map_err(|_| fault(StatusCode::INTERNAL_SERVER_ERROR, "store_unavailable"))?
}

fn task_reply(task: Task, include_result: bool) -> Reply {
    let receipt = task.receipt();
    // Keep the legacy domain fields in this HTTP projection, not the shared receipt.
    let mut body = json!({ "id": receipt.task_id, "seed": task.seed, "status": receipt.status.as_str() });
    if include_result {
        let Some(result) = task.result() else {
            return fault(StatusCode::CONFLICT, "result_unavailable");
        };
        let state = result.value;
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


#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ArchiveRequest {
    project: String,
}

async fn archive(
    State(api): State<Api>, RoutePath(id): RoutePath<String>, Json(body): Json<ArchiveRequest>,
) -> Result<Reply, Reply> {
    if !valid_id(&body.project) {
        return Err(fault(StatusCode::BAD_REQUEST, "invalid_project"));
    }
    let vault = api.vault.clone().ok_or_else(|| fault(StatusCode::NOT_FOUND, "vault_not_enabled"))?;
    let record = with_store(api, id, move |runtime, id| {
        let mut vault = vault.try_lock().map_err(|e| match e {
            TryLockError::WouldBlock => io::Error::from(io::ErrorKind::WouldBlock),
            TryLockError::Poisoned(_) => io::Error::other("vault lock poisoned"),
        })?;
        vault.archive_from(runtime, &body.project, id)
    }).await?;
    Ok((StatusCode::OK, Json(json!({ "archive_id": record.id() }))))
}

fn graph_routes()->Router<Api>{
    Router::new()
            .route("/demo/v1/graph-batches/{id}", get(graph_http::batch_status).put(graph_http::batch_submit))
            .route("/demo/v1/graph-tasks/{id}", get(graph_http::status).put(graph_http::submit))
            .route("/demo/v1/graph-tasks/{id}/result", get(graph_http::result))
            .route("/demo/v1/graph-tasks/{id}/control", post(graph_http::control))
            .route("/demo/v1/graph-tasks/{id}/gain", post(graph_http::gain))
            .route("/demo/v1/graph-tasks/{id}/recover", post(graph_http::recover))
            .layer(DefaultBodyLimit::max(wex_sp_parity::graph::MAX_CONFIG_BYTES))
}

// Optional local interface in the engine process. No management store or vault.
pub(crate) fn engine_page(dir:&Path)->io::Result<()> {
    let mut graphs=graph_http::GraphTasks::open(dir)?;
    graphs.external=true;
    let socket=std::net::TcpListener::bind((Ipv4Addr::LOCALHOST,0))?;
    socket.set_nonblocking(true)?;
    let host=socket.local_addr()?.to_string();
    let api=Api{host:host.clone(),graphs:Arc::new(Mutex::new(graphs)),store:None,vault:None};
    let app=graph_routes()
        .route("/demo/graph",get(||async{Html(include_str!("../../wex-web/graph.html"))}))
        .route("/demo/graph.js",get(||async{([(header::CONTENT_TYPE,"text/javascript; charset=utf-8")],include_str!("../../wex-web/graph.js"))}))
        .route("/demo/graph-client.js",get(||async{([(header::CONTENT_TYPE,"text/javascript; charset=utf-8")],include_str!("../../wex-web/graph-client.js"))}))
        .layer(middleware::from_fn_with_state(api.clone(),local_only))
        .with_state(api);
    let rt=tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    std::thread::Builder::new().name("graph-web".into()).spawn(move||{
        let result:io::Result<()>=rt.block_on(async{
            axum::serve(TcpListener::from_std(socket)?,app).await
        });
        if let Err(e)=result { eprintln!("graph page stopped: {e}"); }
    })?;
    println!("listening http://{host}");
    io::stdout().flush()
}
