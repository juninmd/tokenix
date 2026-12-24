use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;

use super::{Cycle, CycleReport};
use crate::graph::Format;

fn append_section(out: &mut String, title: &str, noun: &str, cycles: &Option<Vec<Cycle>>) {
    let Some(cycles) = cycles else {
        return;
    };
    if !out.is_empty() {
        out.push('\n');
    }
    if cycles.is_empty() {
        out.push_str(&format!("## {title}\n- no cycles found\n"));
        return;
    }
    out.push_str(&format!("## {title} — {} cycle(s)\n", cycles.len()));
    for c in cycles {
        out.push_str(&format!(
            "- {} {noun}, {} edge(s): {}\n",
            c.size,
            c.edges,
            c.path.join(" -> ")
        ));
    }
}

pub fn format_text(report: &CycleReport) -> String {
    let mut out = String::new();
    append_section(&mut out, "Import cycles", "files", &report.imports);
    append_section(&mut out, "Call/reference cycles", "symbols", &report.calls);
    if report.truncated {
        out.push_str("\n(truncated at --limit; raise the limit to see the rest)\n");
    }
    out
}

fn node_id(prefix: &str, label: &str, ids: &mut BTreeMap<String, String>) -> String {
    if let Some(id) = ids.get(label) {
        return id.clone();
    }
    let id = format!("{prefix}{}", ids.len());
    ids.insert(label.to_string(), id.clone());
    id
}

fn escaped_label(label: &str) -> String {
    label.replace('"', "'").replace('\n', " ")
}

fn format_mermaid(report: &CycleReport) -> String {
    let any = report.imports.as_ref().is_some_and(|c| !c.is_empty())
        || report.calls.as_ref().is_some_and(|c| !c.is_empty());
    if !any {
        return "No cycles found.\n".to_string();
    }
    let mut out = String::from("```mermaid\ngraph LR\n");
    let mut declared = BTreeSet::new();
    let mut edges = BTreeSet::new();
    for (prefix, cycles) in [("I", &report.imports), ("C", &report.calls)] {
        let Some(cycles) = cycles else {
            continue;
        };
        let mut ids = BTreeMap::new();
        for cycle in cycles {
            for pair in cycle.path.windows(2) {
                let from = node_id(prefix, &pair[0], &mut ids);
                let to = node_id(prefix, &pair[1], &mut ids);
                if declared.insert(from.clone()) {
                    out.push_str(&format!("    {from}[\"{}\"]\n", escaped_label(&pair[0])));
                }
                if declared.insert(to.clone()) {
                    out.push_str(&format!("    {to}[\"{}\"]\n", escaped_label(&pair[1])));
                }
                if edges.insert((from.clone(), to.clone())) {
                    out.push_str(&format!("    {from} --> {to}\n"));
                }
            }
        }
    }
    out.push_str("```\n");
    out
}

fn format_dot(report: &CycleReport) -> String {
    let mut out = String::from(
        "digraph cycles {\n  label=\"Circular dependencies\";\n  rankdir=LR;\n  node [shape=box];\n",
    );
    let mut declared = BTreeSet::new();
    let mut edges = BTreeSet::new();
    for (prefix, cycles) in [("I", &report.imports), ("C", &report.calls)] {
        let Some(cycles) = cycles else {
            continue;
        };
        let mut ids = BTreeMap::new();
        for cycle in cycles {
            for pair in cycle.path.windows(2) {
                let from = node_id(prefix, &pair[0], &mut ids);
                let to = node_id(prefix, &pair[1], &mut ids);
                if declared.insert(from.clone()) {
                    out.push_str(&format!("  {from} [label={:?}];\n", pair[0]));
                }
                if declared.insert(to.clone()) {
                    out.push_str(&format!("  {to} [label={:?}];\n", pair[1]));
                }
                if edges.insert((from.clone(), to.clone())) {
                    out.push_str(&format!("  {from} -> {to};\n"));
                }
            }
        }
    }
    out.push_str("}\n");
    out
}

pub fn render(report: &CycleReport, format: Format) -> Result<String> {
    Ok(match format {
        Format::Text => format_text(report),
        Format::Json => serde_json::to_string_pretty(report)?,
        Format::Mermaid => format_mermaid(report),
        Format::Dot => format_dot(report),
        Format::Html => anyhow::bail!("html format is not supported for cycles"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cycles::CycleKind;

    fn report_with(imports: Option<Vec<Cycle>>, calls: Option<Vec<Cycle>>) -> CycleReport {
        CycleReport {
            kind: CycleKind::Imports,
            imports,
            calls,
            truncated: false,
        }
    }

    fn one_cycle() -> Cycle {
        Cycle {
            size: 2,
            edges: 2,
            nodes: vec!["src/a.rs".into(), "src/b.rs".into()],
            path: vec!["src/a.rs".into(), "src/b.rs".into(), "src/a.rs".into()],
        }
    }

    #[test]
    fn renders_text_json_mermaid_and_dot() {
        let report = report_with(Some(vec![one_cycle()]), None);
        assert!(report.has_cycles());
        let text = format_text(&report);
        assert!(text.contains("Import cycles — 1 cycle(s)"), "{text}");
        assert!(text.contains("src/a.rs -> src/b.rs -> src/a.rs"), "{text}");
        assert!(!text.contains("Call/reference"), "{text}");

        let json: serde_json::Value =
            serde_json::from_str(&render(&report, Format::Json).unwrap()).unwrap();
        assert_eq!(json["kind"], "imports");
        assert_eq!(json["imports"][0]["size"], 2);
        assert!(json.get("calls").is_none(), "{json}");

        let mermaid = render(&report, Format::Mermaid).unwrap();
        assert!(mermaid.starts_with("```mermaid"), "{mermaid}");
        assert!(mermaid.contains("src/a.rs"), "{mermaid}");
        let dot = render(&report, Format::Dot).unwrap();
        assert!(dot.starts_with("digraph cycles"), "{dot}");
        assert!(dot.contains("src/a.rs"), "{dot}");
    }

    #[test]
    fn empty_report_says_no_cycles_in_every_format() {
        let report = report_with(None, Some(Vec::new()));
        assert!(!report.has_cycles());
        assert!(format_text(&report).contains("no cycles found"));
        assert_eq!(format_mermaid(&report), "No cycles found.\n");
        assert!(format_dot(&report).starts_with("digraph cycles"));
        assert!(render(&report, Format::Html).is_err());
    }
}
