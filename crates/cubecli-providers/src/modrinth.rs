//! Modrinth v2 client (keyless reads, 300 req/min, unique User-Agent —
//! both enforced by the shared client).
//!
//! Query params are URL-encoded JSON arrays (verified live):
//! `?loaders=%5B%22fabric%22%5D&game_versions=%5B%221.21.8%22%5D`.

use std::path::Path;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::Value;
use url::Url;

use cubecli_core::error::Result;
use cubecli_core::model::{AddonKind, AddonSourceId, BuildChannel, Checksum};
use cubecli_core::traits::addon_source::{
    AddonFileEntry, AddonProject, AddonQuery, AddonSearchHit, AddonSource, DownloadedAddon,
    IdentifiedFile, ServerSide,
};

use crate::error::{ProviderError, Result as PResult};
use crate::http;

pub const API: &str = "https://api.modrinth.com/v2";

/// Hits returned per search — one TUI screenful.
pub const SEARCH_LIMIT: u32 = 15;

pub struct ModrinthSource {
    client: reqwest::Client,
    base: String,
}

impl ModrinthSource {
    pub fn new(client: reqwest::Client) -> Self {
        Self::with_base(client, API.to_string())
    }

    /// Test hook: point at a mock server.
    pub fn with_base(client: reqwest::Client, base: String) -> Self {
        Self { client, base }
    }

    async fn project_json(&self, slug_or_id: &str) -> PResult<Value> {
        let url = format!("{}/project/{}", self.base, http::encode_segment(slug_or_id));
        http::get_json(&self.client, &url).await
    }

    async fn versions_json(&self, slug: &str, query: &AddonQuery) -> PResult<Vec<Value>> {
        let loaders = serde_json::to_string(&query.loaders()).unwrap_or_else(|_| "[]".into());
        let game_versions =
            serde_json::to_string(&[&query.mc_version]).unwrap_or_else(|_| "[]".into());
        let params = json_array_param(&loaders, "loaders")
            + "&"
            + &json_array_param(&game_versions, "game_versions");
        let url = format!(
            "{}/project/{}/version?{}",
            self.base,
            http::encode_segment(slug),
            params
        );
        let json = http::get_json(&self.client, &url).await?;
        Ok(json.as_array().cloned().unwrap_or_default())
    }

    async fn search_json(&self, query: &str, kind: AddonKind) -> PResult<Value> {
        let facets = serde_json::to_string(&[&[format!("project_type:{}", project_type(kind))]])
            .unwrap_or_else(|_| "[]".into());
        let url = format!(
            "{}/search?query={}&limit={SEARCH_LIMIT}&{}",
            self.base,
            http::encode_segment(query),
            json_array_param(&facets, "facets")
        );
        http::get_json(&self.client, &url).await
    }

    fn parse_project(slug_or_id: &str, json: &Value) -> PResult<AddonProject> {
        Ok(AddonProject {
            slug: json
                .get("slug")
                .and_then(Value::as_str)
                .unwrap_or(slug_or_id)
                .to_string(),
            provider_id: json
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            title: json
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            description: json
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        })
    }

    /// Newest-first entries with a downloadable primary file.
    async fn entries(&self, slug: &str, query: &AddonQuery) -> PResult<Vec<AddonFileEntry>> {
        let mut entries = Vec::new();
        for v in self.versions_json(slug, query).await? {
            if let Some(entry) = parse_file_entry(&v)? {
                entries.push(entry);
            }
        }
        Ok(entries)
    }

    /// Identify a local jar by its sha1 against the Modrinth database.
    /// A hash miss is a plain 404 — mapped to `None`, not an error.
    pub async fn identify(&self, path: &Path) -> PResult<Option<IdentifiedFile>> {
        let sha1 = crate::checksum::digest_file("sha1", path)?;
        let url = format!(
            "{}/version_file/{}?algorithm=sha1",
            self.base,
            http::encode_segment(&sha1)
        );
        let Some(version) = get_json_allow_404(&self.client, &url).await? else {
            return Ok(None);
        };
        let Some(project_id) = version.get("project_id").and_then(Value::as_str) else {
            return Ok(None);
        };
        let project_json = self.project_json(project_id).await?;
        Ok(Some(IdentifiedFile {
            project: Self::parse_project(project_id, &project_json)?,
            version: version
                .get("version_number")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            server_side: Some(parse_server_side(&project_json)),
            kind: project_json
                .get("project_type")
                .and_then(Value::as_str)
                .and_then(kind_of_project_type),
        }))
    }
}

