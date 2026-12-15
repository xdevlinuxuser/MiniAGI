//! MiniAGI Web: a local browser chat served by the binary.
//!
//! `miniagi web` starts a small HTTP/1.1 server on localhost, serves an
//! embedded single-page chat client, and bridges browser requests to the same
//! `Agent` used by the terminal. Responses are streamed to the browser as
//! Server-Sent Events, including tool starts, tool results, warnings, and
//! permission prompts.
//!
//! The server is deliberately dependency-free and binds to `127.0.0.1` by
//! default. A per-run access token protects the API; pass `--bind 0.0.0.0`
//! only on a trusted network.

use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::thread;
use std::time::Duration;

use crate::agent::{Agent, Event};
use crate::app::App;
use crate::history;
use crate::interrupt;
use crate::permissions::{describe_call, ConfirmOutcome};
use crate::session::{Session, Usage};
use crate::ui::UI;
use crate::utils::truncate;

const INDEX_HTML: &str = include_str!("web_assets/index.html");
const APP_CSS: &str = include_str!("web_assets/app.css");
const APP_JS: &str = include_str!("web_assets/app.js");
const FAVICON_SVG: &str = include_str!("web_assets/favicon.svg");

const CSP: &str = "default-src 'self'; img-src 'self' data: https:; style-src 'self' 'unsafe-inline'; script-src 'self'; connect-src 'self'; font-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'";

#[derive(Debug, Clone)]
pub struct WebConfig {
    pub bind: String,
    pub port: u16,
    pub open: bool,
    pub continue_session: bool,
    pub token: Option<String>,
    pub reflect: bool,
}

/// Shared browser hooks used while the app is being built. The permission
/// closure must exist before `PermissionManager`, so this is separate from the
/// server state that owns the app.
#[derive(Clone)]
pub struct WebHooks {
    events: Arc<Mutex<Option<Sender<WebEvent>>>>,
    pending: Arc<Mutex<HashMap<String, Sender<ConfirmOutcome>>>>,
}

