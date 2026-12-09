//! Shared project settings actions used by the CLI and MCP.

use comfy_table::Table;
use cubecli_core::ProjectHandle;
use cubecli_core::meta::config_keys;

use super::project::discover;
use crate::exit::UserError;

/// `cubecli project config` — no args: list; `key`: get; `key=value`: set.
pub async fn config(key_value: Option<String>) -> Result<(), UserError> {
    let mut handle = discover()?;
    match key_value {
        None => list(&handle),
        Some(kv) => {
            if let Some((key, value)) = kv.split_once('=') {
                set(&mut handle, key.trim(), value.trim())
            } else {
                get(&handle, kv.trim())
            }
        }
    }
}

fn list(handle: &ProjectHandle) -> Result<(), UserError> {
    let mut table = Table::new();
    table.set_header(vec!["key", "type", "value", "description"]);
    for info in config_keys::list() {
        let value = config_keys::get(handle.meta(), info.name).unwrap_or_else(|_| "—".into());
        table.add_row(vec![info.name, info.kind, value.as_str(), info.description]);
    }
    println!("{table}");
    Ok(())
}

fn get(handle: &ProjectHandle, key: &str) -> Result<(), UserError> {
    let value = config_keys::get(handle.meta(), key).map_err(UserError::from)?;
    println!("{value}");
    Ok(())
}

fn set(handle: &mut ProjectHandle, key: &str, value: &str) -> Result<(), UserError> {
    let messages = write_config(handle, key, value)?;
    for message in messages {
        println!("  • {message}");
    }
    println!("{key} = {}", config_keys::get(handle.meta(), key)?);
    Ok(())
}

pub(super) fn write_config(
    handle: &mut ProjectHandle,
    key: &str,
    value: &str,
) -> Result<Vec<String>, UserError> {
    let mut lock = cubecli_core::tuning::storage::open_lock(handle.layout())?;
    let _guard = lock
        .try_write()
        .map_err(cubecli_core::tuning::storage::lock_error)?;
    handle.reload()?;
    let warnings = config_keys::set(handle.meta_mut(), key, value)?;
    handle.save()?;
    let mut messages = Vec::new();

    // ArgFile launches carry JVM flags in user_jvm_args.txt — keep it in
    // step with the metadata.
    if key == "max-heap" {
        let changed = cubecli_core::managed_files::apply_max_heap(
            handle.layout(),
            handle.meta().runtime.max_heap.as_deref(),
        )?;
        if changed {
            messages.push("user_jvm_args.txt updated".into());
        }
    }

    // Managed files follow the metadata (idempotent — only changed lines rewrite).
    if matches!(
        key,
        "port" | "rcon-port" | "pvp" | "restart-policy" | "restart-cron" | "addon-source" | "eula"
    ) {
        if key == "eula" {
            cubecli_core::managed_files::write_eula(
                handle.layout(),
                handle.meta().server.eula_accepted,
            )?;
        }
        let changed =
            cubecli_core::managed_files::sync_server_properties(handle.meta(), handle.layout())?;
        if changed {
            messages.push("server.properties updated".into());
        }
    }
    messages.extend(warnings);
    Ok(messages)
}
