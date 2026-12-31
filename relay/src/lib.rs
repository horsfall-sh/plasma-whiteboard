//! Whiteboard relay: serves the page, makes boards, and relays strokes between
//! the browsers on a board. See PROTOCOL.md for the wire contract.

pub mod agent;
pub mod bridge;
pub mod db;
pub mod diagram;
pub mod edit;
pub mod geomlint;
pub mod guides;
pub mod history;
pub mod import;
pub mod instructions;
pub mod keys;
pub mod limits;
pub mod lint;
pub mod local;
pub mod look;
pub mod mcp;
pub mod memory;
mod order;
mod readability;
pub mod render;
pub mod ribbon;
pub mod room;
pub mod rooms;
pub mod seq;
pub mod store;

use axum::{
    body::Body,
    extract::{
        ws::{Message, Utf8Bytes, WebSocket, WebSocketUpgrade},
        ConnectInfo, State,
    },
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Router,
};
use db::{Db, Role};
use limits::{Bucket, Budget, IpGuard, IpLimits};
use room::{In, Room, MAX_MSG};
use rooms::{Refused, Rooms};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    net::{IpAddr, SocketAddr},
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::broadcast::{
        self,
        error::{RecvError, TryRecvError},
    },
    time::Instant,
};

#[derive(Clone, Debug)]
pub struct Config {
    /// SQLite file.
    pub db_path: String,
    /// Boards not opened for this many days are deleted. 0: keep for ever.
    pub ttl_days: u32,
    /// Take the client address from X-Forwarded-For (set only behind a proxy
    /// you run, which overwrites or appends that header).
    pub trust_proxy: bool,
    /// A-269: with `trust_proxy`, believe the forwarded headers only from a peer inside one of
    /// these networks (address, prefix length). Empty: believe any peer (the single-host setup,
    /// where the proxy is on the loopback and nothing else can reach the port).
    pub trusted_proxies: Vec<(IpAddr, u8)>,
    /// Serve the page from this directory instead of the copy in the binary.
    pub web_dir: Option<PathBuf>,
    /// How long a board stays loaded after its last connection leaves.
    pub unload_grace: Duration,
    /// What all loaded boards may hold in memory together, in bytes.
    pub max_loaded: usize,
    /// Boards loaded at once.
    pub max_rooms: usize,
    /// How large the database may grow, in bytes.
    pub max_db: u64,
    /// A join must send its whole snapshot within this ([`CATCH_UP_MIN`])...
    pub catch_up_min: Duration,
    /// ...plus its size at this many bytes a second ([`CATCH_UP_RATE`]), or it is dropped.
    pub catch_up_rate: u64,
    /// A-265 local mode: the per-run key. Some turns on the loopback-only `/local/*`
    /// routes and lets `/mcp` be used over plain HTTP from loopback. None: the public relay.
    pub local_key: Option<String>,
    /// A-265: in local mode, stop serving after this long with no request and no open socket.
    pub idle_exit: Option<Duration>,
    /// A-270 S2: the local data folder (its `history/` is what the page's history panel reads).
    /// `None` on a public relay, where the panel is off.
    pub data_dir: Option<PathBuf>,
}

struct App {
    cfg: Config,
    db: Db,
    rooms: Arc<Rooms>,
    ips: IpLimits,
    next_conn: AtomicU64,
    /// A-265: seconds since start of the last request (local idle exit), and open sockets.
    last_seen: AtomicU64,
    sockets: AtomicUsize,
    started: std::time::Instant,
    assets: Vec<Asset>,
    /// A-270 S2: the name a local bridge has signed each board in under (history is kept by name).
    names: std::sync::Mutex<std::collections::HashMap<i64, String>>,
}

struct Asset {
    route: &'static str,
    file: &'static str,
    mime: &'static str,
    body: axum::body::Bytes,
    etag: String,
}

/// The files served under `/v/<version>/` to be kept for a year: the version names their
/// bytes, so a new build has new URLs. `index.html` is asked about on every load and points there.
const HASHED: [&str; 4] = ["boot.js", "page.js", "page_bg.wasm", "app.css"];

fn version(assets: &[Asset]) -> String {
    let tags: String = assets
        .iter()
        .filter(|a| HASHED.contains(&a.file))
        .map(|a| a.etag.as_str())
        .collect();
    etag(tags.as_bytes()).trim_matches('"').to_string()
}

const CSP: &str = "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; \
connect-src 'self'; img-src 'self' data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// The release: `--version` prints it and the about panel in `web/index.html` shows it (a test
/// keeps the two equal).
pub const RELEASE: &str = "0.5.27";

/// The licence and notice texts built into every program: (file name, text). The relay serves each
/// at `/<file name>` and `wb-relay --licenses` prints them.
pub const LICENCES: [(&str, &str); 4] = [
    ("LICENSE", include_str!("../../LICENSE")),
    ("NOTICE", include_str!("../../NOTICE")),
    (
        "DEJAVU-LICENSE.txt",
        include_str!("../fonts/DEJAVU-LICENSE.txt"),
    ),
    (
        "THIRD-PARTY-NOTICES.txt",
        include_str!("../THIRD-PARTY-NOTICES.txt"),
    ),
];

fn assets() -> Vec<Asset> {
    let raw: [(&str, &str, &str, &[u8]); 6] = [
        (
            "/",
            "index.html",
            "text/html; charset=utf-8",
            include_bytes!("../../web/index.html"),
        ),
        (
            "/boot.js",
            "boot.js",
            "text/javascript; charset=utf-8",
            include_bytes!("../../web/boot.js"),
        ),
        (
            "/page.js",
            "page.js",
            "text/javascript; charset=utf-8",
            include_bytes!("../../web/page.js"),
        ),
        (
            "/page_bg.wasm",
            "page_bg.wasm",
            "application/wasm",
            include_bytes!("../../web/page_bg.wasm"),
        ),
        (
            "/app.css",
            "app.css",
            "text/css; charset=utf-8",
            include_bytes!("../../web/app.css"),
        ),
        (
            "/favicon.svg",
            "favicon.svg",
            "image/svg+xml",
            include_bytes!("../../web/favicon.svg"),
        ),
    ];
    // A-268: AGPL section 13 asks us to offer the licence to every user of the service; the
    // fonts and crates built in ask for their notices to go with every copy.
    let texts = [
        "/LICENSE",
        "/NOTICE",
        "/DEJAVU-LICENSE.txt",
        "/THIRD-PARTY-NOTICES.txt",
    ]
    .into_iter()
    .zip(LICENCES)
    .map(|(route, (file, text))| (route, file, "text/plain; charset=utf-8", text.as_bytes()));
    let mut all: Vec<Asset> = raw
        .into_iter()
        .chain(texts)
        .map(|(route, file, mime, body)| Asset {
            route,
            file,
            mime,
            body: axum::body::Bytes::from_static(body),
            etag: etag(body),
        })
        .collect();
    let ver = version(&all);
    if let Some(page) = all.iter_mut().find(|a| a.route == "/") {
        let mut html = String::from_utf8_lossy(&page.body).into_owned();
        for f in HASHED {
            html = html.replace(&format!("=\"/{f}\""), &format!("=\"/v/{ver}/{f}\""));
        }
        page.etag = etag(html.as_bytes());
        page.body = html.into();
    }
    all
}

fn etag(body: &[u8]) -> String {
    let d = Sha256::digest(body);
    let hex: String = d[..8].iter().map(|b| format!("{b:02x}")).collect();
    format!("\"{hex}\"")
}