impl WebHooks {
    pub fn new() -> Self {
        Self {
            events: Arc::new(Mutex::new(None)),
            pending: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Permission callback for `ask` mode. It publishes a permission event to
    /// the active browser stream and waits for the page to answer.
    pub fn confirm_handler(
        &self,
    ) -> Arc<dyn Fn(&str, &Value, bool) -> ConfirmOutcome + Send + Sync> {
        let hooks = self.clone();
        Arc::new(move |tool, args, dangerous| hooks.ask(tool, args, dangerous))
    }

    fn ask(&self, tool: &str, args: &Value, dangerous: bool) -> ConfirmOutcome {
        let id = uuid::Uuid::new_v4().to_string();
        let (sender, receiver) = mpsc::channel();
        self.pending.lock().unwrap().insert(id.clone(), sender);

        let sent = {
            let events = self.events.lock().unwrap();
            events.as_ref().is_some_and(|events| {
                events
                    .send(WebEvent::Permission {
                        id: id.clone(),
                        tool: tool.to_string(),
                        description: describe_call(tool, args, 900),
                        dangerous,
                    })
                    .is_ok()
            })
        };
        if !sent {
            self.pending.lock().unwrap().remove(&id);
            return ConfirmOutcome::Deny;
        }

        let outcome = receiver
            .recv_timeout(Duration::from_secs(600))
            .unwrap_or(ConfirmOutcome::Deny);
        self.pending.lock().unwrap().remove(&id);
        outcome
    }

    fn resolve(&self, id: &str, decision: &str) -> bool {
        let sender = self.pending.lock().unwrap().remove(id);
        let Some(sender) = sender else {
            return false;
        };
        let outcome = match decision {
            "always" => ConfirmOutcome::Always,
            "allow" => ConfirmOutcome::Allow,
            _ => ConfirmOutcome::Deny,
        };
        sender.send(outcome).is_ok()
    }

    /// Deny every outstanding permission request, used when the browser asks
    /// to cancel a run while a tool prompt is open.
    fn cancel_pending(&self) {
        let pending = std::mem::take(&mut *self.pending.lock().unwrap());
        for (_, sender) in pending {
            let _ = sender.send(ConfirmOutcome::Deny);
        }
    }
}

impl Default for WebHooks {
    fn default() -> Self {
        Self::new()
    }
}

struct WebState {
    app: Arc<App>,
    hooks: WebHooks,
    token: String,
    session: Mutex<Session>,
    run_lock: Mutex<()>,
    busy: AtomicBool,
    reflect: bool,
}

enum WebEvent {
    Assistant(String),
    ToolStart {
        name: String,
        args: String,
    },
    ToolEnd {
        name: String,
        ok: bool,
        output: String,
    },
    Usage(Usage),
    Step(u32),
    Warning(String),
    Reflection(String),
    Permission {
        id: String,
        tool: String,
        description: String,
        dangerous: bool,
    },
    Done(Value),
    Error {
        message: String,
        cancelled: bool,
    },
}

impl WebEvent {
    fn from_agent(event: Event) -> Self {
        match event {
            Event::Assistant(text) => Self::Assistant(text),
            Event::ToolStart { name, args } => Self::ToolStart { name, args },
            Event::ToolEnd { name, ok, output } => Self::ToolEnd { name, ok, output },
            Event::Usage(usage) => Self::Usage(usage),
            Event::Step(step) => Self::Step(step),
            Event::Warning(text) => Self::Warning(text),
            Event::Reflection(text) => Self::Reflection(text),
        }
    }

    fn encode(self) -> (&'static str, Value) {
        match self {
            Self::Assistant(text) => ("assistant", json!({ "text": text })),
            Self::ToolStart { name, args } => ("tool_start", json!({ "name": name, "args": args })),
            Self::ToolEnd { name, ok, output } => (
                "tool_end",
                json!({ "name": name, "ok": ok, "output": output }),
            ),
            Self::Usage(usage) => (
                "usage",
                json!({
                    "prompt_tokens": usage.prompt_tokens,
                    "completion_tokens": usage.completion_tokens,
                    "total_tokens": usage.total_tokens,
                }),
            ),
            Self::Step(step) => ("step", json!({ "step": step })),
            Self::Warning(text) => ("warning", json!({ "text": text })),
            Self::Reflection(text) => ("reflection", json!({ "text": text })),
            Self::Permission {
                id,
                tool,
                description,
                dangerous,
            } => (
                "permission",
                json!({
                    "id": id,
                    "tool": tool,
                    "description": description,
                    "dangerous": dangerous,
                }),
            ),
            Self::Done(value) => ("done", value),
            Self::Error { message, cancelled } => (
                "error",
                json!({ "message": message, "cancelled": cancelled }),
            ),
        }
    }
}

pub fn run(app: Arc<App>, ui: UI, hooks: WebHooks, config: WebConfig) -> Result<()> {
    let token = config
        .token
        .clone()
        .filter(|token| !token.trim().is_empty())
        .or_else(|| {
            std::env::var("MINIAGI_WEB_TOKEN")
                .ok()
                .filter(|token| !token.trim().is_empty())
        })
        .unwrap_or_else(new_token);

    let session = if config.continue_session {
        app.sessions.latest().unwrap_or(app.sessions.create(
            "web",
            &app.provider_label(),
            &app.model(),
        )?)
    } else {
        app.sessions
            .create("web", &app.provider_label(), &app.model())?
    };

    let state = Arc::new(WebState {
        app,
        hooks,
        token: token.clone(),
        session: Mutex::new(session),
        run_lock: Mutex::new(()),
        busy: AtomicBool::new(false),
        reflect: config.reflect,
    });

    let listener = TcpListener::bind((config.bind.as_str(), config.port)).with_context(|| {
        format!(
            "cannot bind MiniAGI Web to {}:{} (is another process using the port?)",
            config.bind, config.port
        )
    })?;
    let local = listener.local_addr()?;
    let url = format!(
        "http://{}/?token={}",
        display_host(local, &config.bind),
        urlencoding::encode(&token)
    );

    println!();
    ui.success(&format!(
        "MiniAGI Web {} is live",
        env!("CARGO_PKG_VERSION")
    ));
    ui.info(&format!("URL:      {url}"));
    ui.info(&format!("Token:    {token}"));
    ui.info(&format!(
        "Provider: {} · {} · mode {}",
        state.app.provider_label(),
        state.app.model(),
        state.app.permission_mode()
    ));
    ui.info(&format!("Home:     {}", state.app.home.display()));
    ui.info(&format!("Bind:     {local}"));
    if config.bind != "127.0.0.1" && config.bind != "localhost" {
        ui.warn(
            "This server is reachable beyond localhost. The access token is the only gate; use a trusted network.",
        );
    }
    ui.info("Press Ctrl+C to stop.");
    println!();

    if config.open {
        if let Err(error) = open_browser(&url) {
            ui.warn(&format!("could not open a browser automatically: {error}"));
        }
    }

    serve(listener, state, None)
}

fn serve(listener: TcpListener, state: Arc<WebState>, stop: Option<Arc<AtomicBool>>) -> Result<()> {
    listener.set_nonblocking(true)?;
    loop {
        if stop
            .as_ref()
            .is_some_and(|stop| stop.load(Ordering::SeqCst))
        {
            break;
        }
        match listener.accept() {
            Ok((stream, _peer)) => {
                let state = state.clone();
                thread::spawn(move || {
                    if let Err(error) = handle_connection(stream, &state) {
                        eprintln!("miniagi web: connection error: {error}");
                    }
                });
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(25));
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error).context("web server stopped accepting connections"),
        }
    }
    Ok(())
}

fn handle_connection(mut stream: TcpStream, state: &Arc<WebState>) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    stream.set_write_timeout(Some(Duration::from_secs(30)))?;

