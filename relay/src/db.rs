//! SQLite storage. One thread owns the connection and takes commands in order,
//! so the relay's async tasks never block on disk and every read sees every
//! write queued before it. Commands that arrive together share a transaction.
//!
//! A write a room makes carries the room's [`Link`]. Its acknowledgement runs
//! only once the transaction holding it has committed. If the write or the
//! commit fails, the room is told it is lost: what it holds in memory is no
//! longer what is stored, so it must be dropped and read again.

use rusqlite::{params, Connection};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::oneshot;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    Edit,
    View,
}

pub const LIVE: u8 = 0; // drawn
pub const UNDONE: u8 = 1; // removed by its author; only the id is remembered
pub const DELETED: u8 = 2; // removed with its layer; can be restored

pub struct StrokeRow {
    pub seq: u64,
    pub id: String,
    pub layer: u32,
    pub color: String,
    pub width: f64,
    pub pts: String,
    /// Set for a text annotation; None for a pen stroke.
    pub txt: Option<String>,
    /// Set for a shape or an arrow: canonical JSON from `room::clean_shape`.
    pub sh: Option<String>,
    pub state: u8,
    /// 0: the sheet being drawn on. Above 0: a crumpled sheet on the shelf.
    pub sheet: u32,
}

#[derive(Default)]
pub struct Loaded {
    pub layers: Vec<(u32, [u8; 32], String)>,
    pub strokes: Vec<StrokeRow>,
    /// Board-wide settings by key (`auto_contrast`: `1` or `0`).
    pub settings: Vec<(String, String)>,
}

/// A room's end of the storage queue.
pub struct Link {
    pub board: i64,
    dead: AtomicBool,
    on_lost: Box<dyn Fn() + Send + Sync>,
}

impl Link {
    /// `on_lost` runs once, on the storage thread, when a write is lost.
    pub fn new(board: i64, on_lost: impl Fn() + Send + Sync + 'static) -> Arc<Link> {
        Arc::new(Link {
            board,
            dead: AtomicBool::new(false),
            on_lost: Box::new(on_lost),
        })
    }

    /// A write of this room's failed: it must not be used any more.
    pub fn is_dead(&self) -> bool {
        self.dead.load(Ordering::SeqCst)
    }

    fn lose(&self) {
        if !self.dead.swap(true, Ordering::SeqCst) {
            (self.on_lost)();
        }
    }

    /// Take the room out of use on purpose (its board is being replaced): its connections
    /// are told to reconnect, and writes it already queued are skipped.
    pub fn retire(&self) {
        self.lose();
    }
}

/// Runs on the storage thread once the write it came with is committed.
pub type Ack = Box<dyn FnOnce() + Send>;

struct Job {
    cmd: Cmd,
    /// Set for a room's write.
    link: Option<Arc<Link>>,
    ack: Option<Ack>,
}

enum Cmd {
    /// Nothing to write: its ack waits for everything queued before it.
    Nop,
    CreateBoard {
        edit: [u8; 32],
        view: [u8; 32],
        reply: oneshot::Sender<Option<i64>>,
    },
    /// A-265: a whole board in one transaction (local mode load). Reply: its id.
    Import {
        edit: [u8; 32],
        view: [u8; 32],
        data: Loaded,
        reply: oneshot::Sender<Option<i64>>,
    },
    /// Swap a board's whole content for a document's, in one transaction (an in-place
    /// restore). Keys and the board's id stay. Reply: whether it committed.
    Replace {
        board: i64,
        data: Loaded,
        reply: oneshot::Sender<bool>,
    },
    Lookup {
        hash: [u8; 32],
        reply: oneshot::Sender<Option<(i64, Role)>>,
    },
    Load {
        board: i64,
        reply: oneshot::Sender<Result<Loaded, ()>>,
    },
    Size {
        board: i64,
        reply: oneshot::Sender<Option<usize>>,
    },
    AddLayer {
        board: i64,
        n: u32,
        who: [u8; 32],
        color: String,
    },
    /// Who owns the board (A-248): None when nobody does.
    Owner {
        board: i64,
        reply: oneshot::Sender<Option<[u8; 32]>>,
    },
    /// A board-wide setting.
    Setting {
        board: i64,
        k: String,
        v: String,
    },
    AddStroke {
        board: i64,
        seq: u64,
        id: String,
        layer: u32,
        color: String,
        width: f64,
        pts: String,
        txt: Option<String>,
        sh: Option<String>,
    },
    StrokeState {
        board: i64,
        id: String,
        state: u8,
    },
    LayerState {
        board: i64,
        layer: u32,
        from: u8,
        to: u8,
    },
    SheetMove {
        board: i64,
        from: u32,
        to: u32,
    },
    SheetDrop {
        board: i64,
        sheet: u32,
    },
    Sweep {
        cutoff: i64,
        skip: Vec<i64>,
        reply: oneshot::Sender<usize>,
    },
    Flush {
        reply: oneshot::Sender<()>,
    },
    /// Several writes of one change, in one transaction.
    Many(Vec<Cmd>),
}

/// A write for [`Db::many`].
pub struct Part(Cmd);

/// The default storage quota, in bytes.
pub const MAX_DB: u64 = 1024 * 1024 * 1024;

#[derive(Clone)]
pub struct Db {
    tx: mpsc::Sender<Job>,
    full: Arc<AtomicBool>,
}