fn secure(mut res: Response) -> Response {
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(
        header::HeaderName::from_static("x-robots-tag"),
        HeaderValue::from_static("noindex, nofollow"),
    );
    res
}

fn plain(status: StatusCode, text: &'static str) -> Response {
    secure(
        (
            status,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            text,
        )
            .into_response(),
    )
}

async fn serve_asset(app: &App, route: &str, headers: &HeaderMap) -> Response {
    let Some(a) = app.assets.iter().find(|a| a.route == route) else {
        return plain(StatusCode::NOT_FOUND, "not found");
    };
    let (body, tag): (Vec<u8>, String) = match &app.cfg.web_dir {
        Some(dir) => match tokio::fs::read(dir.join(a.file)).await {
            Ok(b) => {
                let t = etag(&b);
                (b, t)
            }
            Err(_) => return plain(StatusCode::NOT_FOUND, "not found"),
        },
        None => (Vec::new(), a.etag.clone()),
    };
    let tag_value = HeaderValue::from_str(&tag).expect("hex etag");
    if headers.get(header::IF_NONE_MATCH) == Some(&tag_value) {
        let mut res = StatusCode::NOT_MODIFIED.into_response();
        res.headers_mut().insert(header::ETAG, tag_value);
        return secure(res);
    }
    let body = if app.cfg.web_dir.is_some() {
        Body::from(body)
    } else {
        Body::from(a.body.clone())
    };
    let mut res = Response::new(body);
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(a.mime));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    h.insert(header::ETAG, tag_value);
    secure(res)
}

/// A browser page on another site must not be able to use its visitors to
/// make boards or open sockets here. Browsers always send Origin on those
/// requests; other clients may omit it.
fn foreign_origin(headers: &HeaderMap) -> bool {
    let mut all = headers.get_all(header::ORIGIN).iter();
    let Some(first) = all.next() else {
        return false;
    };
    // Two Origin headers, or one that is not text, is not a browser's: refuse it.
    let (Ok(origin), None) = (first.to_str(), all.next()) else {
        return true;
    };
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let origin_host = origin.split_once("://").map_or(origin, |(_, h)| h);
    !origin_host.eq_ignore_ascii_case(host)
}

/// The address the trusted proxy appended: the last entry of the last
/// X-Forwarded-For header. Anything before it is client text, so it is never
/// read, and a second header counts as more client text too.
fn forwarded_ip(headers: &HeaderMap) -> Option<IpAddr> {
    headers
        .get_all("x-forwarded-for")
        .iter()
        .next_back()
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.rsplit(',').next())
        .and_then(|v| v.trim().parse::<IpAddr>().ok())
}

/// A-269: parse `10.0.0.0/8,fd00::/8` (a bare address is a /32 or /128). A trailing slash with
/// no length (`10.0.0.1/`) is refused, and so is a /0 (every peer), which would turn the check off.
pub fn parse_cidrs(s: &str) -> Result<Vec<(IpAddr, u8)>, String> {
    parse_cidrs_with(s, false)
}

/// As `parse_cidrs`; `allow_any` lets a /0 through (the explicit opt-in, `WB_TRUSTED_PROXIES_ALLOW_ANY=1`).
pub fn parse_cidrs_with(s: &str, allow_any: bool) -> Result<Vec<(IpAddr, u8)>, String> {
    let mut out = Vec::new();
    for part in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (a, n) = match part.split_once('/') {
            Some((a, n)) => (a, Some(n)),
            None => (part, None),
        };
        let ip: IpAddr = a.parse().map_err(|_| format!("not an address: {part}"))?;
        let max = if ip.is_ipv4() { 32 } else { 128 };
        let bits = match n {
            None => max,
            Some(n) => n
                .parse::<u8>()
                .ok()
                .filter(|b| *b <= max)
                .ok_or_else(|| format!("bad prefix length: {part}"))?,
        };
        if bits == 0 && !allow_any {
            return Err(format!(
                "{part} matches every peer; set WB_TRUSTED_PROXIES_ALLOW_ANY=1 if that is meant"
            ));
        }
        out.push((ip, bits));
    }
    Ok(out)
}

/// Is `ip` inside one of the networks? An IPv4 address that arrives mapped into IPv6 counts as IPv4.
pub fn in_cidrs(cidrs: &[(IpAddr, u8)], ip: IpAddr) -> bool {
    let ip = ip.to_canonical();
    cidrs.iter().any(|(net, bits)| match (net, ip) {
        (IpAddr::V4(n), IpAddr::V4(i)) => {
            let m = u32::MAX.checked_shl(32 - u32::from(*bits)).unwrap_or(0);
            u32::from(*n) & m == u32::from(i) & m
        }
        (IpAddr::V6(n), IpAddr::V6(i)) => {
            let m = u128::MAX.checked_shl(128 - u32::from(*bits)).unwrap_or(0);
            u128::from(*n) & m == u128::from(i) & m
        }
        _ => false,
    })
}

impl App {
    /// Do the forwarded headers on a request from `addr` count? Only when proxy trust is on and
    /// the peer is one of the trusted proxies (any peer, when no networks are listed).
    fn proxied(&self, addr: SocketAddr) -> bool {
        self.cfg.trust_proxy
            && (self.cfg.trusted_proxies.is_empty()
                || in_cidrs(&self.cfg.trusted_proxies, addr.ip()))
    }
}

#[cfg(test)]
mod cidr_tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn networks_match_by_prefix() {
        let c = parse_cidrs("10.0.0.0/16, fd00::/8,192.0.2.7").unwrap();
        assert!(in_cidrs(&c, ip("10.0.9.9")));
        assert!(!in_cidrs(&c, ip("10.1.0.1")));
        assert!(in_cidrs(&c, ip("fd12::1")));
        assert!(!in_cidrs(&c, ip("fe80::1")));
        assert!(in_cidrs(&c, ip("192.0.2.7")));
        assert!(!in_cidrs(&c, ip("192.0.2.8")));
        assert!(in_cidrs(&c, ip("::ffff:10.0.1.1")));
    }

    #[test]
    fn a_zero_prefix_is_everything_and_junk_is_refused() {
        assert!(in_cidrs(
            &parse_cidrs_with("0.0.0.0/0", true).unwrap(),
            ip("8.8.8.8")
        ));
        assert!(in_cidrs(
            &parse_cidrs_with("::/0", true).unwrap(),
            ip("2001:db8::1")
        ));
        assert!(parse_cidrs("0.0.0.0/0").is_err());
        assert!(parse_cidrs("::/0").is_err());
        assert!(parse_cidrs("10.0.0.1/").is_err());
        assert!(parse_cidrs("10.0.0.0/8,0.0.0.0/0").is_err());
        assert!(parse_cidrs("10.0.0.0/33").is_err());
        assert!(parse_cidrs("nope").is_err());
        assert!(parse_cidrs("").unwrap().is_empty());
    }
}

fn client_ip(app: &App, headers: &HeaderMap, addr: SocketAddr) -> IpAddr {
    if app.proxied(addr) {
        if let Some(ip) = forwarded_ip(headers) {
            return ip;
        }
    }
    addr.ip()
}

#[cfg(test)]
mod client_ip_tests {
    use super::*;

    fn map(values: &[&str]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for v in values {
            h.append("x-forwarded-for", v.parse().unwrap());
        }
        h
    }

    #[test]
    fn the_last_entry_of_one_header_is_the_proxys() {
        let h = map(&["6.6.6.6, 203.0.113.9"]);
        assert_eq!(forwarded_ip(&h), Some("203.0.113.9".parse().unwrap()));
    }

