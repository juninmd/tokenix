//! Absolute token-spend analytics from local agent transcripts.
//!
//! This is the spend-side counterpart to `gain` (which measures savings): it
//! reads the real `usage` blocks AI agents write to their on-disk histories and
//! reports how many tokens were consumed, broken down
//! by day/week/month/session/model/project, plus rolling 5-hour billing blocks.
//!
//! Cost is only what the agent itself logged next to those tokens. tokenix keeps
//! no price table: one goes stale with every model release.

use anyhow::Result;
use colored::Colorize;
use jiff::civil::Date;
use jiff::{SignedDuration, Timestamp, ZonedDateTime};
use serde::Serialize;
use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Length of a billing block (Anthropic's rolling 5-hour window).
const BLOCK_HOURS: i64 = 5;

#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
#[clap(rename_all = "kebab-case")]
pub enum Group {
    Daily,
    Weekly,
    Monthly,
    Session,
    Model,
    Project,
    Blocks,
}

pub struct Options {
    pub group: Group,
    pub since: Option<String>,
    pub until: Option<String>,
    pub all_projects: bool,
    pub statusline: bool,
    pub json: bool,
    pub path: PathBuf,
}

#[derive(Clone, Debug)]
struct Record {
    ts: Timestamp,
    model: String,
    project: String,
    session: String,
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
    logged_cost: Option<f64>,
}

impl Record {
    fn tokens(&self) -> u64 {
        self.input + self.output + self.cache_read + self.cache_write
    }
}

/// Sum of the costs agents logged, and whether some record had none.
#[derive(Default, Clone, Copy, Serialize)]
struct LoggedCost {
    /// `null` when no record carries a logged cost.
    #[serde(rename = "cost_usd")]
    usd: Option<f64>,
    /// Some records had no logged cost, so the sum is a lower bound.
    #[serde(rename = "cost_partial")]
    partial: bool,
}

impl LoggedCost {
    fn of<'a>(records: impl IntoIterator<Item = &'a Record>) -> Self {
        let mut cost = Self::default();
        for r in records {
            cost.add(r.logged_cost);
        }
        cost
    }

    fn add(&mut self, logged: Option<f64>) {
        match logged {
            Some(c) => self.usd = Some(self.usd.unwrap_or(0.0) + c),
            None => self.partial = true,
        }
    }

    fn scaled(self, factor: f64) -> Self {
        Self {
            usd: self.usd.map(|c| c * factor),
            ..self
        }
    }
}

#[derive(Default, Serialize)]
struct Row {
    key: String,
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
    tokens: u64,
    #[serde(flatten)]
    cost: LoggedCost,
}

