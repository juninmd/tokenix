//! Unified interactive shell for tokenix's human commands, opened by a bare
//! `tokenix` (or `tokenix filter`) in a TTY. One persistent window with every tab
//! in a sidebar (a bar on top when the terminal is small) — move with ← / → (or
//! Tab) and never re-type a command; `Ctrl+P` finds any tab or action, `1`–`4`
//! jump between the Overview · Code · Savings · Health sections, `T` changes the
//! theme and `?` lists the keys of the current tab. It opens on the Stats dashboard
//! (wordmark, version, next steps, hook status, index summary). Report commands (Doctor, Gain, Tokenmap) self-execute the binary and
//! show their output in a scrollable pane; Index runs in the foreground with live
//! progress and returns here; Filters is a three-pane browser (groups · filters ·
//! live input→output preview) so nothing needs a deeper drill level.

use std::cell::Cell;
use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use anyhow::Result;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Clear, ListItem, ListState, Paragraph, Wrap};
use ratatui::{DefaultTerminal, Frame};

use crate::filters::{self, ActiveFilter};

mod explorer;
mod palette;
mod theme;
mod widgets;

use palette::{Action, Outcome, Palette};
use theme::Theme;
use widgets::{list_widget, panel};

use crate::NO_TUI_ENV;

/// A tab of the shell. Also the target a direct command redirects to, so
/// `tokenix doctor` and the Doctor tab are one interface, not two.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Cmd {
    Stats,
    Symbols,
    Modules,
    Blast,
    Pack,
    Tokenmap,
    Gain,
    Usage,
    Filters,
    Studio,
    Discover,
    Doctor,
    Audit,
}

impl Cmd {
    /// Tab order. Tabs are grouped by purpose (see `SECTIONS`) and the groups
    /// are contiguous, so ← / → walks them in order.
    const ALL: [Cmd; 13] = [
        Cmd::Stats,
        Cmd::Symbols,
        Cmd::Modules,
        Cmd::Blast,
        Cmd::Pack,
        Cmd::Tokenmap,
        Cmd::Gain,
        Cmd::Usage,
        Cmd::Filters,
        Cmd::Studio,
        Cmd::Discover,
        Cmd::Doctor,
        Cmd::Audit,
    ];

    /// Section titles, in the order of `ALL`; `1`–`4` jump to a section.
    const SECTIONS: [&'static str; 4] = ["Overview", "Code", "Savings", "Health"];

    /// Index into `SECTIONS`.
    fn section(self) -> usize {
        match self {
            Cmd::Stats => 0,
            Cmd::Symbols | Cmd::Modules | Cmd::Blast | Cmd::Pack | Cmd::Tokenmap => 1,
            Cmd::Gain | Cmd::Usage | Cmd::Filters | Cmd::Studio | Cmd::Discover => 2,
            Cmd::Doctor | Cmd::Audit => 3,
        }
    }

    fn index(self) -> usize {
        Cmd::ALL.iter().position(|&c| c == self).unwrap_or(0)
    }

    fn title(self) -> &'static str {
        match self {
            Cmd::Stats => "Stats",
            Cmd::Symbols => "Symbols",
            Cmd::Modules => "Modules",
            Cmd::Blast => "Blast",
            Cmd::Pack => "Pack",
            Cmd::Filters => "Filters",
            Cmd::Studio => "Studio",
            Cmd::Gain => "Gain",
            Cmd::Usage => "Usage",
            Cmd::Doctor => "Doctor",
            Cmd::Tokenmap => "Tokenmap",
            Cmd::Discover => "Discover",
            Cmd::Audit => "Audit",
        }
    }

    /// Report commands render captured output from self-executing the binary.
    fn argv(self) -> Option<&'static [&'static str]> {
        match self {
            Cmd::Doctor => Some(&["doctor"]),
            Cmd::Tokenmap => Some(&["tokenmap"]),
            Cmd::Discover => Some(&["discover"]),
            Cmd::Audit => Some(&["prompt-audit"]),
            Cmd::Modules => Some(&["modules"]),
            _ => None,
        }
    }
}

/// Refs the Blast tab diffs against (`s` cycles).
const BLAST_REFS: [&str; 3] = ["HEAD", "HEAD~1", "origin/main"];
/// Token budgets and profiles the Pack tab cycles (`b` / `p`).
const PACK_BUDGETS: [usize; 5] = [2_000, 4_000, 8_000, 16_000, 32_000];
const PACK_PROFILES: [&str; 5] = ["plan", "debug", "review", "audit", "security"];

/// A named bucket of filters (a tool prefix, or a source).
struct Group {
    label: String,
    idxs: Vec<usize>,
}

struct AgentStatus {
    name: &'static str,
    installed: bool,
    scope: String,
}

/// Cached gain data for the Gain tab (project or all-projects aggregate).
struct GainView {
    stats: crate::gain::GainStats,
    projects: Vec<(String, i64, usize, usize)>,
}

#[derive(Clone, Copy, PartialEq)]
enum GroupMode {
    Tool,
    Source,
}

#[derive(Clone, Copy, PartialEq)]
enum Pane {
    Groups,
    Filters,
}

/// Left/right focus on the Studio tab: the recordings list or the saved
/// filter TOMLs.
#[derive(Clone, Copy, PartialEq)]
enum StudioPane {
    Recordings,
    Saved,
}

/// One row in the Studio candidate list: a command that was recorded and/or is a
/// token sink, with the data the UI badges read (`✓` filtered, `⚠` unfiltered
/// waste, `●` recorded only).
#[derive(Clone)]
struct StudioRow {
    base: String,
    captures: usize,
    bytes: u64,
    wasted: i64,
    has_filter: bool,
    has_recording: bool,
}

struct Shell {
    cmd: Cmd,
    // Filters page ---------------------------------------------------------
    filters: Vec<ActiveFilter>,
    tool_groups: Vec<Group>,
    source_groups: Vec<Group>,
    gmode: GroupMode,
    pane: Pane,
    g_sel: usize,
    sel_group: usize,
    f_sel: usize,
    search: String,
    searching: bool,
    samples: HashMap<String, String>,
    // Dashboard ------------------------------------------------------------
    agents: Vec<AgentStatus>,
    index_stats: Option<(i64, i64, i64)>,
    /// Selected action on the Stats dashboard (0 = index, 1 = install hooks,
    /// 2 = install binary on PATH).
    stats_sel: usize,
    /// Install is armed and awaiting an Enter confirm.
    stats_confirm: bool,
    stats_msg: Option<String>,
    /// Why the last install action failed, one reason per line.
    stats_errors: Vec<String>,
    // Gain page ------------------------------------------------------------
    gain_cache: Option<GainView>,
    /// In-flight background gain computation (async so the UI never freezes
    /// while `compute_gain`/`compute_global_gain` runs).
    gain_rx: Option<Receiver<GainView>>,
    gain_global: bool,
    /// Frame counter for the loading spinner shared by every async tab.
    spinner: usize,
    // Studio tab (record → preview → generate filters) ---------------------
    /// Project root, reused by the recordings calls and the foreground
    /// `filter generate` drop-out.
    repo_root: PathBuf,
    studio_pane: StudioPane,
    studio_rec_sel: usize,
    /// Memo for `studio_candidates` (see its doc comment).
    studio_cache: std::cell::RefCell<Option<(std::time::Instant, Vec<StudioRow>)>>,
    studio_saved_sel: usize,
    studio_msg: Option<String>,
    /// Arms the `x` delete of the selected saved filter (second press confirms).
    studio_confirm_delete: bool,
    /// Set to a base command to run `filter generate` in the foreground (mirrors
    /// `request_index`); consumed by the event loop after it drops the alt-screen.
    request_generate: Option<String>,
    // Usage tab (spend analytics, dynamic argv) ---------------------------
    usage_group: usize,
    usage_global: bool,
    // Report / install pages ----------------------------------------------
    reports: HashMap<usize, String>,
    /// In-flight background report capture: `(tab index, channel)`. Report tabs
    /// self-execute the binary; doing it on a worker thread keeps the UI live and
    /// lets the shared spinner animate instead of freezing the whole shell.
    report_rx: Option<(usize, Receiver<String>)>,
    // Code tabs ------------------------------------------------------------
    explorer: explorer::Explorer,
    /// Blast: index into `BLAST_REFS`, and the caller hops to follow.
    blast_ref: usize,
    blast_depth: usize,
    /// Pack: index into `PACK_BUDGETS` / `PACK_PROFILES`, and `--changed`.
    pack_budget: usize,
    pack_profile: usize,
    pack_changed: bool,
    /// Why the index needs a refresh (`None` = fresh, or not indexed at all).
    index_stale: Option<String>,
    help: bool,
    theme: Theme,
    /// The open command palette, if any.
    palette: Option<Palette>,
    /// One-line result of the last copy / action on a report tab.
    report_msg: Option<String>,
    scroll: u16,
    /// Max scroll offset for the pane drawn last frame (content rows − inner
    /// height). Set during render, read by the key handlers to bound `scroll`
    /// so tiny terminals can't scroll past the end into a blank pane.
    max_scroll: Cell<u16>,
    request_index: bool,
}

/// What a direct command carries into the shell. Keeping this a struct means a
/// new redirect adds a field instead of another `run_*` entry point.
#[derive(Clone, Copy)]
pub struct Entry {
    pub tab: Cmd,
    /// Usage tab breakdown: index into daily|model|blocks|project|session.
    pub usage_group: usize,
    /// All-projects scope (`--all-projects`, `--global`).
    pub global: bool,
}

impl Default for Entry {
    fn default() -> Self {
        Entry {
            tab: Cmd::Stats,
            usage_group: 0,
            global: false,
        }
    }
}

impl Entry {
    pub fn tab(tab: Cmd) -> Self {
        Entry {
            tab,
            ..Entry::default()
        }
    }
}

/// True when this process may replace plain output with the shell: stdout is a
/// terminal and nothing asked for machine-readable or captured output.
/// Every direct command routes through here, so there is exactly one rule.
pub fn should_open(machine_output: bool) -> bool {
    use std::io::IsTerminal;
    let disabled = std::env::var(NO_TUI_ENV).is_ok_and(|v| !v.is_empty() && v != "0");
    !machine_output && !disabled && std::io::stdout().is_terminal()
}

/// Open the shell on the Stats dashboard. Used by bare `tokenix` and `tokenix filter`.
pub fn run() -> Result<()> {
    run_entry(Entry::default())
}

pub fn run_entry(entry: Entry) -> Result<()> {
    let mut shell = new_shell(entry);
    let mut terminal = ratatui::init();
    // A panic inside the event loop or a draw would otherwise leave the terminal
    // in raw mode on the alternate screen, with the backtrace invisible.
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        ratatui::restore();
        previous_hook(info);
    }));
    let res = shell.event_loop(&mut terminal);
    let _ = std::panic::take_hook();
    ratatui::restore();
    res
}

fn new_shell(entry: Entry) -> Shell {
    let filters = filters::load_active_filters();
    let tool_groups = group_by(&filters, |f| tool_of(&f.name).to_string());
    let source_groups = group_by(&filters, |f| f.source.to_string());
    let cwd = std::env::current_dir().unwrap_or_default();
    let proj_root = crate::store::find_project_root(&cwd);
    Shell {
        cmd: entry.tab,
        filters,
        tool_groups,
        source_groups,
        gmode: GroupMode::Tool,
        pane: Pane::Groups,
        g_sel: 0,
        sel_group: 0,
        f_sel: 0,
        search: String::new(),
        searching: false,
        samples: filters::sample_inputs(),
        agents: detect_agents(),
        index_stats: read_index_stats(),
        stats_sel: 0,
        stats_confirm: false,
        stats_msg: None,
        stats_errors: Vec::new(),
        usage_group: entry.usage_group,
        usage_global: entry.global,
        gain_cache: None,
        gain_rx: None,
        gain_global: entry.global,
        spinner: 0,
        repo_root: proj_root.clone(),
        studio_pane: StudioPane::Recordings,
        studio_rec_sel: 0,
        studio_cache: std::cell::RefCell::new(None),
        studio_saved_sel: 0,
        studio_msg: None,
        studio_confirm_delete: false,
        request_generate: None,
        reports: HashMap::new(),
        report_rx: None,
        explorer: explorer::Explorer::new(proj_root.clone()),
        blast_ref: 0,
        blast_depth: 2,
        pack_budget: 2,
        pack_profile: 0,
        pack_changed: false,
        index_stale: read_index_staleness(&proj_root),
        help: false,
        theme: Theme::detect(),
        palette: None,
        report_msg: None,
        scroll: 0,
        max_scroll: Cell::new(0),
        request_index: false,
    }
}

impl Shell {
    /// Spawn whatever the current tab needs and collect whatever finished.
    ///
    /// Returns `true` while background work is still in flight, which is what
    /// drives both the spinner poll below and the headless doc renderer — the
    /// renderer pumps until this goes quiet so it captures content instead of a
    /// loading frame.
    fn pump(&mut self) -> bool {
        if self.cmd == Cmd::Symbols {
            self.explorer.ensure_loaded();
        }
        self.ensure_report();
        self.ensure_gain();

        // Collect a finished background report capture, if any.
        let polled = self.report_rx.as_ref().map(|(i, rx)| (*i, rx.try_recv()));
        match polled {
            Some((idx, Ok(body))) => {
                // The blank lines that set a command apart in a terminal.
                self.reports
                    .insert(idx, body.trim_start_matches('\n').to_string());
                self.report_rx = None;
            }
            // The capture thread died without sending: stop the spinner so the
            // tab can be requested again.
            Some((_, Err(std::sync::mpsc::TryRecvError::Disconnected))) => {
                self.report_rx = None;
            }
            _ => {}
        }

        // Collect a finished background gain computation, if any.
        let done = self.gain_rx.as_ref().and_then(|rx| rx.try_recv().ok());
        if let Some(view) = done {
            self.gain_cache = Some(view);
            self.gain_rx = None;
        }

        self.report_rx.is_some() || self.gain_rx.is_some()
    }

