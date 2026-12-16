//! The boards loaded in memory. Each board has its own load cell, so the
//! registry lock is held only to find the cell, never while a board is read
//! from storage or joined: one slow board does not stall the others.

use crate::db::Db;
use crate::memory::{weight, Memory};
use crate::room::{Joined, NoJoin, Room};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How long a board stays loaded after its last connection leaves, so a
/// reconnect (or a leave and join loop) does not read it again each time.
pub const UNLOAD_GRACE: Duration = Duration::from_secs(15);

/// Boards read from storage at once: each read holds a whole board in
/// memory before the budget can weigh it.
const MAX_LOADING: usize = 2;

/// How long an agent call waits for a board that is being joined or loaded.
const AGENT_WAIT: Duration = Duration::from_millis(500);

#[derive(Default)]
struct Cell {
    room: tokio::sync::Mutex<Option<Arc<Room>>>,
}

/// Why a join was refused.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// The board could not be read from storage.
    Unreadable,
    /// The room said no (it is full).
    Full,
    /// Loading it would go over the shared memory budget.
    Busy,
}

pub struct Rooms {
    map: Mutex<HashMap<i64, Arc<Cell>>>,
    grace: Duration,
    mem: Arc<Memory>,
    loading: tokio::sync::Semaphore,
    /// Local mode: every editor may edit any item (see `Room::set_open_edit`).
    open_edit: std::sync::atomic::AtomicBool,
}

impl Rooms {
    pub fn new(grace: Duration, mem: Memory) -> Arc<Rooms> {
        Arc::new(Rooms {
            map: Mutex::new(HashMap::new()),
            grace,
            mem: Arc::new(mem),
            loading: tokio::sync::Semaphore::new(MAX_LOADING),
            open_edit: std::sync::atomic::AtomicBool::new(false),
        })
    }

    /// Local mode: rooms opened from now on let any editor edit any item.
    pub fn set_open_edit(&self, on: bool) {
        self.open_edit
            .store(on, std::sync::atomic::Ordering::Relaxed);
    }

    /// Unload boards no one is connected to (ones in their grace period),
    /// other than `keep`, until `fits` says yes. Cells being joined or
    /// loaded are skipped, never waited on.
    fn make_room(&self, keep: i64, fits: impl Fn() -> bool) -> bool {
        let cells: Vec<(i64, Arc<Cell>)> = self
            .map
            .lock()
            .unwrap()
            .iter()
            .filter(|(b, _)| **b != keep)
            .map(|(b, c)| (*b, c.clone()))
            .collect();
        for (board, cell) in cells {
            if fits() {
                return true;
            }
            let Ok(mut slot) = cell.room.try_lock() else {
                continue;
            };
            if slot.as_ref().is_some_and(|r| r.conns() == 0) {
                // Dropping the last hold on it gives its memory back.
                *slot = None;
                self.remove(board, &cell);
            }
        }
        fits()
    }

    /// A-270 S1: forget a retired board's room so the next join or agent call loads it afresh
    /// from storage (its agent sessions then fail closed and re-admit). Open connections keep
    /// their own hold on the old room until they drop.
    pub async fn evict(&self, board: i64) {
        let cell = self.map.lock().unwrap().get(&board).cloned();
        if let Some(cell) = cell {
            let mut slot = cell.room.lock().await;
            *slot = None;
            self.remove(board, &cell);
        }
    }

    /// A-270 F3: swap a board's stored content under its cell lock. The live room is retired and
    /// forgotten, queued writes finish, and the content is replaced, all while the cell is held, so
    /// a join or agent call that arrives meanwhile waits and then loads the NEW content.
    pub async fn replace_content(&self, db: &Db, board: i64, data: crate::db::Loaded) -> bool {
        loop {
            let cell = self.map.lock().unwrap().entry(board).or_default().clone();
            let mut slot = cell.room.lock().await;
            // a cell dropped while this waited is not the one a joiner now holds: take the new one
            if !self.is_current(board, &cell) {
                continue;
            }
            if let Some(r) = slot.as_ref() {
                r.retire();
            }
            *slot = None;
            db.flush().await;
            let ok = db.replace(board, data).await;
            self.remove(board, &cell);
            return ok;
        }
    }

