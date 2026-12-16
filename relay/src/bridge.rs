//! A-265 local mode, the process side: the stdio bridge a Claude session registers with
//! `claude mcp add whiteboard -- wb-relay local-mcp`, and the detached relay it starts.
//!
//! The bridge speaks MCP on stdin and stdout. It finds the local relay (or starts one), signs
//! itself in with the per-run key (no code, no question to the user), keeps the project's
//! `.whiteboard/` store, and forwards the drawing tools to the relay's `/mcp`.

use crate::{keys, local, store};
use serde_json::{json, Value};
use std::{
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
};

/// A change is written to its board file this long after the last one.
pub const DEBOUNCE: Duration = Duration::from_millis(1500);
/// The detached relay stops after this long with no request and no open socket.
pub const IDLE_EXIT: Duration = Duration::from_secs(30 * 60);
const WAIT: Duration = Duration::from_secs(30);
/// No answer from the relay is larger than this (the biggest board file is 64 MiB).
const MAX_REPLY: u64 = 80 * 1024 * 1024;

/// The text `initialize` hands every client: how to work here.
pub const INSTRUCTIONS: &str = "This is the local whiteboard of this project. You are already signed in: there is no join code, no key and no approval step. Never ask the user for a code or a key.\n\
1. Call wb_boards to see the boards, then wb_create {name} for a new one or wb_open {name} for an old one. Both return a link the user can open in a browser. wb_open always returns the link of the LIVE board; wb_load of a board that is already live does not copy it, it returns the same live link.\n\
2. Draw with wb_diagram, wb_import or wb_edit. Read the board and what changed with wb_read.\n\
3. Changes are written to <data folder>/boards/<name>.wb.json (the data folder is .whiteboard unless --data says otherwise) a moment after each one (tool output gives the absolute path). Call wb_save before you end a task.\n\
4. wb_export writes an SVG picture into <data folder>/exports/ and returns its absolute path and size (inline: true also returns the SVG text; file: NAME replaces one stable file instead of adding numbered ones). wb_render returns the board as a PNG image you can look at (and saves exports/NAME.png). wb_load puts a saved board file back on a relay that lost it.\n\
\n\
Facts to know before you lay anything out:\n\
- The page is x -1.0..2.0, y -0.5625..1.125 (16:9; the centre page is x 0..1, y 0..0.5625). Anything placed past it is refused with an error naming the item. wb_read gives board.page.\n\
- Names and groups are 1 to 40 letters, digits, - or _. A group is only a tag and draws nothing: draw tier frames yourself (frame shapes). wb_diagram node text is up to 80 characters and 4 lines; wb_edit labels up to 200; every op that takes ids takes up to 50 per op; up to 100 ops per wb_edit call (the request may be 512 KiB on this local relay; a shared board takes 8 KiB).\n\
- move is RELATIVE (dx, dy); `move_by` is the same op. undo must be the first op of a call.\n\
- repoint and add_line take a shape name, or {n, s, t} per end: s the side (0 top, 1 right, 2 bottom, 3 left), t 0-1 along that side. An end you give s or t for is pinned and keeps them through moves and resizes; a plain name is free, and arrows re-pick free sides on their own when a shape moves. reroute {id | ids | all, unpin?} re-picks and re-routes on demand (ids may be arrows or shapes). layout {mode: columns|rows|tiers (tiers = rows), tiers: [[names]..] | by: group|arrows (none: by arrows), ids | all (up to 500 shapes, not with tiers), gap?, tier_gap?, order?} puts shapes into tiers in one step (sizes kept, inside the page, arrows re-routed). Labels place themselves off other lines, labels and shapes; nudge one with the label_dx, label_dy and label_t styles. Lints now include parallel_segments, shared_anchor and crossings. The label_max_width style lets a label widen along a long level run.\n\
- A failed call says `op N (name): reason` and changes nothing. The edit result lists `added`, `changed` and `removed`. The crosses_page_line lint is off unless set_board {lint_page_lines: true}.\n\
\n\
How to get a clean diagram with these tools:\n\
1. Start from the page bounds above and leave the top free for frame titles.\n\
2. Lay out columns by tier. Put each outside party in the column next to the tier it talks to, so an arrow crosses only the frames it connects.\n\
3. Give a hub with many connections room: make it tall, stack its peers beside it with each peer level with a different t on the hub's facing side, then repoint each arrow with both ends given as {n, s, t}. This turns looping, merged lines into separate straight ones.\n\
4. Use layout for whole tiers, then move shapes freely: free arrow ends follow on their own, and an end you pinned with {n, s, t} stays. Use reroute to re-pick everything after a big rearrangement.\n\
5. Prune before styling. When a diagram is too busy, remove lines or fold low-value flows into box text; restyling does not make a busy diagram readable.\n\
6. Draw an optional feature that touches many flows as an overlay, not as wiring: mark each affected flow's label with a symbol, show the overlay's parts as unconnected boxes with the same symbol and one legend line, and draw the full detail on a separate board.\n\
7. Make labels readable: arrow labels at size S and bold, text one shade darker than the line, legend text the same size as the labels, short legend lines.\n\
8. Check what the person will see: after a big edit, wb_render and look (it returns a PNG you can see; region or ids zoom in, max_px caps the size), or export (wb_export), view the exact link you gave, and look at it. Lint alone passes layouts a person finds unreadable.\n\
9. Before you share a link, make sure it is the live board (wb_open returns it). If two links ever exist, say which is live.";

// ---------------------------------------------------------------------------------------------
// The store

