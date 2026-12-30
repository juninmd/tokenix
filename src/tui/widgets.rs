//! Shared look of the dashboard: panels, bars, lists, and the styling of plain
//! report text and source code. Colors are slots, see `theme`.

use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Color, Style};
use ratatui::symbols::border;
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, Borders, List, ListItem, Padding, Paragraph, Scrollbar, ScrollbarOrientation,
    ScrollbarState,
};
use ratatui::Frame;

use super::theme;

/// Rows a panel spends on its title and the space under it.
pub const PANEL_ROWS: u16 = 2;

/// The one container: a shaded surface with a rule on its left that lights up
/// when the panel has the focus.
pub fn panel(title: impl Into<String>, focused: bool) -> Block<'static> {
    let title: String = title.into();
    let (set, rule, text) = if focused {
        (border::THICK, theme::brand(), theme::brand().bold())
    } else {
        (border::PLAIN, theme::faint(), theme::heading())
    };
    // The part after the first `·` is detail, not the name of the panel.
    let title = title.trim().to_string();
    let line = match title.split_once(" · ") {
        Some((name, detail)) => Line::from(vec![
            Span::styled(format!(" {name}"), text),
            Span::styled(format!("  {detail}"), theme::muted()),
        ]),
        None => Line::from(Span::styled(format!(" {title}"), text)),
    };
    Block::new()
        .borders(Borders::LEFT)
        .border_set(set)
        .border_style(rule)
        .style(Style::new().bg(Color::Black))
        .title(line)
        .title_alignment(Alignment::Left)
        .padding(Padding::new(1, 1, 1, 0))
}

pub fn list_widget(items: Vec<ListItem>, title: String, focused: bool) -> List {
    let items = if items.is_empty() {
        vec![ListItem::new(Span::styled("no results", theme::muted()))]
    } else {
        items
    };
    List::new(items)
        .block(panel(title, focused))
        .highlight_style(theme::selected(focused))
        .highlight_symbol(" ")
}

/// Scroll position on the right edge of a panel; nothing when it all fits.
pub fn scrollbar(f: &mut Frame, area: Rect, max_scroll: u16, scroll: u16) {
    if max_scroll == 0 || area.height <= PANEL_ROWS {
        return;
    }
    let track = Rect {
        y: area.y + PANEL_ROWS,
        height: area.height - PANEL_ROWS,
        ..area
    };
    let mut state = ScrollbarState::new(max_scroll as usize + 1)
        .viewport_content_length(track.height as usize)
        .position(scroll as usize);
    f.render_stateful_widget(
        Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .begin_symbol(None)
            .end_symbol(None)
            .track_symbol(None)
            .thumb_symbol("▐")
            .thumb_style(theme::faint()),
        track,
        &mut state,
    );
}

/// A proportion as a heavy line over a light one, readable without color too.
pub fn bar(frac: f64, width: usize, color: Color) -> [Span<'static>; 2] {
    let filled = ((frac.clamp(0.0, 1.0) * width as f64).round() as usize).min(width);
    [
        Span::styled("━".repeat(filled), Style::new().fg(color)),
        Span::styled("─".repeat(width - filled), theme::faint()),
    ]
}

/// Key hints written as `key: label · key: label`, keeping only the ones that
/// fit whole in `width`.
pub fn hints(text: &str, width: usize) -> Line<'static> {
    let mut spans: Vec<Span> = Vec::new();
    let mut used = 0;
    for hint in text.split(" · ") {
        let (key, label) = hint.split_once(": ").unwrap_or(("", hint));
        let sep = if spans.is_empty() { "" } else { "   " };
        let gap = if key.is_empty() { "" } else { " " };
        used += [sep, key, gap, label]
            .iter()
            .map(|s| s.chars().count())
            .sum::<usize>();
        if used > width {
            break;
        }
        spans.push(Span::raw(sep));
        spans.push(Span::styled(key.to_string(), theme::heading()));
        spans.push(Span::styled(format!("{gap}{label}"), theme::muted()));
    }
    Line::from(spans)
}

