use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

use cubecli_core::ProjectHandle;
use cubecli_core::tuning::{Catalog, CatalogQuery, Request, scenario};

use super::{args, result, tool};
use crate::commands::tuning;
use crate::context::AppContext;
use crate::exit::UserError;

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
struct EntryId {
    id: String,
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
struct Apply {
    request: Request,
    plan_id: String,
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
struct Commit {
    commit_id: String,
}

pub(super) fn tools(write: bool, server_control: bool) -> Vec<Value> {
    let mut tools = vec![
        tool::<CatalogQuery>(
            "tuning_catalog",
            "Browse categories or search mod settings and recipes",
            true,
        ),
        tool::<EntryId>("tuning_inspect", "Read a catalog entry by ID", true),
        tool::<scenario::CompareRequest>(
            "tuning_compare",
            "Compare two entries or run two scenarios with explicit units",
            true,
        ),
        tool::<scenario::ValidateRequest>(
            "tuning_validate",
            "Validate an entry, plan, or conversion scenario",
            true,
        ),
        tool::<Request>(
            "tuning_plan",
            "Preview a typed change request without writing to the project",
            true,
        ),
    ];
    if write {
        tools.extend([
            tool::<Apply>(
                "tuning_apply",
                "Apply an already reviewed plan to a stopped server",
                false,
            ),
            tool::<Commit>(
                "tuning_rollback",
                "Roll back an applied tuning commit on a stopped server",
                false,
            ),
        ]);
    }
    if server_control {
        tools.push(tool::<Commit>(
            "tuning_activate",
            "Request activation of the datapack for an applied commit",
            false,
        ));
    }
    tools
}

pub(super) async fn call(
    handle: ProjectHandle,
    name: &str,
    input: Value,
    write: bool,
    server_control: bool,
) -> Result<Value, UserError> {
    match name {
        "tuning_apply" if write => {
            let Apply { request, plan_id } = args(input)?;
            result(tuning::apply(&AppContext::load()?, handle, request, plan_id).await?)
        }
        "tuning_rollback" if write => {
            let Commit { commit_id } = args(input)?;
            result(tuning::rollback(&AppContext::load()?, handle, commit_id).await?)
        }
        "tuning_activate" if server_control => {
            let Commit { commit_id } = args(input)?;
            crate::commands::tuning_activation::activate(&AppContext::load()?, handle, &commit_id)
                .await
        }
        "tuning_activate" => Err(UserError::new("this tool requires --allow server-control")),
        "tuning_apply" | "tuning_rollback" => {
            Err(UserError::new("this tool requires --allow-write"))
        }
        _ => {
            let catalog = Catalog::load(&handle)?;
            match name {
                "tuning_catalog" => Ok(catalog.catalog(&args(input)?)),
                "tuning_inspect" => tuning::inspect(&catalog, &args::<EntryId>(input)?.id),
                "tuning_compare" => {
                    scenario::compare(&catalog, &args(input)?).map_err(UserError::new)
                }
                "tuning_validate" => {
                    scenario::validate(&catalog, &args(input)?).map_err(UserError::new)
                }
                "tuning_plan" => result(catalog.plan(&args(input)?)),
                _ => Err(UserError::new(format!("unknown tool {name}"))),
            }
        }
    }
}
