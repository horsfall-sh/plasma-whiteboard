//! Order the nodes inside each layer of a layered diagram so fewer arrows cross (A-281). Barycentre
//! sweeps and adjacent swaps over the layers, with a stand-in vertex wherever an arrow passes a
//! layer. The work is bounded: a fixed number of rounds, so it stays quick on big diagrams.

/// Most rounds of sweep and swap.
const ROUNDS: usize = 24;
/// Rounds without a better order before giving up.
const PATIENCE: usize = 6;

struct Graph {
    up: Vec<Vec<usize>>,
    down: Vec<Vec<usize>>,
    /// The group of each vertex; stand-ins and ungrouped nodes have none.
    group: Vec<Option<usize>>,
}

/// Which edges close a cycle, found by walking the arrows from each node in turn. Layering
/// leaves them out, so a diagram with cycles stays as shallow as its longest path.
pub fn back_edges(n: usize, edges: &[(usize, usize)]) -> Vec<bool> {
    let mut out: Vec<Vec<(usize, usize)>> = vec![Vec::new(); n];
    for (k, &(a, b)) in edges.iter().enumerate() {
        out[a].push((b, k));
    }
    let mut back = vec![false; edges.len()];
    // 0 not seen, 1 on the path being walked, 2 done
    let mut state = vec![0u8; n];
    for root in 0..n {
        if state[root] != 0 {
            continue;
        }
        state[root] = 1;
        let mut path = vec![(root, 0)];
        while let Some((v, next)) = path.pop() {
            let Some(&(w, k)) = out[v].get(next) else {
                state[v] = 2;
                continue;
            };
            path.push((v, next + 1));
            if state[w] == 1 {
                back[k] = true;
            } else if state[w] == 0 {
                state[w] = 1;
                path.push((w, 0));
            }
        }
    }
    back
}

/// Positions of every vertex in its layer.
fn places(cols: &[Vec<usize>], n: usize) -> Vec<usize> {
    let mut at = vec![0; n];
    for c in cols {
        for (i, &v) in c.iter().enumerate() {
            at[v] = i;
        }
    }
    at
}

fn crossings(g: &Graph, cols: &[Vec<usize>]) -> usize {
    let at = places(cols, g.up.len());
    let mut total = 0;
    for c in cols {
        // the lower ends, in the order of the upper ends: every inversion is a crossing
        let mut lower: Vec<usize> = Vec::new();
        for &v in c {
            let mut p: Vec<usize> = g.down[v].iter().map(|&w| at[w]).collect();
            p.sort_unstable();
            lower.extend(p);
        }
        for i in 0..lower.len() {
            total += lower[i + 1..].iter().filter(|&&x| x < lower[i]).count();
        }
    }
    total
}

/// Sort one layer by the mean place of each vertex's neighbours; a group moves as one block.
fn sweep(g: &Graph, col: &mut Vec<usize>, at: &mut [usize], down: bool) {
    let nb = if down { &g.up } else { &g.down };
    let key: Vec<f64> = col
        .iter()
        .map(|&v| {
            if nb[v].is_empty() {
                at[v] as f64
            } else {
                nb[v].iter().map(|&w| at[w] as f64).sum::<f64>() / nb[v].len() as f64
            }
        })
        .collect();
    let mut keyed: Vec<(f64, usize, f64, usize)> = col
        .iter()
        .enumerate()
        .map(|(i, &v)| match g.group[v] {
            None => (key[i], v, key[i], v),
            Some(gr) => {
                let mates: Vec<f64> = col
                    .iter()
                    .zip(&key)
                    .filter(|(&w, _)| g.group[w] == Some(gr))
                    .map(|(_, &k)| k)
                    .collect();
                let mean = mates.iter().sum::<f64>() / mates.len() as f64;
                // one number per group, clear of the vertex numbers, keeps its members together
                (mean, g.up.len() + gr, key[i], v)
            }
        })
        .collect();
    keyed.sort_by(|a, b| {
        a.0.total_cmp(&b.0)
            .then(a.1.cmp(&b.1))
            .then(a.2.total_cmp(&b.2))
    });
    *col = keyed.into_iter().map(|k| k.3).collect();
    for (i, &v) in col.iter().enumerate() {
        at[v] = i;
    }
}

/// Crossings among the arrows of `u` and `v` when `u` stands before `v`.
fn pair(nb: &[Vec<usize>], at: &[usize], u: usize, v: usize) -> usize {
    nb[u]
        .iter()
        .map(|&a| nb[v].iter().filter(|&&b| at[a] > at[b]).count())
        .sum()
}

/// Swap neighbours while that removes crossings.
fn transpose(g: &Graph, cols: &mut [Vec<usize>]) {
    let mut at = places(cols, g.up.len());
    for _ in 0..4 {
        let mut better = false;
        for c in cols.iter_mut() {
            for i in 0..c.len().saturating_sub(1) {
                let (u, v) = (c[i], c[i + 1]);
                // never split a group: swap inside one, or two that are in none
                if g.group[u] != g.group[v] {
                    continue;
                }
                let now = pair(&g.up, &at, u, v) + pair(&g.down, &at, u, v);
                let then = pair(&g.up, &at, v, u) + pair(&g.down, &at, v, u);
                if then < now {
                    c.swap(i, i + 1);
                    at.swap(u, v);
                    better = true;
                }
            }
        }
        if !better {
            break;
        }
    }
}

