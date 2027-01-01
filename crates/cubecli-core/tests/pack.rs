//! Modpack pipeline tests (install_pack / apply_overrides / export_mrpack)
//! against in-memory mock sources and a mock fetcher — no network.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use url::Url;

use cubecli_core::error::CoreError;
use cubecli_core::meta::ProjectMeta;
use cubecli_core::model::{AddonKind, AddonSourceId, BuildChannel, CoreKind, InstalledAddon};
use cubecli_core::pack::{PackBundle, PackDirectFile, PackDocument, PackFormat, PackMod, update};
use cubecli_core::paths::ProjectLayout;
use cubecli_core::pipeline::FileFetcher;
use cubecli_core::pipeline::modlist::SourceLookup;
use cubecli_core::pipeline::pack::{
    PackInstallOptions, apply_overrides, export_mrpack, install_pack,
};
use cubecli_core::project::ProjectHandle;
use cubecli_core::traits::addon_source::{
    AddonFileEntry, AddonProject, AddonQuery, AddonSearchHit, AddonSource, DownloadedAddon,
    IdentifiedFile, ServerSide,
};
use cubecli_core::traits::progress::{NoopProgress, ProgressReporter};

// ------------------------------------------------------------------------------------------------
// mocks

struct MockSource {
    id: AddonSourceId,
    /// Slugs that fail to resolve (any lookup) with this reason.
    missing: Vec<String>,
    /// provider ids → projects (resolve_id fast path).
    resolve_ids: HashMap<String, (String, String)>, // id → (slug, title)
    /// slug → versions offered by files().
    versions: HashMap<String, Vec<String>>,
    /// slug → required dependency slugs.
    deps: HashMap<String, Vec<String>>,
    /// The source reports server-side support (export tests).
    #[allow(dead_code)]
    server_side: HashMap<String, ServerSide>,
}

impl MockSource {
    fn new(id: AddonSourceId) -> Self {
        Self {
            id,
            missing: Vec::new(),
            resolve_ids: HashMap::new(),
            versions: HashMap::new(),
            deps: HashMap::new(),
            server_side: HashMap::new(),
        }
    }

    fn with_versions(mut self, slug: &str, versions: &[&str]) -> Self {
        self.versions.insert(
            slug.into(),
            versions.iter().map(|v| v.to_string()).collect(),
        );
        self
    }

    fn with_deps(mut self, slug: &str, deps: &[&str]) -> Self {
        self.deps
            .insert(slug.into(), deps.iter().map(|d| d.to_string()).collect());
        self
    }

    fn with_resolve_id(mut self, id: &str, slug: &str, title: &str) -> Self {
        self.resolve_ids
            .insert(id.into(), (slug.into(), title.into()));
        self
    }

    fn with_missing(mut self, slug: &str) -> Self {
        self.missing.push(slug.into());
        self
    }

    fn entry_for(&self, project: &AddonProject, wanted: Option<&str>) -> AddonFileEntry {
        let versions = self
            .versions
            .get(&project.slug)
            .cloned()
            .unwrap_or_else(|| vec!["1.2.3".into()]);
        let version = match wanted {
            Some(want) => versions
                .iter()
                .find(|v| v.eq_ignore_ascii_case(want))
                .cloned()
                .unwrap_or_else(|| versions.last().cloned().unwrap_or_default()),
            None => versions
                .iter()
                .find(|v| v.as_str() != "9.9.9-beta")
                .cloned()
                .unwrap_or_else(|| versions[0].clone()),
        };
        AddonFileEntry {
            file_name: format!("{}-{version}.jar", project.slug),
            version,
            url: Url::parse("http://mock/mod.jar").unwrap(),
            checksum: None,
            released_at: None,
            channel: Some(BuildChannel::Stable),
            provider_ref: String::new(),
        }
    }
}

#[async_trait]
impl AddonSource for MockSource {
    fn id(&self) -> AddonSourceId {
        self.id
    }

    async fn resolve(&self, slug: &str) -> cubecli_core::Result<AddonProject> {
        if self.missing.iter().any(|m| m.eq_ignore_ascii_case(slug)) {
            return Err(CoreError::not_found("mock", format!("slug `{slug}`")));
        }
        Ok(AddonProject {
            slug: slug.into(),
            provider_id: format!("id-{slug}"),
            title: slug.into(),
            description: String::new(),
        })
    }