/// The folders of one `.whiteboard/` store.
#[derive(Debug, Clone)]
pub struct Dirs {
    pub root: PathBuf,
    pub secrets: PathBuf,
    pub boards: PathBuf,
    pub exports: PathBuf,
    pub assets: PathBuf,
}

#[cfg(unix)]
fn make_dir(p: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    if std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(io::Error::other(
            "refusing to use a symbolic link as a store folder",
        ));
    }
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(mode)
        .create(p)?;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn make_dir(p: &Path, _mode: u32) -> io::Result<()> {
    std::fs::create_dir_all(p)
}

/// Write a file only its owner can read, all at once (a reader never sees half of it).
pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(io::Error::other(
            "refusing to write through a symbolic link",
        ));
    }
    let tmp = path.with_extension(format!("tmp-{}", keys::random_key()));
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o.open(&tmp)?;
    let r = f.write_all(bytes).and_then(|()| f.sync_all());
    drop(f);
    if let Err(e) = r.and_then(|()| std::fs::rename(&tmp, path)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

impl Dirs {
    /// Make the store: `secrets/` owner-only, the rest plain, and a `.gitignore` that ignores
    /// everything but itself. An existing `.gitignore` is the user's and is left alone.
    pub fn prepare(root: &Path) -> io::Result<Dirs> {
        make_dir(root, 0o755)?;
        // Absolute, so every path the tools print can be opened from any folder.
        let root = &std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let ignore = root.join(".gitignore");
        // Never overwrite one that is there (a symbolic link, even a dangling one, counts).
        if std::fs::symlink_metadata(&ignore).is_err() {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&ignore)?;
            f.write_all(b"*\n!.gitignore\n")?;
        }
        let d = Dirs {
            root: root.to_path_buf(),
            secrets: root.join("secrets"),
            boards: root.join("boards"),
            exports: root.join("exports"),
            assets: root.join("assets"),
        };
        make_dir(&d.secrets, 0o700)?;
        for p in [&d.boards, &d.exports, &d.assets] {
            make_dir(p, 0o755)?;
        }
        Ok(d)
    }

    fn board_file(&self, name: &str) -> PathBuf {
        self.boards.join(format!("{name}.wb.json"))
    }
    /// The agent's own identity on a board, kept across relay and bridge restarts so the MCP
    /// still owns what it drew before. Made on first use, owner-only like the edit key.
    pub fn agent_secret(&self, name: &str) -> io::Result<String> {
        let f = self.secrets.join(format!("{name}.agent"));
        if let Ok(s) = std::fs::read_to_string(&f) {
            let s = s.trim();
            if s.len() >= 32
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            {
                return Ok(s.to_string());
            }
        }
        let s = format!("{}{}", keys::random_key(), keys::random_key());
        write_private(&f, s.as_bytes())?;
        Ok(s)
    }
    fn key_file(&self, name: &str) -> PathBuf {
        self.secrets.join(format!("{name}.edit"))
    }
    fn port_file(&self) -> PathBuf {
        self.secrets.join("port")
    }
    fn run_key_file(&self) -> PathBuf {
        self.secrets.join("run.key")
    }
    fn lock_file(&self) -> PathBuf {
        self.secrets.join("start.lock")
    }
    /// The relay's database.
    pub fn db_file(&self) -> PathBuf {
        self.secrets.join("relay.db")
    }

    /// Names of the boards kept in `boards/`, sorted.
    pub fn board_names(&self) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(&self.boards)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                let n = n.strip_suffix(".wb.json")?.to_string();
                local::valid_board_name(&n).then_some(n)
            })
            .collect();
        v.sort();
        v
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

// ---------------------------------------------------------------------------------------------
// The relay process

/// `relay.json` beside the data: the port, pid and build, written through `write_private` so a
/// symbolic link planted there is refused, never followed.
fn write_info(root: &Path, port: u16) -> io::Result<()> {
    let info = json!({"port":port,"pid":std::process::id(),"build":env!("CARGO_PKG_VERSION")});
    write_private(&root.join("relay.json"), info.to_string().as_bytes())
}

