//! The modpack pipeline: batch-installing a [`PackDocument`] into a project,
//! applying bundled overrides, and exporting installed mods as a Modrinth
//! `.mrpack` index. Generic over [`AddonSource`] (via
//! [`crate::pipeline::modlist::SourceLookup`]) and [`FileFetcher`] so every
//! layer stays mock-testable.
//!
//! Install happens in three phases: resolve (concurrent source lookups) →
//! download (bounded-parallel `fetch_many`) → record (sequential meta
//! mutation with a single save). Per-mod failures never abort the batch.

use std::collections::HashMap;
use std::path::PathBuf;

use url::Url;

use crate::error::{CoreError, Result};
use crate::meta::ProjectMeta;
use crate::model::{AddonKind, AddonSourceId, CoreKind, InstalledAddon};
use crate::pack::{PackDocument, mrpack};
use crate::pipeline::addon_install::{build_record, remove_replaced};
use crate::pipeline::modlist::SourceLookup;
use crate::pipeline::{FetchJob, FileFetcher};
use crate::project::ProjectHandle;
use crate::traits::addon_source::{AddonFileEntry, AddonProject, AddonQuery};
use crate::traits::progress::ProgressReporter;

/// Default parallelism for resolve + download phases.
pub const PACK_CONCURRENCY: usize = 8;

/// Result of installing a pack into a project.
#[derive(Debug, Default)]
pub struct PackInstallReport {
    /// Requested mods first (pack order), then dependency records.
    pub installed: Vec<InstalledAddon>,
    /// Pre-resolved direct files fetched without source involvement.
    pub direct_installed: usize,
    /// Not installed, on purpose (slug, reason).
    pub skipped: Vec<(String, String)>,
    /// Could not be installed (label, reason).
    pub failed: Vec<(String, String)>,
    /// Non-fatal notes (pin fallbacks, loader notes).
    pub warnings: Vec<String>,
}

/// Knobs for one [`install_pack`] run.
pub struct PackInstallOptions<'a> {
    pub fetcher: &'a dyn FileFetcher,
    pub lookup: &'a dyn SourceLookup,
    pub concurrency: usize,
    pub progress: &'a dyn ProgressReporter,
    /// Auto-accepting closures print the accepted dep; prompts would stall a
    /// batch import.
    pub confirm_dependency: &'a dyn Fn(&AddonProject) -> bool,
}

impl<'a> PackInstallOptions<'a> {
    pub fn new(fetcher: &'a dyn FileFetcher, lookup: &'a dyn SourceLookup) -> Self {
        Self {
            fetcher,
            lookup,
            concurrency: PACK_CONCURRENCY,
            progress: &crate::traits::progress::TracingProgress,
            confirm_dependency: &|_| true,
        }
    }
}

/// One unit of the resolve phase: where to look and what to pin.
#[derive(Clone)]
struct ResolveJob {
    label: String,
    source_id: AddonSourceId,
    slug: String,
    provider_ref: Option<String>,
    pin: Option<String>,
}

/// A successfully resolved job with its chosen file.
struct Resolved {
    label: String,
    source_id: AddonSourceId,
    addon: AddonProject,
    entry: AddonFileEntry,
    /// Slugs this entry pulled in as required dependencies.
    deps: Vec<String>,
}

