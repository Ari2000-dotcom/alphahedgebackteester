//! The server: the website, the queue, stored results, and prices for the backtests of the users.
//! Backtests themselves run in the visitors' browsers (bt-web). Prices come from the files that `bt pack` makes, which are only read.
//!
//! It listens on this computer only. On the internet it must stand behind a program that adds HTTPS, such as Caddy.

mod agent;
mod db;
mod limits;
mod runs;
mod users;

use anyhow::{ensure, Context, Result};
use axum::extract::{DefaultBodyLimit, FromRequestParts, Path, Request, State};
use axum::http::request::Parts;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use bt_data::{Calendar, Kind, Store};
use bt_strategy::{count_days, Settings};
use chrono::NaiveDate;
use db::Db;
use limits::Limits;
use runs::{Added, Runs};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::task::block_in_place;
use tower_http::services::ServeDir;
use users::{User, Users};

#[global_allocator]
static ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// Cookies.
const SESSION: &str = "admin";
const VISITOR: &str = "visitor";

pub struct App {
    db: Db,
    users: Users,
    runs: Runs,
    store: Store,
    calendar: Calendar,
    /// trading_days.csv and expiries.csv
    calendar_files: [String; 2],
    /// First and last option day of each index.
    indexes: BTreeMap<String, (NaiveDate, NaiveDate)>,
    hosts: Vec<String>,
    limits: Limits,
}

type Shared = State<Arc<App>>;

fn folder(var: &str, default: impl Into<PathBuf>) -> PathBuf {
    std::env::var_os(var).map_or_else(|| default.into(), Into::into)
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let address: SocketAddr = std::env::var("BT_BIND").unwrap_or("127.0.0.1:8787".into()).parse().context("BT_BIND is not an address")?;
    ensure!(address.ip().is_loopback(), "BT_BIND must be 127.0.0.1: keys and prices may only leave this computer through HTTPS. See deploy/README.md");

    // Installed: everything is in the folder of this program. Otherwise it was just built, and prices and website are in `vps`.
    let exe = std::env::current_exe()?;
    let beside = exe.parent().context("no folder")?;
    let installed = beside.join("data").is_dir();
    let root = if installed { beside.to_path_buf() } else { PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), r"\..\..\vps")) };
    let home = if installed { root.join("server") } else { folder("LOCALAPPDATA", "").join(r"BacktestEngine\server") };
    let home = folder("BT_HOME", home);
    std::fs::create_dir_all(&home)?;
    let db = Db::open(&home.join("app.duckdb"))?;

    let data = folder("BT_STORE", root.join("data"));
    let read = |name: &str| std::fs::read_to_string(data.join(name)).with_context(|| format!("cannot read {name} in {}", data.display()));
    let calendar_files = [read("trading_days.csv")?, read("expiries.csv")?];
    let calendar = Calendar::parse(&calendar_files[0], &calendar_files[1])?;
    let store = Store::open(&data)?;
    let mut indexes = BTreeMap::<String, (NaiveDate, NaiveDate)>::new();
    for k in store.keys().filter(|k| k.kind == Kind::Options) {
        let e = indexes.entry(k.underlying.clone()).or_insert((k.date, k.date));
        *e = (e.0.min(k.date), e.1.max(k.date));
    }

    let names: Vec<String> = indexes.keys().cloned().collect();
    let users = Users::open(&db, names.clone())?;
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] if users.get(users::ADMIN).is_none() => print_key(&users.new_key(&db, names)?),
        [] => {}
        ["new-admin-key"] => {
            print_key(&users.new_key(&db, names)?);
            return Ok(());
        }
        _ => anyhow::bail!("usage: bt-server [new-admin-key]"),
    }

    let web = folder("BT_WEB", root.join("web"));
    ensure!(web.join("index.html").exists(), "the website is not there: run build.ps1");
    let mut hosts = vec![format!("127.0.0.1:{}", address.port()), format!("localhost:{}", address.port())];
    // The public name, when a program that adds HTTPS stands in front.
    let domain = std::env::var("BT_HOST").or_else(|_| std::fs::read_to_string(root.join("domain.txt")));
    hosts.extend(domain.ok().map(|d| d.trim().to_lowercase()).filter(|d| !d.is_empty()));
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    let app = Arc::new(App {
        runs: Runs::open(&db)?,
        db,
        users,
        store,
        calendar,
        calendar_files,
        indexes,
        hosts,
        limits: Limits::new(std::env::var("BT_DAILY_GB").map_or(Ok(10.0), |v| v.parse()).context("BT_DAILY_GB must be a number")?),
    });

    let api = Router::new()
        .route("/login", post(log_in))
        .route("/logout", post(log_out))
        .route("/me", get(me))
        .route("/check", post(check))
        .route("/runs", get(list).post(start))
        .route("/runs/{id}/stop", post(stop))
        .route("/runs/{id}/{file}", get(download))
        .route("/access", get(access).post(set_access))
        .fallback(|| async { problem(StatusCode::NOT_FOUND, "no such address") });
    let router = Router::new()
        .nest("/api", api)
        .nest("/agent", agent::router())
        .fallback_service(ServeDir::new(web))
        .layer(DefaultBodyLimit::max(64 * 1024))
        .layer(middleware::from_fn_with_state(app.clone(), guard))
        .with_state(app);

    tokio::runtime::Builder::new_multi_thread().worker_threads(cores.clamp(2, 8)).enable_all().build()?.block_on(async {
        let listener = tokio::net::TcpListener::bind(address).await.with_context(|| format!("cannot listen on {address}"))?;
        println!("open http://{address} in your browser; press Ctrl+C to stop");
        // Not a graceful shutdown: that would wait for the PCs that are waiting for work. DuckDB is safe either way.
        tokio::select! {
            r = async { axum::serve(listener, router).await } => r?,
            _ = tokio::signal::ctrl_c() => {}
        }
        Ok(())
    })
}