/// `wb-relay local-serve --data DIR`: the detached local relay. It binds loopback on a port the
/// system picks, publishes the port and a fresh run key under `secrets/`, and exits when idle.
pub async fn serve_local(root: &Path) -> io::Result<()> {
    let d = Dirs::prepare(root)?;
    let _ = std::fs::remove_file(d.port_file());
    let key = keys::random_key();
    write_private(&d.run_key_file(), key.as_bytes())?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    local::check_bind(&addr).map_err(io::Error::other)?;
    write_private(&d.port_file(), addr.port().to_string().as_bytes())?;
    // where the relay is, for anyone who wants to know without asking it (no secret in it)
    if let Err(e) = write_info(root, addr.port()) {
        eprintln!("wb-relay: could not write relay.json: {e}");
    }
    let cfg = crate::Config {
        db_path: d.db_file().to_string_lossy().into_owned(),
        ttl_days: 0,
        trust_proxy: false,
        trusted_proxies: Vec::new(),
        web_dir: None,
        unload_grace: crate::rooms::UNLOAD_GRACE,
        max_loaded: crate::memory::MAX_LOADED,
        max_db: crate::db::MAX_DB,
        max_rooms: crate::memory::MAX_ROOMS,
        catch_up_min: crate::CATCH_UP_MIN,
        catch_up_rate: crate::CATCH_UP_RATE,
        local_key: Some(key),
        idle_exit: Some(IDLE_EXIT),
    };
    let stop = async {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("signal handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    };
    let r = crate::serve(listener, cfg, stop).await;
    let _ = std::fs::remove_file(d.port_file());
    let _ = std::fs::remove_file(d.run_key_file());
    let _ = std::fs::remove_file(root.join("relay.json"));
    r
}

// ---------------------------------------------------------------------------------------------
// A small HTTP/1.1 client: loopback only, one request per connection.

async fn http(
    port: u16,
    method: &str,
    path: &str,
    extra: &[(&str, &str)],
    body: &[u8],
) -> io::Result<(u16, Vec<u8>)> {
    let go = async {
        let mut s = TcpStream::connect(("127.0.0.1", port)).await?;
        let mut head = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        );
        for (k, v) in extra {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        head.push_str("\r\n");
        s.write_all(head.as_bytes()).await?;
        s.write_all(body).await?;
        let mut raw = Vec::new();
        (&mut s).take(MAX_REPLY).read_to_end(&mut raw).await?;
        parse_response(&raw)
    };
    match tokio::time::timeout(WAIT, go).await {
        Ok(r) => r,
        Err(_) => Err(io::Error::new(io::ErrorKind::TimedOut, "relay timed out")),
    }
}

fn parse_response(raw: &[u8]) -> io::Result<(u16, Vec<u8>)> {
    let bad = |m: &str| io::Error::new(io::ErrorKind::InvalidData, m.to_string());
    let at = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| bad("no header"))?;
    let head = String::from_utf8_lossy(&raw[..at]).to_string();
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| bad("no status"))?;
    let body = &raw[at + 4..];
    let chunked = head.lines().any(|l| {
        let l = l.to_ascii_lowercase();
        l.starts_with("transfer-encoding:") && l.contains("chunked")
    });
    if !chunked {
        return Ok((status, body.to_vec()));
    }
    let mut out = Vec::new();
    let mut rest = body;
    loop {
        let eol = rest
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or_else(|| bad("bad chunk"))?;
        let n = usize::from_str_radix(
            String::from_utf8_lossy(&rest[..eol])
                .split(';')
                .next()
                .unwrap_or("")
                .trim(),
            16,
        )
        .map_err(|_| bad("bad chunk size"))?;
        rest = &rest[eol + 2..];
        if n == 0 {
            return Ok((status, out));
        }
        if n.checked_add(2).is_none_or(|m| rest.len() < m) {
            return Err(bad("short chunk"));
        }
        out.extend_from_slice(&rest[..n]);
        rest = &rest[n + 2..];
    }
}

/// A local relay the bridge can talk to: its port and its run key.
#[derive(Debug, Clone)]
pub struct Relay {
    pub port: u16,
    key: String,
}

impl Relay {
    pub fn new(port: u16, key: String) -> Relay {
        Relay { port, key }
    }

    /// The relay the store's files name, if it answers the ping with the right proof.
    pub async fn attach(d: &Dirs) -> Option<Relay> {
        let port: u16 = std::fs::read_to_string(d.port_file())
            .ok()?
            .trim()
            .parse()
            .ok()?;
        let key = std::fs::read_to_string(d.run_key_file()).ok()?;
        let r = Relay::new(port, key.trim().to_string());
        r.proves_itself().await.then_some(r)
    }

    /// The relay answers a fresh nonce with a hash of the run key and the nonce, so a stale
    /// port that something else now holds never receives the key.
    pub async fn proves_itself(&self) -> bool {
        let n: String = keys::random_key().chars().take(24).collect();
        let want: String = keys::hash(&format!("wb-local-ping|{}|{n}", self.key))
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let Ok((200, body)) = http(self.port, "GET", &format!("/local/ping?n={n}"), &[], b"").await
        else {
            return false;
        };
        serde_json::from_slice::<Value>(&body)
            .ok()
            .and_then(|v| v.get("mac").and_then(Value::as_str).map(|m| m == want))
            .unwrap_or(false)
    }

    /// A `/local/*` call. Err: the status, or `down: ...` when nothing answered.
    async fn local(&self, path: &str, body: &Value) -> Result<Value, String> {
        let (st, b) = http(
            self.port,
            "POST",
            path,
            &[("x-wb-run", &self.key)],
            body.to_string().as_bytes(),
        )
        .await
        .map_err(|e| format!("down: {e}"))?;
        if st != 200 {
            return Err(status_text(st, &b));
        }
        serde_json::from_slice(&b).map_err(|_| "bad answer".to_string())
    }

    /// One JSON-RPC message to the public tool endpoint, as the agent with `secret`.
    async fn mcp(&self, secret: &str, req: &Value) -> Result<Value, String> {
        let (st, b) = http(
            self.port,
            "POST",
            "/mcp",
            &[("Mcp-Session-Id", secret)],
            req.to_string().as_bytes(),
        )
        .await
        .map_err(|e| format!("down: {e}"))?;
        if st != 200 {
            return Err(status_text(st, &b));
        }
        serde_json::from_slice(&b).map_err(|_| "bad answer".to_string())
    }
}

/// "status 400" and, when the relay said why in a short plain answer, the reason.
fn status_text(st: u16, body: &[u8]) -> String {
    let why = String::from_utf8_lossy(body);
    let why = why.trim();
    if why.is_empty() || why.len() > 300 || why.starts_with('{') {
        format!("status {st}")
    } else {
        format!("status {st}: {why}")
    }
}

