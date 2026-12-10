//! A-247: alignment guides. While a box is drawn, moved or resized, its edges and centre snap to
//! those of the other boxes, a moved rectangle snaps to the gap two other boxes already have
//! between them (or to the middle of the gap between its two neighbours), and a drawn or resized
//! box snaps to another box's width or height. Pure geometry in board units, rectangles as
//! `[x0, y0, x1, y1]`; the page only draws what comes back.

/// One guide line to draw, board units. `gap`: it marks an equal gap or size, not an alignment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Guide {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
    pub gap: bool,
}

/// Two numbers closer than this count as equal when a guide is drawn.
const EPS: f64 = 1e-6;

fn flip(r: [f64; 4]) -> [f64; 4] {
    [r[1], r[0], r[3], r[2]]
}

fn flip_guide(g: Guide) -> Guide {
    Guide {
        x0: g.y0,
        y0: g.x0,
        x1: g.y1,
        y1: g.x1,
        gap: g.gap,
    }
}

fn overlap(a: &[f64; 4], b: &[f64; 4]) -> bool {
    a[1] < b[3] && b[1] < a[3]
}

/// The smallest move in `c` that is within `tol`, else none.
fn pick(c: &[f64], tol: f64) -> f64 {
    c.iter()
        .copied()
        .filter(|d| d.abs() <= tol)
        .min_by(|a, b| a.abs().total_cmp(&b.abs()))
        .unwrap_or(0.0)
}

/// The gaps (left to right, where the two overlap vertically) between pairs of `others`.
fn gaps(others: &[[f64; 4]]) -> Vec<(usize, usize, f64)> {
    let mut v = vec![];
    for (i, a) in others.iter().enumerate() {
        for (j, b) in others.iter().enumerate() {
            if i != j && a[2] <= b[0] && overlap(a, b) {
                v.push((i, j, b[0] - a[2]));
            }
        }
    }
    v
}

/// Moves along x of `m` that would line it up or equalise a gap.
fn x_moves(m: [f64; 4], others: &[[f64; 4]]) -> Vec<f64> {
    let mut c = vec![];
    let mine = [m[0], (m[0] + m[2]) / 2.0, m[2]];
    for o in others {
        for t in [o[0], (o[0] + o[2]) / 2.0, o[2]] {
            c.extend(mine.iter().map(|v| t - v));
        }
    }
    let g = gaps(others);
    for (_, _, gap) in &g {
        for o in others.iter().filter(|o| overlap(&m, o)) {
            c.push(o[2] + gap - m[0]);
            c.push(o[0] - gap - m[2]);
        }
    }
    // in the middle of the gap between a box on the left and one on the right
    for l in others.iter().filter(|o| o[2] <= m[0] && overlap(&m, o)) {
        for r in others.iter().filter(|o| o[0] >= m[2] && overlap(&m, o)) {
            c.push(((l[2] + r[0]) - (m[0] + m[2])) / 2.0);
        }
    }
    c
}

/// The guides for `m` where it sits, in the x orientation: vertical lines at shared x values,
/// and horizontal segments across equal gaps.
fn x_guides(m: [f64; 4], others: &[[f64; 4]]) -> Vec<Guide> {
    let mut out = vec![];
    let mine = [m[0], (m[0] + m[2]) / 2.0, m[2]];
    for o in others {
        for t in [o[0], (o[0] + o[2]) / 2.0, o[2]] {
            if mine.iter().any(|v| (v - t).abs() < EPS) {
                out.push(Guide {
                    x0: t,
                    y0: m[1].min(o[1]),
                    x1: t,
                    y1: m[3].max(o[3]),
                    gap: false,
                });
            }
        }
    }
    let ym = (m[1] + m[3]) / 2.0;
    for (i, j, gap) in gaps(others) {
        let (a, b) = (others[i], others[j]);
        for o in others.iter().filter(|o| overlap(&m, o)) {
            let right = (m[0] - o[2] - gap).abs() < EPS && o[2] <= m[0];
            let left = (o[0] - m[2] - gap).abs() < EPS && m[2] <= o[0];
            if right || left {
                let (s, e) = if right { (o[2], m[0]) } else { (m[2], o[0]) };
                out.push(Guide {
                    x0: s,
                    y0: ym,
                    x1: e,
                    y1: ym,
                    gap: true,
                });
                let yp = (a[1].max(b[1]) + a[3].min(b[3])) / 2.0;
                out.push(Guide {
                    x0: a[2],
                    y0: yp,
                    x1: b[0],
                    y1: yp,
                    gap: true,
                });
            }
        }
    }
    out
}

/// A rectangle moved: the move that lands it on the guides, and the guides it then shows.
pub fn snap_move(m: [f64; 4], others: &[[f64; 4]], tol: f64) -> (f64, f64, Vec<Guide>) {
    let fo: Vec<[f64; 4]> = others.iter().map(|o| flip(*o)).collect();
    let dx = pick(&x_moves(m, others), tol);
    let dy = pick(&x_moves(flip(m), &fo), tol);
    let m2 = [m[0] + dx, m[1] + dy, m[2] + dx, m[3] + dy];
    let mut g = x_guides(m2, others);
    g.extend(x_guides(flip(m2), &fo).into_iter().map(flip_guide));
    (dx, dy, g)
}

