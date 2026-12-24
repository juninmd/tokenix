//! Shortest call path between two symbols over the persisted reference graph.
//!
//! `callers` walks backwards, `flow` walks everything forward; `path` answers
//! the focused question "how does A reach B, and through what?" with a single
//! breadth-first walk in one query, deterministic tie-breaking, and no LLM.

use std::collections::{HashMap, HashSet, VecDeque};

use anyhow::Result;
use rusqlite::Connection;
use serde::Serialize;

use crate::graph::Format;
use crate::store::{self, GraphNode, GraphRelation};

#[derive(Debug, Clone, Serialize)]
pub struct CallPath {
    pub from: String,
    pub to: String,
    pub max_depth: usize,
    pub found: bool,
    pub hops: usize,
    pub nodes: Vec<GraphNode>,
    pub steps: Vec<GraphRelation>,
}

fn node_order(node: &GraphNode) -> (&str, usize, &str, i64) {
    (&node.path, node.start_line, &node.name, node.chunk_id)
}

/// Resolve a symbol argument to candidate graph nodes. Exact name wins over an
/// exact file path, which wins over the index's ranked fuzzy matches.
fn resolve_nodes(conn: &Connection, query: &str) -> Result<Vec<GraphNode>> {
    let found = store::search_graph_nodes(conn, query, 100)?;
    let mut nodes: Vec<GraphNode> = found
        .iter()
        .filter(|n| n.name.eq_ignore_ascii_case(query))
        .cloned()
        .collect();
    if nodes.is_empty() {
        nodes = found
            .iter()
            .filter(|n| n.path.eq_ignore_ascii_case(query))
            .cloned()
            .collect();
    }
    if nodes.is_empty() {
        nodes = found;
    }
    nodes.sort_by(|a, b| node_order(a).cmp(&node_order(b)));
    Ok(nodes)
}

fn reconstruct(
    from: &str,
    to: &str,
    max_depth: usize,
    target_id: i64,
    parent: &HashMap<i64, GraphRelation>,
) -> CallPath {
    let mut steps = Vec::new();
    let mut cur = target_id;
    while let Some(rel) = parent.get(&cur) {
        steps.push(rel.clone());
        cur = rel.from.chunk_id;
    }
    steps.reverse();
    let mut nodes = Vec::with_capacity(steps.len() + 1);
    if let Some(first) = steps.first() {
        nodes.push(first.from.clone());
    }
    for step in &steps {
        nodes.push(step.to.clone());
    }
    CallPath {
        from: from.to_string(),
        to: to.to_string(),
        max_depth,
        found: true,
        hops: steps.len(),
        nodes,
        steps,
    }
}

pub fn analyze(conn: &Connection, from: &str, to: &str, max_depth: usize) -> Result<CallPath> {
    let report = |found, hops, nodes, steps| CallPath {
        from: from.to_string(),
        to: to.to_string(),
        max_depth,
        found,
        hops,
        nodes,
        steps,
    };

    let sources = resolve_nodes(conn, from)?;
    let targets = resolve_nodes(conn, to)?;
    if sources.is_empty() || targets.is_empty() || max_depth == 0 {
        return Ok(report(false, 0, Vec::new(), Vec::new()));
    }
    let target_ids: HashSet<i64> = targets.iter().map(|n| n.chunk_id).collect();

    if let Some(start) = sources.iter().find(|n| target_ids.contains(&n.chunk_id)) {
        return Ok(report(true, 0, vec![start.clone()], Vec::new()));
    }

    let mut adjacency: HashMap<i64, Vec<GraphRelation>> = HashMap::new();
    for rel in store::all_graph_relations(conn)? {
        adjacency.entry(rel.from.chunk_id).or_default().push(rel);
    }

    let mut visited: HashSet<i64> = HashSet::new();
    let mut depth: HashMap<i64, usize> = HashMap::new();
    let mut parent: HashMap<i64, GraphRelation> = HashMap::new();
    let mut queue: VecDeque<i64> = VecDeque::new();
    for node in &sources {
        if visited.insert(node.chunk_id) {
            depth.insert(node.chunk_id, 0);
            queue.push_back(node.chunk_id);
        }
    }

    while let Some(current) = queue.pop_front() {
        let d = depth.get(&current).copied().unwrap_or(0);
        if d >= max_depth {
            continue;
        }
        let mut next: Vec<&GraphRelation> = adjacency
            .get(&current)
            .into_iter()
            .flatten()
            .filter(|rel| !visited.contains(&rel.to.chunk_id))
            .collect();
        next.sort_by(|a, b| node_order(&a.to).cmp(&node_order(&b.to)));
        for rel in next {
            let id = rel.to.chunk_id;
            if !visited.insert(id) {
                continue;
            }
            depth.insert(id, d + 1);
            parent.insert(id, rel.clone());
            if target_ids.contains(&id) {
                return Ok(reconstruct(from, to, max_depth, id, &parent));
            }
            queue.push_back(id);
        }
    }

    Ok(report(false, 0, Vec::new(), Vec::new()))
}