/// Install every pack mod into `project` (see module docs for the phases).
pub async fn install_pack(
    project: &mut ProjectHandle,
    pack: &PackDocument,
    options: &PackInstallOptions<'_>,
) -> Result<PackInstallReport> {
    let mut report = PackInstallReport::default();

    // Compat pre-check: an unmodded core cannot load any of the mods. This
    // fails everything offline, before the fetcher is ever touched (direct
    // files still proceed — they are plain downloads).
    let core = project.meta().server.core;
    let mods_runnable = core.supports_addon(AddonKind::Mod);
    if !mods_runnable && !pack.mods.is_empty() {
        let reason = format!("{} servers cannot load mods", core.display_name());
        for pack_mod in &pack.mods {
            let label = pack_mod
                .slug
                .is_empty()
                .then(|| {
                    pack_mod
                        .provider_ref
                        .clone()
                        .unwrap_or_else(|| "unknown".into())
                })
                .unwrap_or_else(|| pack_mod.slug.clone());
            report.failed.push((label, reason.clone()));
        }
    }

    // ------------------------------------------------------------------
    // Phase 1: resolve (concurrent), expanding required deps wave by wave.
    let snapshot = Snapshot::of(project.meta());
    let mut resolved: Vec<Resolved> = Vec::new();
    let mut in_set: Vec<String> = Vec::new(); // slugs queued or resolved

    let mut queue: Vec<(ResolveJob, u32)> = if mods_runnable {
        pack.mods
            .iter()
            .filter_map(|pack_mod| {
                let label = if pack_mod.slug.is_empty() {
                    pack_mod
                        .provider_ref
                        .clone()
                        .unwrap_or_else(|| "unknown mod".into())
                } else {
                    pack_mod.slug.clone()
                };
                // already installed at the wanted version → skip silently? No:
                // report as skipped so the summary reflects the pack honestly.
                if let Some((_, existing_version)) = snapshot.find_installed(&pack_mod.slug) {
                    let up_to_date = match &pack_mod.version {
                        Some(want) => existing_version.eq_ignore_ascii_case(want),
                        None => true,
                    };
                    if up_to_date {
                        report.skipped.push((label, "already installed".into()));
                        return None;
                    }
                }
                // duplicate slug within the pack → keep first
                if in_set
                    .iter()
                    .any(|s| s.eq_ignore_ascii_case(&pack_mod.slug))
                {
                    report.skipped.push((label, "duplicate in pack".into()));
                    return None;
                }
                in_set.push(pack_mod.slug.clone());
                Some((
                    ResolveJob {
                        label,
                        source_id: pack_mod.source,
                        slug: pack_mod.slug.clone(),
                        provider_ref: pack_mod.provider_ref.clone(),
                        pin: pack_mod.version.clone(),
                    },
                    0,
                ))
            })
            .collect()
    } else {
        Vec::new()
    };

    let mut wave = 0u32;
    while !queue.is_empty() && wave <= 3 {
        let jobs = std::mem::take(&mut queue);
        let wave_results = resolve_wave(&jobs, &snapshot, options).await;
        for (job, result) in jobs.into_iter().zip(wave_results) {
            match result {
                Ok(resolved_entry) => {
                    // required deps → next wave (auto-accepted by the caller's
                    // closure; the bin logs the acceptances).
                    let mut dep_slugs = Vec::new();
                    if wave < 3 {
                        let dep_projects = dependency_projects(
                            &resolved_entry.source_id,
                            &resolved_entry.addon,
                            &resolved_entry.entry,
                            &snapshot,
                            options,
                        )
                        .await;
                        for dep in dep_projects {
                            let known = in_set.iter().any(|s| s.eq_ignore_ascii_case(&dep.slug))
                                || snapshot.find_installed(&dep.slug).is_some();
                            if known || !(options.confirm_dependency)(&dep) {
                                continue;
                            }
                            in_set.push(dep.slug.clone());
                            dep_slugs.push(dep.slug.clone());
                            queue.push((
                                ResolveJob {
                                    label: dep.slug.clone(),
                                    source_id: resolved_entry.source_id,
                                    slug: dep.slug.clone(),
                                    provider_ref: None,
                                    pin: None,
                                },
                                wave + 1,
                            ));
                        }
                    }
                    report.warnings.extend(resolved_entry.warnings.clone());
                    resolved.push(Resolved {
                        label: job.0.label,
                        source_id: resolved_entry.source_id,
                        addon: resolved_entry.addon,
                        entry: resolved_entry.entry,
                        deps: dep_slugs,
                    });
                }
                Err(reason) => report.failed.push((job.0.label, reason)),
            }
        }
        wave += 1;
    }
    if wave > 3 && !queue.is_empty() {
        report.warnings.push(
            "dependency chain deeper than 3 levels — the remaining deps were not installed"
                .to_string(),
        );
    }

    // ------------------------------------------------------------------
    // Phase 2: download (bounded parallel).
    let level_name = snapshot.level_name.clone();
    let mods_dir = project.layout().addon_dir(AddonKind::Mod, &level_name);
    std::fs::create_dir_all(&mods_dir).map_err(|e| CoreError::io(&mods_dir, e))?;
    let root = project.layout().root().to_path_buf();

    let mut jobs: Vec<FetchJob> = Vec::new();
    // job_owner[i] = Ok(resolved index) for pack mods, Err(direct-file index)
    // for pre-resolved downloads.
    let mut job_owner: Vec<std::result::Result<usize, usize>> = Vec::new();
    let mut direct_dests: Vec<PathBuf> = Vec::new();
    let mut seen_dests: HashMap<PathBuf, String> = HashMap::new();

    for (resolved_index, entry) in resolved.iter().enumerate() {
        let dest = mods_dir.join(&entry.entry.file_name);
        if let Some(first_owner) = seen_dests.get(&dest) {
            report.failed.push((
                entry.label.clone(),
                format!("duplicate destination with {first_owner}"),
            ));
            continue;
        }
        seen_dests.insert(dest.clone(), entry.label.clone());
        jobs.push(FetchJob {
            url: entry.entry.url.clone(),
            checksum: entry.entry.checksum.clone(),
            dest: dest.clone(),
        });
        job_owner.push(Ok(resolved_index));
    }
    for direct in &pack.direct_files {
        let Some(rel) = crate::pack::safe_rel_path(&direct.path) else {
            report
                .failed
                .push((direct.path.clone(), "unsafe file path".into()));
            continue;
        };
        let dest = root.join(rel);
        if let Some(first_owner) = seen_dests.get(&dest) {
            report.failed.push((
                direct.path.clone(),
                format!("duplicate destination with {first_owner}"),
            ));
            continue;
        }
        seen_dests.insert(dest.clone(), direct.path.clone());
        let checksum = direct
            .sha1
            .as_deref()
            .map(|s| crate::model::Checksum::Sha1(s.to_string()));
        let Ok(url) = Url::parse(&direct.url) else {
            report
                .failed
                .push((direct.path.clone(), format!("bad url `{}`", direct.url)));
            continue;
        };
        jobs.push(FetchJob {
            url,
            checksum,
            dest: dest.clone(),
        });
        job_owner.push(Err(direct_dests.len()));
        direct_dests.push(dest);
    }

    options
        .progress
        .message(&format!("downloading {} file(s)…", jobs.len()));
    let results = options
        .fetcher
        .fetch_many(&jobs, options.concurrency, options.progress)
        .await;
    let mut downloaded: Vec<usize> = Vec::new();
    for (job_index, result) in &results {
        match result {
            Ok(()) => {}
            Err(e) => {
                let label = match job_owner[*job_index] {
                    Ok(resolved_index) => resolved[resolved_index].label.clone(),
                    Err(direct_index) => pack
                        .direct_files
                        .get(direct_index)
                        .map(|f| f.path.clone())
                        .unwrap_or_else(|| "direct file".into()),
                };
                report.failed.push((label, e.to_string()));
            }
        }
    }
    report.direct_installed = direct_dests.iter().filter(|dest| dest.exists()).count();
    for (job_index, owner) in job_owner.iter().enumerate() {
        if results[job_index].1.is_ok() {
            if let Ok(resolved_index) = owner {
                downloaded.push(*resolved_index);
            }
        }
    }

    // ------------------------------------------------------------------
    // Phase 3: record (single mutable borrow, one save).
    for (resolved_index, entry) in resolved.into_iter().enumerate() {
        if !downloaded.contains(&resolved_index) {
            continue; // its download failed — already reported
        }
        let dir_relative = mods_dir
            .strip_prefix(&root)
            .unwrap_or(&mods_dir)
            .display()
            .to_string();
        let mut record = build_record(
            entry.source_id,
            &entry.addon,
            AddonKind::Mod,
            &entry.entry,
            &dir_relative,
            &entry.entry.file_name,
        );
        record.deps = entry.deps;
        remove_replaced(project, &record.slug, &mods_dir.join(&record.file));
        project.meta_mut().addons.installed.push(record.clone());
        report.installed.push(record);
    }
    project.save()?;

    Ok(report)
}