    let request = match read_request(&mut stream) {
        Ok(request) => request,
        Err(error) => {
            return respond_json(
                &mut stream,
                400,
                &json!({ "error": format!("bad request: {error}") }),
            );
        }
    };

    if !origin_allowed(&request) {
        return respond_json(
            &mut stream,
            403,
            &json!({ "error": "cross-origin request blocked" }),
        );
    }

    match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/") => {
            let mut extra = vec![("Content-Security-Policy", CSP)];
            let cookie;
            if request
                .query
                .get("token")
                .is_some_and(|token| constant_eq(token, &state.token))
            {
                cookie = format!(
                    "miniagi_token={}; Path=/; HttpOnly; SameSite=Strict; Max-Age=604800",
                    state.token
                );
                extra.push(("Set-Cookie", cookie.as_str()));
            }
            write_response(
                &mut stream,
                200,
                "OK",
                "text/html; charset=utf-8",
                INDEX_HTML.as_bytes(),
                &extra,
            )
        }
        ("GET", "/app.css") => write_response(
            &mut stream,
            200,
            "OK",
            "text/css; charset=utf-8",
            APP_CSS.as_bytes(),
            &[],
        ),
        ("GET", "/app.js") => write_response(
            &mut stream,
            200,
            "OK",
            "application/javascript; charset=utf-8",
            APP_JS.as_bytes(),
            &[],
        ),
        ("GET", "/favicon.svg") => write_response(
            &mut stream,
            200,
            "OK",
            "image/svg+xml",
            FAVICON_SVG.as_bytes(),
            &[],
        ),
        ("GET", "/api/status") => {
            if !authorized(&request, state) {
                return unauthorized(&mut stream);
            }
            respond_json(&mut stream, 200, &status_json(state))
        }
        ("GET", "/api/sessions") => {
            if !authorized(&request, state) {
                return unauthorized(&mut stream);
            }
            respond_json(&mut stream, 200, &sessions_json(state))
        }
        ("POST", "/api/chat") => handle_chat(stream, &request, state),
        ("POST", "/api/new") => handle_new(stream, &request, state),
        ("POST", "/api/resume") => handle_resume(stream, &request, state),
        ("POST", "/api/cancel") => handle_cancel(stream, &request, state),
        ("POST", "/api/permission") => handle_permission(stream, &request, state),
        _ => respond_json(&mut stream, 404, &json!({ "error": "not found" })),
    }
}