/// Lines `scroll..` of a plain-text report, styled. Only what is on screen is
/// styled, so a long report costs the same per frame as a short one.
pub fn report(body: &str, scroll: u16, height: u16) -> Paragraph<'static> {
    let lines: Vec<Line> = body
        .lines()
        .skip(scroll as usize)
        .take(height as usize)
        .map(report_line)
        .collect();
    Paragraph::new(lines)
}

/// Give structure to one line of CLI output. The text itself never changes.
pub fn report_line(line: &str) -> Line<'static> {
    if line.starts_with("# ") {
        return Line::from(line.to_string()).style(theme::brand().bold());
    }
    if line.starts_with("## ") || line.starts_with("### ") || is_title(line) {
        return Line::from(line.to_string()).style(theme::heading());
    }
    let mut spans = Vec::new();
    let mut rest = line;
    // `  label:     value`, as `doctor` prints.
    if let Some(at) = line.find(":  ") {
        if line.starts_with("  ") && line[..at].split_whitespace().count() <= 3 {
            spans.push(Span::styled(line[..=at].to_string(), theme::muted()));
            rest = &line[at + 1..];
        }
    }
    // A parenthesis is a detail to its end, however many words it has.
    let mut detail = false;
    for word in rest.split_inclusive(' ') {
        detail |= word.starts_with('(');
        if word.contains(['█', '░']) {
            spans.extend(gauge(word));
        } else if detail {
            spans.push(Span::styled(word.to_string(), theme::muted()));
        } else {
            spans.push(Span::styled(word.to_string(), word_style(word.trim_end())));
        }
        detail &= !word.contains(')');
    }
    Line::from(spans)
}

/// `[███░░░]`: the filled part lit, the rest faint.
fn gauge(word: &str) -> impl Iterator<Item = Span<'static>> + '_ {
    let split = word.rfind('█').map_or(0, |i| i + '█'.len_utf8());
    let open = word[..split].find('█').unwrap_or(0);
    [
        (&word[..open], theme::faint()),
        (&word[open..split], theme::brand()),
        (&word[split..], theme::faint()),
    ]
    .into_iter()
    .map(|(text, style)| Span::styled(text.to_string(), style))
}

/// `Build`, `Filters`: a short capitalized line that opens a block.
fn is_title(line: &str) -> bool {
    line.starts_with(|c: char| c.is_uppercase())
        && line.split_whitespace().count() <= 3
        && line.chars().all(|c| c.is_alphabetic() || c == ' ')
}

fn word_style(word: &str) -> Style {
    let Some(first) = word.chars().next() else {
        return Style::new();
    };
    match first {
        '✓' | '✔' => Style::new().green(),
        '✗' | '✘' => Style::new().red(),
        '⚠' | '▸' => Style::new().yellow(),
        '`' => Style::new().magenta(),
        '─'..='╿' => theme::faint(),
        '-' | '·' if word.chars().count() == 1 => theme::faint(),
        _ if is_path(word) => Style::new().blue(),
        _ => Style::new(),
    }
}

/// `src/hook.rs`, `src/hook.rs:587`, `/etc/x.toml,`.
fn is_path(word: &str) -> bool {
    let word = word.trim_end_matches([',', ')', '.']);
    let word = word.split(':').next().unwrap_or(word);
    word.contains('/')
        && !word.starts_with("//")
        && word
            .chars()
            .all(|c| c.is_alphanumeric() || "/._-~@+".contains(c))
        && word.chars().any(|c| c.is_alphabetic())
}

