use super::*;

/// A home and a repository of their own, removed when the test ends.
struct Fixture {
    dir: PathBuf,
    env: Env,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("tokenix-harness-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("repo")).unwrap();
        // Loaded files are reported by their real path; macOS links its temp dir.
        let dir = real_path(&dir);
        let (home, repo) = (dir.join("home"), dir.join("repo"));
        let env = Env {
            cwd: repo.clone(),
            root: repo,
            claude: home.join(".claude"),
            codex: home.join(".codex"),
            copilot: home.join(".copilot"),
            opencode: home.join(".config").join("opencode"),
            home,
            window: None,
            vars: HashMap::new(),
        };
        Fixture { dir, env }
    }

    fn write(&self, rel: &str, text: &str) -> &Self {
        let path = self.dir.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
        self
    }

    fn skill(&self, dir: &str, name: &str, extra: &str) -> &Self {
        self.write(
            &format!("{dir}/{name}/SKILL.md"),
            &format!("---\nname: {name}\ndescription: What {name} does\n{extra}---\nbody\n"),
        )
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn files(setup: &Setup) -> Vec<String> {
    let mut names: Vec<String> = setup
        .instructions
        .iter()
        .map(|i| file_name(&i.path))
        .collect();
    names.sort();
    names
}

fn skills(setup: &Setup) -> Vec<&str> {
    let mut names: Vec<&str> = setup.skills.iter().map(|s| s.name.as_str()).collect();
    names.sort();
    names
}

fn finding<'a>(setup: &'a Setup, text: &str) -> Option<&'a Finding> {
    setup.findings.iter().find(|f| f.message.contains(text))
}

#[test]
fn frontmatter_reads_every_way_to_write_a_description() {
    for value in [
        "one two three",
        "\"one two three\"",
        "'one two three'",
        "|\n  one two\n  three",
        ">-\n  one\n  two three",
        "one two\n  three",
    ] {
        let raw = format!("---\nname: x\ndescription: {value}\nuser-invocable: true\n---\nbody");
        let meta = frontmatter(&raw);
        assert_eq!(meta["description"], "one two three", "{value}");
        assert_eq!(meta["user-invocable"], "true");
    }
    assert!(frontmatter("# no frontmatter\n---\n").is_empty());
}

/// Claude Code reads AGENTS.md in place of CLAUDE.md, never both.
#[test]
fn claude_reads_agents_md_only_without_a_claude_md() {
    let f = Fixture::new("agents-md");
    f.write("repo/AGENTS.md", "agents")
        .write("home/.claude/CLAUDE.md", "mine");
    assert_eq!(
        files(&inspect(Agent::ClaudeCode, &f.env)),
        ["AGENTS.md", "CLAUDE.md"]
    );
    f.write("repo/CLAUDE.md", "claude");
    assert_eq!(
        files(&inspect(Agent::ClaudeCode, &f.env)),
        ["CLAUDE.md", "CLAUDE.md"]
    );
}

#[test]
fn claude_counts_imports_and_leaves_scoped_rules_out() {
    let f = Fixture::new("imports");
    f.write(
        "repo/CLAUDE.md",
        "See @docs/a.md, not `@docs/code.md`.\n```\n@docs/code.md\n```\n",
    )
    .write("repo/docs/a.md", "then @b.md")
    .write("repo/docs/b.md", "back to @a.md")
    .write("repo/docs/code.md", "never loaded")
    .write("repo/.claude/rules/always.md", "always")
    .write(
        "repo/.claude/rules/scoped.md",
        "---\npaths:\n  - \"src/**\"\n---\nlater",
    );
    let setup = inspect(Agent::ClaudeCode, &f.env);
    assert_eq!(files(&setup), ["CLAUDE.md", "a.md", "always.md", "b.md"]);

    f.write(
        "repo/.claude/settings.json",
        r#"{"claudeMdExcludes": ["**/rules/always.md"]}"#,
    );
    let setup = inspect(Agent::ClaudeCode, &f.env);
    assert_eq!(files(&setup), ["CLAUDE.md", "a.md", "b.md"]);
}