    fn event_loop(&mut self, terminal: &mut DefaultTerminal) -> Result<()> {
        loop {
            // While any background work runs, poll so the shared spinner animates;
            // otherwise block until the next key.
            let loading = self.pump();

            terminal.draw(|f| self.draw(f))?;
            let timeout = if loading {
                Duration::from_millis(120)
            } else {
                Duration::from_secs(3600)
            };
            if !event::poll(timeout)? {
                if loading {
                    self.spinner = self.spinner.wrapping_add(1);
                }
                continue;
            }
            let Event::Key(key) = event::read()? else {
                continue;
            };
            if key.kind != KeyEventKind::Press {
                continue;
            }

            if self.on_key(key) {
                return Ok(());
            }

            // Index runs in the foreground with live progress: drop out of the
            // alt screen, run it, wait for a keypress, then resume the TUI.
            if self.request_index {
                self.request_index = false;
                ratatui::restore();
                run_index_foreground();
                *terminal = ratatui::init();
                self.index_stats = read_index_stats();
                self.index_stale = read_index_staleness(&self.repo_root);
                self.explorer.reload();
                // Code reports were computed against the old index, and an
                // in-flight capture would land in the cache after this clear.
                self.reports.clear();
                self.report_rx = None;
                self.stats_msg = Some("Index updated.".to_string());
            }

            // `filter generate` is interactive (AI-CLI pick, sample preview, save,
            // optional PR), so it runs in the foreground like Index: drop the alt
            // screen, reuse the CLI flow, wait for a keypress, then resume.
            if let Some(base) = self.request_generate.take() {
                ratatui::restore();
                if let Err(e) = crate::cmd_filter::cmd_filter_generate(Some(base), &self.repo_root)
                {
                    eprintln!("filter generate failed: {e}");
                }
                println!("\nPress Enter to return to the dashboard…");
                let _ = std::io::stdin().read_line(&mut String::new());
                *terminal = ratatui::init();
                self.reload_filters();
                self.studio_msg = Some("Filter generation finished.".to_string());
            }
        }
    }

