mod archives;
mod codec;
mod resources;

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(super) use codec::{Format, pretty, valid_id};
pub(super) use resources::{Resources, read_resources};
pub(super) const PACK: &str = "cubecli-tuning";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
pub enum Ingredient {
    Item { item: String },
    Tag { tag: String },
}

impl Ingredient {
    pub fn from_label(label: &str) -> Self {
        match label.strip_prefix('#') {
            Some(tag) => Self::Tag { tag: tag.into() },
            None => Self::Item { item: label.into() },
        }
    }

    pub fn label(&self) -> String {
        match self {
            Self::Item { item } => item.clone(),
            Self::Tag { tag } => format!("#{tag}"),
        }
    }

    fn render(&self, format: Format) -> Value {
        if format == Format::Modern {
            return json!(self.label());
        }
        match self {
            Self::Item { item } => json!({ "item": item }),
            Self::Tag { tag } => json!({ "tag": tag }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecipeResult {
    pub item: String,
    pub count: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Recipe {
    CraftingShapeless {
        ingredients: Vec<Ingredient>,
        result: RecipeResult,
    },
    CraftingShaped {
        pattern: Vec<String>,
        key: BTreeMap<String, Ingredient>,
        result: RecipeResult,
    },
}

impl Recipe {
    pub fn ingredients(&self) -> Box<dyn Iterator<Item = &Ingredient> + '_> {
        match self {
            Self::CraftingShapeless { ingredients, .. } => Box::new(ingredients.iter()),
            Self::CraftingShaped { key, .. } => Box::new(key.values()),
        }
    }

    pub fn result(&self) -> &RecipeResult {
        match self {
            Self::CraftingShapeless { result, .. } | Self::CraftingShaped { result, .. } => result,
        }
    }

    pub(super) fn render(&self, format: Format) -> Result<Value, &'static str> {
        let result = self.result();
        if result.count == 0
            || result.count > 64
            || !valid_id(&result.item)
            || result.item == "minecraft:air"
        {
            return Err("result requires a non-air item ID and a count from 1 to 64");
        }
        for ingredient in self.ingredients() {
            if !valid_id(ingredient.label().trim_start_matches('#'))
                || ingredient.label() == "minecraft:air"
            {
                return Err("ingredients require a non-air item ID or a tag");
            }
        }
        let output = match format {
            Format::Legacy => json!({ "item": result.item, "count": result.count }),
            Format::Modern => json!({ "id": result.item, "count": result.count }),
        };
        match self {
            Self::CraftingShapeless { ingredients, .. } => {
                if !(1..=9).contains(&ingredients.len()) {
                    return Err("a shapeless recipe needs 1 to 9 ingredients");
                }
                Ok(json!({
                    "type": "minecraft:crafting_shapeless",
                    "ingredients": ingredients.iter().map(|item| item.render(format)).collect::<Vec<_>>(),
                    "result": output,
                }))
            }
            Self::CraftingShaped { pattern, key, .. } => {
                let width = pattern.first().map_or(0, String::len);
                if !(1..=3).contains(&pattern.len())
                    || !(1..=3).contains(&width)
                    || pattern
                        .iter()
                        .any(|row| row.len() != width || !row.is_ascii())
                {
                    return Err("a shaped recipe needs a rectangular grid from 1×1 to 3×3");
                }
                let symbols: BTreeSet<_> = pattern
                    .iter()
                    .flat_map(|row| row.chars())
                    .filter(|&c| c != ' ')
                    .map(|c| c.to_string())
                    .collect();
                if symbols.is_empty() || symbols.iter().ne(key.keys()) {
                    return Err("define exactly the non-space symbols used in the pattern");
                }
                let key: BTreeMap<_, _> = key
                    .iter()
                    .map(|(symbol, item)| (symbol, item.render(format)))
                    .collect();
                Ok(
                    json!({ "type": "minecraft:crafting_shaped", "pattern": pattern, "key": key, "result": output }),
                )
            }
        }
    }

    pub fn from_game(value: &Value) -> Option<Self> {
        let parse_ingredient = |value: &Value| {
            if let Some(label) = value.as_str() {
                Some(Ingredient::from_label(label))
            } else {
                serde_json::from_value(value.clone()).ok()
            }
        };
        // A replace should preserve the whole recipe. Keep gameplay fields the
        // narrow editor cannot round-trip on the read-only side.
        if value.as_object()?.keys().any(|key| {
            !matches!(
                key.as_str(),
                "type"
                    | "ingredients"
                    | "pattern"
                    | "key"
                    | "result"
                    | "group"
                    | "category"
                    | "show_notification"
            )
        }) {
            return None;
        }
        let output = value.get("result")?.as_object()?;
        if output
            .keys()
            .any(|key| !matches!(key.as_str(), "id" | "item" | "count"))
        {
            return None;
        }
        let item = output
            .get("id")
            .or_else(|| output.get("item"))?
            .as_str()?
            .to_owned();
        let count = output
            .get("count")
            .map_or(Some(1), |n| n.as_u64().and_then(|n| n.try_into().ok()))?;
        let result = RecipeResult { item, count };
        match value.get("type")?.as_str()? {
            "minecraft:crafting_shaped" => {
                let pattern = serde_json::from_value(value.get("pattern")?.clone()).ok()?;
                let key = value
                    .get("key")?
                    .as_object()?
                    .iter()
                    .map(|(symbol, ingredient)| {
                        Some((symbol.clone(), parse_ingredient(ingredient)?))
                    })
                    .collect::<Option<_>>()?;
                Some(Self::CraftingShaped {
                    pattern,
                    key,
                    result,
                })
            }
            "minecraft:crafting_shapeless" => {
                let ingredients = value
                    .get("ingredients")?
                    .as_array()?
                    .iter()
                    .map(parse_ingredient)
                    .collect::<Option<_>>()?;
                Some(Self::CraftingShapeless {
                    ingredients,
                    result,
                })
            }
            _ => None,
        }
    }
}
