//! The pen lag meter (A-185): how long after the pen touches the glass does its ink appear?
//!
//! It is off, and nothing of it shows, unless the page's address carries `?lag=1`. With the flag
//! a small readout sits in a corner of the page and fills in as strokes are drawn. It is there
//! to be read off a real device before the drawing path is tuned, so it only watches: it reads
//! the clock at points every stroke already passes (the pen-down reaching the page, the first
//! ink drawn, the first move, the frames in between) and changes nothing about how a stroke is
//! drawn. The one thing it adds is an animation-frame callback of its own while a measured
//! stroke is on, to time the frames.
//!
//! What it can see: when each event reached the page and, where the browser stamps its events
//! on the page's own clock, how old the event already was by then; when the page drew; and when
//! each frame began. What it cannot see: a delay before the browser stamped the event, and the
//! moment the drawn ink reaches the glass. The frame after the draw is the nearest the page can
//! tell.
//!
//! This is the whole of the meter's bookkeeping, with no browser in it, so the host tests cover
//! it; `web` feeds it the clock readings and shows its text.

use std::collections::VecDeque;

use crate::input::{Kind, Ptr};

/// What the address ends with when the meter is on.
pub const SUFFIX: &str = "?lag=1";

/// The start of a stroke (milliseconds from the pen-down): the toolbar fades during it, so a
/// late frame in it is reported apart from the rest.
pub const EARLY: f64 = 300.0;

/// How many strokes the readout sums up and the copied text lists: the latest ones.
pub const KEEP: usize = 40;

/// How many moves and frames of one stroke are kept for its middle values. A longer stroke
/// still counts every one of them towards its worst.
const SAMPLES: usize = 2000;

/// Whether the address asks for the meter: its query holds exactly `lag=1`, alone or among
/// other parameters. Anything else (`lag`, `lag=0`, `lag=2`, `lagx=1`) leaves it off.
pub fn flag(search: &str) -> bool {
    search
        .strip_prefix('?')
        .unwrap_or(search)
        .split('&')
        .any(|p| p == "lag=1")
}

/// `path` as the address bar should have it: with the flag when the page was opened with it,
/// so a board made or shared while measuring goes on measuring after a reload. Nothing else of
/// the query follows the page.
pub fn keep(path: &str, search: &str) -> String {
    if flag(search) {
        format!("{path}{SUFFIX}")
    } else {
        path.to_string()
    }
}

/// How old an event was when the page read the clock: `now` is the page's clock and `wall` the
/// wall clock at that moment, and `stamp` the event's own time. Current browsers stamp events
/// on the page's clock; old ones used the wall clock, and such a stamp is too large to be
/// anything else. `None` when the stamp is missing or the answer is not believable, which is
/// what a clock the page cannot compare with its own looks like.
pub fn age(now: f64, wall: f64, stamp: f64) -> Option<f64> {
    if stamp.is_nan() || stamp <= 0.0 {
        return None;
    }
    let a = if stamp > 1e11 {
        wall - stamp
    } else {
        now - stamp
    };
    (a.is_finite() && (-5.0..=10_000.0).contains(&a)).then_some(a.max(0.0))
}

/// What the browser offers and the screen is, read once when the meter starts.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Env {
    /// `PointerEvent.getCoalescedEvents` is there: every sample between two frames arrives.
    pub coalesced: bool,
    /// `PointerEvent.getPredictedEvents` is there: the browser can say where the pen is going.
    pub predicted: bool,
    /// Device pixels to a CSS pixel.
    pub dpr: f64,
    /// The window, in CSS pixels.
    pub w: f64,
    pub h: f64,
}

/// A pointerdown that has reached the page and may yet begin a stroke.
#[derive(Clone, Copy, Debug)]
struct Down {
    at: f64,
    age: Option<f64>,
    pointer: i32,
    kind: Kind,
    x: f64,
    y: f64,
    /// The eraser end of a pen (button 5, or bit 32 of `buttons`) rubs out whatever the tool
    /// is, as `input` has it, so the stroke it begins is not ink.
    rubber: bool,
}

/// The first move of a stroke.
#[derive(Clone, Copy, Debug)]
struct First {
    at: f64,
    px: f64,
    n: u32,
    gap: Option<f64>,
}

/// The stroke being measured. Its times count from the pen-down reaching the page.
#[derive(Debug)]
struct Run {
    d: Down,
    handled: Option<f64>,
    ink: Option<f64>,
    next: Option<f64>,
    first: Option<First>,
    line: Option<f64>,
    moves: u32,
    samples: u32,
    last_move: f64,
    ages: Vec<f64>,
    age_worst: Option<f64>,
    last_frame: Option<f64>,
    gaps: Vec<f64>,
    gap_worst: Option<f64>,
    gap_early: Option<f64>,
}