    /// Handle one key press; `true` quits.
    fn on_key(&mut self, key: KeyEvent) -> bool {
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('c') => return true,
                KeyCode::Char('p') => {
                    self.help = false;
                    self.palette = match self.palette {
                        Some(_) => None,
                        None => Some(Palette::default()),
                    };
                }
                _ => {}
            }
            return false;
        }

        if let Some(palette) = &mut self.palette {
            match palette.key(key.code) {
                Outcome::Stay => {}
                Outcome::Close => self.palette = None,
                Outcome::Run(action) => {
                    self.palette = None;
                    return self.run_action(action);
                }
            }
            return false;
        }

        self.report_msg = None;

        // The help overlay swallows the key that closes it.
        if self.help {
            self.help = false;
            return false;
        }

        // Symbols filter capture owns all keys while active.
        if self.cmd == Cmd::Symbols && self.explorer.searching {
            self.explorer.key_search(key.code);
            return false;
        }

        // Search capture (Filters tab) owns all keys while active.
        if self.searching {
            match key.code {
                KeyCode::Esc => {
                    self.search.clear();
                    self.searching = false;
                }
                KeyCode::Enter => self.searching = false,
                KeyCode::Backspace => {
                    self.search.pop();
                }
                KeyCode::Char(c) => self.search.push(c),
                _ => {}
            }
            self.pane = Pane::Filters;
            self.clamp();
            return false;
        }

        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => return true,
            KeyCode::Char(':') => self.palette = Some(Palette::default()),
            KeyCode::Char('T') => self.next_theme(),
            KeyCode::Left => self.switch_tab(-1),
            KeyCode::Right => self.switch_tab(1),
            KeyCode::Char('?') => self.help = true,
            KeyCode::Char(d @ '1'..='4') => self.jump_section(d as usize - '1' as usize),
            // Tab toggles the two-pane Filters focus; elsewhere it
            // advances tabs.
            KeyCode::Tab | KeyCode::BackTab if self.cmd == Cmd::Filters => self.toggle_pane(),
            KeyCode::Tab | KeyCode::BackTab if self.cmd == Cmd::Symbols => {
                self.explorer.key(key.code)
            }
            KeyCode::Tab | KeyCode::BackTab if self.cmd == Cmd::Studio => {
                self.studio_pane = match self.studio_pane {
                    StudioPane::Recordings => StudioPane::Saved,
                    StudioPane::Saved => StudioPane::Recordings,
                };
                self.studio_confirm_delete = false;
            }
            KeyCode::Tab => self.switch_tab(1),
            KeyCode::BackTab => self.switch_tab(-1),
            _ => match self.cmd {
                Cmd::Stats => self.key_stats(key.code),
                Cmd::Filters => self.key_filters(key.code),
                Cmd::Studio => self.key_studio(key.code),
                Cmd::Symbols => self.explorer.key(key.code),
                Cmd::Blast => self.key_blast(key.code),
                Cmd::Pack => self.key_pack(key.code),
                Cmd::Gain => self.key_gain(key.code),
                Cmd::Usage => self.key_usage(key.code),
                _ => self.key_scroll(key.code),
            },
        }
        false
    }

    /// Run a palette entry; `true` quits.
    fn run_action(&mut self, action: Action) -> bool {
        match action {
            Action::Open(cmd) => self.go_to(cmd),
            Action::Index => self.request_index = true,
            Action::Theme => self.next_theme(),
            Action::Help => self.help = true,
            Action::Quit => return true,
            Action::Copy if self.argv_tab() => self.copy_report(),
            Action::Copy => self.report_msg = Some("this tab has no report to copy".to_string()),
            Action::Refresh => match self.cmd {
                Cmd::Stats => {
                    self.agents = detect_agents();
                    self.index_stats = read_index_stats();
                    self.index_stale = read_index_staleness(&self.repo_root);
                }
                Cmd::Symbols => self.explorer.reload(),
                Cmd::Gain => self.key_gain(KeyCode::Char('r')),
                Cmd::Filters | Cmd::Studio => self.reload_filters(),
                _ => self.reload_report(),
            },
        }
        false
    }

    fn next_theme(&mut self) {
        self.theme = self.theme.next();
        self.theme.save();
        self.report_msg = Some(format!("theme: {}", self.theme.name()));
    }

    fn switch_tab(&mut self, dir: i32) {
        let cur = self.cmd.index() as i32;
        let next = (cur + dir).rem_euclid(Cmd::ALL.len() as i32) as usize;
        self.go_to(Cmd::ALL[next]);
    }

    fn go_to(&mut self, cmd: Cmd) {
        self.cmd = cmd;
        self.scroll = 0;
        self.searching = false;
        self.search.clear();
        self.report_msg = None;
        self.disarm();
    }

    /// Jump to the first tab of a section (`1`–`4`).
    fn jump_section(&mut self, section: usize) {
        if let Some(&first) = Cmd::ALL.iter().find(|c| c.section() == section) {
            self.go_to(first);
        }
    }

    /// Re-read the filter set from disk after the shell itself changed it
    /// (Studio generate / delete). Without this the Filters tab keeps listing a
    /// deleted filter — and previewing it against a file that no longer exists
    /// — and never shows a filter the user just generated.
    fn reload_filters(&mut self) {
        self.filters = filters::load_active_filters();
        self.tool_groups = group_by(&self.filters, |f| tool_of(&f.name).to_string());
        self.source_groups = group_by(&self.filters, |f| f.source.to_string());
        self.samples = filters::sample_inputs();
        self.g_sel = 0;
        self.sel_group = 0;
        self.f_sel = 0;
        self.clamp();
    }

    /// Drop every armed "press again to confirm" state.
    ///
    /// These guard irreversible actions (writing `[REDACTED]` across transcript
    /// files, deleting a saved filter, installing hooks). Leaving one armed
    /// while the user is on another tab turns the *first* keypress after they
    /// come back into the destructive one, with no visible prompt on screen.
    /// True on the tabs that render a captured command (`argv`/`dyn_argv`).
    fn argv_tab(&self) -> bool {
        self.cmd.argv().is_some() || self.dyn_argv().is_some()
    }

    fn disarm(&mut self) {
        self.stats_confirm = false;
        self.studio_confirm_delete = false;
    }

    fn toggle_pane(&mut self) {
        self.pane = match self.pane {
            Pane::Groups => Pane::Filters,
            Pane::Filters => Pane::Groups,
        };
    }

    /// Lazily capture report output the first time its tab is shown, on a worker
    /// thread so the UI stays live (the shared spinner animates meanwhile). Tabs
    /// with state (Usage group/scope) build their argv dynamically.
    fn ensure_report(&mut self) {
        let idx = self.cmd.index();
        if self.reports.contains_key(&idx) {
            return;
        }
        // Already capturing this tab — let it finish.
        if matches!(&self.report_rx, Some((i, _)) if *i == idx) {
            return;
        }
        let argv: Vec<String> = if let Some(args) = self.dyn_argv() {
            args
        } else if let Some(args) = self.cmd.argv() {
            args.iter().map(|s| s.to_string()).collect()
        } else {
            return;
        };
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(capture_owned(&argv));
        });
        self.report_rx = Some((idx, rx));
    }

    /// Drop any cached report for the current tab and cancel an in-flight capture
    /// so the next frame kicks off a fresh async load.
    fn refresh_report(&mut self) {
        let idx = self.cmd.index();
        self.reports.remove(&idx);
        if matches!(&self.report_rx, Some((i, _)) if *i == idx) {
            self.report_rx = None;
        }
    }

    /// Per-tab dynamic argv for report tabs whose output depends on UI state.
    fn dyn_argv(&self) -> Option<Vec<String>> {
        match self.cmd {
            Cmd::Usage => {
                let group =
                    ["daily", "model", "blocks", "project", "session"][self.usage_group % 5];
                let mut v = vec!["usage".to_string(), group.to_string()];
                if self.usage_global {
                    v.push("--all-projects".to_string());
                }
                Some(v)
            }
            Cmd::Blast => Some(vec![
                "blast".to_string(),
                "--since".to_string(),
                BLAST_REFS[self.blast_ref % BLAST_REFS.len()].to_string(),
                "--depth".to_string(),
                self.blast_depth.to_string(),
            ]),
            Cmd::Pack => {
                let mut v = vec![
                    "pack".to_string(),
                    "--budget".to_string(),
                    PACK_BUDGETS[self.pack_budget % PACK_BUDGETS.len()].to_string(),
                    "--profile".to_string(),
                    PACK_PROFILES[self.pack_profile % PACK_PROFILES.len()].to_string(),
                ];
                if self.pack_changed {
                    v.push("--changed".to_string());
                }
                Some(v)
            }
            _ => None,
        }
    }

    fn key_usage(&mut self, code: KeyCode) {
        match code {
            KeyCode::Char('s') => {
                self.usage_group = (self.usage_group + 1) % 5;
                self.refresh_report();
                self.scroll = 0;
            }
            KeyCode::Char('a') => {
                self.usage_global = !self.usage_global;
                self.refresh_report();
                self.scroll = 0;
            }
            KeyCode::Char('r') => {
                self.refresh_report();
                self.scroll = 0;
            }
            _ => self.key_scroll(code),
        }
    }

    fn key_blast(&mut self, code: KeyCode) {
        match code {
            KeyCode::Char('s') => {
                self.blast_ref = (self.blast_ref + 1) % BLAST_REFS.len();
                self.reload_report();
            }
            KeyCode::Char('d') => {
                self.blast_depth = self.blast_depth % 4 + 1;
                self.reload_report();
            }
            _ => self.key_scroll(code),
        }
    }

    fn key_pack(&mut self, code: KeyCode) {
        match code {
            KeyCode::Char('b') => {
                self.pack_budget = (self.pack_budget + 1) % PACK_BUDGETS.len();
                self.reload_report();
            }
            KeyCode::Char('p') => {
                self.pack_profile = (self.pack_profile + 1) % PACK_PROFILES.len();
                self.reload_report();
            }
            KeyCode::Char('c') => {
                self.pack_changed = !self.pack_changed;
                self.reload_report();
            }
            _ => self.key_scroll(code),
        }
    }

    /// A report option changed: refetch from the top.
    fn reload_report(&mut self) {
        self.refresh_report();
        self.scroll = 0;
        self.report_msg = None;
    }

    /// Compute gain data the first time the Gain tab is shown (or after a toggle
    /// that changed the project scope cleared the cache).
    fn ensure_gain(&mut self) {
        if self.cmd != Cmd::Gain || self.gain_cache.is_some() || self.gain_rx.is_some() {
            return;
        }
        let global = self.gain_global;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let view = if global {
                let g = crate::gain::compute_global_gain();
                GainView {
                    stats: g.aggregate,
                    projects: g.projects,
                }
            } else {
                let cwd = std::env::current_dir().unwrap_or_default();
                let root = crate::store::find_project_root(&cwd);
                GainView {
                    stats: crate::gain::compute_gain(&root),
                    projects: Vec::new(),
                }
            };
            let _ = tx.send(view);
        });
        self.gain_rx = Some(rx);
    }

    fn key_gain(&mut self, code: KeyCode) {
        match code {
            KeyCode::Char('a') => {
                self.gain_global = !self.gain_global;
                self.gain_cache = None;
                self.gain_rx = None;
                self.scroll = 0;
            }
            KeyCode::Char('r') => {
                self.gain_cache = None;
                self.gain_rx = None;
                self.scroll = 0;
            }
            _ => self.key_scroll(code),
        }
    }

    // ── Studio tab (record → preview → generate) ─────────────────────────

    /// Captured recordings for this repo, biggest first: `(base_cmd, captures, bytes)`.
    fn studio_recordings(&self) -> Vec<(String, usize, u64)> {
        crate::recordings::summary(&self.repo_root)
    }

    /// True when an active filter already targets `base` (loose match: exact
    /// name, a `match_command` mentioning the base, or a base extending the name).
    fn base_filtered(&self, base: &str) -> bool {
        self.filters.iter().any(|f| {
            f.name == base
                || f.filter.match_command.contains(base)
                || base.starts_with(f.name.as_str())
        })
    }

    /// The Studio candidate list: recordings unioned with unfiltered token sinks
    /// (`cmd_filter::suggest_filters`). Sorted so the biggest *unfiltered waste*
    /// floats to the top, then heaviest recordings — both render and the key
    /// handler iterate this so selection stays in sync.
    /// Memoized: the uncached body walks the recordings directory and parses the
    /// whole hook log (up to ~10 MB of NDJSON), and it used to run inside
    /// `terminal.draw` — on every keypress and on every 120 ms poll tick while
    /// any background scan was in flight, freezing the event loop each time.
    fn studio_candidates(&self) -> Vec<StudioRow> {
        const TTL: std::time::Duration = std::time::Duration::from_millis(1500);
        if let Ok(cache) = self.studio_cache.try_borrow() {
            if let Some((at, rows)) = cache.as_ref() {
                if at.elapsed() < TTL {
                    return rows.clone();
                }
            }
        }
        let rows = self.studio_candidates_uncached();
        if let Ok(mut cache) = self.studio_cache.try_borrow_mut() {
            *cache = Some((std::time::Instant::now(), rows.clone()));
        }
        rows
    }

    /// Drop the memo so the next draw reflects a just-started/stopped recording
    /// or a deleted capture instead of waiting out the TTL.
    fn invalidate_studio_cache(&self) {
        if let Ok(mut cache) = self.studio_cache.try_borrow_mut() {
            *cache = None;
        }
    }

    fn studio_candidates_uncached(&self) -> Vec<StudioRow> {
        let mut rows: HashMap<String, StudioRow> = HashMap::new();
        for (base, captures, bytes) in self.studio_recordings() {
            rows.insert(
                base.clone(),
                StudioRow {
                    base,
                    captures,
                    bytes,
                    wasted: 0,
                    has_filter: false,
                    has_recording: true,
                },
            );
        }
        for s in crate::cmd_filter::suggest_filters(&self.repo_root, &self.filters) {
            let row = rows.entry(s.base_cmd.clone()).or_insert_with(|| StudioRow {
                base: s.base_cmd.clone(),
                captures: 0,
                bytes: 0,
                wasted: 0,
                has_filter: false,
                has_recording: s.has_recording,
            });
            row.wasted = s.wasted;
        }
        let mut rows: Vec<StudioRow> = rows.into_values().collect();
        for r in &mut rows {
            r.has_filter = self.base_filtered(&r.base);
        }
        rows.sort_by(|a, b| {
            b.wasted
                .cmp(&a.wasted)
                .then(b.bytes.cmp(&a.bytes))
                .then(a.base.cmp(&b.base))
        });
        rows
    }

    /// User-saved filter TOMLs (stem names) under `~/.tokenix/filters/`, sorted.
    fn studio_saved(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(filters::filters_dir())
            .map(|rd| {
                rd.filter_map(|e| e.ok().map(|e| e.path()))
                    .filter(|p| p.extension().is_some_and(|x| x == "toml"))
                    .filter_map(|p| p.file_stem().map(|s| s.to_string_lossy().to_string()))
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    fn key_studio(&mut self, code: KeyCode) {
        // Any Studio key can change what the candidate list should show
        // (arm/stop a recording, delete a capture), so drop the memo up front
        // rather than waiting out its TTL.
        if !matches!(code, KeyCode::Up | KeyCode::Down | KeyCode::Char('j' | 'k')) {
            self.invalidate_studio_cache();
        }
        match code {
            KeyCode::Char('r') => {
                self.studio_msg = Some(if crate::recordings::is_active(&self.repo_root) {
                    "Recording already armed — run your commands, then press s.".to_string()
                } else {
                    match crate::recordings::start(&self.repo_root, None) {
                        Ok(_) => "Recording armed — run your commands in your agent, then \
                                  press s to stop."
                            .to_string(),
                        Err(e) => format!("Could not start recording: {e}"),
                    }
                });
            }
            KeyCode::Char('s') => {
                if crate::recordings::is_active(&self.repo_root) {
                    match crate::recordings::stop(&self.repo_root) {
                        Ok(_) => {
                            let n = self.studio_recordings().len();
                            self.studio_msg =
                                Some(format!("Recording stopped — {n} command(s) captured."));
                        }
                        Err(e) => {
                            self.studio_msg = Some(format!("Could not stop recording: {e}"));
                        }
                    }
                } else {
                    self.studio_msg = Some("No active recording session.".to_string());
                }
            }
            KeyCode::Char('g') if self.studio_pane == StudioPane::Recordings => {
                if let Some(row) = self.studio_candidates().get(self.studio_rec_sel) {
                    self.request_generate = Some(row.base.clone());
                } else {
                    self.studio_msg = Some("No command selected to generate from.".to_string());
                }
            }
            KeyCode::Char('x') if self.studio_pane == StudioPane::Saved => {
                let saved = self.studio_saved();
                let Some(name) = saved.get(self.studio_saved_sel) else {
                    return;
                };
                if self.studio_confirm_delete {
                    let path = filters::filters_dir().join(format!("{name}.toml"));
                    let removed = std::fs::remove_file(&path);
                    self.studio_msg = Some(match &removed {
                        Ok(_) => format!("Deleted filter {name}."),
                        Err(e) => format!("Could not delete {name}: {e}"),
                    });
                    self.studio_confirm_delete = false;
                    let len = self.studio_saved().len();
                    if self.studio_saved_sel >= len {
                        self.studio_saved_sel = len.saturating_sub(1);
                    }
                    if removed.is_ok() {
                        let msg = self.studio_msg.take();
                        self.reload_filters();
                        self.studio_msg = msg;
                    }
                } else {
                    self.studio_confirm_delete = true;
                    self.studio_msg = Some(format!("Press x again to delete {name}."));
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.studio_confirm_delete = false;
                match self.studio_pane {
                    StudioPane::Recordings => {
                        let len = self.studio_candidates().len();
                        if self.studio_rec_sel + 1 < len {
                            self.studio_rec_sel += 1;
                        }
                    }
                    StudioPane::Saved => {
                        let len = self.studio_saved().len();
                        if self.studio_saved_sel + 1 < len {
                            self.studio_saved_sel += 1;
                        }
                    }
                }
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.studio_confirm_delete = false;
                match self.studio_pane {
                    StudioPane::Recordings => {
                        self.studio_rec_sel = self.studio_rec_sel.saturating_sub(1)
                    }
                    StudioPane::Saved => {
                        self.studio_saved_sel = self.studio_saved_sel.saturating_sub(1)
                    }
                }
            }
            _ => self.key_scroll(code),
        }
    }

    fn groups(&self) -> &[Group] {
        match self.gmode {
            GroupMode::Tool => &self.tool_groups,
            GroupMode::Source => &self.source_groups,
        }
    }

    fn visible_filters(&self) -> Vec<usize> {
        let q = self.search.to_lowercase();
        let Some(group) = self.groups().get(self.sel_group) else {
            return Vec::new();
        };
        group
            .idxs
            .iter()
            .copied()
            .filter(|&fi| q.is_empty() || self.filters[fi].name.to_lowercase().contains(&q))
            .collect()
    }

    fn current_filter(&self) -> Option<&ActiveFilter> {
        self.visible_filters()
            .get(self.f_sel)
            .map(|&fi| &self.filters[fi])
    }

    fn key_filters(&mut self, code: KeyCode) {
        match code {
            KeyCode::Char('/') => {
                self.search.clear();
                self.searching = true;
                self.pane = Pane::Filters;
            }
            KeyCode::Char('s') => {
                self.gmode = match self.gmode {
                    GroupMode::Tool => GroupMode::Source,
                    GroupMode::Source => GroupMode::Tool,
                };
                self.g_sel = 0;
                self.sel_group = 0;
                self.f_sel = 0;
                self.search.clear();
            }
            KeyCode::Down | KeyCode::Char('j') => self.move_sel(1),
            KeyCode::Up | KeyCode::Char('k') => self.move_sel(-1),
            KeyCode::PageDown => self.move_sel(10),
            KeyCode::PageUp => self.move_sel(-10),
            KeyCode::Home | KeyCode::Char('g') => self.jump_sel(0),
            KeyCode::End | KeyCode::Char('G') => self.jump_sel(usize::MAX),
            _ => {}
        }
    }

    fn move_sel(&mut self, dir: i32) {
        match self.pane {
            Pane::Groups => {
                let len = self.groups().len();
                if len == 0 {
                    return;
                }
                self.g_sel = (self.g_sel as i32 + dir).rem_euclid(len as i32) as usize;
                self.sel_group = self.g_sel;
                self.f_sel = 0;
            }
            Pane::Filters => {
                let len = self.visible_filters().len();
                if len == 0 {
                    return;
                }
                self.f_sel = (self.f_sel as i32 + dir).rem_euclid(len as i32) as usize;
            }
        }
    }

    fn jump_sel(&mut self, target: usize) {
        match self.pane {
            Pane::Groups => {
                let len = self.groups().len();
                if len > 0 {
                    self.g_sel = target.min(len - 1);
                    self.sel_group = self.g_sel;
                    self.f_sel = 0;
                }
            }
            Pane::Filters => {
                let len = self.visible_filters().len();
                if len > 0 {
                    self.f_sel = target.min(len - 1);
                }
            }
        }
    }

    fn clamp(&mut self) {
        let flen = self.visible_filters().len();
        if self.f_sel >= flen {
            self.f_sel = flen.saturating_sub(1);
        }
    }

    // ── scroll / action tabs ─────────────────────────────────────────────

    /// Bound `scroll` to the content drawn last frame and return the clamped
    /// offset to render with, so a pane shorter than its content never
    /// scrolls past the final row into emptiness on a small terminal.
    fn scroll_for(&self, content_lines: usize, area: Rect) -> u16 {
        let inner = area.height.saturating_sub(widgets::PANEL_ROWS);
        let max = (content_lines as u16).saturating_sub(inner);
        self.max_scroll.set(max);
        self.scroll.min(max)
    }

    fn key_scroll(&mut self, code: KeyCode) {
        match code {
            KeyCode::Down | KeyCode::Char('j') => self.scroll = self.scroll.saturating_add(1),
            KeyCode::Up | KeyCode::Char('k') => self.scroll = self.scroll.saturating_sub(1),
            KeyCode::PageDown => self.scroll = self.scroll.saturating_add(15),
            KeyCode::PageUp => self.scroll = self.scroll.saturating_sub(15),
            KeyCode::End => self.scroll = self.max_scroll.get(),
            KeyCode::Home | KeyCode::Char('g') => self.scroll = 0,
            KeyCode::Char('r') => {
                self.refresh_report();
            }
            KeyCode::Char('y') => self.copy_report(),
            _ => {}
        }
        self.scroll = self.scroll.min(self.max_scroll.get());
    }

    /// Copy the current report tab's text, e.g. a `pack` to paste into a chat.
    fn copy_report(&mut self) {
        self.report_msg = Some(match self.reports.get(&self.cmd.index()) {
            Some(body) => match copy_to_clipboard(body) {
                Ok(()) => format!("copied {} lines", body.lines().count()),
                Err(e) => format!("copy failed: {e}"),
            },
            None => "nothing to copy yet".to_string(),
        });
    }

    // ── Stats dashboard (index + install actions) ────────────────────────

    /// The dashboard actions: 0 = index this repo, 1 = install hooks,
    /// 2 = install the binary on PATH, 3 = generate agent ignore files.
    const STATS_ACTIONS: usize = 4;

    fn key_stats(&mut self, code: KeyCode) {
        match code {
            KeyCode::Down | KeyCode::Char('j') => {
                self.stats_confirm = false;
                self.stats_msg = None;
                self.stats_errors.clear();
                self.stats_sel = (self.stats_sel + 1) % Self::STATS_ACTIONS;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.stats_confirm = false;
                self.stats_msg = None;
                self.stats_errors.clear();
                self.stats_sel = (self.stats_sel + Self::STATS_ACTIONS - 1) % Self::STATS_ACTIONS;
            }
            KeyCode::PageDown => self.scroll = self.scroll.saturating_add(10),
            KeyCode::PageUp => self.scroll = self.scroll.saturating_sub(10),
            KeyCode::End => self.scroll = self.max_scroll.get(),
            KeyCode::Home => self.scroll = 0,
            KeyCode::Enter => match self.stats_sel {
                // Index: non-destructive, runs in the foreground (see event_loop).
                0 => self.request_index = true,
                // Install / generate actions write files, so a second Enter confirms.
                sel => {
                    self.stats_errors.clear();
                    if self.stats_confirm {
                        match sel {
                            1 => self.run_install(),
                            2 => self.run_install_binary(),
                            3 => self.run_generate_ignores(),
                            _ => {}
                        }
                        self.stats_confirm = false;
                    } else {
                        self.stats_confirm = true;
                    }
                }
            },
            _ => self.stats_confirm = false,
        }
        self.scroll = self.scroll.min(self.max_scroll.get());
    }

    /// What is missing for the best results, most important first.
    fn next_steps(&self) -> Vec<String> {
        let mut steps = Vec::new();
        match (&self.index_stats, &self.index_stale) {
            (None, _) => {
                steps.push("Index this repo: it unlocks Symbols, Blast and Pack".to_string())
            }
            (Some(_), Some(reason)) => steps.push(format!("Index is stale ({reason}): reindex")),
            _ => {}
        }
        let missing = self.agents.iter().filter(|a| !a.installed).count();
        if missing > 0 {
            steps.push(format!(
                "{missing} agent(s) without a hook: run “Install hooks”"
            ));
        }
        if let Some(dir) = crate::global_bin_dir() {
            if !crate::dir_on_path(&dir) {
                steps.push("`tokenix` is not on PATH: run “Install binary”".to_string());
            }
        }
        steps
    }

    fn run_install(&mut self) {
        let report = capture_output(&["install-hook", "--tool", "all"]);
        self.agents = detect_agents();
        let result = match report {
            Ok(o) => install_report(
                &self.agents,
                o.status.success(),
                &String::from_utf8_lossy(&o.stderr),
            ),
            Err(e) => Err(vec![e]),
        };
        (self.stats_msg, self.stats_errors) = match result {
            Ok(msg) => (Some(msg), Vec::new()),
            Err(lines) => (None, lines),
        };
    }

    /// Self-execute `tokenix install-binary` and surface its (short) report.
    fn run_install_binary(&mut self) {
        let out = capture(&["install-binary"]);
        let msg = out
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        self.stats_msg = Some(if msg.is_empty() {
            "install-binary finished".to_string()
        } else {
            msg
        });
    }

    /// Generate all known agent ignore files from the repo's .gitignore.
    fn run_generate_ignores(&mut self) {
        let out = capture(&["generate-ignores"]);
        let msg = out
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        self.stats_msg = Some(if msg.is_empty() {
            "generate-ignores finished".to_string()
        } else {
            msg
        });
    }

    // ── rendering ─────────────────────────────────────────────────────────

    fn draw(&self, f: &mut Frame) {
        let area = f.area();
        let roomy = area.height >= 20;
        let wide = area.width >= 100 && roomy;
        let rows = Layout::vertical([
            Constraint::Length(if wide { 1 } else { 2 }),
            Constraint::Length(u16::from(roomy)),
            Constraint::Min(0),
            Constraint::Length(u16::from(roomy)),
            Constraint::Length(1),
        ])
        .horizontal_margin(1)
        .split(area);
        self.draw_header(f, rows[0]);
        let mut body = rows[2];
        if wide {
            let cols = Layout::horizontal([Constraint::Length(17), Constraint::Min(0)])
                .spacing(1)
                .split(body);
            self.draw_sidebar(f, cols[0]);
            body = cols[1];
        } else {
            self.draw_tab_bar(f, rows[0]);
        }
        match self.cmd {
            Cmd::Stats => self.draw_stats(f, body),
            Cmd::Filters => self.draw_filters(f, body),
            Cmd::Studio => self.draw_studio(f, body),
            Cmd::Symbols => self.explorer.draw(f, body),
            Cmd::Gain => self.draw_gain(f, body),
            _ => self.draw_report(f, body),
        }
        self.draw_footer(f, rows[4]);
        if self.help {
            self.draw_help(f, area);
        }
        if let Some(palette) = &self.palette {
            draw_palette(f, area, palette);
        }
        self.theme.apply(f.buffer_mut());
    }

    /// Brand and version on the left, the repository and its index on the right.
    fn draw_header(&self, f: &mut Frame, area: Rect) {
        let brand = Line::from(vec![
            Span::styled("token", theme::heading()),
            Span::styled("ix", theme::brand().bold()),
            Span::styled(concat!("  v", env!("CARGO_PKG_VERSION")), theme::muted()),
        ]);
        let (dot, state) = match (&self.index_stats, &self.index_stale) {
            (None, _) => (Style::new().red(), "not indexed"),
            (Some(_), Some(_)) => (Style::new().yellow(), "index stale"),
            _ => (Style::new().green(), "index fresh"),
        };
        let repo = self
            .repo_root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let status = Line::from(vec![
            Span::raw(trunc(&repo, 30)),
            Span::styled("  ● ", dot),
            Span::styled(state, theme::muted()),
        ]);
        let area = Rect { height: 1, ..area };
        f.render_widget(Paragraph::new(brand), area);
        let width = (status.width() as u16).min(area.width.saturating_sub(18));
        f.render_widget(
            Paragraph::new(status.right_aligned()),
            Rect {
                x: area.right() - width,
                width,
                ..area
            },
        );
    }

    /// Every tab, under its section.
    fn draw_sidebar(&self, f: &mut Frame, area: Rect) {
        let gaps = area.height as usize >= Cmd::ALL.len() + 2 * Cmd::SECTIONS.len() - 1;
        let width = area.width as usize;
        let mut lines: Vec<Line> = Vec::new();
        for (i, name) in Cmd::SECTIONS.iter().enumerate() {
            if gaps && i > 0 {
                lines.push(Line::default());
            }
            lines.push(Line::from(vec![
                Span::styled(format!("{} ", i + 1), theme::faint()),
                Span::styled(*name, theme::muted()),
            ]));
            for c in Cmd::ALL.iter().filter(|c| c.section() == i) {
                let row = format!("  {:<1$}", c.title(), width - 2);
                lines.push(Line::from(if *c == self.cmd {
                    Span::styled(row, theme::selected(true))
                } else {
                    Span::raw(row)
                }));
            }
        }
        f.render_widget(Paragraph::new(lines), area);
    }

    /// The navigation of a small terminal: the sections and the tabs of the
    /// active one, on the row under the brand.
    fn draw_tab_bar(&self, f: &mut Frame, area: Rect) {
        let active = self.cmd.section();
        let mut spans = Vec::new();
        for (i, name) in Cmd::SECTIONS.iter().enumerate() {
            if i != active {
                spans.push(Span::styled(format!("{} {name}  ", i + 1), theme::muted()));
                continue;
            }
            for c in Cmd::ALL.iter().filter(|c| c.section() == active) {
                spans.push(if *c == self.cmd {
                    Span::styled(format!(" {} ", c.title()), theme::selected(true))
                } else {
                    Span::raw(format!(" {} ", c.title()))
                });
            }
            spans.push(Span::raw("  "));
        }
        let row = Rect {
            y: area.y + 1,
            height: area.height.saturating_sub(1),
            ..area
        };
        f.render_widget(Paragraph::new(Line::from(spans)), row);
    }

    fn draw_help(&self, f: &mut Frame, area: Rect) {
        let mut lines = vec![
            Line::from("Navigation".bold()),
            Line::from("  ← →  Tab   previous / next tab"),
            Line::from("  1-4        jump to Overview · Code · Savings · Health"),
            Line::from("  Ctrl+P :   find a tab or an action by name"),
            Line::from("  ↑ ↓  j k   move / scroll      PgUp PgDn  page      g End  top / bottom"),
            Line::from("  r          refresh the current tab"),
            Line::from("  y          copy a report tab's text to the clipboard"),
            Line::from(format!(
                "  T          next theme (now {}; {} overrides it)",
                self.theme.name(),
                theme::THEME_ENV
            )),
            Line::from("  q  Esc     quit"),
            Line::from(""),
            Line::from(format!("{} tab", self.cmd.title()).bold()),
        ];
        let tab_help: &[&str] = match self.cmd {
            Cmd::Stats => &[
                "  ↑ ↓ pick an action · Enter runs it (installs ask for a second Enter)",
                "  The “next steps” list says what is missing for the best results.",
            ],
            Cmd::Symbols => &[
                "  /  filter by name or path     t  cycle kind (function, struct, …)",
                "  Tab  switch list ↔ callers/callees     Enter  open the highlighted relation",
                "  ⌫  back to the previous symbol     c  copy path:line     y  copy source",
                "  m  copy a mermaid diagram     d  copy graphviz dot     h  open the HTML graph",
            ],
            Cmd::Blast => &[
                "  s  diff base (HEAD · HEAD~1 · origin/main)     d  caller hops (1-4)",
                "  Shows which symbols depend on the lines you changed.",
            ],
            Cmd::Pack => &[
                "  b  token budget     p  profile (plan · debug · review · audit · security)",
                "  c  only changed files     y  copy the whole pack to paste into a chat",
            ],
            Cmd::Filters => &["  Tab  switch pane     /  search     s  group by tool / source"],
            Cmd::Studio => {
                &["  r  record     s  stop     g  generate a filter     x  delete (twice)"]
            }
            Cmd::Gain => &["  a  all projects     r  recompute"],
            Cmd::Usage => &["  s  daily · model · blocks · project · session     a  all projects"],
            _ => &["  ↑ ↓ scroll · r re-run the command"],
        };
        lines.extend(tab_help.iter().map(|l| Line::from(l.to_string())));
        lines.push(Line::from(""));
        lines.push(Line::from("any key closes".dim()));

        let rect = modal(f, area, 92, lines.len() as u16 + widgets::PANEL_ROWS + 1);
        f.render_widget(
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .block(panel("help", true)),
            rect,
        );
    }

    fn draw_stats(&self, f: &mut Frame, area: Rect) {
        let steps = self.step_lines();
        let actions = self.action_lines();
        let agents = self.agent_lines();
        let index = self.index_lines();

        const HERO: u16 = 7;
        const SIDE: u16 = 33;
        // Rows of a card, counting the lines that wrap in its text width.
        let height = |lines: &[Line], card: u16| {
            let text = card.saturating_sub(3).max(1) as usize;
            let rows: usize = lines.iter().map(|l| l.width().div_ceil(text).max(1)).sum();
            rows as u16 + widgets::PANEL_ROWS + 1
        };
        let main = area.width.saturating_sub(SIDE + 1);
        let left_h = height(&steps, main) + height(&actions, main) + 1;
        let right_h = height(&agents, SIDE) + height(&index, SIDE) + 1;
        if area.width >= 88 && area.height >= HERO + left_h.max(right_h) {
            self.max_scroll.set(0);
            let rows = Layout::vertical([Constraint::Length(HERO), Constraint::Min(0)]).split(area);
            let mut hero = vec![Line::default()];
            hero.extend(wordmark().map(Line::centered));
            hero.push(Line::default());
            hero.push(Line::from(crate::TAGLINE.dim()).centered());
            f.render_widget(Paragraph::new(hero), rows[0]);

            let cols = Layout::horizontal([Constraint::Min(0), Constraint::Length(SIDE)])
                .spacing(1)
                .split(rows[1]);
            for (col, cards) in [
                (
                    cols[0],
                    [("next steps", steps, false), ("actions", actions, true)],
                ),
                (
                    cols[1],
                    [("agents", agents, false), ("index", index, false)],
                ),
            ] {
                let slots = Layout::vertical(
                    cards
                        .iter()
                        .map(|c| Constraint::Length(height(&c.1, col.width))),
                )
                .spacing(1)
                .split(col);
                for ((title, lines, focused), slot) in cards.into_iter().zip(slots.iter()) {
                    f.render_widget(
                        Paragraph::new(lines)
                            .wrap(Wrap { trim: false })
                            .block(panel(title, focused)),
                        *slot,
                    );
                }
            }
            return;
        }

        // No room for cards: one scrollable column, what you can act on first.
        let mut lines: Vec<Line> = Vec::new();
        for (title, body) in [
            ("actions", actions),
            ("next steps", steps),
            ("agents", agents),
            ("index", index),
        ] {
            if !lines.is_empty() {
                lines.push(Line::default());
            }
            lines.push(Line::from(title.bold()));
            lines.extend(body);
        }
        let scroll = self.scroll_for(lines.len(), area);
        f.render_widget(
            Paragraph::new(lines)
                .block(panel("stats", false))
                .scroll((scroll, 0)),
            area,
        );
        widgets::scrollbar(f, area, self.max_scroll.get(), scroll);
    }

    fn step_lines(&self) -> Vec<Line<'static>> {
        let steps = self.next_steps();
        if steps.is_empty() {
            return vec![Line::from(vec![
                "✓ ".green(),
                Span::raw("All set. Press 2 for Code: Symbols, Blast, Pack"),
            ])];
        }
        steps
            .into_iter()
            .map(|step| Line::from(vec!["▸ ".yellow(), Span::raw(step)]))
            .collect()
    }

    fn agent_lines(&self) -> Vec<Line<'static>> {
        self.agents
            .iter()
            .map(|a| {
                let (mark, scope) = if a.installed {
                    ("● ".green(), a.scope.clone())
                } else {
                    ("○ ".dim(), "no hook".to_string())
                };
                Line::from(vec![
                    mark,
                    Span::raw(format!("{:<13}", a.name)),
                    Span::styled(scope, theme::muted()),
                ])
            })
            .collect()
    }

    fn index_lines(&self) -> Vec<Line<'static>> {
        let Some((files, chunks, tokens)) = self.index_stats else {
            return vec![Line::from("not indexed yet".dim())];
        };
        [("files", files), ("chunks", chunks), ("tokens", tokens)]
            .into_iter()
            .map(|(label, n)| {
                Line::from(vec![
                    Span::styled(format!("{label:<8}"), theme::muted()),
                    Span::raw(format!("{:>12}", crate::ui::format_num(n))),
                ])
            })
            .collect()
    }

    /// Selectable with ↑↓ and run with Enter, plus the confirm prompt or the
    /// result of the last one.
    fn action_lines(&self) -> Vec<Line<'static>> {
        let index_note = match self.index_stats {
            Some((files, ..)) => format!("reindex {files} files"),
            None => "build the index".to_string(),
        };
        let missing = self.agents.iter().filter(|a| !a.installed).count();
        let install_note = if missing == 0 {
            "all agents wired".to_string()
        } else {
            format!("wire {missing} agent(s)")
        };
        let binary_note = match crate::global_bin_dir() {
            Some(dir) if crate::dir_on_path(&dir) => format!("on PATH · {}", tilde(&dir)),
            Some(dir) => format!("add to PATH · {}", tilde(&dir)),
            None => "cannot resolve the per-user bin directory".to_string(),
        };
        let ignore_note = format!("{} files from .gitignore", crate::AGENT_IGNORE_FILES.len());
        let mut lines: Vec<Line> = [
            ("Index repository", index_note),
            ("Install hooks (all)", install_note),
            ("Install binary (PATH)", binary_note),
            ("Generate ignore files", ignore_note),
        ]
        .iter()
        .enumerate()
        .map(|(i, (label, note))| action_line(self.stats_sel == i, label, note))
        .collect();

        if self.stats_confirm {
            let warn = match self.stats_sel {
                2 => "copies the executable and updates your user PATH",
                3 => "creates agent ignore files from .gitignore (if absent)",
                _ => "writes config files",
            };
            lines.push(Line::default());
            lines.push(Line::from(
                format!("⚠ {warn}. Enter confirms").yellow().bold(),
            ));
        } else if !self.stats_errors.is_empty() {
            lines.push(Line::default());
            lines.extend(self.stats_errors.iter().enumerate().map(|(i, reason)| {
                let mark = if i == 0 { "✗" } else { " " };
                Line::from(format!("{mark} {reason}").red())
            }));
        } else if let Some(msg) = &self.stats_msg {
            lines.push(Line::default());
            lines.push(Line::from(format!("✓ {msg}").green()));
        }
        lines
    }

    fn draw_filters(&self, f: &mut Frame, area: Rect) {
        let cols = Layout::horizontal([
            Constraint::Percentage(22),
            Constraint::Percentage(33),
            Constraint::Percentage(45),
        ])
        .spacing(1)
        .split(area);
        self.draw_group_pane(f, cols[0]);
        self.draw_filter_pane(f, cols[1]);
        self.draw_preview_pane(f, cols[2]);
    }

    fn draw_group_pane(&self, f: &mut Frame, area: Rect) {
        let groups = self.groups();
        let items: Vec<ListItem> = groups
            .iter()
            .map(|g| {
                ListItem::new(Line::from(vec![
                    Span::raw(format!("{:<14}", g.label)),
                    Span::styled(format!("{}", g.idxs.len()), Style::default().dim()),
                ]))
            })
            .collect();
        let kind = match self.gmode {
            GroupMode::Tool => "tool",
            GroupMode::Source => "source",
        };
        let title = format!(" by {kind} · {}/{} ", self.g_sel + 1, groups.len().max(1));
        let mut state = ListState::default();
        state.select(Some(self.g_sel.min(groups.len().saturating_sub(1))));
        f.render_stateful_widget(
            list_widget(items, title, self.pane == Pane::Groups),
            area,
            &mut state,
        );
    }

    fn draw_filter_pane(&self, f: &mut Frame, area: Rect) {
        let vis = self.visible_filters();
        let items: Vec<ListItem> = vis
            .iter()
            .map(|&fi| ListItem::new(self.filters[fi].name.clone()))
            .collect();
        let label = self
            .groups()
            .get(self.sel_group)
            .map(|g| g.label.clone())
            .unwrap_or_default();
        let title = if self.search.is_empty() {
            format!(" {label} · {}/{} ", self.f_sel + 1, vis.len().max(1))
        } else {
            format!(" {label} · /{} · {} hits ", self.search, vis.len())
        };
        let mut state = ListState::default();
        if !vis.is_empty() {
            state.select(Some(self.f_sel.min(vis.len() - 1)));
        }
        f.render_stateful_widget(
            list_widget(items, title, self.pane == Pane::Filters),
            area,
            &mut state,
        );
    }

    fn draw_preview_pane(&self, f: &mut Frame, area: Rect) {
        let rows = Layout::vertical([
            Constraint::Percentage(50),
            Constraint::Length(3),
            Constraint::Min(0),
        ])
        .split(area);

        let (name, sample, output) = match self.current_filter() {
            Some(af) => {
                let sample = self.samples.get(&af.name).cloned();
                let output = sample
                    .as_ref()
                    .map(|s| crate::filters::apply_filter(s, &af.filter));
                (af.name.clone(), sample, output)
            }
            None => (String::new(), None, None),
        };

        // Token counter: how many tokens the raw sample costs vs the filtered
        // output, so the X → Y saving is visible at a glance.
        let tokens_in = sample.as_deref().map(crate::chunker::count_tokens);
        let tokens_out = output.as_deref().map(crate::chunker::count_tokens);

        let input_title = match tokens_in {
            Some(t) => format!(" sample input · {name} · {t} tokens "),
            None => format!(" sample input · {name} "),
        };
        let input_text = sample.unwrap_or_else(|| "no embedded sample for this filter".to_string());
        let input = Paragraph::new(input_text)
            .block(panel(input_title, false))
            .wrap(Wrap { trim: false });
        f.render_widget(input, rows[0]);

        // X → Y gauge between the panes.
        let gauge = match (tokens_in, tokens_out) {
            (Some(x), Some(y)) => {
                let saved_frac = if x > 0 {
                    (x.saturating_sub(y)) as f64 / x as f64
                } else {
                    0.0
                };
                let mut spans = vec![
                    Span::styled(format!("  {x} "), Style::default().yellow().bold()),
                    Span::styled("→", Style::default().dim()),
                    Span::styled(format!(" {y} tokens "), Style::default().cyan().bold()),
                    Span::styled(
                        format!("· {:.1}% saved ", saved_frac * 100.0),
                        Style::default().green().bold(),
                    ),
                ];
                spans.extend(widgets::bar(saved_frac, 16, Color::Green));
                Line::from(spans)
            }
            _ => Line::from(Span::styled(
                "  no sample, no token data",
                Style::default().dim(),
            )),
        };
        f.render_widget(Paragraph::new(vec![Line::default(), gauge]), rows[1]);

        let output_title = match tokens_out {
            Some(t) => format!(" filtered output · {t} tokens "),
            None => " filtered output ".to_string(),
        };
        let output_text = output.unwrap_or_else(|| "—".to_string());
        let out = Paragraph::new(output_text)
            .block(panel(output_title, false))
            .wrap(Wrap { trim: false });
        f.render_widget(out, rows[2]);
    }

    fn draw_gain(&self, f: &mut Frame, area: Rect) {
        let Some(view) = &self.gain_cache else {
            let scope = if self.gain_global {
                "all projects"
            } else {
                "this repo"
            };
            draw_loading(
                f,
                area,
                "gain",
                self.spinner,
                "Computing token savings…",
                &format!("aggregating hook events for {scope}"),
                None,
            );
            return;
        };
        let s = &view.stats;
        let green = Style::default().green();
        let bold = Modifier::BOLD;
        let mut lines: Vec<Line> = Vec::new();

        let scope = if self.gain_global {
            "all projects"
        } else {
            "this repo"
        };
        lines.push(Line::from(vec![
            Span::styled("scope  ", Style::default().dim()),
            Span::styled(scope, Style::default().cyan().add_modifier(bold)),
            Span::styled(
                format!("   ·   {} hook calls", s.total_calls),
                Style::default().dim(),
            ),
        ]));
        lines.push(Line::from(""));

        if s.total_calls == 0 {
            lines.push(Line::from(
                "No hook events yet. Install hooks (Stats tab) and use your AI tool."
                    .to_string()
                    .yellow(),
            ));
            f.render_widget(
                Paragraph::new(Text::from(lines))
                    .block(panel("gain", false))
                    .wrap(Wrap { trim: true }),
                area,
            );
            return;
        }

        // With room, the headline numbers become tiles above the detail.
        let mut area = area;
        if area.width >= 84 && area.height >= 20 {
            lines.clear();
            let rows = Layout::vertical([Constraint::Length(6), Constraint::Min(0)])
                .spacing(1)
                .split(area);
            draw_gain_tiles(f, rows[0], s, scope);
            area = rows[1];
        } else {
            headline_lines(&mut lines, s);
        }

        // Index capability: how many tokens are indexed.
        lines.push(Line::from("index".bold()));
        // Reuse the cached counts. Opening SQLite and re-running the stats
        // queries here blocked the event loop on every single frame — including
        // every 120 ms tick while another tab was still loading.
        if let Some((files, chunks, total_tokens)) = self.index_stats {
            lines.push(Line::from(vec![
                Span::styled(
                    format!("  {:>12}  ", crate::ui::format_num(total_tokens)),
                    Style::default().cyan().add_modifier(bold),
                ),
                Span::styled("tokens indexed", Style::default().dim()),
            ]));
            lines.push(Line::from(vec![
                Span::styled(format!("  {:>12}  ", files), Style::default().cyan()),
                Span::styled("files", Style::default().dim()),
                Span::raw("  ·  "),
                Span::styled(format!("{}", chunks), Style::default().cyan()),
                Span::styled(" chunks", Style::default().dim()),
            ]));
        } else {
            lines.push(Line::from("  not indexed".dim()));
        }
        if s.indexed_queries > 0 {
            lines.push(Line::from(vec![
                Span::styled(
                    format!("  {:>12}  ", s.indexed_queries),
                    green.add_modifier(bold),
                ),
                Span::styled("semantic queries answered", Style::default().dim()),
            ]));
        }
        lines.push(Line::from(""));

        if !s.by_tool.is_empty() {
            lines.push(Line::from("by tool".bold()));
            let max = s
                .by_tool
                .iter()
                .map(|(_, _, v)| *v)
                .max()
                .unwrap_or(1)
                .max(1);
            for (tool, count, saved) in &s.by_tool {
                lines.push(bar_row(tool, *count, *saved, max));
            }
            lines.push(Line::from(""));
        }

        if !s.by_command.is_empty() {
            lines.push(Line::from(vec![
                Span::styled("by command", Style::default().add_modifier(bold)),
                Span::styled("  · filter savings", Style::default().dim()),
            ]));
            lines.push(Line::from(
                format!(
                    "  {:>2}  {:<18} {:>5} {:>10}  {:>6}",
                    "#", "command", "calls", "saved", "share"
                )
                .dim(),
            ));
            let max = s
                .by_command
                .iter()
                .map(|(_, _, v)| *v)
                .max()
                .unwrap_or(1)
                .max(1);
            let comp_total = s.tokens_saved.max(1);
            for (i, (cmd, count, saved)) in s.by_command.iter().take(12).enumerate() {
                let share = *saved as f64 / comp_total as f64;
                let [bar_on, bar_off] = widgets::bar(*saved as f64 / max as f64, 12, Color::Cyan);
                lines.push(Line::from(vec![
                    Span::styled(format!("  {:>2}  ", i + 1), Style::default().dim()),
                    Span::raw(format!("{:<18} ", trunc(cmd, 18))),
                    Span::styled(format!("{count:>5} "), Style::default().dim()),
                    Span::styled(format!("{:>10}  ", crate::ui::format_num(*saved)), green),
                    Span::styled(format!("{:>5.1}%  ", share * 100.0), Style::default().dim()),
                    bar_on,
                    bar_off,
                ]));
            }
            if s.by_command.len() > 12 {
                lines.push(Line::from(
                    format!("      … +{} more commands", s.by_command.len() - 12).dim(),
                ));
            }
            lines.push(Line::from(""));
        }

        if self.gain_global && !view.projects.is_empty() {
            lines.push(Line::from(vec![
                Span::styled("by project", Style::default().add_modifier(bold)),
                Span::styled("  · tokens saved per repo", Style::default().dim()),
            ]));
            lines.push(Line::from(
                format!(
                    "  {:>2}  {:<22} {:>10}  {:>6}  {:<14} {}",
                    "#", "project", "saved", "share", "", "intercepted"
                )
                .dim(),
            ));
            let global_saved: i64 = view
                .projects
                .iter()
                .map(|(_, v, _, _)| *v)
                .sum::<i64>()
                .max(1);
            let max = view
                .projects
                .iter()
                .map(|(_, v, _, _)| *v)
                .max()
                .unwrap_or(1)
                .max(1);
            for (i, (label, saved, total, inter)) in view.projects.iter().take(15).enumerate() {
                let share = *saved as f64 / global_saved as f64;
                let [bar_on, bar_off] = widgets::bar(*saved as f64 / max as f64, 12, Color::Cyan);
                lines.push(Line::from(vec![
                    Span::styled(format!("  {:>2}  ", i + 1), Style::default().dim()),
                    Span::raw(format!("{:<22} ", trunc(&short_path(label), 22))),
                    Span::styled(format!("{:>10}  ", crate::ui::format_num(*saved)), green),
                    Span::styled(format!("{:>5.1}%  ", share * 100.0), Style::default().dim()),
                    bar_on,
                    bar_off,
                    Span::styled(format!("  {inter}/{total}"), Style::default().dim()),
                ]));
            }
            if view.projects.len() > 15 {
                lines.push(Line::from(
                    format!("      … +{} more projects", view.projects.len() - 15).dim(),
                ));
            }
            lines.push(Line::from(""));
        }

        let scroll = self.scroll_for(lines.len(), area);
        f.render_widget(
            Paragraph::new(Text::from(lines))
                .block(panel("breakdown", false))
                .scroll((scroll, 0)),
            area,
        );
        widgets::scrollbar(f, area, self.max_scroll.get(), scroll);
    }

    fn draw_studio(&self, f: &mut Frame, area: Rect) {
        let cols = Layout::horizontal([Constraint::Percentage(38), Constraint::Percentage(62)])
            .spacing(1)
            .split(area);
        let left = Layout::vertical([Constraint::Percentage(58), Constraint::Percentage(42)])
            .spacing(1)
            .split(cols[0]);

        // ── Left top: candidate commands (recordings + unfiltered sinks) ─
        let cands = self.studio_candidates();
        let active = crate::recordings::active_session(&self.repo_root);
        let status = match &active {
            Some(s) => match &s.command {
                Some(c) => format!("● rec {c}"),
                None => "● rec all".to_string(),
            },
            None => "○ idle".to_string(),
        };
        let cand_items: Vec<ListItem> = cands
            .iter()
            .map(|row| {
                let mut spans = vec![Span::styled(
                    format!("{:<12}", trunc(&row.base, 12)),
                    Style::default().cyan(),
                )];
                if row.has_filter {
                    spans.push(Span::styled(" ✓", Style::default().green()));
                } else if row.wasted > 0 {
                    spans.push(Span::styled(
                        format!(" ⚠ {}", crate::ui::format_num(row.wasted)),
                        Style::default().yellow(),
                    ));
                } else {
                    spans.push(Span::styled(" ●", Style::default().dim()));
                }
                if row.has_recording {
                    spans.push(Span::styled(
                        format!("  {}× {}", row.captures, human_size(row.bytes)),
                        Style::default().dim(),
                    ));
                }
                ListItem::new(Line::from(spans))
            })
            .collect();
        let mut cand_state = ListState::default();
        if !cands.is_empty() {
            cand_state.select(Some(self.studio_rec_sel.min(cands.len() - 1)));
        }
        f.render_stateful_widget(
            list_widget(
                cand_items,
                format!(" commands · {status} "),
                self.studio_pane == StudioPane::Recordings,
            ),
            left[0],
            &mut cand_state,
        );

        // ── Left bottom: saved filters ──────────────────────────────────
        let saved = self.studio_saved();
        let saved_items: Vec<ListItem> = saved
            .iter()
            .map(|n| ListItem::new(Span::styled(trunc(n, 22), Style::default().green())))
            .collect();
        let mut saved_state = ListState::default();
        if !saved.is_empty() {
            saved_state.select(Some(self.studio_saved_sel.min(saved.len() - 1)));
        }
        f.render_stateful_widget(
            list_widget(
                saved_items,
                format!(" saved filters ({}) ", saved.len()),
                self.studio_pane == StudioPane::Saved,
            ),
            left[1],
            &mut saved_state,
        );

        // ── Right: preview pane ─────────────────────────────────────────
        let mut lines: Vec<Line> = Vec::new();
        if let Some(msg) = &self.studio_msg {
            lines.push(Line::from(Span::styled(
                format!("  {msg}"),
                Style::default().yellow(),
            )));
            lines.push(Line::from(""));
        }

        match self.studio_pane {
            StudioPane::Saved => match saved.get(self.studio_saved_sel) {
                Some(name) => {
                    let path = filters::filters_dir().join(format!("{name}.toml"));
                    let body = std::fs::read_to_string(&path)
                        .unwrap_or_else(|e| format!("(could not read {name}.toml: {e})"));
                    lines.push(Line::from(Span::styled(
                        format!("  {name}.toml"),
                        Style::default().add_modifier(Modifier::BOLD),
                    )));
                    lines.push(Line::from(""));
                    for l in body.lines() {
                        lines.push(Line::from(format!("  {l}")));
                    }
                }
                None => lines.push(Line::from(
                    "  No saved filters yet. Generate one from a recording with g."
                        .to_string()
                        .dim(),
                )),
            },
            StudioPane::Recordings => match cands.get(self.studio_rec_sel) {
                None => {
                    lines.push(Line::from(Span::styled(
                        "  No commands yet.",
                        Style::default().add_modifier(Modifier::BOLD),
                    )));
                    lines.push(Line::from(""));
                    lines.push(Line::from(
                        "  Press r to arm recording, run your commands in your agent,"
                            .to_string()
                            .dim(),
                    ));
                    lines.push(Line::from(
                        "  then press s to stop. Capture needs the tokenix hook installed."
                            .to_string()
                            .dim(),
                    ));
                }
                Some(row) => {
                    if row.wasted > 0 && !row.has_filter {
                        lines.push(Line::from(Span::styled(
                            format!(
                                "  ⚠ {} tokens wasted — no filter yet.",
                                crate::ui::format_num(row.wasted)
                            ),
                            Style::default().yellow(),
                        )));
                        lines.push(Line::from(
                            "  Press g to generate a filter for this command."
                                .to_string()
                                .dim(),
                        ));
                        lines.push(Line::from(""));
                    }
                    if row.has_recording {
                        self.studio_preview_lines(&row.base, row.captures, &mut lines);
                    } else {
                        lines.push(Line::from(
                            format!(
                                "  No recorded sample for `{}` — g will re-run it to learn from.",
                                row.base
                            )
                            .dim(),
                        ));
                    }
                }
            },
        }

        let scroll = self.scroll_for(lines.len(), cols[1]);
        f.render_widget(
            Paragraph::new(Text::from(lines))
                .block(panel("preview", false))
                .scroll((scroll, 0)),
            cols[1],
        );
        widgets::scrollbar(f, cols[1], self.max_scroll.get(), scroll);
    }

    /// Build the before/after preview for a recorded command: raw sample head,
    /// and — when an active filter matches — the filtered output plus a token
    /// delta. Falls back to a "press g to generate" hint when no filter exists.
    fn studio_preview_lines(&self, base: &str, count: usize, lines: &mut Vec<Line>) {
        let Some((sample, used)) =
            crate::recordings::read_samples(&self.repo_root, base, 16 * 1024)
        else {
            lines.push(Line::from(
                format!("  no readable samples for `{base}`").dim(),
            ));
            return;
        };

        // Find an active filter that targets this base command.
        let matched = self.filters.iter().find(|f| {
            f.name == base
                || f.filter.match_command.contains(base)
                || base.starts_with(f.name.as_str())
        });

        lines.push(Line::from(vec![
            Span::styled(
                format!("  {base}"),
                Style::default().add_modifier(Modifier::BOLD).cyan(),
            ),
            Span::styled(
                format!("  · {count} capture(s), {used} sample(s) read"),
                Style::default().dim(),
            ),
        ]));
        lines.push(Line::from(""));

        match matched {
            Some(active) => {
                let filtered = filters::apply_filter(&sample, &active.filter);
                let before = crate::chunker::count_tokens(&sample);
                let after = crate::chunker::count_tokens(&filtered);
                let pct = if before > 0 {
                    100.0 * (before.saturating_sub(after)) as f64 / before as f64
                } else {
                    0.0
                };
                lines.push(Line::from(vec![
                    Span::styled("  filter ", Style::default().dim()),
                    Span::styled(active.name.clone(), Style::default().green()),
                    Span::styled(
                        format!("  {before} → {after} tokens · {pct:.0}% saved"),
                        Style::default().add_modifier(Modifier::BOLD),
                    ),
                ]));
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    "  ── after ──",
                    Style::default().green(),
                )));
                for l in filtered.lines().take(40) {
                    lines.push(Line::from(format!("  {l}")));
                }
            }
            None => {
                lines.push(Line::from(Span::styled(
                    "  No filter targets this command yet — press g to generate one.",
                    Style::default().yellow(),
                )));
            }
        }

        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "  ── recorded sample (raw) ──",
            Style::default().dim(),
        )));
        for l in sample.lines().take(40) {
            lines.push(Line::from(Span::styled(
                format!("  {l}"),
                Style::default().dim(),
            )));
        }
    }

    fn draw_report(&self, f: &mut Frame, area: Rect) {
        let title = self.cmd.title().to_lowercase();
        let Some(body) = self.reports.get(&self.cmd.index()) else {
            draw_loading(
                f,
                area,
                &title,
                self.spinner,
                &format!("Running {title}…"),
                "self-executing tokenix in the background",
                None,
            );
            return;
        };
        let scroll = self.scroll_for(body.lines().count(), area);
        let block = panel(title, false);
        let inner = block.inner(area);
        f.render_widget(block, area);
        f.render_widget(widgets::report(body, scroll, inner.height), inner);
        widgets::scrollbar(f, area, self.max_scroll.get(), scroll);
    }

    /// The keys of the current tab as `key: label · …` (see `widgets::hints`).
    fn footer_hints(&self) -> String {
        if self.searching {
            format!("/: {}▏ · Enter: apply · Esc: clear", self.search)
        } else {
            match self.cmd {
                Cmd::Symbols => self.explorer.footer(),
                Cmd::Blast => format!(
                    "←→: tab · ↑↓: scroll · s: base ({}) · d: hops ({}) · y: copy · q: quit",
                    BLAST_REFS[self.blast_ref % BLAST_REFS.len()],
                    self.blast_depth
                ),
                Cmd::Pack => format!(
                    "←→: tab · ↑↓: scroll · b: budget ({}) · p: profile ({}) · c: changed ({}) · y: copy · q: quit",
                    PACK_BUDGETS[self.pack_budget % PACK_BUDGETS.len()],
                    PACK_PROFILES[self.pack_profile % PACK_PROFILES.len()],
                    if self.pack_changed { "on" } else { "off" }
                ),
                Cmd::Filters => {
                    "←→: tab · Tab: pane · ↑↓: move · /: search · s: tool/source · q: quit"
                        .to_string()
                }
                Cmd::Gain => {
                    "←→: tab · ↑↓: scroll · a: all-projects · r: refresh · q: quit"
                        .to_string()
                }
                Cmd::Usage => format!(
                    "←→: tab · ↑↓: scroll · s: group · a: {} · r: refresh · q: quit",
                    if self.usage_global {
                        "this repo"
                    } else {
                        "all projects"
                    }
                ),
                Cmd::Studio if self.studio_confirm_delete => {
                    "x: confirm delete filter · any other key cancels".to_string()
                }
                Cmd::Studio => {
                    "←→: tab · Tab: pane · ↑↓: move · r: record · s: stop · g: generate · x: delete · q: quit"
                        .to_string()
                }
                Cmd::Stats if self.stats_confirm => {
                    "Enter: confirm install (writes files) · any other key cancels".to_string()
                }
                Cmd::Stats => {
                    "←→: tab · ↑↓: action · PgUp/PgDn: scroll · Enter: run · q: quit".to_string()
                }
                _ => "←→: tab · ↑↓/PgUp/PgDn: scroll · r: refresh · y: copy · q: quit"
                    .to_string(),
            }
        }
    }

    /// Result of the last action, shown in place of the key hints until the
    /// next key.
    fn toast(&self) -> Option<&str> {
        match self.cmd {
            Cmd::Symbols => self.explorer.status().or(self.report_msg.as_deref()),
            _ => self.report_msg.as_deref(),
        }
    }

    fn draw_footer(&self, f: &mut Frame, area: Rect) {
        let right = Line::from(vec![
            Span::styled("^P", theme::heading()),
            Span::styled(" commands   ", theme::muted()),
            Span::styled("?", theme::heading()),
            Span::styled(" help ", theme::muted()),
        ]);
        let cols = Layout::horizontal([
            Constraint::Min(0),
            Constraint::Length(right.width() as u16 + 1),
        ])
        .split(area);
        let left = match self.toast() {
            Some(msg) if !self.searching => Line::from(vec![
                Span::styled("● ", theme::brand()),
                Span::raw(msg.to_string()),
            ]),
            _ => widgets::hints(&self.footer_hints(), cols[0].width as usize),
        };
        f.render_widget(Paragraph::new(left), cols[0]);
        f.render_widget(Paragraph::new(right.right_aligned()), cols[1]);
    }
}