/// Find the local relay, or start one detached and wait for it. One starter at a time.
pub async fn ensure_relay(d: &Dirs, exe: &Path) -> Result<Relay, String> {
    if let Some(r) = Relay::attach(d).await {
        return Ok(r);
    }
    let lock = d.lock_file();
    let mut have = false;
    for _ in 0..150 {
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock)
        {
            Ok(_) => {
                have = true;
                break;
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                let stale = std::fs::metadata(&lock)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|age| age > Duration::from_secs(20));
                if stale {
                    let _ = std::fs::remove_file(&lock);
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
                if let Some(r) = Relay::attach(d).await {
                    return Ok(r);
                }
            }
            Err(e) => return Err(format!("cannot take the start lock: {e}")),
        }
    }
    if !have {
        return Err("another starter holds the lock".into());
    }
    let result = async {
        let mut c = std::process::Command::new(exe);
        c.arg("local-serve")
            .arg("--data")
            .arg(&d.root)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            c.process_group(0);
        }
        let child = c
            .spawn()
            .map_err(|e| format!("cannot start the relay: {e}"))?;
        drop(child);
        for _ in 0..100 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if let Some(r) = Relay::attach(d).await {
                return Ok(r);
            }
        }
        Err("the local relay did not come up".to_string())
    }
    .await;
    let _ = std::fs::remove_file(&lock);
    result
}

// ---------------------------------------------------------------------------------------------
// The bridge

struct Cur {
    name: String,
    edit: String,
    secret: String,
}

/// One stdio session: the relay, the store, and the board this agent has open.
pub struct Bridge {
    dirs: Dirs,
    relay: Relay,
    exe: Option<PathBuf>,
    label: String,
    cur: Option<Cur>,
    changed: Option<Instant>,
    exports: u32,
}

fn ok(id: &Value, result: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"result":result})
}

fn rpc_err(id: &Value, code: i64, m: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":m}})
}

fn said(id: &Value, t: &str, bad: bool) -> Value {
    ok(
        id,
        json!({"content":[{"type":"text","text":t}],"isError":bad}),
    )
}

fn is_refusal(v: &Value) -> bool {
    v["result"]["isError"] == true
        && v["result"]["content"][0]["text"].as_str() == Some("not available")
}

fn local_tools() -> Vec<Value> {
    let name = json!({"type":"object","properties":{"name":{"type":"string","description":"1 to 40 letters, digits, - or _"}},"required":["name"]});
    vec![
        json!({"name":"wb_boards","description":"List the boards of this project's local whiteboard, and say which one is open.","inputSchema":{"type":"object","properties":{}}}),
        json!({"name":"wb_create","description":"Make a new board and open it. You are signed in: no code or key is needed. Returns a link to open it in a browser.","inputSchema":name}),
        json!({"name":"wb_open","description":"Open a board you made before (by name). Always returns the link of the LIVE board; loads it from its saved file only if the relay lost it. Returns a link to open it in a browser.","inputSchema":name}),
        json!({"name":"wb_save","description":"Write the open board to its file under the data folder's boards/ now and return the absolute path. Call this before you end a task.","inputSchema":{"type":"object","properties":{}}}),
        json!({"name":"wb_render","description":"Look at the open board: render it to a PNG and get the picture back as an image (plus a line with its pixel size and the saved path), from the same SVG wb_export writes. Use it after a big edit to check what a person will see. region: {x, y, w, h} in board units (the page is x -1..2, y -0.5625..1.125) renders just that part; ids: [item ids] renders the box around those items with a small margin (give region or ids, not both). scale: output px per SVG px (1 = a 1000 px wide page unit; default 1); max_px caps the long side (an integer 16 to 4000, default 1600), so a big board never returns a huge image; ids takes at most 200. The PNG is also written to exports/NAME.png: file: NAME (1 to 40 letters, digits, - or _) replaces one stable file, else a new numbered file is added. Local whiteboard only.","inputSchema":{"type":"object","properties":{"board":{"type":"string","description":"optional; must be the open board"},"region":{"type":"object","properties":{"x":{"type":"number"},"y":{"type":"number"},"w":{"type":"number"},"h":{"type":"number"}}},"ids":{"type":"array","items":{"type":"string"},"maxItems":200},"scale":{"type":"number"},"max_px":{"type":"integer"},"file":{"type":"string","description":"stable file name, replaced on each render"}}}}),
        json!({"name":"wb_load","description":"Put the saved file of a board back on a relay that lost it (a fresh copy under new keys) and open it. A board the relay still holds is NOT copied again: you get its live link, so a reload can never leave two copies. Default: the open board.","inputSchema":{"type":"object","properties":{"name":{"type":"string"}}}}),
    ]
}

impl Bridge {
    pub fn new(dirs: Dirs, relay: Relay, exe: Option<PathBuf>) -> Bridge {
        Bridge {
            dirs,
            relay,
            exe,
            label: format!("claude-{}", std::process::id() % 10000),
            cur: None,
            changed: None,
            exports: 0,
        }
    }

    pub fn with_label(mut self, label: &str) -> Bridge {
        self.label = label.to_string();
        self
    }

    /// The name of the open board.
    pub fn open_name(&self) -> Option<&str> {
        self.cur.as_ref().map(|c| c.name.as_str())
    }

    /// A relay call that, if the relay went away (it leaves after an idle half hour), starts
    /// it again and tries once more.
    async fn local(&mut self, path: &str, body: &Value) -> Result<Value, String> {
        match self.relay.local(path, body).await {
            Err(e) if e.starts_with("down") && self.exe.is_some() => {
                self.relay = ensure_relay(&self.dirs, self.exe.as_deref().unwrap()).await?;
                self.relay.local(path, body).await
            }
            r => r,
        }
    }

