use cubecli_core::ProjectHandle;
use cubecli_core::tuning::{Activation, storage};
use serde_json::{Value, json};

use crate::context::AppContext;
use crate::exit::UserError;

const PACK_ID: &str = "file/cubecli-tuning";

pub(super) async fn activate(
    ctx: &AppContext,
    mut handle: ProjectHandle,
    commit_id: &str,
) -> Result<Value, UserError> {
    let mut lock = storage::open_lock(handle.layout())?;
    let _guard = lock.try_write().map_err(storage::lock_error)?;
    handle.reload()?;
    let receipt = storage::current_receipt(&handle, commit_id)?;
    let restart_required = receipt.activation.contains(&Activation::Restart);
    if !receipt.activation.contains(&Activation::DatapackReload) {
        return Ok(
            json!({"commit_id": commit_id, "status": "restart_required", "restart_required": restart_required}),
        );
    }
    if !super::project::backend(ctx, &handle)
        .status(&handle)
        .await?
        .is_running()
    {
        return Ok(
            json!({"commit_id": commit_id, "status": "pending_start", "restart_required": restart_required}),
        );
    }
    let metadata_exists = handle
        .layout()
        .datapacks_dir(&handle.meta().runtime.level_name)
        .join("cubecli-tuning/pack.mcmeta")
        .is_file();
    let mut rcon = cubecli_runtime::native::rcon_client(&handle).await?;
    let enabled = rcon.command("datapack list enabled").await?;
    let action = if metadata_exists && !has_pack(&enabled) {
        format!("datapack enable \"{PACK_ID}\" last")
    } else {
        "reload".to_string()
    };
    let reply = rcon.command(&action).await?;
    let enabled = rcon.command("datapack list enabled").await?;
    let pack_enabled = has_pack(&enabled);
    let status = if pack_enabled == metadata_exists {
        "reload_requested"
    } else {
        "reload_unverified"
    };
    // A datapack list confirms inclusion, not that every asynchronous recipe
    // loader accepted every change. The caller gets both pieces of evidence.
    Ok(json!({
        "commit_id": commit_id, "status": status, "pack_enabled": pack_enabled,
        "restart_required": restart_required, "reply": reply, "enabled_packs": enabled,
    }))
}

fn has_pack(response: &str) -> bool {
    response
        .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '/' | '_' | '-' | '.'))
        .any(|token| token == PACK_ID)
}
