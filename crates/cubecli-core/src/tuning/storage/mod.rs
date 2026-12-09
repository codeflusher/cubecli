//! Project-local locking, write-ahead recovery and rollback for tuning edits.

use std::fs::{File, OpenOptions};
use std::io;

use fd_lock::RwLock;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::files::{optional_text, path_in};
use super::recipes::PACK;
use super::{Activation, Catalog, Patch, Request, fingerprint};
use crate::{CoreError, ProjectHandle, ProjectLayout, Result};

mod journal;
pub(crate) use journal::history_ids;
use journal::{atomic_write, delete, history_path, read_journal};

const STATE: &str = ".cubecli/tuning";
const PENDING: &str = ".cubecli/tuning/pending.json";
const MAX_JOURNAL: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Receipt {
    pub commit_id: String,
    pub files: Vec<String>,
    pub activation: Vec<Activation>,
    pub written: bool,
}

#[derive(Serialize, Deserialize)]
struct Journal {
    receipt: Receipt,
    patches: Vec<Patch>,
}

pub fn open_lock(layout: &ProjectLayout) -> Result<RwLock<File>> {
    let relative = format!("{STATE}/lock");
    let path = path_in(layout.root(), &relative).map_err(|e| CoreError::io(&relative, e))?;
    let dir = path.parent().expect("lock has a parent");
    std::fs::create_dir_all(dir).map_err(|e| CoreError::io(dir, e))?;
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path)
        .map_err(|e| CoreError::io(&path, e))?;
    if !file
        .metadata()
        .map_err(|e| CoreError::io(&path, e))?
        .is_file()
    {
        return Err(CoreError::Runtime(
            "the tuning lock is not a regular file".into(),
        ));
    }
    Ok(RwLock::new(file))
}

pub fn lock_error(error: io::Error) -> CoreError {
    CoreError::Runtime(format!(
        "tuning or a server start is already in progress: {error}"
    ))
}

/// Called with the project tuning lock, before writing or starting a server.
pub fn recover(handle: &ProjectHandle) -> Result<()> {
    let Some(journal) = read_journal(handle.root(), PENDING)? else {
        return Ok(());
    };
    let history = history_path(&journal.receipt.commit_id)?;
    if read_journal(handle.root(), &history)?.is_none() {
        for patch in &journal.patches {
            let actual = read_patch(handle, patch)?;
            if actual != patch.before && actual != patch.after {
                return Err(conflict("recovery_conflict", &patch.path));
            }
        }
        for patch in journal.patches.iter().rev() {
            if read_patch(handle, patch)? != patch.before {
                write_patch(handle, patch, &patch.before)?;
            }
        }
    }
    delete(handle.root(), PENDING)
}

/// Apply a reviewed plan while holding the tuning lock and with the server stopped.
pub fn apply(handle: &ProjectHandle, request: &Request, plan_id: &str) -> Result<Receipt> {
    recover(handle)?;
    if let Some(journal) = read_journal(handle.root(), &history_path(plan_id)?)? {
        check_patches(handle, &journal.patches, true)?;
        return Ok(journal.receipt);
    }
    let catalog = Catalog::load(handle)?;
    let plan = catalog.plan(request);
    if plan.plan_id != plan_id {
        return Err(CoreError::Runtime(
            "stale_plan: preview the request again against the current project".into(),
        ));
    }
    if !plan.valid() {
        let detail = plan
            .diagnostics
            .iter()
            .map(|d| format!("{} {}: {}", d.code, d.path, d.message))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(CoreError::Runtime(format!("invalid_plan: {detail}")));
    }
    let mut activation = Vec::new();
    for change in &plan.changes {
        if !activation.contains(&change.activation) {
            activation.push(change.activation);
        }
    }
    let receipt = Receipt {
        commit_id: plan.plan_id,
        files: plan
            .patches
            .iter()
            .map(|patch| patch.path.clone())
            .collect(),
        activation,
        written: !plan.patches.is_empty(),
    };
    if !receipt.written {
        return Ok(receipt);
    }
    commit(
        handle,
        Journal {
            receipt,
            patches: plan.patches,
        },
    )
}

