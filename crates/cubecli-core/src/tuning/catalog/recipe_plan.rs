use std::collections::BTreeMap;

use super::Catalog;
use super::plan::{PlanResult, issue};
use crate::tuning::recipes::{Format, Ingredient, PACK, pretty, valid_id};
use crate::tuning::{Activation, Change, Operation, Patch, RecipeMode, fingerprint};

impl Catalog {
    pub(super) fn plan_recipe(
        &self,
        op: &Operation,
        patches: &mut BTreeMap<String, Patch>,
        changes: &mut Vec<Change>,
    ) -> PlanResult {
        let format = Format::for_version(&self.mc_version).ok_or_else(|| {
            issue(
                "unsupported_version",
                "",
                format!(
                    "recipe writes are unavailable for Minecraft {}",
                    self.mc_version
                ),
            )
        })?;
        let (id, upsert) = match op {
            Operation::RecipeUpsert {
                id,
                mode,
                expected_fingerprint,
                recipe,
            } => (id, Some((mode, expected_fingerprint, recipe))),
            Operation::RecipeRemove { id } => (id, None),
            _ => unreachable!("only recipe operations reach the recipe planner"),
        };
        if !valid_id(id) {
            return Err(issue(
                "invalid_recipe_id",
                "/id",
                "expected a namespaced Minecraft resource ID",
            ));
        }
        if !self.pack_available {
            return Err(issue(
                "pack_conflict",
                "/id",
                "the destination datapack is occupied or belongs to a different Minecraft version",
            ));
        }

        let base: Vec<_> = self
            .formats
            .recipes
            .iter()
            .filter(|recipe| &recipe.id == id && !recipe.managed)
            .collect();
        let mut managed = self
            .formats
            .recipes
            .iter()
            .filter(|recipe| &recipe.id == id && recipe.managed);
        let existing = managed.next();
        if managed.next().is_some() {
            return Err(issue(
                "recipe_conflict",
                "/id",
                "multiple generated resources match this recipe",
            ));
        }
        let before_value = existing.or_else(|| base.first().copied());
        let next_value = if let Some((mode, expected, recipe)) = upsert {
            match mode {
                RecipeMode::Create if before_value.is_some() || !id.starts_with("cubecli:") => {
                    return Err(issue(
                        "recipe_conflict",
                        "/id",
                        "create needs an unused ID in the cubecli namespace",
                    ));
                }
                RecipeMode::Replace => {
                    let before = before_value
                        .ok_or_else(|| issue("unknown_recipe", "/id", "recipe does not exist"))?;
                    if base.len() > 1
                        || expected.as_deref() != Some(&fingerprint(before.value.to_string()))
                    {
                        return Err(issue(
                            "recipe_conflict",
                            "/expected_fingerprint",
                            "recipe source is ambiguous or has changed; inspect it again",
                        ));
                    }
                }
                _ => {}
            }
            let mut rendered = recipe
                .render(format)
                .map_err(|error| issue("invalid_recipe", "/recipe", error))?;
            if let Some(before) = before_value {
                for key in ["group", "category", "show_notification"] {
                    if let Some(value) = before.value.get(key) {
                        rendered[key] = value.clone();
                    }
                }
            }
            self.require_item(&recipe.result().item, "/recipe/result/item")?;
            for ingredient in recipe.ingredients() {
                match ingredient {
                    Ingredient::Item { item } => self.require_item(item, "/recipe")?,
                    Ingredient::Tag { tag } if !self.formats.tags.contains(tag) => {
                        return Err(issue(
                            "registry_unverified",
                            "/recipe",
                            format!("item tag {tag} is absent from the resource index"),
                        ));
                    }
                    Ingredient::Tag { .. } => {}
                }
            }
            Some(rendered)
        } else {
            if existing.is_none() {
                return Err(issue(
                    "unknown_recipe",
                    "/id",
                    "only a generated recipe can be removed",
                ));
            }
            None
        };
        let (namespace, name) = id.split_once(':').expect("validated ID");
        let pack_dir = format!("{}/datapacks/{PACK}", self.level_name);
        let path = format!(
            "{pack_dir}/data/{namespace}/{}/{name}.json",
            format.directory()
        );
        if existing.is_some_and(|resource| resource.source != path) {
            return Err(issue(
                "recipe_conflict",
                "/id",
                "recipe path does not match the project's Minecraft version",
            ));
        }
        // Generated files are normally pretty-printed, but disk text is the
        // precondition for writes and also preserves any harmless whitespace.
        let before = existing
            .map(|r| r.source.as_str())
            .and_then(|p| self.sources.get(p))
            .cloned();
        if before_value.map(|r| &r.value) == next_value.as_ref() && existing.is_some() {
            return Ok(());
        }
        if self.pack_meta.is_none() && next_value.is_some() {
            let meta_path = format!("{pack_dir}/pack.mcmeta");
            patches.entry(meta_path.clone()).or_insert_with(|| Patch {
                path: meta_path,
                before: None,
                after: Some(format.metadata()),
            });
        }
        patches.insert(
            path.clone(),
            Patch {
                path: path.clone(),
                before,
                after: next_value.as_ref().map(pretty),
            },
        );
        changes.push(Change {
            path,
            subject: format!("Recipes > {id}"),
            before: before_value.map(|r| r.value.clone()),
            after: next_value,
            activation: Activation::DatapackReload,
        });
        Ok(())
    }

    fn require_item(&self, item: &str, path: &'static str) -> PlanResult {
        if self.formats.items.contains(item) {
            return Ok(());
        }
        let code = if self.formats.inventory_complete {
            "unknown_item_id"
        } else {
            "registry_unverified"
        };
        Err(issue(
            code,
            path,
            format!("no item named {item} was found in the resource index"),
        ))
    }
}