    async fn resolve_id(&self, provider_id: &str) -> cubecli_core::Result<AddonProject> {
        if let Some((slug, title)) = self.resolve_ids.get(provider_id) {
            return Ok(AddonProject {
                slug: slug.clone(),
                provider_id: provider_id.into(),
                title: title.clone(),
                description: String::new(),
            });
        }
        Err(CoreError::not_found(
            "mock",
            format!("project id `{provider_id}`"),
        ))
    }

    async fn search(
        &self,
        query: &str,
        _kind: AddonKind,
    ) -> cubecli_core::Result<Vec<AddonSearchHit>> {
        Ok(vec![AddonSearchHit {
            slug: query.into(),
            title: query.into(),
            description: String::new(),
            author: String::new(),
            downloads: 1,
        }])
    }

    async fn files(
        &self,
        project: &AddonProject,
        _query: &AddonQuery,
    ) -> cubecli_core::Result<Vec<AddonFileEntry>> {
        Ok(self.versions.get(&project.slug).map_or_else(
            || vec![self.entry_for(project, None)],
            |versions| {
                versions
                    .iter()
                    .map(|version| AddonFileEntry {
                        version: version.clone(),
                        file_name: format!("{}-{version}.jar", project.slug),
                        url: Url::parse("http://mock/mod.jar").unwrap(),
                        checksum: None,
                        released_at: None,
                        channel: Some(BuildChannel::Stable),
                        provider_ref: String::new(),
                    })
                    .collect()
            },
        ))
    }

    async fn latest(
        &self,
        project: &AddonProject,
        query: &AddonQuery,
    ) -> cubecli_core::Result<Option<AddonFileEntry>> {
        Ok(self.files(project, query).await?.into_iter().next())
    }

    async fn download(
        &self,
        file: &AddonFileEntry,
        dest_dir: &Path,
    ) -> cubecli_core::Result<DownloadedAddon> {
        let path = dest_dir.join(&file.file_name);
        std::fs::write(&path, b"mod bytes").unwrap();
        Ok(DownloadedAddon {
            path,
            file_name: file.file_name.clone(),
        })
    }

    async fn required_dependencies(
        &self,
        project: &AddonProject,
        _file: &AddonFileEntry,
        _query: &AddonQuery,
    ) -> cubecli_core::Result<Vec<AddonProject>> {
        Ok(self
            .deps
            .get(&project.slug)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|slug| AddonProject {
                slug,
                provider_id: String::new(),
                title: String::new(),
                description: String::new(),
            })
            .collect())
    }

    async fn identify_file(&self, _path: &Path) -> cubecli_core::Result<Option<IdentifiedFile>> {
        Ok(None)
    }

    async fn server_side(
        &self,
        project: &AddonProject,
    ) -> cubecli_core::Result<Option<ServerSide>> {
        Ok(self.server_side.get(&project.slug).copied())
    }
}

struct MockLookup {
    sources: HashMap<AddonSourceId, Arc<dyn AddonSource>>,
}

impl SourceLookup for MockLookup {
    fn lookup(&self, id: AddonSourceId) -> cubecli_core::Result<Arc<dyn AddonSource>> {
        self.sources
            .get(&id)
            .cloned()
            .ok_or_else(|| CoreError::not_found("mock", format!("source {id}")))
    }
}

/// Fetch mock: writes fixed bytes, optionally failing for a given file name
/// prefix (per-mod download failure isolation).
struct MockFetcher {
    fail_prefix: Option<String>,
}

#[async_trait]
impl FileFetcher for MockFetcher {
    async fn fetch(
        &self,
        _url: &Url,
        _checksum: Option<&cubecli_core::model::Checksum>,
        dest: &Path,
        _progress: &dyn ProgressReporter,
    ) -> cubecli_core::Result<()> {
        if let Some(prefix) = &self.fail_prefix {
            if dest
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(prefix))
            {
                return Err(CoreError::external("mock", "download boom"));
            }
        }
        std::fs::write(dest, b"jar bytes").map_err(|e| CoreError::io(dest, e))?;
        Ok(())
    }
}