    #[test]
    fn two_headers_read_the_last_header() {
        let h = map(&["6.6.6.6", "203.0.113.9"]);
        assert_eq!(forwarded_ip(&h), Some("203.0.113.9".parse().unwrap()));
    }

    #[test]
    fn a_spoofed_first_header_is_ignored() {
        let h = map(&["10.1.2.3, 10.4.5.6", "198.51.100.7"]);
        assert_eq!(forwarded_ip(&h), Some("198.51.100.7".parse().unwrap()));
    }

    #[test]
    fn a_failed_send_says_why() {
        assert_eq!(SendFail::Timeout.why().0, "slow");
        assert_eq!(SendFail::Closed.why().0, "closed");
        // every close reason is a real error frame, not a bare close
        for (code, m) in [SendFail::Timeout.why(), SendFail::Closed.why(), IDLE] {
            let Message::Text(t) = err_msg(code, m) else {
                panic!()
            };
            assert!(t.contains(r#""t":"err""#) && t.contains(code));
        }
    }

    #[test]
    fn no_header_or_junk_gives_none() {
        assert_eq!(forwarded_ip(&map(&[])), None);
        assert_eq!(forwarded_ip(&map(&["not an ip"])), None);
    }
}

async fn create_board(
    State(app): State<Arc<App>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    if foreign_origin(&headers) || (app.cfg.local_key.is_some() && !loopback_host(&headers)) {
        return plain(StatusCode::FORBIDDEN, "wrong origin");
    }
    let ip = client_ip(&app, &headers, addr);
    if !app.ips.may_create(ip) {
        return plain(
            StatusCode::TOO_MANY_REQUESTS,
            "too many new boards; wait a moment",
        );
    }
    if app.db.is_full() {
        return plain(
            StatusCode::SERVICE_UNAVAILABLE,
            "storage is full; try again later",
        );
    }
    for _ in 0..3 {
        let edit = keys::random_key();
        let view = keys::view_key(&edit);
        if app
            .db
            .create_board(keys::hash(&edit), keys::hash(&view))
            .await
            .is_some()
        {
            let body = format!(r#"{{"edit":"{edit}","view":"{view}"}}"#);
            let mut res = (StatusCode::CREATED, body).into_response();
            let h = res.headers_mut();
            h.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
            h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            return secure(res);
        }
    }
    plain(StatusCode::INTERNAL_SERVER_ERROR, "could not make a board")
}

/// Whether a Host header names the loopback address (a DNS-rebinding page cannot fake it).
fn loopback_host(headers: &HeaderMap) -> bool {
    let h = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let (name, port) = if let Some(rest) = h.strip_prefix('[') {
        match rest.split_once(']') {
            Some((n, tail)) => (n, tail.strip_prefix(':').or(tail.is_empty().then_some(""))),
            None => return false,
        }
    } else {
        match h.split_once(':') {
            Some((n, p)) => (n, Some(p)),
            None => (h, Some("")),
        }
    };
    let port_ok = port.is_some_and(|p| p.is_empty() || p.parse::<u16>().is_ok());
    port_ok && (name == "127.0.0.1" || name.eq_ignore_ascii_case("localhost") || name == "::1")
}

/// A-265: a peer on this machine, asking for a loopback Host, with no browser Origin.
fn local_peer(headers: &HeaderMap, addr: SocketAddr) -> bool {
    addr.ip().is_loopback() && loopback_host(headers) && !headers.contains_key(header::ORIGIN)
}

impl App {
    fn touch(&self) {
        self.last_seen
            .store(self.started.elapsed().as_secs(), Ordering::Relaxed);
    }
}

fn same_key(a: &str, b: &str) -> bool {
    keys::hash(a) == keys::hash(b)
}

/// A-265: the check every `/local/*` route makes first. Err: a plain refusal (404 when not local).
fn local_gate(app: &App, headers: &HeaderMap, addr: SocketAddr) -> Result<(), Box<Response>> {
    let Some(key) = app.cfg.local_key.as_deref() else {
        return Err(Box::new(plain(StatusCode::NOT_FOUND, "not found")));
    };
    if !local_peer(headers, addr) {
        return Err(Box::new(plain(StatusCode::FORBIDDEN, "local only")));
    }
    let given = headers
        .get("x-wb-run")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !same_key(given, key) {
        return Err(Box::new(plain(StatusCode::FORBIDDEN, "not available")));
    }
    Ok(())
}

fn json_ok(v: serde_json::Value) -> Response {
    let mut res = (StatusCode::OK, v.to_string()).into_response();
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

/// A-265: the bridge proves the relay is the one it started (before it sends the key):
/// the answer is a hash of the run key and the nonce. No key is needed to ask.
async fn local_ping(
    State(app): State<Arc<App>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    axum::extract::RawQuery(raw): axum::extract::RawQuery,
) -> Response {
    let Some(key) = app.cfg.local_key.as_deref() else {
        return plain(StatusCode::NOT_FOUND, "not found");
    };
    if !local_peer(&headers, addr) {
        return plain(StatusCode::FORBIDDEN, "local only");
    }
    let n = raw
        .as_deref()
        .unwrap_or("")
        .split('&')
        .find_map(|kv| kv.strip_prefix("n="))
        .unwrap_or("");
    if !n
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return plain(StatusCode::BAD_REQUEST, "bad nonce");
    }
    if n.is_empty() || n.len() > 64 {
        return plain(StatusCode::BAD_REQUEST, "bad nonce");
    }
    let mac: String = keys::hash(&format!("wb-local-ping|{key}|{n}"))
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    json_ok(serde_json::json!({ "mac": mac }))
}

/// A-265: sign an agent in with no code. Body: `{"edit": <board edit key>, "label": .., "secret": ..}`.
async fn local_admit(
    State(app): State<Arc<App>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if let Err(r) = local_gate(&app, &headers, addr) {
        return *r;
    }
    app.touch();
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(&body) else {
        return plain(StatusCode::BAD_REQUEST, "not available");
    };
    let get = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let (edit, label, secret) = (get("edit"), get("label"), get("secret"));
    let Some((board, Role::Edit)) = app.db.lookup(keys::hash(&edit)).await else {
        return plain(StatusCode::NOT_FOUND, "not available");
    };
    let Ok(room) = app.rooms.load(&app.db, board).await else {
        return plain(StatusCode::SERVICE_UNAVAILABLE, "not available");
    };
    // A-270 S2: remember the name this board is kept under (its history folder). Only a valid
    // board name is kept, so no path is ever built from anything else.
    let name = get("name");
    if local::valid_board_name(&name) {
        if let Ok(mut m) = app.names.lock() {
            m.insert(board, name);
        }
    }
    match room.agent_admit_direct(&secret, &label) {
        Ok(()) => json_ok(serde_json::json!({ "ok": true })),
        Err(_) => plain(StatusCode::BAD_REQUEST, "not available"),
    }
}

/// A-265: the board an edit key opens, as the board JSON of `store.rs`.
async fn local_dump(
    State(app): State<Arc<App>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if let Err(r) = local_gate(&app, &headers, addr) {
        return *r;
    }
    app.touch();
    let edit = serde_json::from_slice::<serde_json::Value>(&body)
        .ok()
        .and_then(|v| v.get("edit").and_then(|x| x.as_str().map(str::to_string)))
        .unwrap_or_default();
    let Some((board, Role::Edit)) = app.db.lookup(keys::hash(&edit)).await else {
        return plain(StatusCode::NOT_FOUND, "not available");
    };
    // What the storage thread has is what the room has written so far: flush first.
    app.db.flush().await;
    match app.db.load(board).await {
        Ok(l) => json_ok(store::to_json(&l)),
        Err(()) => plain(StatusCode::SERVICE_UNAVAILABLE, "not available"),
    }
}

/// A-265: make a board from a board JSON document, under fresh keys.
async fn local_import(
    State(app): State<Arc<App>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if let Err(r) = local_gate(&app, &headers, addr) {
        return *r;
    }
    app.touch();
    if app.db.is_full() {
        return plain(
            StatusCode::SERVICE_UNAVAILABLE,
            "storage is full; try again later",
        );
    }
    let Ok(doc) = serde_json::from_slice::<serde_json::Value>(&body) else {
        return plain(StatusCode::BAD_REQUEST, "not a board file");
    };
    let data = match store::from_json(&doc) {
        Ok(d) => d,
        Err(why) => {
            return secure(
                (
                    StatusCode::BAD_REQUEST,
                    [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                    why,
                )
                    .into_response(),
            );
        }
    };
    let edit = keys::random_key();
    let view = keys::view_key(&edit);
    match app
        .db
        .import(keys::hash(&edit), keys::hash(&view), data)
        .await
    {
        Some(_) => json_ok(serde_json::json!({ "edit": edit, "view": view })),
        None => plain(
            StatusCode::INTERNAL_SERVER_ERROR,
            "could not make the board",
        ),
    }
}

/// A-270 S1: put a board back to a document's content, keeping its keys (an in-place restore).
/// Body: `{"edit": <board edit key>, "doc": <board JSON>}`. Open tabs reconnect and see the old items.
async fn local_replace(
    State(app): State<Arc<App>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if let Err(r) = local_gate(&app, &headers, addr) {
        return *r;
    }
    app.touch();
    if app.db.is_full() {
        return plain(
            StatusCode::SERVICE_UNAVAILABLE,
            "storage is full; try again later",
        );
    }
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(&body) else {
        return plain(StatusCode::BAD_REQUEST, "not a board file");
    };
    let edit = v.get("edit").and_then(|x| x.as_str()).unwrap_or("");
    let Some((board, Role::Edit)) = app.db.lookup(keys::hash(edit)).await else {
        return plain(StatusCode::NOT_FOUND, "not available");
    };
    let data = match v.get("doc").map(store::from_json) {
        Some(Ok(d)) => d,
        Some(Err(why)) => {
            return secure(
                (
                    StatusCode::BAD_REQUEST,
                    [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                    why,
                )
                    .into_response(),
            );
        }
        None => return plain(StatusCode::BAD_REQUEST, "not a board file"),
    };
    if replace_board(&app, board, data).await {
        json_ok(serde_json::json!({ "ok": true }))
    } else {
        plain(
            StatusCode::INTERNAL_SERVER_ERROR,
            "could not replace the board",
        )
    }
}

/// Retire the live room first so none of its queued writes land on the new content, then let
/// everything already queued finish before the swap.
async fn replace_board(app: &Arc<App>, board: i64, data: db::Loaded) -> bool {
    app.rooms.replace_content(&app.db, board, data).await
}

/// A-270 S2: the page's history panel. `POST /api/history`, body
/// `{edit, op: "list"|"take"|"restore"|"diff", name?, id?, from?, to?}`. Needs the board's edit
/// key and a local relay whose bridge has signed the board in under its name; a public relay
/// answers 404. The history folder comes from that registered name only, never from the body.
async fn api_history(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if foreign_origin(&headers) || !loopback_host(&headers) {
        return plain(StatusCode::FORBIDDEN, "wrong origin");
    }
    app.touch();
    let Some(root) = app.cfg.data_dir.clone() else {
        return plain(StatusCode::NOT_FOUND, "not available");
    };
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(&body) else {
        return plain(StatusCode::BAD_REQUEST, "not available");
    };
    let text = |k: &str| v.get(k).and_then(|x| x.as_str()).map(String::from);
    let edit = text("edit").unwrap_or_default();
    let Some((board, Role::Edit)) = app.db.lookup(keys::hash(&edit)).await else {
        return plain(StatusCode::NOT_FOUND, "not available");
    };
    let name = app.names.lock().ok().and_then(|m| m.get(&board).cloned());
    let Some(name) = name.filter(|n| local::valid_board_name(n)) else {
        return plain(
            StatusCode::NOT_FOUND,
            "history is not available for this board",
        );
    };
    let h = history::History::new(&root, &name);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let fail = |why: String| json_ok(serde_json::json!({ "ok": false, "error": why }));
    // the id a person picked: a number as text, or a name
    let which = |k: &str| {
        v.get(k).map(|x| {
            x.as_str()
                .map(String::from)
                .unwrap_or_else(|| x.to_string())
        })
    };
    match text("op").as_deref() {
        Some("list") => {
            let rows: Vec<_> = h.list().iter().map(|m| m.to_json()).collect();
            json_ok(serde_json::json!({ "ok": true, "snapshots": rows }))
        }
        Some("take") => {
            let Some(n) = text("name").filter(|n| local::valid_board_name(n)) else {
                return fail("a snapshot name: 1-40 letters, digits, - or _".into());
            };
            app.db.flush().await;
            let Ok(l) = app.db.load(board).await else {
                return plain(StatusCode::SERVICE_UNAVAILABLE, "not available");
            };
            match h.take(
                &store::to_json(&l),
                "page",
                "named in the page",
                Some(&n),
                now,
            ) {
                Ok(Some(m)) => json_ok(serde_json::json!({ "ok": true, "snapshot": m.to_json() })),
                Ok(None) => fail("nothing to keep".into()),
                Err(e) => fail(e.to_string()),
            }
        }
        Some("diff") => {
            let (Some(a), Some(b)) = (which("from"), which("to")) else {
                return fail("from and to: snapshot ids".into());
            };
            match (h.doc(&a), h.doc(&b)) {
                (Ok((_, da)), Ok((_, db))) => {
                    json_ok(serde_json::json!({ "ok": true, "diff": history::diff(&da, &db) }))
                }
                (Err(e), _) | (_, Err(e)) => fail(e),
            }
        }
        Some("restore") => {
            if app.db.is_full() {
                return plain(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "storage is full; try again later",
                );
            }
            let Some(id) = which("id") else {
                return fail("id: a snapshot id or name".into());
            };
            let (meta, old) = match h.doc(&id) {
                Ok(x) => x,
                Err(e) => return fail(e),
            };
            // what is there now is kept first: a restore never destroys anything
            app.db.flush().await;
            let Ok(l) = app.db.load(board).await else {
                return plain(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "could not read the board to keep it first; nothing was restored",
                );
            };
            if let Err(e) = h.take(
                &store::to_json(&l),
                "page",
                &format!("before restoring snapshot {}", meta.seq),
                None,
                now,
            ) {
                eprintln!("history: snapshot before restore failed: {e}");
                return plain(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "could not keep the current board first; nothing was restored",
                );
            }
            let mut doc = old;
            if let Some(o) = doc.as_object_mut() {
                o.remove("board");
            }
            let data = match store::from_json(&doc) {
                Ok(d) => d,
                Err(why) => return fail(why.to_string()),
            };
            if replace_board(&app, board, data).await {
                json_ok(serde_json::json!({ "ok": true, "restored": meta.seq }))
            } else {
                plain(StatusCode::INTERNAL_SERVER_ERROR, "could not restore")
            }
        }
        _ => fail("op: list, take, diff or restore".into()),
    }
}

/// A-248: the agent endpoint. Every refusal before the JSON-RPC is plain and carries no detail.
async fn mcp_post(
    State(app): State<Arc<App>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: axum::body::Body,
) -> Response {
    app.touch();
    let local_ok = app.cfg.local_key.is_some() && local_peer(&headers, addr);
    if !local_ok && !mcp::is_https(&headers, app.proxied(addr)) {
        return plain(StatusCode::FORBIDDEN, "https only");
    }
    if foreign_origin(&headers) {
        return plain(StatusCode::FORBIDDEN, "wrong origin");
    }
    let ip = client_ip(&app, &headers, addr);
    if !app.ips.may_mcp(ip) {
        return plain(StatusCode::TOO_MANY_REQUESTS, "slow down");
    }
    // The body is read here, under a time limit of its own (a slow sender is let go).
    let limit = if local_ok {
        mcp::MAX_BODY_LOCAL
    } else {
        mcp::MAX_BODY
    };
    let body = match tokio::time::timeout(mcp::READ_TIME, axum::body::to_bytes(body, limit)).await {
        Ok(Ok(b)) => b,
        // Locally say why: the one user is the one who needs to know what to send instead.
        Ok(Err(_)) if local_ok => {
            return plain(
                StatusCode::PAYLOAD_TOO_LARGE,
                "the request is larger than 512 KiB; send fewer ops or nodes per call",
            )
        }
        _ => return plain(StatusCode::BAD_REQUEST, "not available"),
    };
    let secret = mcp::session_secret(&headers);
    let mut budget = app.ips.agent_budget(ip);
    match mcp::answer(
        &body,
        secret,
        &ip.to_string(),
        &app.rooms,
        &app.db,
        app.next_conn.fetch_add(1, Ordering::Relaxed),
        &mut budget,
    )
    .await
    {
        Some(v) => secure(
            (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "application/json")],
                v.to_string(),
            )
                .into_response(),
        ),
        None => plain(StatusCode::ACCEPTED, ""),
    }
}

async fn ws_upgrade(
    State(app): State<Arc<App>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if foreign_origin(&headers) || (app.cfg.local_key.is_some() && !loopback_host(&headers)) {
        return plain(StatusCode::FORBIDDEN, "wrong origin");
    }
    let ip = client_ip(&app, &headers, addr);
    let guard = match app.ips.connect(ip) {
        Ok(g) => g,
        Err(why) => return plain(StatusCode::TOO_MANY_REQUESTS, why),
    };
    ws.max_message_size(MAX_MSG)
        .max_frame_size(MAX_MSG)
        .on_upgrade(move |sock| connection(app, sock, guard))
}

fn err_msg(code: &str, m: &str) -> Message {
    Message::Text(format!(r#"{{"t":"err","code":"{code}","m":"{m}"}}"#).into())
}

const SEND_TIMEOUT: Duration = Duration::from_secs(10);

/// Why a send failed, so the close that follows can say so.
#[derive(Debug, PartialEq)]
enum SendFail {
    /// The peer did not take the frame within [`SEND_TIMEOUT`].
    Timeout,
    /// The socket is already closed or broken.
    Closed,
}

impl SendFail {
    /// What to tell the client, if it can still hear it.
    fn why(&self) -> (&'static str, &'static str) {
        match self {
            SendFail::Timeout => SLOW,
            SendFail::Closed => ("closed", "the connection was closed"),
        }
    }
}

const IDLE: (&str, &str) = ("idle", "nothing heard from this connection for 80 seconds");

async fn send(sock: &mut WebSocket, m: Message) -> Result<(), SendFail> {
    match tokio::time::timeout(SEND_TIMEOUT, sock.send(m)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(_)) => Err(SendFail::Closed),
        Err(_) => Err(SendFail::Timeout),
    }
}

async fn bye(mut sock: WebSocket, code: &str, m: &str) {
    let _ = send(&mut sock, err_msg(code, m)).await;
    hang_up(sock).await;
}

/// Close politely: send a close frame, then read until the peer closes too.
/// Dropping a socket with unread data resets it, and the peer can lose the
/// last message we sent.
async fn hang_up(mut sock: WebSocket) {
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        if sock.send(Message::Close(None)).await.is_ok() {
            while let Some(Ok(_)) = sock.recv().await {}
        }
    })
    .await;
}

struct SocketCount(Arc<App>);
impl SocketCount {
    fn new(app: &Arc<App>) -> SocketCount {
        app.sockets.fetch_add(1, Ordering::Relaxed);
        app.touch();
        SocketCount(app.clone())
    }
}
impl Drop for SocketCount {
    fn drop(&mut self) {
        self.0.sockets.fetch_sub(1, Ordering::Relaxed);
        self.0.touch();
    }
}

async fn connection(app: Arc<App>, mut sock: WebSocket, guard: IpGuard) {
    let _count = SocketCount::new(&app);
    // The first message must be a join.
    let first = tokio::time::timeout(Duration::from_secs(10), sock.recv()).await;
    let Ok(Some(Ok(Message::Text(text)))) = first else {
        return bye(sock, "bad", "expected a join message").await;
    };
    let Ok(In::Join { key, who }) = serde_json::from_str::<In>(&text) else {
        return bye(sock, "bad", "expected a join message").await;
    };
    if !keys::valid_key(&key) {
        return bye(sock, "gone", "no such board").await;
    }
    let Some((board, role)) = app.db.lookup(keys::hash(&key)).await else {
        return bye(sock, "gone", "no such board").await;
    };
    let who_hash = match (role, who.as_deref()) {
        (Role::Edit, Some(w)) if keys::valid_who(w) => Some(keys::hash(w)),
        (Role::Edit, _) => {
            return bye(sock, "bad", "an edit link needs a contributor secret").await
        }
        (Role::View, _) => None,
    };
    let view = (role == Role::Edit).then(|| keys::view_key(&key));
    let conn = app.next_conn.fetch_add(1, Ordering::Relaxed);

    let held = guard.held();
    let joined = app
        .rooms
        .join(&app.db, board, |r| {
            r.join_from(
                conn,
                role,
                who_hash,
                view.as_deref(),
                &app.db,
                Some(&held),
                || guard.may_add_layer(),
            )
        })
        .await;
    let (room, mut joined) = match joined {
        Ok(j) => j,
        Err(Refused::Unreadable) => {
            return bye(
                sock,
                "busy",
                "this board can't be opened right now; try again later",
            )
            .await
        }
        Err(Refused::Full) => {
            return bye(sock, "busy", "this board has too many connections").await
        }
        Err(Refused::Busy) => {
            return bye(sock, "busy", "the server is at capacity; try again later").await
        }
    };

    // A-248: the owner is the contributor whose secret made layer 1, read from
    // storage after the join is queued. Unknown or none: nobody is admin.
    if let (Some(me), Role::Edit) = (who_hash, role) {
        joined.peer.admin = app.db.owner(board).await == Some(me);
        if joined.peer.admin {
            // Only the owner is told, so the page shows the Agent access menu to nobody else.
            room.agent_hello(joined.peer.conn);
        }
    }

    let reason = relay(&app, &room, &mut sock, &mut joined, guard.budget()).await;

    room.leave(joined.peer);
    app.rooms.left(room);
    match reason {
        Some((code, m)) => bye(sock, code, m).await,
        None => hang_up(sock).await,
    }
}

const LOST: (&str, &str) = ("busy", "this board had a storage error; reconnecting");
const SLOW: (&str, &str) = (
    "slow",
    "this connection cannot keep up with this board; reconnecting",
);

/// What a connection may queue of the board's broadcasts while its snapshot
/// is still being sent. The frames are shared with every other receiver, so
/// this bounds the queue's length rather than memory the connection owns.
const CATCH_UP_BYTES: usize = 8 * 1024 * 1024;

/// The whole snapshot must be sent within this, plus [`catch_up_time`]'s share for its size,
/// or the join is dropped with its charges (council P3-B): a slow reader cannot hold its
/// copy of the board, and the memory budget it is charged to, for longer.
pub const CATCH_UP_MIN: Duration = Duration::from_secs(30);
/// The slowest link a big snapshot is waited for, in bytes a second (about 2 Mbit/s).
pub const CATCH_UP_RATE: u64 = 256 * 1024;

/// How long a join may take to send `bytes` of snapshot.
fn catch_up_time(cfg: &Config, bytes: usize) -> Duration {
    cfg.catch_up_min
        + Duration::from_millis((bytes as u64).saturating_mul(1000) / cfg.catch_up_rate.max(1))
}

/// Whether a broadcast is for this peer.
fn for_peer(out: &room::Out, peer: room::Peer) -> bool {
    out.skip != peer.conn && (out.only == 0 || out.only == peer.conn)
}

/// Send the snapshot, reading the board's broadcasts at the same time, so a
/// slow link with a big snapshot does not overflow the broadcast ring and
/// get dropped, only to reconnect and do the same again. What arrives
/// meanwhile is queued and sent after the snapshot, in order.
async fn catch_up(
    sock: &mut WebSocket,
    joined: &mut room::Joined,
    mem: Arc<memory::Memory>,
) -> Result<(), Option<(&'static str, &'static str)>> {
    let peer = joined.peer;
    let mut snapshot = std::mem::take(&mut joined.snapshot).into_iter();
    let mut queue: VecDeque<Utf8Bytes> = VecDeque::new();
    let mut held = 0usize;
    // What the queue holds is charged to the shared budget (W5), not only to its own cap.
    let mut charge = memory::Queued::new(mem);
    loop {
        let text = match snapshot.next() {
            Some(t) => t,
            // the chunks are sent: let their build (and any charge for it) go (H4)
            None => {
                joined.hold = None;
                joined.live = None;
                match queue.pop_front() {
                    Some(t) => {
                        held -= t.len();
                        charge.sub(t.len());
                        t
                    }
                    None => return Ok(()),
                }
            }
        };
        let sent = send(sock, Message::Text(text));
        tokio::pin!(sent);
        loop {
            tokio::select! {
                biased;
                ok = &mut sent => {
                    if let Err(e) = ok {
                        return Err(Some(e.why()));
                    }
                    break;
                }
                out = joined.rx.recv() => {
                    absorb(out, peer, &mut held, &mut charge, &mut queue)?;
                }
            }
        }
        // `sent` is polled first, so a chunk that goes out at once never lets the select
        // read the ring: take what has arrived before the next chunk, or a busy runtime
        // lets 256 broadcasts pile up and the join is dropped as slow (f2750fad27b9).
        drain(&mut joined.rx, peer, &mut held, &mut charge, &mut queue)?;
    }
}

/// Queue one broadcast for the snapshot's join, or say why the join must end.
fn absorb(
    out: Result<room::Out, RecvError>,
    peer: room::Peer,
    held: &mut usize,
    charge: &mut memory::Queued,
    queue: &mut VecDeque<Utf8Bytes>,
) -> Result<(), Option<(&'static str, &'static str)>> {
    match out {
        Ok(out) => {
            if out.end {
                return Err(Some(LOST));
            }
            if !for_peer(&out, peer) {
                return Ok(());
            }
            *held += out.text.len();
            if *held > CATCH_UP_BYTES || !charge.add(out.text.len()) {
                return Err(Some(SLOW));
            }
            if out.multi {
                queue.extend(out.frames().map(|f| Utf8Bytes::from(f.to_string())));
            } else {
                queue.push_back(out.text);
            }
            Ok(())
        }
        Err(RecvError::Lagged(_)) => Err(Some(SLOW)),
        Err(RecvError::Closed) => Err(Some(LOST)),
    }
}

/// Take every broadcast already waiting, without waiting for more.
fn drain(
    rx: &mut broadcast::Receiver<room::Out>,
    peer: room::Peer,
    held: &mut usize,
    charge: &mut memory::Queued,
    queue: &mut VecDeque<Utf8Bytes>,
) -> Result<(), Option<(&'static str, &'static str)>> {
    loop {
        match rx.try_recv() {
            Err(TryRecvError::Empty) => return Ok(()),
            Err(TryRecvError::Closed) => {
                return absorb(Err(RecvError::Closed), peer, held, charge, queue)
            }
            Err(TryRecvError::Lagged(n)) => {
                return absorb(Err(RecvError::Lagged(n)), peer, held, charge, queue)
            }
            Ok(out) => absorb(Ok(out), peer, held, charge, queue)?,
        }
    }
}

#[cfg(test)]
mod origin_tests {
    use super::*;

    fn with(values: &[&[u8]]) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(header::HOST, "board.example".parse().unwrap());
        for v in values {
            h.append(header::ORIGIN, HeaderValue::from_bytes(v).unwrap());
        }
        h
    }

    #[test]
    fn a_missing_or_matching_origin_is_let_through() {
        assert!(!foreign_origin(&with(&[])));
        assert!(!foreign_origin(&with(&[b"https://board.example"])));
    }

    #[test]
    fn an_odd_origin_is_refused() {
        assert!(foreign_origin(&with(&[b"https://other.example"])));
        assert!(foreign_origin(&with(&[
            b"https://board.example",
            b"https://other.example"
        ])));
        assert!(foreign_origin(&with(&[b"https://board.example\xff"])));
    }
}

#[cfg(test)]
mod catch_up_tests {
    use super::*;

