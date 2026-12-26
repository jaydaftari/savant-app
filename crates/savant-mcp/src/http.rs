//! Savant over the network: `savant serve`. The same tools as the MCP server on stdio, for AI apps
//! that can't start a program on this computer — an assistant running on a server, or ChatGPT and
//! Claude connectors. Every request carries one app's key (`Authorization: Bearer svk_…`), and the
//! key decides which app is calling, so what it may see and where (if anywhere) it may add notes.
//! Only each key's SHA-256 is kept (`savant client key`). Keys and permissions are read again on
//! every request, so a new or removed key applies at once, and every call goes to the activity log.
//!
//! - `POST /mcp`: MCP over Streamable HTTP. `/mcp/<key>` too, with the key in the link instead
//!   of a header, for web connectors that can only be given a link.
//! - `GET /api`: the tools and their arguments. `POST /api/<tool>` with the arguments as a JSON
//!   object, for callers that just make HTTP requests; answers `{"ok": true, "text": "…"}`.
//! - `PUT /upload/<token>` (or POST): the file's bytes, to a one-time link add_file gave out
//!   ([`crate::files`]). The link stands in for the key: it works once, briefly, for the app that
//!   asked, into that app's own folder.
//! - `GET /`: whether Savant is running (nothing else, and no key needed).
//!
//! It listens on this computer only (127.0.0.1); a tunnel such as ngrok makes it reachable.

use std::collections::HashMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use http::{HeaderValue, Method, Request, Response, StatusCode, header};
use http_body_util::{BodyExt, Full, Limited, combinators::BoxBody};
use hyper::body::Incoming;
use hyper_util::rt::TokioIo;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use savant_core::Drive;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;

use crate::SavantServer;

type Body = BoxBody<Bytes, Infallible>;
type McpService = StreamableHttpService<SavantServer, LocalSessionManager>;

/// Biggest request body taken over the network: notes have no limit of their own, so this is
/// only there to keep one request from exhausting memory.
pub(crate) const MAX_BODY: usize = 256 * 1024 * 1024;

/// A new app key: `svk_` and 64 hex digits (256 random bits).
pub fn new_key() -> String {
    let mut bytes = [0u8; 32];
    rand::fill(&mut bytes);
    format!("svk_{}", hex(&bytes))
}