/// The brand in half blocks, two-tone.
fn wordmark() -> [Line<'static>; 3] {
    [
        ("▀█▀ █▀█ █ █ █▀▀ █▄ █ ", "█ █ █"),
        (" █  █ █ █▀▄ █▀▀ █ ▀█ ", "█ ▄▀▄"),
        (" ▀  ▀▀▀ ▀ ▀ ▀▀▀ ▀  ▀ ", "▀ ▀ ▀"),
    ]
    .map(|(token, ix)| Line::from(vec![Span::raw(token), Span::styled(ix, theme::brand())]))
}

/// Fade the frame and clear a centered box on it for an overlay.
fn modal(f: &mut Frame, area: Rect, width: u16, height: u16) -> Rect {
    for cell in &mut f.buffer_mut().content {
        cell.fg = Color::DarkGray;
        cell.modifier = Modifier::empty();
        if cell.bg == Color::Cyan {
            cell.bg = Color::Reset;
        }
    }
    let (width, height) = (width.min(area.width), height.min(area.height));
    let rect = Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 3,
        width,
        height,
    };
    f.render_widget(Clear, rect);
    rect
}

fn draw_palette(f: &mut Frame, area: Rect, palette: &Palette) {
    let items = palette.items();
    let rect = modal(f, area, 56, 24);
    let block = panel("commands", true);
    let inner = block.inner(rect);
    f.render_widget(block, rect);
    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
    ])
    .split(inner);
    let input = if palette.query.is_empty() {
        vec!["▏".cyan(), "type to search".dim()]
    } else {
        vec![Span::raw(palette.query.clone()), "▏".cyan()]
    };
    f.render_widget(Paragraph::new(Line::from(input)), rows[0]);
    if items.is_empty() {
        f.render_widget(Paragraph::new("nothing matches".dim()), rows[2]);
        return;
    }
    let width = rows[2].width.saturating_sub(16) as usize;
    let list = items.iter().map(|i| {
        ListItem::new(Line::from(vec![
            Span::raw(format!(" {:<width$}", i.label)),
            Span::styled(format!("{:<10}", i.group), theme::muted()),
            Span::styled(format!("{:>4}", i.key), theme::muted()),
        ]))
    });
    let mut state = ListState::default().with_selected(Some(palette.sel));
    f.render_stateful_widget(
        ratatui::widgets::List::new(list).highlight_style(theme::selected(true)),
        rows[2],
        &mut state,
    );
}