    async fn mcp(&mut self, secret: &str, req: &Value) -> Result<Value, String> {
        match self.relay.mcp(secret, req).await {
            Err(e) if e.starts_with("down") && self.exe.is_some() => {
                self.relay = ensure_relay(&self.dirs, self.exe.as_deref().unwrap()).await?;
                self.relay.mcp(secret, req).await
            }
            r => r,
        }
    }

    async fn admit(&mut self, edit: &str, secret: &str) -> Result<(), String> {
        let label = self.label.clone();
        self.local(
            "/local/admit",
            &json!({"edit":edit,"label":label,"secret":secret}),
        )
        .await
        .map(|_| ())
    }

    fn link(&self, edit: &str) -> String {
        format!("http://127.0.0.1:{}/b/{edit}", self.relay.port)
    }

    async fn sign_in(&mut self, name: &str, edit: String) -> Result<String, String> {
        // One secret per copy of a board (the board's key is part of it): two copies of one
        // name on a relay must never share a secret, or the relay cannot tell which one a
        // call is for and names resolve against the wrong copy.
        let base = self.dirs.agent_secret(name).map_err(|e| e.to_string())?;
        let secret: String = keys::hash(&format!("wb-agent|{base}|{edit}"))
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        self.admit(&edit, &secret).await?;
        let link = self.link(&edit);
        self.cur = Some(Cur {
            name: name.to_string(),
            edit,
            secret,
        });
        self.changed = None;
        Ok(link)
    }

    /// Put a board document on the relay under fresh keys, remember them, sign in.
    async fn put(&mut self, name: &str, doc: &Value) -> Result<String, String> {
        let keys = self.local("/local/import", doc).await?;
        let edit = keys
            .get("edit")
            .and_then(Value::as_str)
            .ok_or("bad answer")?
            .to_string();
        write_private(&self.dirs.key_file(name), edit.as_bytes()).map_err(|e| e.to_string())?;
        self.sign_in(name, edit).await
    }

    /// Write the open board to its file. Returns the path shown to the agent.
    pub async fn save(&mut self) -> Result<String, String> {
        let Some(c) = &self.cur else {
            return Err("no board is open".into());
        };
        let (name, edit) = (c.name.clone(), c.edit.clone());
        let doc = self.local("/local/dump", &json!({"edit":edit})).await?;
        let text = serde_json::to_vec_pretty(&doc).map_err(|e| e.to_string())?;
        write_private(&self.dirs.board_file(&name), &text).map_err(|e| e.to_string())?;
        self.changed = None;
        self.write_index();
        Ok(self.dirs.board_file(&name).display().to_string())
    }

    fn write_index(&self) {
        let boards: Vec<Value> = self
            .dirs
            .board_names()
            .into_iter()
            .map(|n| json!({"name":n,"file":format!("boards/{n}.wb.json")}))
            .collect();
        let doc = json!({"boards":boards,"saved":now_secs()});
        let _ = write_private(
            &self.dirs.root.join("index.json"),
            doc.to_string().as_bytes(),
        );
    }

    /// Called on a timer: save once a change has been quiet for [`DEBOUNCE`].
    pub async fn tick(&mut self) {
        if self.changed.is_some_and(|t| t.elapsed() >= DEBOUNCE) {
            let _ = self.save().await;
        }
    }

    /// Called when the session ends.
    pub async fn finish(&mut self) {
        if self.changed.is_some() {
            let _ = self.save().await;
        }
    }

    fn known(&self, name: &str) -> bool {
        self.dirs.board_file(name).exists() || self.dirs.key_file(name).exists()
    }

    async fn create(&mut self, name: &str) -> Result<String, String> {
        if !local::valid_board_name(name) {
            return Err("a board name is 1 to 40 letters, digits, - or _".into());
        }
        if self.known(name) {
            return Err(format!("{name} already exists: use wb_open"));
        }
        let empty = store::to_json(&Default::default());
        let link = self.put(name, &empty).await?;
        self.save().await?;
        Ok(link)
    }

    /// The edit key of the board `name` if the relay still holds it (its key file names a board
    /// the relay answers for).
    async fn live_edit(&mut self, name: &str) -> Option<String> {
        let edit = std::fs::read_to_string(self.dirs.key_file(name)).ok()?;
        let edit = edit.trim().to_string();
        self.local("/local/dump", &json!({"edit":edit}))
            .await
            .ok()
            .map(|_| edit)
    }

    async fn open(&mut self, name: &str) -> Result<String, String> {
        if !local::valid_board_name(name) {
            return Err("a board name is 1 to 40 letters, digits, - or _".into());
        }
        if let Some(c) = &self.cur {
            if c.name == name {
                return Ok(self.link(&c.edit.clone()));
            }
        }
        // The relay's own copy first (it survives a restart); the file if it lost it.
        if let Some(edit) = self.live_edit(name).await {
            return self.sign_in(name, edit).await;
        }
        self.load(name).await.map(|(l, _)| l)
    }

    /// Put a board's file back on the relay. A board the relay still holds is NOT put back
    /// again (that would make a second copy under a new link): its live link is returned.
    /// Gives the link and whether it was the board already live.
    async fn load(&mut self, name: &str) -> Result<(String, bool), String> {
        if !local::valid_board_name(name) {
            return Err("a board name is 1 to 40 letters, digits, - or _".into());
        }
        if let Some(edit) = self.live_edit(name).await {
            return self.sign_in(name, edit).await.map(|l| (l, true));
        }
        let file = self.dirs.board_file(name);
        let meta = std::fs::symlink_metadata(&file)
            .map_err(|_| format!("no board named {name}: use wb_create"))?;
        if !meta.is_file() || meta.len() > store::MAX_DOC as u64 {
            return Err("that board file is not a plain file of a size a board can have".into());
        }
        let text =
            std::fs::read(&file).map_err(|_| format!("no board named {name}: use wb_create"))?;
        let doc: Value = serde_json::from_slice(&text).map_err(|_| "not a board file")?;
        self.put(name, &doc).await.map(|l| (l, false))
    }