fn handle_chat(
    mut stream: TcpStream,
    request: &Request,
    state: &Arc<WebState>,
) -> std::io::Result<()> {
    if !authorized(request, state) {
        return unauthorized(&mut stream);
    }
    let body = parse_body(request);
    let message = body
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if message.is_empty() {
        return respond_json(&mut stream, 400, &json!({ "error": "message is required" }));
    }

    let _run = match try_run_lock(state) {
        Some(guard) => guard,
        None => {
            return respond_json(
                &mut stream,
                409,
                &json!({ "error": "MiniAGI is already answering. Wait for it to finish or press Stop." }),
            );
        }
    };

    state.busy.store(true, Ordering::SeqCst);
    let _busy = BusyGuard { state };
    write_sse_headers(&mut stream)?;

    let (sender, receiver) = mpsc::channel::<WebEvent>();
    let writer = thread::spawn(move || {
        let mut stream = stream;
        while let Ok(event) = receiver.recv() {
            let (name, data) = event.encode();
            if write_sse(&mut stream, name, &data).is_err() {
                break;
            }
        }
    });

    let _sink = SinkGuard::install(&state.hooks, sender.clone());
    interrupt::activate();
    interrupt::begin();
    let _interrupt = InterruptGuard;

    let mut session = state.session.lock().unwrap().clone();
    if session.meta.title == "web" || session.meta.title == "chat" {
        session.meta.title = message.chars().take(60).collect();
        let _ = session.save_meta();
    }
    let todos = Arc::new(Mutex::new(session.meta.todos.clone()));
    let mut agent = Agent::new(state.app.clone(), session, todos, 0, state.reflect);
    let event_sender = sender.clone();
    agent.set_event_handler(Box::new(move |event| {
        let _ = event_sender.send(WebEvent::from_agent(event));
    }));

    let result = std::panic::catch_unwind(AssertUnwindSafe(|| agent.run(&message)))
        .unwrap_or_else(|_| Err(anyhow::anyhow!("MiniAGI panicked while answering")));
    let cancelled = interrupt::cancelled();

    let mut session = agent.session().clone();
    let history_error = history::sync(&state.app.home, &mut session)
        .err()
        .map(|error| format!("{error:#}"));
    let _ = session.save_meta();
    *state.session.lock().unwrap() = session.clone();

    let done = json!({
        "text": result.as_deref().unwrap_or(""),
        "cancelled": cancelled,
        "session": session_meta_json(&session),
        "messages": messages_json(&session),
        "usage": &session.meta.usage,
        "history_error": history_error,
    });
    match &result {
        Ok(_) => {}
        Err(_) if cancelled => {
            let _ = sender.send(WebEvent::Error {
                message: "Response cancelled.".to_string(),
                cancelled: true,
            });
        }
        Err(error) => {
            let _ = sender.send(WebEvent::Error {
                message: format!("{error:#}"),
                cancelled: false,
            });
        }
    }
    let _ = sender.send(WebEvent::Done(done));

    // The writer must see the channel close, so drop every sender before the
    // join: the original, the sink's clone, and the agent's event closure.
    drop(agent);
    drop(_sink);
    drop(sender);
    let _ = writer.join();
    Ok(())
}

fn handle_new(
    mut stream: TcpStream,
    request: &Request,
    state: &Arc<WebState>,
) -> std::io::Result<()> {
    if !authorized(request, state) {
        return unauthorized(&mut stream);
    }
    let body = parse_body(request);
    let title = body
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .unwrap_or("web");
    let _run = match try_run_lock(state) {
        Some(guard) => guard,
        None => {
            return respond_json(
                &mut stream,
                409,
                &json!({ "error": "MiniAGI is still answering. Stop it before starting a new chat." }),
            );
        }
    };
    let session =
        match state
            .app
            .sessions
            .create(title, &state.app.provider_label(), &state.app.model())
        {
            Ok(session) => session,
            Err(error) => {
                return respond_json(
                    &mut stream,
                    500,
                    &json!({ "error": format!("could not create session: {error}") }),
                );
            }
        };
    *state.session.lock().unwrap() = session;
    respond_json(&mut stream, 200, &status_json(state))
}