struct CountingFetcher {
    calls: std::sync::atomic::AtomicUsize,
}

#[async_trait]
impl FileFetcher for CountingFetcher {
    async fn fetch(
        &self,
        _url: &Url,
        _checksum: Option<&cubecli_core::model::Checksum>,
        dest: &Path,
        _progress: &dyn ProgressReporter,
    ) -> cubecli_core::Result<()> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        std::fs::write(dest, b"jar bytes").map_err(|e| CoreError::io(dest, e))?;
        Ok(())
    }
}

// ------------------------------------------------------------------------------------------------
// helpers

fn fabric_project() -> (tempfile::TempDir, ProjectHandle) {
    let tmp = tempfile::tempdir().unwrap();
    let layout = ProjectLayout::new(tmp.path());
    let mut meta = ProjectMeta::default();
    meta.server.core = CoreKind::Fabric;
    meta.server.mc_version = "1.21.8".into();
    meta.save(layout.meta_file()).unwrap();
    let handle = ProjectHandle::open(layout).unwrap();
    (tmp, handle)
}

fn pack_with_mods(mods: Vec<PackMod>) -> PackDocument {
    PackDocument {
        format_version: 1,
        name: "test-pack".into(),
        core: CoreKind::Fabric,
        mc_version: "1.21.8".into(),
        mods,
        direct_files: Vec::new(),
        ..PackDocument::default()
    }
}

fn pack_mod(slug: &str) -> PackMod {
    PackMod {
        source: AddonSourceId::Modrinth,
        slug: slug.into(),
        version: None,
        provider_ref: None,
    }
}

fn lookup_with(modrinth: MockSource, curseforge: MockSource) -> MockLookup {
    let mut map: HashMap<AddonSourceId, Arc<dyn AddonSource>> = HashMap::new();
    map.insert(AddonSourceId::Modrinth, Arc::new(modrinth));
    map.insert(AddonSourceId::CurseForge, Arc::new(curseforge));
    MockLookup { sources: map }
}

fn options<'a>(fetcher: &'a dyn FileFetcher, lookup: &'a MockLookup) -> PackInstallOptions<'a> {
    PackInstallOptions {
        fetcher,
        lookup,
        concurrency: 4,
        progress: &NoopProgress,
        confirm_dependency: &|_| true,
    }
}

fn auto_accept(_dep: &AddonProject) -> bool {
    true
}

// ------------------------------------------------------------------------------------------------
// install_pack

#[tokio::test]
async fn update_modpack_stages_renamed_dependencies_before_removing_old_ones() {
    let (_tmp, project) = fabric_project();
    let mods = project.layout().mods_dir();
    std::fs::create_dir(&mods).unwrap();
    std::fs::write(mods.join("old.jar"), b"hello").unwrap();
    let mut old = PackBundle {
        format: PackFormat::Mrpack,
        doc: pack_with_mods(vec![]),
        overrides: vec![],
        warnings: vec![],
    };
    old.doc.direct_files.push(PackDirectFile {
        path: "mods/old.jar".into(),
        url: "https://cdn.modrinth.com/data/abc/versions/v1/old.jar".into(),
        sha1: Some("aaf4c61ddcc5e8a2dabede0f3b482cd9aea9434d".into()),
    });
    update::record(project.layout(), &old).unwrap();
    let mut next = old.clone();
    next.doc.direct_files[0].path = "mods/new.jar".into();
    next.doc.direct_files[0].url = "https://cdn.modrinth.com/data/abc/versions/v2/new.jar".into();
    let plan = update::Plan::build(&project, &next, None).unwrap();
    let stage = update::Stage::new(&project, &plan).unwrap();
    let fetcher = MockFetcher {
        fail_prefix: Some("new".into()),
    };
    assert!(
        stage
            .prepare(&project, &next, &fetcher, &NoopProgress)
            .await
            .is_err()
    );
    assert!(mods.join("old.jar").exists());
    assert!(!mods.join("new.jar").exists());
    let fetcher = MockFetcher { fail_prefix: None };
    stage
        .prepare(&project, &next, &fetcher, &NoopProgress)
        .await
        .unwrap();
    stage.commit(&project, &plan, &next).unwrap();
    assert!(!mods.join("old.jar").exists());
    assert!(mods.join("new.jar").exists());
    assert!(
        update::Plan::build(&project, &next, None)
            .unwrap()
            .replace
            .is_empty()
    );
}

