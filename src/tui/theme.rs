//! Color themes of the dashboard.
//!
//! Widgets draw with the 16 ANSI names used as semantic slots, and `Theme::apply`
//! turns the finished frame into the colors of the active theme. A widget never
//! names an RGB value, so a theme is one `Palette` and reaches every tab at once.
//!
//! | Slot | Meaning |
//! |---|---|
//! | fg `Reset` / `DIM` | text / secondary text |
//! | fg `Cyan` · `Blue` · `Magenta` | brand and focus · paths · keywords |
//! | fg `Green` · `Yellow` · `Red` | good · attention · problem |
//! | fg `DarkGray` | rules, borders, empty part of a bar |
//! | bg `Black` · `DarkGray` | panel · selected row of an unfocused list |
//! | bg `Cyan` with fg `Black` | selected row of the focused list |

use ratatui::buffer::{Buffer, Cell};
use ratatui::style::{Color, Modifier, Style};

/// Overrides the saved theme for one run.
pub const THEME_ENV: &str = "TOKENIX_THEME";

type Rgb = (u8, u8, u8);

pub struct Palette {
    background: Rgb,
    panel: Rgb,
    element: Rgb,
    border: Rgb,
    text: Rgb,
    muted: Rgb,
    primary: Rgb,
    secondary: Rgb,
    accent: Rgb,
    success: Rgb,
    warning: Rgb,
    error: Rgb,
}

const MIDNIGHT: Palette = Palette {
    background: (0x0b, 0x0d, 0x10),
    panel: (0x14, 0x17, 0x1c),
    element: (0x25, 0x2b, 0x34),
    border: (0x3d, 0x46, 0x53),
    text: (0xe6, 0xe9, 0xee),
    muted: (0x8f, 0x98, 0xa7),
    primary: (0x5c, 0xcf, 0xe6),
    secondary: (0x7f, 0xb0, 0xff),
    accent: (0xc3, 0xa6, 0xff),
    success: (0x87, 0xd9, 0x6c),
    warning: (0xff, 0xc6, 0x6d),
    error: (0xf2, 0x87, 0x79),
};

const EMBER: Palette = Palette {
    background: (0x0f, 0x0d, 0x0c),
    panel: (0x1a, 0x17, 0x15),
    element: (0x30, 0x29, 0x24),
    border: (0x51, 0x46, 0x3f),
    text: (0xee, 0xe6, 0xde),
    muted: (0xa3, 0x95, 0x89),
    primary: (0xf6, 0xa9, 0x6c),
    secondary: (0x8c, 0xb4, 0xee),
    accent: (0xd0, 0xa8, 0xe8),
    success: (0xa6, 0xd1, 0x89),
    warning: (0xe8, 0xcf, 0x7a),
    error: (0xec, 0x82, 0x7c),
};

const DAYLIGHT: Palette = Palette {
    background: (0xfb, 0xfb, 0xfc),
    panel: (0xf1, 0xf3, 0xf5),
    element: (0xd9, 0xde, 0xe5),
    border: (0xb0, 0xb9, 0xc5),
    text: (0x1f, 0x23, 0x28),
    muted: (0x57, 0x60, 0x6a),
    primary: (0x0b, 0x66, 0x7a),
    secondary: (0x05, 0x50, 0xae),
    accent: (0x7a, 0x3e, 0xc8),
    success: (0x1a, 0x6f, 0x33),
    warning: (0x85, 0x55, 0x00),
    error: (0xb9, 0x25, 0x19),
};

/// `None` keeps the colors the user's terminal defines.
const THEMES: [(&str, Option<&Palette>); 4] = [
    ("midnight", Some(&MIDNIGHT)),
    ("ember", Some(&EMBER)),
    ("daylight", Some(&DAYLIGHT)),
    ("terminal", None),
];

#[derive(Clone, Copy, PartialEq, Debug)]
enum Depth {
    True,
    Indexed,
    /// `NO_COLOR`: selection and emphasis survive as text attributes.
    Mono,
}

#[derive(Clone, Copy)]
pub struct Theme {
    index: usize,
    depth: Depth,
}

