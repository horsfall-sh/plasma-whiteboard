//! A-248 step 2b: who may act as an agent (a Claude) on one board, and how it is let in.
//!
//! One [`Agents`] per board, kept in memory (a restart signs every agent out, on purpose).
//! The flow: the board's admin switches agent access on; an agent asks to join with a label
//! and a secret of its own choosing, and is handed a short code; the admin types that code
//! in the board menu and picks view or edit; from then on the agent proves itself with its
//! secret. The relay never holds a secret in clear: only its SHA-256 is kept, and it is
//! compared in constant time. Everything here is pure logic with the clock passed in, so it
//! is tested without sockets or sleeps.

use crate::db::Role;
use crate::keys;
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

/// Pending requests kept per board; a new one past this evicts the oldest (review finding D).
pub const MAX_PENDING: usize = 8;
/// Pending requests one address may hold at once.
pub const MAX_PENDING_PER_ADDR: usize = 2;
/// Live agent sessions per board.
pub const MAX_SESSIONS: usize = 4;
/// Local mode (A-265): one user's own machine, several bridges at once.
pub const MAX_LOCAL_SESSIONS: usize = 8;
/// How long a code may be approved after it was asked for.
pub const CODE_TTL: Duration = Duration::from_secs(10 * 60);
/// A session with no use for this long ends.
pub const IDLE_TTL: Duration = Duration::from_secs(10 * 60);
/// A session ends this long after approval, used or not.
pub const HARD_TTL: Duration = Duration::from_secs(2 * 60 * 60);
/// Wrong codes the admin may type in one window before approvals are refused for the window.
pub const MAX_WRONG: u32 = 10;
pub const WRONG_WINDOW: Duration = Duration::from_secs(60);
/// A label is shown to the admin, so it is short, text only.
pub const LABEL_MAX: usize = 40;
/// The agent's own secret: long enough to be unguessable, short enough to bound memory.
pub const SECRET_MIN: usize = 32;
pub const SECRET_MAX: usize = 128;
/// Code alphabet without look-alikes (no 0/O, 1/I/L).
const ALPHABET: &[u8] = b"23456789ABCDEFGHJKMNPQRSTUVWXYZ";
const CODE_LEN: usize = 8;

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Refuse {
    /// Agent access is off for this board.
    Off,
    /// The label or secret is not acceptable.
    Bad,
    /// This address already has too many requests waiting.
    Busy,
    /// The code is wrong, expired or already used. One answer for all, so it teaches nothing.
    NoSuchCode,
    /// Too many wrong codes just now.
    Locked,
    /// The board already has as many agents as it allows.
    Full,
}

struct Pending {
    id: u64,
    code_hash: [u8; 32],
    secret_hash: [u8; 32],
    label: String,
    addr: String,
    at: Instant,
}

struct Session {
    role: Role,
    label: String,
    at: Instant,
    last: Instant,
    /// What this agent saw at its last read: item id to a hash of the item (A-248 change feed).
    seen: HashMap<String, u64>,
    /// Whether this session has read at all. Apart from `seen`, because an empty board
    /// leaves `seen` empty and a first read of it must still count as a read.
    read: bool,
}

/// What the admin sees of a waiting request. The code is not here: the admin types it from
/// what their own Claude showed them.
#[derive(Debug, PartialEq, Eq)]
pub struct PendingView {
    pub id: u64,
    pub label: String,
    pub addr_prefix: String,
    pub age_s: u64,
}

#[derive(Default)]
pub struct Agents {
    enabled: bool,
    handle: String,
    next_id: u64,
    pending: VecDeque<Pending>,
    sessions: HashMap<[u8; 32], Session>,
    wrong: u32,
    wrong_since: Option<Instant>,
}

/// Equal in time that does not depend on where the bytes differ.
fn ct_eq(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut d = 0u8;
    for i in 0..32 {
        d |= a[i] ^ b[i];
    }
    d == 0
}

/// A label as shown: printable characters only, trimmed, at most [`LABEL_MAX`] of them.
pub fn clean_label(s: &str) -> Option<String> {
    let t: String = s.trim().chars().filter(|c| !c.is_control()).collect();
    let t = t.trim();
    if t.is_empty() || t.chars().count() > LABEL_MAX {
        return None;
    }
    Some(t.to_string())
}