#[tokio::test]
async fn install_pack_resolves_downloads_and_records() {
    let (_tmp, mut project) = fabric_project();
    let modrinth = MockSource::new(AddonSourceId::Modrinth)
        .with_versions("sodium", &["0.6.5"])
        .with_versions("lithium", &["0.14.0"]);
    let lookup = lookup_with(modrinth, MockSource::new(AddonSourceId::CurseForge));
    let fetcher = MockFetcher { fail_prefix: None };
    let pack = pack_with_mods(vec![pack_mod("sodium"), pack_mod("lithium")]);

    let report = install_pack(&mut project, &pack, &options(&fetcher, &lookup))
        .await
        .unwrap();

    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert_eq!(report.installed.len(), 2);
    let slugs: Vec<&str> = report.installed.iter().map(|r| r.slug.as_str()).collect();
    assert_eq!(slugs, vec!["sodium", "lithium"], "pack order preserved");
    assert!(report.direct_installed == 0);
    // jars on disk + meta persisted with every record
    assert!(
        project
            .layout()
            .mods_dir()
            .join("sodium-0.6.5.jar")
            .exists()
    );
    assert_eq!(project.meta().addons.installed.len(), 2);
}

#[tokio::test]
async fn install_pack_pin_falls_back_to_latest_with_warning() {
    let (_tmp, mut project) = fabric_project();
    let modrinth = MockSource::new(AddonSourceId::Modrinth).with_versions("sodium", &["0.6.5"]);
    let lookup = lookup_with(modrinth, MockSource::new(AddonSourceId::CurseForge));
    let fetcher = MockFetcher { fail_prefix: None };

    let mut pinned = pack_mod("sodium");
    pinned.version = Some("9.9.9".into());
    let pack = pack_with_mods(vec![pinned]);

    let report = install_pack(&mut project, &pack, &options(&fetcher, &lookup))
        .await
        .unwrap();
    assert!(report.failed.is_empty());
    assert_eq!(report.installed[0].version, "0.6.5");
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.contains("9.9.9") && w.contains("0.6.5")),
        "{:?}",
        report.warnings
    );
}

#[tokio::test]
async fn install_pack_incompatible_core_fails_all_without_downloads() {
    let tmp = tempfile::tempdir().unwrap();
    let layout = ProjectLayout::new(tmp.path());
    let mut meta = ProjectMeta::default();
    meta.server.core = CoreKind::Paper; // loads plugins, not mods
    meta.server.mc_version = "1.21.8".into();
    meta.save(layout.meta_file()).unwrap();
    let mut project = ProjectHandle::open(layout).unwrap();

    let lookup = lookup_with(
        MockSource::new(AddonSourceId::Modrinth),
        MockSource::new(AddonSourceId::CurseForge),
    );
    let fetcher = CountingFetcher {
        calls: std::sync::atomic::AtomicUsize::new(0),
    };
    let pack = pack_with_mods(vec![pack_mod("sodium"), pack_mod("lithium")]);

    let report = install_pack(&mut project, &pack, &options(&fetcher, &lookup))
        .await
        .unwrap();
    assert_eq!(report.failed.len(), 2);
    assert!(
        report
            .failed
            .iter()
            .all(|(_, r)| r.contains("cannot load mods"))
    );
    assert_eq!(
        fetcher.calls.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "an unmodded core must fail before any download"
    );
    assert!(project.meta().addons.installed.is_empty());
}

