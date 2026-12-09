use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use cubecli_core::meta::config_keys;
use cubecli_core::traits::runtime::RuntimeStatus;
use cubecli_core::{GlobalConfig, GlobalLayout, ProjectHandle};

use super::{Empty, args, tool};
use crate::commands::project;
use crate::context::AppContext;
use crate::exit::UserError;

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfigGet {
    key: Option<String>,
}

#[derive(JsonSchema, Deserialize)]
#[serde(untagged)]
enum ConfigValue {
    Text(String),
    Bool(bool),
    Integer(i64),
    List(Vec<String>),
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfigSet {
    key: String,
    value: ConfigValue,
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
struct Logs {
    lines: Option<usize>,
}

pub(super) fn tools(write: bool) -> Vec<Value> {
    let mut tools = vec![
        tool::<ConfigGet>(
            "project_config_get",
            "List typed project settings or read one key",
            true,
        ),
        tool::<Empty>(
            "global_config_get",
            "Read cubecli's global defaults and provider setup status",
            true,
        ),
        tool::<Empty>(
            "project_status",
            "Read the project version, backend and process state",
            true,
        ),
        tool::<Logs>("project_logs", "Read recent server log lines", true),
        tool::<Empty>("project_addons", "List recorded project addons", true),
        tool::<Empty>(
            "project_players",
            "Read the configured whitelist and operators",
            true,
        ),
        tool::<Empty>("project_backups", "List available world backups", true),
        tool::<Empty>(
            "java_list",
            "List Java runtimes discovered on the host",
            true,
        ),
    ];
    if write {
        tools.push(tool::<ConfigSet>(
            "project_config_set",
            "Set an existing project configuration key",
            false,
        ));
    }
    tools
}

pub(super) async fn call(
    mut handle: ProjectHandle,
    name: &str,
    input: Value,
    write: bool,
) -> Result<Value, UserError> {
    match name {
        "project_config_get" => {
            let ConfigGet { key } = args(input)?;
            let settings = match key {
                Some(key) => vec![config(&handle, &key)?],
                None => config_keys::list()
                    .iter()
                    .map(|info| config(&handle, info.name))
                    .collect::<Result<Vec<_>, _>>()?,
            };
            Ok(json!({ "settings": settings }))
        }
        "project_config_set" if write => {
            let ConfigSet { key, value } = args(input)?;
            let value = match value {
                ConfigValue::Text(s) => s,
                ConfigValue::Bool(b) => b.to_string(),
                ConfigValue::Integer(n) => n.to_string(),
                ConfigValue::List(list) if key == "addon-autoupgrade" => list.join(","),
                ConfigValue::List(_) => {
                    return Err(UserError::new("this setting does not accept a list"));
                }
            };
            let messages =
                crate::commands::project_config::write_config(&mut handle, &key, &value)?;
            Ok(json!({"setting": config(&handle, &key)?, "messages": messages}))
        }
        "project_config_set" => Err(UserError::new("this tool requires --allow-write")),
        "global_config_get" => {
            args::<Empty>(input)?;
            let global = GlobalLayout::discover()?;
            let config = GlobalConfig::load(global.config_file())?;
            Ok(json!({
                "default_backend": config.default_backend,
                "daemon_tick_secs": config.daemon_tick_secs,
                "addon_check_interval_secs": config.addon_check_interval_secs,
                "curseforge_configured": config.curseforge_key().is_some(),
            }))
        }
        "project_status" => {
            args::<Empty>(input)?;
            let status = project::backend(&AppContext::load()?, &handle)
                .status(&handle)
                .await?;
            let state = match status {
                RuntimeStatus::Running { pid, started_at } => {
                    json!({"state": "running", "pid": pid, "started_at": started_at})
                }
                RuntimeStatus::Stopped { clean } => json!({"state": "stopped", "clean": clean}),
                RuntimeStatus::Unknown => json!({"state": "unknown"}),
            };
            let meta = handle.meta();
            Ok(json!({
                "project": meta.project.slug, "mc_version": meta.server.mc_version,
                "core": meta.server.core, "backend": meta.runtime.backend, "runtime": state,
            }))
        }
        "project_logs" => {
            let Logs { lines } = args(input)?;
            let lines = project::backend(&AppContext::load()?, &handle)
                .read_logs(&handle, lines.unwrap_or(50).clamp(1, 200))
                .await?;
            Ok(json!({"lines": lines}))
        }
        "project_addons" => {
            args::<Empty>(input)?;
            Ok(json!({"addons": handle.meta().addons.installed}))
        }
        "project_players" => {
            args::<Empty>(input)?;
            Ok(
                json!({"whitelist": handle.meta().server.whitelist, "operators": handle.meta().server.ops}),
            )
        }
        "project_backups" => {
            args::<Empty>(input)?;
            let backups: Vec<_> = cubecli_core::backup::list(&handle.layout().backups_dir()).into_iter()
                .map(|backup| json!({"name": backup.name, "size": backup.size, "created": backup.created})).collect();
            Ok(json!({"backups": backups}))
        }
        "java_list" => {
            use cubecli_core::traits::java::JavaLocator;
            args::<Empty>(input)?;
            let global = GlobalLayout::discover()?;
            let runtimes: Vec<_> = cubecli_core::FsJavaLocator::new(global.jdks_dir()).all().into_iter()
                .map(|java| json!({"feature": java.feature, "home": java.home, "java_bin": java.java_bin})).collect();
            Ok(json!({"runtimes": runtimes}))
        }
        _ => Err(UserError::new(format!("unknown tool {name}"))),
    }
}

fn config(handle: &ProjectHandle, key: &str) -> Result<Value, UserError> {
    let raw = config_keys::get(handle.meta(), key)?;
    let info = config_keys::list()
        .iter()
        .find(|info| info.name == key)
        .ok_or_else(|| UserError::new(format!("unknown configuration key {key}")))?;
    let value = match info.kind {
        "bool" | "int" => serde_json::from_str(&raw).unwrap_or_else(|_| json!(raw)),
        "slug,slug,..." => json!(handle.meta().addons.autoupgrade),
        _ => json!(raw),
    };
    Ok(json!({"key": key, "type": info.kind, "value": value, "description": info.description}))
}