fn handle_resume(
    mut stream: TcpStream,
    request: &Request,
    state: &Arc<WebState>,
) -> std::io::Result<()> {
    if !authorized(request, state) {
        return unauthorized(&mut stream);
    }
    let body = parse_body(request);
    let Some(id) = body.get("id").and_then(Value::as_str) else {
        return respond_json(
            &mut stream,
            400,
            &json!({ "error": "session id is required" }),
        );
    };
    let _run = match try_run_lock(state) {
        Some(guard) => guard,
        None => {
            return respond_json(
                &mut stream,
                409,
                &json!({ "error": "MiniAGI is still answering. Stop it before resuming another session." }),
            );
        }
    };
    let session = match state.app.sessions.load(id) {
        Ok(session) => session,
        Err(error) => {
            return respond_json(
                &mut stream,
                404,
                &json!({ "error": format!("could not load session '{id}': {error}") }),
            );
        }
    };
    *state.session.lock().unwrap() = session;
    respond_json(&mut stream, 200, &status_json(state))
}

fn handle_cancel(
    mut stream: TcpStream,
    request: &Request,
    state: &Arc<WebState>,
) -> std::io::Result<()> {
    if !authorized(request, state) {
        return unauthorized(&mut stream);
    }
    if state.busy.load(Ordering::SeqCst) {
        state.hooks.cancel_pending();
        interrupt::cancel();
    }
    respond_json(
        &mut stream,
        200,
        &json!({ "ok": true, "busy": state.busy.load(Ordering::SeqCst) }),
    )
}

fn handle_permission(
    mut stream: TcpStream,
    request: &Request,
    state: &Arc<WebState>,
) -> std::io::Result<()> {
    if !authorized(request, state) {
        return unauthorized(&mut stream);
    }
    let body = parse_body(request);
    let id = body.get("id").and_then(Value::as_str).unwrap_or("");
    let decision = body
        .get("decision")
        .and_then(Value::as_str)
        .unwrap_or("deny");
    if id.is_empty() || !matches!(decision, "allow" | "always" | "deny") {
        return respond_json(
            &mut stream,
            400,
            &json!({ "error": "id and decision (allow, always, deny) are required" }),
        );
    }
    if state.hooks.resolve(id, decision) {
        respond_json(&mut stream, 200, &json!({ "ok": true }))
    } else {
        respond_json(
            &mut stream,
            404,
            &json!({ "error": "permission request is no longer pending" }),
        )
    }
}

fn try_run_lock(state: &WebState) -> Option<MutexGuard<'_, ()>> {
    match state.run_lock.try_lock() {
        Ok(guard) => Some(guard),
        Err(TryLockError::WouldBlock) => None,
        Err(TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
    }
}

fn status_json(state: &WebState) -> Value {
    let session = state.session.lock().unwrap();
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "provider": state.app.provider_label(),
        "model": state.app.model(),
        "mode": state.app.permission_mode(),
        "home": state.app.home.display().to_string(),
        "cwd": state.app.cwd().display().to_string(),
        "busy": state.busy.load(Ordering::SeqCst),
        "session": session_meta_json(&session),
        "messages": messages_json(&session),
    })
}

fn sessions_json(state: &WebState) -> Value {
    let sessions: Vec<Value> = state
        .app
        .sessions
        .list()
        .into_iter()
        .take(30)
        .map(|meta| {
            json!({
                "id": meta.id,
                "title": meta.title,
                "updated": meta.updated,
                "provider": meta.provider,
                "model": meta.model,
            })
        })
        .collect();
    json!({ "sessions": sessions })
}

fn session_meta_json(session: &Session) -> Value {
    json!({
        "id": session.id,
        "title": session.meta.title,
        "created": session.meta.created,
        "updated": session.meta.updated,
        "provider": session.meta.provider,
        "model": session.meta.model,
        "messages": session.messages.len(),
        "usage": &session.meta.usage,
        "todos": &session.meta.todos,
    })
}