#[tokio::test]
async fn install_pack_download_failure_fails_only_that_mod_and_still_saves_survivors() {
    let (_tmp, mut project) = fabric_project();
    let modrinth = MockSource::new(AddonSourceId::Modrinth)
        .with_versions("sodium", &["0.6.5"])
        .with_versions("lithium", &["0.14.0"]);
    let lookup = lookup_with(modrinth, MockSource::new(AddonSourceId::CurseForge));
    let fetcher = MockFetcher {
        fail_prefix: Some("sodium".to_string()),
    };
    let pack = pack_with_mods(vec![pack_mod("sodium"), pack_mod("lithium")]);

    let report = install_pack(&mut project, &pack, &options(&fetcher, &lookup))
        .await
        .unwrap();

    assert_eq!(
        report.failed,
        vec![("sodium".to_string(), "mock: download boom".to_string())]
    );
    assert_eq!(report.installed.len(), 1);
    assert_eq!(report.installed[0].slug, "lithium");
    assert_eq!(project.meta().addons.installed.len(), 1);
}

#[tokio::test]
async fn install_pack_direct_files_land_at_their_relative_path_with_checksum() {
    let (_tmp, mut project) = fabric_project();
    let lookup = lookup_with(
        MockSource::new(AddonSourceId::Modrinth),
        MockSource::new(AddonSourceId::CurseForge),
    );
    let fetcher = MockFetcher { fail_prefix: None };
    let mut pack = pack_with_mods(vec![]);
    pack.direct_files = vec![PackDirectFile {
        path: "mods/from-mrpack.jar".into(),
        url: "http://mock/from-mrpack.jar".into(),
        sha1: None,
    }];

    let report = install_pack(&mut project, &pack, &options(&fetcher, &lookup))
        .await
        .unwrap();
    assert!(report.failed.is_empty());
    assert_eq!(report.direct_installed, 1);
    assert!(project.layout().mods_dir().join("from-mrpack.jar").exists());
    assert!(
        project.meta().addons.installed.is_empty(),
        "direct files carry no source metadata — they are not recorded as installs"
    );
}

#[tokio::test]
async fn install_pack_skips_already_installed_and_in_pack_duplicates() {
    let (_tmp, mut project) = fabric_project();
    let modrinth = MockSource::new(AddonSourceId::Modrinth).with_versions("sodium", &["0.6.5"]);
    let lookup = lookup_with(modrinth, MockSource::new(AddonSourceId::CurseForge));
    let fetcher = MockFetcher { fail_prefix: None };

    // pre-install sodium@0.6.5
    let mods_dir = project.layout().mods_dir();
    std::fs::create_dir_all(&mods_dir).unwrap();
    std::fs::write(mods_dir.join("sodium-0.6.5.jar"), b"already here").unwrap();
    project.meta_mut().addons.installed.push(InstalledAddon {
        slug: "sodium".into(),
        source_id: AddonSourceId::Modrinth,
        provider_id: "id".into(),
        kind: AddonKind::Mod,
        version: "0.6.5".into(),
        file: "sodium-0.6.5.jar".into(),
        dir: "mods".into(),
        sha1: None,
        installed_at: Utc::now(),
        deps: vec![],
    });

    let pack = pack_with_mods(vec![pack_mod("sodium"), pack_mod("sodium")]);
    let report = install_pack(&mut project, &pack, &options(&fetcher, &lookup))
        .await
        .unwrap();
    assert_eq!(report.skipped.len(), 2); // already installed + duplicate in pack
    assert!(report.installed.is_empty());
    assert_eq!(
        std::fs::read(mods_dir.join("sodium-0.6.5.jar")).unwrap(),
        b"already here",
        "a skipped mod is not re-downloaded"
    );
}

#[tokio::test]
async fn install_pack_expands_required_dependencies_with_parent_first_records() {
    let (_tmp, mut project) = fabric_project();
    let modrinth = MockSource::new(AddonSourceId::Modrinth)
        .with_versions("sodium", &["0.6.5"])
        .with_versions("fabric-api", &["0.100.0"])
        .with_deps("sodium", &["fabric-api"]);
    let lookup = lookup_with(modrinth, MockSource::new(AddonSourceId::CurseForge));
    let fetcher = MockFetcher { fail_prefix: None };

    let pack = pack_with_mods(vec![pack_mod("sodium")]);
    let report = install_pack(&mut project, &pack, &options(&fetcher, &lookup))
        .await
        .unwrap();

    let slugs: Vec<&str> = report.installed.iter().map(|r| r.slug.as_str()).collect();
    assert_eq!(slugs, vec!["sodium", "fabric-api"]);
    assert_eq!(report.installed[0].deps, vec!["fabric-api"]);
    assert_eq!(project.meta().addons.installed.len(), 2);
}

