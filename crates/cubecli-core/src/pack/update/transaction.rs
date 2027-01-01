use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use super::{Inventory, Plan, checked, digest, error, write_state};
use crate::model::Checksum;
use crate::pack::PackBundle;
use crate::pipeline::pack::{PACK_CONCURRENCY, apply_overrides};
use crate::pipeline::provision::{FetchJob, FileFetcher};
use crate::traits::progress::ProgressReporter;
use crate::{CoreError, ProjectHandle, ProjectLayout, Result};

pub struct Stage {
    work: tempfile::TempDir,
    pub layout: ProjectLayout,
    changes: BTreeSet<String>,
}

fn move_file(from: &Path, to: &Path) -> Result<()> {
    let dir = to.parent().expect("file path has parent");
    fs::create_dir_all(dir).map_err(|e| CoreError::io(dir, e))?;
    fs::rename(from, to).map_err(|e| CoreError::io(from, e))
}

impl Stage {
    pub fn new(project: &ProjectHandle, plan: &Plan) -> Result<Self> {
        let dir = project.layout().state_dir();
        fs::create_dir_all(&dir).map_err(|e| CoreError::io(&dir, e))?;
        let work = tempfile::tempdir_in(&dir).map_err(|e| CoreError::io(&dir, e))?;
        let layout = ProjectLayout::new(work.path().join("new"));
        layout
            .ensure_state_dirs()
            .map_err(|e| CoreError::io(layout.root(), e))?;
        let changes = plan
            .add
            .iter()
            .chain(&plan.replace)
            .chain(&plan.remove)
            .cloned()
            .collect();
        Ok(Self {
            work,
            layout,
            changes,
        })
    }

    pub async fn prepare(
        &self,
        project: &ProjectHandle,
        bundle: &PackBundle,
        fetcher: &dyn FileFetcher,
        progress: &dyn ProgressReporter,
    ) -> Result<()> {
        let mut jobs = Vec::new();
        for file in &bundle.doc.direct_files {
            if !self.changes.contains(&file.path) {
                continue;
            }
            let dest = checked(self.layout.root(), &file.path)?;
            let dir = dest.parent().unwrap();
            fs::create_dir_all(dir).map_err(|e| CoreError::io(dir, e))?;
            jobs.push(FetchJob {
                url: url::Url::parse(&file.url).map_err(|e| error(e.to_string()))?,
                checksum: file.sha1.clone().map(Checksum::Sha1),
                dest,
            });
        }
        for (_, result) in fetcher.fetch_many(&jobs, PACK_CONCURRENCY, progress).await {
            result?;
        }
        let overrides = bundle
            .overrides
            .iter()
            .filter(|(p, _)| self.changes.contains(p))
            .cloned()
            .collect::<Vec<_>>();
        if overrides.iter().any(|(p, _)| p == "server.properties") {
            let secret = checked(project.root(), ".cubecli/rcon.secret")?;
            fs::copy(&secret, self.layout.rcon_secret_file())
                .map_err(|e| CoreError::io(&secret, e))?;
        }
        apply_overrides(&self.layout, project.meta(), &overrides)?;
        Ok(())
    }

    /// Include generated launch files and libraries, preserving local JVM settings.
    pub fn include_core(&mut self, project: &ProjectHandle, plan: &Plan) -> Result<()> {
        for entry in walkdir::WalkDir::new(self.layout.root()) {
            let entry = entry.map_err(|e| error(e.to_string()))?;
            if entry.file_type().is_symlink() {
                return Err(error("symlink in generated core"));
            }
            if !entry.file_type().is_file() {
                continue;
            }
            let name = entry
                .path()
                .strip_prefix(self.layout.root())
                .unwrap()
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/");
            if name.starts_with(".cubecli/")
                || name.ends_with(".log")
                || name == "user_jvm_args.txt" && project.root().join(&name).exists()
            {
                continue;
            }
            if plan.files.contains(&name) || !self.changes.insert(name.clone()) {
                return Err(error(format!("core conflicts with pack file {name}")));
            }
        }
        Ok(())
    }

    pub fn commit(self, project: &ProjectHandle, plan: &Plan, bundle: &PackBundle) -> Result<()> {
        let mut hashes = plan.old.hashes.clone();
        hashes.retain(|name, _| plan.files.contains(name));
        for name in plan.add.iter().chain(&plan.replace) {
            hashes.insert(name.clone(), digest(&checked(self.layout.root(), name)?)?);
        }
        let next = Inventory {
            doc: bundle.doc.clone(),
            hashes,
        };
        write_state(&self.layout, &next)?;
        let mut paths = self.changes.iter().map(String::as_str).collect::<Vec<_>>();
        if self.layout.meta_file().exists() {
            paths.push(".cubecli.meta");
        }
        paths.push(super::STATE);
        let mut applied = Vec::new();
        let result = (|| {
            for name in paths {
                let dest = checked(project.root(), name)?;
                let source = checked(self.layout.root(), name)?;
                let backup = self.work.path().join("old").join(name);
                if dest.exists() {
                    if !dest.is_file() || plan.add.iter().any(|p| p == name) {
                        return Err(error(format!("unexpected destination {name}")));
                    }
                    if let Some(expected) = plan.old.hashes.get(name)
                        && digest(&dest)? != *expected
                    {
                        return Err(error(format!("file changed during update: {name}")));
                    }
                    move_file(&dest, &backup)?;
                }
                applied.push((dest.clone(), backup));
                if !plan.remove.iter().any(|p| p == name) {
                    move_file(&source, &dest)?;
                }
            }
            Ok(())
        })();
        if let Err(failure) = result {
            if let Err(rollback) = restore(applied) {
                let dir = self.work.keep();
                return Err(error(format!(
                    "{failure}; rollback failed: {rollback}; backups in {}",
                    dir.display()
                )));
            }
            return Err(failure);
        }
        Ok(())
    }
}

fn restore(applied: Vec<(PathBuf, PathBuf)>) -> Result<()> {
    for (dest, backup) in applied.into_iter().rev() {
        if dest.exists() {
            fs::remove_file(&dest).map_err(|e| CoreError::io(&dest, e))?;
        }
        if backup.exists() {
            move_file(&backup, &dest)?;
        }
    }
    Ok(())
}
