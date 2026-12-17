//! The line router (S2-5): the nodes of a smart route from one end to another that keeps off
//! the shapes in between. Page and relay share it, so a line routed over MCP looks the same as
//! one dragged on the board.
//!
//! Elbow and curve lines are orthogonal: each end leaves its shape square to the side it sits
//! on, and the path turns as few times as it can. A lazy line runs the same channel but is
//! drawn as a smooth spline through the nodes. The search is A* over the grid the shapes' padded
//! edges make, with a cost for every turn.

use std::cmp::Ordering;
use std::collections::BinaryHeap;

/// How a line is routed (`rt` on the wire). No `rt` at all is the old behaviour: straight
/// without nodes, or an elbow with rounded corners.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteKind {
    /// Square corners.
    Elbow,
    /// The elbow path with rounded corners.
    Curve,
    /// A smooth spline that flows round the shapes.
    Lazy,
    /// One S-curve from end to end; it has no waypoints and ignores shapes in the way.
    Smooth,
}

impl RouteKind {
    pub fn key(self) -> &'static str {
        match self {
            RouteKind::Elbow => "elbow",
            RouteKind::Curve => "curve",
            RouteKind::Lazy => "lazy",
            RouteKind::Smooth => "smooth",
        }
    }
    pub fn from_key(k: &str) -> Option<RouteKind> {
        Some(match k {
            "elbow" => RouteKind::Elbow,
            "curve" => RouteKind::Curve,
            "lazy" => RouteKind::Lazy,
            "smooth" => RouteKind::Smooth,
            _ => return None,
        })
    }
}

/// How far the line keeps from a shape, board units.
pub const PAD: f64 = 0.03;
/// What a turn costs, in board units of extra length.
const TURN: f64 = 0.03;
/// How far a run keeps from a frame border it would otherwise run along.
pub const KEEP: f64 = 0.012;
/// What running along a frame border costs, per board unit: a wish, not a wall.
const HUG: f64 = 3.0;
/// What running inside a frame the line has no end in costs, per board unit.
const THROUGH: f64 = 8.0;
/// What crossing another line costs, in board units of extra length.
const CROSS: f64 = 0.08;
/// What running on top of another line costs, per board unit.
const OVER: f64 = 2.0;
/// How near a parallel run counts as on top.
const NEAR: f64 = 0.012;

/// What a route would rather keep off, none of it a wall: the borders of `frames`, the inside
/// of the `foreign` frames (the ones it has no end in) and the upright and level `runs` of the
/// lines already drawn.
#[derive(Clone, Copy, Default)]
pub struct Wish<'a> {
    pub frames: &'a [[f64; 4]],
    pub foreign: &'a [[f64; 4]],
    pub runs: &'a [[(f64, f64); 2]],
}

/// The frames an arrow between `a` and `b` has no end in, of those that hold one of `shapes`.
pub fn foreign(
    frames: &[[f64; 4]],
    shapes: &[[f64; 4]],
    a: (f64, f64),
    b: (f64, f64),
) -> Vec<[f64; 4]> {
    let holds = |r: &[f64; 4], p: (f64, f64)| p.0 > r[0] && p.0 < r[2] && p.1 > r[1] && p.1 < r[3];
    frames
        .iter()
        .filter(|f| !holds(f, a) && !holds(f, b))
        .filter(|f| {
            shapes
                .iter()
                .any(|s| holds(f, ((s[0] + s[2]) / 2.0, (s[1] + s[3]) / 2.0)))
        })
        .copied()
        .collect()
}

