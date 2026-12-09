use std::collections::{BTreeMap, BTreeSet};

use crossterm::event::{KeyCode, KeyEvent};
use cubecli_core::tuning::{Catalog, Entry};

use crate::widgets::TextInput;

#[derive(Default)]
pub(super) struct Navigation {
    pub path: Vec<String>,
    pub query: TextInput,
    pub searching: bool,
    pub selected: usize,
    positions: BTreeMap<Vec<String>, usize>,
    previous: usize,
}

pub(super) enum Row<'a> {
    Group(String),
    Entry(&'a Entry),
}

impl Navigation {
    pub fn rows<'a>(&self, catalog: &'a Catalog) -> Vec<Row<'a>> {
        if self.searching {
            return catalog
                .entries
                .iter()
                .filter(|entry| entry.matches(self.query.value()))
                .map(Row::Entry)
                .collect();
        }
        let mut groups = BTreeSet::new();
        let mut entries = Vec::new();
        if self.path.is_empty() {
            groups.extend(["ModConfig".to_owned(), "Recipes".to_owned()]);
        }
        for entry in catalog
            .entries
            .iter()
            .filter(|entry| entry.path.starts_with(&self.path))
        {
            if self.path.len() + 1 == entry.path.len() {
                entries.push(Row::Entry(entry));
            } else if let Some(part) = entry.path.get(self.path.len()) {
                groups.insert(part.clone());
            }
        }
        groups.into_iter().map(Row::Group).chain(entries).collect()
    }

    pub fn start_search(&mut self) {
        self.previous = self.selected;
        self.selected = 0;
        self.searching = true;
        self.query.clear();
    }

    pub fn search_key(&mut self, key: KeyEvent, catalog: &Catalog) {
        match key.code {
            KeyCode::Esc => {
                self.searching = false;
                self.selected = self.previous;
            }
            KeyCode::Enter => {
                if let Some(Row::Entry(entry)) = self.rows(catalog).get(self.selected) {
                    self.positions.insert(self.path.clone(), self.previous);
                    self.path = entry.path[..entry.path.len() - 1].to_vec();
                    self.searching = false;
                    self.selected = self
                        .rows(catalog)
                        .iter()
                        .position(|row| matches!(row, Row::Entry(other) if other.id == entry.id))
                        .unwrap_or(0);
                }
            }
            KeyCode::Up | KeyCode::Down | KeyCode::PageUp | KeyCode::PageDown => {
                self.move_by(key.code, catalog)
            }
            _ => {
                self.query.on_key(key);
                self.selected = 0;
            }
        }
    }

    pub fn current<'a>(&self, catalog: &'a Catalog) -> Option<&'a Entry> {
        match self.rows(catalog).get(self.selected)? {
            Row::Entry(entry) => Some(entry),
            Row::Group(_) => None,
        }
    }

    pub fn enter<'a>(&mut self, catalog: &'a Catalog) -> Option<&'a Entry> {
        match self.rows(catalog).into_iter().nth(self.selected)? {
            Row::Group(group) => {
                self.positions.insert(self.path.clone(), self.selected);
                self.path.push(group);
                self.restore_cursor(catalog);
                None
            }
            Row::Entry(entry) => Some(entry),
        }
    }

    pub fn back(&mut self, catalog: &Catalog) {
        if !self.path.is_empty() {
            self.positions.insert(self.path.clone(), self.selected);
            self.path.pop();
            self.restore_cursor(catalog);
        }
    }

    pub fn move_by(&mut self, key: KeyCode, catalog: &Catalog) {
        let end = self.rows(catalog).len().saturating_sub(1);
        self.selected = match key {
            KeyCode::Up => self.selected.saturating_sub(1),
            KeyCode::Down => self.selected.saturating_add(1).min(end),
            KeyCode::PageUp => self.selected.saturating_sub(12),
            KeyCode::PageDown => self.selected.saturating_add(12).min(end),
            _ => self.selected,
        };
    }

    fn restore_cursor(&mut self, catalog: &Catalog) {
        self.selected = self
            .positions
            .get(&self.path)
            .copied()
            .unwrap_or(0)
            .min(self.rows(catalog).len().saturating_sub(1));
    }
}
