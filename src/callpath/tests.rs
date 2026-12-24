use super::*;
use crate::store::NewChunk;

struct Fixture {
    conn: Connection,
}

impl Fixture {
    fn new() -> Self {
        let conn = Connection::open_in_memory().unwrap();
        store::init_schema(&conn, 4).unwrap();
        Self { conn }
    }

    fn symbol(&self, name: &str, path: &str, line: usize) -> i64 {
        let file_id = store::upsert_file(&self.conn, path, 1.0, "hash").unwrap();
        let chunk = store::insert_chunk(
            &self.conn,
            NewChunk {
                file_id,
                path,
                start: line,
                end: line + 2,
                symbol: name,
                kind: "function",
                content: "fn f() {}",
                token_count: 3,
            },
        )
        .unwrap();
        store::insert_graph_node(
            &self.conn,
            chunk,
            file_id,
            path,
            name,
            "function",
            line,
            line + 2,
        )
        .unwrap();
        chunk
    }

    fn edge(&self, from: i64, to: i64, reference: &str) {
        store::insert_graph_edge(&self.conn, from, to, reference, "references").unwrap();
    }
}

#[test]
fn shortest_path_wins_over_longer_and_survives_cycles() {
    let f = Fixture::new();
    let main = f.symbol("main", "src/main.rs", 1);
    let invoice = f.symbol("invoice_total", "src/billing.rs", 1);
    let tax = f.symbol("apply_tax", "src/billing.rs", 5);
    let helper = f.symbol("helper", "src/helper.rs", 1);
    let detour = f.symbol("detour", "src/detour.rs", 1);
    f.edge(main, invoice, "invoice_total");
    f.edge(invoice, tax, "apply_tax");
    f.edge(tax, invoice, "invoice_total");
    f.edge(main, detour, "detour");
    f.edge(detour, helper, "helper");
    f.edge(helper, tax, "apply_tax");

    let report = analyze(&f.conn, "main", "apply_tax", 12).unwrap();
    assert!(report.found);
    assert_eq!(report.hops, 2);
    let names: Vec<&str> = report.nodes.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(names, ["main", "invoice_total", "apply_tax"]);
    let refs: Vec<&str> = report.steps.iter().map(|s| s.reference.as_str()).collect();
    assert_eq!(refs, ["invoice_total", "apply_tax"]);
    assert_eq!(report.steps[0].to.name, "invoice_total");
}

#[test]
fn max_depth_cuts_the_walk_and_unknown_symbols_report_not_found() {
    let f = Fixture::new();
    let main = f.symbol("main", "src/main.rs", 1);
    let mid = f.symbol("mid", "src/lib.rs", 1);
    let leaf = f.symbol("leaf", "src/lib.rs", 5);
    f.edge(main, mid, "mid");
    f.edge(mid, leaf, "leaf");

    let shallow = analyze(&f.conn, "main", "leaf", 1).unwrap();
    assert!(!shallow.found);
    assert!(shallow.nodes.is_empty());
    assert!(format_text(&shallow).contains("within 1 hop(s)"));

    let full = analyze(&f.conn, "main", "leaf", 2).unwrap();
    assert!(full.found);
    assert_eq!(full.hops, 2);

    let unknown = analyze(&f.conn, "main", "does_not_exist", 8).unwrap();
    assert!(!unknown.found);

    let same = analyze(&f.conn, "leaf", "leaf", 8).unwrap();
    assert!(same.found);
    assert_eq!(same.hops, 0);
    assert_eq!(same.nodes.len(), 1);
}

#[test]
fn renders_text_json_mermaid_and_dot_for_found_and_missing_paths() {
    let f = Fixture::new();
    let main = f.symbol("main", "src/main.rs", 1);
    let leaf = f.symbol("leaf", "src/lib.rs", 5);
    f.edge(main, leaf, "leaf");

    let report = analyze(&f.conn, "main", "leaf", 4).unwrap();
    let text = render(&report, Format::Text).unwrap();
    assert!(text.contains("`main` -> `leaf` (1 hop)"), "{text}");
    assert!(text.contains("src/main.rs:1-3 [function] main"), "{text}");
    assert!(text.contains("via `leaf`"), "{text}");

    let json: serde_json::Value =
        serde_json::from_str(&render(&report, Format::Json).unwrap()).unwrap();
    assert_eq!(json["found"], true);
    assert_eq!(json["hops"], 1);
    assert_eq!(json["steps"][0]["reference"], "leaf");

    let mermaid = render(&report, Format::Mermaid).unwrap();
    assert!(mermaid.starts_with("```mermaid"), "{mermaid}");
    assert!(mermaid.contains("-->|\"leaf\"|"), "{mermaid}");
    let dot = render(&report, Format::Dot).unwrap();
    assert!(dot.starts_with("digraph callpath"), "{dot}");
    assert!(dot.contains("label=\"leaf\""), "{dot}");

    let missing = analyze(&f.conn, "main", "nope", 4).unwrap();
    assert!(format_text(&missing).contains("No call path"));
    let missing_json: serde_json::Value =
        serde_json::from_str(&render(&missing, Format::Json).unwrap()).unwrap();
    assert_eq!(missing_json["found"], false);
    assert_eq!(missing_json["hops"], 0);
    assert!(render(&report, Format::Html).is_err());
}
