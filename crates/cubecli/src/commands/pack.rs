//! `cubecli project export-modpack` / `import-modpack` — the pack surface
//! shared plumbing used by `create --from-pack` as well.

pub mod update;

use std::path::{Path, PathBuf};

use cubecli_core::ProjectHandle;
use cubecli_core::model::{AddonKind, AddonSourceId};
use cubecli_core::pack::PackBundle;
use cubecli_core::pipeline::pack as core_pack;
use cubecli_core::pipeline::pack::{OverrideReport, PackInstallReport};

use crate::commands::project::RegistryLookup;
use crate::commands::tools::{ReportChannel, require_curseforge_key};
use crate::context::AppContext;
use crate::exit::UserError;
use crate::output::ConsoleProgress;

/// Load a pack file (own JSON, CurseForge zip, .mrpack) with a friendly
/// missing-file error.
pub(crate) fn load_bundle(path: &Path) -> Result<PackBundle, UserError> {
    if !path.exists() {
        return Err(
            UserError::new(format!("pack file {} does not exist", path.display()))
                .with_hint("supported: .cubepack.json, CurseForge modpack zip, Modrinth .mrpack"),
        );
    }
    PackBundle::load(path).map_err(UserError::from)
}

/// Acquire a pack from a local file or a modrinth.com modpack page URL.
/// URL downloads go through the retrying downloader into a temp file that is
/// removed once the (in-memory) bundle is built. Returns the bundle plus a
/// human label for reporting.
pub(crate) async fn acquire_pack(
    ctx: &AppContext,
    input: &Path,
) -> Result<(PackBundle, String), UserError> {
    let input_str = input.to_string_lossy();
    if !input_str.starts_with("http://") && !input_str.starts_with("https://") {
        let bundle = load_bundle(input)?;
        let label = input.display().to_string();
        return Ok((bundle, label));
    }

    let (slug, version) =
        cubecli_providers::modrinth::parse_pack_page_url(&input_str).ok_or_else(|| {
            UserError::new(format!("`{input_str}` is not a modrinth.com modpack URL")).with_hint(
                "expected https://modrinth.com/modpack/<slug> (optionally /version/<id> to pin a build)",
            )
        })?;
    let client = ctx.cores.client.clone();
    let entry = cubecli_providers::modrinth::resolve_pack_download(
        &client,
        cubecli_providers::modrinth::API,
        &slug,
        version.as_deref(),
    )
    .await
    .map_err(UserError::from)?;
    println!(
        "downloading modpack `{slug}` v{} from modrinth…",
        entry.version
    );
    let dest = std::env::temp_dir().join(format!("cubecli-pack-{slug}-{}", std::process::id()));
    let progress = ConsoleProgress::new();
    cubecli_providers::download::download_to(
        &client,
        &entry.url,
        &dest,
        entry.checksum.as_ref(),
        &progress,
    )
    .await
    .map_err(UserError::from)?;
    let bundle = match PackBundle::load(&dest) {
        Ok(bundle) => bundle,
        Err(e) => {
            let _ = std::fs::remove_file(&dest);
            return Err(UserError::from(e));
        }
    };
    let _ = std::fs::remove_file(&dest); // the bundle is fully in memory
    let label = format!("modrinth `{slug}` v{} ({})", entry.version, entry.file_name);
    Ok((bundle, label))
}

/// CurseForge-sourced entries need the API key before any network call.
pub(crate) fn guard_pack_sources(ctx: &AppContext, bundle: &PackBundle) -> Result<(), UserError> {
    if bundle
        .doc
        .mods
        .iter()
        .any(|m| m.source == AddonSourceId::CurseForge)
    {
        require_curseforge_key(ctx, AddonSourceId::CurseForge)?;
    }
    Ok(())
}