/// The length of the level or upright segment `p`-`q` that runs within [`KEEP`] of a border of
/// one of `frames`.
fn along(frames: &[[f64; 4]], p: (f64, f64), q: (f64, f64)) -> f64 {
    let mut sum = 0.0;
    for r in frames {
        let (at, lo, hi, edges) = if (p.1 - q.1).abs() < 1e-9 {
            (
                p.1,
                p.0.min(q.0).max(r[0]),
                p.0.max(q.0).min(r[2]),
                [r[1], r[3]],
            )
        } else {
            (
                p.0,
                p.1.min(q.1).max(r[1]),
                p.1.max(q.1).min(r[3]),
                [r[0], r[2]],
            )
        };
        if hi > lo && edges.iter().any(|e| (at - e).abs() < KEEP - 1e-9) {
            sum += hi - lo;
        }
    }
    sum
}

/// The unit direction a line leaves side `side` of a shape in (`tri`: a triangle, whose sides
/// run right edge, base, left edge).
pub fn normal(tri: bool, side: u8) -> (f64, f64) {
    if tri {
        return match side {
            0 => (1.0, 0.0),
            1 => (0.0, 1.0),
            _ => (-1.0, 0.0),
        };
    }
    match side {
        0 => (0.0, -1.0),
        1 => (1.0, 0.0),
        2 => (0.0, 1.0),
        _ => (-1.0, 0.0),
    }
}

/// One end of a route: where it is and which way it leaves (a unit vector pointing away from
/// the shape it is attached to), if it is attached.
#[derive(Clone, Copy, Debug)]
pub struct End {
    pub at: (f64, f64),
    pub out: Option<(f64, f64)>,
}

/// Whether the axis-aligned segment `p`-`q` passes through the inside of `r`.
fn hits(r: &[f64; 4], p: (f64, f64), q: (f64, f64)) -> bool {
    let (x0, x1) = (p.0.min(q.0), p.0.max(q.0));
    let (y0, y1) = (p.1.min(q.1), p.1.max(q.1));
    x1 > r[0] + 1e-9 && x0 < r[2] - 1e-9 && y1 > r[1] + 1e-9 && y0 < r[3] - 1e-9
}