/// Only the front of an address is shown: enough to tell hosts apart, not to locate one.
fn addr_prefix(addr: &str) -> String {
    if let Some((a, b, _, _)) = four(addr) {
        return format!("{a}.{b}.x.x");
    }
    addr.split(':').take(2).collect::<Vec<_>>().join(":") + ":x"
}

fn four(addr: &str) -> Option<(&str, &str, &str, &str)> {
    let mut p = addr.split('.');
    let r = (p.next()?, p.next()?, p.next()?, p.next()?);
    p.next().is_none().then_some(r)
}

fn new_code() -> String {
    let mut b = [0u8; CODE_LEN];
    getrandom::fill(&mut b).expect("the OS random source failed");
    // 31 symbols: reject the top of the byte range so every symbol is equally likely.
    let lim = 256 - (256 % ALPHABET.len());
    let mut out = String::with_capacity(CODE_LEN);
    for mut x in b {
        while (x as usize) >= lim {
            let mut r = [0u8; 1];
            getrandom::fill(&mut r).expect("the OS random source failed");
            x = r[0];
        }
        out.push(ALPHABET[x as usize % ALPHABET.len()] as char);
    }
    out
}

/// Normalise what an admin typed: case and a space or dash in the middle do not matter.
fn norm_code(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

impl Agents {
    pub fn new() -> Agents {
        Agents::default()
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// Whether `h` is this board's current handle (constant time; false when access is off).
    pub fn is_handle(&self, h: &str) -> bool {
        self.enabled && h.len() <= 64 && ct_eq(&keys::hash(h), &keys::hash(&self.handle))
    }

    pub fn handle(&self) -> &str {
        &self.handle
    }

    /// Switch agent access. Off signs every agent out and forgets every request; on makes a
    /// fresh handle, so an old one found in a chat log is worth nothing.
    pub fn set_enabled(&mut self, on: bool) {
        self.pending.clear();
        self.sessions.clear();
        self.wrong = 0;
        self.wrong_since = None;
        self.enabled = on;
        self.handle = if on {
            let mut b = [0u8; 9];
            getrandom::fill(&mut b).expect("the OS random source failed");
            b.iter().map(|x| format!("{x:02x}")).collect()
        } else {
            String::new()
        };
    }

    fn expire(&mut self, now: Instant) {
        self.pending
            .retain(|p| now.saturating_duration_since(p.at) < CODE_TTL);
        self.sessions.retain(|_, s| {
            now.saturating_duration_since(s.last) < IDLE_TTL
                && now.saturating_duration_since(s.at) < HARD_TTL
        });
    }

    /// An agent asks to join. Returns the code it must show its human.
    pub fn request(
        &mut self,
        now: Instant,
        handle: &str,
        label: &str,
        secret: &str,
        addr: &str,
    ) -> Result<String, Refuse> {
        self.expire(now);
        // The handle is checked even when access is off, in the same way, so a wrong handle
        // and a switched-off board look alike.
        if !self.enabled || !ct_eq(&keys::hash(handle), &keys::hash(&self.handle)) {
            return Err(Refuse::Off);
        }
        let label = clean_label(label).ok_or(Refuse::Bad)?;
        if !(SECRET_MIN..=SECRET_MAX).contains(&secret.len()) || !keys::url_safe(secret) {
            return Err(Refuse::Bad);
        }
        if self.pending.iter().filter(|p| p.addr == addr).count() >= MAX_PENDING_PER_ADDR {
            return Err(Refuse::Busy);
        }
        while self.pending.len() >= MAX_PENDING {
            self.pending.pop_front();
        }
        let code = new_code();
        self.next_id += 1;
        self.pending.push_back(Pending {
            id: self.next_id,
            code_hash: keys::hash(&code),
            secret_hash: keys::hash(secret),
            label,
            addr: addr.to_string(),
            at: now,
        });
        Ok(code)
    }

    /// What the admin's menu lists.
    pub fn list(&mut self, now: Instant) -> Vec<PendingView> {
        self.expire(now);
        self.pending
            .iter()
            .map(|p| PendingView {
                id: p.id,
                label: p.label.clone(),
                addr_prefix: addr_prefix(&p.addr),
                age_s: now.saturating_duration_since(p.at).as_secs(),
            })
            .collect()
    }

    /// The admin typed a code. A right one turns its request into a session.
    pub fn approve(&mut self, now: Instant, code: &str, role: Role) -> Result<(), Refuse> {
        self.expire(now);
        if !self.enabled {
            return Err(Refuse::Off);
        }
        if self
            .wrong_since
            .is_some_and(|t| now.saturating_duration_since(t) >= WRONG_WINDOW)
        {
            self.wrong = 0;
            self.wrong_since = None;
        }
        if self.wrong >= MAX_WRONG {
            return Err(Refuse::Locked);
        }
        let h = keys::hash(&norm_code(code));
        // Look at every entry, so the time taken does not say which one matched.
        let mut hit = None;
        for (i, p) in self.pending.iter().enumerate() {
            if ct_eq(&p.code_hash, &h) {
                hit = Some(i);
            }
        }
        let Some(i) = hit else {
            self.wrong += 1;
            self.wrong_since.get_or_insert(now);
            return Err(Refuse::NoSuchCode);
        };
        if self.sessions.len() >= MAX_SESSIONS {
            return Err(Refuse::Full);
        }
        let p = self.pending.remove(i).expect("index was just found");
        self.sessions.insert(
            p.secret_hash,
            Session {
                role,
                label: p.label,
                at: now,
                last: now,
                seen: HashMap::new(),
                read: false,
            },
        );
        Ok(())
    }

    /// Local mode (A-265): sign an agent in with no code. Only the local-admit route
    /// calls this, after it has checked the per-run key. Turns access on if it is off.
    pub fn admit_direct(
        &mut self,
        now: Instant,
        secret: &str,
        label: &str,
        role: Role,
    ) -> Result<(), Refuse> {
        if secret.len() < SECRET_MIN
            || secret.len() > SECRET_MAX
            || label.is_empty()
            || label.len() > 40
        {
            return Err(Refuse::Bad);
        }
        if !self.enabled {
            self.set_enabled(true);
        }
        self.expire(now);
        let h = keys::hash(secret);
        if !self.sessions.contains_key(&h) && self.sessions.len() >= MAX_LOCAL_SESSIONS {
            return Err(Refuse::Full);
        }
        self.sessions.insert(
            h,
            Session {
                role,
                label: label.to_string(),
                at: now,
                last: now,
                seen: HashMap::new(),
                read: false,
            },
        );
        Ok(())
    }

    /// The admin turns a request down.
    pub fn reject(&mut self, id: u64) -> bool {
        let n = self.pending.len();
        self.pending.retain(|p| p.id != id);
        self.pending.len() != n
    }

    /// An agent presents its secret. Gives its role and label, and counts as use.
    pub fn session(&mut self, now: Instant, secret: &str) -> Option<(Role, String)> {
        self.expire(now);
        if !self.enabled || secret.len() > SECRET_MAX {
            return None;
        }
        let h = keys::hash(secret);
        let mut found = None;
        for (k, s) in self.sessions.iter_mut() {
            if ct_eq(k, &h) {
                found = Some(s);
            }
        }
        let s = found?;
        s.last = now;
        Some((s.role, s.label.clone()))
    }

    /// An agent's read: keep `now_seen` as what it has seen and give back what it had seen
    /// before, and whether it had read before. None when the secret is not a live session.
    pub fn swap_seen(
        &mut self,
        now: Instant,
        secret: &str,
        now_seen: HashMap<String, u64>,
    ) -> Option<(HashMap<String, u64>, bool)> {
        self.expire(now);
        if !self.enabled || secret.len() > SECRET_MAX {
            return None;
        }
        let h = keys::hash(secret);
        let mut found = None;
        for (k, s) in self.sessions.iter_mut() {
            if ct_eq(k, &h) {
                found = Some(s);
            }
        }
        let s = found?;
        s.last = now;
        let was_read = std::mem::replace(&mut s.read, true);
        Some((std::mem::replace(&mut s.seen, now_seen), was_read))
    }

    /// The admin ends every agent session but keeps access on.
    pub fn sign_all_out(&mut self) {
        self.sessions.clear();
    }

    pub fn sessions(&self) -> usize {
        self.sessions.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S1: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa1";
    const S2: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb2";

    fn on() -> (Agents, String, Instant) {
        let mut a = Agents::new();
        a.set_enabled(true);
        let h = a.handle().to_string();
        (a, h, Instant::now())
    }

    #[test]
    fn a_request_is_refused_while_access_is_off_or_the_handle_is_wrong() {
        let mut a = Agents::new();
        let t = Instant::now();
        assert_eq!(
            a.request(t, "x", "Claude", S1, "10.0.0.1"),
            Err(Refuse::Off)
        );
        let (mut a, h, t) = on();
        assert_eq!(
            a.request(t, "nope", "Claude", S1, "10.0.0.1"),
            Err(Refuse::Off)
        );
        assert!(a.request(t, &h, "Claude", S1, "10.0.0.1").is_ok());
    }

    #[test]
    fn a_right_code_makes_a_session_for_the_agents_own_secret_once() {
        let (mut a, h, t) = on();
        let code = a.request(t, &h, "Claude", S1, "10.0.0.1").unwrap();
        assert_eq!(a.session(t, S1), None, "not before approval");
        assert_eq!(a.approve(t, &code.to_lowercase(), Role::Edit), Ok(()));
        assert_eq!(a.session(t, S1), Some((Role::Edit, "Claude".into())));
        assert_eq!(a.session(t, S2), None);
        assert_eq!(
            a.approve(t, &code, Role::Edit),
            Err(Refuse::NoSuchCode),
            "once"
        );
    }

    #[test]
    fn a_wrong_code_gets_the_same_answer_and_too_many_lock_the_window() {
        let (mut a, h, t) = on();
        let code = a.request(t, &h, "Claude", S1, "10.0.0.1").unwrap();
        for _ in 0..MAX_WRONG {
            assert_eq!(
                a.approve(t, "ZZZZZZZZ", Role::View),
                Err(Refuse::NoSuchCode)
            );
        }
        assert_eq!(a.approve(t, &code, Role::View), Err(Refuse::Locked));
        let later = t + WRONG_WINDOW;
        assert_eq!(a.approve(later, &code, Role::View), Ok(()));
    }

    #[test]
    fn pending_requests_are_capped_with_the_oldest_evicted() {
        let (mut a, h, t) = on();
        let mut first = None;
        for i in 0..MAX_PENDING + 3 {
            let secret = format!("{:0>33}", i);
            let c = a
                .request(t, &h, &format!("c{i}"), &secret, &format!("10.0.{i}.1"))
                .unwrap();
            first.get_or_insert(c);
        }
        let l = a.list(t);
        assert_eq!(l.len(), MAX_PENDING);
        assert_eq!(l[0].label, "c3", "the three oldest went");
        assert_eq!(
            a.approve(t, &first.unwrap(), Role::View),
            Err(Refuse::NoSuchCode)
        );
    }

    #[test]
    fn one_address_may_only_hold_a_few_requests() {
        let (mut a, h, t) = on();
        for i in 0..MAX_PENDING_PER_ADDR {
            a.request(t, &h, "c", &format!("{:0>33}", i), "10.0.0.9")
                .unwrap();
        }
        assert_eq!(
            a.request(t, &h, "c", &format!("{:0>33}", 9), "10.0.0.9"),
            Err(Refuse::Busy)
        );
        assert!(a
            .request(t, &h, "c", &format!("{:0>33}", 9), "10.0.0.8")
            .is_ok());
    }

    #[test]
    fn labels_and_secrets_are_checked() {
        let (mut a, h, t) = on();
        for bad in ["", "   ", &"x".repeat(LABEL_MAX + 1)] {
            assert_eq!(a.request(t, &h, bad, S1, "10.0.0.1"), Err(Refuse::Bad));
        }
        assert_eq!(
            a.request(t, &h, "ok", "short", "10.0.0.1"),
            Err(Refuse::Bad)
        );
        assert_eq!(
            a.request(t, &h, "ok", &"a".repeat(SECRET_MAX + 1), "10.0.0.1"),
            Err(Refuse::Bad)
        );
        assert_eq!(
            a.request(t, &h, "ok", &format!("{S1}!"), "10.0.0.1"),
            Err(Refuse::Bad)
        );
        assert_eq!(clean_label("  a\u{7}b \n").as_deref(), Some("ab"));
    }

    // A-269 QA: the docs say 32 to 128 characters; the secret is only hashed, never an id,
    // so the 40-character id cap must not apply to it.
    #[test]
    fn a_secret_of_32_to_128_characters_is_accepted() {
        for n in [32usize, 40, 41, 128] {
            let (mut a, h, t) = on();
            assert!(
                a.request(t, &h, "ok", &"a".repeat(n), "10.0.0.1").is_ok(),
                "{n} chars"
            );
        }
        let (mut a, h, t) = on();
        assert_eq!(
            a.request(t, &h, "ok", &"a".repeat(31), "10.0.0.1"),
            Err(Refuse::Bad)
        );
        assert_eq!(
            a.request(t, &h, "ok", &"a".repeat(129), "10.0.0.1"),
            Err(Refuse::Bad)
        );
    }

    #[test]
    fn codes_and_sessions_expire() {
        let (mut a, h, t) = on();
        let code = a.request(t, &h, "Claude", S1, "10.0.0.1").unwrap();
        assert_eq!(
            a.approve(t + CODE_TTL, &code, Role::View),
            Err(Refuse::NoSuchCode)
        );
        let code = a.request(t, &h, "Claude", S1, "10.0.0.1").unwrap();
        a.approve(t, &code, Role::View).unwrap();
        // use keeps it alive up to the hard limit
        let mut now = t;
        while now + IDLE_TTL / 2 < t + HARD_TTL {
            now += IDLE_TTL / 2;
            assert!(a.session(now, S1).is_some());
        }
        assert!(a.session(t + HARD_TTL, S1).is_none(), "hard limit");
        let code = a.request(t, &h, "Claude", S1, "10.0.0.1").unwrap();
        a.approve(t, &code, Role::View).unwrap();
        assert!(a.session(t + IDLE_TTL, S1).is_none(), "idle limit");
    }

    #[test]
    fn switching_off_signs_everyone_out_and_a_new_handle_is_made_on_again() {
        let (mut a, h, t) = on();
        let code = a.request(t, &h, "Claude", S1, "10.0.0.1").unwrap();
        a.approve(t, &code, Role::Edit).unwrap();
        a.set_enabled(false);
        assert_eq!(a.session(t, S1), None);
        assert_eq!(a.handle(), "");
        a.set_enabled(true);
        assert_ne!(a.handle(), h);
        assert_eq!(a.sessions(), 0);
    }

    #[test]
    fn the_admin_sees_a_trimmed_address_and_can_reject() {
        let (mut a, h, t) = on();
        a.request(t, &h, "Claude", S1, "203.0.113.77").unwrap();
        a.request(t, &h, "Other", S2, "2001:db8:1:2::5").unwrap();
        let l = a.list(t + Duration::from_secs(5));
        assert_eq!(l[0].addr_prefix, "203.0.x.x");
        assert_eq!(l[1].addr_prefix, "2001:db8:x");
        assert_eq!(l[0].age_s, 5);
        assert!(a.reject(l[0].id));
        assert!(!a.reject(l[0].id));
        assert_eq!(a.list(t).len(), 1);
    }

    #[test]
    fn a_first_read_of_an_empty_board_still_counts_as_a_read() {
        let (mut a, h, t) = on();
        let code = a.request(t, &h, "Claude", S1, "10.0.0.1").unwrap();
        a.approve(t, &code, Role::Edit).unwrap();
        let (before, was_read) = a.swap_seen(t, S1, HashMap::new()).unwrap();
        assert!(before.is_empty() && !was_read, "the first read");
        let mut now = HashMap::new();
        now.insert("b1".to_string(), 7u64);
        let (before, was_read) = a.swap_seen(t, S1, now).unwrap();
        assert!(
            before.is_empty() && was_read,
            "the second read follows a read"
        );
        assert_eq!(a.swap_seen(t, S2, HashMap::new()), None);
    }

    #[test]
    fn sessions_are_capped_and_a_full_board_keeps_the_request() {
        let (mut a, h, t) = on();
        let mut codes = vec![];
        for i in 0..MAX_SESSIONS + 1 {
            codes.push(
                a.request(t, &h, "c", &format!("{:0>33}", i), &format!("10.0.{i}.1"))
                    .unwrap(),
            );
        }
        for c in &codes[..MAX_SESSIONS] {
            a.approve(t, c, Role::View).unwrap();
        }
        assert_eq!(
            a.approve(t, &codes[MAX_SESSIONS], Role::View),
            Err(Refuse::Full)
        );
        a.sign_all_out();
        assert_eq!(a.approve(t, &codes[MAX_SESSIONS], Role::View), Ok(()));
    }
}