fn messages_json(session: &Session) -> Value {
    let mut messages = Vec::new();
    for message in &session.messages {
        match message.role.as_str() {
            "user" => messages.push(json!({
                "role": "user",
                "content": message.content,
                "ts": message.ts,
            })),
            "assistant" => {
                if !message.content.trim().is_empty() {
                    messages.push(json!({
                        "role": "assistant",
                        "content": message.content,
                        "ts": message.ts,
                    }));
                }
                for call in &message.tool_calls {
                    let args = serde_json::to_string(&call.arguments).unwrap_or_default();
                    messages.push(json!({
                        "role": "tool_call",
                        "name": call.name,
                        "args": truncate(&args, 1200),
                    }));
                }
            }
            "tool" => messages.push(json!({
                "role": "tool",
                "name": message.name.clone().unwrap_or_else(|| "tool".to_string()),
                "content": truncate(&message.content, 4000),
                "ok": !message.content.starts_with("Error:"),
                "ts": message.ts,
            })),
            _ => {}
        }
    }
    Value::Array(messages)
}

fn parse_body(request: &Request) -> Value {
    if request.body.is_empty() {
        return json!({});
    }
    serde_json::from_slice(&request.body).unwrap_or_else(|_| json!({}))
}

fn authorized(request: &Request, state: &WebState) -> bool {
    let token = &state.token;
    if request
        .query
        .get("token")
        .is_some_and(|candidate| constant_eq(candidate, token))
    {
        return true;
    }
    if request
        .headers
        .get("x-miniagi-token")
        .is_some_and(|candidate| constant_eq(candidate, token))
    {
        return true;
    }
    request
        .headers
        .get("cookie")
        .map(|cookie| {
            cookie.split(';').any(|part| {
                part.trim()
                    .strip_prefix("miniagi_token=")
                    .is_some_and(|candidate| constant_eq(candidate, token))
            })
        })
        .unwrap_or(false)
}

fn unauthorized(stream: &mut TcpStream) -> std::io::Result<()> {
    respond_json(
        stream,
        401,
        &json!({ "error": "unauthorized: open the URL printed by miniagi web" }),
    )
}

fn origin_allowed(request: &Request) -> bool {
    if request
        .headers
        .get("sec-fetch-site")
        .is_some_and(|site| site.eq_ignore_ascii_case("cross-site"))
    {
        return false;
    }
    let Some(origin) = request.headers.get("origin") else {
        return true;
    };
    if origin == "null" {
        return false;
    }
    let Some(host) = origin
        .split_once("://")
        .and_then(|(_, rest)| rest.split('/').next())
    else {
        return false;
    };
    request
        .headers
        .get("host")
        .is_some_and(|request_host| host.eq_ignore_ascii_case(request_host))
}

fn constant_eq(left: &str, right: &str) -> bool {
    let left = left.as_bytes();
    let right = right.as_bytes();
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (a, b) in left.iter().zip(right) {
        difference |= *a ^ *b;
    }
    difference == 0
}

fn new_token() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

fn display_host(local: SocketAddr, bind: &str) -> String {
    let host = match bind {
        "0.0.0.0" | "::" | "[::]" => "127.0.0.1".to_string(),
        _ => local.ip().to_string(),
    };
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{}", local.port())
    } else {
        format!("{host}:{}", local.port())
    }
}

fn open_browser(url: &str) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    let mut command = std::process::Command::new("open");
    #[cfg(target_os = "windows")]
    let mut command = {
        let mut command = std::process::Command::new("cmd");
        command.args(["/C", "start", ""]);
        command
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut command = std::process::Command::new("xdg-open");

    command
        .arg(url)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    Ok(())
}