/// Snapshot of the immutable bits of a project's metadata — the resolve and
/// download phases read these while `project` itself stays un-borrowed.
struct Snapshot {
    mc_version: String,
    loader: crate::model::ModLoader,
    level_name: String,
    installed: Vec<(String, String)>, // (slug, version)
}

impl Snapshot {
    fn of(meta: &ProjectMeta) -> Self {
        Self {
            mc_version: meta.server.mc_version.clone(),
            loader: meta.server.core.loader(),
            level_name: meta.runtime.level_name.clone(),
            installed: meta
                .addons
                .installed
                .iter()
                .map(|a| (a.slug.clone(), a.version.clone()))
                .collect(),
        }
    }

    fn find_installed(&self, slug: &str) -> Option<&(String, String)> {
        self.installed
            .iter()
            .find(|(s, _)| s.eq_ignore_ascii_case(slug))
    }
}

/// A resolve outcome with the non-fatal notes produced along the way.
struct WaveResolved {
    source_id: AddonSourceId,
    addon: AddonProject,
    entry: AddonFileEntry,
    warnings: Vec<String>,
}

/// Resolve + pick one file per job, concurrently. Per-job errors (and pin
/// fallback notes) are carried back; nothing aborts the wave.
async fn resolve_wave(
    jobs: &[(ResolveJob, u32)],
    snapshot: &Snapshot,
    options: &PackInstallOptions<'_>,
) -> Vec<std::result::Result<WaveResolved, String>> {
    use futures_util::StreamExt;

    futures_util::stream::iter(
        jobs.iter()
            .cloned()
            .enumerate()
            .map(
                |(_index, (job, _depth))| async move { resolve_one(&job, snapshot, options).await },
            ),
    )
    .buffer_unordered(options.concurrency.max(1))
    .collect::<Vec<_>>()
    .await
}