    /// The loaded room for which `is` holds. A board being joined or loaded is waited for a
    /// moment (it holds its cell while it reads storage); one that stays busy is skipped, so
    /// the answer is the one a wrong secret gets (fail closed, never a guess).
    async fn find(&self, is: impl Fn(&Room) -> bool) -> Option<Arc<Room>> {
        let cells: Vec<Arc<Cell>> = self.map.lock().unwrap().values().cloned().collect();
        let mut found = None;
        for c in cells {
            let Ok(slot) = tokio::time::timeout(AGENT_WAIT, c.room.lock()).await else {
                continue;
            };
            if let Some(r) = slot.as_ref() {
                if is(r) {
                    found = Some(r.clone());
                }
            }
        }
        found
    }

    /// The loaded room whose agent handle is `h`.
    pub async fn by_handle(&self, h: &str) -> Option<Arc<Room>> {
        self.find(|r| r.agent_handle_is(h)).await
    }

    /// The loaded room that holds a live agent session for `secret`.
    pub async fn by_secret(&self, secret: &str) -> Option<Arc<Room>> {
        self.find(|r| r.agent_has_session(secret)).await
    }

    /// The boards loaded or being loaded.
    pub fn boards(&self) -> Vec<i64> {
        self.map.lock().unwrap().keys().copied().collect()
    }

    fn is_current(&self, board: i64, cell: &Arc<Cell>) -> bool {
        self.map
            .lock()
            .unwrap()
            .get(&board)
            .is_some_and(|c| Arc::ptr_eq(c, cell))
    }

    /// Drop the cell from the registry. Call with its lock held and its slot empty.
    fn remove(&self, board: i64, cell: &Arc<Cell>) {
        let mut map = self.map.lock().unwrap();
        if map.get(&board).is_some_and(|c| Arc::ptr_eq(c, cell)) {
            map.remove(&board);
        }
    }

    /// Find or load the board, then join it with `join`. A lost room (one
    /// whose write failed) is read again rather than joined.
    pub async fn join(
        &self,
        db: &Db,
        board: i64,
        join: impl FnOnce(&Room) -> Result<Joined, NoJoin>,
    ) -> Result<(Arc<Room>, Joined), Refused> {
        loop {
            let cell = self.map.lock().unwrap().entry(board).or_default().clone();
            let mut slot = cell.room.lock().await;
            if !self.is_current(board, &cell) {
                // Unloaded while this one waited: start again with the new cell.
                continue;
            }
            let room = match slot.as_ref().filter(|r| !r.is_dead()) {
                Some(r) => r.clone(),
                None => {
                    // A board that can't be read is refused, never loaded empty.
                    // Weigh it before reading it: a board that can't fit is
                    // refused without the cost of loading it.
                    let est = db.size(board).await.map(weight);
                    let fits = est.is_some_and(|w| {
                        self.mem.fits(w) || self.make_room(board, || self.mem.fits(w))
                    });
                    if !fits {
                        if slot.as_ref().is_none_or(|r| r.conns() == 0) {
                            *slot = None;
                            self.remove(board, &cell);
                        }
                        return Err(if est.is_none() {
                            Refused::Unreadable
                        } else {
                            Refused::Busy
                        });
                    }
                    let Ok(_turn) = self.loading.acquire().await else {
                        return Err(Refused::Busy);
                    };
                    let Ok(loaded) = db.load(board).await else {
                        if slot.as_ref().is_none_or(|r| r.conns() == 0) {
                            *slot = None;
                            self.remove(board, &cell);
                        }
                        return Err(Refused::Unreadable);
                    };
                    let r = Arc::new(Room::new(board, loaded, self.mem.clone()));
                    r.set_open_edit(self.open_edit.load(std::sync::atomic::Ordering::Relaxed));
                    if !r.admit() && !self.make_room(board, || r.admit()) {
                        if slot.as_ref().is_none_or(|r| r.conns() == 0) {
                            *slot = None;
                            self.remove(board, &cell);
                        }
                        return Err(Refused::Busy);
                    }
                    *slot = Some(r.clone());
                    r
                }
            };
            let joined = match join(&room) {
                Ok(j) => j,
                Err(why) => {
                    if room.conns() == 0 {
                        *slot = None;
                        self.remove(board, &cell);
                    }
                    return Err(if why == NoJoin::Busy {
                        Refused::Busy
                    } else {
                        Refused::Full
                    });
                }
            };
            return Ok((room, joined));
        }
    }

