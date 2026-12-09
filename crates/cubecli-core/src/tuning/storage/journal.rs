use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use tempfile::NamedTempFile;

use super::{Journal, MAX_JOURNAL, STATE};
use crate::tuning::files::path_in;
use crate::{CoreError, Result};

pub(crate) fn history_ids(root: &Path) -> Vec<String> {
    let relative = format!("{STATE}/history");
    let Ok(path) = path_in(root, &relative) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(path) else {
        return Vec::new();
    };
    let mut ids: Vec<_> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| {
            entry
                .file_name()
                .to_str()
                .and_then(|name| name.strip_suffix(".json"))
                .map(str::to_owned)
        })
        .filter(|id| history_path(id).is_ok())
        .collect();
    ids.sort();
    ids
}

pub(super) fn history_path(id: &str) -> Result<String> {
    if id.len() != 64
        || !id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(CoreError::Runtime("invalid plan or commit ID".into()));
    }
    Ok(format!("{STATE}/history/{id}.json"))
}

pub(super) fn read_journal(root: &Path, relative: &str) -> Result<Option<Journal>> {
    let path = checked_path(root, relative)?;
    let file = match File::open(&path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(CoreError::io(path, e)),
    };
    if !file
        .metadata()
        .map_err(|e| CoreError::io(&path, e))?
        .is_file()
    {
        return Err(CoreError::Runtime(format!(
            "{relative} is not a regular file"
        )));
    }
    let mut text = String::new();
    file.take(MAX_JOURNAL + 1)
        .read_to_string(&mut text)
        .map_err(|e| CoreError::io(&path, e))?;
    if text.len() as u64 > MAX_JOURNAL {
        return Err(CoreError::Runtime(format!("{relative} is too large")));
    }
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|error| CoreError::Runtime(format!("invalid tuning journal {relative}: {error}")))
}

fn checked_path(root: &Path, relative: &str) -> Result<PathBuf> {
    path_in(root, relative).map_err(|e| CoreError::io(root.join(relative), e))
}

pub(super) fn atomic_write(root: &Path, relative: &str, content: &str) -> Result<()> {
    let path = checked_path(root, relative)?;
    let dir = path.parent().expect("project files have a parent");
    std::fs::create_dir_all(dir).map_err(|e| CoreError::io(dir, e))?;
    let mut staged = NamedTempFile::new_in(dir).map_err(|e| CoreError::io(dir, e))?;
    if let Ok(metadata) = path.metadata() {
        staged
            .as_file()
            .set_permissions(metadata.permissions())
            .map_err(|e| CoreError::io(&path, e))?;
    }
    staged
        .write_all(content.as_bytes())
        .map_err(|e| CoreError::io(&path, e))?;
    staged
        .as_file()
        .sync_all()
        .map_err(|e| CoreError::io(&path, e))?;
    staged
        .persist(&path)
        .map_err(|error| CoreError::io(&path, error.error))?;
    sync_directory(dir)
}

pub(super) fn delete(root: &Path, relative: &str) -> Result<()> {
    let path = checked_path(root, relative)?;
    match std::fs::remove_file(&path) {
        Ok(()) => sync_directory(path.parent().expect("project files have a parent")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(CoreError::io(path, e)),
    }
}

#[cfg(unix)]
fn sync_directory(path: &Path) -> Result<()> {
    File::open(path)
        .and_then(|directory| directory.sync_all())
        .map_err(|e| CoreError::io(path, e))
}

#[cfg(not(unix))]
fn sync_directory(_path: &Path) -> Result<()> {
    Ok(())
}