/// Install the pack's mods and apply its overrides. Silent — callers frame
/// the reports.
pub(crate) async fn install_bundle(
    ctx: &AppContext,
    project: &mut ProjectHandle,
    bundle: &PackBundle,
) -> Result<(PackInstallReport, OverrideReport), UserError> {
    let lookup = RegistryLookup(ctx);
    let progress = ConsoleProgress::new();
    let options = core_pack::PackInstallOptions {
        fetcher: ctx.fetcher.as_ref(),
        lookup: &lookup,
        concurrency: core_pack::PACK_CONCURRENCY,
        progress: &progress,
        confirm_dependency: &|dep| {
            println!("  • auto-accepted dependency `{}`", dep.slug);
            true
        },
    };
    let install = core_pack::install_pack(project, &bundle.doc, &options)
        .await
        .map_err(UserError::from)?;
    let overrides = core_pack::apply_overrides(project.layout(), project.meta(), &bundle.overrides)
        .map_err(UserError::from)?;
    if install.failed.is_empty() {
        cubecli_core::pack::update::record(project.layout(), bundle)?;
    }
    Ok((install, overrides))
}

/// Print an install + overrides report (shared by both import flows).
pub(crate) fn print_pack_report(
    install: &PackInstallReport,
    overrides: &OverrideReport,
    channel: &ReportChannel,
) {
    for record in &install.installed {
        println!(
            "installed {} `{}` {} → {}/{}",
            record.kind.slug(),
            record.slug,
            record.version,
            record.dir,
            record.file
        );
    }
    for (slug, reason) in &install.skipped {
        channel.line(&format!("  • skipped `{slug}` ({reason})"));
    }
    for warning in &install.warnings {
        channel.line(&format!("  • {warning}"));
    }
    if !overrides.skipped.is_empty() {
        channel.line(&format!(
            "  • overrides skipped (managed by cubecli): {}",
            overrides.skipped.join(", ")
        ));
    }
    if !overrides.copied.is_empty() {
        channel.line(&format!(
            "  • {} override file(s) copied from the pack{}",
            overrides.copied.len(),
            if overrides.server_properties_applied {
                " (server.properties re-synced — cubecli keys win)"
            } else {
                ""
            }
        ));
    }
    if !install.failed.is_empty() {
        channel.line(&format!("  • failed ({}):", install.failed.len()));
        for (label, reason) in &install.failed {
            channel.line(&format!("  •   `{label}` — {reason}"));
        }
    }
}

fn parse_pack_format(value: Option<&str>) -> Result<PackFormatChoice, UserError> {
    match value {
        None => Ok(PackFormatChoice::Own),
        Some(name) => match name.to_ascii_lowercase().as_str() {
            "own" | "cubepack" | "json" => Ok(PackFormatChoice::Own),
            "mrpack" | "mrpack-zip" | "modrinth" => Ok(PackFormatChoice::Mrpack),
            other => Err(UserError::new(format!("unknown pack format `{other}`"))
                .with_hint("one of: own (cubecli JSON), mrpack (Modrinth .mrpack)")),
        },
    }
}

enum PackFormatChoice {
    Own,
    Mrpack,
}

/// `cubecli project export-modpack` — installed mods as a pack file.
pub async fn export_modpack(
    ctx: &AppContext,
    output: Option<PathBuf>,
    format: Option<String>,
) -> Result<(), UserError> {
    let handle = crate::commands::project::discover()?;
    let meta = handle.meta();
    let slug = &meta.project.slug;

    match parse_pack_format(format.as_deref())? {
        PackFormatChoice::Own => {
            let mut doc = cubecli_core::pack::PackDocument {
                name: slug.to_string(),
                core: meta.server.core,
                mc_version: meta.server.mc_version.clone(),
                ..cubecli_core::pack::PackDocument::default()
            };
            let mods = meta
                .addons
                .installed
                .iter()
                .filter(|a| a.kind == AddonKind::Mod)
                .map(|a| cubecli_core::pack::PackMod {
                    source: a.source_id,
                    slug: a.slug.clone(),
                    version: if a.version.is_empty() {
                        None
                    } else {
                        Some(a.version.clone())
                    },
                    provider_ref: None,
                })
                .collect::<Vec<_>>();
            if mods.is_empty() {
                println!("note: no mods installed — exporting the skeleton anyway");
            }
            doc.mods = mods;
            let default = format!("{slug}.cubepack.json");
            let path = output.unwrap_or_else(|| PathBuf::from(default));
            std::fs::write(&path, doc.to_json().map_err(UserError::from)?)
                .map_err(|e| UserError::from(cubecli_core::CoreError::io(&path, e)))?;
            println!("wrote {} ({} mods)", path.display(), doc.mods.len());
            println!(
                "re-create it anywhere with `cubecli create --from-pack {}`",
                path.display()
            );
            Ok(())
        }
        PackFormatChoice::Mrpack => {
            let lookup = RegistryLookup(ctx);
            let progress = ConsoleProgress::new();
            let export = core_pack::export_mrpack(meta, &lookup, &progress)
                .await
                .map_err(UserError::from)?;
            let default = format!("{slug}.mrpack");
            let path = output.unwrap_or_else(|| PathBuf::from(default));
            cubecli_core::pack::write_mrpack_zip(&path, &export.json).map_err(UserError::from)?;
            println!("wrote {} ({} mods)", path.display(), export.included);
            for (slug, reason) in &export.skipped {
                println!("  • skipped `{slug}` — {reason}");
            }
            for warning in &export.warnings {
                println!("  • {warning}");
            }
            Ok(())
        }
    }
}