/// A selectable dashboard action row: `▸ Label   note`.
fn action_line(selected: bool, label: &str, note: &str) -> Line<'static> {
    let (cursor, label_style) = if selected {
        ("▸ ", theme::brand().bold())
    } else {
        ("  ", Style::default())
    };
    Line::from(vec![
        Span::styled(format!("{cursor}{label:<23}"), label_style),
        Span::styled(note.to_string(), Style::default().dim()),
    ])
}

/// The one braille spinner used by every loading state, so the animation is
/// identical everywhere it appears.
const SPINNER_FRAMES: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];

fn spinner_frame(tick: usize) -> char {
    SPINNER_FRAMES[tick % SPINNER_FRAMES.len()]
}

/// The single loading panel: optional green ✓ note, animated spinner + bold
/// label, and a dim sub-line, in a panel. Every tab that waits on data
/// renders through this so the loading experience is standardized.
fn draw_loading(
    f: &mut Frame,
    area: Rect,
    title: &str,
    tick: usize,
    label: &str,
    sub: &str,
    note: Option<&str>,
) {
    let mut lines: Vec<Line> = vec![Line::from("")];
    if let Some(note) = note {
        lines.push(Line::from(vec![
            Span::styled("  ✓  ", Style::default().green()),
            Span::styled(note.to_string(), Style::default().green()),
        ]));
        lines.push(Line::from(""));
    }
    lines.push(Line::from(vec![
        Span::styled(
            format!("  {}  ", spinner_frame(tick)),
            Style::default().cyan(),
        ),
        Span::styled(
            label.to_string(),
            Style::default().add_modifier(Modifier::BOLD).cyan(),
        ),
    ]));
    if !sub.is_empty() {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            format!("  {sub}"),
            Style::default().dim(),
        )));
    }
    f.render_widget(
        Paragraph::new(Text::from(lines)).block(panel(title, false)),
        area,
    );
}

