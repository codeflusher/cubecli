use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent};
use cubecli_core::tuning::scenario;

use super::Outcome;
use super::screen::{Panel, Screen};

impl Screen {
    pub(super) fn panel_key(&mut self, mut panel: Panel, key: KeyEvent) -> Option<Outcome> {
        self.message.clear();
        if key.code == KeyCode::Esc {
            return None;
        }
        match &mut panel {
            Panel::Edit(editor) if key.code == KeyCode::Enter => match editor.operation() {
                Ok(op) => {
                    self.stage(op);
                    return None;
                }
                Err(error) => self.message = error,
            },
            Panel::Edit(editor) => editor.key(key),
            Panel::Report(report) => match key.code {
                KeyCode::Up => report.scroll = report.scroll.saturating_sub(1),
                KeyCode::Down => {
                    report.scroll = report
                        .scroll
                        .saturating_add(1)
                        .min(report.text.lines().count() as u16)
                }
                KeyCode::PageUp => report.scroll = report.scroll.saturating_sub(14),
                KeyCode::PageDown => {
                    report.scroll = report
                        .scroll
                        .saturating_add(14)
                        .min(report.text.lines().count() as u16)
                }
                KeyCode::Char('a') => {
                    if let Some(plan) = &report.plan {
                        if plan.valid() && !plan.changes.is_empty() {
                            return Some(Outcome::Apply(plan.clone()));
                        }
                    }
                }
                _ => {}
            },
            Panel::Scenario(form) => match key.code {
                KeyCode::Up => form.selected = form.selected.saturating_sub(1),
                KeyCode::Down => {
                    form.selected = (form.selected + 1).min(self.catalog.scenarios.len() - 1)
                }
                KeyCode::Enter => {
                    let selected = &self.catalog.scenarios[form.selected];
                    match super::view::scenario_request(selected, form.input.value()) {
                        Ok(request) => {
                            self.show_analysis(
                                "Compare & Validate",
                                scenario::compare(&self.catalog, &request),
                            );
                            return None;
                        }
                        Err(error) => self.message = error,
                    }
                }
                _ => form.input.on_key(key),
            },
            Panel::Export(input) if key.code == KeyCode::Enter => {
                if !input.value().trim().is_empty() {
                    return Some(Outcome::Export {
                        path: PathBuf::from(input.value().trim()),
                        request: self.request.clone(),
                    });
                }
                self.message = "Enter a destination file.".into();
            }
            Panel::Export(input) => input.on_key(key),
        }
        self.panel = Some(panel);
        None
    }
}