/// Only what the model sees is a cost: hidden skills, disabled plugins and old
/// cached versions are on disk and in no prompt.
#[test]
fn claude_lists_only_the_skills_the_model_sees() {
    let f = Fixture::new("skills");
    let installed = f.dir.join("home/.claude/plugins/cache/m/on/2");
    let record = serde_json::json!({"plugins": {
        "on@m": [{"scope": "user", "installPath": installed}],
        "off@m": [{"scope": "user", "installPath": f.dir.join("home/.claude/plugins/cache/m/off/1")}],
    }});
    f.skill("home/.claude/skills", "mine", "")
        .skill("home/.claude/skills", "manual", "disable-model-invocation: true\n")
        .skill("home/.claude/skills", "short", "")
        .skill("repo/.claude/skills", "mine", "")
        .skill("repo/.claude/skills", "gone", "")
        .write("repo/.claude/commands/ops/ship.md", "Ship it")
        .skill("home/.claude/skills/synced/bucket", "account", "")
        .skill("home/.claude/plugins/cache/m/on/1/skills", "old", "")
        .skill("home/.claude/plugins/cache/m/on/2/skills", "new", "")
        .skill("home/.claude/plugins/cache/m/off/1/skills", "disabled", "")
        .write("home/.claude/plugins/installed_plugins.json", &record.to_string())
        .write(
            "home/.claude/settings.json",
            r#"{"enabledPlugins": {"on@m": true, "off@m": false}, "skillOverrides": {"short": "name-only", "gone": "on"}}"#,
        )
        .write(
            "repo/.claude/settings.local.json",
            r#"{"skillOverrides": {"gone": "off"}}"#,
        );
    let setup = inspect(Agent::ClaudeCode, &f.env);
    assert_eq!(
        skills(&setup),
        ["account", "mine", "on:new", "ops:ship", "short"]
    );
    let short = setup.skills.iter().find(|s| s.name == "short").unwrap();
    assert_eq!(short.listing, count_tokens("short"));
}

#[test]
fn a_listing_is_capped_only_by_a_budget_we_know() {
    let f = Fixture::new("budget");
    for i in 0..60 {
        let text = format!("---\ndescription: {}\n---\n", "word ".repeat(80));
        f.write(&format!("home/.claude/skills/s{i}/SKILL.md"), &text);
    }
    let setup = inspect(Agent::ClaudeCode, &f.env);
    let full: usize = setup.skills.iter().map(|s| s.listing).sum();
    assert_eq!(setup.listing_tokens(), full, "the window is unknown");
    assert!(finding(&setup, "200k-token window").is_some());

    f.write(
        "home/.claude/settings.json",
        r#"{"env": {"SLASH_COMMAND_TOOL_CHAR_BUDGET": "4000"}}"#,
    );
    let setup = inspect(Agent::ClaudeCode, &f.env);
    assert_eq!(setup.listing_tokens(), 1000);
    assert!(finding(&setup, "over its budget of ~1000").is_some());
}