    fn out(n: usize) -> room::Out {
        room::Out {
            skip: 0,
            only: 0,
            text: format!("p{n}").into(),
            end: false,
            multi: false,
        }
    }

    /// The slow-link flake: 400 broadcasts against a 256-slot ring, with the reader taking
    /// them between chunks, must lose none. Without `drain` between the two bursts the ring
    /// overflows and the reader sees Lagged.
    #[test]
    fn draining_between_chunks_keeps_a_ring_from_lagging() {
        let (tx, mut rx) = broadcast::channel::<room::Out>(256);
        let peer = room::Peer {
            conn: 7,
            role: db::Role::Edit,
            layer: 0,
            admin: false,
        };
        let mem = Arc::new(memory::Memory::new(64 << 20, 8));
        let mut charge = memory::Queued::new(mem);
        let (mut held, mut queue) = (0usize, VecDeque::new());
        for n in 0..200 {
            assert!(tx.send(out(n)).is_ok());
        }
        assert!(drain(&mut rx, peer, &mut held, &mut charge, &mut queue).is_ok());
        for n in 200..400 {
            assert!(tx.send(out(n)).is_ok());
        }
        assert!(drain(&mut rx, peer, &mut held, &mut charge, &mut queue).is_ok());
        assert_eq!(queue.len(), 400);
        assert_eq!(&*queue[399], "p399");
    }