fn print_key(key: &str) {
    println!("\nAdmin access key (shown only now, keep it safe):\n\n    {key}\n");
}

pub fn problem(status: StatusCode, text: impl std::fmt::Display) -> Response {
    (status, Json(json!({"error": text.to_string()}))).into_response()
}

/// Something went wrong here. The details go to the server's window, not to the user.
pub fn broken(e: anyhow::Error) -> Response {
    eprintln!("error: {e:#}");
    problem(StatusCode::INTERNAL_SERVER_ERROR, "something went wrong on the server")
}

/// Refuses unknown host names, which other websites could use to reach this server, and adds safety headers.
async fn guard(State(app): Shared, request: Request, next: Next) -> Response {
    let host = request.headers().get(header::HOST).and_then(|h| h.to_str().ok()).or(request.uri().host()).unwrap_or_default();
    if !app.hosts.iter().any(|h| h == host) {
        return problem(StatusCode::FORBIDDEN, "wrong host");
    }
    let page = !request.uri().path().starts_with("/api/") && !request.uri().path().starts_with("/agent/");
    let mut r = next.run(request).await;
    let h = r.headers_mut();
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; frame-ancestors 'none'; base-uri 'none'"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static(if page { "no-cache" } else { "no-store" }));
    r
}

fn cookie<'a>(h: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let all = h.get(header::COOKIE)?.to_str().ok()?;
    all.split("; ").find_map(|c| c.strip_prefix(name)?.strip_prefix('='))
}

/// Whoever is asking: the admin, or a visitor. Programs can send the admin's key or a visitor's secret instead of a cookie.
pub struct Me(pub User);

impl FromRequestParts<Arc<App>> for Me {
    type Rejection = Response;
    async fn from_request_parts(p: &mut Parts, app: &Arc<App>) -> Result<Self, Response> {
        let bearer = p.headers.get(header::AUTHORIZATION).and_then(|h| h.to_str().ok()?.strip_prefix("Bearer "));
        let user = match bearer {
            Some(b) => app.users.admin(b).or_else(|| app.users.visitor(b)),
            None => cookie(&p.headers, SESSION).and_then(|c| app.users.by_session(c)).or_else(|| app.users.visitor(cookie(&p.headers, VISITOR)?)),
        };
        match user {
            Some(u) if u.blocked => Err(problem(StatusCode::FORBIDDEN, "the website is closed at the moment")),
            Some(u) => Ok(Me(u)),
            None => Err(problem(StatusCode::UNAUTHORIZED, "reload the page; it needs cookies")),
        }
    }
}