/// One measured stroke. Every time is in milliseconds and counts from the pen-down reaching
/// the page, and `None` is a thing that never happened in the stroke or could not be told.
#[derive(Clone, Debug, PartialEq)]
pub struct Stroke {
    pub kind: Kind,
    /// Where the pen came down (CSS pixels).
    pub x: f64,
    pub y: f64,
    /// How old the pen-down already was when the page got it.
    pub age: Option<f64>,
    /// The page had finished handling the pen-down.
    pub handled: Option<f64>,
    /// The first ink was drawn: the dot under the pen.
    pub ink: f64,
    /// The first frame after that draw.
    pub next: Option<f64>,
    /// The first move reached the page,
    pub move1: Option<f64>,
    /// how far the pen had gone by then (CSS pixels),
    pub px: Option<f64>,
    /// how many samples came with it,
    pub n1: Option<u32>,
    /// and how long after the pen-down the browser stamped it.
    pub gap1: Option<f64>,
    /// The first draw at or after the first move: the line began to follow the pen.
    pub line: Option<f64>,
    pub moves: u32,
    pub samples: u32,
    /// From the first move to the last.
    pub span: f64,
    /// How old the moves were when the page got them: the middle one and the worst.
    pub age_med: Option<f64>,
    pub age_max: Option<f64>,
    /// Frame to frame: the middle gap, the worst, and the worst that ended within [`EARLY`].
    pub frame_med: Option<f64>,
    pub frame_max: Option<f64>,
    pub frame_early: Option<f64>,
    /// The pen lifted.
    pub len: f64,
}

/// The meter. `web` tells it what happens, in the order it happens:
/// [`down`](Meter::down), [`began`](Meter::began) and [`handled`](Meter::handled) within one
/// pointerdown, then [`moved`](Meter::moved), [`inked`](Meter::inked) and
/// [`frame`](Meter::frame) as the stroke goes, and [`ended`](Meter::ended).
#[derive(Debug, Default)]
pub struct Meter {
    env: Env,
    pending: Option<Down>,
    run: Option<Run>,
    ticking: bool,
    kept: VecDeque<Stroke>,
    count: u32,
    skipped: u32,
}

impl Meter {
    pub fn new(env: Env) -> Self {
        Meter {
            env,
            ..Meter::default()
        }
    }

    /// A pointerdown reached the page at `at`, already `age` old.
    pub fn down(&mut self, at: f64, age: Option<f64>, p: &Ptr) {
        let rubber = p.kind == Kind::Pen && (p.button == 5 || p.buttons & 32 != 0);
        self.pending = Some(Down {
            at,
            age,
            pointer: p.id,
            kind: p.kind,
            x: p.x,
            y: p.y,
            rubber,
        });
    }

    /// The page began a freehand stroke while handling that pointerdown. `ink` says the stroke
    /// is the pen tool's and that its first draw is still to be asked for; an eraser's stroke
    /// or a ping is not measured. Returns whether the frames need a callback started: `true`
    /// when a stroke is now being measured and none is running from the stroke before.
    pub fn began(&mut self, ink: bool) -> bool {
        if self.run.take().is_some() {
            self.skipped += 1; // it never ended
        }
        let Some(d) = self.pending.take() else {
            return false;
        };
        if !ink || d.rubber {
            return false;
        }
        self.run = Some(Run {
            d,
            handled: None,
            ink: None,
            next: None,
            first: None,
            line: None,
            moves: 0,
            samples: 0,
            last_move: 0.0,
            ages: vec![],
            age_worst: None,
            last_frame: None,
            gaps: vec![],
            gap_worst: None,
            gap_early: None,
        });
        !std::mem::replace(&mut self.ticking, true)
    }

    /// The page finished handling a pointerdown, whether or not it began a stroke.
    pub fn handled(&mut self, at: f64) {
        if self.pending.take().is_some() {
            return; // it began nothing: a pan, a tap on a shape, a resting hand
        }
        if let Some(r) = self.run.as_mut() {
            r.handled.get_or_insert(at - r.d.at);
        }
    }

    /// A pointermove reached the page at `at`, already `age` old, carrying `samples` samples.
    /// Only the measured stroke's own pointer counts: a hand resting beside the pen does not.
    pub fn moved(&mut self, at: f64, age: Option<f64>, p: &Ptr, samples: usize) {
        let Some(r) = self.run.as_mut() else { return };
        if p.id != r.d.pointer {
            return;
        }
        let n = samples.clamp(1, u32::MAX as usize) as u32;
        if r.first.is_none() {
            // when the browser stamped this move, counted from when it stamped the pen-down
            let gap = age.zip(r.d.age).map(|(a, a0)| (at - a) - (r.d.at - a0));
            r.first = Some(First {
                at: at - r.d.at,
                px: (p.x - r.d.x).hypot(p.y - r.d.y),
                n,
                gap,
            });
        }
        r.moves = r.moves.saturating_add(1);
        r.samples = r.samples.saturating_add(n);
        r.last_move = at;
        if let Some(a) = age {
            if r.ages.len() < SAMPLES {
                r.ages.push(a);
            }
            r.age_worst = Some(r.age_worst.map_or(a, |w| w.max(a)));
        }
    }

    /// The page drew the stroke's new points.
    pub fn inked(&mut self, at: f64) {
        let Some(r) = self.run.as_mut() else { return };
        let t = at - r.d.at;
        r.ink.get_or_insert(t);
        if r.first.is_some() {
            r.line.get_or_insert(t);
        }
    }

