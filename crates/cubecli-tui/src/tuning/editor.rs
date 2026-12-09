use std::collections::BTreeMap;

use crossterm::event::{KeyCode, KeyEvent};
use cubecli_core::tuning::{Entry, Ingredient, Operation, Recipe, RecipeMode, RecipeResult};
use serde_json::Value;

use crate::widgets::TextInput;

pub(super) enum Editor {
    Setting { entry: Entry, input: TextInput },
    Recipe(RecipeEditor),
}

impl Editor {
    pub fn for_entry(entry: &Entry, pending: Option<&Operation>) -> Option<Self> {
        if !entry.editable {
            return None;
        }
        if let Some(id) = &entry.recipe_id {
            let recipe = match pending {
                Some(Operation::RecipeUpsert { recipe, .. }) => recipe.clone(),
                _ => Recipe::from_game(&entry.value)?,
            };
            return Some(Self::Recipe(RecipeEditor::with_recipe(
                id,
                &entry.fingerprint,
                recipe,
            )));
        }
        let value = match pending {
            Some(Operation::ConfigSet { value, .. }) => value,
            _ => &entry.value,
        };
        let text = value
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| value.to_string());
        Some(Self::Setting {
            entry: entry.clone(),
            input: TextInput::new(text),
        })
    }

    pub fn key(&mut self, key: KeyEvent) {
        match self {
            Self::Setting { entry, input }
                if entry.value.is_boolean() && key.code == KeyCode::Char(' ') =>
            {
                input.set(if input.value() == "true" {
                    "false"
                } else {
                    "true"
                });
            }
            Self::Setting { entry, input } if key.code == KeyCode::Tab => {
                if let Some(c) = entry.constraints.as_ref().filter(|c| !c.choices.is_empty()) {
                    let display = |value: &Value| {
                        value
                            .as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| value.to_string())
                    };
                    let next = c
                        .choices
                        .iter()
                        .position(|choice| display(choice) == input.value())
                        .map_or(0, |index| (index + 1) % c.choices.len());
                    input.set(display(&c.choices[next]));
                }
            }
            Self::Setting { input, .. } => input.on_key(key),
            Self::Recipe(editor) => editor.key(key),
        }
    }

    pub fn operation(&self) -> Result<Operation, String> {
        match self {
            Self::Setting { entry, input } => {
                let value = if entry.value.is_string() {
                    Value::String(input.value().to_owned())
                } else {
                    serde_json::from_str(input.value())
                        .map_err(|e| format!("Invalid value: {e}"))?
                };
                entry
                    .edit(value)
                    .ok_or_else(|| "This setting is read-only".into())
            }
            Self::Recipe(editor) => editor.operation(),
        }
    }
}

pub(super) struct RecipeEditor {
    pub fields: Vec<TextInput>,
    pub focus: usize,
    pub shaped: bool,
    fingerprint: Option<String>,
}

impl RecipeEditor {
    pub fn new() -> Self {
        Self {
            fields: ["cubecli:", "", "", "", "1"]
                .into_iter()
                .map(TextInput::new)
                .collect(),
            focus: 0,
            shaped: false,
            fingerprint: None,
        }
    }

    fn with_recipe(id: &str, fingerprint: &str, recipe: Recipe) -> Self {
        let result = recipe.result().clone();
        let (shaped, pattern, ingredients) = match recipe {
            Recipe::CraftingShapeless { ingredients, .. } => (
                false,
                String::new(),
                ingredients
                    .iter()
                    .map(Ingredient::label)
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
            Recipe::CraftingShaped { pattern, key, .. } => {
                let symbols = key
                    .iter()
                    .map(|(symbol, item)| format!("{symbol}={}", item.label()))
                    .collect::<Vec<_>>()
                    .join(", ");
                (true, pattern.join("/"), symbols)
            }
        };
        Self {
            fields: [
                id.to_owned(),
                pattern,
                ingredients,
                result.item,
                result.count.to_string(),
            ]
            .into_iter()
            .map(TextInput::new)
            .collect(),
            focus: if shaped { 1 } else { 2 },
            shaped,
            fingerprint: Some(fingerprint.into()),
        }
    }

    pub fn unlocked(&self, index: usize) -> bool {
        (index != 0 || self.fingerprint.is_none()) && (index != 1 || self.shaped)
    }

    fn key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Tab | KeyCode::BackTab => {
                let count = self.fields.len();
                let step = if key.code == KeyCode::Tab {
                    1
                } else {
                    count - 1
                };
                self.focus = (self.focus + step) % count;
                while !self.unlocked(self.focus) {
                    self.focus = (self.focus + step) % count;
                }
            }
            KeyCode::F(2) => {
                self.shaped = !self.shaped;
                if !self.unlocked(self.focus) {
                    self.focus = 2;
                }
            }
            _ => self.fields[self.focus].on_key(key),
        }
    }

    fn operation(&self) -> Result<Operation, String> {
        let parts = self.fields[2]
            .value()
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let count = self.fields[4]
            .value()
            .parse()
            .map_err(|_| "Output count must be a positive integer")?;
        let result = RecipeResult {
            item: self.fields[3].value().trim().into(),
            count,
        };
        let recipe = if self.shaped {
            let mut keys = BTreeMap::new();
            for part in parts {
                let (symbol, ingredient) = part
                    .split_once('=')
                    .ok_or("Use SYMBOL=ingredient in the key")?;
                if keys
                    .insert(
                        symbol.trim().to_owned(),
                        Ingredient::from_label(ingredient.trim()),
                    )
                    .is_some()
                {
                    return Err("A symbol was defined twice".into());
                }
            }
            Recipe::CraftingShaped {
                pattern: self.fields[1]
                    .value()
                    .split('/')
                    .map(str::to_owned)
                    .collect(),
                key: keys,
                result,
            }
        } else {
            Recipe::CraftingShapeless {
                ingredients: parts.map(Ingredient::from_label).collect(),
                result,
            }
        };
        Ok(Operation::RecipeUpsert {
            id: self.fields[0].value().trim().to_owned(),
            mode: if self.fingerprint.is_some() {
                RecipeMode::Replace
            } else {
                RecipeMode::Create
            },
            expected_fingerprint: self.fingerprint.clone(),
            recipe,
        })
    }
}