/// `cubecli project import-modpack` — a pack's mods + overrides into the
/// current project (the pack's core/MC version is noted, not applied).
pub async fn import_modpack(
    ctx: &AppContext,
    pack_path: PathBuf,
    dry_run: bool,
) -> Result<(), UserError> {
    let mut handle = crate::commands::project::discover()?;
    let (bundle, source_label) = acquire_pack(ctx, &pack_path).await?;
    guard_pack_sources(ctx, &bundle)?;
    let doc = &bundle.doc;

    let format_label = match bundle.format {
        cubecli_core::pack::PackFormat::Own => "cubecli pack",
        cubecli_core::pack::PackFormat::CurseForge => "CurseForge modpack",
        cubecli_core::pack::PackFormat::Mrpack => "Modrinth .mrpack",
    };
    println!(
        "pack `{}` ({format_label} from {source_label}) targets {} {}",
        if doc.name.is_empty() { "?" } else { &doc.name },
        doc.core.slug(),
        doc.mc_version
    );
    println!(
        "this project keeps {} {} — only mods and overrides are imported",
        handle.meta().server.core.slug(),
        handle.meta().server.mc_version
    );

    if dry_run {
        println!("would install {} mod(s):", doc.mods.len());
        for pack_mod in &doc.mods {
            if pack_mod.slug.is_empty() {
                println!(
                    "  • curseforge project {} (slug resolved at install)",
                    pack_mod.provider_ref.as_deref().unwrap_or("?")
                );
            } else {
                match &pack_mod.version {
                    Some(version) => println!("  • mod:{}@{version}", pack_mod.slug),
                    None => println!("  • mod:{}", pack_mod.slug),
                }
            }
        }
        println!("would fetch {} direct file(s):", doc.direct_files.len());
        for file in &doc.direct_files {
            println!("  • {}", file.path);
        }
        println!(
            "would apply {} override file(s) (managed files win){}",
            bundle.overrides.len(),
            if bundle.overrides.is_empty() {
                String::new()
            } else {
                format!(
                    ": {}",
                    bundle
                        .overrides
                        .iter()
                        .take(5)
                        .map(|(p, _)| p.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }
        );
        for warning in &bundle.warnings {
            println!("  • {warning}");
        }
        println!("dry run — nothing written");
        return Ok(());
    }

    for warning in &bundle.warnings {
        println!("  • {warning}");
    }
    let (install, overrides) = install_bundle(ctx, &mut handle, &bundle).await?;
    print_pack_report(&install, &overrides, &ReportChannel::Stdout);
    println!(
        "imported {} of {} mods (+{} direct files, {} overrides copied)",
        install.installed.len(),
        doc.mods.len(),
        install.direct_installed,
        overrides.copied.len()
    );

    if install.installed.is_empty() && install.direct_installed == 0 && !install.failed.is_empty() {
        let (label, reason) = &install.failed[0];
        return Err(UserError::new(format!(
            "no mods could be imported — `{label}`: {reason}"
        )));
    }
    Ok(())
}
