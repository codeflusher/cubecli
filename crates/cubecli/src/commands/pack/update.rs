use std::path::PathBuf;

use crate::commands::project::{backend, discover};
use crate::context::AppContext;
use crate::exit::UserError;
use crate::output::ConsoleProgress;
use cubecli_core::pack::update::{Plan, Stage};
use cubecli_core::pipeline::provision::{self, ProvisionOptions};
use cubecli_core::traits::runtime::RuntimeStatus;
use cubecli_core::tuning::storage;

pub async fn run(
    ctx: &AppContext,
    pack: PathBuf,
    previous: Option<PathBuf>,
    dry_run: bool,
) -> Result<(), UserError> {
    let mut project = discover()?;
    let (bundle, _) = super::acquire_pack(ctx, &pack).await?;
    let previous = previous.as_deref().map(super::load_bundle).transpose()?;
    let mut lock = if dry_run {
        None
    } else {
        Some(storage::open_lock(project.layout())?)
    };
    let _guard = lock
        .as_mut()
        .map(|l| l.try_write().map_err(storage::lock_error))
        .transpose()?;
    project.reload()?;
    let plan = Plan::build(&project, &bundle, previous.as_ref())?;
    println!(
        "{} {} ({} {})",
        bundle.doc.name,
        bundle.doc.version_id,
        bundle.doc.core.slug(),
        bundle.doc.mc_version
    );
    for warning in &bundle.warnings {
        println!("  • {warning}");
    }
    if let Some(loader) = &plan.loader {
        println!("loader: {} → {loader}", project.meta().server.core_build);
    }
    for (action, paths) in [
        ("add", &plan.add),
        ("replace", &plan.replace),
        ("remove", &plan.remove),
    ] {
        for path in paths {
            println!("  {action} {path}");
        }
    }
    if dry_run {
        println!("dry run — nothing written");
        return Ok(());
    }
    if !matches!(
        backend(ctx, &project).status(&project).await?,
        RuntimeStatus::Stopped { .. }
    ) {
        return Err(UserError::new(
            "stop the server before updating the modpack",
        ));
    }
    let mut stage = Stage::new(&project, &plan)?;
    let progress = ConsoleProgress::new();
    if let Some(build) = &plan.loader {
        let mut meta = project.meta().clone();
        if meta.server.launch.is_some() {
            let provider = ctx.cores.get(meta.server.core)?;
            let install = provider
                .install_plan(&meta.server.mc_version, build)
                .await?;
            let options = ProvisionOptions {
                progress: &progress,
                ..ProvisionOptions::new(
                    ctx.fetcher.as_ref(),
                    &ctx.java,
                    ctx.java_installer.as_ref(),
                )
            };
            let report = provision::provision(&stage.layout, &install, &options).await?;
            meta.server.launch = Some(report.launch);
            meta.server.java_version = report.java.feature;
            stage.include_core(&project, &plan)?;
        }
        meta.server.core_build.clone_from(build);
        meta.save(stage.layout.meta_file())?;
    }
    stage
        .prepare(&project, &bundle, ctx.fetcher.as_ref(), &progress)
        .await?;
    stage.commit(&project, &plan, &bundle)?;
    println!("modpack updated");
    Ok(())
}