impl Theme {
    /// `TOKENIX_THEME`, then the theme saved by `T`, then the best default for
    /// what the terminal says it can show.
    pub fn detect() -> Self {
        let var = |k: &str| std::env::var(k).unwrap_or_default();
        let saved = saved_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .unwrap_or_default();
        let truecolor = matches!(var("COLORTERM").as_str(), "truecolor" | "24bit")
            || std::env::var_os("WT_SESSION").is_some();
        let fallback = if truecolor || var("TERM").contains("256color") {
            "midnight"
        } else {
            "terminal"
        };
        let depth = if !var("NO_COLOR").is_empty() {
            Depth::Mono
        } else if truecolor {
            Depth::True
        } else {
            Depth::Indexed
        };
        let index = find(&var(THEME_ENV))
            .or_else(|| find(&saved))
            .or_else(|| find(fallback))
            .unwrap_or(0);
        Theme { index, depth }
    }

    /// The default theme in full color, whatever this terminal is.
    #[cfg(test)]
    pub fn for_docs() -> Self {
        Theme {
            index: 0,
            depth: Depth::True,
        }
    }

    pub fn name(self) -> &'static str {
        THEMES[self.index].0
    }

    pub fn next(self) -> Self {
        Theme {
            index: (self.index + 1) % THEMES.len(),
            ..self
        }
    }

    /// Remember the choice for the next run. Best effort: a read-only home only
    /// means the choice does not stick.
    pub fn save(self) {
        let Some(path) = saved_path() else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, self.name());
    }

    /// Resolve the semantic slots of a finished frame.
    pub fn apply(self, buf: &mut Buffer) {
        let palette = THEMES[self.index].1;
        for cell in &mut buf.content {
            match (self.depth, palette) {
                (Depth::Mono, _) => mono(cell),
                (_, None) => {
                    if cell.bg == Color::Black {
                        cell.bg = Color::Reset;
                    }
                }
                (depth, Some(p)) => paint(cell, p, depth),
            }
        }
    }
}

fn saved_path() -> Option<std::path::PathBuf> {
    Some(crate::store::global_dir()?.join("theme"))
}

fn find(name: &str) -> Option<usize> {
    THEMES.iter().position(|(n, _)| *n == name.trim())
}

fn mono(cell: &mut Cell) {
    match cell.bg {
        Color::Cyan => cell.modifier.insert(Modifier::REVERSED),
        Color::DarkGray => cell.modifier.insert(Modifier::BOLD),
        _ => {}
    }
    cell.fg = Color::Reset;
    cell.bg = Color::Reset;
}

fn paint(cell: &mut Cell, p: &Palette, depth: Depth) {
    let dim = cell.modifier.contains(Modifier::DIM);
    cell.modifier.remove(Modifier::DIM);
    let fg = match cell.fg {
        Color::Reset if dim => p.muted,
        Color::Reset => p.text,
        Color::Black => p.background,
        Color::DarkGray => p.border,
        Color::Cyan => p.primary,
        Color::Blue => p.secondary,
        Color::Magenta => p.accent,
        Color::Green => p.success,
        Color::Yellow => p.warning,
        Color::Red => p.error,
        _ => p.text,
    };
    let bg = match cell.bg {
        Color::Black => p.panel,
        Color::DarkGray => p.element,
        Color::Cyan => p.primary,
        _ => p.background,
    };
    let color = |c: Rgb| match depth {
        Depth::Indexed => Color::Indexed(nearest_index(c)),
        _ => Color::Rgb(c.0, c.1, c.2),
    };
    cell.fg = color(fg);
    cell.bg = color(bg);
}

/// Closest xterm-256 color: the 6×6×6 cube or the gray ramp.
fn nearest_index((r, g, b): Rgb) -> u8 {
    const STEPS: [u8; 6] = [0, 95, 135, 175, 215, 255];
    let near = |v: u8| {
        (0..6u8)
            .min_by_key(|&i| STEPS[i as usize].abs_diff(v))
            .unwrap_or(0)
    };
    let dist = |c: Rgb| {
        [(c.0, r), (c.1, g), (c.2, b)]
            .iter()
            .map(|&(x, y)| u32::from(x.abs_diff(y)).pow(2))
            .sum::<u32>()
    };
    let (ri, gi, bi) = (near(r), near(g), near(b));
    let cube = (STEPS[ri as usize], STEPS[gi as usize], STEPS[bi as usize]);
    let mean = (u16::from(r) + u16::from(g) + u16::from(b)) / 3;
    let gray = (mean.saturating_sub(3) / 10).min(23) as u8;
    let level = 8 + gray * 10;
    if dist((level, level, level)) < dist(cube) {
        232 + gray
    } else {
        16 + 36 * ri + 6 * gi + bi
    }
}

