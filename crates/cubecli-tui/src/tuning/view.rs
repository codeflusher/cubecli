use std::collections::BTreeMap;

use cubecli_core::tuning::{SCHEMA_VERSION, scenario};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph, Wrap};

use super::editor::Editor;
use super::navigation::Row;
use super::screen::{Panel, Screen};

impl Screen {
    pub(super) fn render(&self, frame: &mut Frame<'_>) {
        let [title, body, status, controls] = Layout::vertical([
            Constraint::Length(2),
            Constraint::Min(1),
            Constraint::Length(2),
            Constraint::Length(2),
        ])
        .areas(frame.area());
        let title_text = format!(
            "{} · {} {} · {} staged",
            self.catalog.project,
            self.catalog.core,
            self.catalog.mc_version,
            self.request.operations.len()
        );
        frame.render_widget(
            Paragraph::new(title_text)
                .style(Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
            title,
        );
        let help = match &self.panel {
            None => self.draw_catalog(frame, body),
            Some(Panel::Report(report)) => {
                frame.render_widget(
                    Paragraph::new(report.text.as_str())
                        .block(block(&report.title))
                        .wrap(Wrap { trim: false })
                        .scroll((report.scroll, 0)),
                    body,
                );
                if report.plan.is_some() {
                    "↑↓ scroll  a apply reviewed draft  Esc back"
                } else {
                    "↑↓ scroll  Esc back"
                }
            }
            Some(Panel::Edit(editor)) => draw_editor(frame, body, editor),
            Some(Panel::Export(input)) => {
                frame.render_widget(
                    Paragraph::new(input.display(true)).block(block("Save draft JSON")),
                    body,
                );
                "Enter save  Esc cancel"
            }
            Some(Panel::Scenario(form)) => {
                let selected = &self.catalog.scenarios[form.selected];
                let parameters = selected
                    .steps
                    .iter()
                    .filter_map(|step| {
                        let name = step.limit_parameter.as_ref()?;
                        let current = step
                            .input_limit
                            .map(|limit| limit.to_string())
                            .unwrap_or_else(|| "unlimited".into());
                        Some(format!("{name} = {current} {}", step.input_unit))
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let text = format!(
                    "{}  ({}/{})\n\n{}\n\n{}\n\nCandidate limits: {}",
                    selected.id,
                    form.selected + 1,
                    self.catalog.scenarios.len(),
                    parameters,
                    "Enter overrides as name=number, separated by commas.",
                    form.input.display(true)
                );
                frame.render_widget(Paragraph::new(text).block(block("Balance scenarios")), body);
                "↑↓ choose scenario  Enter compare and validate  Esc back"
            }
        };
        frame.render_widget(
            Paragraph::new(self.message.as_str())
                .style(Style::new().fg(Color::Yellow))
                .wrap(Wrap { trim: true }),
            status,
        );
        frame.render_widget(
            Paragraph::new(help)
                .style(Style::new().fg(Color::Gray))
                .wrap(Wrap { trim: true }),
            controls,
        );
    }

    fn draw_catalog(&self, frame: &mut Frame<'_>, area: Rect) -> &'static str {
        let rows = self.nav.rows(&self.catalog);
        let selected = rows.get(self.nav.selected);
        let title = if self.nav.searching {
            format!("Search: {}", self.nav.query.display(true))
        } else if self.nav.path.is_empty() {
            "Categories".into()
        } else {
            self.nav.path.join(" > ")
        };
        let [list_area, detail] =
            Layout::vertical([Constraint::Min(1), Constraint::Length(4)]).areas(area);
        let items: Vec<_> = rows
            .iter()
            .map(|row| match row {
                Row::Group(group) => ListItem::new(format!("{group} ›")),
                Row::Entry(entry) if self.nav.searching => ListItem::new(entry.path.join(" > ")),
                Row::Entry(entry) => ListItem::new(entry.label.as_str()),
            })
            .collect();
        let mut state = ListState::default().with_selected(selected.map(|_| self.nav.selected));
        let list = List::new(items)
            .block(block(&title))
            .highlight_symbol("› ")
            .highlight_style(Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD));
        frame.render_stateful_widget(list, list_area, &mut state);
        let detail_text = match selected {
            Some(Row::Entry(entry)) => {
                let value = entry.value.to_string();
                let preview: String = value.chars().take(240).collect();
                format!("{}\n{}", entry.source, preview)
            }
            None if self.nav.searching => "No matching entries".into(),
            None => "No entries in this group".into(),
            _ => "Enter to open this group".into(),
        };
        frame.render_widget(
            Paragraph::new(detail_text)
                .block(block("Selection"))
                .wrap(Wrap { trim: true }),
            detail,
        );
        if self.nav.searching {
            "↑↓ navigate  Enter jump to entry  Esc back"
        } else {
            "Enter inspect/open  / search  e edit  n new recipe  c compare  v validate\nb scenarios  p review  x export  u undo  d remove generated recipe  Esc back"
        }
    }
}

fn draw_editor(frame: &mut Frame<'_>, area: Rect, editor: &Editor) -> &'static str {
    match editor {
        Editor::Setting { entry, input } => {
            let constraints = entry
                .constraints
                .as_ref()
                .map(|c| {
                    format!(
                        "{} · min {} · max {}",
                        c.unit.as_deref().unwrap_or("unit unspecified"),
                        c.min.map_or_else(|| "—".into(), |n| n.to_string()),
                        c.max.map_or_else(|| "—".into(), |n| n.to_string())
                    )
                })
                .unwrap_or_default();
            let text = format!(
                "{}\n\n{}\n{}\n\n{}",
                entry.path.join(" > "),
                entry.source,
                constraints,
                input.display(true)
            );
            frame.render_widget(
                Paragraph::new(text)
                    .wrap(Wrap { trim: false })
                    .block(block("Edit setting")),
                area,
            );
            "Enter stage  Space toggle a boolean  Tab cycle allowed values  Esc cancel"
        }
        Editor::Recipe(recipe) => {
            let labels = if recipe.shaped {
                [
                    "Recipe ID",
                    "Grid rows separated by /",
                    "Key (A=item,B=#tag)",
                    "Output item",
                    "Output count",
                ]
            } else {
                [
                    "Recipe ID",
                    "",
                    "Ingredients (items or #tags, comma-separated)",
                    "Output item",
                    "Output count",
                ]
            };
            let mut lines = Vec::new();
            for (index, label) in labels
                .into_iter()
                .enumerate()
                .filter(|(_, label)| !label.is_empty())
            {
                lines.push(format!(
                    "{} {label}",
                    if recipe.focus == index { "›" } else { " " }
                ));
                lines.push(format!(
                    "  {}",
                    recipe.fields[index].display(recipe.focus == index)
                ));
            }
            let title = if recipe.shaped {
                "Shaped recipe"
            } else {
                "Shapeless recipe"
            };
            frame.render_widget(Paragraph::new(lines.join("\n")).block(block(title)), area);
            "Tab next field  F2 shaped/shapeless  Enter stage  Esc cancel"
        }
    }
}

fn block(title: &str) -> Block<'_> {
    Block::new().title(title).borders(Borders::ALL)
}

pub(super) fn scenario_request(
    selected: &scenario::Scenario,
    input: &str,
) -> Result<scenario::CompareRequest, String> {
    let mut values = BTreeMap::new();
    for pair in input
        .split(',')
        .map(str::trim)
        .filter(|pair| !pair.is_empty())
    {
        let (key, value) = pair.split_once('=').ok_or("Use parameter=number")?;
        let key = key.trim();
        let value = value
            .trim()
            .parse()
            .map_err(|_| "Enter a nonnegative integer limit")?;
        let step = selected
            .steps
            .iter()
            .find(|step| step.limit_parameter.as_deref() == Some(key))
            .ok_or_else(|| format!("Unknown scenario parameter {key}"))?;
        if values
            .insert(
                key.to_owned(),
                scenario::Rate {
                    value,
                    unit: step.input_unit.clone(),
                },
            )
            .is_some()
        {
            return Err(format!("Duplicate scenario parameter {key}"));
        }
    }
    Ok(scenario::CompareRequest {
        schema_version: SCHEMA_VERSION,
        base_revision: None,
        scenario_id: Some(selected.id.clone()),
        scenario: None,
        left: None,
        right: None,
        baseline: Default::default(),
        candidate: scenario::Variant { values },
        candidate_plan: None,
    })
}