#[tokio::test]
async fn install_pack_resolves_curseforge_provider_refs() {
    let (_tmp, mut project) = fabric_project();
    let curseforge = MockSource::new(AddonSourceId::CurseForge)
        .with_resolve_id("238222", "jei", "Just Enough Items")
        .with_versions("jei", &["19.0.0"]);
    let lookup = lookup_with(MockSource::new(AddonSourceId::Modrinth), curseforge);
    let fetcher = MockFetcher { fail_prefix: None };

    let pack = pack_with_mods(vec![PackMod {
        source: AddonSourceId::CurseForge,
        slug: String::new(),
        version: None,
        provider_ref: Some("238222:456".into()),
    }]);
    let report = install_pack(&mut project, &pack, &options(&fetcher, &lookup))
        .await
        .unwrap();
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert_eq!(report.installed[0].slug, "jei");
    assert_eq!(report.installed[0].provider_id, "238222");
}

#[tokio::test]
async fn install_pack_rejects_unsafe_direct_file_paths() {
    let (_tmp, mut project) = fabric_project();
    let lookup = lookup_with(
        MockSource::new(AddonSourceId::Modrinth),
        MockSource::new(AddonSourceId::CurseForge),
    );
    let fetcher = MockFetcher { fail_prefix: None };
    let mut pack = pack_with_mods(vec![]);
    pack.direct_files = vec![PackDirectFile {
        path: "../escape.jar".into(),
        url: "http://mock/x.jar".into(),
        sha1: None,
    }];

    let report = install_pack(&mut project, &pack, &options(&fetcher, &lookup))
        .await
        .unwrap();
    assert_eq!(report.failed.len(), 1);
    assert!(report.failed[0].1.contains("unsafe"));
    assert!(
        !project
            .layout()
            .root()
            .parent()
            .unwrap()
            .join("escape.jar")
            .exists(),
        "the escaped file must not be written"
    );
}

#[tokio::test]
async fn install_pack_collects_unresolvable_mods_into_failed() {
    let (_tmp, mut project) = fabric_project();
    let modrinth = MockSource::new(AddonSourceId::Modrinth)
        .with_missing("ghost")
        .with_versions("sodium", &["0.6.5"]);
    let lookup = lookup_with(modrinth, MockSource::new(AddonSourceId::CurseForge));
    let fetcher = MockFetcher { fail_prefix: None };
    let pack = pack_with_mods(vec![pack_mod("ghost"), pack_mod("sodium")]);

    let report = install_pack(&mut project, &pack, &options(&fetcher, &lookup))
        .await
        .unwrap();
    assert_eq!(report.failed.len(), 1);
    assert_eq!(report.failed[0].0, "ghost");
    assert_eq!(report.installed.len(), 1);
}

// ------------------------------------------------------------------------------------------------
// apply_overrides

#[tokio::test]
async fn apply_overrides_reports_copied_and_skipped() {
    let tmp = tempfile::tempdir().unwrap();
    let layout = ProjectLayout::new(tmp.path());
    let meta = ProjectMeta::default();

    let overrides = vec![
        ("config/pack.toml".to_string(), b"[pack]\n".to_vec()),
        ("eula.txt".to_string(), b"eula=true\n".to_vec()),
        (".cubecli/meta.toml".to_string(), b"evil".to_vec()),
    ];
    let report = apply_overrides(&layout, &meta, &overrides).unwrap();

    assert_eq!(report.copied, vec!["config/pack.toml".to_string()]);
    assert_eq!(
        report.skipped,
        vec!["eula.txt".to_string(), ".cubecli/meta.toml".to_string()]
    );
    assert_eq!(
        std::fs::read(layout.root().join("config/pack.toml")).unwrap(),
        b"[pack]\n"
    );
    assert_eq!(
        std::fs::read_to_string(layout.root().join("eula.txt")).unwrap_or_default(),
        "",
        "eula.txt must never be clobbered by a pack"
    );
}

