//! Typed discovery, analysis and change planning for a Minecraft project.

mod catalog;
pub(crate) mod files;
mod mods;
mod recipes;
pub mod scenario;
pub mod storage;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub use catalog::{Catalog, CatalogQuery, Constraints, Entry, EntryKind};
pub use recipes::{Ingredient, Recipe, RecipeResult};

pub const SCHEMA_VERSION: u32 = 1;

pub(crate) fn fingerprint(bytes: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(bytes.as_ref()))
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub schema_version: u32,
    pub operations: Vec<Operation>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", deny_unknown_fields)]
pub enum Operation {
    #[serde(rename = "config.set")]
    ConfigSet {
        target: String,
        key: Vec<String>,
        value: Value,
    },
    #[serde(rename = "recipe.upsert")]
    RecipeUpsert {
        id: String,
        mode: RecipeMode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_fingerprint: Option<String>,
        recipe: Recipe,
    },
    #[serde(rename = "recipe.remove")]
    RecipeRemove { id: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RecipeMode {
    Create,
    Replace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Activation {
    Restart,
    DatapackReload,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Diagnostic {
    pub code: String,
    pub severity: Severity,
    pub path: String,
    pub message: String,
}

impl Diagnostic {
    pub fn new(
        code: &str,
        severity: Severity,
        path: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            code: code.into(),
            severity,
            path: path.into(),
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Warning,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Change {
    pub path: String,
    pub subject: String,
    pub before: Option<Value>,
    pub after: Option<Value>,
    pub activation: Activation,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Plan {
    pub plan_id: String,
    pub base_revision: String,
    pub request: Request,
    pub changes: Vec<Change>,
    pub diagnostics: Vec<Diagnostic>,
    #[serde(skip)]
    pub(crate) patches: Vec<Patch>,
}

impl Plan {
    pub fn valid(&self) -> bool {
        self.diagnostics
            .iter()
            .all(|d| d.severity != Severity::Error)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Patch {
    pub path: String,
    pub before: Option<String>,
    pub after: Option<String>,
}