pub fn run(opts: Options) -> Result<()> {
    let records = collect_records(&opts)?;

    if opts.statusline {
        print_statusline(&records);
        return Ok(());
    }

    if matches!(opts.group, Group::Blocks) {
        return report_blocks(&records, &opts);
    }

    let mut rows = aggregate(&records, &opts);
    sort_rows(&mut rows, opts.group);

    let total = totals(&records);
    if opts.json {
        let forecast = month_forecast(&records);
        let out = serde_json::json!({
            "group": format!("{:?}", opts.group).to_lowercase(),
            "rows": rows,
            "total": total,
            "month_forecast_usd": forecast.usd,
        });
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else {
        print_table(&rows, &total, &opts, &records);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Collection
// ---------------------------------------------------------------------------

fn collect_records(opts: &Options) -> Result<Vec<Record>> {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    let since = parse_date_flag(opts.since.as_deref(), "--since")?;
    let until = parse_date_flag(opts.until.as_deref(), "--until")?;
    let scope = if opts.all_projects {
        None
    } else {
        Some(current_project(&opts.path))
    };

    let mut records = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for (agent_key, root) in crate::transcripts::roots(&home) {
        if !root.exists() {
            continue;
        }
        for path in crate::transcripts::transcript_files(&root, agent_key) {
            let ext = path.extension().and_then(|x| x.to_str()).unwrap_or("");
            if !matches!(ext, "jsonl" | "json") {
                continue;
            }
            parse_file(&path, &mut records, &mut seen);
        }
    }

    records.retain(|r| {
        let d = local(r.ts).date();
        since.map(|s| d >= s).unwrap_or(true)
            && until.map(|u| d <= u).unwrap_or(true)
            && scope.as_deref().map(|s| r.project == s).unwrap_or(true)
    });
    records.sort_by_key(|r| r.ts);
    Ok(records)
}

fn parse_file(path: &Path, out: &mut Vec<Record>, seen: &mut HashSet<String>) {
    // Bytes decoded lossily: one non-UTF-8 byte must not drop the whole
    // transcript's usage (`read_to_string` fails on the entire file).
    let Ok(bytes) = std::fs::read(path) else {
        return;
    };
    let raw = String::from_utf8_lossy(&bytes);
    let session_fallback = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("?")
        .to_string();
    for line in raw.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if let Some(rec) = record_from_value(&v, &session_fallback, seen) {
            out.push(rec);
        }
    }
}

fn record_from_value(
    v: &Value,
    session_fallback: &str,
    seen: &mut HashSet<String>,
) -> Option<Record> {
    let message = v.get("message");
    let usage = message
        .and_then(|m| m.get("usage"))
        .or_else(|| v.get("usage"))?;

    let input = u64_at(usage, "input_tokens");
    let output = u64_at(usage, "output_tokens");
    let cache_read = u64_at(usage, "cache_read_input_tokens");
    let cache_write = u64_at(usage, "cache_creation_input_tokens");
    if input + output + cache_read + cache_write == 0 {
        return None;
    }
    // Dedup replayed lines by (message id, requestId) when both are present.
    let msg_id = message
        .and_then(|m| m.get("id"))
        .and_then(|x| x.as_str())
        .unwrap_or("");
    let req_id = v.get("requestId").and_then(|x| x.as_str()).unwrap_or("");
    if !msg_id.is_empty() && !req_id.is_empty() {
        let key = format!("{msg_id}|{req_id}");
        if !seen.insert(key) {
            return None;
        }
    }

    // A record without a readable time cannot be placed in a day, month or
    // 5-hour block. Stamping it "now" billed old usage to today.
    let ts = v
        .get("timestamp")
        .and_then(|x| x.as_str())
        .and_then(parse_ts)?;

    let model = message
        .and_then(|m| m.get("model"))
        .or_else(|| v.get("model"))
        .and_then(|x| x.as_str())
        .unwrap_or("unknown")
        .to_string();

    let project = v
        .get("cwd")
        .and_then(|x| x.as_str())
        .map(basename)
        .unwrap_or_else(|| "?".to_string());

    let session = v
        .get("sessionId")
        .and_then(|x| x.as_str())
        .unwrap_or(session_fallback)
        .to_string();

    let logged_cost = v
        .get("costUSD")
        .or_else(|| v.get("cost_usd"))
        .and_then(|x| x.as_f64());

    Some(Record {
        ts,
        model,
        project,
        session,
        input,
        output,
        cache_read,
        cache_write,
        logged_cost,
    })
}

fn u64_at(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(|x| x.as_u64()).unwrap_or(0)
}

fn parse_ts(s: &str) -> Option<Timestamp> {
    s.parse().ok()
}

/// A date flag that was given but cannot be read is an error, not "no bound":
/// silently dropping it reported all-time totals as if the range applied.
fn parse_date_flag(raw: Option<&str>, flag: &str) -> Result<Option<Date>> {
    match raw {
        None => Ok(None),
        Some(value) => match parse_date(value) {
            Some(date) => Ok(Some(date)),
            None => anyhow::bail!("invalid {flag} {value:?}: expected YYYY-MM-DD"),
        },
    }
}

fn parse_date(s: &str) -> Option<Date> {
    Date::strptime("%Y-%m-%d", s.trim()).ok()
}

/// Instant rendered in the machine's timezone, for day/hour bucketing.
fn local(ts: Timestamp) -> ZonedDateTime {
    ts.to_zoned_datetime(jiff::tz::TimeZone::system())
}

fn basename(p: &str) -> String {
    p.replace('\\', "/")
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(p)
        .to_string()
}

fn current_project(path: &Path) -> String {
    std::fs::canonicalize(path)
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
        .unwrap_or_else(|| basename(&path.to_string_lossy()))
}

// ---------------------------------------------------------------------------
// Aggregation
// ---------------------------------------------------------------------------

fn group_key(r: &Record, group: Group) -> String {
    match group {
        Group::Daily => local(r.ts).strftime("%Y-%m-%d").to_string(),
        Group::Weekly => {
            let iso = local(r.ts).date().iso_week_date();
            format!("{}-W{:02}", iso.year(), iso.week())
        }
        Group::Monthly => local(r.ts).strftime("%Y-%m").to_string(),
        // Full id: `short()` is only for display, and as a key it merged
        // sessions that share their first 19 characters.
        Group::Session => r.session.clone(),
        Group::Model => r.model.clone(),
        Group::Project => r.project.clone(),
        Group::Blocks => unreachable!(),
    }
}

fn aggregate(records: &[Record], opts: &Options) -> Vec<Row> {
    use std::collections::HashMap;
    let mut map: HashMap<String, Row> = HashMap::new();
    for r in records {
        let key = group_key(r, opts.group);
        let row = map.entry(key.clone()).or_insert_with(|| Row {
            key,
            ..Default::default()
        });
        row.input += r.input;
        row.output += r.output;
        row.cache_read += r.cache_read;
        row.cache_write += r.cache_write;
        row.tokens += r.tokens();
        row.cost.add(r.logged_cost);
    }
    map.into_values().collect()
}

fn sort_rows(rows: &mut [Row], group: Group) {
    match group {
        // Chronological keys read best ascending.
        Group::Daily | Group::Weekly | Group::Monthly => rows.sort_by(|a, b| a.key.cmp(&b.key)),
        // Everything else: biggest spenders first, by the one measure every
        // record carries.
        _ => rows.sort_by_key(|r| std::cmp::Reverse(r.tokens)),
    }
}

fn totals(records: &[Record]) -> Row {
    let mut t = Row {
        key: "TOTAL".to_string(),
        ..Default::default()
    };
    for r in records {
        t.input += r.input;
        t.output += r.output;
        t.cache_read += r.cache_read;
        t.cache_write += r.cache_write;
        t.tokens += r.tokens();
        t.cost.add(r.logged_cost);
    }
    t
}

/// Linear month-end projection from logged spend so far this calendar month.
fn month_forecast(records: &[Record]) -> LoggedCost {
    let today = ZonedDateTime::now().date();
    let month = LoggedCost::of(records.iter().filter(|r| {
        let d = local(r.ts).date();
        d.year() == today.year() && d.month() == today.month()
    }));
    // `day()` is 1-based, so no zero guard is needed (the old one was dead code).
    month.scaled(today.days_in_month() as f64 / today.day() as f64)
}

// ---------------------------------------------------------------------------
// Blocks (5-hour billing windows)
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct Block {
    start: String,
    end: String,
    tokens: u64,
    #[serde(flatten)]
    cost: LoggedCost,
    active: bool,
    burn_per_min: Option<f64>,
    projected_cost_usd: Option<f64>,
}

fn report_blocks(records: &[Record], opts: &Options) -> Result<()> {
    let mut blocks: Vec<Block> = Vec::new();
    let now = Timestamp::now();
    let mut iter = records.iter();
    if let Some(first) = iter.next() {
        let mut start = floor_hour(first.ts);
        let mut tok = 0u64;
        let mut cost = LoggedCost::default();
        let mut latest = first.ts;
        let flush = |start: Timestamp,
                     latest: Timestamp,
                     tok: u64,
                     cost: LoggedCost,
                     now: Timestamp|
         -> Block {
            let end = start + SignedDuration::from_hours(BLOCK_HOURS);
            let active = now < end && now >= start;
            let (burn, proj) = if active {
                let mins = minutes_between(start, now).max(1) as f64;
                let burn = tok as f64 / mins;
                // Extrapolating from a minutes-old sample over a 5-hour block
                // produces headline numbers dominated by noise (one request at
                // minute 1 projected 300× its cost). Only project once there is
                // enough of the block observed for the rate to mean something.
                const MIN_MINUTES_FOR_PROJECTION: f64 = 15.0;
                let proj = if mins >= MIN_MINUTES_FOR_PROJECTION {
                    let remaining = minutes_between(now, end).max(0) as f64;
                    cost.usd.map(|c| c + (c / mins) * remaining)
                } else {
                    None
                };
                (Some(burn), proj)
            } else {
                (None, None)
            };
            let _ = latest;
            Block {
                start: local(start).strftime("%Y-%m-%d %H:%M").to_string(),
                end: local(end).strftime("%H:%M").to_string(),
                tokens: tok,
                cost,
                active,
                burn_per_min: burn,
                projected_cost_usd: proj,
            }
        };
        for r in std::iter::once(first).chain(iter) {
            if r.ts >= start + SignedDuration::from_hours(BLOCK_HOURS) {
                blocks.push(flush(start, latest, tok, cost, now));
                start = floor_hour(r.ts);
                tok = 0;
                cost = LoggedCost::default();
            }
            tok += r.tokens();
            cost.add(r.logged_cost);
            latest = r.ts;
        }
        blocks.push(flush(start, latest, tok, cost, now));
    }

    if opts.json {
        println!("{}", serde_json::to_string_pretty(&blocks)?);
        return Ok(());
    }

    println!("{}", "Usage — 5-hour blocks".bold());
    if blocks.is_empty() {
        println!("  {}", "no usage records found".dimmed());
        return Ok(());
    }
    for b in &blocks {
        let marker = if b.active {
            " ● active".green().to_string()
        } else {
            String::new()
        };
        println!(
            "  {}→{}  {:>10}  {:>9}{}",
            b.start,
            b.end,
            fmt_tokens(b.tokens),
            fmt_logged(b.cost),
            marker
        );
        if b.active {
            if let Some(burn) = b.burn_per_min {
                let proj = b
                    .projected_cost_usd
                    .map(|p| format!(" · projected {}", fmt_cost(p)))
                    .unwrap_or_default();
                println!("          🔥 {burn:.0} tok/min{proj}");
            }
        }
    }
    Ok(())
}

fn floor_hour(ts: Timestamp) -> Timestamp {
    let z = local(ts);
    z.with()
        .minute(0)
        .second(0)
        .subsec_nanosecond(0)
        .build()
        .map(|t| t.timestamp())
        .unwrap_or(ts)
}

/// Whole minutes from `from` to `to` (truncated toward zero).
fn minutes_between(from: Timestamp, to: Timestamp) -> i64 {
    to.duration_since(from).as_secs() / 60
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

fn print_table(rows: &[Row], total: &Row, opts: &Options, records: &[Record]) {
    let title = format!("Usage — {:?}", opts.group).to_lowercase();
    println!("{}", title.bold());
    if rows.is_empty() {
        println!("  {}", "no usage records found".dimmed());
        return;
    }
    println!(
        "  {:<22} {:>10} {:>10} {:>10} {:>10} {:>11}",
        "key".dimmed(),
        "input".dimmed(),
        "output".dimmed(),
        "cache".dimmed(),
        "tokens".dimmed(),
        "cost".dimmed()
    );
    for r in rows {
        println!(
            "  {:<22} {:>10} {:>10} {:>10} {:>10} {:>11}",
            short(&r.key),
            fmt_tokens(r.input),
            fmt_tokens(r.output),
            fmt_tokens(r.cache_read + r.cache_write),
            fmt_tokens(r.tokens),
            fmt_logged(r.cost)
        );
    }
    println!(
        "  {:<22} {:>10} {:>10} {:>10} {:>10} {:>11}",
        "TOTAL".bold(),
        fmt_tokens(total.input),
        fmt_tokens(total.output),
        fmt_tokens(total.cache_read + total.cache_write),
        fmt_tokens(total.tokens),
        fmt_logged(total.cost).bold()
    );
    let forecast = month_forecast(records);
    if forecast.usd.is_some() && matches!(opts.group, Group::Daily | Group::Monthly | Group::Weekly)
    {
        println!(
            "  {} {}",
            "month-end forecast:".dimmed(),
            fmt_logged(forecast).yellow()
        );
    }
    if total.cost.partial {
        println!(
            "  {}",
            "cost: only what the agent logged; — means it logged none".dimmed()
        );
    }
}

fn print_statusline(records: &[Record]) {
    let now = Timestamp::now();
    let today = local(now).date();
    let mut cost = LoggedCost::default();
    let mut tokens = 0u64;
    for r in records.iter().filter(|r| local(r.ts).date() == today) {
        cost.add(r.logged_cost);
        tokens += r.tokens();
    }
    // Active-block burn rate.
    let win_start = now - SignedDuration::from_hours(BLOCK_HOURS);
    // Divide by the minutes actually observed, not the full 5-hour window: a
    // session 10 minutes old reported ~1/30th of its real rate, and disagreed
    // with the same number in `report_blocks`.
    let burn = records.iter().find(|r| r.ts >= win_start).map(|first| {
        let tok: u64 = records
            .iter()
            .filter(|r| r.ts >= win_start)
            .map(|r| r.tokens())
            .sum();
        let mins = minutes_between(first.ts, now).max(1) as f64;
        tok as f64 / mins
    });
    let mut parts = vec![format!("{} tok today", fmt_tokens(tokens))];
    if cost.usd.is_some() {
        parts.insert(0, fmt_logged(cost));
    }
    if let Some(b) = burn {
        parts.push(format!("🔥{:.0}/min", b));
    }
    println!("{}", parts.join(" · "));
}

fn short(s: &str) -> String {
    if s.chars().count() > 20 {
        format!("{}…", s.chars().take(19).collect::<String>())
    } else {
        s.to_string()
    }
}

fn fmt_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}K", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

/// `—` when nothing was logged, `≥` when only part of the records were.
fn fmt_logged(cost: LoggedCost) -> String {
    match cost.usd {
        None => "—".to_string(),
        Some(c) if cost.partial => format!("≥{}", fmt_cost(c)),
        Some(c) => fmt_cost(c),
    }
}

fn fmt_cost(c: f64) -> String {
    if c >= 100.0 {
        format!("${:.0}", c)
    } else if c >= 1.0 {
        format!("${:.2}", c)
    } else {
        format!("${:.4}", c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(model: &str, input: u64, cache_read: u64, logged: Option<f64>) -> Record {
        Record {
            ts: Timestamp::now(),
            model: model.to_string(),
            project: "proj".to_string(),
            session: "sess".to_string(),
            input,
            output: 0,
            cache_read,
            cache_write: 0,
            logged_cost: logged,
        }
    }

    #[test]
    fn usage_without_a_timestamp_is_not_billed_to_now() {
        let v = serde_json::json!({"message": {"usage": {"input_tokens": 5}}});
        assert!(record_from_value(&v, "s", &mut HashSet::new()).is_none());
        let dated = serde_json::json!({
            "timestamp": "2026-08-01T10:00:00Z",
            "message": {"usage": {"input_tokens": 5}}
        });
        assert!(record_from_value(&dated, "s", &mut HashSet::new()).is_some());
    }

    #[test]
    fn session_group_keys_keep_sessions_with_a_shared_prefix_apart() {
        let rec = |session: &str| Record {
            ts: Timestamp::now(),
            model: String::new(),
            project: String::new(),
            session: session.to_string(),
            input: 0,
            output: 0,
            cache_read: 0,
            cache_write: 0,
            logged_cost: None,
        };
        let a = group_key(&rec("session-2026-08-01-run1-x"), Group::Session);
        let b = group_key(&rec("session-2026-08-01-run2-x"), Group::Session);
        assert_ne!(a, b);
    }

    #[test]
    fn date_flags_reject_unreadable_values() {
        assert_eq!(parse_date_flag(None, "--since").unwrap(), None);
        assert!(parse_date_flag(Some("2026-08-01"), "--since")
            .unwrap()
            .is_some());
        assert!(parse_date_flag(Some("yesterday"), "--since").is_err());
        assert!(parse_date_flag(Some("2026-13-01"), "--until").is_err());
    }

    #[test]
    fn tokens_counts_every_category() {
        // Cache reads and writes are billed tokens; leaving them out of the total
        // understates real spend by the category that usually dominates it.
        let r = Record {
            cache_write: 4,
            output: 2,
            ..rec("model-a", 1, 3, None)
        };
        assert_eq!(r.tokens(), 10);
    }

    #[test]
    fn cost_is_only_what_the_agent_logged() {
        let logged = rec("model-a", 10, 0, Some(1.5));
        let unlogged = rec("model-a", 1_000_000, 0, None);

        let none = LoggedCost::of([&unlogged]);
        assert_eq!(none.usd, None, "tokens alone never become a price");
        assert_eq!(fmt_logged(none), "—");

        let all = LoggedCost::of([&logged, &logged]);
        assert_eq!(fmt_logged(all), "$3.00");

        // A sum that misses records is a lower bound and says so.
        let some = LoggedCost::of([&logged, &unlogged]);
        assert!(some.partial);
        assert_eq!(fmt_logged(some), "≥$1.50");
    }

    #[test]
    fn json_rows_report_an_unlogged_cost_as_null() {
        let row = serde_json::to_value(totals(&[rec("model-a", 10, 0, None)])).unwrap();
        assert!(row["cost_usd"].is_null());
        assert_eq!(row["cost_partial"], true);
    }

    #[test]
    fn forecast_month_length_handles_leap_years_and_december() {
        assert_eq!(Date::constant(2026, 1, 1).days_in_month(), 31);
        assert_eq!(Date::constant(2026, 2, 1).days_in_month(), 28);
        assert_eq!(Date::constant(2024, 2, 1).days_in_month(), 29); // leap
        assert_eq!(Date::constant(2026, 4, 1).days_in_month(), 30);
        assert_eq!(Date::constant(2026, 12, 1).days_in_month(), 31); // year rollover path
    }

    #[test]
    fn month_forecast_extrapolates_from_days_elapsed() {
        // One record in the current month, with a logged cost.
        let r = rec("model-a", 1_000_000, 0, Some(10.0));
        let today = ZonedDateTime::now().date();
        let expected = 10.0 / today.day() as f64 * today.days_in_month() as f64;
        assert!((month_forecast(&[r]).usd.unwrap() - expected).abs() < 1e-9);
    }

    #[test]
    fn month_forecast_ignores_other_months() {
        let mut old = rec("model-a", 1_000_000, 0, Some(10.0));
        old.ts = Timestamp::now() - SignedDuration::from_hours(24 * 400);
        assert_eq!(month_forecast(&[old]).usd, None);
    }

    #[test]
    fn parse_helpers_accept_rfc3339_and_iso_dates_only() {
        assert!(parse_ts("2026-08-01T10:00:00Z").is_some());
        assert!(parse_ts("2026-08-01T10:00:00-03:00").is_some());
        assert!(parse_ts("not a time").is_none());
        assert_eq!(parse_date(" 2026-08-01 ").map(|d| d.day()), Some(1));
        assert!(parse_date("2026-13-01").is_none());
        assert!(parse_date("garbage").is_none());
    }

    #[test]
    fn totals_sum_every_record() {
        let rows = vec![
            rec("model-a", 10, 5, Some(1.0)),
            rec("model-a", 20, 0, Some(2.5)),
        ];
        let t = totals(&rows);
        assert_eq!(t.input, 30);
        assert_eq!(t.cache_read, 5);
        assert_eq!(t.tokens, 35);
        assert!((t.cost.usd.unwrap() - 3.5).abs() < 1e-9);
    }

    #[test]
    fn floor_hour_drops_minutes_seconds_and_nanos() {
        let ts = local(Timestamp::now())
            .with()
            .minute(43)
            .second(21)
            .build()
            .unwrap()
            .timestamp();
        let floored = local(floor_hour(ts));
        assert_eq!(floored.minute(), 0);
        assert_eq!(floored.second(), 0);
        assert_eq!(floored.hour(), local(ts).hour());
    }

    #[test]
    fn duplicate_usage_lines_are_counted_once() {
        // Transcripts replay the same assistant message (resume, fork), and both
        // copies carry the same usage block. Counting both double-bills the user.
        let line = serde_json::json!({
            "timestamp": "2026-08-01T10:00:00Z",
            "requestId": "req-1",
            "message": {
                "id": "msg-1",
                "model": "model-a",
                "usage": { "input_tokens": 100, "output_tokens": 5 }
            }
        });
        let mut seen = HashSet::new();
        assert!(record_from_value(&line, "fallback", &mut seen).is_some());
        assert!(
            record_from_value(&line, "fallback", &mut seen).is_none(),
            "the same (message id, requestId) must not be billed twice"
        );
    }

    #[test]
    fn records_without_usage_are_skipped() {
        let mut seen = HashSet::new();
        let no_usage = serde_json::json!({ "message": { "model": "model-a" } });
        assert!(record_from_value(&no_usage, "f", &mut seen).is_none());
        // All-zero usage carries no information either.
        let zeros = serde_json::json!({
            "message": { "usage": { "input_tokens": 0, "output_tokens": 0 } }
        });
        assert!(record_from_value(&zeros, "f", &mut seen).is_none());
    }

    #[test]
    fn cache_fields_are_read_from_the_usage_block() {
        let mut seen = HashSet::new();
        let v = serde_json::json!({
            "timestamp": "2026-08-01T10:00:00Z",
            "message": {
                "model": "model-a",
                "usage": {
                    "input_tokens": 1,
                    "output_tokens": 2,
                    "cache_read_input_tokens": 30,
                    "cache_creation_input_tokens": 40
                }
            }
        });
        let r = record_from_value(&v, "f", &mut seen).expect("record");
        assert_eq!((r.cache_read, r.cache_write), (30, 40));
        assert_eq!(r.tokens(), 73);
    }
}