struct Request {
    method: String,
    path: String,
    query: HashMap<String, String>,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

fn read_request(stream: &mut TcpStream) -> std::io::Result<Request> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "empty request",
        ));
    }
    if line.len() > 8192 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "request line too long",
        ));
    }
    let mut parts = line.split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "missing method"))?
        .to_ascii_uppercase();
    let target = parts
        .next()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "missing target"))?
        .to_string();
    let version = parts.next().unwrap_or("HTTP/1.1");
    if !version.starts_with("HTTP/") {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "unsupported HTTP version",
        ));
    }

    let mut headers = HashMap::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(|c| c == '\r' || c == '\n');
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            let name = name.trim().to_ascii_lowercase();
            if !name.is_empty() {
                headers.insert(name, value.trim().to_string());
            }
        }
        if headers.len() > 128 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "too many headers",
            ));
        }
    }

    let length = headers
        .get("content-length")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0);
    if length > 4 * 1024 * 1024 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "request body too large",
        ));
    }
    let mut body = vec![0u8; length];
    if length > 0 {
        reader.read_exact(&mut body)?;
    }

    let (path, query) = match target.split_once('?') {
        Some((path, query)) => (path.to_string(), parse_query(query)),
        None => (target, HashMap::new()),
    };
    Ok(Request {
        method,
        path,
        query,
        headers,
        body,
    })
}

fn parse_query(raw: &str) -> HashMap<String, String> {
    raw.split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            (
                urlencoding::decode(key)
                    .map(|value| value.into_owned())
                    .unwrap_or_else(|_| key.to_string()),
                urlencoding::decode(value)
                    .map(|value| value.into_owned())
                    .unwrap_or_else(|_| value.to_string()),
            )
        })
        .collect()
}

fn write_sse_headers(stream: &mut TcpStream) -> std::io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nCache-Control: no-store\r\nX-Accel-Buffering: no\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n"
    )?;
    stream.flush()
}

fn write_sse(stream: &mut TcpStream, event: &str, data: &Value) -> std::io::Result<()> {
    let payload = serde_json::to_string(data).unwrap_or_else(|_| "{}".to_string());
    stream.write_all(format!("event: {event}\ndata: {payload}\n\n").as_bytes())?;
    stream.flush()
}

fn respond_json(stream: &mut TcpStream, status: u16, value: &Value) -> std::io::Result<()> {
    let body = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
    write_response(
        stream,
        status,
        status_reason(status),
        "application/json; charset=utf-8",
        &body,
        &[],
    )
}

fn write_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: &str,
    body: &[u8],
    extra: &[(&str, &str)],
) -> std::io::Result<()> {
    write!(stream, "HTTP/1.1 {status} {reason}\r\n")?;
    write!(stream, "Content-Type: {content_type}\r\n")?;
    write!(stream, "Content-Length: {}\r\n", body.len())?;
    write!(stream, "Cache-Control: no-store\r\n")?;
    write!(stream, "X-Content-Type-Options: nosniff\r\n")?;
    write!(stream, "Referrer-Policy: no-referrer\r\n")?;
    for (name, value) in extra {
        write!(stream, "{name}: {value}\r\n")?;
    }
    write!(stream, "Connection: close\r\n\r\n")?;
    stream.write_all(body)?;
    stream.flush()
}

fn status_reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        302 => "Found",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        500 => "Internal Server Error",
        _ => "OK",
    }
}

struct BusyGuard<'a> {
    state: &'a WebState,
}

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.state.busy.store(false, Ordering::SeqCst);
    }
}

struct SinkGuard {
    events: Arc<Mutex<Option<Sender<WebEvent>>>>,
}

impl SinkGuard {
    fn install(hooks: &WebHooks, sender: Sender<WebEvent>) -> Self {
        *hooks.events.lock().unwrap() = Some(sender);
        Self {
            events: hooks.events.clone(),
        }
    }
}

impl Drop for SinkGuard {
    fn drop(&mut self) {
        *self.events.lock().unwrap() = None;
    }
}

struct InterruptGuard;

impl Drop for InterruptGuard {
    fn drop(&mut self) {
        interrupt::end();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ensure_home, Config};
    use crate::goals::GoalsStore;
    use crate::llm::{MockProvider, Provider};
    use crate::memory::MemoryStore;
    use crate::permissions::PermissionManager;
    use crate::secrets::Secrets;
    use crate::session::SessionStore;
    use crate::skills::SkillStore;
    use crate::tools::ToolRegistry;
    use std::path::Path;
    use tempfile::TempDir;