/// Compact byte count for the Studio recordings list.
fn human_size(n: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = KB * 1024;
    if n >= MB {
        format!("{:.1}MB", n as f64 / MB as f64)
    } else if n >= KB {
        format!("{:.1}KB", n as f64 / KB as f64)
    } else {
        format!("{n}B")
    }
}

/// Copy `text` to the system clipboard via the platform's native utility
/// (clip.exe / pbcopy / wl-copy / xclip / xsel) — no extra dependencies.
fn copy_to_clipboard(text: &str) -> Result<(), String> {
    use std::process::{Command, Stdio};
    let candidates: &[(&str, &[&str])] = if cfg!(target_os = "windows") {
        &[("clip", &[])]
    } else if cfg!(target_os = "macos") {
        &[("pbcopy", &[])]
    } else {
        &[
            ("wl-copy", &[]),
            ("xclip", &["-selection", "clipboard"]),
            ("xsel", &["--input", "--clipboard"]),
        ]
    };
    let mut last_err = "no clipboard utility found".to_string();
    for (cmd, args) in candidates {
        match Command::new(cmd)
            .args(*args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(mut child) => {
                if let Some(stdin) = child.stdin.as_mut() {
                    if let Err(e) = stdin.write_all(text.as_bytes()) {
                        last_err = e.to_string();
                        continue;
                    }
                }
                match child.wait() {
                    Ok(s) if s.success() => return Ok(()),
                    Ok(s) => last_err = format!("{cmd} exited with {s}"),
                    Err(e) => last_err = e.to_string(),
                }
            }
            Err(e) => last_err = format!("{cmd}: {e}"),
        }
    }
    Err(last_err)
}