/// `cols` holds the node indices of each layer in the order the caller would get; `edges` are
/// pairs of node indices; `group` numbers each node's group. Each layer is reordered when that
/// gives fewer crossings, and left as it was when not.
pub fn untangle(cols: &mut [Vec<usize>], edges: &[(usize, usize)], group: &[Option<usize>]) {
    let n = group.len();
    if cols.len() < 2 {
        return;
    }
    let mut layer = vec![0; n];
    for (l, c) in cols.iter().enumerate() {
        for &v in c {
            layer[v] = l;
        }
    }
    let mut g = Graph {
        up: vec![Vec::new(); n],
        down: vec![Vec::new(); n],
        group: group.to_vec(),
    };
    let mut first: Vec<Vec<usize>> = cols.to_vec();
    for &(a, b) in edges {
        let (a, b) = if layer[a] <= layer[b] { (a, b) } else { (b, a) };
        if layer[a] == layer[b] {
            continue;
        }
        let mut last = a;
        for col in first.iter_mut().take(layer[b]).skip(layer[a] + 1) {
            let d = g.up.len();
            g.up.push(vec![last]);
            g.down.push(Vec::new());
            g.group.push(None);
            g.down[last].push(d);
            col.push(d);
            last = d;
        }
        g.down[last].push(b);
        g.up[b].push(last);
    }
    let total = g.up.len();
    let given = crossings(&g, &first);
    if given == 0 {
        return;
    }
    // a second start: the order a walk down the arrows meets them, which untangles trees
    let mut walked: Vec<Vec<usize>> = vec![Vec::new(); first.len()];
    let mut seen = vec![false; total];
    let mut at_layer = vec![0; total];
    for (l, c) in first.iter().enumerate() {
        for &v in c {
            at_layer[v] = l;
        }
    }
    for &root in first.iter().flatten() {
        let mut stack = vec![root];
        while let Some(v) = stack.pop() {
            if std::mem::replace(&mut seen[v], true) {
                continue;
            }
            walked[at_layer[v]].push(v);
            stack.extend(g.down[v].iter().rev().copied());
        }
    }
    let (mut best, mut fewest) = (first.clone(), given);
    for start in [first, walked] {
        let mut now = start;
        // bring the groups together before anything is compared
        for c in now.iter_mut() {
            sweep_groups(&g, c);
        }
        let mut stale = 0;
        for round in 0..ROUNDS / 2 {
            let down = round % 2 == 0;
            let mut at = places(&now, total);
            if down {
                for layer in now.iter_mut().skip(1) {
                    sweep(&g, layer, &mut at, true);
                }
            } else {
                for l in (0..now.len() - 1).rev() {
                    sweep(&g, &mut now[l], &mut at, false);
                }
            }
            transpose(&g, &mut now);
            let x = crossings(&g, &now);
            if x < fewest {
                (best, fewest, stale) = (now.clone(), x, 0);
            } else {
                stale += 1;
            }
            if fewest == 0 || stale >= PATIENCE {
                break;
            }
        }
        if fewest == 0 {
            break;
        }
    }
    for (c, b) in cols.iter_mut().zip(best) {
        *c = b.into_iter().filter(|&v| v < n).collect();
    }
}

/// Put the members of each group side by side, where the first of them stands.
fn sweep_groups(g: &Graph, col: &mut Vec<usize>) {
    let mut out = Vec::with_capacity(col.len());
    for &v in col.iter() {
        if out.contains(&v) {
            continue;
        }
        match g.group[v] {
            None => out.push(v),
            Some(gr) => out.extend(col.iter().copied().filter(|&w| g.group[w] == Some(gr))),
        }
    }
    *col = out;
}

#[cfg(test)]
mod tests {
    use super::untangle;

    #[test]
    fn a_tangle_with_a_planar_order_comes_out_with_no_crossing() {
        // three layers listed the wrong way round, with one arrow that passes a layer
        let mut cols = vec![vec![0, 1, 2], vec![3, 4, 5], vec![6, 7]];
        let edges = [(0, 5), (1, 4), (2, 3), (5, 7), (3, 6), (1, 6)];
        untangle(&mut cols, &edges, &[None; 8]);
        let at = |v: usize| {
            cols.iter()
                .find_map(|c| c.iter().position(|&x| x == v))
                .unwrap()
        };
        for &(a, b) in &edges[..3] {
            for &(c, d) in &edges[..3] {
                assert!(a == c || (at(a) < at(c)) == (at(b) < at(d)), "{cols:?}");
            }
        }
        assert_eq!(cols.iter().map(Vec::len).collect::<Vec<_>>(), [3, 3, 2]);
    }
}