#[tokio::test]
async fn apply_overrides_managed_properties_keys_win() {
    let tmp = tempfile::tempdir().unwrap();
    let layout = ProjectLayout::new(tmp.path());
    let mut meta = ProjectMeta::default();
    meta.runtime.port = 25565;
    meta.runtime.rcon_port = 25575;

    // the pack ships its own port + extras
    let overrides = vec![(
        "server.properties".to_string(),
        b"server-port=1234\nrcon.port=1111\nenable-command-block=true\n".to_vec(),
    )];
    let report = apply_overrides(&layout, &meta, &overrides).unwrap();
    assert!(report.server_properties_applied);

    let props = std::fs::read_to_string(layout.root().join("server.properties")).unwrap();
    assert!(props.contains("server-port=25565"), "{props}");
    assert!(props.contains("rcon.port=25575"), "{props}");
    assert!(
        props.contains("enable-command-block=true"),
        "pack extras survive the managed-key re-sync: {props}"
    );
}

// ------------------------------------------------------------------------------------------------
// export_mrpack

fn installed_mod(slug: &str, source: AddonSourceId) -> InstalledAddon {
    InstalledAddon {
        slug: slug.into(),
        source_id: source,
        provider_id: format!("id-{slug}"),
        kind: AddonKind::Mod,
        version: "1.2.3".into(),
        file: format!("{slug}.jar"),
        dir: "mods".into(),
        sha1: None,
        installed_at: Utc::now(),
        deps: vec![],
    }
}

#[tokio::test]
async fn export_mrpack_skips_curseforge_mods_with_warning() {
    let tmp = tempfile::tempdir().unwrap();
    let layout = ProjectLayout::new(tmp.path());
    let mut meta = ProjectMeta::default();
    meta.server.core = CoreKind::Fabric;
    meta.server.mc_version = "1.21.8".into();
    meta.addons.installed = vec![
        installed_mod("sodium", AddonSourceId::Modrinth),
        installed_mod("jei", AddonSourceId::CurseForge),
    ];
    meta.save(layout.meta_file()).unwrap();
    let handle = ProjectHandle::open(layout).unwrap();

    let modrinth = MockSource::new(AddonSourceId::Modrinth).with_versions("sodium", &["1.2.3"]);
    let lookup = lookup_with(modrinth, MockSource::new(AddonSourceId::CurseForge));
    let noop = NoopProgress;
    let export = export_mrpack(handle.meta(), &lookup, &noop).await.unwrap();

    assert_eq!(export.included, 1);
    assert!(export.json.contains("\"path\": \"mods/sodium.jar\""));
    assert!(export.json.contains("http://mock/mod.jar"));
    assert!(
        export
            .skipped
            .iter()
            .any(|(slug, reason)| slug == "jei" && reason.contains("API key")),
        "{:?}",
        export.skipped
    );
}

#[tokio::test]
async fn export_mrpack_refuses_non_modded_core() {
    let tmp = tempfile::tempdir().unwrap();
    let layout = ProjectLayout::new(tmp.path());
    let mut meta = ProjectMeta::default();
    meta.server.core = CoreKind::Paper;
    meta.save(layout.meta_file()).unwrap();
    let handle = ProjectHandle::open(layout).unwrap();

    let lookup = lookup_with(
        MockSource::new(AddonSourceId::Modrinth),
        MockSource::new(AddonSourceId::CurseForge),
    );
    let noop = NoopProgress;
    let err = export_mrpack(handle.meta(), &lookup, &noop)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("modded core"), "{err}");
}

#[tokio::test]
async fn pack_bundle_roundtrip_through_own_format() {
    // own-format export (the bin builds this from meta) re-imports cleanly
    let mut doc = PackDocument {
        name: "rt".into(),
        core: CoreKind::Fabric,
        mc_version: "1.21.1".into(),
        ..PackDocument::default()
    };
    doc.mods.push(pack_mod("sodium"));
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("p.cubepack.json");
    std::fs::write(&path, doc.to_json().unwrap()).unwrap();

    let bundle = PackBundle::load(&path).unwrap();
    assert_eq!(bundle.format, cubecli_core::pack::PackFormat::Own);
    assert_eq!(bundle.doc, doc);
    assert_eq!(bundle.overrides.len(), 0);
    let _ = auto_accept; // silence unused in some cfg combos
}