    #[test]
    fn a_lagged_ring_still_ends_the_join_as_slow() {
        let (tx, mut rx) = broadcast::channel::<room::Out>(4);
        let peer = room::Peer {
            conn: 7,
            role: db::Role::Edit,
            layer: 0,
            admin: false,
        };
        let mem = Arc::new(memory::Memory::new(64 << 20, 8));
        let mut charge = memory::Queued::new(mem);
        let (mut held, mut queue) = (0usize, VecDeque::new());
        for n in 0..10 {
            assert!(tx.send(out(n)).is_ok());
        }
        assert_eq!(
            drain(&mut rx, peer, &mut held, &mut charge, &mut queue),
            Err(Some(SLOW))
        );
    }
}

/// Pump messages both ways until the connection ends. Returns an error to
/// report to the client, if any.
async fn relay(
    app: &App,
    room: &Room,
    sock: &mut WebSocket,
    joined: &mut room::Joined,
    mut budget: Budget,
) -> Option<(&'static str, &'static str)> {
    let bytes = joined.snapshot.iter().map(|t| t.len()).sum();
    let queue = catch_up(sock, joined, app.rooms.budget());
    let done = tokio::time::timeout(catch_up_time(&app.cfg, bytes), queue).await;
    if !matches!(done, Ok(Ok(()))) {
        // let the charges go now, not after the goodbye (which can take seconds more)
        joined.hold = None;
        joined.live = None;
    }
    match done {
        Ok(Ok(())) => {}
        Ok(Err(why)) => return why,
        Err(_) => return Some(SLOW),
    }
    let peer = joined.peer;
    // Subscribed before this check, so a loss after it arrives as an `end`.
    if room.is_dead() {
        return Some(LOST);
    }
    let mut bucket = Bucket::new(600.0, 300.0);
    // Bytes: a burst of 2 MB (a few very long strokes), then 256 KB a second.
    let mut bytes = Bucket::new(2.0 * 1024.0 * 1024.0, 256.0 * 1024.0);
    let mut ping = tokio::time::interval(Duration::from_secs(25));
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut heard = Instant::now();
    loop {
        tokio::select! {
            m = sock.recv() => match m {
                Some(Ok(Message::Text(t))) => {
                    heard = Instant::now();
                    if !bucket.take() || !bytes.take_n(t.len() as f64) {
                        return Some(("rate", "sending too fast"));
                    }
                    room.handle(peer, &t, &app.db, &mut budget);
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => heard = Instant::now(),
                Some(Ok(Message::Binary(_) | Message::Close(_))) | Some(Err(_)) | None => return None,
            },
            out = joined.rx.recv() => match out {
                Ok(out) => {
                    if out.end {
                        return Some(LOST);
                    }
                    if !for_peer(&out, peer) {
                        continue;
                    }
                    for f in out.frames() {
                        if let Err(e) = send(sock, Message::Text(Utf8Bytes::from(f.to_string()))).await {
                            return Some(e.why());
                        }
                    }
                }
                // Too far behind: drop the connection, saying why; the page
                // backs off, reconnects and gets a fresh snapshot.
                Err(RecvError::Lagged(_)) => return Some(SLOW),
                Err(RecvError::Closed) => return Some(LOST),
            },
            _ = ping.tick() => {
                if heard.elapsed() > Duration::from_secs(80) {
                    return Some(IDLE);
                }
                if let Err(e) = send(sock, Message::Ping(Default::default())).await {
                    return Some(e.why());
                }
            }
        }
    }
}

async fn janitor(app: Arc<App>) {
    let mut tick = tokio::time::interval(Duration::from_secs(600));
    let mut n = 0u32;
    loop {
        tick.tick().await;
        app.ips.prune();
        if app.cfg.ttl_days > 0 && n.is_multiple_of(6) {
            let skip = app.rooms.boards();
            let cutoff = db::now() - i64::from(app.cfg.ttl_days) * 86_400;
            let gone = app.db.sweep(cutoff, skip).await;
            if gone > 0 {
                eprintln!(
                    "wb-relay: deleted {gone} boards not opened for {} days",
                    app.cfg.ttl_days
                );
            }
        }
        n = n.wrapping_add(1);
    }
}

/// Run the relay on `listener` until `stop` resolves.
pub async fn serve(
    listener: TcpListener,
    cfg: Config,
    stop: impl std::future::Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let db = Db::open_with(&cfg.db_path, cfg.max_db).map_err(std::io::Error::other)?;
    let grace = cfg.unload_grace;
    let (max_loaded, max_rooms) = (cfg.max_loaded, cfg.max_rooms);
    let local_mode = cfg.local_key.is_some();
    let ips = IpLimits::new(cfg.max_db, cfg.ttl_days);
    let app = Arc::new(App {
        cfg,
        db: db.clone(),
        rooms: {
            let r = Rooms::new(grace, memory::Memory::new(max_loaded, max_rooms));
            r.set_open_edit(local_mode);
            r
        },
        ips,
        next_conn: AtomicU64::new(1),
        last_seen: AtomicU64::new(0),
        sockets: AtomicUsize::new(0),
        started: std::time::Instant::now(),
        assets: assets(),
        names: Default::default(),
    });
    let jan = tokio::spawn(janitor(app.clone()));

    async fn page(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
        serve_asset(&app, "/", &headers).await
    }
    async fn file(
        State(app): State<Arc<App>>,
        uri: axum::http::Uri,
        headers: HeaderMap,
    ) -> Response {
        serve_asset(&app, uri.path(), &headers).await
    }
    async fn hashed(
        State(app): State<Arc<App>>,
        axum::extract::Path((ver, name)): axum::extract::Path<(String, String)>,
        headers: HeaderMap,
    ) -> Response {
        // files read from a directory change under a running relay: never keep those
        let known = app.cfg.web_dir.is_none() && ver == version(&app.assets);
        if !known || !HASHED.contains(&name.as_str()) {
            return plain(StatusCode::NOT_FOUND, "not found");
        }
        let mut res = serve_asset(&app, &format!("/{name}"), &headers).await;
        res.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=31536000, immutable"),
        );
        res
    }
    async fn fallback(method: Method) -> Response {
        if method == Method::GET {
            plain(StatusCode::NOT_FOUND, "not found")
        } else {
            plain(StatusCode::METHOD_NOT_ALLOWED, "method not allowed")
        }
    }

    let router = Router::new()
        .route("/", get(page))
        .route("/b/{key}", get(page))
        .route("/v/{ver}/{name}", get(hashed))
        .route("/boot.js", get(file))
        .route("/page.js", get(file))
        .route("/page_bg.wasm", get(file))
        .route("/app.css", get(file))
        .route("/favicon.svg", get(file))
        .route("/LICENSE", get(file))
        .route("/NOTICE", get(file))
        .route("/DEJAVU-LICENSE.txt", get(file))
        .route("/THIRD-PARTY-NOTICES.txt", get(file))
        .route(
            "/favicon.ico",
            get(|| async { plain(StatusCode::NO_CONTENT, "") }),
        )
        .route("/api/boards", post(create_board))
        .route(
            "/mcp",
            post(mcp_post).layer(axum::extract::DefaultBodyLimit::max(mcp::MAX_BODY_LOCAL)),
        )
        .route(
            "/api/history",
            post(api_history).layer(axum::extract::DefaultBodyLimit::max(4096)),
        )
        .route("/local/ping", get(local_ping))
        .route(
            "/local/admit",
            post(local_admit).layer(axum::extract::DefaultBodyLimit::max(4096)),
        )
        .route(
            "/local/dump",
            post(local_dump).layer(axum::extract::DefaultBodyLimit::max(4096)),
        )
        .route(
            "/local/replace",
            post(local_replace).layer(axum::extract::DefaultBodyLimit::max(store::MAX_DOC + 4096)),
        )
        .route(
            "/local/import",
            post(local_import).layer(axum::extract::DefaultBodyLimit::max(store::MAX_DOC)),
        )
        .route("/ws", get(ws_upgrade))
        .route("/healthz", get(|| async { plain(StatusCode::OK, "ok") }))
        .fallback(fallback)
        .with_state(app.clone());

    let idle_app = app.clone();
    let idle = async move {
        let Some(limit) = idle_app.cfg.idle_exit else {
            return std::future::pending::<()>().await;
        };
        loop {
            tokio::time::sleep(Duration::from_secs(5).min(limit)).await;
            let quiet = idle_app.started.elapsed().as_secs()
                - idle_app
                    .last_seen
                    .load(Ordering::Relaxed)
                    .min(idle_app.started.elapsed().as_secs());
            if idle_app.sockets.load(Ordering::Relaxed) == 0 && quiet >= limit.as_secs() {
                break;
            }
        }
    };
    let res = tokio::select! {
        r = axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>()) => r,
        _ = stop => Ok(()),
        _ = idle => Ok(()),
    };
    jan.abort();
    db.flush().await;
    res
}