/// GET JSON where 404 means "no data" rather than a failure (hash lookups).
async fn get_json_allow_404(client: &reqwest::Client, url: &str) -> PResult<Option<Value>> {
    let response = client
        .get(url)
        .timeout(std::time::Duration::from_secs(60))
        .send()
        .await
        .map_err(|e| ProviderError::Http(e.to_string()))?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let status = response.status();
    if !status.is_success() {
        return Err(ProviderError::Http(format!("GET {url} returned {status}")));
    }
    response
        .json::<Value>()
        .await
        .map(Some)
        .map_err(|e| ProviderError::Other(format!("invalid JSON from {url}: {e}")))
}

/// `"[\"fabric\",\"paper\"]"` → `loaders=%5B%22fabric%22%2C%22paper%22%5D` style.
fn json_array_param(json_array: &str, name: &str) -> String {
    let encoded = json_array
        .replace('"', "%22")
        .replace('[', "%5B")
        .replace(']', "%5D")
        .replace(',', "%2C")
        .replace(' ', "");
    format!("{name}={encoded}")
}

fn parse_file_entry(v: &Value) -> PResult<Option<AddonFileEntry>> {
    let primary = v.get("files").and_then(Value::as_array).and_then(|files| {
        files
            .iter()
            .find(|f| f.get("primary").and_then(Value::as_bool) == Some(true))
            .or_else(|| files.first())
    });
    let Some(file) = primary else {
        return Ok(None);
    };
    let url: Url = file
        .get("url")
        .and_then(Value::as_str)
        .and_then(|u| Url::parse(u).ok())
        .ok_or_else(|| ProviderError::Other("modrinth file has no url".into()))?;
    Ok(Some(AddonFileEntry {
        version: v
            .get("version_number")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        file_name: file
            .get("filename")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        url,
        checksum: file
            .pointer("/hashes/sha1")
            .and_then(Value::as_str)
            .map(|s| Checksum::Sha1(s.to_string())),
        released_at: v
            .get("date_published")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|d| d.with_timezone(&Utc)),
        channel: match v.get("version_type").and_then(Value::as_str) {
            Some("release") => Some(BuildChannel::Stable),
            _ => Some(BuildChannel::Experimental),
        },
        provider_ref: v
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    }))
}

/// Newest stable entry (falls back to newest of any channel).
pub fn pick_latest(entries: &[AddonFileEntry]) -> Option<&AddonFileEntry> {
    entries
        .iter()
        .find(|e| e.channel != Some(BuildChannel::Experimental))
        .or_else(|| entries.first())
}