async fn resolve_one(
    job: &ResolveJob,
    snapshot: &Snapshot,
    options: &PackInstallOptions<'_>,
) -> std::result::Result<WaveResolved, String> {
    let source = options
        .lookup
        .lookup(job.source_id)
        .map_err(|e| e.to_string())?;
    let addon = if job.slug.is_empty() {
        let provider_ref = job
            .provider_ref
            .as_deref()
            .unwrap_or_else(|| job.label.as_str());
        // CurseForge refs are "projectID:fileID" — the project id is enough.
        let project_id = provider_ref.split(':').next().unwrap_or(provider_ref);
        source
            .resolve_id(project_id)
            .await
            .map_err(|e| e.to_string())?
    } else {
        source.resolve(&job.slug).await.map_err(|e| e.to_string())?
    };

    let query = AddonQuery {
        mc_version: snapshot.mc_version.clone(),
        loader: snapshot.loader,
        kind: AddonKind::Mod,
    };
    let mut warnings = Vec::new();
    let entries = source
        .files(&addon, &query)
        .await
        .map_err(|e| e.to_string())?;
    if entries.is_empty() {
        return Err(format!(
            "no mod builds of `{}` for MC {} (loader {})",
            addon.slug,
            query.mc_version,
            query.loader.loader_debug()
        ));
    }
    let entry = match &job.pin {
        Some(want) => match entries
            .iter()
            .find(|e| e.version.eq_ignore_ascii_case(want))
        {
            Some(entry) => entry.clone(),
            None => {
                // modlist semantics: a pin missing for this MC version falls
                // back to the latest compatible build, loudly.
                let entry = pick_latest(&entries);
                warnings.push(format!(
                    "`{}`: pinned version {want} not available — using {}",
                    addon.slug, entry.version
                ));
                entry.clone()
            }
        },
        None => pick_latest(&entries).clone(),
    };

    Ok(WaveResolved {
        source_id: job.source_id,
        addon,
        entry,
        warnings,
    })
}

fn pick_latest(entries: &[AddonFileEntry]) -> &AddonFileEntry {
    entries
        .iter()
        .find(|e| e.channel != Some(crate::model::BuildChannel::Experimental))
        .or_else(|| entries.first())
        .expect("caller checked entries non-empty")
}

/// Required dependencies of one resolved entry (empty for sources that do
/// not expose dependency relations — CurseForge).
async fn dependency_projects(
    source_id: &AddonSourceId,
    addon: &AddonProject,
    entry: &AddonFileEntry,
    snapshot: &Snapshot,
    options: &PackInstallOptions<'_>,
) -> Vec<AddonProject> {
    let Ok(source) = options.lookup.lookup(*source_id) else {
        return Vec::new();
    };
    let query = AddonQuery {
        mc_version: snapshot.mc_version.clone(),
        loader: snapshot.loader,
        kind: AddonKind::Mod,
    };
    match source.required_dependencies(addon, entry, &query).await {
        Ok(deps) => deps,
        Err(e) => {
            options.progress.message(&format!(
                "dependency lookup for `{}` failed: {e}",
                addon.slug
            ));
            Vec::new()
        }
    }
}

// ------------------------------------------------------------------------------------------------
// overrides

/// Result of applying a pack's bundled overrides.
#[derive(Debug, Default)]
pub struct OverrideReport {
    pub copied: Vec<String>,
    /// Deliberately not written (eula.txt, cubecli state).
    pub skipped: Vec<String>,
    /// `server.properties` was among the copies and was re-synced afterwards.
    pub server_properties_applied: bool,
}

/// Copy pack overrides into the project. Managed files win: `eula.txt` and
/// everything under `.cubecli/` is skipped, and a pack-provided
/// `server.properties` is immediately followed by
/// [`crate::managed_files::sync_server_properties`] so the managed keys
/// (`server-port`, `rcon.port`, …) keep cubecli's values.
pub fn apply_overrides(
    layout: &crate::paths::ProjectLayout,
    meta: &ProjectMeta,
    overrides: &[(String, Vec<u8>)],
) -> Result<OverrideReport> {
    let mut report = OverrideReport::default();
    let root = layout.root();
    for (relative, bytes) in overrides {
        if relative == "eula.txt" || relative.starts_with(".cubecli") {
            report.skipped.push(relative.clone());
            continue;
        }
        let Some(rel) = crate::pack::safe_rel_path(relative) else {
            return Err(CoreError::invalid_config(
                "pack",
                format!("override path `{relative}` escapes the project root — refusing"),
            ));
        };
        let dest = root.join(&rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| CoreError::io(parent, e))?;
        }
        std::fs::write(&dest, bytes).map_err(|e| CoreError::io(&dest, e))?;
        report.copied.push(relative.clone());
        if relative == "server.properties" {
            crate::managed_files::sync_server_properties(meta, layout)?;
            report.server_properties_applied = true;
        }
    }
    Ok(report)
}