#[derive(PartialEq)]
struct Q(f64, usize, u8);
impl Eq for Q {}
impl PartialOrd for Q {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Q {
    fn cmp(&self, o: &Self) -> Ordering {
        o.0.partial_cmp(&self.0).unwrap_or(Ordering::Equal)
    }
}

fn sorted(mut v: Vec<f64>) -> Vec<f64> {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
    v.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    v
}

fn r4(v: f64) -> f64 {
    (v * 1e4).round() / 1e4
}

/// The nodes between `a` and `b` of an orthogonal route that keeps clear of `obstacles` (board
/// boxes `[x0, y0, x1, y1]`, already the shapes the line must avoid; the two it is attached to
/// are `own`, kept clear of by a smaller margin so the line does not run back through them).
/// Empty when the ends are level and nothing is in the way. Falls back to the plain elbow when
/// no clear path exists.
pub fn orthogonal(
    a: End,
    b: End,
    obstacles: &[[f64; 4]],
    own: &[[f64; 4]],
    pad: f64,
) -> Vec<(f64, f64)> {
    search(a, b, obstacles, own, Wish::default(), pad)
        .unwrap_or_else(|| crate::shape::elbow(&[a.at.0, a.at.1, b.at.0, b.at.1]))
}

/// [`orthogonal`], or `None` when no clear path exists. The straight run out of each end is
/// never shorter than [`PAD`] (an arrowhead needs that much line behind it) when a path with
/// such a run exists; a tighter margin only narrows the room round other shapes.
fn search(
    a: End,
    b: End,
    obstacles: &[[f64; 4]],
    own: &[[f64; 4]],
    wish: Wish,
    pad: f64,
) -> Option<Vec<(f64, f64)>> {
    if pad < PAD {
        if let Some(v) = search_stub(a, b, obstacles, own, wish, (pad, PAD)) {
            return Some(v);
        }
    }
    search_stub(a, b, obstacles, own, wish, (pad, pad))
}

/// The places of `v` (sorted) strictly between `lo` and `hi`.
fn between(v: &[f64], lo: f64, hi: f64) -> std::ops::Range<usize> {
    let from = v.partition_point(|&x| x <= lo);
    from..v.partition_point(|&x| x < hi).max(from)
}

/// The steps of `v` (from place k to k + 1) that reach into `lo`..`hi`.
fn steps(v: &[f64], lo: f64, hi: f64) -> std::ops::Range<usize> {
    let from = v.partition_point(|&x| x <= lo + 1e-9).saturating_sub(1);
    let to = v
        .partition_point(|&x| x < hi - 1e-9)
        .min(v.len().saturating_sub(1));
    from..to.max(from)
}

/// What every step of the search grid costs beyond its length: level steps, then upright.
fn costs(xs: &[f64], ys: &[f64], wish: Wish) -> (Vec<f64>, Vec<f64>) {
    let (nx, ny) = (xs.len(), ys.len());
    let mut level = vec![0.0; nx * ny];
    let mut upright = vec![0.0; nx * ny];
    if !wish.frames.is_empty() {
        for j in 0..ny {
            for i in 0..nx {
                if i + 1 < nx {
                    level[j * nx + i] +=
                        HUG * along(wish.frames, (xs[i], ys[j]), (xs[i + 1], ys[j]));
                }
                if j + 1 < ny {
                    upright[j * nx + i] +=
                        HUG * along(wish.frames, (xs[i], ys[j]), (xs[i], ys[j + 1]));
                }
            }
        }
    }
    let part = |v: &[f64], k: usize, lo: f64, hi: f64| (v[k + 1].min(hi) - v[k].max(lo)).max(0.0);
    for r in wish.foreign {
        for j in between(ys, r[1], r[3]) {
            for i in steps(xs, r[0], r[2]) {
                level[j * nx + i] += THROUGH * part(xs, i, r[0], r[2]);
            }
        }
        for i in between(xs, r[0], r[2]) {
            for j in steps(ys, r[1], r[3]) {
                upright[j * nx + i] += THROUGH * part(ys, j, r[1], r[3]);
            }
        }
    }
    for &[p, q] in wish.runs {
        let flat = (p.1 - q.1).abs() < 1e-6;
        if !flat && (p.0 - q.0).abs() >= 1e-6 {
            continue;
        }
        let (at, lo, hi) = if flat {
            (p.1, p.0.min(q.0), p.0.max(q.0))
        } else {
            (p.0, p.1.min(q.1), p.1.max(q.1))
        };
        let (along_v, across_v) = if flat { (xs, ys) } else { (ys, xs) };
        // on top of it: the parallel steps beside it
        for k in between(across_v, at - NEAR, at + NEAR) {
            for s in steps(along_v, lo, hi) {
                let len = part(along_v, s, lo, hi);
                if flat {
                    level[k * nx + s] += OVER * len;
                } else {
                    upright[s * nx + k] += OVER * len;
                }
            }
        }
        // across it: the one step over each place of the run
        let over = across_v.partition_point(|&x| x < at);
        if over == 0 || over == across_v.len() {
            continue;
        }
        for s in between(along_v, lo, hi) {
            if flat {
                upright[(over - 1) * nx + s] += CROSS;
            } else {
                level[s * nx + over - 1] += CROSS;
            }
        }
    }
    (level, upright)
}

fn search_stub(
    a: End,
    b: End,
    obstacles: &[[f64; 4]],
    own: &[[f64; 4]],
    wish: Wish,
    (pad, stub_len): (f64, f64),
) -> Option<Vec<(f64, f64)>> {
    let stub = |e: &End| match e.out {
        Some((dx, dy)) => (e.at.0 + dx * stub_len, e.at.1 + dy * stub_len),
        None => e.at,
    };
    let (sa, sb) = (stub(&a), stub(&b));
    let grow = |r: &[f64; 4], m: f64| [r[0] - m, r[1] - m, r[2] + m, r[3] + m];
    let mut rects: Vec<[f64; 4]> = obstacles.iter().map(|r| grow(r, pad)).collect();
    rects.extend(own.iter().map(|r| grow(r, pad * 0.5)));
    let mut xs = vec![sa.0, sb.0, (sa.0 + sb.0) / 2.0];
    let mut ys = vec![sa.1, sb.1, (sa.1 + sb.1) / 2.0];
    for r in &rects {
        xs.extend([r[0], r[2]]);
        ys.extend([r[1], r[3]]);
    }
    // a channel on each side of a frame border
    for r in wish.frames {
        for d in [-1.5 * KEEP, 1.5 * KEEP] {
            xs.extend([r[0] + d, r[2] + d]);
            ys.extend([r[1] + d, r[3] + d]);
        }
    }
    let (xs, ys) = (sorted(xs), sorted(ys));
    let (nx, ny) = (xs.len(), ys.len());
    let at = |i: usize, j: usize| (xs[i], ys[j]);
    let idx = |p: (f64, f64)| {
        let i = xs.iter().position(|x| (x - p.0).abs() < 1e-6)?;
        let j = ys.iter().position(|y| (y - p.1).abs() < 1e-6)?;
        Some((i, j))
    };
    let (Some(s), Some(t)) = (idx(sa), idx(sb)) else {
        return None;
    };
    // the places inside a shape and the steps through one, marked once
    let mut taken = vec![false; nx * ny];
    let mut shut_level = vec![false; nx * ny];
    let mut shut_upright = vec![false; nx * ny];
    for r in &rects {
        let (l, t, rr, bt) = (r[0] + 1e-9, r[1] + 1e-9, r[2] - 1e-9, r[3] - 1e-9);
        for j in between(&ys, t, bt) {
            for i in between(&xs, l, rr) {
                taken[j * nx + i] = true;
            }
            for i in steps(&xs, l - 1e-9, rr + 1e-9) {
                shut_level[j * nx + i] |= hits(r, at(i, j), at(i + 1, j));
            }
        }
        for i in between(&xs, l, rr) {
            for j in steps(&ys, t - 1e-9, bt + 1e-9) {
                shut_upright[j * nx + i] |= hits(r, at(i, j), at(i, j + 1));
            }
        }
    }
    let (level, upright) = costs(&xs, &ys, wish);
    let (mx, my) = ((sa.0 + sb.0) / 2.0, (sa.1 + sb.1) / 2.0);
    let span = (sb.0 - sa.0).abs().max((sb.1 - sa.1).abs()).max(1e-6);
    // state: node * 4 + direction (0 up, 1 right, 2 down, 3 left); 4 = none yet
    let dir_of = |o: Option<(f64, f64)>| match o {
        Some((dx, dy)) if dx.abs() >= dy.abs() => Some(if dx > 0.0 { 1u8 } else { 3 }),
        Some((_, dy)) => Some(if dy > 0.0 { 2u8 } else { 0 }),
        None => None,
    };
    let start_dir = dir_of(a.out).unwrap_or(4);
    // the direction the path must arrive in: into the shape b is attached to
    let end_dir = dir_of(b.out.map(|(x, y)| (-x, -y)));
    let nodes = nx * ny;
    let sid = |n: usize, d: u8| n * 5 + d as usize;
    let mut dist = vec![f64::INFINITY; nodes * 5];
    let mut prev: Vec<Option<usize>> = vec![None; nodes * 5];
    let mut heap = BinaryHeap::new();
    let s0 = sid(s.1 * nx + s.0, start_dir);
    dist[s0] = 0.0;
    heap.push(Q(0.0, s0, start_dir));
    let mut goal = None;
    while let Some(Q(c, st, d)) = heap.pop() {
        if c > dist[st] + 1e-12 {
            continue;
        }
        // nothing left in the queue can end cheaper than the end already found
        if goal.is_some_and(|(_, g)| c >= g) {
            break;
        }
        let n = st / 5;
        let (i, j) = (n % nx, n / nx);
        if (i, j) == t {
            let extra = match end_dir {
                Some(e) if e != d && d != 4 => TURN,
                _ => 0.0,
            };
            if goal.is_none_or(|(_, g)| c + extra < g) {
                goal = Some((st, c + extra));
            }
            continue;
        }
        for nd in 0u8..4 {
            let (ni, nj) = match nd {
                0 if j > 0 => (i, j - 1),
                2 if j + 1 < ny => (i, j + 1),
                1 if i + 1 < nx => (i + 1, j),
                3 if i > 0 => (i - 1, j),
                _ => continue,
            };
            // the step is kept under its lower end
            let key = nj.min(j) * nx + ni.min(i);
            let flat = nj == j;
            if taken[nj * nx + ni]
                || (if flat {
                    shut_level[key]
                } else {
                    shut_upright[key]
                })
            {
                continue;
            }
            let (p, q) = (at(i, j), at(ni, nj));
            let len = (q.0 - p.0).abs() + (q.1 - p.1).abs();
            // a little pull towards the middle channel, so a Z turns halfway
            let dev = if nd % 2 == 0 {
                (p.0 - mx).abs()
            } else {
                (p.1 - my).abs()
            };
            let mut step = len * (1.0 + 0.2 * (dev / span).min(1.0));
            step += if flat { level[key] } else { upright[key] };
            if d != 4 && d != nd {
                step += TURN;
            }
            let nn = nj * nx + ni;
            let id = sid(nn, nd);
            if c + step < dist[id] {
                dist[id] = c + step;
                prev[id] = Some(st);
                heap.push(Q(c + step, id, nd));
            }
        }
    }
    let (mut cur, _) = goal?;
    let mut path = vec![];
    loop {
        let n = cur / 5;
        path.push(at(n % nx, n / nx));
        match prev[cur] {
            Some(p) => cur = p,
            None => break,
        }
    }
    path.reverse();
    // the ends, the stubs and the path, with every point on a straight run dropped
    let mut full = vec![a.at];
    if a.out.is_some() {
        full.push(sa);
    }
    full.extend(path);
    if b.out.is_some() {
        full.push(sb);
    }
    full.push(b.at);
    let mut v: Vec<(f64, f64)> = Vec::new();
    for p in full {
        if v.last()
            .is_some_and(|l| (l.0 - p.0).abs() < 1e-9 && (l.1 - p.1).abs() < 1e-9)
        {
            continue;
        }
        v.push(p);
    }
    let mut out: Vec<(f64, f64)> = vec![v[0]];
    for k in 1..v.len() {
        if k + 1 < v.len() {
            let (p, c, n) = (out[out.len() - 1], v[k], v[k + 1]);
            let straight = ((c.0 - p.0).abs() < 1e-9 && (n.0 - c.0).abs() < 1e-9)
                || ((c.1 - p.1).abs() < 1e-9 && (n.1 - c.1).abs() < 1e-9);
            if straight {
                continue;
            }
        }
        out.push(v[k]);
    }
    // only the interior is stored: the ends belong to the line
    Some(
        out[1..out.len().saturating_sub(1)]
            .iter()
            .map(|&(x, y)| (r4(x), r4(y)))
            .collect(),
    )
}

/// The nodes of a route of `kind` from `a` to `b`. `obstacles` are the boxes to keep off and
/// `own` the (up to two) shapes the line is attached to. With `avoid` off only the shapes it is
/// attached to are kept clear of.
pub fn route(
    _kind: RouteKind,
    a: End,
    b: End,
    obstacles: &[[f64; 4]],
    own: &[[f64; 4]],
    avoid: bool,
) -> Vec<(f64, f64)> {
    route_off(_kind, a, b, obstacles, own, avoid, &[])
}

/// [`route`] that also keeps from running along the borders of `frames`.
pub fn route_off(
    _kind: RouteKind,
    a: End,
    b: End,
    obstacles: &[[f64; 4]],
    own: &[[f64; 4]],
    avoid: bool,
    frames: &[[f64; 4]],
) -> Vec<(f64, f64)> {
    let wish = Wish {
        frames,
        ..Wish::default()
    };
    route_wished(a, b, obstacles, own, avoid, wish)
}

/// [`route_off`] with every wish: see [`Wish`].
pub fn route_wished(
    a: End,
    b: End,
    obstacles: &[[f64; 4]],
    own: &[[f64; 4]],
    avoid: bool,
    wish: Wish,
) -> Vec<(f64, f64)> {
    if avoid {
        // Avoidance is a hard constraint: a tighter margin is tried before the line is allowed
        // to pass through a shape, and a path is only taken if it really clears every box.
        for pad in [PAD, PAD * 0.75, PAD * 0.5, PAD * 0.35, PAD * 0.2] {
            if let Some(v) = search(a, b, obstacles, own, wish, pad) {
                if clear_of(a.at, &v, b.at, obstacles) {
                    return v;
                }
            }
        }
    }
    search(a, b, &[], own, wish, PAD)
        .unwrap_or_else(|| crate::shape::elbow(&[a.at.0, a.at.1, b.at.0, b.at.1]))
}

/// Whether the path `a`, `nodes`, `b` keeps out of every box (shrunk a hair, so a run along an
/// edge is not a hit).
pub fn clear_of(a: (f64, f64), nodes: &[(f64, f64)], b: (f64, f64), boxes: &[[f64; 4]]) -> bool {
    let mut p = vec![a];
    p.extend_from_slice(nodes);
    p.push(b);
    let shrunk: Vec<[f64; 4]> = boxes
        .iter()
        .map(|r| [r[0] + 1e-4, r[1] + 1e-4, r[2] - 1e-4, r[3] - 1e-4])
        .collect();
    p.windows(2)
        .all(|w| !shrunk.iter().any(|r| hits_any(r, w[0], w[1])))
}

/// Whether the segment `p`-`q` (any direction) passes through the inside of `r`.
fn hits_any(r: &[f64; 4], p: (f64, f64), q: (f64, f64)) -> bool {
    if (p.0 - q.0).abs() < 1e-9 || (p.1 - q.1).abs() < 1e-9 {
        return hits(r, p, q);
    }
    // a slanted piece: clip the segment to the box (Liang-Barsky)
    let (dx, dy) = (q.0 - p.0, q.1 - p.1);
    let (mut t0, mut t1) = (0.0f64, 1.0f64);
    for (pp, qq) in [
        (-dx, p.0 - r[0]),
        (dx, r[2] - p.0),
        (-dy, p.1 - r[1]),
        (dy, r[3] - p.1),
    ] {
        if pp.abs() < 1e-12 {
            if qq < 0.0 {
                return false;
            }
        } else {
            let u = qq / pp;
            if pp < 0.0 {
                t0 = t0.max(u);
            } else {
                t1 = t1.min(u);
            }
        }
    }
    t1 - t0 > 1e-9
}

/// A smooth curve through `a`, the nodes and `b`, as cubic segments `(c1, c2, end)` from `a`
/// on (a Catmull-Rom spline, tension 0.5).
pub fn spline(a: (f64, f64), nodes: &[(f64, f64)], b: (f64, f64)) -> Vec<[(f64, f64); 3]> {
    let mut p = vec![a];
    p.extend_from_slice(nodes);
    p.push(b);
    let n = p.len();
    let mut out = Vec::new();
    for i in 0..n - 1 {
        let p0 = if i == 0 { p[0] } else { p[i - 1] };
        let (p1, p2) = (p[i], p[i + 1]);
        let p3 = if i + 2 < n { p[i + 2] } else { p[n - 1] };
        let c1 = (p1.0 + (p2.0 - p0.0) / 6.0, p1.1 + (p2.1 - p0.1) / 6.0);
        let c2 = (p2.0 - (p3.0 - p1.0) / 6.0, p2.1 - (p3.1 - p1.1) / 6.0);
        out.push([c1, c2, p2]);
    }
    out
}

/// The one cubic of a `Smooth` line from `a` to `b`: it leaves and arrives along the longer axis.
pub fn s_curve(a: (f64, f64), b: (f64, f64)) -> [(f64, f64); 3] {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    if dy.abs() >= dx.abs() {
        let ym = (a.1 + b.1) / 2.0;
        [(a.0, ym), (b.0, ym), b]
    } else {
        let xm = (a.0 + b.0) / 2.0;
        [(xm, a.1), (xm, b.1), b]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn end(at: (f64, f64), out: (f64, f64)) -> End {
        End { at, out: Some(out) }
    }

    #[test]
    fn a_route_does_not_run_along_a_frame_border() {
        let (a, b) = (end((0.0, 0.0), (1.0, 0.0)), end((0.5, 0.0), (-1.0, 0.0)));
        let frames = [[0.1, -0.2, 0.4, 0.004]];
        let v = route_off(RouteKind::Elbow, a, b, &[], &[], true, &frames);
        let mut p = vec![a.at];
        p.extend(v);
        p.push(b.at);
        assert!(
            p.windows(2).all(|w| along(&frames, w[0], w[1]) == 0.0),
            "{p:?}"
        );
    }

    /// Whether no piece of the path through `a`, `nodes`, `b` enters any box.
    fn clear(a: (f64, f64), nodes: &[(f64, f64)], b: (f64, f64), boxes: &[[f64; 4]]) -> bool {
        let mut p = vec![a];
        p.extend_from_slice(nodes);
        p.push(b);
        p.windows(2)
            .all(|w| !boxes.iter().any(|r| hits(r, w[0], w[1])))
    }

    #[test]
    fn side_normals_point_out_of_the_shape() {
        assert_eq!(normal(false, 0), (0.0, -1.0));
        assert_eq!(normal(false, 3), (-1.0, 0.0));
        assert_eq!(normal(true, 1), (0.0, 1.0));
    }

    #[test]
    fn a_clear_run_from_a_bottom_to_a_top_is_a_z_turning_halfway() {
        let a = end((0.2, 0.2), (0.0, 1.0));
        let b = end((0.5, 0.6), (0.0, -1.0));
        let v = orthogonal(a, b, &[], &[], PAD);
        assert_eq!(v.len(), 2, "{v:?}");
        assert!(
            (v[0].1 - 0.4).abs() < 0.02 && (v[1].1 - 0.4).abs() < 0.02,
            "{v:?}"
        );
        assert_eq!((v[0].0, v[1].0), (0.2, 0.5));
    }

    #[test]
    fn level_ends_with_nothing_between_need_no_nodes() {
        let a = end((0.2, 0.3), (1.0, 0.0));
        let b = end((0.6, 0.3), (-1.0, 0.0));
        assert!(orthogonal(a, b, &[], &[], PAD).is_empty());
    }

    #[test]
    fn a_vertical_stack_routes_round_the_side_and_never_through_a_box() {
        // three boxes, one over the other; from box 3's bottom round the right to box 1's top
        let boxes = [
            [0.4, 0.1, 0.6, 0.2],
            [0.4, 0.3, 0.6, 0.4],
            [0.4, 0.5, 0.6, 0.6],
        ];
        let a = end((0.5, 0.6), (0.0, 1.0));
        let b = end((0.5, 0.1), (0.0, -1.0));
        let v = orthogonal(a, b, &[boxes[1]], &[boxes[0], boxes[2]], PAD);
        assert!(v.len() >= 4, "round the side: {v:?}");
        assert!(
            clear(a.at, &v, b.at, &[grow(&boxes[1], PAD * 0.99)]),
            "{v:?}"
        );
        // every piece is horizontal or vertical
        let mut p = vec![a.at];
        p.extend(v.iter().copied());
        p.push(b.at);
        assert!(p
            .windows(2)
            .all(|w| (w[0].0 - w[1].0).abs() < 1e-9 || (w[0].1 - w[1].1).abs() < 1e-9));
        // it goes right or left of the middle box, not through it
        assert!(
            v.iter()
                .any(|q| q.0 > 0.6 + PAD * 0.9 || q.0 < 0.4 - PAD * 0.9),
            "{v:?}"
        );
    }

    #[test]
    fn the_last_run_into_an_end_is_at_least_a_pad_long_even_with_a_tight_margin() {
        // 1c: the tight margins of a crowded route must not shorten the run an arrowhead sits on
        let a = end((0.2, 0.2), (0.0, 1.0));
        let b = end((0.6, 0.5), (-1.0, 0.0));
        for pad in [PAD, PAD * 0.5, PAD * 0.2] {
            let v = orthogonal(a, b, &[], &[], pad);
            let last = v.last().copied().unwrap_or(a.at);
            let run = (b.at.0 - last.0).abs() + (b.at.1 - last.1).abs();
            assert!(run >= PAD - 1e-6, "pad {pad}: {v:?}");
            let first = v.first().copied().unwrap_or(b.at);
            let run0 = (a.at.0 - first.0).abs() + (a.at.1 - first.1).abs();
            assert!(run0 >= PAD - 1e-6, "pad {pad}: {v:?}");
        }
    }

    fn grow(r: &[f64; 4], m: f64) -> [f64; 4] {
        [r[0] - m, r[1] - m, r[2] + m, r[3] + m]
    }

    #[test]
    fn with_avoid_off_the_line_ignores_boxes_that_are_not_its_own() {
        let mid = [0.4, 0.3, 0.6, 0.4];
        let a = end((0.5, 0.2), (0.0, 1.0));
        let b = end((0.5, 0.6), (0.0, -1.0));
        let off = route(RouteKind::Elbow, a, b, &[mid], &[], false);
        let on = route(RouteKind::Elbow, a, b, &[mid], &[], true);
        assert!(off.is_empty(), "straight down: {off:?}");
        assert!(!on.is_empty() && clear(a.at, &on, b.at, &[mid]), "{on:?}");
    }

    #[test]
    fn avoid_is_a_hard_constraint_even_through_a_gap_narrower_than_the_margin() {
        let a = end((0.1, 0.5), (1.0, 0.0));
        let b = end((0.9, 0.5), (-1.0, 0.0));
        // a wall with a gap only a little wider than the line needs
        let wall = [[0.45, 0.0, 0.55, 0.7], [0.45, 0.73, 0.55, 1.0]];
        for kind in [RouteKind::Elbow, RouteKind::Curve] {
            let v = route(kind, a, b, &wall, &[], true);
            assert!(
                clear_of(a.at, &v, b.at, &wall),
                "{kind:?} through the wall: {v:?}"
            );
        }
        // with avoid off the same line may run straight through
        let v = route(RouteKind::Elbow, a, b, &wall, &[], false);
        assert!(!clear_of(a.at, &v, b.at, &wall));
    }

    #[test]
    fn the_spline_passes_through_every_node() {
        let segs = spline((0.0, 0.0), &[(0.5, 0.0), (0.5, 0.5)], (1.0, 0.5));
        assert_eq!(segs.len(), 3);
        assert_eq!(segs[0][2], (0.5, 0.0));
        assert_eq!(segs[2][2], (1.0, 0.5));
    }

    #[test]
    fn route_kinds_round_trip_their_keys() {
        for k in [
            RouteKind::Elbow,
            RouteKind::Curve,
            RouteKind::Lazy,
            RouteKind::Smooth,
        ] {
            assert_eq!(RouteKind::from_key(k.key()), Some(k));
        }
        assert_eq!(RouteKind::from_key("straight"), None);
    }
}