/// Restore an applied commit while holding the lock and with the server stopped.
pub fn rollback(handle: &ProjectHandle, commit_id: &str) -> Result<Receipt> {
    recover(handle)?;
    let original = read_journal(handle.root(), &history_path(commit_id)?)?
        .ok_or_else(|| CoreError::Runtime(format!("unknown_commit: {commit_id}")))?;
    let rollback_id = fingerprint(format!("rollback:{commit_id}"));
    if let Some(reverted) = read_journal(handle.root(), &history_path(&rollback_id)?)? {
        check_patches(handle, &reverted.patches, true)?;
        return Ok(reverted.receipt);
    }
    check_patches(handle, &original.patches, true)?;
    let patches = original
        .patches
        .into_iter()
        .rev()
        .map(|patch| Patch {
            path: patch.path,
            before: patch.after,
            after: patch.before,
        })
        .collect();
    let receipt = Receipt {
        commit_id: rollback_id,
        ..original.receipt
    };
    commit(handle, Journal { receipt, patches })
}

pub fn current_receipt(handle: &ProjectHandle, commit_id: &str) -> Result<Receipt> {
    let journal = read_journal(handle.root(), &history_path(commit_id)?)?
        .ok_or_else(|| CoreError::Runtime(format!("unknown_commit: {commit_id}")))?;
    check_patches(handle, &journal.patches, true)?;
    Ok(journal.receipt)
}

fn commit(handle: &ProjectHandle, journal: Journal) -> Result<Receipt> {
    check_patches(handle, &journal.patches, false)?;
    let text = serde_json::to_string(&journal).map_err(|e| CoreError::Meta(e.to_string()))?;
    if text.len() as u64 > MAX_JOURNAL {
        return Err(CoreError::Runtime(
            "tuning transaction is larger than 16 MiB".into(),
        ));
    }
    let root = handle.root();
    atomic_write(root, PENDING, &text)?;
    let result = (|| {
        for patch in &journal.patches {
            if read_patch(handle, patch)? != patch.before {
                return Err(conflict("stale_plan", &patch.path));
            }
            write_patch(handle, patch, &patch.after)?;
        }
        let history = history_path(&journal.receipt.commit_id)?;
        atomic_write(root, &history, &text)
    })();
    if let Err(error) = result {
        recover(handle)?;
        return Err(error);
    }
    delete(root, PENDING)?;
    Ok(journal.receipt)
}

fn check_patches(handle: &ProjectHandle, patches: &[Patch], after: bool) -> Result<()> {
    for patch in patches {
        let expected = if after { &patch.after } else { &patch.before };
        if &read_patch(handle, patch)? != expected {
            return Err(conflict("stale_plan", &patch.path));
        }
    }
    Ok(())
}

fn read_patch(handle: &ProjectHandle, patch: &Patch) -> Result<Option<String>> {
    let root = handle.root();
    let level = &handle.meta().runtime.level_name;
    let path = &patch.path;
    let config_file =
        path.starts_with("config/") || path.starts_with(&format!("{level}/serverconfig/"));
    let pack_path = format!("{level}/datapacks/{PACK}/");
    let verified = (config_file && (path.ends_with(".toml") || path.ends_with(".properties")))
        || path.strip_prefix(&pack_path).is_some_and(|path| {
            path == "pack.mcmeta" || (path.starts_with("data/") && path.ends_with(".json"))
        });
    if !verified {
        return Err(conflict("invalid_transaction_path", path));
    }
    optional_text(root, path).map_err(|e| CoreError::io(root.join(path), e))
}

fn write_patch(handle: &ProjectHandle, patch: &Patch, content: &Option<String>) -> Result<()> {
    match content {
        Some(content) => atomic_write(handle.root(), &patch.path, content),
        None => delete(handle.root(), &patch.path),
    }
}

fn conflict(code: &str, path: &str) -> CoreError {
    CoreError::Runtime(format!("{code}: {path} changed outside this transaction"))
}

#[cfg(test)]
mod tests;