    /// An animation frame began. Returns whether to ask for the next one: `false` once no
    /// stroke is being measured, which ends the callbacks until [`began`](Meter::began) asks
    /// again.
    pub fn frame(&mut self, at: f64) -> bool {
        let Some(r) = self.run.as_mut() else {
            self.ticking = false;
            return false;
        };
        if let Some(prev) = r.last_frame {
            let gap = at - prev;
            if r.gaps.len() < SAMPLES {
                r.gaps.push(gap);
            }
            r.gap_worst = Some(r.gap_worst.map_or(gap, |w| w.max(gap)));
            if at - r.d.at <= EARLY {
                r.gap_early = Some(r.gap_early.map_or(gap, |w| w.max(gap)));
            }
        }
        r.last_frame = Some(at);
        if r.ink.is_some() && r.next.is_none() {
            r.next = Some(at - r.d.at);
        }
        true
    }

    /// The stroke ended at `at`: the pen lifted, or a second finger made it a pinch. Returns
    /// whether a stroke was added, so the readout has something new to show. A stroke that
    /// drew no ink (a tap that was over before its first frame) is counted and left out.
    pub fn ended(&mut self, at: f64) -> bool {
        let Some(r) = self.run.take() else {
            return false;
        };
        let Some(ink) = r.ink else {
            self.skipped += 1;
            return false;
        };
        let first_at = r.first.map_or(0.0, |f| r.d.at + f.at);
        self.kept.push_back(Stroke {
            kind: r.d.kind,
            x: r.d.x,
            y: r.d.y,
            age: r.d.age,
            handled: r.handled,
            ink,
            next: r.next,
            move1: r.first.map(|f| f.at),
            px: r.first.map(|f| f.px),
            n1: r.first.map(|f| f.n),
            gap1: r.first.and_then(|f| f.gap),
            line: r.line,
            moves: r.moves,
            samples: r.samples,
            span: if r.moves >= 2 {
                r.last_move - first_at
            } else {
                0.0
            },
            age_med: stat(r.ages.iter().copied()).0,
            age_max: r.age_worst,
            frame_med: stat(r.gaps.iter().copied()).0,
            frame_max: r.gap_worst,
            frame_early: r.gap_early,
            len: at - r.d.at,
        });
        if self.kept.len() > KEEP {
            self.kept.pop_front();
        }
        self.count += 1;
        true
    }

    /// The strokes kept, oldest first.
    pub fn strokes(&self) -> impl Iterator<Item = &Stroke> {
        self.kept.iter()
    }

    /// The strokes the readout sums up: the pen's, once there are any. A finger or a mouse
    /// tried first says nothing about the pen, and is only shown until the pen has drawn.
    fn scope(&self) -> (Vec<&Stroke>, bool) {
        let pen: Vec<&Stroke> = self.kept.iter().filter(|s| s.kind == Kind::Pen).collect();
        if pen.is_empty() {
            (self.kept.iter().collect(), false)
        } else {
            (pen, true)
        }
    }

    fn env_line(&self) -> String {
        let yes = |b: bool| if b { "yes" } else { "no" };
        format!(
            "coalesced {} · predicted {} · dpr {}",
            yes(self.env.coalesced),
            yes(self.env.predicted),
            short(self.env.dpr)
        )
    }

    /// The readout's text: for each step of a stroke, the middle stroke and the worst one.
    ///
    /// The steps count from the pen-down's own time stamp where the browser's stamps can be
    /// compared with the page's clock, so the first row is how late the pen-down reached the
    /// page and the rows after it include that. Where they cannot, the heading says so, and the
    /// steps count from the page getting the pen-down. The rows under the second heading are
    /// not steps: they are how the stroke went on, move by move and frame by frame.
    pub fn screen(&self) -> String {
        let env = self.env_line();
        let (of, pen) = self.scope();
        if of.is_empty() {
            return format!("pen lag · draw a few strokes with the pen\n{env}");
        }
        let stamped = of.iter().all(|s| s.age.is_some());
        let from = |s: &Stroke| if stamped { s.age.unwrap_or(0.0) } else { 0.0 };
        let n = of.len();
        let s = if n == 1 { "" } else { "s" };
        let who = if pen {
            format!("{n} pen stroke{s}")
        } else {
            format!("{n} stroke{s}, none by pen")
        };
        let got = if stamped {
            stat(of.iter().filter_map(|s| s.age))
        } else {
            (None, None)
        };
        let ink = stat(of.iter().map(|s| from(s) + s.ink));
        let next = stat(of.iter().filter_map(|s| s.next.map(|v| from(s) + v)));
        let move1 = stat(of.iter().filter_map(|s| s.move1.map(|v| from(s) + v)));
        let px = stat(of.iter().filter_map(|s| s.px));
        let n1 = stat(of.iter().filter_map(|s| s.n1.map(f64::from)));
        let line = stat(of.iter().filter_map(|s| s.line.map(|v| from(s) + v)));
        let ages = (
            stat(of.iter().filter_map(|s| s.age_med)).0,
            stat(of.iter().filter_map(|s| s.age_max)).1,
        );
        let frames = (
            stat(of.iter().filter_map(|s| s.frame_med)).0,
            stat(of.iter().filter_map(|s| s.frame_max)).1,
        );
        let early = stat(of.iter().filter_map(|s| s.frame_early)).1;
        let rate = stat(
            of.iter()
                .filter(|s| s.moves >= 2 && s.span > 0.0)
                .map(|s| f64::from(s.moves - 1) * 1000.0 / s.span),
        )
        .0;
        let (moves, samples) = of.iter().fold((0u64, 0u64), |a, s| {
            (a.0 + u64::from(s.moves), a.1 + u64::from(s.samples))
        });
        let each = (moves > 0).then(|| samples as f64 / moves as f64);
        [
            format!("pen lag · {who}"),
            format!(
                "ms after {}: median (worst)",
                if stamped {
                    "the touch was stamped"
                } else {
                    "the page got the pen-down"
                }
            ),
            row("page got the pen-down", whole(got.0), got.1),
            row("first ink drawn", whole(ink.0), ink.1),
            row("frame after that", whole(next.0), next.1),
            row("first move arrived", whole(move1.0), move1.1),
            row("  moved by then, px", whole(px.0), px.1),
            row("  samples in it", whole(n1.0), n1.1),
            row("line began to follow", whole(line.0), line.1),
            "ms during the stroke: median (worst)".to_string(),
            row("age of the moves", whole(ages.0), ages.1),
            row("frames apart", tenth(frames.0), frames.1),
            format!(
                "{:<24}{:>5}",
                format!("  worst in first {EARLY} ms"),
                whole(early)
            ),
            format!(
                "moves a second {} · samples a move {}",
                whole(rate),
                tenth(each)
            ),
            env,
        ]
        .join("\n")
    }

