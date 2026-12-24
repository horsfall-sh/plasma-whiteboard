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

/// The revision of the board-file layout this bridge writes. A bridge refuses to overwrite a file
/// a newer revision wrote, so an old bridge left running can never clobber a newer one's work.
pub const FILE_REV: u64 = 1;

/// The id a board carries inside the relay's copy of it (a board setting, at most 16 characters),
/// so the name a bridge opened and the board a key opens can be checked against each other.
pub fn board_id(name: &str) -> String {
    keys::hash(&format!("wb-board-name|{name}"))
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Whether `doc` (a board as the relay dumps it) is the board called `name`: `Ok(true)` it
/// says so, `Ok(false)` it says nothing (a board made before names were kept), `Err` it is
/// another board's.
fn identity(doc: &Value, name: &str) -> Result<bool, String> {
    match doc.pointer("/settings/board_id").and_then(Value::as_str) {
        None => Ok(false),
        Some(id) if id == board_id(name) => Ok(true),
        Some(_) => Err(format!(
            "the key of board {name} opens a different board (the board's own name does not match); nothing was saved. Run wb_open {name} again or fix {name}'s key file"
        )),
    }
}

/// The one writer of a board's file: an advisory lock on `secrets/<name>.writer`, held for as
/// long as the bridge has the board open. The system drops it when the process ends, so a
/// crash leaves no stale lock.
struct Writer {
    _file: std::fs::File,
}

impl Writer {
    /// Take the lock, or say who holds it.
    fn take(path: &Path, label: &str) -> Result<Writer, String> {
        use std::io::{Seek, Write};
        if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err("refusing a writer lock that is a symbolic link".into());
        }
        let mut f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .map_err(|e| format!("cannot open the writer lock: {e}"))?;
        match f.try_lock() {
            Ok(()) => {
                let info = json!({"pid":std::process::id(),"label":label,
                    "build":env!("CARGO_PKG_VERSION"),"rev":FILE_REV});
                let _ = f.set_len(0);
                let _ = f.rewind();
                let _ = f.write_all(info.to_string().as_bytes());
                Ok(Writer { _file: f })
            }
            Err(_) => {
                let held = std::fs::read_to_string(path).unwrap_or_default();
                let held: Value = serde_json::from_str(&held).unwrap_or(Value::Null);
                Err(format!(
                    "another bridge ({} pid {}, build {}) is already the writer of this board",
                    held["label"].as_str().unwrap_or("unknown"),
                    held["pid"],
                    held["build"].as_str().unwrap_or("unknown")
                ))
            }
        }
    }
}