/// Totals of the Gain tab as text, for terminals without room for the tiles.
fn headline_lines(lines: &mut Vec<Line>, s: &crate::gain::GainStats) {
    let green = Style::default().green();
    let bold = Modifier::BOLD;
    // Headline: the one number this tab exists for.
    lines.push(Line::from(vec![
        Span::styled(" ✦ TOKENS SAVED  ", green.add_modifier(bold)),
        Span::styled(
            crate::ui::format_num(s.tokens_saved),
            green.add_modifier(bold),
        ),
        Span::styled(
            format!("  ·  {:.1}% less than without tokenix", s.pct_saved),
            Style::default().dim(),
        ),
    ]));
    // No dollar figure here (see AGENTS.md, "`gain` reports tokens").
    let mut reduction = vec![Span::raw("   ")];
    reduction.extend(widgets::bar(s.pct_saved / 100.0, 28, Color::Green));
    lines.push(Line::from(reduction));
    lines.push(Line::from(""));

    lines.push(Line::from("token summary".bold()));
    lines.push(metric(
        "original",
        &crate::ui::format_num(s.tokens_original),
        Style::default().yellow(),
    ));
    lines.push(metric(
        "optimized",
        &crate::ui::format_num(s.tokens_used),
        Style::default().cyan(),
    ));
    lines.push(metric(
        "saved",
        &crate::ui::format_num(s.tokens_saved),
        green.add_modifier(bold),
    ));
    let ipct = s.intercepted as f64 / s.total_calls as f64 * 100.0;
    lines.push(Line::from(
        format!(
            "  {:<11}{} intercepted ({:.0}%) · {} passed",
            "calls", s.intercepted, ipct, s.passed
        )
        .dim(),
    ));
    lines.push(Line::from(""));
}

/// The headline numbers of the Gain tab: saved, before → after, calls.
///
/// No dollar figure here (see AGENTS.md, "`gain` reports tokens").
fn draw_gain_tiles(f: &mut Frame, area: Rect, s: &crate::gain::GainStats, scope: &str) {
    let cols = Layout::horizontal([
        Constraint::Fill(4),
        Constraint::Fill(3),
        Constraint::Fill(3),
    ])
    .spacing(1)
    .split(area);
    let num = crate::ui::format_num;
    let bar_line = |frac: f64, area: Rect, color: Color| {
        Line::from(widgets::bar(frac, area.width.saturating_sub(4) as usize, color).to_vec())
    };
    let pair = |label: &str, value: String, style: Style| {
        Line::from(vec![
            Span::styled(format!("{label:<11}"), theme::muted()),
            Span::styled(value, style),
        ])
    };
    let intercepted = s.intercepted as f64 / s.total_calls.max(1) as f64;

    let saved = vec![
        Line::from(num(s.tokens_saved).green().bold()),
        Line::from(format!("{:.1}% less than without tokenix", s.pct_saved).dim()),
        Line::default(),
        bar_line(s.pct_saved / 100.0, cols[0], Color::Green),
    ];
    let tokens = vec![
        pair("original", num(s.tokens_original), Style::new().yellow()),
        pair("optimized", num(s.tokens_used), Style::new().cyan()),
        Line::default(),
        bar_line(1.0 - s.pct_saved / 100.0, cols[1], Color::Cyan),
    ];
    let calls = vec![
        pair("optimized", s.intercepted.to_string(), Style::new().cyan()),
        pair("passed", s.passed.to_string(), Style::new()),
        Line::default(),
        bar_line(intercepted, cols[2], Color::Cyan),
    ];
    for (title, lines, area) in [
        (format!("tokens saved · {scope}"), saved, cols[0]),
        ("tokens".to_string(), tokens, cols[1]),
        (format!("hook calls · {}", s.total_calls), calls, cols[2]),
    ] {
        f.render_widget(Paragraph::new(lines).block(panel(title, false)), area);
    }
}

/// `  label      value` with the value styled — a gain summary metric row.
fn metric(label: &str, value: &str, style: Style) -> Line<'static> {
    Line::from(vec![
        Span::raw(format!("  {label:<11}")),
        Span::styled(value.to_string(), style),
    ])
}

/// `  name   count   saved  ████░░` — a labelled bar row for by-tool / by-command.
fn bar_row(label: &str, count: usize, saved: i64, max: i64) -> Line<'static> {
    let frac = saved as f64 / max.max(1) as f64;
    let [bar_on, bar_off] = widgets::bar(frac, 14, Color::Cyan);
    Line::from(vec![
        Span::raw(format!("  {:<16}", trunc(label, 16))),
        Span::styled(format!("{count:>5} "), Style::default().dim()),
        Span::styled(
            format!("{:>9}  ", crate::ui::format_num(saved)),
            Style::default().green(),
        ),
        bar_on,
        bar_off,
    ])
}

fn trunc(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        format!(
            "{}…",
            s.chars().take(max.saturating_sub(1)).collect::<String>()
        )
    }
}

fn short_path(p: &str) -> String {
    let path = std::path::Path::new(p);
    let parts: Vec<_> = path.components().collect();
    if parts.len() >= 2 {
        parts[parts.len() - 2..]
            .iter()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/")
    } else {
        p.to_string()
    }
}

/// Run the tokenix binary again with `args` and return its stdout (stderr if
/// stdout is empty). Output is plain text — colors auto-disable off a TTY.
fn capture(args: &[&str]) -> String {
    match capture_output(args) {
        Ok(o) => {
            let out = String::from_utf8_lossy(&o.stdout);
            if out.trim().is_empty() {
                String::from_utf8_lossy(&o.stderr).into_owned()
            } else {
                out.into_owned()
            }
        }
        Err(e) => e,
    }
}

/// Run this executable with `args` and keep its exit status and both streams.
fn capture_output(args: &[&str]) -> Result<std::process::Output, String> {
    // `TOKENIX_SELF_EXE` overrides the self-exec target. Needed by the headless
    // doc renderer: under `cargo test` the current exe is the test harness, so
    // re-execing it yields nothing and report tabs render empty.
    let exe = match std::env::var_os("TOKENIX_SELF_EXE") {
        Some(p) => std::path::PathBuf::from(p),
        None => {
            std::env::current_exe().map_err(|e| format!("cannot locate tokenix binary: {e}"))?
        }
    };
    std::process::Command::new(exe)
        .args(args)
        // The child must print, never open another shell. Its stdout is a pipe
        // (so the TTY gate already declines), but this makes it explicit and
        // survives any future change to how the redirect is decided.
        .env(NO_TUI_ENV, "1")
        .output()
        .map_err(|e| format!("failed to run `tokenix {}`: {e}", args.join(" ")))
}

/// What to show after `install-hook --tool all`: a success only when the command
/// succeeded and every agent is wired, otherwise the count and the reasons.
fn install_report(agents: &[AgentStatus], ok: bool, stderr: &str) -> Result<String, Vec<String>> {
    let wired = agents.iter().filter(|a| a.installed).count();
    let count = format!("{wired}/{} agents wired.", agents.len());
    if ok && wired == agents.len() {
        return Ok(format!("Hooks installed · {count}"));
    }
    let mut lines = vec![count];
    lines.extend(
        stderr
            .lines()
            .filter_map(|l| l.strip_prefix(crate::AGENT_FAILURE_PREFIX))
            .map(String::from),
    );
    if lines.len() == 1 {
        let missing: Vec<&str> = agents
            .iter()
            .filter(|a| !a.installed)
            .map(|a| a.name)
            .collect();
        lines.push(if missing.is_empty() {
            stderr.trim().to_string()
        } else {
            format!("still without a hook: {}", missing.join(", "))
        });
    }
    Err(lines)
}

/// `capture` for an owned argv — used by the background report worker thread,
/// which can't borrow the UI's argv slice.
fn capture_owned(args: &[String]) -> String {
    let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    capture(&refs)
}

/// Index the current repo with inherited stdio (so the progress bar shows), then
/// wait for a keypress before the caller restores the TUI.
fn run_index_foreground() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    println!("\nIndexing this repository… (Ctrl-C to abort)\n");
    let _ = std::process::Command::new(exe)
        .arg("index")
        .env(NO_TUI_ENV, "1")
        .status();
    print!("\nPress Enter to return to tokenix…");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    let _ = std::io::stdin().read_line(&mut line);
}

/// Why the index of `root` would be re-read before use; `None` when fresh or absent.
fn read_index_staleness(root: &std::path::Path) -> Option<String> {
    crate::store::open_db(root, false).ok()??;
    let st = crate::store::index_staleness(root);
    st.stale.then_some(st.reason)
}

fn read_index_stats() -> Option<(i64, i64, i64)> {
    let cwd = std::env::current_dir().ok()?;
    let root = crate::store::find_project_root(&cwd);
    let conn = crate::store::open_db(&root, false).ok()??;
    let s = crate::store::count_stats(&conn).ok()?;
    Some((s.files, s.chunks, s.total_tokens))
}

/// Tool prefix of a filter name: the segment before the first `-`
/// (`cargo-test` → `cargo`, `git-diff` → `git`, `bat` → `bat`).
fn tool_of(name: &str) -> &str {
    name.split_once('-').map(|(p, _)| p).unwrap_or(name)
}

fn group_by(filters: &[ActiveFilter], key: impl Fn(&ActiveFilter) -> String) -> Vec<Group> {
    use std::collections::BTreeMap;
    let mut map: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, af) in filters.iter().enumerate() {
        map.entry(key(af)).or_default().push(i);
    }
    map.into_iter()
        .map(|(label, mut idxs)| {
            idxs.sort_by(|&a, &b| filters[a].name.cmp(&filters[b].name));
            Group { label, idxs }
        })
        .collect()
}

/// Detect which AI harnesses have the tokenix hook/MCP wired, by checking the
/// known config files for a `tokenix` marker. Read-only.
fn detect_agents() -> Vec<AgentStatus> {
    let home = dirs::home_dir().unwrap_or_default();
    let cwd = std::env::current_dir().unwrap_or_default();
    let repo = crate::store::find_project_root(&cwd);

    vec![
        status(
            "Claude Code",
            &[
                (home.join(".claude/settings.json"), "global"),
                (repo.join(".claude/settings.local.json"), "local"),
            ],
        ),
        status(
            "Copilot",
            &[
                (home.join(".copilot/hooks/tokenix.json"), "global"),
                (repo.join(".github/hooks/hooks.json"), "local"),
            ],
        ),
        status("Codex", &[(home.join(".codex/hooks.json"), "global")]),
        status(
            "OpenCode",
            &[
                (
                    crate::opencode_global_dir_with(
                        std::env::var_os("XDG_CONFIG_HOME")
                            .as_deref()
                            .map(std::path::Path::new),
                        &home,
                    )
                    .join("plugins/tokenix.ts"),
                    "global",
                ),
                (
                    crate::opencode_global_dir_with(
                        std::env::var_os("XDG_CONFIG_HOME")
                            .as_deref()
                            .map(std::path::Path::new),
                        &home,
                    )
                    .join("opencode.json"),
                    "global",
                ),
                (
                    crate::opencode_global_dir_with(
                        std::env::var_os("XDG_CONFIG_HOME")
                            .as_deref()
                            .map(std::path::Path::new),
                        &home,
                    )
                    .join("opencode.jsonc"),
                    "global",
                ),
                (repo.join(".opencode/plugins/tokenix.ts"), "local"),
                (repo.join("opencode.json"), "local"),
                (repo.join("opencode.jsonc"), "local"),
            ],
        ),
        status(
            "Antigravity",
            &[
                (
                    home.join(".gemini/config/plugins/tokenix/hooks.json"),
                    "global",
                ),
                (repo.join(".agents/plugins/tokenix/hooks.json"), "local"),
            ],
        ),
    ]
}