    /// The text the Copy button gives: the readout, then every kept stroke on a line of its
    /// own, oldest first, with what the readout sums up and what it leaves out.
    pub fn copy(&self) -> String {
        let mut t = vec![self.screen(), String::new()];
        t.push(
            "each stroke, oldest first: ms from the page getting the pen-down, - where not known"
                .into(),
        );
        t.push("n kind x,y age handled ink next move1 px n1 gap1 line moves samples span ageMed ageMax frMed frMax frEarly len".into());
        let before = self.count as usize - self.kept.len();
        for (i, s) in self.kept.iter().enumerate() {
            let kind = match s.kind {
                Kind::Pen => "pen",
                Kind::Touch => "touch",
                Kind::Mouse => "mouse",
            };
            let n1 = s.n1.map_or("-".to_string(), |n| n.to_string());
            let f = [
                (before + i + 1).to_string(),
                kind.to_string(),
                format!("{},{}", whole(Some(s.x)), whole(Some(s.y))),
                whole(s.age),
                whole(s.handled),
                whole(Some(s.ink)),
                whole(s.next),
                whole(s.move1),
                whole(s.px),
                n1,
                whole(s.gap1),
                whole(s.line),
                s.moves.to_string(),
                s.samples.to_string(),
                whole(Some(s.span)),
                whole(s.age_med),
                whole(s.age_max),
                tenth(s.frame_med),
                whole(s.frame_max),
                whole(s.frame_early),
                whole(Some(s.len)),
            ];
            t.push(f.join(" "));
        }
        t.push(format!(
            "window {}x{} · kept {} of {} · no ink before the pen lifted: {}",
            whole(Some(self.env.w)),
            whole(Some(self.env.h)),
            self.kept.len(),
            self.count,
            self.skipped
        ));
        t.join("\n")
    }
}

/// The middle value and the largest: how a row sums its strokes up.
fn stat(v: impl Iterator<Item = f64>) -> (Option<f64>, Option<f64>) {
    let mut v: Vec<f64> = v.filter(|x| x.is_finite()).collect();
    v.sort_by(f64::total_cmp);
    let n = v.len();
    if n == 0 {
        return (None, None);
    }
    let mid = if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    };
    (Some(mid), Some(v[n - 1]))
}

/// A whole number, or `-` for a thing not known.
fn whole(v: Option<f64>) -> String {
    v.map_or("-".to_string(), |v| format!("{:.0}", v + 0.0))
}

/// To one decimal place, or `-`.
fn tenth(v: Option<f64>) -> String {
    v.map_or("-".to_string(), |v| format!("{:.1}", v + 0.0))
}

