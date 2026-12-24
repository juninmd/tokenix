use super::*;

fn edges(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
}

#[test]
fn finds_scc_cycle_and_ignores_acyclic_edges_and_self_loops() {
    let graph = edges(&[
        ("src/a.rs", "src/b.rs"),
        ("src/b.rs", "src/c.rs"),
        ("src/c.rs", "src/a.rs"),
        ("src/c.rs", "src/d.rs"),
        ("src/d.rs", "src/d.rs"),
    ]);
    let (cycles, truncated) = detect_cycles(&graph, 10);
    assert!(!truncated);
    assert_eq!(cycles.len(), 1);
    let cycle = &cycles[0];
    assert_eq!(cycle.size, 3);
    assert_eq!(cycle.edges, 3);
    assert_eq!(cycle.nodes, ["src/a.rs", "src/b.rs", "src/c.rs"]);
    assert_eq!(cycle.path.first(), cycle.path.last());
    assert_eq!(cycle.path.len(), 4);
    assert_eq!(cycle.path[0], "src/a.rs");
}

#[test]
fn sorts_larger_cycles_first_and_marks_truncation() {
    let graph = edges(&[("a", "b"), ("b", "a"), ("x", "y"), ("y", "z"), ("z", "x")]);
    let (cycles, truncated) = detect_cycles(&graph, 1);
    assert!(truncated);
    assert_eq!(cycles.len(), 1);
    assert_eq!(cycles[0].nodes, ["x", "y", "z"]);
    assert_eq!(cycles[0].path, ["x", "y", "z", "x"]);

    let (all, truncated) = detect_cycles(&graph, 10);
    assert!(!truncated);
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].nodes, ["x", "y", "z"]);
    assert_eq!(all[1].nodes, ["a", "b"]);
}