#[cfg(feature = "forensics")]
#[test]
fn skills_no_session_ran_are_named_with_the_setting_that_shortens_them() {
    let f = Fixture::new("unused");
    f.skill("home/.claude/skills", "by-model", "")
        .skill("home/.claude/skills", "by-user", "")
        .skill("home/.claude/skills", "idle", "");
    let used = concat!(
        r#"{"type":"user","message":{"content":"<command-name>/by-user</command-name>"}}"#,
        "\n",
        r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Skill","input":{"skill":"by-model"}}]}}"#,
    );
    f.write("home/.claude/projects/p/0.jsonl", used);
    for i in 1..9 {
        let path = format!("home/.claude/projects/p/{i}.jsonl");
        f.write(&path, r#"{"type":"assistant","message":{"content":[]}}"#);
    }
    f.write("home/.claude/projects/p/empty.jsonl", r#"{"type":"user"}"#);
    let setup = inspect(Agent::ClaudeCode, &f.env);
    assert!(
        finding(&setup, "not used").is_none(),
        "9 sessions are too few"
    );

    f.write(
        "home/.claude/projects/p/9.jsonl",
        r#"{"type":"assistant","message":{"content":[]}}"#,
    );
    let setup = inspect(Agent::ClaudeCode, &f.env);
    let found = finding(&setup, "not used in the last 10 sessions: idle").unwrap();
    assert!(
        found
            .fix
            .ends_with(r#"{"skillOverrides":{"idle":"name-only"}}"#),
        "{}",
        found.fix
    );
    assert!(found.saves > 0);
}

#[test]
fn hooks_that_cannot_work_or_run_twice_are_reported() {
    let f = Fixture::new("hooks");
    let tokenix =
        r#"{"matcher": "Bash", "hooks": [{"type": "command", "command": "tokenix hook"}]}"#;
    let plugin = f.dir.join("p");
    let record = serde_json::json!({"plugins": {"p@m": [{"installPath": plugin}]}});
    f.write(
        "p/hooks/hooks.json",
        &format!(r#"{{"hooks": {{"PreToolUse": [{tokenix}]}}}}"#),
    )
    .write(
        "home/.claude/plugins/installed_plugins.json",
        &record.to_string(),
    )
    .write("repo/ok.sh", "")
    .write(
        "home/.claude/settings.json",
        &format!(
            r#"{{"enabledPlugins": {{"p@m": true}}, "hooks": {{
                    "PreToolUse": [{tokenix}, {{"hooks": [{{"type": "prompt", "prompt": "ok?"}}]}}],
                    "Stop": [{{"hooks": [
                        {{"type": "command", "command": "\"$CLAUDE_PROJECT_DIR/ok.sh\" now"}},
                        {{"type": "command", "command": "$CLAUDE_PROJECT_DIR/gone.sh"}},
                        {{"type": "command", "command": "/bin/$X/unknown"}}
                    ]}}]
                }}}}"#
        ),
    );
    let setup = inspect(Agent::ClaudeCode, &f.env);
    assert!(finding(&setup, "hook is not installed").is_none());
    assert!(finding(&setup, "PreToolUse (Bash) hook runs twice").is_some());
    assert!(finding(&setup, "PreToolUse hook asks a model").is_some());
    let missing: Vec<_> = setup
        .findings
        .iter()
        .filter(|f| f.message.contains("does not exist"))
        .collect();
    assert_eq!(missing.len(), 1);
    assert!(missing[0].message.ends_with("$CLAUDE_PROJECT_DIR/gone.sh"));

    f.write("repo/.claude/settings.json", r#"{"disableAllHooks": true}"#);
    let setup = inspect(Agent::ClaudeCode, &f.env);
    assert!(finding(&setup, "disableAllHooks").is_some());
    assert_eq!(setup.hook_count(), 0);
}

#[test]
fn tool_search_can_be_off_in_the_shell_or_in_settings() {
    let mut f = Fixture::new("tool-search");
    assert_eq!(claude_loads_schemas_upfront(&f.env), None);
    f.env
        .vars
        .insert("ENABLE_TOOL_SEARCH".into(), "false".into());
    assert_eq!(
        claude_loads_schemas_upfront(&f.env),
        Some("ENABLE_TOOL_SEARCH")
    );
    f.write(
        "home/.claude/settings.json",
        r#"{"env": {"ENABLE_TOOL_SEARCH": "auto"}}"#,
    );
    assert_eq!(claude_loads_schemas_upfront(&f.env), None);
}

#[test]
fn codex_follows_its_overrides_limits_and_switches() {
    let f = Fixture::new("codex");
    f.write("repo/AGENTS.md", &"é".repeat(30_000))
        .write("home/.codex/AGENTS.md", "base")
        .write("home/.codex/AGENTS.override.md", "override")
        .write(
            "home/.codex/config.toml",
            "[[skills.config]]\nname = \"off\"\nenabled = false\n",
        )
        .skill("repo/.agents/skills", "on", "")
        .skill("repo/.agents/skills", "off", "")
        .skill("home/.agents/skills", "explicit", "")
        .write(
            "home/.agents/skills/explicit/agents/openai.yaml",
            "policy:\n  allow_implicit_invocation: false\n",
        );
    let setup = inspect(Agent::Codex, &f.env);
    assert_eq!(files(&setup), ["AGENTS.md", "AGENTS.override.md"]);
    assert_eq!(skills(&setup), ["on"]);
    assert!(finding(&setup, "60000 bytes and Codex reads the first 32768").is_some());
    let project = setup
        .instructions
        .iter()
        .find(|i| i.path.ends_with("AGENTS.md"));
    assert_eq!(
        project.unwrap().tokens,
        32_768 / 2 / 4,
        "only what is sent counts"
    );
}

/// Copilot merges every instruction file, so a copy is paid for twice.
#[test]
fn copilot_pays_twice_for_a_copied_file() {
    let f = Fixture::new("copilot");
    let text = (0..30)
        .map(|i| format!("Rule number {i}: keep it short\n"))
        .collect::<String>();
    f.write("repo/AGENTS.md", &text)
        .write("repo/CLAUDE.md", &text)
        .write(
            "repo/.github/instructions/ts.instructions.md",
            "---\napplyTo: \"**/*.ts\"\n---\nx",
        )
        .skill("repo/.github/skills", "kept", "")
        .skill("home/.copilot/skills", "Dropped", "")
        .write(
            "home/.copilot/settings.json",
            r#"{"disabledSkills": ["dropped"]}"#,
        );
    let setup = inspect(Agent::Copilot, &f.env);
    assert_eq!(files(&setup), ["AGENTS.md", "CLAUDE.md"]);
    assert_eq!(skills(&setup), ["kept"]);
    assert!(finding(&setup, "loaded twice").unwrap().saves >= 200);
    // Claude Code reads one of the two, so there is nothing to fix there.
    let claude = inspect(Agent::ClaudeCode, &f.env);
    assert!(finding(&claude, "loaded twice").is_none());
}

#[test]
fn opencode_prefers_agents_md_and_honours_skill_permissions() {
    let f = Fixture::new("opencode");
    f.write("repo/AGENTS.md", "agents")
        .write("repo/CLAUDE.md", "claude")
        .write("home/.claude/CLAUDE.md", "global")
        .skill("repo/.opencode/skills", "docs", "")
        .skill("repo/.claude/skills", "internal-db", "")
        .skill(
            "home/.agents/skills",
            "manual",
            "disable-model-invocation: true\n",
        )
        .write(
            "repo/.agents/skills/nodesc/SKILL.md",
            "---\nname: nodesc\n---\nbody",
        )
        .write(
            "repo/opencode.json",
            r#"{"permission": {"skill": {"*": "allow", "internal-*": "deny"}}}"#,
        );
    let setup = inspect(Agent::OpenCode, &f.env);
    assert_eq!(files(&setup), ["AGENTS.md", "CLAUDE.md"]);
    assert_eq!(skills(&setup), ["docs"]);
}