fn parse_hits(json: &Value) -> Vec<AddonSearchHit> {
    json.get("hits")
        .and_then(Value::as_array)
        .map(|hits| {
            hits.iter()
                .filter_map(|h| {
                    let slug = h.get("slug").and_then(Value::as_str)?;
                    Some(AddonSearchHit {
                        slug: slug.to_string(),
                        title: h
                            .get("title")
                            .and_then(Value::as_str)
                            .unwrap_or(slug)
                            .to_string(),
                        description: h
                            .get("description")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        author: h
                            .get("author")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        downloads: h.get("downloads").and_then(Value::as_u64).unwrap_or(0),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

struct NoProgress;
impl cubecli_core::traits::progress::ProgressReporter for NoProgress {}

#[async_trait]
impl AddonSource for ModrinthSource {
    fn id(&self) -> AddonSourceId {
        AddonSourceId::Modrinth
    }

    async fn resolve(&self, slug: &str) -> Result<AddonProject> {
        let json = self.project_json(slug).await?;
        Ok(Self::parse_project(slug, &json)?)
    }

    async fn search(&self, query: &str, kind: AddonKind) -> Result<Vec<AddonSearchHit>> {
        let json = self.search_json(query, kind).await?;
        Ok(parse_hits(&json))
    }

    async fn files(
        &self,
        project: &AddonProject,
        query: &AddonQuery,
    ) -> Result<Vec<AddonFileEntry>> {
        Ok(self.entries(&project.slug, query).await?)
    }

    async fn latest(
        &self,
        project: &AddonProject,
        query: &AddonQuery,
    ) -> Result<Option<AddonFileEntry>> {
        let entries = self.entries(&project.slug, query).await?;
        Ok(pick_latest(&entries).cloned())
    }

    async fn download(&self, file: &AddonFileEntry, dest_dir: &Path) -> Result<DownloadedAddon> {
        let dest = dest_dir.join(&file.file_name);
        crate::download::download_to(
            &self.client,
            &file.url,
            &dest,
            file.checksum.as_ref(),
            &NoProgress,
        )
        .await?;
        Ok(DownloadedAddon {
            path: dest,
            file_name: file.file_name.clone(),
        })
    }

    async fn required_dependencies(
        &self,
        project: &AddonProject,
        file: &AddonFileEntry,
        query: &AddonQuery,
    ) -> Result<Vec<AddonProject>> {
        // Dependency ids live on the version JSON — refetch the (filtered)
        // version list and match the installed version number.
        let versions = self.versions_json(&project.slug, query).await?;
        let Some(version) = versions.iter().find(|v| {
            v.get("version_number").and_then(Value::as_str) == Some(file.version.as_str())
        }) else {
            return Ok(vec![]);
        };
        let mut deps = Vec::new();
        for dep in version
            .get("dependencies")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if dep.get("dependency_type").and_then(Value::as_str) != Some("required") {
                continue;
            }
            let Some(dep_id) = dep.get("project_id").and_then(Value::as_str) else {
                continue;
            };
            if dep_id.is_empty() {
                continue;
            }
            let json = self.project_json(dep_id).await?;
            deps.push(Self::parse_project(dep_id, &json)?);
        }
        Ok(deps)
    }

    async fn identify_file(&self, path: &Path) -> Result<Option<IdentifiedFile>> {
        self.identify(path).await.map_err(Into::into)
    }

    /// Modrinth accepts project ids wherever a slug is expected.
    async fn resolve_id(&self, provider_id: &str) -> Result<AddonProject> {
        let json = self.project_json(provider_id).await?;
        Ok(Self::parse_project(provider_id, &json)?)
    }

    async fn server_side(&self, project: &AddonProject) -> Result<Option<ServerSide>> {
        let key = if project.provider_id.is_empty() {
            project.slug.as_str()
        } else {
            project.provider_id.as_str()
        };
        let json = self.project_json(key).await?;
        Ok(Some(parse_server_side(&json)))
    }
}

/// Modrinth `project_type` for our addon kind.
pub fn project_type(kind: AddonKind) -> &'static str {
    match kind {
        AddonKind::Mod => "mod",
        AddonKind::Plugin => "plugin",
        AddonKind::Datapack => "datapack",
        AddonKind::ServerResourcePack => "resourcepack",
    }
}

/// Inverse of [`project_type`] — identifies what a resolved project is.
pub fn kind_of_project_type(project_type_str: &str) -> Option<AddonKind> {
    AddonKind::ALL
        .into_iter()
        .find(|k| project_type(*k) == project_type_str)
}

/// The project's declared server-side support (`server_side` field).
pub fn parse_server_side(json: &Value) -> ServerSide {
    match json.get("server_side").and_then(Value::as_str) {
        Some("required") => ServerSide::Required,
        Some("optional") => ServerSide::Optional,
        Some("unsupported") => ServerSide::Unsupported,
        _ => ServerSide::Unknown,
    }
}

/// Validate that a resolved project actually is the kind the user asked for.
pub fn check_project_type(kind: AddonKind, project_json: &Value) -> PResult<()> {
    let actual = project_json.get("project_type").and_then(Value::as_str);
    if actual == Some(project_type(kind)) {
        Ok(())
    } else {
        Err(ProviderError::Unsupported {
            service: "modrinth",
            reason: format!(
                "`{}` is a {actual:?}, not a {} — check the kind prefix",
                project_json
                    .get("slug")
                    .and_then(Value::as_str)
                    .unwrap_or("?"),
                project_type(kind)
            ),
        })
    }
}

// ------------------------------------------------------------------------------------------------
// modpack page URLs (`project import-modpack https://modrinth.com/modpack/…`)

/// Parse a modrinth.com modpack page URL into `(slug, optional version id)`.
///
/// Accepted shapes:
/// - `https://modrinth.com/modpack/<slug>`
/// - `https://modrinth.com/modpack/<slug>/version/<version-id>` (pins a build)
/// - `https://modrinth.com/project/<slug>` (generic project pages)
///
/// `None` = not a modrinth.com page at all (the caller may treat the input
/// as a file path). Query strings and trailing slashes are tolerated.
pub fn parse_pack_page_url(url: &str) -> Option<(String, Option<String>)> {
    let parsed = Url::parse(url).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    if host != "modrinth.com" && host != "www.modrinth.com" {
        return None;
    }
    if parsed.scheme() != "https" {
        return None;
    }
    let segments: Vec<&str> = parsed
        .path_segments()
        .map(|segments| segments.filter(|s| !s.is_empty()).collect())
        .unwrap_or_default();
    let kind = *segments.first()?;
    if kind != "modpack" && kind != "project" {
        return None; // /mod/<slug>, /plugin/<slug>, /resourcepack/<slug> — not packs
    }
    let slug = segments.get(1)?.to_string();
    let version = match segments.get(2).copied() {
        Some("version") => segments.get(3).map(|id| id.to_string()),
        _ => None,
    };
    Some((slug, version))
}

/// Resolve a modpack project's downloadable `.mrpack` file: the newest
/// version (or the version whose id/number matches `version`), preferring a
/// `.mrpack` primary file.
pub async fn resolve_pack_download(
    client: &reqwest::Client,
    base: &str,
    slug: &str,
    version: Option<&str>,
) -> PResult<AddonFileEntry> {
    let project = http::get_json(
        client,
        &format!("{base}/project/{}", http::encode_segment(slug)),
    )
    .await?;
    if project.get("project_type").and_then(Value::as_str) != Some("modpack") {
        return Err(ProviderError::Unsupported {
            service: "modrinth",
            reason: format!(
                "`{slug}` is a {}, not a modpack — import the pack URL, not a mod page",
                project
                    .get("project_type")
                    .and_then(Value::as_str)
                    .unwrap_or("?")
            ),
        });
    }
    let versions = http::get_json(
        client,
        &format!("{base}/project/{}/version", http::encode_segment(slug)),
    )
    .await?;
    let versions = versions.as_array().cloned().unwrap_or_default();
    let chosen = match version {
        Some(want) => versions
            .iter()
            .find(|v| {
                v.get("id").and_then(Value::as_str) == Some(want)
                    || v.get("version_number").and_then(Value::as_str) == Some(want)
            })
            .ok_or_else(|| {
                ProviderError::not_found(
                    "modrinth",
                    format!("version `{want}` of modpack `{slug}`"),
                )
            })?,
        None => versions.first().ok_or_else(|| {
            ProviderError::not_found("modrinth", format!("any version of modpack `{slug}`"))
        })?,
    };
    pack_file_entry(chosen)
}

/// The `.mrpack` file of a modpack version (preferring the primary file).
fn pack_file_entry(version_json: &Value) -> PResult<AddonFileEntry> {
    let files = version_json
        .get("files")
        .and_then(Value::as_array)
        .ok_or_else(|| ProviderError::Other("modpack version has no files".into()))?;
    let mrpack = files
        .iter()
        .find(|f| {
            f.get("filename")
                .and_then(Value::as_str)
                .is_some_and(|name| name.to_ascii_lowercase().ends_with(".mrpack"))
        })
        .or_else(|| files.first());
    let Some(file) = mrpack else {
        return Err(ProviderError::Other(
            "modpack version has no downloadable file".into(),
        ));
    };
    let url: Url = file
        .get("url")
        .and_then(Value::as_str)
        .and_then(|u| Url::parse(u).ok())
        .ok_or_else(|| ProviderError::Other("modpack file has no url".into()))?;
    Ok(AddonFileEntry {
        version: version_json
            .get("version_number")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        file_name: file
            .get("filename")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        url,
        checksum: file
            .pointer("/hashes/sha1")
            .and_then(Value::as_str)
            .map(|s| Checksum::Sha1(s.to_string())),
        released_at: version_json
            .get("date_published")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|d| d.with_timezone(&Utc)),
        channel: match version_json.get("version_type").and_then(Value::as_str) {
            Some("release") => Some(BuildChannel::Stable),
            _ => Some(BuildChannel::Experimental),
        },
        provider_ref: version_json
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_page_urls_parse_with_optional_version_pins() {
        assert_eq!(
            parse_pack_page_url("https://modrinth.com/modpack/fresh-profile"),
            Some(("fresh-profile".into(), None))
        );
        assert_eq!(
            parse_pack_page_url("https://modrinth.com/modpack/fresh-profile/version/SMxNOGZ6"),
            Some(("fresh-profile".into(), Some("SMxNOGZ6".into())))
        );
        assert_eq!(
            parse_pack_page_url("https://modrinth.com/project/fresh-profile?hl=en"),
            Some(("fresh-profile".into(), None))
        );
        assert_eq!(
            parse_pack_page_url("https://modrinth.com/modpack/trailing/"),
            Some(("trailing".into(), None))
        );
        assert_eq!(
            parse_pack_page_url("https://www.modrinth.com/modpack/x"),
            Some(("x".into(), None))
        );
        // not modrinth, not https, or not a pack page
        assert_eq!(
            parse_pack_page_url("https://curseforge.com/modpacks/x"),
            None
        );
        assert_eq!(parse_pack_page_url("http://modrinth.com/modpack/x"), None);
        assert_eq!(parse_pack_page_url("https://modrinth.com/mod/x"), None);
        assert_eq!(parse_pack_page_url("https://modrinth.com/modpack"), None);
    }
}
