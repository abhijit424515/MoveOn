use crate::store::{Session, Store, TaskUpdate};
use crate::util;
use serde::Deserialize;
use std::error::Error;
use std::io::Read;
use std::net::IpAddr;
use tiny_http::{Header, Method, Request, Response, Server};

const INDEX_HTML: &str = include_str!("../assets/index.html");
const MAX_BODY: u64 = 1 << 20;

#[derive(Default, Deserialize)]
struct PostBody {
    #[serde(flatten)]
    task: TaskUpdate,
    session_name: Option<String>,
    cwd: Option<String>,
    profile: Option<String>,
}

struct Reply {
    code: u16,
    content_type: &'static str,
    body: Vec<u8>,
}

impl Reply {
    fn json(code: u16, value: serde_json::Value) -> Reply {
        Reply {
            code,
            content_type: "application/json",
            body: value.to_string().into_bytes(),
        }
    }

    fn error(code: u16, message: impl Into<String>) -> Reply {
        Reply::json(code, serde_json::json!({ "error": message.into() }))
    }

    fn ok(changed: usize) -> Reply {
        Reply::json(200, serde_json::json!({ "ok": true, "changed": changed }))
    }
}

fn page() -> Reply {
    Reply {
        code: 200,
        content_type: "text/html; charset=utf-8",
        body: INDEX_HTML.as_bytes().to_vec(),
    }
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("static header")
}

fn header_value<'a>(req: &'a Request, name: &'static str) -> Option<&'a str> {
    req.headers()
        .iter()
        .find(|h| h.field.equiv(name))
        .map(|h| h.value.as_str())
}

fn host_allowed(req: &Request) -> bool {
    let Some(host) = header_value(req, "Host") else {
        return true;
    };
    let name = if host.starts_with('[') {
        host.split(']')
            .next()
            .map(|h| format!("{h}]"))
            .unwrap_or_default()
    } else {
        host.split(':').next().unwrap_or("").to_string()
    };
    matches!(
        name.to_ascii_lowercase().as_str(),
        "127.0.0.1" | "localhost" | "[::1]"
    )
}

fn read_body(req: &mut Request) -> Result<PostBody, Reply> {
    let is_json = header_value(req, "Content-Type")
        .map(|v| {
            v.trim()
                .to_ascii_lowercase()
                .starts_with("application/json")
        })
        .unwrap_or(false);
    if !is_json {
        return Err(Reply::error(415, "Content-Type must be application/json"));
    }
    let mut raw = Vec::new();
    req.as_reader()
        .take(MAX_BODY)
        .read_to_end(&mut raw)
        .map_err(|e| Reply::error(400, e.to_string()))?;
    if raw.iter().all(u8::is_ascii_whitespace) {
        return Ok(PostBody::default());
    }
    serde_json::from_slice(&raw).map_err(|e| Reply::error(400, format!("bad JSON: {e}")))
}

fn http_session(id: &str, body: &mut PostBody) -> Session {
    let cwd = body.cwd.take();
    Session {
        id: id.to_string(),
        name: body.session_name.take(),
        fallback_name: cwd
            .as_deref()
            .and_then(util::basename)
            .unwrap_or_else(|| id.to_string()),
        cwd,
        profile: body
            .profile
            .take()
            .unwrap_or_else(|| crate::DEFAULT_PROFILE.into()),
    }
}

fn db_reply<T>(r: rusqlite::Result<T>, ok: impl FnOnce(T) -> Reply) -> Reply {
    match r {
        Ok(v) => ok(v),
        Err(e) => Reply::error(500, e.to_string()),
    }
}

fn route(store: &mut Store, req: &mut Request) -> Reply {
    let path = req
        .url()
        .split(['?', '#'])
        .next()
        .unwrap_or("/")
        .to_string();
    let segments: Vec<String> = path
        .split('/')
        .filter(|s| !s.is_empty())
        .map(util::percent_decode)
        .collect();
    let parts: Vec<&str> = segments.iter().map(String::as_str).collect();
    let method = req.method().clone();
    match (&method, parts.as_slice()) {
        (Method::Get | Method::Head, [] | ["index.html"]) => page(),
        (Method::Get | Method::Head, [profile])
            if store
                .profiles()
                .is_ok_and(|known| known.iter().any(|p| p == profile)) =>
        {
            page()
        }
        (Method::Get, ["api", "state", profile]) => match store.snapshot(Some(profile)) {
            Ok(snap) => Reply {
                code: 200,
                content_type: "application/json",
                body: serde_json::to_vec(&snap).unwrap_or_default(),
            },
            Err(e) => Reply::error(500, e.to_string()),
        },
        (Method::Post, ["api", "tasks", sid, key]) => {
            let mut body = match read_body(req) {
                Ok(b) => b,
                Err(r) => return r,
            };
            let session = http_session(sid, &mut body);
            db_reply(store.set_task(&session, key, &body.task), |_| Reply::ok(1))
        }
        (
            Method::Post,
            [
                "api",
                "tasks",
                sid,
                key,
                action @ ("done" | "fail" | "cancel"),
            ],
        ) => {
            let mut body = match read_body(req) {
                Ok(b) => b,
                Err(r) => return r,
            };
            let status = match *action {
                "done" => "done",
                "fail" => "failed",
                _ => "cancelled",
            };
            let session = http_session(sid, &mut body);
            db_reply(
                store.finish_task(&session, key, status, body.task.note.as_deref()),
                |_| Reply::ok(1),
            )
        }
        (Method::Delete, ["api", "tasks", sid, key]) => {
            db_reply(store.delete_task(sid, key), Reply::ok)
        }
        (Method::Delete, ["api", "sessions", sid]) => {
            db_reply(store.delete_session(sid), Reply::ok)
        }
        (Method::Delete, ["api", "finished", profile]) => {
            db_reply(store.delete_finished_in_profile(profile), Reply::ok)
        }
        (_, ["api", ..]) | (_, [] | ["index.html"]) => Reply::error(405, "method not allowed"),
        _ => Reply::error(404, "not found"),
    }
}

pub fn serve(host: &str, port: u16) -> Result<(), Box<dyn Error>> {
    let server =
        Server::http((host, port)).map_err(|e| format!("cannot bind {host}:{port}: {e}"))?;
    let mut store = Store::open()?;
    let check_host = host
        .parse::<IpAddr>()
        .map(|ip| ip.is_loopback())
        .unwrap_or(host == "localhost");
    eprintln!("move on board on http://{host}:{port}");
    for mut req in server.incoming_requests() {
        let reply = if check_host && !host_allowed(&req) {
            Reply::error(403, "forbidden host")
        } else {
            route(&mut store, &mut req)
        };
        let response = Response::from_data(reply.body)
            .with_status_code(reply.code)
            .with_header(header("Content-Type", reply.content_type))
            .with_header(header("Cache-Control", "no-store"));
        let _ = req.respond(response);
    }
    Ok(())
}
