//! Stateless Streamable HTTP. No server-initiated stream or persistent session.
use crate::{client::Client, tools};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::post,
};
use serde_json::{Value as V, json};
use std::sync::Arc;
use tokio::sync::Semaphore;

const VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26"];

#[derive(Clone)]
struct Server {
    client: Arc<Client>,
    port: u16,
    slots: Arc<Semaphore>,
}

fn allowed(h: &HeaderMap, port: u16) -> bool {
    let valid = [format!("127.0.0.1:{port}"), format!("localhost:{port}")];
    let mut hosts = h.get_all(header::HOST).iter();
    let Some(host) = hosts.next().and_then(|v| v.to_str().ok()) else {
        return false;
    };
    if hosts.next().is_some() || !valid.iter().any(|s| s == host) {
        return false;
    }
    let mut origins = h.get_all(header::ORIGIN).iter();
    if let Some(origin) = origins.next() {
        return origins.next().is_none() && origin == format!("http://{host}").as_str();
    }
    true
}

async fn check(State(s): State<Server>, req: Request, next: Next) -> Response {
    let h = req.headers();
    if !allowed(h, s.port) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if let Some(v) = h.get("mcp-protocol-version")
        && !v.to_str().is_ok_and(|v| VERSIONS.contains(&v))
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    if req.method() == axum::http::Method::POST
        && !h
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| {
                v.split(';')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .eq_ignore_ascii_case("application/json")
            })
    {
        return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response();
    }
    let Ok(_permit) = s.slots.try_acquire() else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    next.run(req).await
}
fn err(id: V, code: i32, msg: &str) -> Response {
    Json(json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":msg}})).into_response()
}

async fn rpc(State(s): State<Server>, body: Bytes) -> Response {
    let Ok(mut request) = serde_json::from_slice::<V>(&body) else {
        return err(V::Null, -32700, "Parse error");
    };
    let Some(method) = request["method"].as_str().map(str::to_owned) else {
        return err(V::Null, -32600, "Invalid request");
    };
    if request["jsonrpc"] != "2.0" {
        return err(V::Null, -32600, "Invalid request");
    }
    if request.get("id").is_none() {
        return StatusCode::ACCEPTED.into_response();
    }
    let id = request["id"].take();
    if !id.is_number() && !id.is_string() {
        return err(V::Null, -32600, "Invalid request id");
    }
    let mut p = request["params"].take();
    drop(request);
    drop(body);
    let result = match method.as_str() {
        "initialize" => {
            let version = p["protocolVersion"]
                .as_str()
                .filter(|v| VERSIONS.contains(v))
                .unwrap_or(VERSIONS[0]);
            json!({"protocolVersion":version,"serverInfo":{"name":"dot","version":env!("CARGO_PKG_VERSION")},"capabilities":{"tools":{"listChanged":false}}})
        }
        "ping" => json!({}),
        "tools/list" => tools::list(),
        "tools/call" => {
            let Some(name) = p["name"].as_str().map(str::to_owned) else {
                return err(id, -32602, "Missing tool name");
            };
            let args = p
                .get_mut("arguments")
                .map(V::take)
                .unwrap_or_else(|| json!({}));
            let res = s.client.call(&name, args).await;
            match res {
                Ok(v) => json!({"isError":false,"content":[{"type":"text","text":v.to_string()}]}),
                Err(e) => {
                    json!({"isError":true,"content":[{"type":"text","text":format!("{e:#}")}]})
                }
            }
        }
        _ => return err(id, -32601, "Method not found"),
    };
    Json(json!({"jsonrpc":"2.0","id":id,"result":result})).into_response()
}
pub async fn serve(client: Arc<Client>, port: u16) -> anyhow::Result<()> {
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).await?;
    let port = listener.local_addr()?.port();
    let state = Server {
        client,
        port,
        slots: Arc::new(Semaphore::new(6)),
    };
    let app = Router::new()
        .route("/mcp", post(rpc))
        .layer(DefaultBodyLimit::max(29 * 1024 * 1024))
        .layer(middleware::from_fn_with_state(state.clone(), check))
        .with_state(state);
    println!("http://127.0.0.1:{port}/mcp");
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