/// A corner dragged from the fixed corner `f` to `p` (drawing or resizing a box): the corner
/// `p` snapped to the others' edges and centres, and to their width and height, and the guides.
pub fn snap_corner(
    f: (f64, f64),
    p: (f64, f64),
    others: &[[f64; 4]],
    tol: f64,
) -> ((f64, f64), Vec<Guide>) {
    let axis = |fx: f64, px: f64, lo: usize| -> f64 {
        let mut c = vec![];
        for o in others {
            let (a, b) = (o[lo], o[lo + 2]);
            for t in [a, (a + b) / 2.0, b] {
                c.push(t - px);
            }
            let size = b - a;
            let sign = if px >= fx { 1.0 } else { -1.0 };
            c.push(fx + sign * size - px);
        }
        px + pick(&c, tol)
    };
    let q = (axis(f.0, p.0, 0), axis(f.1, p.1, 1));
    let r = [f.0.min(q.0), f.1.min(q.1), f.0.max(q.0), f.1.max(q.1)];
    let mut g = vec![];
    for o in others {
        for t in [o[0], (o[0] + o[2]) / 2.0, o[2]] {
            if (q.0 - t).abs() < EPS {
                g.push(Guide {
                    x0: t,
                    y0: r[1].min(o[1]),
                    x1: t,
                    y1: r[3].max(o[3]),
                    gap: false,
                });
            }
        }
        for t in [o[1], (o[1] + o[3]) / 2.0, o[3]] {
            if (q.1 - t).abs() < EPS {
                g.push(Guide {
                    x0: r[0].min(o[0]),
                    y0: t,
                    x1: r[2].max(o[2]),
                    y1: t,
                    gap: false,
                });
            }
        }
        if ((r[2] - r[0]) - (o[2] - o[0])).abs() < EPS {
            g.push(Guide {
                x0: r[0],
                y0: r[1],
                x1: r[2],
                y1: r[1],
                gap: true,
            });
        }
        if ((r[3] - r[1]) - (o[3] - o[1])).abs() < EPS {
            g.push(Guide {
                x0: r[0],
                y0: r[1],
                x1: r[0],
                y1: r[3],
                gap: true,
            });
        }
    }
    (q, g)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_moved_box_snaps_its_edge_to_another_boxs_edge() {
        let others = [[0.0, 0.0, 0.2, 0.1]];
        let (dx, dy, g) = snap_move([0.005, 0.3, 0.205, 0.4], &others, 0.01);
        assert!((dx + 0.005).abs() < 1e-9, "left edges line up");
        assert_eq!(dy, 0.0, "nothing near on y");
        assert!(g.iter().any(|g| !g.gap && g.x0 == 0.0 && g.x1 == 0.0));
    }

    #[test]
    fn nothing_snaps_when_far_away() {
        let others = [[0.0, 0.0, 0.2, 0.1]];
        let (dx, dy, g) = snap_move([0.5, 0.5, 0.6, 0.6], &others, 0.01);
        assert_eq!((dx, dy), (0.0, 0.0));
        assert!(g.is_empty());
    }

    #[test]
    fn centres_line_up() {
        let others = [[0.0, 0.0, 0.2, 0.1]];
        let (dx, _, g) = snap_move([0.04, 0.3, 0.16, 0.4], &others, 0.01);
        assert!(dx.abs() < 1e-9, "centres already within tolerance: {dx}");
        assert!(g.iter().any(|g| !g.gap));
    }

    #[test]
    fn a_moved_box_takes_an_equal_gap() {
        // two boxes with a 0.1 gap; the moved one is near 0.1 to the right of the second
        let others = [[0.0, 0.0, 0.2, 0.1], [0.3, 0.0, 0.5, 0.1]];
        let (dx, _, g) = snap_move([0.605, 0.0, 0.8, 0.1], &others, 0.01);
        assert!((dx + 0.005).abs() < 1e-9, "dx = {dx}");
        assert!(g.iter().any(|g| g.gap));
    }

    #[test]
    fn a_moved_box_centres_between_its_neighbours() {
        let others = [[0.0, 0.0, 0.2, 0.1], [0.6, 0.0, 0.8, 0.1]];
        let (dx, _, _) = snap_move([0.33, 0.0, 0.47, 0.1], &others, 0.02);
        assert!((dx - 0.0).abs() < 0.021);
        assert!(
            ((0.33 + dx - 0.2) - (0.6 - (0.47 + dx))).abs() < 1e-9,
            "equal gaps either side"
        );
    }

    #[test]
    fn a_drawn_corner_snaps_to_an_equal_width() {
        let others = [[0.5, 0.5, 0.7, 0.6]];
        let (q, g) = snap_corner((0.0, 0.0), (0.203, 0.3), &others, 0.01);
        assert!((q.0 - 0.2).abs() < 1e-9, "width 0.2 like the other box");
        assert_eq!(q.1, 0.3);
        assert!(g.iter().any(|g| g.gap));
    }

    #[test]
    fn a_drawn_corner_snaps_to_an_edge() {
        let others = [[0.5, 0.5, 0.7, 0.6]];
        let (q, g) = snap_corner((0.1, 0.1), (0.503, 0.58), &others, 0.01);
        assert!((q.0 - 0.5).abs() < 1e-9);
        assert!((q.1 - 0.6).abs() < 1e-9 || (q.1 - 0.55).abs() < 1e-9 || q.1 == 0.58);
        assert!(g.iter().any(|g| !g.gap && g.x0 == 0.5));
    }
}