struct Admin;

impl FromRequestParts<Arc<App>> for Admin {
    type Rejection = Response;
    async fn from_request_parts(p: &mut Parts, app: &Arc<App>) -> Result<Self, Response> {
        match Me::from_request_parts(p, app).await {
            Ok(Me(u)) if u.admin => Ok(Admin),
            _ => Err(problem(StatusCode::FORBIDDEN, "only the admin can do this")),
        }
    }
}

#[derive(Deserialize)]
struct Login {
    key: String,
}

async fn log_in(State(app): Shared, Json(l): Json<Login>) -> Response {
    let Some(admin) = app.users.admin(l.key.trim()) else {
        tokio::time::sleep(Duration::from_millis(500)).await;
        return problem(StatusCode::UNAUTHORIZED, "this key is not valid");
    };
    with_cookie(SESSION, &app.users.log_in(&admin), 12 * 3600, json!({}))
}

fn with_cookie(name: &str, value: &str, seconds: u32, body: Value) -> Response {
    let c = format!("{name}={value}; Path=/; Max-Age={seconds}; HttpOnly; Secure; SameSite=Strict");
    ([(header::SET_COOKIE, c)], Json(body)).into_response()
}

async fn log_out(State(app): Shared, headers: HeaderMap, Json(_): Json<Value>) -> Response {
    if let Some(c) = cookie(&headers, SESSION) {
        app.users.log_out(c);
    }
    with_cookie(SESSION, "", 0, json!({}))
}

/// Called when the page opens. Gives a new visitor their secret, and tells what can be tested.
async fn me(State(app): Shared, headers: HeaderMap) -> Response {
    let known = cookie(&headers, VISITOR).filter(|c| app.users.visitor(c).is_some()).map(String::from);
    let secret = known.unwrap_or_else(users::secret);
    let u = cookie(&headers, SESSION).and_then(|c| app.users.by_session(c)).unwrap_or_else(|| app.users.everyone());
    let indexes: Vec<Value> = app
        .indexes
        .iter()
        .filter(|(name, _)| u.indexes.contains(name) && !u.blocked)
        .map(|(name, d)| (name, d.0.max(u.from), d.1.min(u.to)))
        .filter(|(_, first, last)| first <= last)
        .map(|(name, first, last)| json!({"name": name, "first": first, "last": last}))
        .collect();
    // Browsers keep it for 400 days at most; every visit starts that again.
    with_cookie(VISITOR, &secret, 400 * 24 * 3600, json!({"admin": u.admin, "indexes": indexes}))
}

/// The settings if they are valid and within the user's access.
fn allowed(u: &User, settings: &Value) -> Result<Settings, Response> {
    let s = Settings::parse(&settings.to_string()).map_err(|e| problem(StatusCode::UNPROCESSABLE_ENTITY, reason(&e)))?;
    u.allows(&s).map_err(|why| problem(StatusCode::FORBIDDEN, why))?;
    Ok(s)
}

/// The last two causes: the setting and what is wrong with it.
fn reason(e: &anyhow::Error) -> String {
    let all: Vec<String> = e.chain().map(|c| c.to_string()).filter(|c| c != "settings are not valid").collect();
    all[all.len().saturating_sub(2)..].join(": ")
}

/// Tells whether settings are valid and how many days they cover.
async fn check(State(app): Shared, Me(u): Me, Json(settings): Json<Value>) -> Response {
    let s = match allowed(&u, &settings) {
        Ok(s) => s,
        Err(r) => return r,
    };
    match count_days(&app.store, &app.calendar, &s) {
        Ok(days) => Json(json!({"days": days})).into_response(),
        Err(e) => problem(StatusCode::UNPROCESSABLE_ENTITY, reason(&e)),
    }
}