const KEYWORDS: &[&str] = &[
    "as",
    "async",
    "await",
    "break",
    "case",
    "class",
    "const",
    "continue",
    "def",
    "elif",
    "else",
    "enum",
    "export",
    "extends",
    "false",
    "fn",
    "for",
    "from",
    "func",
    "function",
    "if",
    "impl",
    "import",
    "in",
    "interface",
    "let",
    "loop",
    "match",
    "mod",
    "mut",
    "new",
    "nil",
    "None",
    "null",
    "package",
    "private",
    "pub",
    "public",
    "return",
    "self",
    "static",
    "struct",
    "super",
    "switch",
    "this",
    "throw",
    "trait",
    "true",
    "True",
    "False",
    "try",
    "type",
    "use",
    "var",
    "where",
    "while",
    "with",
];

/// Light highlighting for a source line in any indexed language: comments,
/// strings and common keywords. A multi-line string or comment is not tracked.
pub fn code_line(line: &str) -> Vec<Span<'static>> {
    let start = line.trim_start();
    if start.starts_with("//")
        || start.starts_with("/*")
        || start.starts_with("* ")
        || (start.starts_with('#') && !start.starts_with("#["))
        || start.starts_with("--")
    {
        return vec![Span::styled(line.to_string(), theme::muted())];
    }
    let mut spans = Vec::new();
    let mut rest = line;
    while let Some(first) = rest.chars().next() {
        let (len, style) = if first == '"' {
            (string_len(rest), Style::new().green())
        } else if rest.starts_with("// ") {
            (rest.len(), theme::muted())
        } else if first.is_alphanumeric() || first == '_' {
            let len = rest
                .find(|c: char| !c.is_alphanumeric() && c != '_')
                .unwrap_or(rest.len());
            let style = if KEYWORDS.contains(&&rest[..len]) {
                Style::new().magenta()
            } else if first.is_ascii_digit() {
                Style::new().yellow()
            } else {
                Style::new()
            };
            (len, style)
        } else {
            (first.len_utf8(), theme::muted())
        };
        spans.push(Span::styled(rest[..len].to_string(), style));
        rest = &rest[len..];
    }
    spans
}

/// Bytes of the double-quoted string `s` starts with, to the end if unclosed.
fn string_len(s: &str) -> usize {
    let mut escaped = false;
    for (i, c) in s.char_indices().skip(1) {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => return i + 1,
            _ => {}
        }
    }
    s.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(spans: &[Span]) -> String {
        spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn styling_never_changes_the_text() {
        for l in [
            "",
            "# Modules — 12 group(s)",
            "  version:               3.4.1",
            "│   ├──  [█░░░░░░░] tui.rs (49,033 tokens, 6.9%)",
            "- [1] parse (↑41)  src/graph.rs:488",
            "  ✓ olá  `tokenix`  ação: ",
        ] {
            assert_eq!(text(&report_line(l).spans), l);
        }
        for l in [
            "    let x = \"a \\\" b\"; // ação",
            "say(\"unclosed é",
            "# comment",
            "fn é() -> u8 { 10 }",
        ] {
            assert_eq!(text(&code_line(l)), l);
        }
    }

    #[test]
    fn report_words_get_their_slot() {
        let l = report_line("- [1] parse (↑41)  src/graph.rs:488");
        let path = l.spans.last().unwrap();
        assert_eq!(path.content, "src/graph.rs:488");
        assert_eq!(path.style.fg, Some(Color::Blue));
        assert!(!is_path("and/or?"));
        assert!(!is_path("5/12"));
    }

    #[test]
    fn hints_drop_whole_entries_that_do_not_fit() {
        let all = "r: refresh · y: copy · q: quit";
        assert_eq!(text(&hints(all, 80).spans), "r refresh   y copy   q quit");
        assert_eq!(text(&hints(all, 20).spans), "r refresh   y copy");
    }

    #[test]
    fn bar_keeps_its_width_at_the_limits() {
        for frac in [-1.0, 0.0, 0.5, 1.0, 7.0, f64::NAN] {
            let n: usize = bar(frac, 12, Color::Green)
                .iter()
                .map(|s| s.content.chars().count())
                .sum();
            assert_eq!(n, 12, "{frac}");
        }
    }
}