/// What's kept of a key: its SHA-256, in hex.
pub fn fingerprint(key: &str) -> String {
    hex(&Sha256::digest(key.trim().as_bytes()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The AI app a key belongs to, if any.
pub fn client_for_key(drive: &Drive, key: &str) -> Option<String> {
    let key = key.trim();
    if !key.starts_with("svk_") {
        return None;
    }
    let wanted = fingerprint(key);
    let config = drive.config().ok()?;
    config.clients.iter().find(|c| c.key_sha256.as_deref() == Some(wanted.as_str())).map(|c| c.id.clone())
}

struct State {
    drive: Drive,
    /// One MCP service per app, so each session is tied to the app whose key opened it.
    mcp: Mutex<HashMap<String, McpService>>,
}

impl State {
    fn mcp_for(&self, client: &str) -> McpService {
        let mut services = self.mcp.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        services
            .entry(client.to_owned())
            .or_insert_with(|| {
                let drive = self.drive.clone();
                let client = client.to_owned();
                // The key is checked on every request (below), so any host name may front this
                // (a tunnel's): DNS rebinding can't get past a key it doesn't have.
                let mut config = StreamableHttpServerConfig::default().disable_allowed_hosts();
                config.max_request_body_bytes = MAX_BODY;
                StreamableHttpService::new(
                    move || Ok(SavantServer::new(drive.clone(), client.clone())),
                    Arc::new(LocalSessionManager::default()),
                    config,
                )
            })
            .clone()
    }
}

/// Serves the drive at `drive_root` on `addr` until the process ends.
pub async fn serve(drive_root: PathBuf, addr: SocketAddr) -> anyhow::Result<()> {
    let drive = Drive::open(&drive_root)?;
    let listener = TcpListener::bind(addr).await?;
    serve_on(listener, drive).await
}

/// Serves `drive` on a listener that's already bound.
pub async fn serve_on(listener: TcpListener, drive: Drive) -> anyhow::Result<()> {
    let state = Arc::new(State { drive, mcp: Mutex::new(HashMap::new()) });
    loop {
        let stream = match listener.accept().await {
            Ok((stream, _)) => stream,
            // Out of file handles, say: the next connection may do better.
            Err(e) => {
                tracing::warn!("could not accept a connection: {e}");
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                continue;
            }
        };
        let state = state.clone();
        tokio::spawn(async move {
            let service = hyper::service::service_fn(move |req: Request<Incoming>| {
                let state = state.clone();
                async move { Ok::<_, Infallible>(handle(&state, req).await) }
            });
            let _ = hyper::server::conn::http1::Builder::new().serve_connection(TokioIo::new(stream), service).await;
        });
    }
}

async fn handle(state: &State, req: Request<Incoming>) -> Response<Body> {
    let path = req.uri().path().trim_end_matches('/').to_owned();
    if path.is_empty() && req.method() == Method::GET {
        return reply(StatusCode::OK, json!({ "ok": true, "text": "Savant is running. Calls need an app key." }));
    }
    if let Some(token) = path.strip_prefix("/upload/") {
        return upload(state, token.to_owned(), req).await;
    }
    // The key: in the link (`/mcp/svk_…`, for web connectors that can't send headers), or as a
    // bearer token.
    let in_link = path.strip_prefix("/mcp/").map(|rest| rest.split('/').next().unwrap_or_default().to_owned());
    let key = in_link.clone().filter(|k| k.starts_with("svk_")).or_else(|| {
        req.headers()
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")))
            .map(str::to_owned)
    });
    let Some(client) = key.and_then(|k| client_for_key(&state.drive, &k)) else {
        let mut response = reply(
            StatusCode::UNAUTHORIZED,
            json!({ "ok": false, "error": "this needs a valid app key: Authorization: Bearer <key> (the drive's owner makes one with `savant client key <app>`)" }),
        );
        response.headers_mut().insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        return response;
    };
    // An app given only its link (`/mcp/<key>`) can use all of it: opened plainly, the link says
    // how to use it; `<link>/api…` is the plain API; anything else on it is MCP.
    let linked = in_link.as_ref().filter(|k| k.starts_with("svk_"));
    let rest = linked.map(|k| path["/mcp/".len() + k.len()..].to_owned());
    let wants_stream = req
        .headers()
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|accept| accept.contains("text/event-stream"));
    if rest.as_deref() == Some("") && req.method() == Method::GET && !wants_stream {
        let link = format!("{}{path}", crate::files::base_url(req.headers()).unwrap_or_default());
        return reply(StatusCode::OK, json!({ "ok": true, "text": how_to_use(&link) }));
    }
    let api = rest.as_deref().is_some_and(|r| r == "/api" || r.starts_with("/api/"));
    if path == "/mcp" || (linked.is_some() && !api) {
        use tower_service::Service;
        let mut service = state.mcp_for(&client);
        return match service.call(req).await {
            Ok(response) => response,
            Err(never) => match never {},
        };
    }
    let server = SavantServer::new(state.drive.clone(), client);
    let path = rest.filter(|_| api).unwrap_or(path);
    if path == "/api" && req.method() == Method::GET {
        let tools: Vec<Value> = SavantServer::tool_router()
            .list_all()
            .into_iter()
            .map(|t| json!({ "name": t.name, "description": t.description, "arguments": t.input_schema }))
            .collect();
        return reply(StatusCode::OK, json!({ "ok": true, "tools": tools }));
    }
    if let Some(tool) = path.strip_prefix("/api/") {
        if req.method() != Method::POST {
            return reply(StatusCode::METHOD_NOT_ALLOWED, json!({ "ok": false, "error": "call tools with POST" }));
        }
        let tool = tool.to_owned();
        let base = crate::files::base_url(req.headers());
        let body = match Limited::new(req.into_body(), MAX_BODY).collect().await {
            Ok(body) => body.to_bytes(),
            Err(_) => {
                return reply(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    json!({ "ok": false, "error": "that request is too big (at most 256 MB)" }),
                );
            }
        };
        let args: Value = if body.iter().all(u8::is_ascii_whitespace) {
            json!({})
        } else {
            match serde_json::from_slice(&body) {
                Ok(args) => args,
                Err(e) => {
                    return reply(
                        StatusCode::BAD_REQUEST,
                        json!({ "ok": false, "error": format!("send the arguments as a JSON object: {e}") }),
                    );
                }
            }
        };
        return match call_tool(&server, &tool, args, base).await {
            Ok(result) => {
                let text = text_of(&result);
                if result.is_error == Some(true) {
                    reply(StatusCode::OK, json!({ "ok": false, "error": text }))
                } else {
                    let mut body = json!({ "ok": true, "text": text });
                    // Pictures (get_original on a photo), base64 like MCP sends them.
                    let images: Vec<Value> = result
                        .content
                        .iter()
                        .filter_map(|block| match block {
                            ContentBlock::Image(image) => Some(json!({ "type": image.mime_type, "data": image.data })),
                            _ => None,
                        })
                        .collect();
                    if !images.is_empty() {
                        body["images"] = Value::Array(images);
                    }
                    reply(StatusCode::OK, body)
                }
            }
            Err((status, error)) => reply(status, json!({ "ok": false, "error": error })),
        };
    }
    reply(
        StatusCode::NOT_FOUND,
        json!({ "ok": false, "error": "nothing here: use /mcp, GET /api or POST /api/<tool>" }),
    )
}

/// What an app given only its link is told when it opens it: enough to use Savant without MCP.
fn how_to_use(link: &str) -> String {
    format!(
        "This link opens the owner's Savant drive to one app. Keep it private: it carries the app's key.\n\n\
         MCP apps: connect to this link.\n\n\
         Any other app, with plain HTTP requests:\n\
         - GET {link}/api lists the tools and their arguments.\n\
         - POST {link}/api/<tool> with the arguments as a JSON object. It answers {{\"ok\": true, \"text\": \"…\"}}.\n\n\
         For example:\n\
         - POST {link}/api/get_permissions with {{}}: what this app may read, and where it may add files.\n\
         - POST {link}/api/grep with {{\"pattern\": \"invoice\"}}: search the text of everything it may read.\n\
         - POST {link}/api/add_note with {{\"title\": \"…\", \"text\": \"…\", \"folder\": \"/vault/folder\"}}: save a note.\n\
         - POST {link}/api/add_file with {{\"name\": \"resume.pdf\", \"base64\": \"…\", \"folder\": \"/vault/folder\"}}: save a file of any type.\n\n\
         It can add files where the owner allowed, and never change or delete anything."
    )
}

/// Runs one tool the way the MCP server does (same permissions, same activity log).
async fn call_tool(
    server: &SavantServer,
    tool: &str,
    args: Value,
    base: Option<String>,
) -> Result<CallToolResult, (StatusCode, String)> {
    fn parse<T: DeserializeOwned>(args: Value) -> Result<Parameters<T>, (StatusCode, String)> {
        serde_json::from_value(args)
            .map(Parameters)
            .map_err(|e| (StatusCode::BAD_REQUEST, format!("bad arguments: {e}")))
    }
    let result = match tool {
        "ls" => server.ls(parse(args)?).await,
        "find" => server.find(parse(args)?).await,
        "find_person" => server.find_person(parse(args)?).await,
        "cat" => server.cat(parse(args)?).await,
        "grep" => server.grep(parse(args)?).await,
        "recall" => server.recall(parse(args)?).await,
        "tally" => server.tally(parse(args)?).await,
        "stat" => server.stat(parse(args)?).await,
        "get_original" => server.get_original(parse(args)?).await,
        "add_note" => server.add_note(parse(args)?).await,
        "add_file" => {
            let Parameters(args) = parse(args)?;
            server.add_file_from(args, base).await
        }
        "get_permissions" => server.get_permissions().await,
        other => return Err((StatusCode::NOT_FOUND, format!("there's no tool called {other:?}; GET /api lists them"))),
    };
    result.map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.message.to_string()))
}

