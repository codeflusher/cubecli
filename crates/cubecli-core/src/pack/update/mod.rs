//! Ownership and compatibility checks for in-place Modrinth pack updates.
mod transaction;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{PackBundle, PackDocument, PackFormat};
use crate::tuning::files::path_in;
use crate::{CoreError, ProjectHandle, ProjectLayout, Result};

pub use transaction::Stage;

const STATE: &str = ".cubecli/mrpack.json";

#[derive(Serialize, Deserialize)]
struct Inventory {
    doc: PackDocument,
    hashes: BTreeMap<String, String>,
}

fn error(message: impl Into<String>) -> CoreError {
    CoreError::invalid_config("modpack update", message)
}

fn checked(root: &Path, relative: &str) -> Result<std::path::PathBuf> {
    path_in(root, relative).map_err(|e| CoreError::io(relative, e))
}

fn digest(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path).map_err(|e| CoreError::io(path, e))?;
    let mut hash = Sha256::new();
    std::io::copy(&mut file, &mut hash).map_err(|e| CoreError::io(path, e))?;
    Ok(format!("{:x}", hash.finalize()))
}

fn matches_download(path: &Path, expected: &str) -> Result<bool> {
    let mut file = fs::File::open(path).map_err(|e| CoreError::io(path, e))?;
    let mut hash = <sha1::Sha1 as sha1::Digest>::new();
    let mut buf = [0; 65536];
    loop {
        let count = std::io::Read::read(&mut file, &mut buf).map_err(|e| CoreError::io(path, e))?;
        if count == 0 {
            break;
        }
        sha1::Digest::update(&mut hash, &buf[..count]);
    }
    let actual: String = sha1::Digest::finalize(hash)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok(actual.eq_ignore_ascii_case(expected))
}

fn validate_path(name: &str) -> Result<()> {
    let lower = name.to_ascii_lowercase();
    if lower.starts_with(".cubecli")
        || lower == "eula.txt"
        || name.contains(['\\', ':'])
        || name
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == ".." || part.trim() != part)
    {
        return Err(error(format!("unsafe pack path: {name}")));
    }
    Ok(())
}

fn paths(bundle: &PackBundle) -> Result<BTreeSet<String>> {
    let mut files = BTreeSet::new();
    for file in &bundle.doc.direct_files {
        if file.path.eq_ignore_ascii_case("server.properties") {
            return Err(error("server.properties must be supplied as an override"));
        }
        if !files.insert(file.path.clone())
            || !file
                .sha1
                .as_deref()
                .is_some_and(|s| s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err(error(format!(
                "duplicate path or missing SHA-1: {}",
                file.path
            )));
        }
    }
    for (name, _) in &bundle.overrides {
        if name.starts_with(".cubecli") || name == "eula.txt" {
            continue;
        }
        if bundle.doc.direct_files.iter().any(|f| f.path == *name) {
            return Err(error(format!("download and override both target {name}")));
        }
        files.insert(name.clone());
    }
    let mut unique = BTreeSet::new();
    for name in &files {
        validate_path(name)?;
        if !unique.insert(name.to_ascii_lowercase()) {
            return Err(error(format!("conflicting file names: {name}")));
        }
    }
    Ok(files)
}

fn inventory(layout: &ProjectLayout, bundle: &PackBundle, legacy: bool) -> Result<Inventory> {
    let mut hashes = BTreeMap::new();
    for name in paths(bundle)? {
        let path = checked(layout.root(), &name)?;
        if legacy && !path.exists() {
            continue;
        }
        if let Some(file) = bundle.doc.direct_files.iter().find(|f| f.path == name) {
            if !matches_download(&path, file.sha1.as_deref().unwrap_or_default())? {
                return Err(error(format!("previous pack does not match {name}")));
            }
        } else if name != "server.properties" {
            let bytes = &bundle
                .overrides
                .iter()
                .rev()
                .find(|(p, _)| p == &name)
                .unwrap()
                .1;
            if fs::read(&path).map_err(|e| CoreError::io(&path, e))? != *bytes {
                return Err(error(format!("local changes in {name}")));
            }
        }
        hashes.insert(name, digest(&path)?);
    }
    if legacy && hashes.is_empty() {
        return Err(error("no installed files match the previous pack"));
    }
    Ok(Inventory {
        doc: bundle.doc.clone(),
        hashes,
    })
}

pub fn record(layout: &ProjectLayout, bundle: &PackBundle) -> Result<()> {
    if bundle.format != PackFormat::Mrpack {
        return Ok(());
    }
    if bundle.doc.direct_files.iter().any(|f| f.sha1.is_none()) {
        return Ok(());
    }
    let state = checked(layout.root(), STATE)?;
    if state.exists() {
        return Ok(());
    }
    let data = inventory(layout, bundle, false)?;
    write_state(layout, &data)
}