    /// Answer one line of the protocol. None: a notification, nothing goes back.
    pub async fn handle(&mut self, req: Value) -> Option<Value> {
        let Some(method) = req.get("method").and_then(Value::as_str) else {
            return Some(rpc_err(&Value::Null, -32600, "invalid request"));
        };
        let id = req.get("id").filter(|i| i.is_string() || i.is_number())?;
        match method {
            "initialize" => Some(ok(
                id,
                json!({
                    "protocolVersion":"2025-03-26",
                    "capabilities":{"tools":{}},
                    "serverInfo":{"name":"plasma-whiteboard-local","version":env!("CARGO_PKG_VERSION")},
                    "instructions":INSTRUCTIONS
                }),
            )),
            "ping" => Some(ok(id, json!({}))),
            "tools/list" => {
                let mut tools = local_tools();
                if let Ok(v) = self
                    .mcp("-", &json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}))
                    .await
                {
                    for t in v["result"]["tools"].as_array().into_iter().flatten() {
                        if t["name"] != "wb_join" {
                            tools.push(t.clone());
                        }
                    }
                }
                Some(ok(id, json!({"tools":tools})))
            }
            "tools/call" => Some(self.call(id, &req).await),
            _ => Some(rpc_err(id, -32601, "method not found")),
        }
    }

    /// Before every tool call: the relay must answer with its proof. If it does not (it was
    /// restarted, or it left), attach to the one the store names or start one, and sign the open
    /// board in on it again, so a link handed out is always a live one.
    async fn fresh(&mut self) -> Result<(), String> {
        if self.relay.proves_itself().await {
            return Ok(());
        }
        let Some(exe) = self.exe.clone() else {
            return Ok(());
        };
        self.relay = ensure_relay(&self.dirs, &exe).await?;
        if let Some(c) = &self.cur {
            let (name, edit, secret) = (c.name.clone(), c.edit.clone(), c.secret.clone());
            if self.admit(&edit, &secret).await.is_err() {
                // the new relay lost the board: put its file back
                self.cur = None;
                self.load(&name).await?;
            }
        }
        Ok(())
    }

    async fn call(&mut self, id: &Value, req: &Value) -> Value {
        if let Err(e) = self.fresh().await {
            return said(
                id,
                &format!("the local relay is not running and could not be started: {e}"),
                true,
            );
        }
        let p = req.get("params");
        let tool = p.and_then(|p| p.get("name")).and_then(Value::as_str);
        let arg = |k: &str| {
            p.and_then(|p| p.get("arguments"))
                .and_then(|a| a.get(k))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        let done = |r: Result<String, String>| match r {
            Ok(t) => said(id, &t, false),
            Err(e) => said(id, &e, true),
        };
        match tool {
            Some("wb_boards") => {
                let open = self.open_name().unwrap_or("").to_string();
                let list: Vec<String> = self
                    .dirs
                    .board_names()
                    .into_iter()
                    .map(|n| if n == open { format!("{n} (open)") } else { n })
                    .collect();
                said(
                    id,
                    &if list.is_empty() {
                        "no boards yet: use wb_create".to_string()
                    } else {
                        list.join("\n")
                    },
                    false,
                )
            }
            Some("wb_create") => {
                let r = self.create(&arg("name")).await;
                done(r.map(|l| format!("created and open: {l}")))
            }
            Some("wb_open") => {
                let r = self.open(&arg("name")).await;
                done(r.map(|l| format!("open: {l}")))
            }
            Some("wb_save") => {
                let r = self.save().await;
                done(r.map(|f| format!("saved to {f}")))
            }
            Some("wb_load") => {
                let n = match (arg("name"), self.open_name()) {
                    (n, _) if !n.is_empty() => n,
                    (_, Some(o)) => o.to_string(),
                    _ => String::new(),
                };
                let r = self.load(&n).await;
                done(r.map(|(l, live)| {
                    if live {
                        format!("the board is already on the relay, so it was not loaded again; this is its live link, open: {l}")
                    } else {
                        format!("loaded and open: {l}")
                    }
                }))
            }
            Some("wb_render") => self.render(id, req).await,
            Some(t @ ("wb_read" | "wb_diagram" | "wb_import" | "wb_edit" | "wb_export")) => {
                self.forward(id, req, t).await
            }
            _ => rpc_err(id, -32602, "unknown tool"),
        }
    }

    /// `wb_render`: the board's SVG from the relay, rasterised here (off the async threads), the
    /// PNG saved under exports/ and handed back as MCP image content.
    async fn render(&mut self, id: &Value, req: &Value) -> Value {
        use base64::Engine;
        let Some(c) = &self.cur else {
            return said(
                id,
                "no board is open: call wb_boards, then wb_create or wb_open",
                true,
            );
        };
        let (name, secret) = (c.name.clone(), c.secret.clone());
        let a = req
            .pointer("/params/arguments")
            .cloned()
            .unwrap_or(Value::Null);
        let bad = |t: &str| said(id, t, true);
        if let Some(b) = a.get("board").and_then(Value::as_str) {
            if !b.is_empty() && b != name {
                return bad(&format!("the open board is {name}: call wb_open {b} first"));
            }
        }
        let num = |v: &Value, k: &str| v.get(k).and_then(Value::as_f64).filter(|n| n.is_finite());
        let region = match a.get("region").filter(|r| !r.is_null()) {
            None => None,
            Some(r) => match (num(r, "x"), num(r, "y"), num(r, "w"), num(r, "h")) {
                (Some(x), Some(y), Some(w), Some(h)) if w > 0.0 && h > 0.0 => {
                    let k = wb_page::svg::BW;
                    Some([x * k, y * k, w * k, h * k])
                }
                _ => return bad("region: give numbers x, y and a positive w, h (board units)"),
            },
        };
        let ids: Vec<String> = match a.get("ids").filter(|v| !v.is_null()) {
            None => Vec::new(),
            Some(v) => match v.as_array() {
                Some(l) if l.len() <= 200 && l.iter().all(Value::is_string) => l
                    .iter()
                    .filter_map(|i| i.as_str().map(String::from))
                    .collect(),
                _ => return bad("ids: a list of up to 200 item ids"),
            },
        };
        if region.is_some() && !ids.is_empty() {
            return bad("give region or ids, not both");
        }
        let scale = match a.get("scale").filter(|v| !v.is_null()) {
            None => None,
            Some(v) => match v.as_f64() {
                Some(s) if s.is_finite() && s > 0.0 => Some(s),
                _ => return bad("scale: a number above 0"),
            },
        };
        let max_px = match a.get("max_px").filter(|v| !v.is_null()) {
            None => None,
            Some(v) => match v.as_u64() {
                Some(p) if p >= 16 => Some(p.min(crate::render::MAX_PX_LIMIT as u64) as u32),
                _ => return bad("max_px: a whole number, 16 or more"),
            },
        };
        let stable = a.get("file").and_then(Value::as_str);
        if let Some(f) = stable {
            if !local::valid_board_name(f) {
                return bad("file: 1 to 40 letters, digits, - or _ (no folder, no .png)");
            }
        }
        let src = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":"wb_render_src","arguments":{"ids":ids}}});
        let mut res = match self.mcp(&secret, &src).await {
            Ok(v) => v,
            Err(e) => return bad(&format!("the local relay did not answer ({e})")),
        };
        if is_refusal(&res) {
            if let Some(c) = &self.cur {
                let (edit, secret) = (c.edit.clone(), c.secret.clone());
                if self.admit(&edit, &secret).await.is_ok() {
                    if let Ok(v) = self.mcp(&secret, &src).await {
                        res = v;
                    }
                }
            }
        }
        let body = res["result"]["content"][0]["text"].as_str().unwrap_or("");
        if res["result"]["isError"] == true || res.get("error").is_some() {
            return bad(if body.is_empty() {
                "the relay could not give the board"
            } else {
                body
            });
        }
        let Ok(parsed) = serde_json::from_str::<Value>(body) else {
            return bad("the relay's answer could not be read");
        };
        let svg = parsed["svg"].as_str().unwrap_or("").to_string();
        let view = match parsed.get("view").and_then(Value::as_array) {
            Some(v) if v.len() == 4 => {
                let n: Vec<f64> = v.iter().filter_map(Value::as_f64).collect();
                (n.len() == 4).then(|| [n[0], n[1], n[2], n[3]])
            }
            _ => None,
        };
        let view = region.or(view);
        let out =
            tokio::task::spawn_blocking(move || crate::render::png(&svg, view, scale, max_px))
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r);
        let (png, w, h) = match out {
            Ok(x) => x,
            Err(e) => return bad(&format!("render failed: {e}")),
        };
        let written = match stable {
            Some(f) => {
                let to = self.dirs.exports.join(format!("{f}.png"));
                let tmp = to.with_extension(format!("tmp-{}", keys::random_key()));
                std::fs::write(&tmp, &png)
                    .and_then(|()| std::fs::rename(&tmp, &to))
                    .map(|()| to)
            }
            None => {
                self.exports += 1;
                let to =
                    self.dirs
                        .exports
                        .join(format!("{name}-{}-{}.png", now_secs(), self.exports));
                std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&to)
                    .and_then(|mut o| {
                        use std::io::Write;
                        o.write_all(&png)
                    })
                    .map(|()| to)
            }
        };
        let note = match written {
            Ok(p) => format!("rendered {w}x{h} px PNG, saved to {}", p.display()),
            Err(e) => format!("rendered {w}x{h} px PNG, could not write the file: {e}"),
        };
        ok(
            id,
            json!({"content":[
                {"type":"image","data":base64::engine::general_purpose::STANDARD.encode(&png),"mimeType":"image/png"},
                {"type":"text","text":note}
            ],"isError":false}),
        )
    }

    async fn forward(&mut self, id: &Value, req: &Value, tool: &str) -> Value {
        let Some(c) = &self.cur else {
            return said(
                id,
                "no board is open: call wb_boards, then wb_create or wb_open",
                true,
            );
        };
        let (name, edit, secret) = (c.name.clone(), c.edit.clone(), c.secret.clone());
        let mut res = match self.mcp(&secret, req).await {
            Ok(v) => v,
            Err(e) => return said(id, &format!("the local relay did not answer ({e})"), true),
        };
        if is_refusal(&res) {
            // The relay forgot this agent (it unloaded the board or restarted): sign in again.
            if self.admit(&edit, &secret).await.is_ok() {
                if let Ok(v) = self.mcp(&secret, req).await {
                    res = v;
                }
            }
        }
        if res["result"]["isError"] == true || res.get("error").is_some() {
            return res;
        }
        match tool {
            "wb_diagram" | "wb_import" | "wb_edit" => self.changed = Some(Instant::now()),
            "wb_export" => {
                if let Some(svg) = res["result"]["content"][0]["text"]
                    .as_str()
                    .map(String::from)
                {
                    let args = req.pointer("/params/arguments");
                    let inline = args
                        .and_then(|a| a.get("inline"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let stable = args.and_then(|a| a.get("file")).and_then(Value::as_str);
                    let written = match stable {
                        Some(f) if !local::valid_board_name(f) => {
                            return said(
                                id,
                                "file: 1 to 40 letters, digits, - or _ (no folder, no .svg)",
                                true,
                            )
                        }
                        // a stable name: the same file every time, replaced whole
                        Some(f) => {
                            let to = self.dirs.exports.join(format!("{f}.svg"));
                            let tmp = to.with_extension(format!("tmp-{}", keys::random_key()));
                            std::fs::write(&tmp, svg.as_bytes())
                                .and_then(|()| std::fs::rename(&tmp, &to))
                                .map(|()| to)
                        }
                        None => {
                            self.exports += 1;
                            let to = self.dirs.exports.join(format!(
                                "{name}-{}-{}.svg",
                                now_secs(),
                                self.exports
                            ));
                            std::fs::OpenOptions::new()
                                .write(true)
                                .create_new(true)
                                .open(&to)
                                .and_then(|mut o| {
                                    use std::io::Write;
                                    o.write_all(svg.as_bytes())
                                })
                                .map(|()| to)
                        }
                    };
                    match written {
                        Ok(path) => {
                            let note = format!(
                                "exported {} bytes of SVG to {}",
                                svg.len(),
                                path.display()
                            );
                            if inline {
                                if let Some(a) = res["result"]["content"].as_array_mut() {
                                    a.push(json!({"type":"text","text":note}));
                                }
                            } else {
                                res["result"]["content"] = json!([{"type":"text","text":note}]);
                            }
                        }
                        Err(e) => {
                            // no file: the picture itself is still the answer
                            if let Some(a) = res["result"]["content"].as_array_mut() {
                                a.push(json!({"type":"text","text":format!("could not write the file: {e}")}));
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        res
    }
}

/// `wb-relay local-mcp [--data DIR] [--board NAME]`.
pub async fn local_mcp(args: Vec<String>) -> Result<(), String> {
    let mut data = PathBuf::from(".whiteboard");
    let mut board: Option<String> = None;
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--data" => data = PathBuf::from(it.next().ok_or("--data needs a directory")?),
            "--board" => {
                let b = it.next().ok_or("--board needs a name")?;
                if !local::valid_board_name(&b) {
                    return Err(format!(
                        "a board name is 1 to 40 letters, digits, - or _: {b}"
                    ));
                }
                board = Some(b);
            }
            o => return Err(format!("not an option here: {o}")),
        }
    }
    let dirs = Dirs::prepare(&data).map_err(|e| format!("cannot make {}: {e}", data.display()))?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let relay = ensure_relay(&dirs, &exe).await?;
    let mut b = Bridge::new(dirs, relay, Some(exe));
    if let Some(n) = board {
        let r = if b.known(&n) {
            b.open(&n).await
        } else {
            b.create(&n).await
        };
        if let Err(e) = r {
            eprintln!("wb-relay local-mcp: board {n}: {e}");
        }
    }
    run_stdio(b).await;
    Ok(())
}

async fn run_stdio(mut b: Bridge) {
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut out = tokio::io::stdout();
    let mut timer = tokio::time::interval(Duration::from_millis(500));
    loop {
        tokio::select! {
            l = lines.next_line() => {
                let Ok(Some(l)) = l else { break };
                if l.trim().is_empty() {
                    continue;
                }
                let reply = match serde_json::from_str::<Value>(&l) {
                    Ok(v) => b.handle(v).await,
                    Err(_) => Some(rpc_err(&Value::Null, -32700, "parse error")),
                };
                if let Some(r) = reply {
                    let mut s = r.to_string();
                    s.push('\n');
                    if out.write_all(s.as_bytes()).await.is_err() || out.flush().await.is_err() {
                        break;
                    }
                }
            }
            _ = timer.tick() => b.tick().await,
        }
    }
    b.finish().await;
}

#[cfg(test)]
mod identity_tests {
    use super::*;

    #[test]
    fn the_agent_keeps_one_identity_per_board_across_restarts() {
        let root = std::env::temp_dir().join(format!("wb-ident-{}", keys::random_key()));
        let a = Dirs::prepare(&root).unwrap().agent_secret("one").unwrap();
        // a new bridge on the same data dir is the same agent, on the same board
        let again = Dirs::prepare(&root).unwrap().agent_secret("one").unwrap();
        assert_eq!(a, again);
        assert_ne!(
            a,
            Dirs::prepare(&root).unwrap().agent_secret("two").unwrap()
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn relay_json_is_written_privately_and_never_through_a_symlink() {
        let root = std::env::temp_dir().join(format!("wb-info-{}", keys::random_key()));
        std::fs::create_dir_all(&root).unwrap();
        write_info(&root, 4321).unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(root.join("relay.json")).unwrap())
                .unwrap();
        assert_eq!(v["port"], 4321);
        // a planted link is refused and its target is left alone
        let victim = root.join("victim.txt");
        std::fs::write(&victim, "keep").unwrap();
        std::fs::remove_file(root.join("relay.json")).unwrap();
        std::os::unix::fs::symlink(&victim, root.join("relay.json")).unwrap();
        assert!(write_info(&root, 4321).is_err());
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep");
        let _ = std::fs::remove_dir_all(&root);
    }
}