fn status(name: &'static str, candidates: &[(std::path::PathBuf, &str)]) -> AgentStatus {
    let mut installed = false;
    let mut scopes: Vec<&str> = Vec::new();
    for (path, scope) in candidates {
        if file_has_tokenix(path) {
            installed = true;
            scopes.push(scope);
        }
    }
    AgentStatus {
        name,
        installed,
        scope: scopes.join(" + "),
    }
}

fn file_has_tokenix(path: &std::path::Path) -> bool {
    std::fs::read_to_string(path)
        .map(|s| crate::has_tokenix_hook(&s))
        .unwrap_or(false)
}

/// A path under the home directory, written with `~`.
fn tilde(path: &std::path::Path) -> String {
    match dirs::home_dir().and_then(|home| path.strip_prefix(home).ok().map(PathBuf::from)) {
        Some(rest) => std::path::Path::new("~").join(rest).display().to_string(),
        None => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_report_is_a_success_only_when_every_agent_is_wired() {
        let agents = |wired: usize| -> Vec<AgentStatus> {
            ["Claude Code", "Codex"]
                .into_iter()
                .enumerate()
                .map(|(i, name)| AgentStatus {
                    name,
                    installed: i < wired,
                    scope: String::new(),
                })
                .collect()
        };
        assert_eq!(
            install_report(&agents(2), true, ""),
            Ok("Hooks installed · 2/2 agents wired.".to_string())
        );
        let failed = install_report(
            &agents(1),
            false,
            "fail Codex: hooks.json is not valid JSON\nError: 1 of 6 targets could not be set up",
        )
        .unwrap_err();
        assert_eq!(
            failed,
            ["1/2 agents wired.", "Codex: hooks.json is not valid JSON"]
        );
        // No reason was given: name the agents.
        assert_eq!(
            install_report(&agents(1), true, "").unwrap_err(),
            ["1/2 agents wired.", "still without a hook: Codex"]
        );
        // Every hook is in place, but another target failed.
        assert_eq!(
            install_report(&agents(2), false, "fail MCP server: denied").unwrap_err(),
            ["2/2 agents wired.", "MCP server: denied"]
        );
    }

    #[test]
    fn spinner_frame_cycles_and_never_panics() {
        // Wraps over the frame set and stays in-bounds for a large tick.
        assert_eq!(spinner_frame(0), SPINNER_FRAMES[0]);
        assert_eq!(spinner_frame(SPINNER_FRAMES.len()), SPINNER_FRAMES[0]);
        assert_eq!(spinner_frame(usize::MAX), SPINNER_FRAMES[usize::MAX % 10]);
    }

    #[test]
    fn trunc_adds_ellipsis_only_when_over_width() {
        assert_eq!(trunc("short", 10), "short");
        assert_eq!(trunc("abcdef", 4), "abc…");
    }

    #[test]
    fn sections_are_contiguous_and_numbered_keys_land_on_their_first_tab() {
        let sections: Vec<usize> = Cmd::ALL.iter().map(|c| c.section()).collect();
        assert!(sections.windows(2).all(|w| w[0] <= w[1]), "{sections:?}");
        assert_eq!(*sections.last().unwrap(), Cmd::SECTIONS.len() - 1);
        let mut s = new_shell(Entry::default());
        s.jump_section(1);
        assert!(s.cmd == Cmd::Symbols);
        s.jump_section(3);
        assert!(s.cmd == Cmd::Doctor);
        // Walking right from the last tab wraps to the first.
        s.go_to(Cmd::Audit);
        s.switch_tab(1);
        assert!(s.cmd == Cmd::Stats);
    }

    #[test]
    fn code_report_tabs_build_their_argv_from_state() {
        let mut s = new_shell(Entry::tab(Cmd::Blast));
        assert_eq!(
            s.dyn_argv().unwrap(),
            vec!["blast", "--since", "HEAD", "--depth", "2"]
        );
        s.key_blast(KeyCode::Char('s'));
        s.key_blast(KeyCode::Char('d'));
        assert_eq!(
            s.dyn_argv().unwrap(),
            vec!["blast", "--since", "HEAD~1", "--depth", "3"]
        );

        s.go_to(Cmd::Pack);
        assert_eq!(
            s.dyn_argv().unwrap(),
            vec!["pack", "--budget", "8000", "--profile", "plan"]
        );
        s.key_pack(KeyCode::Char('b'));
        s.key_pack(KeyCode::Char('p'));
        s.key_pack(KeyCode::Char('c'));
        assert_eq!(
            s.dyn_argv().unwrap(),
            vec![
                "pack",
                "--budget",
                "16000",
                "--profile",
                "debug",
                "--changed"
            ]
        );
        assert_eq!(Cmd::Modules.argv().unwrap(), ["modules"]);
    }

    fn press(s: &mut Shell, code: KeyCode) -> bool {
        s.on_key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn ctrl(s: &mut Shell, c: char) -> bool {
        s.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL))
    }

    fn screen(s: &Shell, w: u16, h: u16) -> String {
        use ratatui::{backend::TestBackend, Terminal};
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| s.draw(f)).unwrap();
        let cells = &term.backend().buffer().content;
        cells
            .chunks(w as usize)
            .map(|row| row.iter().map(|c| c.symbol()).collect::<String>() + "\n")
            .collect()
    }

    #[test]
    fn every_tab_and_overlay_draws_at_any_size() {
        for tab in Cmd::ALL {
            let mut s = new_shell(Entry::tab(tab));
            s.reports
                .insert(tab.index(), "# Título\n  a:   b\n".repeat(80));
            for (w, h) in [(1, 1), (12, 4), (40, 10), (80, 24), (120, 34), (220, 60)] {
                screen(&s, w, h);
                s.help = true;
                screen(&s, w, h);
                s.help = false;
                s.palette = Some(Palette::default());
                screen(&s, w, h);
                s.palette = None;
            }
        }
    }

    #[test]
    fn navigation_shows_every_tab_when_wide_and_the_section_when_narrow() {
        let s = new_shell(Entry::tab(Cmd::Blast));
        let wide = screen(&s, 120, 34);
        for c in Cmd::ALL {
            assert!(wide.contains(c.title()), "{} missing", c.title());
        }
        let narrow = screen(&s, 80, 24);
        assert!(narrow.contains("Tokenmap") && narrow.contains("4 Health"));
        assert!(!narrow.contains("Studio"));
    }

    #[test]
    fn stats_actions_stay_visible_in_a_standard_terminal() {
        let mut s = new_shell(Entry::default());
        s.stats_confirm = true;
        s.stats_sel = 1;
        let text = screen(&s, 80, 24);
        assert!(text.contains("Generate ignore files"), "{text}");
        assert!(text.contains("Enter confirms"), "{text}");
    }

    #[test]
    fn command_palette_opens_a_tab_and_owns_the_keyboard() {
        let mut s = new_shell(Entry::default());
        ctrl(&mut s, 'p');
        for c in "quit".chars() {
            assert!(!press(&mut s, KeyCode::Char(c)), "`q` quit while typing");
        }
        // Esc closes the palette, not the dashboard.
        assert!(!press(&mut s, KeyCode::Esc));
        assert!(s.palette.is_none());

        press(&mut s, KeyCode::Char(':'));
        for c in "doct".chars() {
            press(&mut s, KeyCode::Char(c));
        }
        press(&mut s, KeyCode::Enter);
        assert!(s.cmd == Cmd::Doctor && s.palette.is_none());
        assert!(press(&mut s, KeyCode::Char('q')));
    }

    #[test]
    fn ctrl_c_quits_from_anywhere() {
        let mut s = new_shell(Entry::tab(Cmd::Pack));
        assert!(ctrl(&mut s, 'c'));
        assert!(!s.pack_changed, "Ctrl+C toggled the changed-files option");
        s.searching = true;
        assert!(ctrl(&mut s, 'c'));
    }

    #[test]
    fn opening_a_tab_from_the_palette_disarms_confirmations() {
        let mut s = new_shell(Entry::default());
        s.stats_confirm = true;
        s.run_action(Action::Open(Cmd::Stats));
        assert!(!s.stats_confirm);
    }

    #[test]
    fn switching_tabs_disarms_destructive_confirmations() {
        // Regression: an armed confirmation used to survive a tab switch, so
        // the first `x` after coming back deleted a filter with no prompt on
        // screen.
        let mut s = new_shell(Entry::tab(Cmd::Studio));
        s.studio_confirm_delete = true;
        s.stats_confirm = true;
        s.switch_tab(1);
        assert!(!s.studio_confirm_delete, "delete stayed armed across tabs");
        assert!(!s.stats_confirm, "install stayed armed across tabs");
    }

    /// Regenerate the README screenshots:
    /// `cargo test --bin tokenix render_docs_svg -- --ignored --nocapture`
    ///
    /// Only tabs whose content is public by construction are rendered here —
    /// bundled filters, this repo's own symbols and files, and build info. Usage
    /// reads the agents' transcripts and is deliberately excluded. Gain reads the
    /// hook log, so it is drawn only from an explicit `TOKENIX_HOME`:
    /// `scripts/readme-prints.sh` fills a throwaway one by running real commands.
    // The doc comment has to precede the attributes: between `#[test]` and
    // `#[ignore]` it makes rustc re-apply `#[test]` in the expansion
    // (`duplicate_macro_attributes`), which fails the `-D warnings` gate.
    #[test]
    #[ignore = "writes .github/prints/*.svg; run explicitly"]
    fn render_docs_svg() {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;

        const SAFE_TABS: &[(Cmd, &str)] = &[
            (Cmd::Filters, "filters"),
            (Cmd::Stats, "stats"),
            (Cmd::Doctor, "doctor"),
            (Cmd::Tokenmap, "tokenmap"),
            (Cmd::Symbols, "symbols"),
            (Cmd::Modules, "modules"),
            (Cmd::Blast, "blast"),
            (Cmd::Pack, "pack"),
        ];

        // Report tabs self-exec. Under `cargo test` the current exe is the test
        // harness, so point them at the real binary: the nearest one in a parent
        // directory, since how deep cargo puts the harness depends on its version.
        let harness = std::env::current_exe().expect("current exe");
        let name = format!("tokenix{}", std::env::consts::EXE_SUFFIX);
        let bin = harness
            .ancestors()
            .skip(1)
            .map(|dir| dir.join(&name))
            .find(|bin| bin.is_file())
            .expect("build the binary first (`cargo build`)");
        std::env::set_var("TOKENIX_SELF_EXE", &bin);

        let out = std::path::Path::new(".github/prints");
        std::fs::create_dir_all(out).expect("prints dir");

        let mut tabs = SAFE_TABS.to_vec();
        // The palette is drawn over a tab, so it only needs a name of its own.
        tabs.push((Cmd::Blast, "commands"));
        if std::env::var_os("TOKENIX_HOME").is_some() {
            tabs.push((Cmd::Gain, "gain"));
        }

        for (tab, name) in &tabs {
            let mut shell = new_shell(Entry {
                tab: *tab,
                usage_group: 0,
                global: false,
            });

            // Show the new tabs doing something, not their first frame.
            match tab {
                // A failing test run says more than the first filter of the list.
                Cmd::Filters => {
                    let cargo = shell.groups().iter().position(|g| g.label == "cargo");
                    shell.jump_sel(cargo.expect("cargo group"));
                    shell.pane = Pane::Filters;
                    let test = shell
                        .visible_filters()
                        .iter()
                        .position(|&fi| shell.filters[fi].name == "cargo-test");
                    shell.jump_sel(test.expect("cargo-test filter"));
                }
                Cmd::Symbols => {
                    shell.explorer.ensure_loaded();
                    shell.explorer.key(KeyCode::Char('/'));
                    for c in "run_hook".chars() {
                        shell.explorer.key_search(KeyCode::Char(c));
                    }
                    shell.explorer.key_search(KeyCode::Enter);
                    shell.explorer.key(KeyCode::Tab);
                }
                // Diff the last commit so the report is not empty on a clean tree.
                Cmd::Blast => {
                    shell.blast_ref = 1;
                    shell.palette = (*name == "commands").then(Palette::default);
                }
                _ => {}
            }

            // Doctor and Tokenmap load on a background thread, so a frame
            // drawn immediately captures the spinner. Pump until the loaders go
            // quiet — bounded, because a hung child must fail the render rather
            // than block the suite forever.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while shell.pump() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "{name}: background load did not settle in 60s"
                );
                std::thread::sleep(std::time::Duration::from_millis(50));
            }

            shell.theme = Theme::for_docs();
            let mut term = Terminal::new(TestBackend::new(120, 34)).expect("test terminal");
            term.draw(|f| shell.draw(f)).expect("draw");
            let svg = crate::docshot::buffer_to_svg(term.backend().buffer());
            let path = out.join(format!("{name}.svg"));
            std::fs::write(&path, svg).expect("write svg");
            println!("wrote {}", path.display());
        }
    }

    #[test]
    fn entry_opens_the_requested_tab_and_scope() {
        let s = new_shell(Entry {
            tab: Cmd::Usage,
            usage_group: 2,
            global: true,
        });
        assert!(s.cmd == Cmd::Usage);
        assert_eq!(s.usage_group, 2);
        assert!(s.usage_global && s.gain_global);
        // The seeded state must reach the captured argv, not just the struct.
        assert_eq!(
            s.dyn_argv().unwrap(),
            vec!["usage", "blocks", "--all-projects"]
        );
    }
}