/// The text `initialize` hands every client: how to work here.
pub const INSTRUCTIONS: &str = "This is the local whiteboard of this project. You are already signed in: there is no join code, no key and no approval step. Never ask the user for a code or a key.\n\
1. Call wb_boards to see the boards, then wb_create {name} for a new one or wb_open {name} for an old one. Both return a link the user can open in a browser. wb_open always returns the link of the LIVE board; wb_load of a board that is already live does not copy it, it returns the same live link.\n\
2. Draw with wb_diagram, wb_import or wb_edit. Read the board and what changed with wb_read.\n\
3. Changes are written to <data folder>/boards/<name>.wb.json (the data folder is .whiteboard unless --data says otherwise) a moment after each one (tool output gives the absolute path). Call wb_save before you end a task. Every wb_diagram, wb_edit and wb_import call is snapshotted first (and every overwrite of the file): wb_snapshot {name} keeps a named version, wb_history lists versions and diffs two ('current' = the saved file, 'live' = the board on the relay now), wb_restore {id} brings one back. wb_snapshot, wb_history, wb_restore and wb_render take board: NAME without opening it; wb_snapshot {all: true, name} keeps every board. Only one bridge writes a board's file; a second one reads and edits the live board but its wb_save says who writes.\n\
4. wb_export writes an SVG picture or Mermaid text into <data folder>/exports/ and returns its absolute path and size (inline: true also returns the text; file: NAME replaces one stable file instead of adding numbered ones). wb_render returns the board as a PNG image you can look at (and saves exports/NAME.png). wb_load puts a saved board file back on a relay that lost it.\n\
\n\
First: the title is the question the picture answers (one each); then the form: parts that talk: boxes in levels | order between parties: sequence | who does which step: swimlane | states: state | data and readers: data flow, trust frames | amounts: wb_ribbon | when: timeline | change: two same layouts | a screen: the picture with notes | each X has Y, or exact values: a table, no picture.\n\
\n\
Readable diagrams, ranked by effect; [lint], else by eye. Guidance, not limits: large diagrams are fine; lints advise, never block.\n\
1. No edge crossings; if one is forced, cross near 90 degrees. [crossings, crossing_angle, arrow_crosses_shape]\n\
2. Short, near-straight edges, at most 1 bend each: put linked boxes side by side. [jog, bends, detour]\n\
3. Every label touches what it names; no legend lookups, but a small colour key is fine. [label_detached, label_ambiguous]\n\
4. Chunk: frames of 4-7 related boxes, levels or more boards. [frame_size, arrow_through_frame]\n\
5. One flow direction: sources left or top. [flow]\n\
6. Colour says one thing per board (kind, state, risk or owner) and the board says which (wb_diagram colours draws the key): 2-5 kinds, plus a word, shape or dash; ranks: one hue light to dark, plus the number. Fill light-safe-*; lines and text dark-safe-*. [colour]\n\
7. Contrast 4.5:1 for text, 3:1 for lines. [contrast, text_invisible]\n\
8. One label style; emphasis on the main path only. (by eye)\n\
9. No shadow, gradient or empty decoration. (by eye)\n10. Dense: a frame per subsystem, main path emphasised, rest muted, layout to cut crossings. [crossings]\n\
\n\
Facts to know before you lay anything out:\n\
- The page is x -1.0..2.0, y -0.5625..1.125 (16:9; the centre page is x 0..1, y 0..0.5625). Anything placed past it is refused with an error naming the item. wb_read gives board.page.\n\
- move is RELATIVE (dx, dy); `move_by` is the same op. undo must be the first op of a call.\n\
- repoint and add_line take a shape name or a pinned end {n, s, t}; how s and t run is in wb_edit. reroute {id | ids | all, unpin?} re-picks and re-routes on demand (ids may be arrows or shapes). layout puts shapes into tiers in one step (sizes kept, inside the page, arrows re-routed). Labels place themselves off other lines, labels and shapes; nudge one with the label_dx, label_dy and label_t styles. The label_max_width style lets a label widen along a long level run.\n\
- A failed call says `op N (name): reason` and changes nothing. The edit result lists `added`, `changed`, `removed` and the full `lint` list. An arrow can be named by id, name or `from>to`. The crosses_page_line lint is off unless set_board {lint_page_lines: true}.\n\
\n\
How to get a clean diagram with these tools:\n\
1. Start from the page bounds above and leave the top free for frame titles.\n\
2. Lay out columns by tier. Put each outside party in the column next to the tier it talks to, so an arrow crosses only the frames it connects.\n\
3. Give a hub with many connections room: make it tall and stack its peers beside it, each level with a different t on its facing side. Printed fixes pin ends for you; later fixes may move them.\n\
4. Use layout for whole tiers, then move shapes freely: free arrow ends follow on their own, and an end you pinned with {n, s, t} stays. Use reroute to re-pick everything after a big rearrangement.\n\
5. Prune before styling: remove lines or fold low-value flows into box text.\n\
6. Labels: one style (item 8), size S, a shade darker than their line. Wrap long text with \\n. clean = no fault left.\n\
7. Check what the person will see: after a big edit, wb_render and look (a PNG; region or ids zoom in, max_px caps size), or view the link you gave. Lint can pass layouts people find unreadable.\n\
8. Before you share a link, make sure it is the live board (wb_open returns it).";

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
    fn writer_file(&self, name: &str) -> PathBuf {
        self.secrets.join(format!("{name}.writer"))
    }
    /// The snapshots of one board.
    pub fn history(&self, name: &str) -> crate::history::History {
        crate::history::History::new(&self.root, name)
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
        data_dir: Some(d.root.clone()),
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

#[derive(Clone)]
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
    /// The lock that makes this bridge the one writer of the open board's file.
    writer: Option<Writer>,
    /// Set while another bridge holds the open board's file lock: this one does not save the file.
    read_only: Option<String>,
    /// The content hash of the board as this bridge last left it, to tell a person's edits since.
    claude_hash: Option<String>,
    /// The hash of the file bytes this bridge last wrote, by board, to tell an outside change.
    written: std::collections::HashMap<String, String>,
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
        json!({"name":"wb_render","description":"Look at a board (default the open one; board: NAME renders another board that is on the relay without switching to it; a board that is only a saved file needs wb_open first): render it to a PNG and get the picture back as an image (plus a line with its pixel size and the saved path), from the same SVG wb_export writes. Use it after a big edit to check what a person will see. region: {x, y, w, h} in board units (the page is x -1..2, y -0.5625..1.125) renders just that part; ids: [item ids] renders the box around those items with a small margin (give region or ids, not both). scale: output px per SVG px (1 = a 1000 px wide page unit; default 1); max_px caps the long side (an integer 16 to 4000, default 1600), so a big board never returns a huge image; ids takes at most 200. The PNG is also saved as a file, exports/NAME.png (the line says where): file: NAME (1 to 40 letters, digits, - or _) replaces one stable file, else a new numbered file is added. A render of a region or of ids with file: NAME is written to exports/NAME-region.png, so it never replaces the full picture saved as NAME.png. Local whiteboard only.","inputSchema":{"type":"object","properties":{"board":{"type":"string","description":"optional; the board to render, default the open one; a board on the relay works without opening it, a saved file only needs wb_open first"},"region":{"type":"object","properties":{"x":{"type":"number"},"y":{"type":"number"},"w":{"type":"number"},"h":{"type":"number"}}},"ids":{"type":"array","items":{"type":"string"},"maxItems":200},"scale":{"type":"number"},"max_px":{"type":"integer"},"file":{"type":"string","description":"stable file name, replaced on each render"}}}}),
        json!({"name":"wb_snapshot","description":"Keep a board as it is now under a name (1 to 40 letters, digits, - or _), so you or the person can come back to it. Named snapshots are never removed. board: any board name, no wb_open needed; all: true snapshots every board in one call (one line per board). The state kept is the live board (unsaved changes included) when it is open or still on the relay, else the saved file. The bridge also keeps an automatic snapshot before every wb_diagram, wb_edit and wb_import call and before any overwrite of the board file (the newest 50 per board), labelled with who made the change (claude or page) and what.","inputSchema":{"type":"object","properties":{"board":{"type":"string","description":"optional; the board to keep, default the open one. Any named board works without opening it: its live copy if the relay holds it, else its saved file"},"name":{"type":"string"},"all":{"type":"boolean","description":"true keeps every board under this name in one call (leave board out)"}},"required":["name"]}}),
        json!({"name":"wb_history","description":"List a board's snapshots (id, time, who, what, name, item count), oldest first. diff: {from, to} (snapshot ids or names; 'current' = the saved file on disk, 'live' = the board as it is on the relay now, unsaved changes included; to defaults to 'current') returns the items added, removed and changed between two versions, all as stroke ids (changes.names gives the shape name or reference of each id). board: any board name, default the open one. Snapshots live in <data folder>/history/<board>/.","inputSchema":{"type":"object","properties":{"board":{"type":"string","description":"optional; the board whose history to read, default the open one; no wb_open needed"},"diff":{"type":"object","properties":{"from":{},"to":{}}}}}}),
        json!({"name":"wb_restore","description":"Bring an earlier version of a board back (default the open one; board names another, no wb_open needed): id is a snapshot id or name from wb_history. The version it replaces is kept first as a snapshot, and the old content is put back on the live board in place, so nothing is lost. The live link does not change and open browser tabs update.","inputSchema":{"type":"object","properties":{"board":{"type":"string","description":"optional; the board to restore, default the open one; any named board works, the open board is put back afterwards"},"id":{}},"required":["id"]}}),
        json!({"name":"wb_load","description":"Put a board's saved file back on a relay that lost it (fresh copy, new keys) and open it. A live board is not copied: you get its live link. replace: true puts the file's items on the open live board (same link; old items kept as a snapshot). Default: the open board.","inputSchema":{"type":"object","properties":{"name":{"type":"string"},"replace":{"type":"boolean"}}}}),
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
            writer: None,
            read_only: None,
            claude_hash: None,
            written: std::collections::HashMap::new(),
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

    async fn admit(&mut self, name: &str, edit: &str, secret: &str) -> Result<(), String> {
        let label = self.label.clone();
        self.local(
            "/local/admit",
            &json!({"edit":edit,"label":label,"secret":secret,"name":name}),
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
        // the key must open the board this name says: refuse a name pointed at another board
        let doc = self.local("/local/dump", &json!({"edit":edit})).await?;
        identity(&doc, name)?;
        self.admit(name, &edit, &secret).await?;
        let link = self.link(&edit);
        // one writer per board: a second bridge on the same data folder reads, never writes
        self.writer = None;
        self.read_only = None;
        match Writer::take(&self.dirs.writer_file(name), &self.label) {
            Ok(w) => self.writer = Some(w),
            Err(e) => {
                self.read_only = Some(format!(
                    "{e}; this bridge does not write board {name}'s file (your changes are on the live board and that bridge saves them)"
                ))
            }
        }
        self.claude_hash = Some(crate::history::content_hash(&doc));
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
        // the board carries its own name from here on (a setting), so a key can be checked
        let mut doc = doc.clone();
        if let Some(o) = doc.as_object_mut() {
            o.remove("board");
            let st = o.entry("settings").or_insert_with(|| json!({}));
            if let Some(m) = st.as_object_mut() {
                m.insert("board_id".into(), json!(board_id(name)));
            }
        }
        let doc = &doc;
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
        if self.read_only.is_some() {
            // the other writer may have ended since: take over if so
            match Writer::take(&self.dirs.writer_file(&name), &self.label) {
                Ok(w) => {
                    self.writer = Some(w);
                    self.read_only = None;
                }
                Err(_) => {
                    let why = self.read_only.clone().unwrap_or_default();
                    return Err(format!("not saved: {why}"));
                }
            }
        }
        // the key file must still be this board's key
        match std::fs::read_to_string(self.dirs.key_file(&name)) {
            Ok(k) if k.trim() == edit => {}
            Ok(_) => {
                return Err(format!(
                    "not saved: the key file of board {name} is not the key of the board open here, so saving could write another board's content over {name}. Run wb_open {name}"
                ))
            }
            Err(_) => {}
        }
        let mut doc = self.local("/local/dump", &json!({"edit":edit})).await?;
        identity(&doc, &name)?;
        let mut note = String::new();
        let file = self.dirs.board_file(&name);
        if let Ok(old) = std::fs::read(&file) {
            let theirs: Value = serde_json::from_slice(&old).unwrap_or(Value::Null);
            // a file that names another board, or was written by a newer bridge, is not ours
            if let Some(n) = theirs.pointer("/board/name").and_then(Value::as_str) {
                if n != name {
                    return Err(format!(
                        "not saved: {} holds board {n}, not {name}; nothing was overwritten",
                        file.display()
                    ));
                }
            }
            if theirs.pointer("/board/rev").and_then(Value::as_u64) > Some(FILE_REV) {
                return Err(
                    "not saved: the board file was written by a newer bridge; update this one"
                        .into(),
                );
            }
            let same = crate::history::content_hash(&theirs) == crate::history::content_hash(&doc);
            if !same {
                // whatever is about to be replaced is kept first
                let mine = self.written.get(&name).cloned();
                let theirs_hash = keys::hash(&String::from_utf8_lossy(&old));
                let theirs_hex: String = theirs_hash.iter().map(|b| format!("{b:02x}")).collect();
                let who = if mine.is_none_or(|m| m == theirs_hex) {
                    "autosave"
                } else {
                    "external"
                };
                let what = if who == "external" {
                    "the file was changed by something else; kept before this save"
                } else {
                    "the file as it was before this save"
                };
                if !theirs.is_null() {
                    let h = self.dirs.history(&name);
                    let _ = h.take(&theirs, who, what, None, now_secs());
                }
                let (was, now) = (
                    crate::history::live_items(&theirs),
                    crate::history::live_items(&doc),
                );
                if was >= 6 && now * 2 < was {
                    note = format!(" (warning: the board shrank from {was} to {now} items; the previous file is kept in the history)");
                }
            }
        }
        doc["board"] = json!({"name":name,"rev":FILE_REV});
        let text = serde_json::to_vec_pretty(&doc).map_err(|e| e.to_string())?;
        write_private(&file, &text).map_err(|e| e.to_string())?;
        let hex: String = keys::hash(&String::from_utf8_lossy(&text))
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        self.written.insert(name.clone(), hex);
        self.changed = None;
        self.write_index();
        Ok(format!("{}{note}", file.display()))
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
        if self.changed.is_some_and(|t| t.elapsed() >= DEBOUNCE) && self.save().await.is_err() {
            // a refused save is tried again after the pause, not every tick
            self.changed = Some(Instant::now());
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
        self.load(name, false).await.map(|(l, _)| l)
    }

    /// Put a board's file back on the relay. A board the relay still holds is NOT put back
    /// again (that would make a second copy under a new link): its live link is returned.
    /// Gives the link and whether it was the board already live.
    async fn load(&mut self, name: &str, replace: bool) -> Result<(String, bool), String> {
        if !local::valid_board_name(name) {
            return Err("a board name is 1 to 40 letters, digits, - or _".into());
        }
        let live = self.live_edit(name).await;
        if replace && live.is_some() {
            return self.load_replace(name).await.map(|l| (l, true));
        }
        if let Some(edit) = live {
            return self.sign_in(name, edit).await.map(|l| (l, true));
        }
        let doc = self.read_board_file(name)?;
        // the file as it is now stays reachable whatever happens next
        let _ = self.dirs.history(name).take(
            &doc,
            "claude",
            "the file before wb_load",
            None,
            now_secs(),
        );
        self.put(name, &doc).await.map(|l| (l, false))
    }

    /// The saved file of a board, checked: a plain file of a size a board can have, the right
    /// board, and not newer than this bridge.
    fn read_board_file(&self, name: &str) -> Result<Value, String> {
        let file = self.dirs.board_file(name);
        let meta = std::fs::symlink_metadata(&file)
            .map_err(|_| format!("no board named {name}: use wb_create"))?;
        if !meta.is_file() || meta.len() > store::MAX_DOC as u64 {
            return Err("that board file is not a plain file of a size a board can have".into());
        }
        let text =
            std::fs::read(&file).map_err(|_| format!("no board named {name}: use wb_create"))?;
        let doc: Value = serde_json::from_slice(&text).map_err(|_| "not a board file")?;
        if let Some(n) = doc.pointer("/board/name").and_then(Value::as_str) {
            if n != name {
                return Err(format!(
                    "{} holds board {n}, not {name}; it was not loaded",
                    file.display()
                ));
            }
        }
        if doc.pointer("/board/rev").and_then(Value::as_u64) > Some(FILE_REV) {
            return Err("that board file was written by a newer bridge; update this one".into());
        }
        Ok(doc)
    }

    /// wb_load {replace: true} on the open, live board: the board's own items are kept as a
    /// snapshot first, then the file's items take their place in the same board (same keys,
    /// same link; open tabs update). Only the bridge holding the edit key can do it.
    async fn load_replace(&mut self, name: &str) -> Result<String, String> {
        if let Some(why) = &self.read_only {
            return Err(format!("refused: {why}"));
        }
        let Some(c) = &self.cur else {
            return Err("no board is open".into());
        };
        if c.name != name {
            return Err(format!(
                "the open board is {}: call wb_open {name} first",
                c.name
            ));
        }
        let edit = c.edit.clone();
        let doc = self.read_board_file(name)?;
        let now = self
            .local("/local/dump", &json!({"edit":edit.clone()}))
            .await?;
        self.dirs
            .history(name)
            .take(&now, "claude", "before wb_load replace", None, now_secs())
            .map_err(|e| e.to_string())?;
        let mut doc = doc;
        if let Some(o) = doc.as_object_mut() {
            o.remove("board");
            let st = o.entry("settings").or_insert_with(|| json!({}));
            if let Some(m) = st.as_object_mut() {
                m.insert("board_id".into(), json!(board_id(name)));
            }
        }
        self.local("/local/replace", &json!({"edit":edit.clone(),"doc":doc}))
            .await?;
        // unlike wb_restore there is no save after this: the file already holds these items
        self.sign_in(name, edit).await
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
            if self.admit(&name, &edit, &secret).await.is_err() {
                // the new relay lost the board: put its file back
                self.cur = None;
                self.load(&name, false).await?;
            }
        }
        Ok(())
    }

    /// A short account of what a mutating call is about to do, for the history.
    fn describe_call(tool: &str, req: &Value) -> String {
        let a = req.pointer("/params/arguments");
        match tool {
            "wb_edit" => {
                let mut counts: Vec<(String, usize)> = Vec::new();
                for o in a
                    .and_then(|a| a.get("ops"))
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let n = o
                        .get("op")
                        .and_then(Value::as_str)
                        .unwrap_or("?")
                        .to_string();
                    match counts.iter_mut().find(|c| c.0 == n) {
                        Some(c) => c.1 += 1,
                        None => counts.push((n, 1)),
                    }
                }
                let list: Vec<String> = counts
                    .iter()
                    .take(8)
                    .map(|(n, k)| {
                        if *k > 1 {
                            format!("{n} x{k}")
                        } else {
                            n.clone()
                        }
                    })
                    .collect();
                format!("wb_edit: {}", list.join(", "))
            }
            "wb_diagram" => {
                let n = |k: &str| {
                    a.and_then(|a| a.get(k))
                        .and_then(Value::as_array)
                        .map_or(0, Vec::len)
                };
                match a.and_then(|a| a.get("mermaid")).and_then(Value::as_str) {
                    Some(m) => format!("wb_diagram: {} lines of Mermaid", m.lines().count()),
                    None => format!("wb_diagram: {} nodes, {} edges", n("nodes"), n("edges")),
                }
            }
            "wb_ribbon" => format!(
                "wb_ribbon: {} rows",
                a.and_then(|a| a.get("rows"))
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len)
            ),
            t => t.to_string(),
        }
    }

    /// Keep the board as it stands before a change of Claude's: first what a person did on the
    /// page since Claude last left it (if anything), then the state Claude is about to change.
    /// Says so when the snapshot was not stored because an earlier one holds the same content.
    async fn snapshot_before(
        &mut self,
        name: &str,
        edit: &str,
        tool: &str,
        req: &Value,
    ) -> Option<String> {
        let Ok(doc) = self.local("/local/dump", &json!({"edit":edit})).await else {
            return None;
        };
        let call = Self::describe_call(tool, req);
        let hash = crate::history::content_hash(&doc);
        let h = self.dirs.history(name);
        let page = self.claude_hash.as_ref().is_some_and(|c| *c != hash);
        let (who, what) = if page {
            (
                "page",
                format!("page edits since Claude's last change (then Claude ran {call})"),
            )
        } else {
            ("claude", format!("before {call}"))
        };
        match h.take(&doc, who, &what, None, now_secs()) {
            Ok(None) => h.same_as(&doc).map(|n| {
                format!("automatic snapshot skipped: the board before this call is identical to snapshot {n}")
            }),
            _ => None,
        }
    }

    /// The board a history tool means: the one named, else the open one.
    fn history_board(&self, a: &Value) -> Result<String, String> {
        let b = a.get("board").and_then(Value::as_str).unwrap_or("");
        if b.is_empty() {
            return self
                .open_name()
                .map(String::from)
                .ok_or_else(|| "no board is open: give board, or wb_open one".to_string());
        }
        if !local::valid_board_name(b) {
            return Err("a board name is 1 to 40 letters, digits, - or _".into());
        }
        Ok(b.to_string())
    }

    /// The board `name` as it stands: the open one or one the relay still holds, live; else its
    /// saved file. Nothing is opened, signed in or switched.
    async fn peek_doc(&mut self, name: &str) -> Result<Value, String> {
        let edit = match &self.cur {
            Some(c) if c.name == name => Some(c.edit.clone()),
            _ => self.live_edit(name).await,
        };
        if let Some(edit) = edit {
            return self.local("/local/dump", &json!({"edit":edit})).await;
        }
        let file = self.dirs.board_file(name);
        let meta = std::fs::symlink_metadata(&file)
            .map_err(|_| format!("no board named {name} (wb_boards lists them)"))?;
        if !meta.is_file() || meta.len() > store::MAX_DOC as u64 {
            return Err("that board file is not a plain file of a size a board can have".into());
        }
        let doc: Value = std::fs::read(&file)
            .ok()
            .and_then(|t| serde_json::from_slice(&t).ok())
            .ok_or("the saved file is unreadable")?;
        identity(&doc, name)?;
        Ok(doc)
    }

    /// Make `name` the open board for one call (saving the one that was open first); give back
    /// what was open so [`Bridge::leave`] can put it back. None: it was already the open one.
    async fn enter(&mut self, name: &str) -> Result<Option<Cur>, String> {
        if self.cur.as_ref().is_some_and(|c| c.name == name) {
            return Ok(None);
        }
        if !local::valid_board_name(name) {
            return Err("a board name is 1 to 40 letters, digits, - or _".into());
        }
        let prev = self.cur.clone();
        if prev.is_some() && self.read_only.is_none() {
            let _ = self.save().await;
        }
        self.open(name).await?;
        Ok(Some(prev.unwrap_or(Cur {
            name: String::new(),
            edit: String::new(),
            secret: String::new(),
        })))
    }

    /// Put back the board [`Bridge::enter`] set aside.
    async fn leave(&mut self, prev: Option<Cur>) {
        if let Some(p) = prev {
            if p.name.is_empty() {
                self.cur = None;
                self.writer = None;
                self.read_only = None;
            } else if self.sign_in(&p.name, p.edit).await.is_err() {
                // not back on the board it was on: the next edit must not land on the other one
                self.cur = None;
                self.writer = None;
                self.read_only = None;
            }
        }
    }

    async fn snapshot_tool(&mut self, a: &Value) -> Result<String, String> {
        let label = a.get("name").and_then(Value::as_str).unwrap_or("");
        if !local::valid_board_name(label) {
            return Err("name: 1 to 40 letters, digits, - or _".into());
        }
        let all = a.get("all").and_then(Value::as_bool).unwrap_or(false);
        if all {
            if a.get("board")
                .and_then(Value::as_str)
                .is_some_and(|b| !b.is_empty())
            {
                return Err("give board or all: true, not both".into());
            }
            let names = self.dirs.board_names();
            if names.is_empty() {
                return Err("no boards yet".into());
            }
            let mut lines = Vec::new();
            for n in names {
                let r = self.snapshot_one(&n, label).await;
                lines.push(match r {
                    Ok(t) => format!("{n}: {t}"),
                    Err(e) => format!("{n}: not kept: {e}"),
                });
            }
            return Ok(format!(
                "snapshot {label} of every board:\n{}",
                lines.join("\n")
            ));
        }
        let name = self.history_board(a)?;
        self.snapshot_one(&name, label).await
    }

    async fn snapshot_one(&mut self, name: &str, label: &str) -> Result<String, String> {
        let doc = self.peek_doc(name).await?;
        let h = self.dirs.history(name);
        let m = h
            .take(
                &doc,
                "claude",
                &format!("named snapshot {label}"),
                Some(label),
                now_secs(),
            )
            .map_err(|e| e.to_string())?
            .ok_or("not stored")?;
        Ok(format!(
            "snapshot {} named {label} kept ({} items); wb_history lists it, wb_restore brings it back",
            m.seq, m.items
        ))
    }

    async fn history_tool(&mut self, a: &Value) -> Result<String, String> {
        let name = self.history_board(a)?;
        let h = self.dirs.history(&name);
        let list = h.list();
        let mut out = json!({"board":name,"snapshots":list.iter().map(|m| m.to_json()).collect::<Vec<_>>(),
            "kept_automatic":crate::history::KEEP_AUTO});
        if let Some(d) = a.get("diff").filter(|d| !d.is_null()) {
            let pick = |k: &str| {
                d.get(k).map(|v| {
                    v.as_str()
                        .map(String::from)
                        .unwrap_or_else(|| v.to_string())
                })
            };
            let from = pick("from").ok_or(
                "diff: give from and to (snapshot ids or names; to may be 'current' or 'live')",
            )?;
            let to = pick("to").unwrap_or_else(|| "current".into());
            let mut docs = Vec::new();
            for w in [&from, &to] {
                docs.push(if w == "live" {
                    // the board as it is on the relay now, unsaved changes included
                    self.peek_doc(&name).await?
                } else if w == "current" {
                    let f = self.dirs.board_file(&name);
                    let t = std::fs::read(&f)
                        .map_err(|_| "no saved file to compare with".to_string())?;
                    serde_json::from_slice(&t)
                        .map_err(|_| "the saved file is unreadable".to_string())?
                } else {
                    h.doc(w).map(|x| x.1)?
                });
            }
            out["diff"] =
                json!({"from":from,"to":to,"changes":crate::history::diff(&docs[0], &docs[1])});
        }
        Ok(out.to_string())
    }

    async fn restore_tool(&mut self, a: &Value) -> Result<String, String> {
        let name = self.history_board(a)?;
        let which = a
            .get("id")
            .map(|v| {
                v.as_str()
                    .map(String::from)
                    .unwrap_or_else(|| v.to_string())
            })
            .ok_or("id: a snapshot id or name (wb_history lists them)")?;
        if let Some(why) = &self.read_only {
            return Err(format!("refused: {why}"));
        }
        let Some(c) = &self.cur else {
            return Err("no board is open".into());
        };
        if c.name != name {
            return Err(format!(
                "the open board is {}: call wb_open {name} first",
                c.name
            ));
        }
        let edit = c.edit.clone();
        let h = self.dirs.history(&name);
        let (meta, old) = h.doc(&which)?;
        // what is there now is kept first: a restore never destroys anything
        let now = self
            .local("/local/dump", &json!({"edit":edit.clone()}))
            .await?;
        let kept = h
            .take(
                &now,
                "claude",
                &format!("before restoring snapshot {}", meta.seq),
                None,
                now_secs(),
            )
            .map_err(|e| e.to_string())?;
        // in place: same board, same keys, same link. Open tabs reconnect and see the old items.
        let mut doc = old.clone();
        if let Some(o) = doc.as_object_mut() {
            o.remove("board");
            let st = o.entry("settings").or_insert_with(|| json!({}));
            if let Some(m) = st.as_object_mut() {
                m.insert("board_id".into(), json!(board_id(&name)));
            }
        }
        self.local("/local/replace", &json!({"edit":edit.clone(),"doc":doc}))
            .await?;
        // the room was replaced: sign in again (same key, so the link does not change)
        let link = self.sign_in(&name, edit).await?;
        let saved = self.save().await?;
        let back = h
            .take(
                &old,
                "claude",
                &format!("restored from snapshot {}", meta.seq),
                None,
                now_secs(),
            )
            .ok()
            .flatten();
        Ok(format!(
            "restored snapshot {} ({} items) back on the live board; the version it replaced is {}. The board keeps the SAME live link, open: {link} (a browser tab on it reloads and shows the restored version). Saved to {saved}.{}",
            meta.seq,
            meta.items,
            kept.map_or("already in the history".to_string(), |k| format!("snapshot {}", k.seq)),
            back.map_or(String::new(), |b| format!(" The restored state is snapshot {}.", b.seq))
        ))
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
                let replace = p
                    .and_then(|p| p.pointer("/arguments/replace"))
                    .and_then(Value::as_bool)
                    == Some(true);
                let r = self.load(&n, replace).await;
                done(r.map(|(l, live)| {
                    if live && replace {
                        format!("the board now holds the saved file's items; the items it had are kept (wb_history); same link, open: {l}")
                    } else if live {
                        format!("the board is already on the relay, so it was not loaded again; this is its live link, open: {l}")
                    } else {
                        format!("loaded and open: {l}")
                    }
                }))
            }
            Some("wb_snapshot") => {
                let a = req
                    .pointer("/params/arguments")
                    .cloned()
                    .unwrap_or(Value::Null);
                let r = self.snapshot_tool(&a).await;
                done(r)
            }
            Some("wb_history") => {
                let a = req
                    .pointer("/params/arguments")
                    .cloned()
                    .unwrap_or(Value::Null);
                let r = self.history_tool(&a).await;
                done(r)
            }
            Some("wb_restore") => {
                let a = req
                    .pointer("/params/arguments")
                    .cloned()
                    .unwrap_or(Value::Null);
                let r = match self.history_board(&a) {
                    Err(e) => Err(e),
                    Ok(n) => match self.enter(&n).await {
                        Err(e) => Err(e),
                        Ok(prev) => {
                            let r = self.restore_tool(&a).await;
                            self.leave(prev).await;
                            r
                        }
                    },
                };
                done(r)
            }
            Some("wb_render") => {
                let a = req
                    .pointer("/params/arguments")
                    .cloned()
                    .unwrap_or(Value::Null);
                let b = a.get("board").and_then(Value::as_str).unwrap_or("");
                if b.is_empty() {
                    self.render(id, req).await
                } else {
                    // a board only saved to its file would have to be loaded onto the relay to be
                    // drawn: that is opening it, so it is refused here
                    let here = self.cur.as_ref().is_some_and(|c| c.name == b);
                    if !here && local::valid_board_name(b) && self.live_edit(b).await.is_none() {
                        return said(
                            id,
                            &format!("board {b} is not on the relay (only its saved file is): call wb_open {b} first"),
                            true,
                        );
                    }
                    match self.enter(b).await {
                        Err(e) => said(id, &e, true),
                        Ok(prev) => {
                            let r = self.render(id, req).await;
                            self.leave(prev).await;
                            r
                        }
                    }
                }
            }
            Some(
                t
                @ ("wb_read" | "wb_diagram" | "wb_import" | "wb_edit" | "wb_export" | "wb_ribbon"),
            ) => self.forward(id, req, t).await,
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
                let (name, edit, secret) = (c.name.clone(), c.edit.clone(), c.secret.clone());
                if self.admit(&name, &edit, &secret).await.is_ok() {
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
        let zoomed = region.is_some() || !ids.is_empty();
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
                // a zoomed picture never replaces the full one under the same name
                let sfx = if zoomed { "-region" } else { "" };
                let to = self.dirs.exports.join(format!("{f}{sfx}.png"));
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
        let mutating = matches!(tool, "wb_diagram" | "wb_import" | "wb_edit" | "wb_ribbon");
        let mut skipped = None;
        if mutating {
            skipped = self.snapshot_before(&name, &edit, tool, req).await;
        }
        let mut res = match self.mcp(&secret, req).await {
            Ok(v) => v,
            Err(e) => return said(id, &format!("the local relay did not answer ({e})"), true),
        };
        if is_refusal(&res) {
            // The relay forgot this agent (it unloaded the board or restarted): sign in again.
            if self.admit(&name, &edit, &secret).await.is_ok() {
                if let Ok(v) = self.mcp(&secret, req).await {
                    res = v;
                }
            }
        }
        if res["result"]["isError"] == true || res.get("error").is_some() {
            return res;
        }
        if let (Some(note), Some(c)) = (skipped, res["result"]["content"].as_array_mut()) {
            c.push(json!({"type":"text","text":note}));
        }
        match tool {
            "wb_diagram" | "wb_import" | "wb_edit" | "wb_ribbon" => {
                self.changed = Some(Instant::now());
                if let Ok(doc) = self.local("/local/dump", &json!({"edit":edit})).await {
                    self.claude_hash = Some(crate::history::content_hash(&doc));
                }
            }
            "wb_export" => {
                if let Some(body) = res["result"]["content"][0]["text"]
                    .as_str()
                    .map(String::from)
                {
                    // the answer itself says which format it is: only an SVG begins with a tag
                    let (ext, kind) = if body.starts_with('<') {
                        ("svg", "SVG")
                    } else {
                        ("mmd", "Mermaid")
                    };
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
                                "file: 1 to 40 letters, digits, - or _ (no folder, no ending)",
                                true,
                            )
                        }
                        // a stable name: the same file every time, replaced whole
                        Some(f) => {
                            let to = self.dirs.exports.join(format!("{f}.{ext}"));
                            let tmp = to.with_extension(format!("tmp-{}", keys::random_key()));
                            std::fs::write(&tmp, body.as_bytes())
                                .and_then(|()| std::fs::rename(&tmp, &to))
                                .map(|()| to)
                        }
                        None => {
                            self.exports += 1;
                            let to = self.dirs.exports.join(format!(
                                "{name}-{}-{}.{ext}",
                                now_secs(),
                                self.exports
                            ));
                            std::fs::OpenOptions::new()
                                .write(true)
                                .create_new(true)
                                .open(&to)
                                .and_then(|mut o| {
                                    use std::io::Write;
                                    o.write_all(body.as_bytes())
                                })
                                .map(|()| to)
                        }
                    };
                    match written {
                        Ok(path) => {
                            let note = format!(
                                "exported {} bytes of {kind} to {}",
                                body.len(),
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
                            // no file: the text itself is still the answer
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
    fn a_symlinked_writer_lock_is_refused_and_its_target_left_alone() {
        let root = std::env::temp_dir().join(format!("wb-wlock-{}", keys::random_key()));
        std::fs::create_dir_all(&root).unwrap();
        let victim = root.join("victim.txt");
        std::fs::write(&victim, "keep me").unwrap();
        let lock = root.join("b.writer");
        std::os::unix::fs::symlink(&victim, &lock).unwrap();
        assert!(Writer::take(&lock, "t").is_err());
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep me");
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
