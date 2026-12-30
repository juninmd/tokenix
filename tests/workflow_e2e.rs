//! The core loop, end to end against the real binary: index a project, then
//! answer the questions an agent asks (where is X, who calls it, show me only
//! that function) and intercept the tool calls that would waste tokens.

mod common;

use common::{line_count, Sandbox};
use serde_json::json;

fn stat(stats: &str, key: &str) -> Option<u64> {
    stats
        .lines()
        .find_map(|l| l.trim().strip_prefix(key)?.trim().parse().ok())
}

#[test]
fn index_then_stats_reports_every_file() {
    let sb = Sandbox::indexed("stats");
    let run = sb.tokenix(&["stats"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(stat(&run.stdout, "files:"), Some(3), "{}", run.stdout);
    assert!(
        stat(&run.stdout, "chunks:").unwrap_or(0) > 3,
        "{}",
        run.stdout
    );
}

#[test]
fn index_rejects_a_missing_path_instead_of_reporting_success() {
    let sb = Sandbox::new("index-missing");
    let run = sb.tokenix(&["index", "definitely/not/here"]);
    assert_ne!(run.code, 0, "{}", run.stdout);
    assert!(run.stderr.contains("path does not exist"), "{}", run.stderr);
}

#[test]
fn symbol_graph_answers_where_and_who_calls() {
    let sb = Sandbox::indexed("graph");

    let symbols = sb.tokenix(&["symbols", "apply_tax"]).stdout;
    assert!(
        symbols.contains("src/billing.rs:5-7 [function] apply_tax"),
        "{symbols}"
    );

    let callers = sb.tokenix(&["callers", "apply_tax"]).stdout;
    assert!(callers.contains("invoice_total"), "{callers}");

    let callees = sb.tokenix(&["callees", "main"]).stdout;
    for callee in ["greet", "add", "invoice_total"] {
        assert!(
            callees.contains(callee),
            "main must call {callee}: {callees}"
        );
    }
}

#[test]
fn callers_depth_walks_transitive_callers() {
    let sb = Sandbox::indexed("callers-depth");

    let direct: serde_json::Value =
        serde_json::from_str(&sb.tokenix(&["callers", "apply_tax", "--json"]).stdout)
            .expect("callers json");
    let direct = direct.as_array().expect("array");
    assert!(direct
        .iter()
        .any(|r| r["from"]["name"] == "invoice_total" && r["to"]["name"] == "apply_tax"));
    assert!(
        !direct.iter().any(|r| r["from"]["name"] == "main"),
        "depth 1 must stay direct: {direct:?}"
    );

    let deep = sb.tokenix(&["callers", "apply_tax", "--depth", "2"]);
    assert_eq!(deep.code, 0, "{}", deep.stderr);
    assert!(deep.stdout.contains("depth 2"), "{}", deep.stdout);
    let deep_json: serde_json::Value = serde_json::from_str(
        &sb.tokenix(&["callers", "apply_tax", "--depth", "2", "--json"])
            .stdout,
    )
    .expect("deep json");
    let deep_json = deep_json.as_array().expect("array");
    assert!(deep_json
        .iter()
        .any(|r| r["from"]["name"] == "invoice_total" && r["to"]["name"] == "apply_tax"));
    assert!(
        deep_json
            .iter()
            .any(|r| r["from"]["name"] == "main" && r["to"]["name"] == "invoice_total"),
        "depth 2 must include main: {deep_json:?}"
    );
}

#[test]
fn path_finds_shortest_call_chain_and_respects_max_depth() {
    let sb = Sandbox::indexed("call-path");

    let text = sb.tokenix(&["path", "main", "apply_tax"]);
    assert_eq!(text.code, 0, "{}", text.stderr);
    assert!(
        text.stdout
            .contains("Call path: `main` -> `apply_tax` (2 hops)"),
        "{}",
        text.stdout
    );
    let main_pos = text.stdout.find("[function] main").unwrap();
    let invoice_pos = text.stdout.find("[function] invoice_total").unwrap();
    let tax_pos = text.stdout.find("[function] apply_tax").unwrap();
    assert!(
        main_pos < invoice_pos && invoice_pos < tax_pos,
        "{}",
        text.stdout
    );

    let json_run = sb.tokenix(&["path", "main", "apply_tax", "--json"]);
    assert_eq!(json_run.code, 0, "{}", json_run.stderr);
    let report: serde_json::Value = serde_json::from_str(&json_run.stdout).expect("path json");
    assert_eq!(report["found"], true, "{report}");
    assert_eq!(report["hops"], 2, "{report}");
    let names: Vec<&str> = report["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["main", "invoice_total", "apply_tax"]);
    assert_eq!(report["steps"][0]["from"]["name"], "main", "{report}");
    assert_eq!(
        report["steps"][0]["to"]["name"], "invoice_total",
        "{report}"
    );
    assert_eq!(report["steps"][1]["to"]["name"], "apply_tax", "{report}");
    assert!(
        report["steps"][0]["reference"]
            .as_str()
            .unwrap()
            .contains("invoice_total"),
        "{report}"
    );

    let shallow = sb.tokenix(&["path", "main", "apply_tax", "--max-depth", "1"]);
    assert_eq!(shallow.code, 0, "{}", shallow.stderr);
    assert!(
        shallow.stdout.contains("No call path") && shallow.stdout.contains("within 1 hop(s)"),
        "{}",
        shallow.stdout
    );

    let missing = sb.tokenix(&["path", "main", "no_such_symbol", "--json"]);
    assert_eq!(missing.code, 0, "{}", missing.stderr);
    let missing: serde_json::Value = serde_json::from_str(&missing.stdout).expect("missing json");
    assert_eq!(missing["found"], false, "{missing}");

    let mermaid = sb.tokenix(&["path", "main", "apply_tax", "--format", "mermaid"]);
    assert_eq!(mermaid.code, 0, "{}", mermaid.stderr);
    assert!(
        mermaid.stdout.starts_with("```mermaid"),
        "{}",
        mermaid.stdout
    );
    let dot = sb.tokenix(&["path", "main", "apply_tax", "--format", "dot"]);
    assert_eq!(dot.code, 0, "{}", dot.stderr);
    assert!(dot.stdout.starts_with("digraph callpath"), "{}", dot.stdout);

    let zero = sb.tokenix(&["path", "main", "apply_tax", "--max-depth", "0"]);
    assert_ne!(zero.code, 0, "{}", zero.stdout);
}

#[test]
fn read_outlines_a_large_file_and_extracts_one_symbol_exactly() {
    let sb = Sandbox::indexed("read");
    let file = sb.path("src/billing.rs");

    let outline = sb.tokenix(&["read", "src/billing.rs"]).stdout;
    assert!(outline.contains("[function] apply_tax"), "{outline}");
    assert!(
        outline.lines().count() < line_count(&file),
        "an outline must be shorter than the file it replaces"
    );

    let body = sb
        .tokenix(&["read", "src/billing.rs", "--symbol", "apply_tax"])
        .stdout;
    assert!(
        body.contains("fn apply_tax(amount: u32) -> u32 {\n    amount + amount / 10\n}"),
        "--symbol must return the exact source: {body}"
    );
    assert!(!body.contains("helper_1"), "and nothing else: {body}");
}

#[test]
fn read_hook_never_replaces_a_read_with_an_outline_or_a_marker() {
    let sb = Sandbox::indexed("hook-read");
    let big = sb.path("src/billing.rs").to_string_lossy().into_owned();
    // An outline hides comments, test bodies and every use of a name, and an
    // A/B with an LLM showed multi-site edits going incomplete because of it.
    // The same holds for the second read of an unchanged file: the agent gets
    // the file, always.
    for attempt in ["first", "second (unchanged)"] {
        let run = sb.hook("Read", json!({ "file_path": big }));
        assert_eq!(
            run.code, 0,
            "{attempt} whole read must pass: {}",
            run.stderr
        );
        assert!(run.stderr.is_empty(), "{attempt}: {}", run.stderr);
    }
    let ranged = sb.hook(
        "Read",
        json!({ "file_path": big, "offset": 1, "limit": 20 }),
    );
    assert_eq!(ranged.code, 0);
}

#[test]
fn grep_hook_never_answers_in_place_of_the_native_grep() {
    let sb = Sandbox::indexed("hook-grep");
    // An identifier used to be answered from the index, hiding every textual
    // match of it; the agent's own grep must always be the one that runs.
    let run = sb.hook("Grep", json!({ "pattern": "apply_tax" }));
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(run.stderr.is_empty(), "{}", run.stderr);
}

#[test]
fn hook_fails_open_without_an_index() {
    let sb = Sandbox::new("hook-no-index");
    sb.write("src/billing.rs", &common::billing_rs());
    let big = sb.path("src/billing.rs").to_string_lossy().into_owned();
    let run = sb.hook("Read", json!({ "file_path": big }));
    assert_eq!(run.code, 0, "no index must never block the agent");
}

#[test]
fn pack_stays_within_its_token_budget() {
    let sb = Sandbox::indexed("pack");
    let run = sb.tokenix(&["pack", "--budget", "300", "--format", "json"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    let pack: serde_json::Value = serde_json::from_str(&run.stdout).expect("pack JSON");
    let tokens = pack["tokens"].as_u64().expect("tokens");
    assert!(tokens > 0 && tokens <= 300, "budget exceeded: {tokens}");
    assert!(!pack["files"].as_array().expect("files").is_empty());
}

/// Every graph command can draw itself, so the answer can go straight into a PR
/// description, a doc or a Graphviz render.
#[test]
fn graph_commands_export_mermaid_dot_and_html() {
    let sb = Sandbox::indexed("export");

    let mermaid = sb
        .tokenix(&["callers", "apply_tax", "--format", "mermaid"])
        .stdout;
    assert!(mermaid.starts_with("```mermaid"), "{mermaid}");
    assert!(mermaid.contains("invoice_total"), "{mermaid}");

    let dot = sb.tokenix(&["callees", "main", "--format", "dot"]).stdout;
    assert!(dot.starts_with("digraph tokenix"), "{dot}");
    assert!(dot.contains("invoice_total"), "{dot}");

    let out = sb.path("callers.html");
    let run = sb.tokenix(&[
        "callers",
        "apply_tax",
        "--format",
        "html",
        "--output",
        out.to_str().unwrap(),
    ]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    let html = std::fs::read_to_string(&out).expect("html written");
    assert!(
        html.contains("<html") && html.contains("apply_tax"),
        "{html}"
    );

    let deps = sb
        .tokenix(&["deps", "src/main.rs", "--format", "mermaid"])
        .stdout;
    assert!(
        deps.starts_with("```mermaid") || deps.starts_with("No imports"),
        "{deps}"
    );

    // A typo is an error, never a silent text answer.
    let typo = sb.tokenix(&["callers", "apply_tax", "--format", "mermiad"]);
    assert_ne!(typo.code, 0);
    assert!(typo.stderr.contains("mermiad"), "{}", typo.stderr);
    // html is a relation-graph format only.
    let blast = sb.tokenix(&["blast", "--format", "html"]);
    assert_ne!(blast.code, 0);
}

#[test]
fn cycles_finds_import_and_call_cycles_and_checks_ci_exit_code() {
    let sb = Sandbox::new("cycles");
    sb.write("src/a.rs", "mod b;\npub fn a() {}\n");
    sb.write("src/b.rs", "mod c;\npub fn b() {}\n");
    sb.write("src/c.rs", "mod a;\npub fn c() {}\n");
    sb.write(
        "src/calls.rs",
        "pub fn alpha() { beta(); }\npub fn beta() { alpha(); }\npub fn solo() {}\n",
    );
    let index = sb.tokenix(&["index", ".", "--no-embed"]);
    assert_eq!(index.code, 0, "{}", index.stderr);

    let imports = sb.tokenix(&["cycles", "--json"]);
    assert_eq!(imports.code, 0, "{}", imports.stderr);
    let report: serde_json::Value = serde_json::from_str(&imports.stdout).expect("cycles json");
    let cycles = report["imports"].as_array().expect("imports array");
    assert_eq!(cycles.len(), 1, "{report}");
    assert_eq!(cycles[0]["size"], 3, "{report}");
    assert_eq!(
        cycles[0]["nodes"],
        json!(["src/a.rs", "src/b.rs", "src/c.rs"])
    );
    let path = cycles[0]["path"].as_array().expect("path");
    assert_eq!(path.first(), path.last());
    assert!(report.get("calls").is_none(), "{report}");

    let all = sb.tokenix(&["cycles", "--kind", "all", "--json"]);
    assert_eq!(all.code, 0, "{}", all.stderr);
    let report: serde_json::Value = serde_json::from_str(&all.stdout).expect("all json");
    let calls = report["calls"].as_array().expect("calls array");
    assert_eq!(calls.len(), 1, "{report}");
    let nodes = calls[0]["nodes"].to_string();
    assert!(
        nodes.contains("alpha") && nodes.contains("beta"),
        "{report}"
    );
    assert!(!nodes.contains("solo"), "{report}");

    let mermaid = sb.tokenix(&["cycles", "--format", "mermaid"]).stdout;
    assert!(mermaid.starts_with("```mermaid"), "{mermaid}");
    assert!(mermaid.contains("src/a.rs"), "{mermaid}");
    let dot = sb.tokenix(&["cycles", "--format", "dot"]).stdout;
    assert!(dot.starts_with("digraph cycles"), "{dot}");

    let check = sb.tokenix(&["cycles", "--check"]);
    assert_eq!(check.code, 1, "{}", check.stdout);
    assert!(check
        .stdout
        .contains("src/a.rs -> src/b.rs -> src/c.rs -> src/a.rs"));
    assert!(check.stderr.contains("circular dependencies found"));

    let clean = Sandbox::new("cycles-clean");
    clean.write("src/main.rs", "pub fn only() {}\n");
    assert_eq!(clean.tokenix(&["index", ".", "--no-embed"]).code, 0);
    let ok = clean.tokenix(&["cycles", "--check"]);
    assert_eq!(ok.code, 0, "{}", ok.stderr);
    assert!(ok.stdout.contains("no cycles found"), "{}", ok.stdout);
}

/// The MCP server answers the same questions with the same formats.
#[test]
fn mcp_server_answers_ping_with_an_empty_result() {
    let sb = Sandbox::new("mcp-ping");
    let run = sb.tokenix_with_stdin(
        &["mcp"],
        "{\"jsonrpc\":\"2.0\",\"id\":\"a1\",\"method\":\"ping\"}\n",
    );
    let reply: serde_json::Value = serde_json::from_str(run.stdout.trim()).expect("one reply");
    assert_eq!(
        reply,
        serde_json::json!({"jsonrpc": "2.0", "id": "a1", "result": {}})
    );
}

#[test]
fn mcp_graph_tool_answers_with_locations_and_diagrams() {
    let sb = Sandbox::indexed("mcp-graph");
    let call = |name: &str, arguments: serde_json::Value| -> String {
        let req = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": name, "arguments": arguments}
        });
        let run = sb.tokenix_with_stdin(&["mcp"], &format!("{req}\n"));
        let reply: serde_json::Value =
            serde_json::from_str(run.stdout.lines().next().expect("reply")).expect("json");
        reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("no text in {reply}"))
            .to_string()
    };

    let callers = call(
        "tokenix_graph",
        json!({"symbol": "apply_tax", "direction": "callers"}),
    );
    assert!(callers.contains("invoice_total"), "{callers}");
    assert!(
        !callers.contains("items.iter()"),
        "locations, never code: {callers}"
    );

    let transitive = call(
        "tokenix_graph",
        json!({"symbol": "apply_tax", "direction": "callers", "depth": 2}),
    );
    assert!(transitive.contains("main"), "{transitive}");

    let mermaid = call(
        "tokenix_graph",
        json!({"symbol": "apply_tax", "direction": "callers", "format": "mermaid"}),
    );
    assert!(mermaid.starts_with("```mermaid"), "{mermaid}");

    let symbols = call("tokenix_symbols", json!({"query": "apply_tax"}));
    assert!(symbols.contains("src/billing.rs:5-7"), "{symbols}");

    let map = call("tokenix_tokenmap", json!({"top": 3}));
    assert!(map.contains("src/billing.rs"), "{map}");
}

/// `tokenix facts` reads real transcripts: a tool missing in three sessions of
/// this repository, repaired the same way each time, comes out as one line a
/// person can paste — and another repository's sessions are not evidence.
///
/// Unix only: on Windows `dirs::home_dir()` asks the shell API and ignores the
/// environment, so the transcript root cannot be redirected into the sandbox.
#[cfg(all(unix, feature = "forensics"))]
#[test]
fn facts_reports_a_tool_missing_in_three_sessions_with_its_repair() {
    let sb = Sandbox::new("facts");
    let repo = std::fs::canonicalize(&sb.repo).unwrap();
    let projects = sb.home.join(".claude").join("projects");
    let session = |dir: &str, name: &str, cwd: &std::path::Path| {
        let lines = [
            json!({"cwd": cwd, "message": {"content": [
                {"type": "tool_use", "id": "a", "name": "Bash", "input": {"command": "pytest -q"}}
            ]}}),
            json!({"cwd": cwd, "message": {"content": [
                {"type": "tool_result", "tool_use_id": "a",
                 "content": "bash: line 1: pytest: command not found\n"}
            ]}}),
            json!({"cwd": cwd, "message": {"content": [
                {"type": "tool_use", "id": "b", "name": "Bash",
                 "input": {"command": "python -m pytest -q"}}
            ]}}),
            json!({"cwd": cwd, "message": {"content": [
                {"type": "tool_result", "tool_use_id": "b", "content": "4 passed in 0.31s\n"}
            ]}}),
        ];
        let dir = projects.join(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let body: String = lines.iter().map(|l| format!("{l}\n")).collect();
        std::fs::write(dir.join(name), body).unwrap();
    };
    for name in ["one.jsonl", "two.jsonl", "three.jsonl"] {
        session("this-repo", name, &repo);
    }
    // Same failure, different repository: must not be counted here.
    let elsewhere = sb.home.join("elsewhere");
    for name in ["x.jsonl", "y.jsonl", "z.jsonl"] {
        session("other-repo", name, &elsewhere);
    }

    let home = sb.home.to_string_lossy().into_owned();
    let env = [("HOME", home.as_str())];
    let md = sb.tokenix_with_env(&["facts", "--md"], &env);
    assert_eq!(md.code, 0, "{}", md.stderr);
    assert_eq!(
        md.stdout.trim(),
        "- `pytest` is not on PATH here; `python -m pytest` works."
    );

    let run = sb.tokenix_with_env(&["facts", "--json"], &env);
    let report: serde_json::Value = serde_json::from_str(&run.stdout).expect("json");
    assert_eq!(report["scanned_sessions"], 3, "{report}");
    assert_eq!(report["facts"][0]["failed_sessions"], 3, "{report}");

    // Two sessions are evidence, not a fact.
    std::fs::remove_file(projects.join("this-repo").join("three.jsonl")).unwrap();
    let two = sb.tokenix_with_env(&["facts", "--md"], &env);
    assert_eq!(two.stdout.trim(), "", "{}", two.stdout);
}

#[test]
fn filter_explain_resolves_local_trust_and_previews_without_running() {
    let sb = Sandbox::new("filter-explain");
    let run = sb.tokenix(&[
        "filter",
        "explain",
        "cargo test --all",
        "--json",
        "--preview",
    ]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    let report: serde_json::Value = serde_json::from_str(&run.stdout).expect("json");
    assert_eq!(report["effective_command"], "cargo test --all");
    assert_eq!(report["matched"]["name"], "cargo-test");
    assert_eq!(report["matched"]["source"], "bundled");
    let before = report["preview"]["before_tokens"].as_u64().unwrap();
    let after = report["preview"]["after_tokens"].as_u64().unwrap();
    assert!(after < before, "filter must shrink its sample: {report}");

    let help = sb.tokenix(&["filter", "explain", "cargo test --help", "--json"]);
    assert_eq!(help.code, 0, "{}", help.stderr);
    let help_report: serde_json::Value = serde_json::from_str(&help.stdout).expect("json");
    assert_eq!(help_report["bypass"], "help flag");
    assert!(help_report["matched"].is_null());

    sb.write(
        ".tokenix/filters/local.toml",
        "[filters.mytool]\ndescription = \"local demo\"\nmatch_command = \"^mytool\\\\b\"\nstrip_ansi = true\n",
    );
    let untrusted = sb.tokenix(&["filter", "explain", "mytool run", "--json"]);
    assert_eq!(untrusted.code, 0, "{}", untrusted.stderr);
    let untrusted_report: serde_json::Value =
        serde_json::from_str(&untrusted.stdout).expect("json");
    assert_eq!(untrusted_report["untrusted_repo_filters"], true);
    assert!(untrusted_report["matched"].is_null());

    assert_eq!(sb.tokenix(&["trust"]).code, 0);
    let allowed = sb.tokenix(&["filter", "explain", "mytool run", "--json"]);
    assert_eq!(allowed.code, 0, "{}", allowed.stderr);
    let allowed_report: serde_json::Value = serde_json::from_str(&allowed.stdout).expect("json");
    assert_eq!(allowed_report["matched"]["name"], "mytool");
    assert_eq!(allowed_report["matched"]["source"], "local");
    assert_eq!(allowed_report["untrusted_repo_filters"], false);

    let text = sb.tokenix(&["filter", "explain", "cargo test --all", "--preview"]);
    assert_eq!(text.code, 0, "{}", text.stderr);
    assert!(
        text.stdout.contains("cargo-test [bundled]"),
        "{}",
        text.stdout
    );
    assert!(text.stdout.contains("Tokens:"), "{}", text.stdout);
}