#[cfg(test)]
mod about_tests {
    use super::*;

    #[test]
    fn the_page_keyboard_handler_leaves_the_about_panel_its_keys() {
        let web = include_str!("../../page/src/web.rs");
        let h = web
            .split("listen(&w, \"keydown\"")
            .nth(1)
            .expect("keydown handler");
        let head = &h[..h.find("input::key(").expect("key call")];
        assert!(head.contains("closest(&e, \"#about\").is_some()"));
    }

    #[test]
    fn the_about_panel_names_the_release_the_licence_and_the_source() {
        let html = include_str!("../../web/index.html");
        assert!(html.contains(&format!("Whiteboard</b> v{RELEASE}")));
        assert!(html.contains("Licensed under AGPL-3.0-only"));
        for (file, _) in LICENCES {
            assert!(html.contains(&format!("href=\"/{file}\"")), "{file}");
        }
        assert!(html.contains("https://github.com/horsfall-sh/plasma-whiteboard"));
        assert!(html.contains("Copyright 2026 James Horsfall"));
        // It sits outside the board and needs no script, so nothing is drawn into a board.
        let board = html.split("<div id=\"board\">").nth(1).unwrap();
        let board = board.split("<div id=\"bar\"").next().unwrap();
        assert!(!board.contains("about"));
        assert!(!html.contains("<script>"));
        // style-src is 'self': a style attribute is refused and logged on every load
        assert!(!html.contains("style="));
    }

