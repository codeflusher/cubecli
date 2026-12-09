use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use cubecli_core::ProjectHandle;
use cubecli_core::traits::runtime::RuntimeStatus;
use cubecli_core::tuning::{Catalog, CatalogQuery, Request, SCHEMA_VERSION, scenario, storage};

use crate::cli::TuneCommand;
use crate::context::AppContext;
use crate::exit::UserError;

const MAX_REQUEST: u64 = 2 * 1024 * 1024;

pub(super) fn inspect(catalog: &Catalog, id: &str) -> Result<Value, UserError> {
    let entry = catalog
        .entry(id)
        .ok_or_else(|| UserError::new(format!("entry {id} is missing or ambiguous")))?;
    Ok(json!({
        "base_revision": catalog.revision, "entry": entry, "value_from": "project_file",
    }))
}

pub(super) async fn apply(
    ctx: &AppContext,
    handle: ProjectHandle,
    request: Request,
    plan_id: String,
) -> Result<storage::Receipt, UserError> {
    write(ctx, handle, move |handle| {
        storage::apply(handle, &request, &plan_id)
    })
    .await
}

pub(super) async fn rollback(
    ctx: &AppContext,
    handle: ProjectHandle,
    commit_id: String,
) -> Result<storage::Receipt, UserError> {
    write(ctx, handle, move |handle| {
        storage::rollback(handle, &commit_id)
    })
    .await
}

async fn write(
    ctx: &AppContext,
    mut handle: ProjectHandle,
    change: impl FnOnce(&ProjectHandle) -> cubecli_core::Result<storage::Receipt> + Send + 'static,
) -> Result<storage::Receipt, UserError> {
    let mut lock = storage::open_lock(handle.layout())?;
    let guard = lock.try_write().map_err(storage::lock_error)?;
    handle.reload()?;
    // Keep the lock across the liveness check and the synchronous commit.
    // The Native and Compose start paths acquire the same lock.
    let status = super::project::backend(ctx, &handle)
        .status(&handle)
        .await?;
    if !matches!(status, RuntimeStatus::Stopped { .. }) {
        return Err(UserError::new("tuning writes require a stopped server")
            .with_hint("stop the project before applying or rolling back"));
    }
    let receipt = change(&handle)?;
    drop(guard);
    Ok(receipt)
}

pub async fn run(
    ctx: &AppContext,
    input: Option<PathBuf>,
    command: Option<TuneCommand>,
) -> Result<(), UserError> {
    let handle = super::project::discover()?;
    let output: Value = match command {
        Some(TuneCommand::Inspect {
            id,
            query,
            path,
            offset,
            limit,
            json: _,
        }) => {
            let catalog = Catalog::load(&handle)?;
            match id {
                Some(id) => inspect(&catalog, &id)?,
                None => catalog.catalog(&CatalogQuery {
                    query,
                    path,
                    offset,
                    limit,
                }),
            }
        }
        Some(TuneCommand::Compare { input, json: _ }) => {
            let request = read_request(&input)?;
            scenario::compare(&Catalog::load(&handle)?, &request).map_err(UserError::new)?
        }
        Some(TuneCommand::Validate { input, json: _ }) => {
            let request = read_request(&input)?;
            scenario::validate(&Catalog::load(&handle)?, &request).map_err(UserError::new)?
        }
        Some(TuneCommand::Plan { input, json: _ }) => {
            let request: Request = read_request(&input)?;
            serde_json::to_value(Catalog::load(&handle)?.plan(&request))
                .map_err(|e| UserError::new(e.to_string()))?
        }
        Some(TuneCommand::Apply {
            input,
            plan_id,
            json: _,
        }) => {
            let receipt = apply(ctx, handle, read_request(&input)?, plan_id).await?;
            serde_json::to_value(receipt).map_err(|e| UserError::new(e.to_string()))?
        }
        Some(TuneCommand::Rollback { commit_id, json: _ }) => {
            let receipt = rollback(ctx, handle, commit_id).await?;
            serde_json::to_value(receipt).map_err(|e| UserError::new(e.to_string()))?
        }
        Some(TuneCommand::Activate { commit_id, json: _ }) => {
            super::tuning_activation::activate(ctx, handle, &commit_id).await?
        }
        None => {
            let catalog = Catalog::load(&handle)?;
            let request = input
                .as_deref()
                .map(read_request)
                .transpose()?
                .unwrap_or(Request {
                    schema_version: SCHEMA_VERSION,
                    operations: Vec::new(),
                });
            if request.schema_version != SCHEMA_VERSION {
                return Err(UserError::new("unsupported draft schema_version"));
            }
            if !std::io::IsTerminal::is_terminal(&io::stdin())
                || !std::io::IsTerminal::is_terminal(&io::stdout())
            {
                return Err(
                    UserError::new("the tuning editor requires a terminal").with_hint(
                        "use cubecli project tune inspect, plan, compare or validate for JSON",
                    ),
                );
            }
            match cubecli_tui::tuning::run(catalog, request)
                .await
                .map_err(|e| UserError::new(e.to_string()))?
            {
                cubecli_tui::tuning::Outcome::Cancel => return Ok(()),
                cubecli_tui::tuning::Outcome::Apply(plan) => {
                    let receipt = apply(ctx, handle, plan.request, plan.plan_id).await?;
                    serde_json::to_value(receipt).map_err(|e| UserError::new(e.to_string()))?
                }
                cubecli_tui::tuning::Outcome::Export { path, request } => {
                    export(&path, &request)?;
                    println!("Saved draft to {}", path.display());
                    return Ok(());
                }
            }
        }
    };
    json_stdout(&output)
}

fn read_request<T: DeserializeOwned>(path: &Path) -> Result<T, UserError> {
    let source: Box<dyn Read> = if path == Path::new("-") {
        Box::new(io::stdin())
    } else {
        Box::new(
            std::fs::File::open(path)
                .map_err(|e| UserError::new(format!("{}: {e}", path.display())))?,
        )
    };
    let mut bytes = Vec::new();
    source
        .take(MAX_REQUEST + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| UserError::new(e.to_string()))?;
    if bytes.len() as u64 > MAX_REQUEST {
        return Err(UserError::new("JSON request exceeds 2 MiB"));
    }
    serde_json::from_slice(&bytes).map_err(|e| UserError::new(format!("invalid JSON request: {e}")))
}

fn json_stdout(output: &impl Serialize) -> Result<(), UserError> {
    let mut stdout = io::stdout().lock();
    serde_json::to_writer_pretty(&mut stdout, output).map_err(|e| UserError::new(e.to_string()))?;
    writeln!(stdout).map_err(|e| UserError::new(e.to_string()))
}

fn export(path: &Path, request: &Request) -> Result<(), UserError> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| UserError::new(format!("{}: {e}", path.display())))?;
    serde_json::to_writer_pretty(&mut file, request).map_err(|e| UserError::new(e.to_string()))?;
    writeln!(file).map_err(|e| UserError::new(e.to_string()))
}