// ------------------------------------------------------------------------------------------------
// mrpack export

/// Result of building a Modrinth `.mrpack` index from a project.
#[derive(Debug, Default)]
pub struct MrpackExport {
    pub json: String,
    pub included: usize,
    /// Mods left out of the index (label, reason).
    pub skipped: Vec<(String, String)>,
    pub warnings: Vec<String>,
}

/// Build a `modrinth.index.json` for the project's installed mods. Requires
/// a modded core; CurseForge-sourced mods are skipped (their CDN requires
/// the `x-api-key` header, which third-party `.mrpack` consumers don't send).
pub async fn export_mrpack(
    meta: &ProjectMeta,
    lookup: &dyn SourceLookup,
    progress: &dyn ProgressReporter,
) -> Result<MrpackExport> {
    if !matches!(
        meta.server.core,
        CoreKind::Fabric | CoreKind::Forge | CoreKind::NeoForge
    ) {
        return Err(CoreError::invalid_config(
            "pack",
            format!(
                ".mrpack export needs a modded core (fabric/neoforge/forge) — {} projects should use the own format",
                meta.server.core.slug()
            ),
        ));
    }

    let mut export = MrpackExport::default();
    let mut dependencies = vec![("minecraft".to_string(), meta.server.mc_version.clone())];
    let loader_key = match meta.server.core {
        CoreKind::Fabric => "fabric-loader",
        CoreKind::NeoForge => "neoforge",
        CoreKind::Forge => "forge",
        _ => unreachable!("checked above"),
    };
    if !meta.server.core_build.is_empty() && meta.server.core_build != "latest" {
        dependencies.push((loader_key.to_string(), meta.server.core_build.clone()));
    } else {
        export.warnings.push(format!(
            "loader version unknown (build resolves at provision time) — `{loader_key}` omitted from dependencies"
        ));
    }

    let mut files = Vec::new();
    for record in meta
        .addons
        .installed
        .iter()
        .filter(|a| a.kind == AddonKind::Mod)
    {
        let label = record.slug.clone();
        if record.source_id == AddonSourceId::CurseForge {
            export.skipped.push((
                label,
                "CurseForge CDN downloads need an API key — not portable in .mrpack (use the own format)"
                    .into(),
            ));
            continue;
        }
        let Ok(source) = lookup.lookup(record.source_id) else {
            export.skipped.push((label, "source unavailable".into()));
            continue;
        };
        let addon = AddonProject {
            slug: record.slug.clone(),
            provider_id: record.provider_id.clone(),
            title: record.slug.clone(),
            description: String::new(),
        };
        let query = AddonQuery {
            mc_version: meta.server.mc_version.clone(),
            loader: meta.server.core.loader(),
            kind: AddonKind::Mod,
        };
        progress.message(&format!("resolving `{}`…", record.slug));
        let entries = match source.files(&addon, &query).await {
            Ok(entries) => entries,
            Err(e) => {
                export.skipped.push((label, e.to_string()));
                continue;
            }
        };
        let entry = entries
            .iter()
            .find(|e| e.version.eq_ignore_ascii_case(&record.version))
            .or_else(|| entries.first());
        let Some(entry) = entry else {
            export
                .skipped
                .push((label, "no builds for this MC version".into()));
            continue;
        };
        if entry.version != record.version {
            export.warnings.push(format!(
                "`{}`: pinned {} not resolvable — exporting latest {}",
                record.slug, record.version, entry.version
            ));
        }
        files.push(mrpack::MrpackFileEntry {
            path: format!("{}/{}", record.dir, record.file),
            url: entry.url.to_string(),
            sha1: entry.checksum.as_ref().map(|c| match c {
                crate::model::Checksum::Sha1(h)
                | crate::model::Checksum::Sha256(h)
                | crate::model::Checksum::Md5(h) => h.clone(),
            }),
        });
    }

    export.included = files.len();
    export.json = mrpack::build_index(&meta.project.slug, &dependencies, &files);
    Ok(export)
}