    #[test]
    fn the_licence_served_is_the_agpl_text() {
        let lic = include_str!("../../LICENSE");
        assert!(lic.contains("GNU AFFERO GENERAL PUBLIC LICENSE"));
        assert!(lic.contains("13. Remote Network Interaction"));
        assert!(!lic.contains("Apache License"));
        assert!(include_str!("../../NOTICE").contains("AGPL-3.0-only"));
        for toml in [
            include_str!("../Cargo.toml"),
            include_str!("../../page/Cargo.toml"),
            include_str!("../../smooth/Cargo.toml"),
            include_str!("../../crumple/Cargo.toml"),
        ] {
            assert!(toml.contains("license = \"AGPL-3.0-only\""));
        }
    }

    #[test]
    fn the_notice_names_both_font_copyright_holders() {
        let notice = include_str!("../../NOTICE");
        assert!(notice.contains("Copyright (c) 2003 by Bitstream, Inc."));
        assert!(notice.contains("Copyright (c) 2006 by Tavmjong Bah"));
    }

    // A dependency that changes without `python3 scripts/third-party-notices.py` fails here.
    #[test]
    fn the_third_party_notices_name_every_crate_the_lock_files_do() {
        use std::collections::BTreeSet;
        let mut locked = BTreeSet::new();
        for lock in [
            include_str!("../Cargo.lock"),
            include_str!("../../page/Cargo.lock"),
        ] {
            for package in lock.split("[[package]]").skip(1) {
                let field = |key: &str| {
                    let line = package.lines().find_map(|l| l.strip_prefix(key));
                    line.map(|v| v.trim_matches('"').to_string())
                };
                if field("source = ").is_some() {
                    let name = field("name = ").expect("a name");
                    locked.insert(format!(
                        "{name} {}",
                        field("version = ").expect("a version")
                    ));
                }
            }
        }
        let text = include_str!("../THIRD-PARTY-NOTICES.txt");
        let lists = text
            .split_once("== Crates ==")
            .and_then(|(_, rest)| rest.split_once("== Licence texts =="))
            .expect("the two section headings")
            .0;
        let listed: BTreeSet<String> = lists
            .lines()
            .filter_map(|l| l.strip_prefix("* ").or_else(|| l.strip_prefix("- ")))
            .map(|l| l.split(" | ").next().unwrap_or(l).to_string())
            .collect();
        assert_eq!(listed, locked);
        // musl's own file, whole: it names parts under other licences.
        assert!(text.contains("The TRE regular expression implementation"));
    }

