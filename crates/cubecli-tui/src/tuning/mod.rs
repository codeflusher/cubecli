//! Grouped tuning editor. The terminal returns a reviewed plan to the caller
//! for persistence, leaving all project file operations outside the UI.

mod editor;
mod navigation;
mod panels;
mod report;
mod screen;
mod view;

use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use cubecli_core::tuning::{Catalog, Plan, Request};
use ratatui::Terminal;

use crate::{TuiError, event::Events};

pub enum Outcome {
    Cancel,
    Apply(Plan),
    Export { path: PathBuf, request: Request },
}

pub async fn run(catalog: Catalog, request: Request) -> Result<Outcome, TuiError> {
    let mut terminal = ratatui::init();
    let result = drive(&mut terminal, screen::Screen::new(catalog, request)).await;
    ratatui::restore();
    result
}

async fn drive(
    terminal: &mut Terminal<impl ratatui::backend::Backend>,
    mut screen: screen::Screen,
) -> Result<Outcome, TuiError> {
    let mut events = Events::new();
    let mut repaint = tokio::time::interval(std::time::Duration::from_millis(150));
    loop {
        terminal
            .draw(|frame| screen.render(frame))
            .map_err(|e| TuiError::Terminal(e.to_string()))?;
        tokio::select! {
            _ = repaint.tick() => {}
            event = events.next() => match event {
                Some(Ok(key)) if interrupted(&key) => return Ok(Outcome::Cancel),
                Some(Ok(key)) => if let Some(outcome) = screen.on_key(key) { return Ok(outcome) },
                Some(Err(error)) => return Err(TuiError::Terminal(error.to_string())),
                None => return Ok(Outcome::Cancel),
            },
        }
    }
}

fn interrupted(key: &KeyEvent) -> bool {
    key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL)
}

#[cfg(test)]
mod tests;
