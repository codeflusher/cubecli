use crossterm::event::{KeyCode, KeyEvent};
use cubecli_core::tuning::{Catalog, Entry, Operation, Plan, Request, SCHEMA_VERSION, scenario};
use serde_json::Value;

use super::Outcome;
use super::editor::{Editor, RecipeEditor};
use super::navigation::Navigation;
use crate::widgets::TextInput;

pub(super) struct Screen {
    pub catalog: Catalog,
    pub request: Request,
    pub nav: Navigation,
    pub panel: Option<Panel>,
    pub message: String,
    pub pinned: Option<String>,
}

pub(super) enum Panel {
    Edit(Editor),
    Report(Report),
    Scenario(ScenarioPanel),
    Export(TextInput),
}

pub(super) struct Report {
    pub title: String,
    pub text: String,
    pub scroll: u16,
    pub plan: Option<Plan>,
}

pub(super) struct ScenarioPanel {
    pub selected: usize,
    pub input: TextInput,
}

impl Screen {
    pub fn new(catalog: Catalog, request: Request) -> Self {
        Self {
            catalog,
            request,
            nav: Navigation::default(),
            panel: None,
            message: String::new(),
            pinned: None,
        }
    }

    pub fn on_key(&mut self, key: KeyEvent) -> Option<Outcome> {
        if let Some(panel) = self.panel.take() {
            return self.panel_key(panel, key);
        }
        if self.nav.searching {
            self.nav.search_key(key, &self.catalog);
            return None;
        }
        self.message.clear();
        match key.code {
            KeyCode::Esc if self.nav.path.is_empty() => {
                if self.request.operations.is_empty() {
                    return Some(Outcome::Cancel);
                }
                self.message =
                    "Draft has unsaved changes. Press q to discard or x to export.".into();
            }
            KeyCode::Esc | KeyCode::Left => self.nav.back(&self.catalog),
            KeyCode::Char('q') => return Some(Outcome::Cancel),
            KeyCode::Char('/') => self.nav.start_search(),
            KeyCode::Up | KeyCode::Down | KeyCode::PageUp | KeyCode::PageDown => {
                self.nav.move_by(key.code, &self.catalog)
            }
            KeyCode::Enter | KeyCode::Right => {
                if let Some(entry) = self.nav.enter(&self.catalog) {
                    let pending = self
                        .request
                        .operations
                        .iter()
                        .find(|op| matches_entry(op, entry));
                    self.panel = Some(report(
                        "Inspect",
                        &serde_json::json!({ "entry": entry, "draft": pending }),
                    ));
                }
            }
            KeyCode::Char('e') => {
                if let Some(entry) = self.nav.current(&self.catalog) {
                    let pending = self
                        .request
                        .operations
                        .iter()
                        .find(|op| matches_entry(op, entry));
                    self.panel = Editor::for_entry(entry, pending).map(Panel::Edit);
                    if self.panel.is_none() {
                        self.message = "This entry is inspect-only.".into();
                    }
                }
            }
            KeyCode::Char('n') => {
                self.panel = Some(Panel::Edit(Editor::Recipe(RecipeEditor::new())))
            }
            KeyCode::Char('d') => {
                if let Some(entry) = self.nav.current(&self.catalog) {
                    if entry.modid == "cubecli" {
                        if let Some(id) = &entry.recipe_id {
                            self.stage(Operation::RecipeRemove { id: id.clone() });
                        }
                    }
                }
            }
            KeyCode::Char('u') => {
                self.request.operations.pop();
                self.message = "Removed the last draft operation.".into();
            }
            KeyCode::Char('p') => self.review(),
            KeyCode::Char('x') => self.panel = Some(Panel::Export(TextInput::new("changes.json"))),
            KeyCode::Char('c') => self.compare_entry(),
            KeyCode::Char('v') => {
                let request = match self.nav.current(&self.catalog) {
                    Some(entry) => scenario::ValidateRequest::Entry {
                        id: entry.id.clone(),
                    },
                    None => scenario::ValidateRequest::Plan {
                        request: self.request.clone(),
                    },
                };
                self.show_analysis("Validate", scenario::validate(&self.catalog, &request));
            }
            KeyCode::Char('b') => {
                self.panel = Some(Panel::Scenario(ScenarioPanel {
                    selected: 0,
                    input: TextInput::default(),
                }))
            }
            _ => {}
        }
        None
    }

