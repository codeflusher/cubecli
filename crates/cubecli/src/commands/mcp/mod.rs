mod project_tools;
mod tuning_tools;
mod wire;

use std::path::PathBuf;

use schemars::JsonSchema;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use cubecli_core::{ProjectHandle, ProjectLayout};

use crate::cli::McpScope;
use crate::exit::UserError;

pub async fn run(
    project: PathBuf,
    allow_write: bool,
    allow: Vec<McpScope>,
) -> Result<(), UserError> {
    let path = project
        .canonicalize()
        .map_err(|e| UserError::new(format!("{}: {e}", project.display())))?;
    let layout = ProjectLayout::new(path);
    ProjectHandle::open(layout.clone())?;
    wire::serve(Server {
        layout,
        allow_write,
        server_control: allow.contains(&McpScope::ServerControl),
    })
    .await
}

pub(super) struct Server {
    layout: ProjectLayout,
    allow_write: bool,
    server_control: bool,
}

impl Server {
    fn tools(&self) -> Vec<Value> {
        let mut tools = tuning_tools::tools(self.allow_write, self.server_control);
        tools.extend(project_tools::tools(self.allow_write));
        tools
    }

    async fn call(&self, name: &str, arguments: Value) -> Result<Value, UserError> {
        let handle = ProjectHandle::open(self.layout.clone())?;
        if name.starts_with("tuning_") {
            tuning_tools::call(
                handle,
                name,
                arguments,
                self.allow_write,
                self.server_control,
            )
            .await
        } else {
            project_tools::call(handle, name, arguments, self.allow_write).await
        }
    }
}

#[derive(JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

fn tool<T: JsonSchema>(name: &str, description: &str, read_only: bool) -> Value {
    json!({
        "name": name, "description": description,
        "inputSchema": schemars::schema_for!(T),
        "outputSchema": {"type": "object"},
        "annotations": {"readOnlyHint": read_only, "destructiveHint": !read_only},
    })
}

fn args<T: DeserializeOwned>(input: Value) -> Result<T, UserError> {
    serde_json::from_value(input).map_err(|e| UserError::new(format!("invalid arguments: {e}")))
}

fn result(output: impl serde::Serialize) -> Result<Value, UserError> {
    serde_json::to_value(output).map_err(|e| UserError::new(e.to_string()))
}