/// A file sent to an upload link: saved into the folder of the app the link was made for.
async fn upload(state: &State, token: String, req: Request<Incoming>) -> Response<Body> {
    if !matches!(*req.method(), Method::PUT | Method::POST) {
        return reply(
            StatusCode::METHOD_NOT_ALLOWED,
            json!({ "ok": false, "error": "send the file with PUT: curl -T <file> <link>" }),
        );
    }
    // A form (curl -F) would be saved as the form, not the file: say so before the link is used up.
    let form = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|t| t.starts_with("multipart/"));
    if form {
        return reply(
            StatusCode::BAD_REQUEST,
            json!({ "ok": false, "error": "send the file's bytes as they are, not as a form: curl -T <file> <link> (the link still works)" }),
        );
    }
    let Some((client, name, folder)) = crate::files::take_upload(&state.drive, &token) else {
        return reply(
            StatusCode::NOT_FOUND,
            json!({ "ok": false, "error": "this upload link has expired or was already used: call add_file again for a new one" }),
        );
    };
    let bytes = match Limited::new(req.into_body(), MAX_BODY).collect().await {
        Ok(body) => body.to_bytes(),
        Err(_) => {
            return reply(
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({ "ok": false, "error": "that file is too big (at most 256 MB)" }),
            );
        }
    };
    let drive = state.drive.clone();
    let saved = tokio::task::spawn_blocking(move || {
        let size = savant_core::format::bytes(bytes.len() as u64);
        let mut event =
            savant_core::activity::Event::new(&client, "add_file", format!("add_file {name:?} ({size}, uploaded)"));
        let result = savant_core::notes::add_file(&drive, &client, &name, &bytes, folder.as_deref());
        match &result {
            Ok(path) => event.paths = vec![path.to_string()],
            Err(e) => event.error = Some(e.to_string()),
        }
        if let Err(e) = savant_core::activity::record(&drive, event) {
            tracing::warn!("could not write the activity log: {e}");
        }
        result.map(|path| format!("Saved the file as {path} ({size})"))
    })
    .await;
    match saved {
        Ok(Ok(text)) => reply(StatusCode::OK, json!({ "ok": true, "text": text })),
        Ok(Err(e)) => reply(StatusCode::BAD_REQUEST, json!({ "ok": false, "error": e.to_string() })),
        Err(e) => reply(StatusCode::INTERNAL_SERVER_ERROR, json!({ "ok": false, "error": e.to_string() })),
    }
}

