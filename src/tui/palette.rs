//! Command palette (`Ctrl+P` or `:`): type to find a tab or an action.

use ratatui::crossterm::event::KeyCode;

use super::Cmd;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Action {
    Open(Cmd),
    Index,
    Refresh,
    Copy,
    Theme,
    Help,
    Quit,
}

pub struct Item {
    pub label: &'static str,
    pub group: &'static str,
    pub key: &'static str,
    pub action: Action,
}

const ACTIONS: [Item; 6] = [
    item("Index repository", "", Action::Index),
    item("Refresh this tab", "r", Action::Refresh),
    item("Copy report", "y", Action::Copy),
    item("Next theme", "T", Action::Theme),
    item("Keyboard help", "?", Action::Help),
    item("Quit", "q", Action::Quit),
];

const fn item(label: &'static str, key: &'static str, action: Action) -> Item {
    Item {
        label,
        group: "Action",
        key,
        action,
    }
}

pub enum Outcome {
    Stay,
    Close,
    Run(Action),
}

#[derive(Default)]
pub struct Palette {
    pub query: String,
    pub sel: usize,
}

impl Palette {
    pub fn items(&self) -> Vec<Item> {
        let q = self.query.to_lowercase();
        let tabs = Cmd::ALL.into_iter().map(|c| Item {
            label: c.title(),
            group: Cmd::SECTIONS[c.section()],
            key: "",
            action: Action::Open(c),
        });
        let mut hits: Vec<(usize, Item)> = tabs
            .chain(ACTIONS)
            .filter_map(|i| Some((score(&i.label.to_lowercase(), &q)?, i)))
            .collect();
        hits.sort_by_key(|(s, _)| *s); // stable: ties keep the tab order
        hits.into_iter().map(|(_, i)| i).collect()
    }

    pub fn key(&mut self, code: KeyCode) -> Outcome {
        let len = self.items().len();
        match code {
            KeyCode::Esc => return Outcome::Close,
            KeyCode::Enter => {
                return match self.items().get(self.sel) {
                    Some(i) => Outcome::Run(i.action),
                    None => Outcome::Stay,
                }
            }
            KeyCode::Down | KeyCode::Tab if len > 0 => self.sel = (self.sel + 1) % len,
            KeyCode::Up | KeyCode::BackTab if len > 0 => self.sel = (self.sel + len - 1) % len,
            KeyCode::Backspace => {
                self.query.pop();
                self.sel = 0;
            }
            KeyCode::Char(c) => {
                self.query.push(c);
                self.sel = 0;
            }
            _ => {}
        }
        Outcome::Stay
    }
}

/// Lower is better: a prefix, then a substring, then letters in order.
fn score(label: &str, query: &str) -> Option<usize> {
    if label.starts_with(query) {
        return Some(0);
    }
    if label.contains(query) {
        return Some(1);
    }
    let mut letters = label.chars();
    query.chars().all(|q| letters.any(|l| l == q)).then_some(2)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(text: &str) -> Palette {
        let mut p = Palette::default();
        for c in text.chars() {
            p.key(KeyCode::Char(c));
        }
        p
    }

    #[test]
    fn lists_every_tab_and_action_before_typing() {
        assert_eq!(
            Palette::default().items().len(),
            Cmd::ALL.len() + ACTIONS.len()
        );
    }

    #[test]
    fn typing_finds_tabs_by_prefix_and_by_initials() {
        assert_eq!(typed("bla").items()[0].action, Action::Open(Cmd::Blast));
        assert_eq!(typed("tkm").items()[0].action, Action::Open(Cmd::Tokenmap));
        assert_eq!(typed("theme").items()[0].action, Action::Theme);
        assert!(typed("zzz").items().is_empty());
    }

    #[test]
    fn enter_runs_the_selection_and_an_empty_list_is_inert() {
        let mut p = typed("doc");
        assert!(matches!(
            p.key(KeyCode::Enter),
            Outcome::Run(Action::Open(Cmd::Doctor))
        ));
        let mut none = typed("zzz");
        none.key(KeyCode::Down);
        assert!(matches!(none.key(KeyCode::Enter), Outcome::Stay));
        assert!(matches!(none.key(KeyCode::Esc), Outcome::Close));
    }
}