async fn list(State(app): Shared, Me(u): Me) -> Json<Value> {
    Json(json!({"runs": block_in_place(|| app.runs.list(&app.db, &u.name))}))
}

#[derive(Deserialize)]
struct Start {
    key: String,
    settings: Value,
}

async fn start(State(app): Shared, Me(u): Me, headers: HeaderMap, Json(s): Json<Start>) -> Response {
    let settings = match allowed(&u, &s.settings) {
        Ok(x) => x,
        Err(r) => return r,
    };
    if s.key.is_empty() || s.key.len() > 100 || settings.name.chars().count() > 100 {
        return problem(StatusCode::UNPROCESSABLE_ENTITY, "the name can have at most 100 characters");
    }
    if !app.limits.start(&limits::address(&headers)) {
        return problem(StatusCode::TOO_MANY_REQUESTS, "too many backtests from your internet connection today; try again tomorrow");
    }
    match block_in_place(|| app.runs.add(&app.db, &u.name, s.key, settings.name, s.settings)) {
        Ok(Added::Yes(id)) => Json(json!({"id": id})).into_response(),
        Ok(Added::Full) => problem(StatusCode::TOO_MANY_REQUESTS, "100 of your backtests are already running. Try again when one has finished."),
        Err(e) => broken(e),
    }
}

/// Reading the body as JSON also means that a form on another website cannot send this.
async fn stop(State(app): Shared, Me(u): Me, Path(id): Path<u64>, Json(_): Json<Value>) -> Response {
    if block_in_place(|| app.runs.stop(&app.db, &u.name, id)) {
        Json(json!({})).into_response()
    } else {
        problem(StatusCode::CONFLICT, "this backtest has already ended")
    }
}

async fn download(State(app): Shared, Me(u): Me, Path((id, file)): Path<(u64, String)>) -> Response {
    if !app.runs.is_done(&u.name, id) || !["trades.csv", "days.csv"].contains(&file.as_str()) {
        return problem(StatusCode::NOT_FOUND, "no such file");
    }
    let text = block_in_place(|| -> Result<Vec<u8>> {
        let (rows, mut out) = (app.db.rows(id)?, Vec::new());
        if file == "trades.csv" { rows.write_trades(&mut out)? } else { rows.write_days(&mut out)? }
        Ok(out)
    });
    match text {
        Ok(bytes) => {
            let disposition = format!("attachment; filename=\"{id}-{file}\"");
            ([(header::CONTENT_TYPE, "text/csv; charset=utf-8".to_string()), (header::CONTENT_DISPOSITION, disposition)], bytes).into_response()
        }
        Err(e) => broken(e),
    }
}

#[derive(Deserialize)]
struct Access {
    open: bool,
    indexes: Vec<String>,
    from: NaiveDate,
    to: NaiveDate,
}

/// What visitors may test.
async fn access(State(app): Shared, _: Admin) -> Json<Value> {
    let u = app.users.everyone();
    Json(json!({"open": !u.blocked, "indexes": u.indexes, "from": u.from, "to": u.to, "all": app.indexes.keys().collect::<Vec<_>>()}))
}

async fn set_access(State(app): Shared, _: Admin, Json(a): Json<Access>) -> Response {
    if a.indexes.is_empty() || !a.indexes.iter().all(|i| app.indexes.contains_key(i)) {
        return problem(StatusCode::UNPROCESSABLE_ENTITY, "choose at least one index");
    }
    if a.from > a.to {
        return problem(StatusCode::UNPROCESSABLE_ENTITY, "the first year must not be after the last");
    }
    let u = User { blocked: !a.open, indexes: a.indexes, from: a.from, to: a.to, ..app.users.everyone() };
    match block_in_place(|| app.users.save(&app.db, u)) {
        Ok(()) => Json(json!({})).into_response(),
        Err(e) => broken(e),
    }
}