    /// A-265: the room for `board`, loaded if it is not, with no connection joined
    /// (local mode keeps it loaded with a long grace; agent sessions live in the room).
    pub async fn load(&self, db: &Db, board: i64) -> Result<Arc<Room>, Refused> {
        loop {
            let cell = self.map.lock().unwrap().entry(board).or_default().clone();
            let mut slot = cell.room.lock().await;
            if !self.is_current(board, &cell) {
                continue;
            }
            if let Some(r) = slot.as_ref().filter(|r| !r.is_dead()) {
                return Ok(r.clone());
            }
            let Some(w) = db.size(board).await.map(weight) else {
                *slot = None;
                self.remove(board, &cell);
                return Err(Refused::Unreadable);
            };
            if !(self.mem.fits(w) || self.make_room(board, || self.mem.fits(w))) {
                *slot = None;
                self.remove(board, &cell);
                return Err(Refused::Busy);
            }
            let Ok(_turn) = self.loading.acquire().await else {
                return Err(Refused::Busy);
            };
            let Ok(loaded) = db.load(board).await else {
                *slot = None;
                self.remove(board, &cell);
                return Err(Refused::Unreadable);
            };
            let r = Arc::new(Room::new(board, loaded, self.mem.clone()));
            r.set_open_edit(self.open_edit.load(std::sync::atomic::Ordering::Relaxed));
            if !r.admit() && !self.make_room(board, || r.admit()) {
                *slot = None;
                self.remove(board, &cell);
                return Err(Refused::Busy);
            }
            *slot = Some(r.clone());
            return Ok(r);
        }
    }

    /// A connection has left `room`. Unload it once it has had no
    /// connection for the grace period.
    pub fn left(self: &Arc<Self>, room: Arc<Room>) {
        if room.conns() > 0 {
            return;
        }
        let rooms = self.clone();
        let board = room.board;
        // Not a strong hold: an idle board unloaded early (to make room for
        // another) must free its memory now, not when this timer ends.
        let room = Arc::downgrade(&room);
        tokio::spawn(async move {
            tokio::time::sleep(rooms.grace).await;
            let Some(cell) = rooms.map.lock().unwrap().get(&board).cloned() else {
                return;
            };
            let mut slot = cell.room.lock().await;
            // Joins happen under this lock, so the count can't change under us.
            if slot
                .as_ref()
                .is_some_and(|r| std::ptr::eq(Arc::as_ptr(r), room.as_ptr()) && r.conns() == 0)
            {
                *slot = None;
                rooms.remove(board, &cell);
            }
        });
    }

    /// Loaded rooms, for tests.
    pub fn loaded(&self) -> usize {
        self.map.lock().unwrap().len()
    }

    /// The shared budget, to charge a connection's catch-up queue to.
    pub fn budget(&self) -> Arc<Memory> {
        self.mem.clone()
    }