// ── slots ───────────────────────────────────────────────────────────────────

pub fn muted() -> Style {
    Style::new().add_modifier(Modifier::DIM)
}

pub fn faint() -> Style {
    Style::new().fg(Color::DarkGray)
}

pub fn brand() -> Style {
    Style::new().fg(Color::Cyan)
}

pub fn heading() -> Style {
    Style::new().add_modifier(Modifier::BOLD)
}

/// The highlighted row of a list.
pub fn selected(focused: bool) -> Style {
    let style = Style::new().remove_modifier(Modifier::DIM);
    if focused {
        style
            .fg(Color::Black)
            .bg(Color::Cyan)
            .add_modifier(Modifier::BOLD)
    } else {
        style.bg(Color::DarkGray)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::layout::Rect;

    fn luminance(c: Rgb) -> f64 {
        let ch = |v: u8| {
            let v = f64::from(v) / 255.0;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * ch(c.0) + 0.7152 * ch(c.1) + 0.0722 * ch(c.2)
    }

    fn contrast(a: Rgb, b: Rgb) -> f64 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn every_theme_keeps_text_readable() {
        for (name, palette) in THEMES {
            let Some(p) = palette else { continue };
            for (slot, fg) in [
                ("text", p.text),
                ("muted", p.muted),
                ("primary", p.primary),
                ("secondary", p.secondary),
                ("accent", p.accent),
                ("success", p.success),
                ("warning", p.warning),
                ("error", p.error),
            ] {
                for bg in [p.background, p.panel] {
                    let ratio = contrast(fg, bg);
                    assert!(ratio >= 4.5, "{name}/{slot}: {ratio:.2}");
                }
            }
            assert!(contrast(p.background, p.primary) >= 4.5, "{name}/selected");
        }
    }

    fn drawn(theme: Theme) -> Buffer {
        let mut buf = Buffer::empty(Rect::new(0, 0, 3, 1));
        buf.set_string(0, 0, "a", Style::new());
        buf.set_string(1, 0, "b", muted().bg(Color::Black));
        buf.set_string(2, 0, "c", muted());
        buf.set_style(Rect::new(2, 0, 1, 1), selected(true));
        theme.apply(&mut buf);
        buf
    }

    #[test]
    fn selection_stays_visible_without_color() {
        let buf = drawn(Theme {
            index: 0,
            depth: Depth::Mono,
        });
        assert!(buf
            .content
            .iter()
            .all(|c| c.fg == Color::Reset && c.bg == Color::Reset));
        assert!(!buf.content[0].modifier.contains(Modifier::REVERSED));
        assert!(buf.content[2].modifier.contains(Modifier::REVERSED));
    }

    #[test]
    fn themes_paint_every_cell_and_terminal_paints_no_background() {
        let buf = drawn(Theme::for_docs());
        assert!(buf
            .content
            .iter()
            .all(|c| matches!((c.fg, c.bg), (Color::Rgb(..), Color::Rgb(..)))));

        let terminal = Theme {
            index: find("terminal").unwrap(),
            depth: Depth::True,
        };
        let buf = drawn(terminal);
        assert_eq!(buf.content[1].bg, Color::Reset);
        assert_eq!(buf.content[2].bg, Color::Cyan);
    }

    #[test]
    fn cycling_visits_every_theme() {
        let mut t = Theme::for_docs();
        let mut seen = Vec::new();
        for _ in 0..THEMES.len() {
            seen.push(t.name());
            t = t.next();
        }
        assert_eq!(seen, ["midnight", "ember", "daylight", "terminal"]);
        assert_eq!(t.name(), "midnight");
    }

    #[test]
    fn nearest_index_picks_cube_and_gray() {
        assert_eq!(nearest_index((255, 255, 255)), 231);
        assert_eq!(nearest_index((255, 0, 0)), 196);
        assert_eq!(nearest_index((18, 18, 18)), 233);
    }
}
