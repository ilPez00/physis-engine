//! Animalarium: browse the built-in mechanism catalogue as animals.
//!
//! Every entry is a real [`physis_cognition::Mechanism`] from
//! [`builtin_mechanisms`], wrapped as an [`Animal`] so its geometric anatomy,
//! roles, unit groups and invariants can be inspected side by side. The
//! combinator catalogue is shown as the composition vocabulary, not as fake
//! species: no animal is invented that the engine cannot execute.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};
use ratatui::Frame;

use physis_cognition::{
    anatomy_legend, builtin_mechanisms, render_anatomy, Animal, AnimalKind, Combinator,
};

use crate::app::Hud;

/// Selection state for the Animalarium pane.
#[derive(Default)]
pub struct Animalarium {
    pub selected: usize,
}

impl Animalarium {
    pub fn next(&mut self) {
        let n = species().len();
        if n > 0 {
            self.selected = (self.selected + 1) % n;
        }
    }

    pub fn prev(&mut self) {
        let n = species().len();
        if n > 0 {
            self.selected = (self.selected + n - 1) % n;
        }
    }
}

/// The built-in mechanism catalogue, one animal per mechanism.
pub fn species() -> Vec<Animal> {
    builtin_mechanisms()
        .into_iter()
        .map(|m| Animal::from_mechanism(m, AnimalKind::Mechanism))
        .collect()
}

fn combinators() -> [Combinator; 16] {
    [
        Combinator::Then,
        Combinator::Parallel,
        Combinator::Fork,
        Combinator::Join,
        Combinator::Map,
        Combinator::Fold,
        Combinator::Branch,
        Combinator::Loop,
        Combinator::Feedback,
        Combinator::Route,
        Combinator::Race,
        Combinator::Checkpoint,
        Combinator::Retry,
        Combinator::Compensate,
        Combinator::Observe,
        Combinator::Verify,
    ]
}

/// Text form: every species' legend, then the combinator vocabulary.
pub fn snapshot() -> String {
    let animals = species();
    let mut out = format!(
        "◈ animalarium — {} built-in mechanisms · {} combinators\n\n",
        animals.len(),
        combinators().len()
    );
    for animal in &animals {
        out.push_str(&anatomy_legend(animal));
        out.push('\n');
    }
    out.push_str("COMPOSITION COMBINATORS\n  ");
    out.push_str(
        &combinators()
            .iter()
            .map(|c| c.label())
            .collect::<Vec<_>>()
            .join(" · "),
    );
    out.push('\n');
    out
}

pub fn render(hud: &Hud, area: Rect, f: &mut Frame) {
    let animals = species();
    if animals.is_empty() {
        f.render_widget(
            Paragraph::new("no built-in mechanisms in this build").block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" animalarium "),
            ),
            area,
        );
        return;
    }
    let selected = hud.animalarium.selected.min(animals.len() - 1);
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(30), Constraint::Percentage(70)])
        .split(area);
    let right = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Percentage(45), Constraint::Percentage(55)])
        .split(cols[1]);

    let list: Vec<Line> = animals
        .iter()
        .enumerate()
        .map(|(i, a)| {
            let marker = if i == selected { "▶ " } else { "  " };
            let style = if i == selected {
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            Line::styled(format!("{marker}{}", a.mechanism.id), style)
        })
        .collect();
    let list_title = format!(" species {}/{} · j/k ", selected + 1, animals.len());
    f.render_widget(
        Paragraph::new(list).block(Block::default().borders(Borders::ALL).title(list_title)),
        cols[0],
    );

    let animal = &animals[selected];
    let w = (right[0].width as usize).saturating_sub(2);
    let h = (right[0].height as usize).saturating_sub(2);
    let anatomy = render_anatomy(animal, w, h);
    f.render_widget(
        Paragraph::new(anatomy).block(
            Block::default()
                .borders(Borders::ALL)
                .title(format!(" anatomy · {} ", animal.mechanism.name)),
        ),
        right[0],
    );
    f.render_widget(
        Paragraph::new(anatomy_legend(animal))
            .wrap(Wrap { trim: false })
            .block(Block::default().borders(Borders::ALL).title(" legend ")),
        right[1],
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_species_has_roles_and_renders_anatomy() {
        let animals = species();
        assert!(!animals.is_empty(), "builtin catalogue must not be empty");
        for a in &animals {
            assert!(
                !a.mechanism.signature.roles.is_empty(),
                "{} has no roles",
                a.mechanism.id
            );
            let art = render_anatomy(a, 20, 10);
            assert!(!art.trim().is_empty(), "{} renders empty", a.mechanism.id);
            assert!(
                anatomy_legend(a).contains(&a.mechanism.id),
                "{} legend missing its id",
                a.mechanism.id
            );
        }
    }

    #[test]
    fn snapshot_names_every_species_and_combinator() {
        let out = snapshot();
        for a in species() {
            assert!(
                out.contains(&a.mechanism.id),
                "snapshot missing {}",
                a.mechanism.id
            );
        }
        for c in combinators() {
            assert!(out.contains(c.label()), "snapshot missing {}", c.label());
        }
    }

    #[test]
    fn selection_wraps_both_ways() {
        let mut s = Animalarium::default();
        let n = species().len();
        s.prev();
        assert_eq!(s.selected, n - 1);
        s.next();
        assert_eq!(s.selected, 0);
    }
}

/// Keys the pane owns: `j`/`k` move the species cursor.
pub fn handle_key(hud: &mut Hud, k: KeyEvent) -> bool {
    match k.code {
        KeyCode::Char('j') | KeyCode::Down => {
            hud.animalarium.next();
            true
        }
        KeyCode::Char('k') | KeyCode::Up => {
            hud.animalarium.prev();
            true
        }
        _ => false,
    }
}