fn write_state(layout: &ProjectLayout, data: &Inventory) -> Result<()> {
    let state = checked(layout.root(), STATE)?;
    layout
        .ensure_state_dirs()
        .map_err(|e| CoreError::io(&state, e))?;
    let mut tmp = tempfile::NamedTempFile::new_in(layout.state_dir())
        .map_err(|e| CoreError::io(&state, e))?;
    serde_json::to_writer(&mut tmp, data).map_err(|e| error(e.to_string()))?;
    tmp.persist(&state)
        .map_err(|e| CoreError::io(&state, e.error))?;
    Ok(())
}

pub struct Plan {
    pub add: Vec<String>,
    pub replace: Vec<String>,
    pub remove: Vec<String>,
    pub loader: Option<String>,
    old: Inventory,
    files: BTreeSet<String>,
}

impl Plan {
    pub fn build(
        project: &ProjectHandle,
        next: &PackBundle,
        previous: Option<&PackBundle>,
    ) -> Result<Self> {
        let state = checked(project.root(), STATE)?;
        let old = match (state.exists(), previous) {
            (true, None) => serde_json::from_slice::<Inventory>(
                &fs::read(&state).map_err(|e| CoreError::io(&state, e))?,
            )
            .map_err(|e| error(format!("invalid pack inventory: {e}")))?,
            (false, Some(pack)) if pack.format == PackFormat::Mrpack => {
                inventory(project.layout(), pack, true)?
            }
            (true, Some(_)) => return Err(error("pack is already tracked; omit --previous")),
            _ => {
                return Err(error(
                    "no tracked pack; supply the original .mrpack with --previous",
                ));
            }
        };
        let server = &project.meta().server;
        let doc = &next.doc;
        if next.format != PackFormat::Mrpack
            || doc.name.trim().is_empty()
            || !doc.name.trim().eq_ignore_ascii_case(old.doc.name.trim())
            || [doc, &old.doc]
                .iter()
                .any(|d| d.mc_version != server.mc_version || d.core != server.core)
        {
            return Err(error(format!(
                "expected .mrpack named '{}' for {} {}",
                old.doc.name,
                server.core.slug(),
                server.mc_version
            )));
        }
        let files = paths(next)?;
        if files.is_empty() {
            return Err(error("new pack has no server files"));
        }
        if !old.hashes.is_empty()
            && !old.hashes.keys().any(|name| files.contains(name))
            && !old.doc.direct_files.iter().any(|old| {
                let Some(id) = modrinth_project(&old.url) else {
                    return false;
                };
                doc.direct_files
                    .iter()
                    .any(|file| modrinth_project(&file.url) == Some(id))
            })
        {
            return Err(error(
                "no shared server files or Modrinth projects with the installed pack",
            ));
        }
        let mut add = Vec::new();
        let mut replace = Vec::new();
        let mut remove = Vec::new();
        for (name, expected) in &old.hashes {
            validate_path(name)?;
            if project
                .meta()
                .addons
                .installed
                .iter()
                .any(|a| Path::new(&a.dir).join(&a.file) == Path::new(name))
            {
                return Err(error(format!("file managed by a separate addon: {name}")));
            }
            let path = checked(project.root(), name)?;
            if !path.exists() {
                continue;
            }
            if digest(&path)? != *expected {
                return Err(error(format!("locally modified: {name}")));
            }
            if !files.contains(name) && name != "server.properties" {
                remove.push(name.clone());
            }
        }
        for name in &files {
            let path = checked(project.root(), name)?;
            if !path.exists() {
                add.push(name.clone());
                continue;
            }
            if !old.hashes.contains_key(name) {
                if name == "server.properties" {
                    replace.push(name.clone());
                    continue;
                }
                return Err(error(format!(
                    "untracked file would be overwritten: {name}"
                )));
            }
            let unchanged = if let Some(file) = doc.direct_files.iter().find(|f| f.path == *name) {
                old.doc
                    .direct_files
                    .iter()
                    .any(|f| f.path == *name && f.sha1 == file.sha1)
            } else {
                let bytes = &next
                    .overrides
                    .iter()
                    .rev()
                    .find(|(p, _)| p == name)
                    .unwrap()
                    .1;
                name != "server.properties"
                    && old.hashes[name] == format!("{:x}", Sha256::digest(bytes))
            };
            if !unchanged {
                replace.push(name.clone());
            }
        }
        let loader = (!doc.loader_version.is_empty() && doc.loader_version != server.core_build)
            .then(|| doc.loader_version.clone());
        Ok(Self {
            add,
            replace,
            remove,
            loader,
            old,
            files,
        })
    }
}

fn modrinth_project(url: &str) -> Option<&str> {
    let tail = url.strip_prefix("https://cdn.modrinth.com/data/")?;
    let (id, version) = tail.split_once("/versions/")?;
    (!id.is_empty() && !version.is_empty()).then_some(id)
}