    fn review(&mut self) {
        let plan = self.catalog.plan(&self.request);
        let mut lines = Vec::new();
        for change in &plan.changes {
            lines.push(format!("{}   ({:?})", change.subject, change.activation));
            lines.push(format!(
                "  - {}",
                change
                    .before
                    .as_ref()
                    .map(Value::to_string)
                    .unwrap_or_else(|| "(absent)".into())
            ));
            lines.push(format!(
                "  + {}",
                change
                    .after
                    .as_ref()
                    .map(Value::to_string)
                    .unwrap_or_else(|| "(remove)".into())
            ));
        }
        for issue in &plan.diagnostics {
            lines.push(format!(
                "{:?} {} {}",
                issue.severity, issue.path, issue.message
            ));
        }
        if lines.is_empty() {
            lines.push("No changes to write.".into());
        }
        self.panel = Some(Panel::Report(Report {
            title: "Review changes".into(),
            text: lines.join("\n"),
            scroll: 0,
            plan: Some(plan),
        }));
    }

    fn compare_entry(&mut self) {
        let Some(entry) = self.nav.current(&self.catalog) else {
            return;
        };
        let Some(left) = self.pinned.take() else {
            self.pinned = Some(entry.id.clone());
            self.message = format!("Pinned {}. Select another entry and press c.", entry.label);
            return;
        };
        let request = scenario::CompareRequest {
            schema_version: SCHEMA_VERSION,
            base_revision: None,
            scenario_id: None,
            scenario: None,
            left: Some(left),
            right: Some(entry.id.clone()),
            baseline: Default::default(),
            candidate: Default::default(),
            candidate_plan: (!self.request.operations.is_empty()).then(|| self.request.clone()),
        };
        self.show_analysis("Compare", scenario::compare(&self.catalog, &request));
    }

    pub(super) fn show_analysis(&mut self, title: &str, result: Result<Value, String>) {
        match result {
            Ok(value) => self.panel = Some(report(title, &value)),
            Err(error) => self.message = error,
        }
    }

    pub(super) fn stage(&mut self, operation: Operation) {
        self.request
            .operations
            .retain(|other| !same_subject(other, &operation));
        self.request.operations.push(operation);
        self.message = "Staged change. Press p to review.".into();
    }
}

fn report(title: &str, value: &Value) -> Panel {
    Panel::Report(Report {
        title: title.into(),
        text: super::report::format_report(value),
        scroll: 0,
        plan: None,
    })
}

fn same_subject(a: &Operation, b: &Operation) -> bool {
    use Operation::*;
    match (a, b) {
        (
            ConfigSet {
                target: a,
                key: first,
                ..
            },
            ConfigSet {
                target: b,
                key: second,
                ..
            },
        ) => a == b && first == second,
        (
            RecipeUpsert { id: a, .. } | RecipeRemove { id: a },
            RecipeUpsert { id: b, .. } | RecipeRemove { id: b },
        ) => a == b,
        _ => false,
    }
}

fn matches_entry(op: &Operation, entry: &Entry) -> bool {
    match op {
        Operation::ConfigSet { target, key, .. } => {
            entry.target.as_ref() == Some(target) && entry.key.as_ref() == Some(key)
        }
        Operation::RecipeUpsert { id, .. } | Operation::RecipeRemove { id } => {
            entry.recipe_id.as_ref() == Some(id)
        }
    }
}