    #[test]
    fn constant_eq_checks_full_value() {
        assert!(constant_eq("abc", "abc"));
        assert!(!constant_eq("abc", "abd"));
        assert!(!constant_eq("abc", "ab"));
    }

    #[test]
    fn query_values_are_decoded() {
        let query = parse_query("token=a%20b&empty=&flag");
        assert_eq!(query.get("token").map(String::as_str), Some("a b"));
        assert_eq!(query.get("empty").map(String::as_str), Some(""));
        assert_eq!(query.get("flag").map(String::as_str), Some(""));
    }

    #[test]
    fn display_host_brackets_ipv6_and_hides_unspecified() {
        let v4: SocketAddr = "127.0.0.1:8787".parse().unwrap();
        assert_eq!(display_host(v4, "0.0.0.0"), "127.0.0.1:8787");
        let v6: SocketAddr = "[::1]:8787".parse().unwrap();
        assert_eq!(display_host(v6, "::1"), "[::1]:8787");
    }

    fn test_app(root: &Path, text: &str) -> Arc<App> {
        let home = root.join("home");
        let work = root.join("work");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        ensure_home(&home, false).unwrap();
        let config = Config {
            permission_mode: "full".to_string(),
            auto_reflect: false,
            ..Default::default()
        };
        let secrets = Secrets::load(&home.join("SECRETS.md"));
        let permissions = Arc::new(PermissionManager::new("full", &home, None, secrets.clone()));
        let provider: Arc<dyn Provider> = Arc::new(MockProvider::text(text));
        Arc::new(App::new(
            home.clone(),
            work,
            config,
            secrets,
            Arc::new(MemoryStore::new(&home)),
            Arc::new(SkillStore::new(&home)),
            Arc::new(GoalsStore::new(&home.join("GOALS.md"))),
            permissions,
            provider,
            ToolRegistry::build(),
            SessionStore::new(&home),
        ))
    }

    fn test_state(app: Arc<App>) -> Arc<WebState> {
        let session = app
            .sessions
            .create("web", &app.provider_label(), &app.model())
            .unwrap();
        Arc::new(WebState {
            app,
            hooks: WebHooks::new(),
            token: "test-token".to_string(),
            session: Mutex::new(session),
            run_lock: Mutex::new(()),
            busy: AtomicBool::new(false),
            reflect: false,
        })
    }

    fn raw_request(address: SocketAddr, request: &str) -> String {
        let mut stream = TcpStream::connect(address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        stream.flush().unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    }

    #[test]
    fn web_serves_status_and_streams_a_chat() {
        let temp = TempDir::new().unwrap();
        let app = test_app(temp.path(), "Hello from MiniAGI Web");
        let state = test_state(app);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let server_stop = stop.clone();
        let server = thread::spawn(move || serve(listener, state, Some(server_stop)));

        let unauthorized = raw_request(
            address,
            &format!("GET /api/status HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"),
        );
        assert!(unauthorized.starts_with("HTTP/1.1 401"));

        let status = raw_request(
            address,
            &format!(
                "GET /api/status HTTP/1.1\r\nHost: {address}\r\nX-MiniAGI-Token: test-token\r\nConnection: close\r\n\r\n"
            ),
        );
        assert!(status.starts_with("HTTP/1.1 200"));
        assert!(status.contains("test-token") == false);
        assert!(status.contains("\"version\""));

        let body = r#"{"message":"Say hello"}"#;
        let chat = raw_request(
            address,
            &format!(
                "POST /api/chat HTTP/1.1\r\nHost: {address}\r\nX-MiniAGI-Token: test-token\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            ),
        );
        assert!(chat.starts_with("HTTP/1.1 200"));
        assert!(chat.contains("event: assistant"));
        assert!(chat.contains("Hello from MiniAGI Web"));
        assert!(chat.contains("event: done"));

        stop.store(true, Ordering::SeqCst);
        server.join().unwrap().unwrap();
    }
}