    // A-249: v0.5.10.1 shipped still saying v0.5.10, because RELEASE was not bumped. The newest
    // CHANGELOG heading (its version, up to the first space) is the release; RELEASE and the
    // About panel must say exactly that, so a hotfix cannot ship a stale marker. A hotfix heading
    // such as `v0.5.10.1` therefore needs RELEASE `0.5.10.1`.
    #[test]
    fn release_marker_equals_the_newest_changelog_heading() {
        let log = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../CHANGELOG.md"))
            .unwrap();
        let head = log
            .lines()
            .find_map(|l| l.strip_prefix("## v"))
            .expect("a release heading");
        let newest = head.split_whitespace().next().unwrap();
        assert_eq!(RELEASE, newest, "RELEASE is stale against CHANGELOG.md");
    }

    // The Docker context of `make linux` must carry every file the release build embeds
    // (v0.5.10 shipped without LICENSE in it). Runs the same guard as `make check-tar`.
    #[test]
    fn every_embedded_file_is_in_the_linux_docker_context() {
        use std::process::Command;
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let make = std::fs::read_to_string(root.join("Makefile")).unwrap();
        let list: Vec<&str> = make
            .lines()
            .find_map(|l| l.strip_prefix("TAR_PATHS = "))
            .expect("TAR_PATHS in the Makefile")
            .split_whitespace()
            .collect();
        let run = |paths: &[&str]| {
            Command::new("sh")
                .arg("scripts/check-tar-includes.sh")
                .args(paths)
                .current_dir(&root)
                .output()
                .expect("sh runs")
        };
        let ok = run(&list);
        assert!(
            ok.status.success(),
            "{}",
            String::from_utf8_lossy(&ok.stderr)
        );
        // Image recipes kept outside this repository copy these paths and no others, and
        // editing TAR_PATHS does not change them: an embedded file must sit under one.
        const IMAGE_PATHS: [&str; 7] = [
            "relay", "web", "page", "smooth", "crumple", "LICENSE", "NOTICE",
        ];
        let image = run(&IMAGE_PATHS);
        assert!(
            image.status.success(),
            "an image build would not copy it: {}",
            String::from_utf8_lossy(&image.stderr)
        );
        // The guard bites: without LICENSE in the list it fails.
        let short: Vec<&str> = list.iter().copied().filter(|p| *p != "LICENSE").collect();
        assert!(!run(&short).status.success());
    }
}

#[cfg(test)]
mod golden;