/// To three decimal places at most, with no trailing zeros: `2`, `1.5`, `2.625`.
fn short(v: f64) -> String {
    let s = format!("{v:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// One row of the readout: what it is, its middle value, and its worst in brackets.
fn row(label: &str, mid: String, worst: Option<f64>) -> String {
    format!("{label:<24}{mid:>5} ({})", whole(worst))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ptr(id: i32, kind: Kind, x: f64, y: f64) -> Ptr {
        Ptr {
            id,
            kind,
            button: 0,
            buttons: 1,
            pressure: 0.5,
            x,
            y,
            primary: true,
            shift: false,
        }
    }

    fn pen(x: f64, y: f64) -> Ptr {
        ptr(7, Kind::Pen, x, y)
    }

    fn env() -> Env {
        Env {
            coalesced: true,
            predicted: false,
            dpr: 2.0,
            w: 1180.0,
            h: 820.0,
        }
    }

    /// One stroke with every step in it, on a page whose frames are 16 ms apart but for one
    /// late frame early on and a long gap later. The pen comes down at `t0`.
    fn one(m: &mut Meter, t0: f64, p: &Ptr, age: Option<f64>) -> bool {
        let at = |x: f64, y: f64| Ptr {
            x: p.x + x,
            y: p.y + y,
            ..p.clone()
        };
        m.down(t0, age, p);
        let chain = m.began(true);
        m.handled(t0 + 1.0);
        assert!(m.frame(t0 + 10.0));
        m.inked(t0 + 11.0);
        assert!(m.frame(t0 + 26.0));
        m.moved(t0 + 30.0, age.map(|a| a + 1.0), &at(3.0, 4.0), 4);
        assert!(m.frame(t0 + 42.0));
        m.inked(t0 + 44.0);
        m.moved(t0 + 46.0, age.map(|a| a + 3.0), &at(9.0, 9.0), 2);
        assert!(m.frame(t0 + 92.0));
        m.inked(t0 + 93.0);
        assert!(m.frame(t0 + 400.0));
        assert!(m.frame(t0 + 416.0));
        m.moved(t0 + 430.0, age.map(|a| a - 1.0), &at(20.0, 9.0), 1);
        assert!(m.frame(t0 + 432.0));
        m.inked(t0 + 433.0);
        assert!(m.ended(t0 + 500.0));
        chain
    }

    /// The text with every run of spaces made one, so a test reads the words and the numbers.
    fn words(s: &str) -> Vec<String> {
        s.lines()
            .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect()
    }

    #[test]
    fn only_lag_1_turns_the_meter_on() {
        for on in ["?lag=1", "lag=1", "?a=b&lag=1", "?lag=1&x=2", "?x&lag=1&y"] {
            assert!(flag(on), "{on}");
        }
        for off in [
            "",
            "?",
            "?lag",
            "?lag=",
            "?lag=0",
            "?lag=2",
            "?lag=11",
            "?lag=1x",
            "?lag=true",
            "?lagx=1",
            "?xlag=1",
            "?LAG=1",
            "?x=lag=1",
            "?lag%3D1",
            "#lag=1",
        ] {
            assert!(!flag(off), "{off}");
        }
    }

    #[test]
    fn the_flag_follows_the_page_to_a_boards_address_and_nothing_else_does() {
        assert_eq!(keep("/b/abc", "?lag=1"), "/b/abc?lag=1");
        assert_eq!(
            keep("/b/abc", "?x=1&lag=1&y=2"),
            "/b/abc?lag=1",
            "the rest of the query is dropped, as before"
        );
        assert_eq!(keep("/b/abc", ""), "/b/abc");
        assert_eq!(keep("/b/abc", "?lag=0"), "/b/abc");
        assert_eq!(keep("/b/abc", "?x=1"), "/b/abc");
        assert!(
            flag(&keep("/b/abc", "?lag=1")[6..]),
            "what it writes turns the meter on again after a reload"
        );
    }

    #[test]
    fn an_events_age_is_read_off_the_clock_its_stamp_is_on() {
        assert_eq!(
            age(1000.0, 1.8e12, 994.0),
            Some(6.0),
            "stamped on the page's clock"
        );
        assert_eq!(
            age(1000.0, 1.8e12, 1.8e12 - 8.0),
            Some(8.0),
            "an old browser: stamped on the wall clock"
        );
        assert_eq!(
            age(1000.0, 1.8e12, 1000.4),
            Some(0.0),
            "a stamp a hair ahead of a coarse clock is no age at all"
        );
        assert_eq!(age(1000.0, 1.8e12, 0.0), None, "no stamp");
        assert_eq!(age(1000.0, 1.8e12, -3.0), None);
        assert_eq!(age(1000.0, 1.8e12, f64::NAN), None);
        assert_eq!(
            age(1000.0, 1.8e12, 1006.0),
            None,
            "from the future: not the page's clock"
        );
        assert_eq!(
            age(60_000.0, 1.8e12, 100.0),
            None,
            "a minute old: not the page's clock either"
        );
        assert_eq!(age(f64::NAN, 1.8e12, 994.0), None);
    }

    #[test]
    fn a_stroke_is_timed_from_the_pen_down_reaching_the_page() {
        let mut m = Meter::new(env());
        assert!(
            one(&mut m, 1000.0, &pen(100.0, 200.0), Some(6.0)),
            "the first stroke starts the frame callbacks"
        );
        let s = m.strokes().next().unwrap().clone();
        assert_eq!((s.kind, s.x, s.y), (Kind::Pen, 100.0, 200.0));
        assert_eq!(s.age, Some(6.0));
        assert_eq!(s.handled, Some(1.0));
        assert_eq!(s.ink, 11.0, "the first draw");
        assert_eq!(
            s.next,
            Some(26.0),
            "the frame after the first draw, not the one before it"
        );
        assert_eq!(s.move1, Some(30.0));
        assert_eq!(s.px, Some(5.0), "3 across and 4 down");
        assert_eq!(s.n1, Some(4));
        // stamped at 1030 - 7 = 1023; the pen-down at 1000 - 6 = 994
        assert_eq!(s.gap1, Some(29.0));
        assert_eq!(
            s.line,
            Some(44.0),
            "the first draw after the first move, not the dot"
        );
        assert_eq!((s.moves, s.samples), (3, 7));
        assert_eq!(s.span, 400.0, "first move to last");
        assert_eq!(
            (s.age_med, s.age_max),
            (Some(7.0), Some(9.0)),
            "of 7, 9 and 5"
        );
        // gaps: 16, 16, 50, 308, 16, 16
        assert_eq!((s.frame_med, s.frame_max), (Some(16.0), Some(308.0)));
        assert_eq!(
            s.frame_early,
            Some(50.0),
            "the worst in the first 300 ms leaves the later gap out"
        );
        assert_eq!(s.len, 500.0);
    }

    #[test]
    fn the_readout_counts_from_the_touch_when_the_stamps_allow() {
        let mut m = Meter::new(env());
        one(&mut m, 1000.0, &pen(100.0, 200.0), Some(6.0));
        let want = [
            "pen lag · 1 pen stroke",
            "ms after the touch was stamped: median (worst)",
            "page got the pen-down 6 (6)",
            "first ink drawn 17 (17)",
            "frame after that 32 (32)",
            "first move arrived 36 (36)",
            "moved by then, px 5 (5)",
            "samples in it 4 (4)",
            "line began to follow 50 (50)",
            "ms during the stroke: median (worst)",
            "age of the moves 7 (9)",
            "frames apart 16.0 (308)",
            "worst in first 300 ms 50",
            "moves a second 5 · samples a move 2.3",
            "coalesced yes · predicted no · dpr 2",
        ];
        assert_eq!(words(&m.screen()), want);
    }

    #[test]
    fn the_readouts_numbers_line_up_in_a_column() {
        let mut m = Meter::new(env());
        one(&mut m, 1000.0, &pen(100.0, 200.0), Some(6.0));
        let text = m.screen();
        // the two headings' "(worst)" are the brackets that are not a column
        let rows: Vec<&str> = text
            .lines()
            .filter(|l| l.contains(" (") && !l.contains("median"))
            .collect();
        assert_eq!(rows.len(), 9);
        for r in &rows {
            assert_eq!(r.chars().take_while(|c| *c != '(').count(), 30, "{r:?}");
        }
        let early = text.lines().find(|l| l.contains("worst in first")).unwrap();
        assert_eq!(
            early.chars().count(),
            29,
            "its number ends where the others do: {early:?}"
        );
        one(&mut m, 3000.0, &pen(100.0, 200.0), None);
        for t in [text, m.screen()] {
            assert_eq!(t.lines().count(), 15);
            assert!(
                t.lines().all(|l| l.chars().count() <= 50),
                "narrow enough for a corner of the page"
            );
        }
    }

    #[test]
    fn the_middle_and_the_worst_are_taken_across_strokes() {
        let mut m = Meter::new(env());
        one(&mut m, 1000.0, &pen(100.0, 200.0), Some(6.0));
        one(&mut m, 3000.0, &pen(100.0, 200.0), Some(20.0));
        one(&mut m, 5000.0, &pen(100.0, 200.0), Some(8.0));
        let w = words(&m.screen());
        assert_eq!(w[0], "pen lag · 3 pen strokes");
        assert_eq!(
            w[2], "page got the pen-down 8 (20)",
            "the middle of 6, 20 and 8, and the worst"
        );
        assert_eq!(
            w[3], "first ink drawn 19 (31)",
            "each stroke's own age is added to it"
        );
        assert_eq!(
            w[10], "age of the moves 9 (23)",
            "the middle stroke's middle, and the worst move of all"
        );
        let mut m = Meter::new(env());
        one(&mut m, 1000.0, &pen(100.0, 200.0), Some(6.0));
        one(&mut m, 3000.0, &pen(100.0, 200.0), Some(20.0));
        assert_eq!(
            words(&m.screen())[2],
            "page got the pen-down 13 (20)",
            "two strokes: halfway between them"
        );
    }

    #[test]
    fn without_usable_stamps_the_readout_counts_from_the_page_getting_the_pen_down() {
        let mut m = Meter::new(env());
        one(&mut m, 1000.0, &pen(100.0, 200.0), Some(6.0));
        one(&mut m, 3000.0, &pen(100.0, 200.0), None);
        let w = words(&m.screen());
        assert_eq!(w[1], "ms after the page got the pen-down: median (worst)");
        assert_eq!(
            w[2], "page got the pen-down - (-)",
            "one stroke without an age and none is claimed"
        );
        assert_eq!(w[3], "first ink drawn 11 (11)");
        assert_eq!(w[5], "first move arrived 30 (30)");
        let mut m = Meter::new(env());
        one(&mut m, 3000.0, &pen(100.0, 200.0), None);
        let s = m.strokes().next().unwrap();
        assert_eq!(
            (s.age, s.gap1, s.age_med, s.age_max),
            (None, None, None, None)
        );
        assert_eq!(words(&m.screen())[10], "age of the moves - (-)");
    }

    #[test]
    fn before_any_stroke_the_readout_asks_for_some() {
        let m = Meter::new(env());
        assert_eq!(
            m.screen(),
            "pen lag · draw a few strokes with the pen\ncoalesced yes · predicted no · dpr 2"
        );
        let m = Meter::new(Env {
            coalesced: false,
            predicted: true,
            dpr: 2.625,
            w: 400.0,
            h: 800.0,
        });
        assert!(m
            .screen()
            .ends_with("coalesced no · predicted yes · dpr 2.625"));
        assert_eq!(short(1.5), "1.5");
        assert_eq!(short(3.0), "3");
        assert_eq!(short(10.0), "10");
        assert_eq!(short(1.0 / 3.0), "0.333");
    }

    #[test]
    fn a_tap_that_drew_nothing_is_counted_and_left_out() {
        let mut m = Meter::new(env());
        m.down(1000.0, Some(5.0), &pen(10.0, 10.0));
        assert!(m.began(true));
        m.handled(1001.0);
        assert!(!m.ended(1008.0), "nothing new to show");
        assert_eq!(m.strokes().count(), 0);
        assert!(m
            .copy()
            .ends_with("kept 0 of 0 · no ink before the pen lifted: 1"));
        assert!(!m.frame(1010.0), "and the callbacks stop");
    }

    #[test]
    fn an_erasers_stroke_and_a_ping_are_not_measured() {
        let mut m = Meter::new(env());
        m.down(1000.0, Some(5.0), &pen(10.0, 10.0));
        assert!(
            !m.began(false),
            "the eraser tool, a ping, or a draw already asked for"
        );
        m.handled(1001.0);
        m.moved(1005.0, Some(5.0), &pen(20.0, 10.0), 1);
        m.inked(1011.0);
        assert!(!m.frame(1010.0));
        assert!(!m.ended(1100.0));
        assert_eq!(m.strokes().count(), 0);
        assert!(
            m.copy().ends_with("no ink before the pen lifted: 0"),
            "it is not a tap either"
        );
    }

    #[test]
    fn the_eraser_end_of_a_pen_is_not_ink_whatever_the_tool() {
        for (button, buttons) in [(5, 32), (0, 32), (5, 0)] {
            let mut m = Meter::new(env());
            m.down(
                1000.0,
                Some(5.0),
                &Ptr {
                    button,
                    buttons,
                    ..pen(10.0, 10.0)
                },
            );
            assert!(!m.began(true), "button {button}, buttons {buttons}");
            m.handled(1001.0);
            m.inked(1011.0);
            assert!(!m.ended(1100.0));
        }
        // a mouse has no eraser end: its fifth button is only a button
        let mut m = Meter::new(env());
        m.down(
            1000.0,
            Some(5.0),
            &Ptr {
                buttons: 33,
                ..ptr(1, Kind::Mouse, 10.0, 10.0)
            },
        );
        assert!(m.began(true));
    }

    #[test]
    fn a_press_that_begins_no_stroke_leaves_nothing_behind() {
        let mut m = Meter::new(env());
        // a pan, a tap on a shape, a second finger: the page handles it and no stroke begins
        m.down(1000.0, Some(5.0), &pen(10.0, 10.0));
        m.handled(1001.0);
        assert!(
            !m.began(true),
            "a stroke with no pen-down of its own is not measured"
        );
        m.inked(1011.0);
        assert!(!m.ended(1100.0));
        assert_eq!(m.strokes().count(), 0);
    }

    #[test]
    fn a_hand_resting_beside_the_pen_does_not_count() {
        let mut m = Meter::new(env());
        let p = pen(100.0, 200.0);
        m.down(1000.0, Some(6.0), &p);
        assert!(m.began(true));
        m.handled(1001.0);
        // the hand lands and rolls while the pen is at work
        let hand = ptr(9, Kind::Touch, 400.0, 500.0);
        m.down(1004.0, Some(2.0), &hand);
        m.handled(1040.0);
        m.moved(
            1005.0,
            Some(90.0),
            &Ptr {
                x: 460.0,
                ..hand.clone()
            },
            6,
        );
        assert!(m.frame(1010.0));
        m.inked(1011.0);
        m.moved(
            1030.0,
            Some(7.0),
            &Ptr {
                x: 103.0,
                y: 204.0,
                ..p.clone()
            },
            2,
        );
        assert!(m.ended(1100.0));
        let s = m.strokes().next().unwrap();
        assert_eq!(
            s.handled,
            Some(1.0),
            "the pen-down's own handling, not the hand's"
        );
        assert_eq!(
            (s.moves, s.samples, s.move1, s.px),
            (1, 2, Some(30.0), Some(5.0))
        );
        assert_eq!(s.age_max, Some(7.0));
        assert_eq!(s.span, 0.0, "one move spans nothing");
        assert_eq!(
            words(&m.screen())[13],
            "moves a second - · samples a move 2.0"
        );
    }

    #[test]
    fn the_pens_strokes_are_summed_up_apart_from_a_fingers_or_a_mouses() {
        let mut m = Meter::new(env());
        one(
            &mut m,
            1000.0,
            &ptr(1, Kind::Mouse, 100.0, 200.0),
            Some(50.0),
        );
        one(
            &mut m,
            3000.0,
            &ptr(2, Kind::Touch, 100.0, 200.0),
            Some(50.0),
        );
        let w = words(&m.screen());
        assert_eq!(w[0], "pen lag · 2 strokes, none by pen");
        assert_eq!(w[2], "page got the pen-down 50 (50)");
        one(&mut m, 5000.0, &pen(100.0, 200.0), Some(6.0));
        let w = words(&m.screen());
        assert_eq!(w[0], "pen lag · 1 pen stroke");
        assert_eq!(
            w[2], "page got the pen-down 6 (6)",
            "the others no longer count"
        );
        let copy = m.copy();
        let rows: Vec<&str> = copy.lines().filter(|l| l.contains(" 100,200 ")).collect();
        assert_eq!(rows.len(), 3, "the copied text still lists every stroke");
        assert!(
            rows[0].starts_with("1 mouse 100,200 50 ")
                && rows[1].starts_with("2 touch ")
                && rows[2].starts_with("3 pen 100,200 6 ")
        );
    }

    #[test]
    fn the_copied_text_lists_each_stroke_under_the_readout() {
        let mut m = Meter::new(env());
        one(&mut m, 1000.0, &pen(100.4, 199.6), Some(6.0));
        one(&mut m, 3000.0, &pen(300.0, 400.0), None);
        let copy = m.copy();
        assert!(copy.starts_with(&m.screen()), "the readout comes first");
        let l: Vec<&str> = copy.lines().collect();
        let head = l.iter().position(|x| x.starts_with("n kind x,y ")).unwrap();
        assert_eq!(
            l[head - 1],
            "each stroke, oldest first: ms from the page getting the pen-down, - where not known"
        );
        assert_eq!(
            l[head + 1],
            "1 pen 100,200 6 1 11 26 30 5 4 29 44 3 7 400 7 9 16.0 308 50 500"
        );
        assert_eq!(
            l[head + 2],
            "2 pen 300,400 - 1 11 26 30 5 4 - 44 3 7 400 - - 16.0 308 50 500"
        );
        assert_eq!(
            l[head].split(' ').count(),
            l[head + 1].split(' ').count(),
            "a name for every column"
        );
        assert_eq!(
            l[head + 3],
            "window 1180x820 · kept 2 of 2 · no ink before the pen lifted: 0"
        );
        assert_eq!(l.len(), head + 4);
    }

    #[test]
    fn only_the_latest_strokes_are_kept() {
        let mut m = Meter::new(env());
        for i in 0..KEEP + 5 {
            one(
                &mut m,
                1000.0 + 1000.0 * i as f64,
                &pen(i as f64, 0.0),
                Some(6.0),
            );
        }
        assert_eq!(m.strokes().count(), KEEP);
        assert_eq!(
            m.strokes().next().unwrap().x,
            5.0,
            "the oldest five are gone"
        );
        assert_eq!(
            words(&m.screen())[0],
            format!("pen lag · {KEEP} pen strokes")
        );
        let copy = m.copy();
        assert!(
            copy.lines().any(|l| l.starts_with("6 pen 5,0 ")),
            "and the numbering goes on from them"
        );
        assert!(copy
            .lines()
            .any(|l| l.starts_with(&format!("{} pen {},0 ", KEEP + 5, KEEP + 4))));
        assert!(copy.contains(&format!("kept {KEEP} of {}", KEEP + 5)));
    }

    #[test]
    fn the_frame_callbacks_start_once_and_stop_with_the_stroke() {
        let mut m = Meter::new(env());
        assert!(!m.frame(900.0), "nothing to time before a stroke");
        let p = pen(100.0, 200.0);
        m.down(1000.0, Some(6.0), &p);
        assert!(m.began(true), "start them");
        m.handled(1001.0);
        assert!(m.frame(1010.0));
        m.inked(1011.0);
        assert!(m.ended(1020.0));
        // the pen is down again before the next frame: the callbacks are still running
        m.down(1022.0, Some(6.0), &p);
        assert!(!m.began(true), "one chain of callbacks, never two");
        m.handled(1023.0);
        assert!(m.frame(1026.0), "and it carries on into the new stroke");
        m.inked(1027.0);
        assert!(m.frame(1042.0));
        assert!(m.ended(1050.0));
        let s: Vec<&Stroke> = m.strokes().collect();
        assert_eq!(
            (s[1].ink, s[1].next),
            (5.0, Some(20.0)),
            "the new stroke is timed from its own pen-down"
        );
        assert_eq!(
            s[1].frame_med,
            Some(16.0),
            "and its frames from its own first frame"
        );
        assert!(!m.frame(1058.0), "no stroke: stop");
        m.down(2000.0, Some(6.0), &p);
        assert!(m.began(true), "the next stroke starts them again");
    }

    #[test]
    fn a_stroke_that_never_ended_does_not_swallow_the_next() {
        let mut m = Meter::new(env());
        let p = pen(100.0, 200.0);
        m.down(1000.0, Some(6.0), &p);
        assert!(m.began(true));
        m.handled(1001.0);
        m.down(2000.0, Some(6.0), &p);
        m.began(true);
        m.handled(2001.0);
        assert!(m.frame(2010.0));
        m.inked(2011.0);
        assert!(m.ended(2100.0));
        assert_eq!(m.strokes().map(|s| s.ink).collect::<Vec<_>>(), [11.0]);
    }

    #[test]
    fn a_long_stroke_keeps_its_worst_past_what_it_stores() {
        let mut m = Meter::new(env());
        let p = pen(100.0, 200.0);
        m.down(0.0, Some(1.0), &p);
        m.began(true);
        m.handled(1.0);
        m.frame(8.0);
        m.inked(9.0);
        for i in 1..=(SAMPLES + 50) {
            let t = 8.0 + 8.0 * i as f64;
            m.frame(t);
            m.moved(
                t + 1.0,
                Some(2.0),
                &Ptr {
                    x: 100.0 + i as f64,
                    ..p.clone()
                },
                1,
            );
        }
        let t = 8.0 + 8.0 * (SAMPLES + 50) as f64;
        m.frame(t + 90.0);
        m.moved(t + 91.0, Some(70.0), &p, 1);
        assert!(m.ended(t + 100.0));
        let s = m.strokes().next().unwrap();
        assert_eq!(s.moves as usize, SAMPLES + 51);
        assert_eq!((s.frame_med, s.frame_max), (Some(8.0), Some(90.0)));
        assert_eq!((s.age_med, s.age_max), (Some(2.0), Some(70.0)));
        assert_eq!(s.frame_early, Some(8.0));
    }
}