fn text_of(result: &CallToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text(text) => Some(text.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn reply(status: StatusCode, body: Value) -> Response<Body> {
    let mut response = Response::new(Full::new(Bytes::from(body.to_string())).boxed());
    *response.status_mut() = status;
    response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn find_person_is_routed_and_logged_without_logging_image_bytes() {
        let dir = tempfile::tempdir().expect("dir");
        let drive = savant_core::Drive::init(dir.path()).expect("drive");
        let mut config = drive.config().expect("config");
        config.clients.push(savant_core::ClientDef {
            id: "test".into(),
            name: "Test".into(),
            allow: vec!["/personal".into()],
            ..Default::default()
        });
        drive.save_config(&config).expect("save");
        let server = SavantServer::new(drive.clone(), "test");
        let result = call_tool(&server, "find_person", json!({"image":"not-a-photo"}), None).await.expect("routed");
        assert_eq!(result.is_error, Some(true));
        let log = savant_core::activity::recent(&drive, None, 10).expect("log");
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].tool, "find_person");
        assert!(!serde_json::to_string(&log).expect("json").contains("not-a-photo"));
        let result = call_tool(&server, "find_person", json!({"path":"/work/hidden.png"}), None).await.expect("routed");
        assert_eq!(result.is_error, Some(true));
        assert!(serde_json::to_string(&result).expect("json").contains("not found"));
    }

    #[test]
    fn keys_are_long_random_and_kept_only_as_a_fingerprint() {
        let (a, b) = (new_key(), new_key());
        assert_ne!(a, b);
        assert!(a.starts_with("svk_") && a.len() == 4 + 64);
        assert_eq!(fingerprint(&a).len(), 64);
        assert_ne!(fingerprint(&a), a);
        assert_eq!(fingerprint(&format!(" {a}\n")), fingerprint(&a));
    }
}