/// Storage is near its quota once fewer pages than this are left: a
/// twentieth of the quota, at least a few pages. Writes already queued
/// can still be stored; new strokes and boards are refused.
fn reserve(max_pages: u64) -> u64 {
    (max_pages / 20).max(4)
}

/// Whether storage is near its quota. Pages on the free list are reused
/// before the file grows, so they count as room.
fn near_quota(conn: &Connection) -> bool {
    let get = |p: &str| {
        conn.query_row(&format!("PRAGMA {p}"), [], |r| r.get::<_, i64>(0))
            .map(|v| v.max(0) as u64)
    };
    match (
        get("max_page_count"),
        get("page_count"),
        get("freelist_count"),
    ) {
        (Ok(max), Ok(pages), Ok(free)) => pages.saturating_sub(free) + reserve(max) >= max,
        // Can't tell: fail closed.
        _ => true,
    }
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS boards(
  id INTEGER PRIMARY KEY,
  edit_hash BLOB NOT NULL UNIQUE,
  view_hash BLOB NOT NULL UNIQUE,
  created INTEGER NOT NULL,
  touched INTEGER NOT NULL,
  owner_who BLOB);
CREATE TABLE IF NOT EXISTS layers(
  board INTEGER NOT NULL,
  n INTEGER NOT NULL,
  who_hash BLOB NOT NULL,
  color TEXT NOT NULL,
  PRIMARY KEY(board, n)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS settings(
  board INTEGER NOT NULL,
  k TEXT NOT NULL,
  v TEXT NOT NULL,
  PRIMARY KEY(board, k)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS strokes(
  board INTEGER NOT NULL,
  seq INTEGER NOT NULL,
  id TEXT NOT NULL,
  layer INTEGER NOT NULL,
  color TEXT NOT NULL,
  width REAL NOT NULL,
  pts TEXT NOT NULL,
  state INTEGER NOT NULL DEFAULT 0,
  txt TEXT,
  sheet INTEGER NOT NULL DEFAULT 0,
  sh TEXT,
  PRIMARY KEY(board, seq)) WITHOUT ROWID;
CREATE UNIQUE INDEX IF NOT EXISTS strokes_id ON strokes(board, id);
";

impl Db {
    /// Open the database with the default quota.
    pub fn open(path: &str) -> rusqlite::Result<Db> {
        Db::open_with(path, MAX_DB)
    }

    /// Open the database, letting it grow to at most `max_bytes`. Past that
    /// a write fails rather than fill the disk; well before it, new strokes
    /// and boards are refused (see [`Db::is_full`]).
    pub fn open_with(path: &str, max_bytes: u64) -> rusqlite::Result<Db> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        // FULL: a commit is on disk before anything is acknowledged. NORMAL
        // can lose the last commits to a power cut, after their ok was sent.
        conn.pragma_update(None, "synchronous", "FULL")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(SCHEMA)?;
        // Databases made before text annotations lack the column.
        let has_txt: bool = conn
            .prepare("SELECT 1 FROM pragma_table_info('strokes') WHERE name = 'txt'")?
            .exists([])?;
        if !has_txt {
            conn.execute_batch("ALTER TABLE strokes ADD COLUMN txt TEXT")?;
        }
        let has_sheet: bool = conn
            .prepare("SELECT 1 FROM pragma_table_info('strokes') WHERE name = 'sheet'")?
            .exists([])?;
        if !has_sheet {
            conn.execute_batch("ALTER TABLE strokes ADD COLUMN sheet INTEGER NOT NULL DEFAULT 0")?;
        }
        // Databases made before shapes lack this one.
        let has_sh: bool = conn
            .prepare("SELECT 1 FROM pragma_table_info('strokes') WHERE name = 'sh'")?
            .exists([])?;
        if !has_sh {
            conn.execute_batch("ALTER TABLE strokes ADD COLUMN sh TEXT")?;
        }
        // Boards made before the owner was kept lack the column. They take
        // it from layer 1, the best the relay has; a board with no layer 1
        // keeps NULL, and NULL means nobody is the owner (fail closed).
        let has_owner: bool = conn
            .prepare("SELECT 1 FROM pragma_table_info('boards') WHERE name = 'owner_who'")?
            .exists([])?;
        if !has_owner {
            conn.execute_batch(
                "ALTER TABLE boards ADD COLUMN owner_who BLOB; \
                 UPDATE boards SET owner_who = \
                   (SELECT who_hash FROM layers WHERE layers.board = boards.id AND layers.n = 1);",
            )?;
        }
        let page = conn
            .query_row("PRAGMA page_size", [], |r| r.get::<_, i64>(0))?
            .max(512) as u64;
        let max_pages = (max_bytes / page).max(1);
        let set = conn.query_row(&format!("PRAGMA max_page_count = {max_pages}"), [], |r| {
            r.get::<_, i64>(0)
        })?;
        if set as u64 != max_pages {
            // The file is already larger than the quota: SQLite keeps it.
            eprintln!("wb-relay: storage is past its quota already; new strokes will be refused");
        }
        let full = Arc::new(AtomicBool::new(near_quota(&conn)));
        let (tx, rx) = mpsc::channel();
        let flag = full.clone();
        std::thread::Builder::new()
            .name("wb-db".into())
            .spawn(move || run(conn, rx, flag))
            .expect("could not start the storage thread");
        Ok(Db { tx, full })
    }

    /// Storage is near its quota: refuse anything that would add to it.
    pub fn is_full(&self) -> bool {
        self.full.load(Ordering::Acquire)
    }

    fn send(&self, c: Cmd) {
        self.job(Job {
            cmd: c,
            link: None,
            ack: None,
        });
    }

    fn write(&self, link: &Arc<Link>, cmd: Cmd, ack: Option<Ack>) {
        self.job(Job {
            cmd,
            link: Some(link.clone()),
            ack,
        });
    }

    fn job(&self, j: Job) {
        if let Err(mpsc::SendError(j)) = self.tx.send(j) {
            eprintln!("wb-relay: storage thread is gone; a write was dropped");
            if let Some(link) = j.link {
                link.lose();
            }
        }
    }

    /// Run `ack` once everything this room queued before it is committed.
    pub fn ack(&self, link: &Arc<Link>, ack: Ack) {
        self.write(link, Cmd::Nop, Some(ack));
    }

    pub async fn create_board(&self, edit: [u8; 32], view: [u8; 32]) -> Option<i64> {
        let (reply, rx) = oneshot::channel();
        self.send(Cmd::CreateBoard { edit, view, reply });
        rx.await.ok().flatten()
    }

    /// A-265: make a board holding exactly `data` (layers, then strokes in `seq` order,
    /// each with its state and sheet), under fresh keys. All or nothing.
    pub async fn import(&self, edit: [u8; 32], view: [u8; 32], data: Loaded) -> Option<i64> {
        let (reply, rx) = oneshot::channel();
        self.send(Cmd::Import {
            edit,
            view,
            data,
            reply,
        });
        rx.await.ok().flatten()
    }

    /// Replace a board's layers, settings and strokes with `data`, keeping its keys.
    /// True once committed. The caller has retired the board's room first.
    pub async fn replace(&self, board: i64, data: Loaded) -> bool {
        let (reply, rx) = oneshot::channel();
        self.send(Cmd::Replace { board, data, reply });
        rx.await.unwrap_or(false)
    }

    /// Find the board a key opens, and mark the board as used now.
    pub async fn lookup(&self, hash: [u8; 32]) -> Option<(i64, Role)> {
        let (reply, rx) = oneshot::channel();
        self.send(Cmd::Lookup { hash, reply });
        rx.await.ok().flatten()
    }

    /// Read a board's layers and strokes. Err: they could not all be read
    /// (a storage error or a row that does not parse). The caller must not
    /// stand in an empty board for it: anything done on an empty stand-in
    /// (a crumple, a layer drop) would be written over the real rows.
    #[allow(clippy::result_unit_err)] // there is nothing to say beyond "not all of it"
    pub async fn load(&self, board: i64) -> Result<Loaded, ()> {
        let (reply, rx) = oneshot::channel();
        self.send(Cmd::Load { board, reply });
        rx.await.unwrap_or(Err(()))
    }

    /// About how many bytes of stroke JSON the board holds once loaded,
    /// read without loading it. None if storage can't say.
    pub async fn size(&self, board: i64) -> Option<usize> {
        let (reply, rx) = oneshot::channel();
        self.send(Cmd::Size { board, reply });
        rx.await.ok().flatten()
    }

    /// The board's owner: the contributor secret's hash that made its first
    /// layer. None when the board has none, or storage can't say; callers
    /// must treat None as "nobody is the owner".
    pub async fn owner(&self, board: i64) -> Option<[u8; 32]> {
        let (reply, rx) = oneshot::channel();
        self.send(Cmd::Owner { board, reply });
        rx.await.ok().flatten()
    }

    /// Keep a board-wide setting.
    pub fn set_setting(&self, link: &Arc<Link>, k: &str, v: &str) {
        self.write(
            link,
            Cmd::Setting {
                board: link.board,
                k: k.to_string(),
                v: v.to_string(),
            },
            None,
        );
    }

    pub fn add_layer(&self, link: &Arc<Link>, n: u32, who: [u8; 32], color: String) {
        self.write(
            link,
            Cmd::AddLayer {
                board: link.board,
                n,
                who,
                color,
            },
            None,
        );
    }

    /// Store a stroke; `ack` runs once it is committed.
    #[allow(clippy::too_many_arguments)]
    pub fn add_stroke(
        &self,
        link: &Arc<Link>,
        seq: u64,
        id: String,
        layer: u32,
        color: String,
        width: f64,
        pts: String,
        txt: Option<String>,
        sh: Option<String>,
        ack: Ack,
    ) {
        let board = link.board;
        self.write(
            link,
            Cmd::AddStroke {
                board,
                seq,
                id,
                layer,
                color,
                width,
                pts,
                txt,
                sh,
            },
            Some(ack),
        );
    }

    /// [`Db::add_stroke`] as a part of [`Db::many`].
    #[allow(clippy::too_many_arguments)]
    pub fn add_stroke_cmd(
        &self,
        link: &Arc<Link>,
        seq: u64,
        id: String,
        layer: u32,
        color: String,
        width: f64,
        pts: String,
        txt: Option<String>,
        sh: Option<String>,
    ) -> Part {
        Part(Cmd::AddStroke {
            board: link.board,
            seq,
            id,
            layer,
            color,
            width,
            pts,
            txt,
            sh,
        })
    }

    /// [`Db::stroke_state`] as a part of [`Db::many`].
    pub fn stroke_state_cmd(&self, link: &Arc<Link>, id: String, state: u8) -> Part {
        Part(Cmd::StrokeState {
            board: link.board,
            id,
            state,
        })
    }

    /// Store all of `parts` in one transaction; `ack` runs once it is committed.
    pub fn many(&self, link: &Arc<Link>, parts: Vec<Part>, ack: Ack) {
        self.write(
            link,
            Cmd::Many(parts.into_iter().map(|p| p.0).collect()),
            Some(ack),
        );
    }

    pub fn stroke_state(&self, link: &Arc<Link>, id: String, state: u8) {
        self.write(
            link,
            Cmd::StrokeState {
                board: link.board,
                id,
                state,
            },
            None,
        );
    }

    pub fn layer_state(&self, link: &Arc<Link>, layer: u32, from: u8, to: u8) {
        self.write(
            link,
            Cmd::LayerState {
                board: link.board,
                layer,
                from,
                to,
            },
            None,
        );
    }

    /// Move every stroke of one sheet to another sheet number (0 is the one in use), as a
    /// part of [`Db::sheets`].
    pub fn sheet_move_cmd(&self, link: &Arc<Link>, from: u32, to: u32) -> Part {
        Part(Cmd::SheetMove {
            board: link.board,
            from,
            to,
        })
    }

    /// Throw a crumpled sheet away for good, as a part of [`Db::sheets`].
    pub fn sheet_drop_cmd(&self, link: &Arc<Link>, sheet: u32) -> Part {
        Part(Cmd::SheetDrop {
            board: link.board,
            sheet,
        })
    }

    /// Several sheet moves and drops that must all happen or none (one move of the shelf).
    pub fn sheets(&self, link: &Arc<Link>, parts: Vec<Part>) {
        self.write(
            link,
            Cmd::Many(parts.into_iter().map(|p| p.0).collect()),
            None,
        );
    }

    /// Delete boards not opened since `cutoff`, except those in `skip`.
    pub async fn sweep(&self, cutoff: i64, skip: Vec<i64>) -> usize {
        let (reply, rx) = oneshot::channel();
        self.send(Cmd::Sweep {
            cutoff,
            skip,
            reply,
        });
        rx.await.unwrap_or(0)
    }

    /// Resolves once everything queued before it is committed.
    pub async fn flush(&self) {
        let (reply, rx) = oneshot::channel();
        self.send(Cmd::Flush { reply });
        let _ = rx.await;
    }
}

/// Write a board's layers, settings and strokes (the content of a board document).
fn fill_board(conn: &Connection, id: i64, data: &Loaded) -> rusqlite::Result<()> {
    for (n, who, color) in &data.layers {
        apply(
            conn,
            Cmd::AddLayer {
                board: id,
                n: *n,
                who: *who,
                color: color.clone(),
            },
            &mut Vec::new(),
        )?;
    }
    for (k, v) in &data.settings {
        apply(
            conn,
            Cmd::Setting {
                board: id,
                k: k.clone(),
                v: v.clone(),
            },
            &mut Vec::new(),
        )?;
    }
    for r in &data.strokes {
        conn.prepare_cached(
            "INSERT INTO strokes(board, seq, id, layer, color, width, pts, txt, sh, state, sheet) \
             VALUES(?,?,?,?,?,?,?,?,?,?,?)",
        )?
        .execute(params![
            id,
            r.seq as i64,
            r.id,
            r.layer,
            r.color,
            r.width,
            r.pts,
            r.txt,
            r.sh,
            r.state,
            r.sheet
        ])?;
    }
    Ok(())
}

/// Runs after the transaction ends; true if it committed.
type After = Box<dyn FnOnce(bool)>;

#[cfg(test)]
static FAIL_BEGIN: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

fn begin(conn: &Connection) -> rusqlite::Result<()> {
    #[cfg(test)]
    if FAIL_BEGIN.lock().unwrap().as_deref() == conn.path() {
        return Err(rusqlite::Error::InvalidQuery);
    }
    conn.execute_batch("BEGIN IMMEDIATE")
}

fn run(conn: Connection, rx: mpsc::Receiver<Job>, full: Arc<AtomicBool>) {
    while let Ok(first) = rx.recv() {
        let mut after: Vec<After> = Vec::new();
        let mut writes: Vec<(Arc<Link>, Option<Ack>, bool)> = Vec::new();
        let mut committed = true;
        if let Err(e) = begin(&conn) {
            eprintln!("wb-relay: storage: begin failed: {e}");
            committed = false;
        }
        // Without a transaction nothing is applied: each statement would
        // autocommit, and the rollback below could not take it back.
        let began = committed;
        let mut next = Some(first);
        let mut n = 0;
        // Rooms that lost a write in this batch: what they send after it is not applied, so
        // storage never holds a later write without the earlier one it depended on.
        let mut failed: Vec<Arc<Link>> = Vec::new();
        while let Some(job) = next.take() {
            let skip = job
                .link
                .as_ref()
                .is_some_and(|l| l.is_dead() || failed.iter().any(|f| Arc::ptr_eq(f, l)));
            let ok = if !began || skip {
                false
            } else {
                match apply(&conn, job.cmd, &mut after) {
                    Ok(()) => true,
                    Err(e) => {
                        eprintln!("wb-relay: storage: {e}");
                        false
                    }
                }
            };
            if let Some(link) = job.link {
                if !ok && !failed.iter().any(|f| Arc::ptr_eq(f, &link)) {
                    failed.push(link.clone());
                }
                writes.push((link, job.ack, ok));
            }
            n += 1;
            if n < 512 {
                next = rx.try_recv().ok();
            }
        }
        if committed {
            if let Err(e) = conn.execute_batch("COMMIT") {
                eprintln!("wb-relay: storage: commit failed: {e}");
                committed = false;
            }
        }
        if !committed {
            let _ = conn.execute_batch("ROLLBACK");
        }
        // Before the acks and replies: a client told ok and drawing again
        // must see the quota its own stroke reached.
        full.store(near_quota(&conn), Ordering::Release);
        // Every lost room first, so no ack goes out for a room that lost an
        // earlier write in the same batch.
        for (link, _, ok) in &writes {
            if !(committed && *ok) {
                link.lose();
            }
        }
        for (link, ack, _) in writes {
            if let Some(ack) = ack {
                if !link.is_dead() {
                    ack();
                }
            }
        }
        for f in after {
            f(committed);
        }
    }
}

fn load(conn: &Connection, board: i64) -> rusqlite::Result<Loaded> {
    let mut out = Loaded::default();
    let mut q =
        conn.prepare_cached("SELECT n, who_hash, color FROM layers WHERE board = ? ORDER BY n")?;
    let rows = q.query_map(params![board], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    for row in rows {
        out.layers.push(row?);
    }
    let mut q = conn.prepare_cached("SELECT k, v FROM settings WHERE board = ? ORDER BY k")?;
    let rows = q.query_map(params![board], |r| Ok((r.get(0)?, r.get(1)?)))?;
    for row in rows {
        out.settings.push(row?);
    }
    let mut q = conn.prepare_cached(
        "SELECT seq, id, layer, color, width, pts, state, txt, sheet, sh FROM strokes WHERE board = ? ORDER BY seq",
    )?;
    let rows = q.query_map(params![board], |r| {
        Ok(StrokeRow {
            seq: r.get::<_, i64>(0)? as u64,
            id: r.get(1)?,
            layer: r.get(2)?,
            color: r.get(3)?,
            width: r.get(4)?,
            pts: r.get(5)?,
            state: r.get(6)?,
            txt: r.get(7)?,
            sheet: r.get(8)?,
            sh: r.get(9)?,
        })
    })?;
    for row in rows {
        out.strokes.push(row?);
    }
    Ok(out)
}

fn apply(conn: &Connection, cmd: Cmd, after: &mut Vec<After>) -> rusqlite::Result<()> {
    match cmd {
        Cmd::Nop => {}
        Cmd::Many(cmds) => {
            // All or none, even inside the shared transaction.
            conn.execute_batch("SAVEPOINT many")?;
            let r = cmds.into_iter().try_for_each(|c| apply(conn, c, after));
            if r.is_err() {
                let _ = conn.execute_batch("ROLLBACK TO many");
            }
            conn.execute_batch("RELEASE many")?;
            r?;
        }
        Cmd::CreateBoard { edit, view, reply } => {
            let t = now();
            let r = conn
                .prepare_cached(
                    "INSERT INTO boards(edit_hash, view_hash, created, touched) VALUES(?,?,?,?)",
                )?
                .execute(params![edit, view, t, t]);
            let id = r.ok().map(|_| conn.last_insert_rowid());
            after.push(Box::new(move |committed| {
                let _ = reply.send(id.filter(|_| committed));
            }));
        }
        Cmd::Import {
            edit,
            view,
            data,
            reply,
        } => {
            conn.execute_batch("SAVEPOINT import")?;
            let r = (|| -> rusqlite::Result<i64> {
                let t = now();
                conn.prepare_cached(
                    "INSERT INTO boards(edit_hash, view_hash, created, touched) VALUES(?,?,?,?)",
                )?
                .execute(params![edit, view, t, t])?;
                let id = conn.last_insert_rowid();
                fill_board(conn, id, &data)?;
                Ok(id)
            })();
            let id = match r {
                Ok(id) => {
                    conn.execute_batch("RELEASE import")?;
                    Some(id)
                }
                Err(_) => {
                    conn.execute_batch("ROLLBACK TO import; RELEASE import")?;
                    None
                }
            };
            after.push(Box::new(move |committed| {
                let _ = reply.send(id.filter(|_| committed));
            }));
        }
        Cmd::Replace { board, data, reply } => {
            conn.execute_batch("SAVEPOINT replace")?;
            let r = (|| -> rusqlite::Result<()> {
                for table in ["strokes", "layers", "settings"] {
                    conn.execute(
                        &format!("DELETE FROM {table} WHERE board = ?"),
                        params![board],
                    )?;
                }
                fill_board(conn, board, &data)
            })();
            let ok = match r {
                Ok(()) => {
                    conn.execute_batch("RELEASE replace")?;
                    true
                }
                Err(_) => {
                    conn.execute_batch("ROLLBACK TO replace; RELEASE replace")?;
                    false
                }
            };
            after.push(Box::new(move |committed| {
                let _ = reply.send(ok && committed);
            }));
        }
        Cmd::Lookup { hash, reply } => {
            let found: Option<(i64, bool)> = conn
                .prepare_cached(
                    "SELECT id, edit_hash = ?1 FROM boards WHERE edit_hash = ?1 OR view_hash = ?1",
                )?
                .query_row(params![hash], |r| Ok((r.get(0)?, r.get(1)?)))
                .ok();
            if let Some((id, _)) = found {
                conn.prepare_cached("UPDATE boards SET touched = ? WHERE id = ?")?
                    .execute(params![now(), id])?;
            }
            let out = found.map(|(id, edit)| (id, if edit { Role::Edit } else { Role::View }));
            after.push(Box::new(move |_| {
                let _ = reply.send(out);
            }));
        }
        Cmd::Size { board, reply } => {
            // An undone stroke is held as its id alone.
            let r = conn
                .prepare_cached(
                    "SELECT COALESCE(SUM(length(pts) + 2 * COALESCE(length(txt), 0) + COALESCE(length(sh), 0) + 96), 0) \
                     FROM strokes WHERE board = ? AND state != ?",
                )?
                .query_row(params![board, UNDONE], |r| r.get::<_, i64>(0));
            // Told only once the batch is committed: a rollback must not
            // leave the asker with numbers from rows that are gone.
            let out = r.ok().map(|n| n.max(0) as usize);
            after.push(Box::new(move |ok| {
                let _ = reply.send(if ok { out } else { None });
            }));
        }
        Cmd::Load { board, reply } => {
            let r = load(conn, board);
            if let Err(e) = &r {
                eprintln!("wb-relay: storage: board {board} could not be loaded: {e}");
            }
            // As Size: a Load that read rows a failed commit rolls back would
            // build a room the database does not hold.
            let out = r.map_err(|_| ());
            after.push(Box::new(move |ok| {
                let _ = reply.send(if ok { out } else { Err(()) });
            }));
        }
        Cmd::AddLayer {
            board,
            n,
            who,
            color,
        } => {
            // A layer number is reused when an empty layer is reclaimed.
            conn.prepare_cached(
                "INSERT INTO layers(board, n, who_hash, color) VALUES(?,?,?,?) \
                 ON CONFLICT(board, n) DO UPDATE SET who_hash = excluded.who_hash, color = excluded.color",
            )?
                .execute(params![board, n, who, color])?;
            // The first layer's contributor owns the board. One conditional
            // write, so a later layer 1 (an empty layer is reclaimed and its
            // number reused) cannot take a board that already has an owner.
            if n == 1 {
                conn.prepare_cached(
                    "UPDATE boards SET owner_who = ? WHERE id = ? AND owner_who IS NULL",
                )?
                .execute(params![who, board])?;
            }
        }
        Cmd::Setting { board, k, v } => {
            conn.prepare_cached(
                "INSERT INTO settings(board, k, v) VALUES(?,?,?) \
                 ON CONFLICT(board, k) DO UPDATE SET v = excluded.v",
            )?
            .execute(params![board, k, v])?;
        }
        Cmd::Owner { board, reply } => {
            let out = conn
                .prepare_cached("SELECT owner_who FROM boards WHERE id = ?")?
                .query_row(params![board], |r| r.get::<_, Option<Vec<u8>>>(0))
                .ok()
                .flatten()
                .and_then(|v| <[u8; 32]>::try_from(v.as_slice()).ok());
            after.push(Box::new(move |ok| {
                let _ = reply.send(if ok { out } else { None });
            }));
        }
        Cmd::AddStroke {
            board,
            seq,
            id,
            layer,
            color,
            width,
            pts,
            txt,
            sh,
        } => {
            conn.prepare_cached(
                "INSERT INTO strokes(board, seq, id, layer, color, width, pts, txt, sh) VALUES(?,?,?,?,?,?,?,?,?)",
            )?
            .execute(params![board, seq as i64, id, layer, color, width, pts, txt, sh])?;
        }
        Cmd::StrokeState { board, id, state } => {
            if state == UNDONE {
                // An undone stroke is never drawn again: keep the row for its
                // id, drop its points so undo can't be used to fill the disk.
                conn.prepare_cached(
                    "UPDATE strokes SET state = ?, pts = '[]', txt = NULL, sh = NULL WHERE board = ? AND id = ?",
                )?
                .execute(params![state, board, id])?;
            } else {
                conn.prepare_cached("UPDATE strokes SET state = ? WHERE board = ? AND id = ?")?
                    .execute(params![state, board, id])?;
            }
        }
        Cmd::LayerState {
            board,
            layer,
            from,
            to,
        } => {
            conn.prepare_cached(
                "UPDATE strokes SET state = ? WHERE board = ? AND layer = ? AND state = ? AND sheet = 0",
            )?
            .execute(params![to, board, layer, from])?;
        }
        Cmd::SheetMove { board, from, to } => {
            conn.prepare_cached("UPDATE strokes SET sheet = ? WHERE board = ? AND sheet = ?")?
                .execute(params![to, board, from])?;
        }
        Cmd::SheetDrop { board, sheet } => {
            conn.prepare_cached("DELETE FROM strokes WHERE board = ? AND sheet = ?")?
                .execute(params![board, sheet])?;
        }
        Cmd::Sweep {
            cutoff,
            skip,
            reply,
        } => {
            let mut ids: Vec<i64> = Vec::new();
            {
                let mut q = conn.prepare_cached("SELECT id FROM boards WHERE touched < ?")?;
                let rows = q.query_map(params![cutoff], |r| r.get::<_, i64>(0))?;
                for row in rows {
                    let id = row?;
                    if !skip.contains(&id) {
                        ids.push(id);
                    }
                }
            }
            for id in &ids {
                conn.prepare_cached("DELETE FROM strokes WHERE board = ?")?
                    .execute(params![id])?;
                conn.prepare_cached("DELETE FROM layers WHERE board = ?")?
                    .execute(params![id])?;
                conn.prepare_cached("DELETE FROM boards WHERE id = ?")?
                    .execute(params![id])?;
            }
            let n = ids.len();
            after.push(Box::new(move |committed| {
                let _ = reply.send(if committed { n } else { 0 });
            }));
        }
        Cmd::Flush { reply } => {
            after.push(Box::new(move |_| {
                let _ = reply.send(());
            }));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> String {
        // Resolved, as SQLite reports a path: on macOS the temp dir is under /var, a
        // symlink to /private/var, and FAIL_BEGIN is matched against `conn.path()`.
        std::fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("wb-db-{name}-{}.db", std::process::id()))
            .to_string_lossy()
            .into_owned()
    }

    /// A-265: a board read from storage, imported under new keys, loads identical;
    /// a bad stroke (duplicate id) leaves nothing behind.
    #[tokio::test]
    async fn import_makes_a_board_that_loads_identical_and_is_all_or_nothing() {
        let path = temp("import");
        let _ = std::fs::remove_file(&path);
        let db = Db::open_with(&path, 1 << 30).unwrap();
        let row = |seq: u64, id: &str, state: u8, sheet: u32| StrokeRow {
            seq,
            id: id.into(),
            layer: 1,
            color: "#f00".into(),
            width: 2.0,
            pts: if state == UNDONE {
                "[]".into()
            } else {
                "[[0,0],[1,1]]".into()
            },
            txt: None,
            sh: None,
            state,
            sheet,
        };
        let data = || Loaded {
            layers: vec![(1, [5; 32], "#f00".into())],
            strokes: vec![row(1, "a", 0, 0), row(2, "b", UNDONE, 0), row(3, "c", 0, 2)],
            settings: vec![("auto_contrast".into(), "0".into())],
        };
        let id = db.import([1; 32], [2; 32], data()).await.unwrap();
        let back = db.load(id).await.unwrap();
        assert_eq!(crate::store::to_json(&back), crate::store::to_json(&data()));
        assert_eq!(db.lookup([1; 32]).await.map(|x| x.1), Some(Role::Edit));
        assert_eq!(db.owner(id).await, Some([5; 32]));
        let mut bad = data();
        bad.strokes.push(row(4, "a", 0, 0));
        assert!(db.import([3; 32], [4; 32], bad).await.is_none());
        assert!(db.lookup([3; 32]).await.is_none());
        assert!(db.import([5; 32], [6; 32], data()).await.is_some());
        db.flush().await;
        let _ = std::fs::remove_file(&path);
    }

    /// W2: when the transaction cannot begin, nothing is applied (each
    /// statement would autocommit), the room's link is lost, and a Load or
    /// Size asked in the same batch is refused.
    #[tokio::test]
    async fn a_batch_that_cannot_begin_applies_nothing_and_refuses_reads() {
        cannot_begin(temp("nobegin")).await;
        // One test, not two: FAIL_BEGIN is global, so they must not overlap.
        #[cfg(unix)]
        cannot_begin_through_a_symlinked_dir().await;
    }

    /// The same when the db is reached through a symlinked directory (the macOS temp
    /// dir is one): the hook must match the path SQLite reports, not the one asked for.
    #[cfg(unix)]
    async fn cannot_begin_through_a_symlinked_dir() {
        let real = std::fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("wb-real-{}", std::process::id()));
        let link = real.with_file_name(format!("wb-link-{}", std::process::id()));
        std::fs::create_dir_all(&real).unwrap();
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&real, &link).unwrap();
        cannot_begin(link.join("x.db").to_string_lossy().into_owned()).await;
        let _ = std::fs::remove_file(&link);
        let _ = std::fs::remove_dir_all(&real);
    }

    async fn cannot_begin(path: String) {
        let db = Db::open(&path).unwrap();
        let board = db.create_board([1; 32], [2; 32]).await.unwrap();
        let lost = Arc::new(AtomicBool::new(false));
        let flag = lost.clone();
        let link = Link::new(board, move || flag.store(true, Ordering::SeqCst));
        // `conn.path()` is SQLite's resolved name for the file.
        let key = std::fs::canonicalize(&path)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        *FAIL_BEGIN.lock().unwrap() = Some(key);
        db.add_layer(&link, 1, [3; 32], "#000".into());
        let loaded = db.load(board).await;
        let size = db.size(board).await;
        *FAIL_BEGIN.lock().unwrap() = None;
        assert!(
            loaded.is_err(),
            "a Load in a batch that never began must be refused"
        );
        assert!(size.is_none());
        assert!(link.is_dead() && lost.load(Ordering::SeqCst));
        // And the layer was not written behind the failed begin.
        let again = db.load(board).await.unwrap();
        assert!(
            again.layers.is_empty(),
            "nothing may autocommit without a transaction"
        );
        let _ = std::fs::remove_file(&path);
    }

    /// A write that fails takes the room's later writes with it: they are not applied, in the
    /// same batch or a later one, so storage never keeps a write that depended on a lost one.
    #[tokio::test]
    async fn a_failed_write_stops_the_rooms_later_writes() {
        let path = temp("failstop");
        let db = Db::open(&path).unwrap();
        let board = db.create_board([1; 32], [2; 32]).await.unwrap();
        let link = Link::new(board, || {});
        let stroke = |db: &Db, link: &Arc<Link>, seq: u64, id: &str| {
            db.add_stroke(
                link,
                seq,
                id.into(),
                1,
                "#000".into(),
                1.0,
                "[0,0,0.5]".into(),
                None,
                None,
                Box::new(|| {}),
            )
        };
        db.add_layer(&link, 1, [3; 32], "#000".into());
        stroke(&db, &link, 1, "a");
        stroke(&db, &link, 1, "dup"); // same seq: fails
        db.add_layer(&link, 2, [3; 32], "#222".into()); // after the failure
        let _ = db.load(board).await;
        assert!(link.is_dead());
        db.add_layer(&link, 3, [3; 32], "#333".into()); // a later batch, dead room
        let other = Link::new(board, || {});
        db.add_layer(&other, 4, [3; 32], "#444".into()); // another room is not held back
        let loaded2 = db.load(board).await.unwrap();
        let ns: Vec<u32> = loaded2.layers.iter().map(|l| l.0).collect();
        assert!(!ns.contains(&2) && !ns.contains(&3), "layers kept: {ns:?}");
        assert!(ns.contains(&4));
        let _ = std::fs::remove_file(&path);
    }

    /// A shelf move is one write: the move in and the drop of the oldest sheet land together.
    #[tokio::test]
    async fn a_shelf_move_is_one_write() {
        let path = temp("sheets");
        let db = Db::open(&path).unwrap();
        let board = db.create_board([1; 32], [2; 32]).await.unwrap();
        let link = Link::new(board, || {});
        db.add_layer(&link, 1, [3; 32], "#000".into());
        for (seq, id) in [(1u64, "a"), (2, "b")] {
            db.add_stroke(
                &link,
                seq,
                id.into(),
                1,
                "#000".into(),
                1.0,
                "[0,0,0.5]".into(),
                None,
                None,
                Box::new(|| {}),
            );
        }
        db.sheets(&link, vec![db.sheet_move_cmd(&link, 0, 3)]);
        db.sheets(
            &link,
            vec![db.sheet_move_cmd(&link, 3, 4), db.sheet_drop_cmd(&link, 4)],
        );
        let again = db.load(board).await.unwrap();
        assert!(!link.is_dead());
        assert!(
            again.strokes.is_empty(),
            "moved to 4, then dropped, in one write"
        );
        let _ = std::fs::remove_file(&path);
    }

    /// A-248: the first layer's contributor owns the board; nobody can take
    /// it later, even by reusing layer number 1.
    #[tokio::test]
    async fn the_first_layer_makes_its_contributor_the_owner() {
        let path = temp("owner");
        let _ = std::fs::remove_file(&path);
        let db = Db::open(&path).unwrap();
        let board = db.create_board([1; 32], [2; 32]).await.unwrap();
        assert_eq!(db.owner(board).await, None, "no layer, no owner");
        let link = Link::new(board, || {});
        db.add_layer(&link, 2, [8; 32], "#111".into());
        assert_eq!(db.owner(board).await, None, "only layer 1 makes an owner");
        db.add_layer(&link, 1, [3; 32], "#000".into());
        assert_eq!(db.owner(board).await, Some([3; 32]));
        db.add_layer(&link, 1, [4; 32], "#222".into());
        assert_eq!(
            db.owner(board).await,
            Some([3; 32]),
            "a reused layer 1 keeps the owner"
        );
        let other = db.create_board([5; 32], [6; 32]).await.unwrap();
        assert_eq!(db.owner(other).await, None, "owners are per board");
        assert_eq!(db.owner(9999).await, None, "an unknown board has none");
    }

    /// A-248: a database made before owners existed takes the owner from
    /// layer 1; a board with no layer 1 keeps none (fail closed).
    #[tokio::test]
    async fn an_old_database_takes_its_owner_from_layer_one() {
        let path = temp("owner-migrate");
        let _ = std::fs::remove_file(&path);
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch(
                "CREATE TABLE boards(id INTEGER PRIMARY KEY, edit_hash BLOB NOT NULL UNIQUE, \
                   view_hash BLOB NOT NULL UNIQUE, created INTEGER NOT NULL, touched INTEGER NOT NULL); \
                 CREATE TABLE layers(board INTEGER NOT NULL, n INTEGER NOT NULL, who_hash BLOB NOT NULL, \
                   color TEXT NOT NULL, PRIMARY KEY(board, n)) WITHOUT ROWID; \
                 INSERT INTO boards VALUES(1, x'01', x'02', 0, 0), (2, x'03', x'04', 0, 0); \
                 INSERT INTO layers VALUES(1, 1, zeroblob(32), '#000'), (2, 2, zeroblob(32), '#111');",
            )
            .unwrap();
        }
        let db = Db::open(&path).unwrap();
        assert_eq!(db.owner(1).await, Some([0; 32]));
        assert_eq!(db.owner(2).await, None, "no layer 1: nobody owns it");
        drop(db);
        let _ = std::fs::remove_file(&path);
    }
}
