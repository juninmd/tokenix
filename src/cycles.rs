//! Circular dependency detection over the indexed import and symbol graphs.
//!
//! `tokenix deps <file>` answers "what does this file import"; `cycles` asks
//! the opposite architecture question — which files or symbols are trapped in
//! a cycle. It runs Kosaraju over the persisted edges (no LLM, deterministic
//! order) and reports one concrete closed walk per strongly connected
//! component plus the internal edge count to size the tangle.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use anyhow::Result;
use rusqlite::Connection;
use serde::Serialize;

use crate::store;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum CycleKind {
    Imports,
    Calls,
    All,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Cycle {
    /// Number of nodes in the strongly connected component.
    pub size: usize,
    /// Internal edges among those nodes.
    pub edges: usize,
    /// Every member, sorted for stable output.
    pub nodes: Vec<String>,
    /// One concrete closed walk, first node repeated at the end.
    pub path: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CycleReport {
    pub kind: CycleKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub imports: Option<Vec<Cycle>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub calls: Option<Vec<Cycle>>,
    pub truncated: bool,
}

impl CycleReport {
    pub fn has_cycles(&self) -> bool {
        self.imports.as_ref().is_some_and(|c| !c.is_empty())
            || self.calls.as_ref().is_some_and(|c| !c.is_empty())
    }
}

struct Graph {
    labels: Vec<String>,
    adj: Vec<Vec<usize>>,
    rev: Vec<Vec<usize>>,
}

/// Build a deterministic directed graph from `(from, to)` label pairs.
/// Self-loops are dropped: a function calling itself or a file importing
/// itself is not an architectural cycle.
fn build_graph(edges: &[(String, String)]) -> Graph {
    let labels: Vec<String> = edges
        .iter()
        .flat_map(|(a, b)| [a.clone(), b.clone()])
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let index: HashMap<&str, usize> = labels
        .iter()
        .enumerate()
        .map(|(i, label)| (label.as_str(), i))
        .collect();
    let mut adj_sets: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); labels.len()];
    for (from, to) in edges {
        let (Some(&u), Some(&v)) = (index.get(from.as_str()), index.get(to.as_str())) else {
            continue;
        };
        if u != v {
            adj_sets[u].insert(v);
        }
    }
    let mut adj = Vec::with_capacity(labels.len());
    let mut rev = vec![Vec::new(); labels.len()];
    for (u, set) in adj_sets.into_iter().enumerate() {
        let targets: Vec<usize> = set.into_iter().collect();
        for &v in &targets {
            rev[v].push(u);
        }
        adj.push(targets);
    }
    Graph { labels, adj, rev }
}

/// Iterative Kosaraju so a deep import chain cannot overflow the stack.
fn strongly_connected(g: &Graph) -> Vec<Vec<usize>> {
    let n = g.labels.len();
    let mut seen = vec![false; n];
    let mut order = Vec::with_capacity(n);
    for start in 0..n {
        if seen[start] {
            continue;
        }
        seen[start] = true;
        let mut stack = vec![(start, 0usize)];
        while let Some(&(u, next)) = stack.last() {
            if next < g.adj[u].len() {
                stack.last_mut().expect("stack has u").1 += 1;
                let v = g.adj[u][next];
                if !seen[v] {
                    seen[v] = true;
                    stack.push((v, 0));
                }
            } else {
                order.push(u);
                stack.pop();
            }
        }
    }

    let mut assigned = vec![false; n];
    let mut components = Vec::new();
    for &start in order.iter().rev() {
        if assigned[start] {
            continue;
        }
        assigned[start] = true;
        let mut component = Vec::new();
        let mut stack = vec![start];
        while let Some(u) = stack.pop() {
            component.push(u);
            for &v in &g.rev[u] {
                if !assigned[v] {
                    assigned[v] = true;
                    stack.push(v);
                }
            }
        }
        components.push(component);
    }
    components
}

/// Shortest closed walk through `start` inside a strongly connected component.
fn closed_walk(g: &Graph, members: &HashSet<usize>, start: usize) -> Vec<usize> {
    let mut parent: Vec<Option<usize>> = vec![None; g.labels.len()];
    let mut visited = vec![false; g.labels.len()];
    let mut queue = VecDeque::new();
    visited[start] = true;
    queue.push_back(start);
    while let Some(u) = queue.pop_front() {
        for &v in &g.adj[u] {
            if !members.contains(&v) || visited[v] {
                continue;
            }
            visited[v] = true;
            parent[v] = Some(u);
            queue.push_back(v);
        }
    }

    let mut closers: Vec<usize> = members
        .iter()
        .copied()
        .filter(|&u| u != start && g.adj[u].contains(&start))
        .collect();
    closers.sort_by(|&a, &b| g.labels[a].cmp(&g.labels[b]));
    let mut cur = closers[0];
    let mut chain = vec![cur];
    while cur != start {
        cur = parent[cur].expect("SCC member is reachable from start");
        chain.push(cur);
    }
    chain.reverse();
    chain.push(start);
    chain
}

fn detect_cycles(edges: &[(String, String)], limit: usize) -> (Vec<Cycle>, bool) {
    let g = build_graph(edges);
    let mut cycles = Vec::new();
    for component in strongly_connected(&g) {
        if component.len() < 2 {
            continue;
        }
        let set: HashSet<usize> = component.iter().copied().collect();
        let edges: usize = component
            .iter()
            .map(|&u| g.adj[u].iter().filter(|v| set.contains(v)).count())
            .sum();
        let mut members = component;
        members.sort_by(|&a, &b| g.labels[a].cmp(&g.labels[b]));
        let path = closed_walk(&g, &set, members[0])
            .into_iter()
            .map(|i| g.labels[i].clone())
            .collect();
        cycles.push(Cycle {
            size: members.len(),
            edges,
            nodes: members.iter().map(|&i| g.labels[i].clone()).collect(),
            path,
        });
    }
    cycles.sort_by(|a, b| {
        b.size
            .cmp(&a.size)
            .then_with(|| a.nodes.cmp(&b.nodes))
            .then_with(|| a.path.cmp(&b.path))
    });
    let truncated = cycles.len() > limit;
    cycles.truncate(limit);
    (cycles, truncated)
}

fn import_edges(conn: &Connection) -> Result<Vec<(String, String)>> {
    Ok(store::all_import_edges(conn)?
        .into_iter()
        .filter_map(|e| e.resolved_path.map(|r| (e.source_path, r)))
        .collect())
}

fn call_edges(conn: &Connection) -> Result<Vec<(String, String)>> {
    Ok(store::load_all_graph_edges(conn)?
        .into_iter()
        .map(|(_, caller, caller_loc, _, callee, callee_loc)| {
            (
                format!("{caller} ({caller_loc})"),
                format!("{callee} ({callee_loc})"),
            )
        })
        .collect())
}

pub fn analyze(conn: &Connection, kind: CycleKind, limit: usize) -> Result<CycleReport> {
    let mut truncated = false;
    let imports = if matches!(kind, CycleKind::Imports | CycleKind::All) {
        let (cycles, cut) = detect_cycles(&import_edges(conn)?, limit);
        truncated |= cut;
        Some(cycles)
    } else {
        None
    };
    let calls = if matches!(kind, CycleKind::Calls | CycleKind::All) {
        let (cycles, cut) = detect_cycles(&call_edges(conn)?, limit);
        truncated |= cut;
        Some(cycles)
    } else {
        None
    };
    Ok(CycleReport {
        kind,
        imports,
        calls,
        truncated,
    })
}

mod render;
#[cfg(test)]
mod tests;
pub use render::render;