    /// The shared budget's bytes and boards held, for tests.
    pub fn memory(&self) -> (usize, usize) {
        self.mem.used()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Role;

    fn temp_db() -> Db {
        let mut r = [0u8; 6];
        getrandom::fill(&mut r).unwrap();
        let hex: String = r.iter().map(|b| format!("{b:02x}")).collect();
        let p = std::env::temp_dir().join(format!("wb-unit-rooms-{hex}.db"));
        Db::open(&p.to_string_lossy()).unwrap()
    }

    #[tokio::test]
    async fn a_board_being_loaded_does_not_hold_up_another() {
        let db = temp_db();
        let a = db.create_board([1; 32], [2; 32]).await.unwrap();
        let b = db.create_board([3; 32], [4; 32]).await.unwrap();
        let rooms = Rooms::new(Duration::from_secs(60), Memory::new(usize::MAX / 2, 100));
        // Stand in for a slow load of board a: hold its cell.
        let cell = rooms.map.lock().unwrap().entry(a).or_default().clone();
        let held = cell.room.lock().await;
        let joined = tokio::time::timeout(
            Duration::from_secs(2),
            rooms.join(&db, b, |r| r.join(1, Role::View, None, None, &db, || true)),
        )
        .await;
        assert!(
            matches!(joined, Ok(Ok(_))),
            "board b joined while board a was loading"
        );
        drop(held);
        assert!(rooms
            .join(&db, a, |r| r.join(2, Role::View, None, None, &db, || true))
            .await
            .is_ok());
        assert_eq!(rooms.loaded(), 2);
    }

    #[tokio::test]
    async fn an_edit_key_holder_turned_viewer_still_gets_the_view_key() {
        use crate::room::MAX_LAYERS;
        let db = temp_db();
        let a = db.create_board([7; 32], [8; 32]).await.unwrap();
        let rooms = Rooms::new(Duration::from_secs(60), Memory::new(usize::MAX / 2, 100));
        let (room, _) = rooms
            .join(&db, a, |r| r.join(0, Role::View, None, None, &db, || true))
            .await
            .unwrap();
        for n in 0..MAX_LAYERS {
            let mut who = [0u8; 32];
            who[..8].copy_from_slice(&(n as u64).to_le_bytes());
            let j = room
                .join(n as u64 + 1, Role::Edit, Some(who), Some("vk"), &db, || {
                    true
                })
                .unwrap();
            room.leave(j.peer);
        }
        // No layer for it (the address may not be given one): it is made a viewer.
        let j = room
            .join(9999, Role::Edit, Some([0xee; 32]), Some("vk"), &db, || {
                false
            })
            .unwrap();
        assert_eq!(j.peer.role, Role::View, "no layer for it");
        let hello: serde_json::Value = serde_json::from_str(j.snapshot[0].as_str()).unwrap();
        assert_eq!(hello["role"], "view");
        assert_eq!(
            hello["view"], "vk",
            "the view link must not fall back to the edit key"
        );
        let note: serde_json::Value = serde_json::from_str(j.snapshot[1].as_str()).unwrap();
        assert_eq!(
            (note["t"].as_str(), note["code"].as_str()),
            (Some("err"), Some("full")),
            "told, not silent"
        );
    }

    #[tokio::test]
    async fn viewers_cannot_take_the_seats_kept_for_contributors() {
        use crate::room::{MAX_ROOM_CONNS, MAX_ROOM_VIEWERS};
        let db = temp_db();
        let a = db.create_board([9; 32], [10; 32]).await.unwrap();
        let rooms = Rooms::new(Duration::from_secs(60), Memory::new(usize::MAX / 2, 100));
        let (room, first) = rooms
            .join(&db, a, |r| r.join(0, Role::View, None, None, &db, || true))
            .await
            .unwrap();
        let mut held = vec![first.peer];
        for n in 1..MAX_ROOM_VIEWERS {
            held.push(
                room.join(n as u64, Role::View, None, None, &db, || true)
                    .unwrap()
                    .peer,
            );
        }
        assert!(
            room.join(500, Role::View, None, None, &db, || true)
                .is_err(),
            "the viewer seats are full"
        );
        for n in 0..MAX_ROOM_CONNS - MAX_ROOM_VIEWERS {
            let who = [n as u8 + 1; 32];
            let j = room
                .join(
                    600 + n as u64,
                    Role::Edit,
                    Some(who),
                    Some("vk"),
                    &db,
                    || true,
                )
                .unwrap();
            assert_eq!(j.peer.role, Role::Edit, "a contributor still gets in");
            held.push(j.peer);
        }
        assert!(
            room.join(700, Role::Edit, Some([0xaa; 32]), Some("vk"), &db, || true)
                .is_err(),
            "the room is full"
        );
        // A viewer leaving frees a viewer seat.
        room.leave(held.remove(0));
        assert!(room.join(800, Role::View, None, None, &db, || true).is_ok());
    }

    #[tokio::test]
    async fn an_empty_layer_no_one_is_on_is_handed_to_a_new_contributor() {
        use crate::limits::{Bucket, Budget};
        use crate::room::MAX_LAYERS;
        let db = temp_db();
        let a = db.create_board([11; 32], [12; 32]).await.unwrap();
        let rooms = Rooms::new(Duration::from_secs(60), Memory::new(usize::MAX / 2, 100));
        let (room, _) = rooms
            .join(&db, a, |r| r.join(0, Role::View, None, None, &db, || true))
            .await
            .unwrap();
        let who = |n: usize| {
            let mut w = [0u8; 32];
            w[..8].copy_from_slice(&(n as u64).to_le_bytes());
            w
        };
        for n in 0..MAX_LAYERS {
            let j = room
                .join(
                    n as u64 + 1,
                    Role::Edit,
                    Some(who(n)),
                    Some("vk"),
                    &db,
                    || true,
                )
                .unwrap();
            if n == 0 {
                // Layer 1 holds a stroke; layer 2 stays on (its tab is open).
                let mut b = Budget::new(
                    Arc::new(std::sync::Mutex::new(Bucket::new(1e9, 1e9))),
                    Arc::new(std::sync::Mutex::new(Bucket::new(1e9, 1e9))),
                );
                let s = r##"{"t":"s","id":"keep","c":"#112233","w":0.004,"pts":[0.1,0.1,0.5]}"##;
                room.handle(j.peer, s, &db, &mut b);
            }
            if n != 1 {
                room.leave(j.peer);
            }
        }
        let j = room
            .join(5000, Role::Edit, Some([0xee; 32]), Some("vk"), &db, || true)
            .unwrap();
        assert_eq!(
            j.peer.role,
            Role::Edit,
            "a full board still takes a new contributor"
        );
        assert_eq!(
            j.peer.layer, 3,
            "not the layer with a stroke, nor the one in use"
        );
        // The returning owner of layer 1 keeps it.
        assert_eq!(
            room.join(5001, Role::Edit, Some(who(0)), Some("vk"), &db, || true)
                .unwrap()
                .peer
                .layer,
            1
        );
        // The reclaimed layer is stored for its new owner.
        db.flush().await;
        assert!(!room.is_dead(), "the layer write did not fail");
        let loaded = db.load(a).await.unwrap();
        assert_eq!(loaded.layers.len(), MAX_LAYERS);
        assert!(loaded
            .layers
            .iter()
            .any(|(n, w, _)| *n == 3 && *w == [0xee; 32]));
    }

    /// Council H4: on 5884277 a slow join kept its own build of a sheet's snapshot alive after
    /// the sheet changed, and the next join built another, none of it charged: slow joins on
    /// a busy board could pin a copy of a 16MB sheet each. Now every build beyond the one the
    /// room's weight counts is charged until its last holder lets go, and a join that would
    /// not fit is refused as busy.
    #[tokio::test]
    async fn every_snapshot_build_a_slow_join_keeps_alive_is_charged() {
        use crate::limits::{Bucket, Budget};
        use crate::room::NoJoin;
        let db = temp_db();
        let a = db.create_board([13; 32], [14; 32]).await.unwrap();
        let rooms = Rooms::new(Duration::from_secs(60), Memory::new(usize::MAX / 2, 100));
        let (room, mut ed) = rooms
            .join(&db, a, |r| {
                r.join(1, Role::Edit, Some([1; 32]), Some("vk"), &db, || true)
            })
            .await
            .unwrap();
        ed.hold = None; // its snapshot is sent, as catch_up does
        ed.live = None;
        let mut b = Budget::new(
            Arc::new(std::sync::Mutex::new(Bucket::new(1e9, 1e9))),
            Arc::new(std::sync::Mutex::new(Bucket::new(1e9, 1e9))),
        );
        let pts: Vec<String> = (0..3000).map(|i| format!("0.{:05},0.25,0.5", i)).collect();
        let draw = |id: &str, b: &mut Budget| {
            let s = format!(
                r##"{{"t":"s","id":"{id}","c":"#112233","w":0.004,"pts":[{}]}}"##,
                pts.join(",")
            );
            room.handle(ed.peer, &s, &db, b);
        };
        let ss = |j: &Joined| -> usize {
            j.snapshot
                .iter()
                .filter(|t| t.starts_with(r#"{"t":"ss""#))
                .map(|t| t.len())
                .sum()
        };
        let used = || rooms.mem.used().0;

        draw("s1", &mut b);
        let base = used();
        let slow1 = room.join(2, Role::View, None, None, &db, || true).unwrap();
        assert!(ss(&slow1) > 10_000);
        assert_eq!(
            used(),
            base,
            "the build the room's weight counts is not charged twice"
        );

        draw("s2", &mut b);
        let base = used();
        let slow2 = room.join(3, Role::View, None, None, &db, || true).unwrap();
        assert_eq!(
            used(),
            base + ss(&slow2),
            "a second build alive at once is charged"
        );

        draw("s3", &mut b);
        let base = used();
        let fill = usize::MAX / 2 - base - 100;
        assert!(rooms.mem.grow(fill));
        let conns = room.conns();
        assert_eq!(
            room.join(4, Role::View, None, None, &db, || true).err(),
            Some(NoJoin::Busy),
            "no room for a third"
        );
        assert_eq!(room.conns(), conns, "a refused join changes nothing");
        rooms.mem.shrink(fill);

        drop(slow1);
        let next = room.join(5, Role::View, None, None, &db, || true).unwrap();
        assert_eq!(
            used(),
            base,
            "the counted build was let go, so the next one takes its place"
        );
        let held = ss(&slow2);
        drop(slow2);
        assert_eq!(
            used(),
            base - held,
            "the last holder of a charged build gives the charge back"
        );
        drop(next);
    }

    /// Council H4 (pass 2, the live part): on 2eaf2c4 every join still built its own copy of
    /// the live strokes, uncharged; 64 live strokes of 20k points are some 33MB a join, and
    /// about 11 slow joins went past the unit's memory limit. Each join's copy is charged now.
    #[tokio::test]
    async fn every_joins_copy_of_the_live_strokes_is_charged() {
        use crate::limits::{Bucket, Budget};
        use crate::room::NoJoin;
        let db = temp_db();
        let a = db.create_board([15; 32], [16; 32]).await.unwrap();
        let rooms = Rooms::new(Duration::from_secs(60), Memory::new(usize::MAX / 2, 100));
        let (room, mut ed) = rooms
            .join(&db, a, |r| {
                r.join(1, Role::Edit, Some([1; 32]), Some("vk"), &db, || true)
            })
            .await
            .unwrap();
        ed.hold = None;
        ed.live = None;
        let mut b = Budget::new(
            Arc::new(std::sync::Mutex::new(Bucket::new(1e9, 1e9))),
            Arc::new(std::sync::Mutex::new(Bucket::new(1e9, 1e9))),
        );
        let pts: Vec<String> = (0..3000).map(|i| format!("0.{:05},0.25,0.5", i)).collect();
        for id in ["l1", "l2", "l3", "l4"] {
            room.handle(
                ed.peer,
                &format!(r##"{{"t":"b","id":"{id}","c":"#112233","w":0.004}}"##),
                &db,
                &mut b,
            );
            room.handle(
                ed.peer,
                &format!(r#"{{"t":"p","id":"{id}","pts":[{}]}}"#, pts.join(",")),
                &db,
                &mut b,
            );
        }
        let live = |j: &Joined| -> usize {
            j.snapshot
                .iter()
                .filter(|t| t.starts_with(r#"{"t":"b""#) || t.starts_with(r#"{"t":"p""#))
                .map(|t| t.len())
                .sum()
        };
        let used = || rooms.mem.used().0;

        let base = used();
        let v1 = room.join(2, Role::View, None, None, &db, || true).unwrap();
        assert!(live(&v1) > 4 * 30_000, "{}", live(&v1));
        assert_eq!(
            used(),
            base + live(&v1),
            "a join's copy of the live strokes is charged"
        );
        let v2 = room.join(3, Role::View, None, None, &db, || true).unwrap();
        assert_eq!(
            used(),
            base + live(&v1) + live(&v2),
            "and every other join's copy too"
        );

        let fill = usize::MAX / 2 - used() - 100;
        assert!(rooms.mem.grow(fill));
        let conns = room.conns();
        assert_eq!(
            room.join(4, Role::View, None, None, &db, || true).err(),
            Some(NoJoin::Busy),
            "no room for a third copy"
        );
        assert_eq!(room.conns(), conns, "a refused join changes nothing");
        rooms.mem.shrink(fill);

        drop(v1);
        drop(v2);
        assert_eq!(
            used(),
            base,
            "a join that has sent its copy gives the charge back"
        );
    }

    /// Council P3-B: on 4229513 the memory budget was one pool, so one address could open
    /// slow joins until every other join was told the relay is busy. Now an address may
    /// hold only its share of the budget in join copies (its first join always fits), so a
    /// second address still joins; and a join refused for the budget spends no layer
    /// token (P3-B2).
    #[tokio::test]
    async fn one_address_at_its_share_of_memory_does_not_keep_another_out() {
        use crate::limits::{Bucket, Budget};
        use crate::memory::Held;
        use crate::room::NoJoin;
        let db = temp_db();
        let a = db.create_board([17; 32], [18; 32]).await.unwrap();
        // The share of one address is a few hundred kB.
        let rooms = Rooms::new(Duration::from_secs(60), Memory::new(8 * 300_000, 100));
        let cap = rooms.mem.addr_cap();
        let (room, mut ed) = rooms
            .join(&db, a, |r| {
                r.join(1, Role::Edit, Some([1; 32]), Some("vk"), &db, || true)
            })
            .await
            .unwrap();
        ed.hold = None;
        ed.live = None;
        let mut b = Budget::new(
            Arc::new(std::sync::Mutex::new(Bucket::new(1e9, 1e9))),
            Arc::new(std::sync::Mutex::new(Bucket::new(1e9, 1e9))),
        );
        let pts: Vec<String> = (0..3000).map(|i| format!("0.{:05},0.25,0.5", i)).collect();
        for id in ["l1", "l2", "l3", "l4"] {
            room.handle(
                ed.peer,
                &format!(r##"{{"t":"b","id":"{id}","c":"#112233","w":0.004}}"##),
                &db,
                &mut b,
            );
            room.handle(
                ed.peer,
                &format!(r#"{{"t":"p","id":"{id}","pts":[{}]}}"#, pts.join(",")),
                &db,
                &mut b,
            );
        }
        let (x, y) = (Held::default(), Held::default());

        let x1 = room
            .join_from(2, Role::View, None, None, &db, Some(&x), || true)
            .unwrap();
        let copy = x.bytes();
        assert!(
            copy > cap / 2 && copy <= cap,
            "one copy fits the share, two do not: {copy} of {cap}"
        );
        let conns = room.conns();
        let asked = std::cell::Cell::new(0);
        let refused = room.join_from(
            3,
            Role::Edit,
            Some([0xee; 32]),
            Some("vk"),
            &db,
            Some(&x),
            || {
                asked.set(asked.get() + 1);
                true
            },
        );
        assert_eq!(
            refused.err(),
            Some(NoJoin::Busy),
            "the address is at its share"
        );
        assert_eq!(
            asked.get(),
            0,
            "a join refused as busy spends no layer token"
        );
        assert_eq!(
            (room.conns(), x.bytes()),
            (conns, copy),
            "a refused join changes nothing"
        );

        let y1 = room.join_from(4, Role::View, None, None, &db, Some(&y), || true);
        assert!(y1.is_ok(), "another address still joins");

        drop(x1);
        assert_eq!(
            x.bytes(),
            0,
            "a join that has sent its copy gives the address its share back"
        );
        assert!(room
            .join_from(5, Role::View, None, None, &db, Some(&x), || true)
            .is_ok());
    }

    #[tokio::test]
    async fn a_join_that_waited_on_an_unloaded_cell_starts_again() {
        let db = temp_db();
        let a = db.create_board([5; 32], [6; 32]).await.unwrap();
        let rooms = Rooms::new(Duration::ZERO, Memory::new(usize::MAX / 2, 100));
        let (room, j) = rooms
            .join(&db, a, |r| r.join(1, Role::View, None, None, &db, || true))
            .await
            .unwrap();
        let old = rooms.map.lock().unwrap().get(&a).cloned().unwrap();
        let mut held = old.room.lock().await;
        // A joiner queues on the cell while the last connection leaves and
        // the board is unloaded (what `left` does after the grace).
        let r2 = rooms.clone();
        let db2 = db.clone();
        let waiter = tokio::spawn(async move {
            r2.join(&db2, a, |r| {
                r.join(2, Role::View, None, None, &db2, || true)
            })
            .await
            .map(|(r, _)| r)
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        room.leave(j.peer);
        *held = None;
        rooms.remove(a, &old);
        drop(held);
        let joined = waiter.await.unwrap().unwrap();
        let now = rooms.map.lock().unwrap().get(&a).cloned().unwrap();
        let in_registry = now.room.lock().await.clone().unwrap();
        assert!(
            Arc::ptr_eq(&joined, &in_registry),
            "the waiter joined the room the registry holds"
        );
        assert!(!Arc::ptr_eq(&joined, &room), "not the unloaded one");
        assert!(!Arc::ptr_eq(&now, &old));
        assert_eq!(joined.conns(), 1);
    }

    /// Council H2: a live stroke's points (up to 60,000 f32 each, 64 a room) were held
    /// uncharged, so live drawing could grow the process past the budget. Now they are
    /// charged to the memory budget and to the drawing address, and given back when the
    /// stroke ends, is undone, or its connection leaves.
    #[tokio::test]
    async fn live_stroke_points_are_charged_and_given_back() {
        use crate::limits::{Bucket, Budget};
        use crate::memory::Held;
        let db = temp_db();
        let a = db.create_board([21; 32], [22; 32]).await.unwrap();
        let rooms = Rooms::new(Duration::from_secs(60), Memory::new(usize::MAX / 2, 100));
        let held = Held::default();
        let h = held.clone();
        let (room, mut ed) = rooms
            .join(&db, a, |r| {
                r.join_from(
                    1,
                    Role::Edit,
                    Some([1; 32]),
                    Some("vk"),
                    &db,
                    Some(&h),
                    || true,
                )
            })
            .await
            .unwrap();
        ed.hold = None;
        ed.live = None;
        let mut b = Budget::new(
            Arc::new(std::sync::Mutex::new(Bucket::new(1e9, 1e9))),
            Arc::new(std::sync::Mutex::new(Bucket::new(1e9, 1e9))),
        );
        let used = || rooms.mem.used().0;
        let base = used();
        let send = |s: &str, b: &mut Budget| room.handle(ed.peer, s, &db, b);
        let pts = "0.1,0.2,0.5,0.3,0.4,0.5"; // two points: 6 f32 = 24 bytes
        send(r##"{"t":"b","id":"L1","c":"#112233","w":0.004}"##, &mut b);
        send(&format!(r#"{{"t":"p","id":"L1","pts":[{pts}]}}"#), &mut b);
        send(&format!(r#"{{"t":"p","id":"L1","pts":[{pts}]}}"#), &mut b);
        assert_eq!(used(), base + 48, "live points are charged to the budget");
        assert_eq!(held.bytes(), 48, "and to the address drawing them");
        // Ending the stroke gives the live charge back (the stroke is then stored and weighed).
        send(r##"{"t":"e","id":"L1"}"##, &mut b);
        assert_eq!(held.bytes(), 0, "End credits the address");
        // Undo of a live stroke credits.
        send(r##"{"t":"b","id":"L2","c":"#112233","w":0.004}"##, &mut b);
        send(&format!(r#"{{"t":"p","id":"L2","pts":[{pts}]}}"#), &mut b);
        assert_eq!(held.bytes(), 24);
        send(r#"{"t":"u","id":"L2"}"#, &mut b);
        assert_eq!(held.bytes(), 0, "Undo credits the address");
        // Leaving with a stroke in hand credits too.
        send(r##"{"t":"b","id":"L3","c":"#112233","w":0.004}"##, &mut b);
        send(&format!(r#"{{"t":"p","id":"L3","pts":[{pts}]}}"#), &mut b);
        assert_eq!(held.bytes(), 24);
        let before = used();
        room.leave(ed.peer);
        assert_eq!(held.bytes(), 0, "leave credits the address");
        assert_eq!(used(), before - 24, "and the budget");
    }

    /// Council H2: with no room in the budget, a live stroke's points are refused, not held.
    #[tokio::test]
    async fn live_points_beyond_the_budget_are_refused() {
        use crate::limits::{Bucket, Budget};
        let db = temp_db();
        let a = db.create_board([23; 32], [24; 32]).await.unwrap();
        // Room for the board itself and 30 bytes of live points, no more.
        let cap = crate::memory::weight(0) + 30;
        let rooms = Rooms::new(Duration::from_secs(60), Memory::new(cap, 100));
        let (room, mut ed) = rooms
            .join(&db, a, |r| {
                r.join(1, Role::Edit, Some([1; 32]), Some("vk"), &db, || true)
            })
            .await
            .unwrap();
        ed.hold = None;
        ed.live = None;
        let mut b = Budget::new(
            Arc::new(std::sync::Mutex::new(Bucket::new(1e9, 1e9))),
            Arc::new(std::sync::Mutex::new(Bucket::new(1e9, 1e9))),
        );
        let pts = "0.1,0.2,0.5,0.3,0.4,0.5"; // 24 bytes
        room.handle(
            ed.peer,
            r##"{"t":"b","id":"M1","c":"#112233","w":0.004}"##,
            &db,
            &mut b,
        );
        room.handle(
            ed.peer,
            &format!(r#"{{"t":"p","id":"M1","pts":[{pts}]}}"#),
            &db,
            &mut b,
        );
        let one = rooms.mem.used().0;
        room.handle(
            ed.peer,
            &format!(r#"{{"t":"p","id":"M1","pts":[{pts}]}}"#),
            &db,
            &mut b,
        );
        assert_eq!(
            rooms.mem.used().0,
            one,
            "the second batch did not fit and was dropped"
        );
        assert!(one <= cap);
    }
}