fn location(node: &GraphNode) -> String {
    format!(
        "{}:{}-{} [{}] {}",
        node.path, node.start_line, node.end_line, node.kind, node.name
    )
}

fn format_text(report: &CallPath) -> String {
    if !report.found {
        return format!(
            "No call path from `{}` to `{}` within {} hop(s).\n",
            report.from, report.to, report.max_depth
        );
    }
    let noun = if report.hops == 1 { "hop" } else { "hops" };
    let mut out = format!(
        "Call path: `{}` -> `{}` ({} {noun})\n\n",
        report.from, report.to, report.hops
    );
    for (i, node) in report.nodes.iter().enumerate() {
        out.push_str(&format!("  {}. {}\n", i + 1, location(node)));
        if let Some(step) = report.steps.get(i) {
            out.push_str(&format!("       via `{}`\n", step.reference));
        }
    }
    out
}

fn format_mermaid(report: &CallPath) -> String {
    if !report.found {
        return format!(
            "No call path from `{}` to `{}` within {} hop(s).\n",
            report.from, report.to, report.max_depth
        );
    }
    let mut out = String::from("```mermaid\ngraph LR\n");
    for node in &report.nodes {
        let label = format!(
            "{} ({}:{})",
            node.name.replace('"', "'"),
            node.path,
            node.start_line
        );
        out.push_str(&format!("    N{}[\"{label}\"]\n", node.chunk_id));
    }
    for step in &report.steps {
        let reference = step.reference.replace('"', "'");
        out.push_str(&format!(
            "    N{} -->|\"{}\"| N{}\n",
            step.from.chunk_id, reference, step.to.chunk_id
        ));
    }
    out.push_str("```\n");
    out
}

fn format_dot(report: &CallPath) -> String {
    let mut out = format!(
        "digraph callpath {{\n  label=\"Call path: {} -> {}\";\n  rankdir=LR;\n  node [shape=box];\n",
        report.from.replace('"', "'"),
        report.to.replace('"', "'")
    );
    for node in &report.nodes {
        out.push_str(&format!(
            "  N{} [label={:?}];\n",
            node.chunk_id,
            format!("{}\n{}:{}", node.name, node.path, node.start_line)
        ));
    }
    for step in &report.steps {
        out.push_str(&format!(
            "  N{} -> N{} [label={:?}];\n",
            step.from.chunk_id, step.to.chunk_id, step.reference
        ));
    }
    out.push_str("}\n");
    out
}

pub fn render(report: &CallPath, format: Format) -> Result<String> {
    Ok(match format {
        Format::Text => format_text(report),
        Format::Json => serde_json::to_string_pretty(report)?,
        Format::Mermaid => format_mermaid(report),
        Format::Dot => format_dot(report),
        Format::Html => anyhow::bail!("html format is not supported for path"),
    })
}

#[cfg(test)]
mod tests;
