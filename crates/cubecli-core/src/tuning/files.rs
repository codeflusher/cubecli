use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use serde_json::{Value, json};
use toml_edit::{DocumentMut, TableLike};

use crate::pack::safe_rel_path;

pub(super) const MAX_TEXT: u64 = 2 * 1024 * 1024;

pub(crate) fn path_in(root: &Path, relative: &str) -> io::Result<PathBuf> {
    let relative_path = safe_rel_path(relative)
        .filter(|p| p.components().all(|c| matches!(c, Component::Normal(_))))
        .ok_or_else(|| io::Error::other(format!("invalid project path {relative}")))?;
    let mut path = root.to_owned();
    for component in relative_path.components() {
        path.push(component);
        match path.symlink_metadata() {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(io::Error::other(format!("symbolic link in {relative}")));
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(path)
}

pub(super) fn optional_text(root: &Path, relative: &str) -> io::Result<Option<String>> {
    let path = path_in(root, relative)?;
    match std::fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => {
            return Err(io::Error::other(format!(
                "{relative} is not a regular file"
            )));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    }
    let file = std::fs::File::open(&path)?;
    let mut text = String::new();
    file.take(MAX_TEXT + 1).read_to_string(&mut text)?;
    if text.len() as u64 > MAX_TEXT {
        return Err(io::Error::other(format!("{relative} exceeds 2 MiB")));
    }
    Ok(Some(text))
}

pub(super) fn sensitive(key: &[String]) -> bool {
    key.iter().any(|part| {
        let compact: String = part
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .collect::<String>()
            .to_ascii_lowercase();
        [
            "password",
            "passwd",
            "secret",
            "token",
            "apikey",
            "credential",
            "privatekey",
            "accesskey",
        ]
        .iter()
        .any(|word| compact.contains(word))
    })
}

pub(super) fn scalar_edit(current: &Value, value: &Value) -> Result<(), String> {
    let same_type = match current {
        Value::Bool(_) => value.is_boolean(),
        Value::String(_) => value.is_string(),
        Value::Number(n) if n.is_i64() => value.as_i64().is_some(),
        Value::Number(_) => value.is_number(),
        _ => false,
    };
    if same_type {
        Ok(())
    } else {
        Err("value must keep its scalar type".into())
    }
}

pub(super) fn settings(path: &str, text: &str) -> Result<Vec<(Vec<String>, Value)>, String> {
    if path.ends_with(".toml") {
        let doc = text
            .parse::<DocumentMut>()
            .map_err(|_| "invalid TOML".to_string())?;
        let mut rows = Vec::new();
        visit(doc.as_table(), &mut Vec::new(), &mut rows);
        Ok(rows)
    } else {
        Ok(properties(text)?
            .into_iter()
            .map(|(key, value, _)| (vec![key], value))
            .collect())
    }
}

fn visit(table: &dyn TableLike, prefix: &mut Vec<String>, rows: &mut Vec<(Vec<String>, Value)>) {
    for (name, entry) in table.iter() {
        prefix.push(name.into());
        if let Some(table) = entry.as_table_like() {
            visit(table, prefix, rows);
        } else if let Some(value) = entry.as_value() {
            let value = match value {
                toml_edit::Value::String(v) => Some(json!(v.value())),
                toml_edit::Value::Integer(v) => Some(json!(v.value())),
                toml_edit::Value::Float(v) if v.value().is_finite() => Some(json!(v.value())),
                toml_edit::Value::Boolean(v) => Some(json!(v.value())),
                _ => None,
            };
            if let Some(value) = value {
                rows.push((prefix.clone(), value));
            }
        }
        prefix.pop();
    }
}

pub(super) fn replace_setting(
    path: &str,
    text: &str,
    key: &[String],
    old: &Value,
    new: &Value,
) -> Result<String, String> {
    scalar_edit(old, new)?;
    if path.ends_with(".toml") {
        let mut doc = text
            .parse::<DocumentMut>()
            .map_err(|_| "invalid TOML".to_string())?;
        let (last, prefix) = key.split_last().ok_or("missing key")?;
        let mut table: &mut dyn TableLike = doc.as_table_mut();
        for part in prefix {
            table = table
                .get_mut(part)
                .and_then(toml_edit::Item::as_table_like_mut)
                .ok_or("missing section")?;
        }
        let current = table
            .get_mut(last)
            .and_then(toml_edit::Item::as_value_mut)
            .ok_or("missing value")?;
        let mut value = match new {
            Value::String(s) => toml_edit::Value::from(s.as_str()),
            Value::Bool(b) => toml_edit::Value::from(*b),
            Value::Number(n) if old.as_i64().is_some() => {
                toml_edit::Value::from(n.as_i64().ok_or("invalid TOML integer")?)
            }
            Value::Number(n) => toml_edit::Value::from(n.as_f64().ok_or("invalid TOML float")?),
            _ => return Err("unsupported TOML value".into()),
        };
        *value.decor_mut() = current.decor().clone();
        *current = value;
        return Ok(doc.to_string());
    }

    let [key] = key else {
        return Err("properties keys are flat".into());
    };
    let (_, _, range) = properties(text)?
        .into_iter()
        .find(|(k, _, _)| k == key)
        .ok_or("missing properties key")?;
    let value = new
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| new.to_string());
    if !value
        .bytes()
        .all(|b| (b' '..=b'~').contains(&b) && b != b'\\')
        || value.trim_start() != value
    {
        return Err(
            "this properties editor needs an unescaped ASCII value without leading spaces".into(),
        );
    }
    let mut changed = text.to_owned();
    changed.replace_range(range, &value);
    Ok(changed)
}

fn properties(text: &str) -> Result<Vec<(String, Value, std::ops::Range<usize>)>, String> {
    let mut rows = Vec::new();
    let mut keys = std::collections::BTreeSet::new();
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let start = offset;
        offset += line.len();
        let body = line.trim_end_matches(['\r', '\n']);
        let trimmed = body.trim_start_matches([' ', '\t', '\x0c']);
        if trimmed.is_empty() || trimmed.starts_with(['#', '!']) {
            continue;
        }
        if trimmed.contains('\\') || !trimmed.is_ascii() {
            return Err("escaped or non-ASCII properties need a format-specific adapter".into());
        }
        let separator = trimmed
            .find(['=', ':', ' ', '\t', '\x0c'])
            .unwrap_or(trimmed.len());
        let key = &trimmed[..separator];
        if key.is_empty() || !keys.insert(key) {
            return Err("empty or duplicate properties key".into());
        }
        let rest = trimmed[separator..].trim_start_matches([' ', '\t', '\x0c']);
        let value = rest
            .strip_prefix(['=', ':'])
            .unwrap_or(rest)
            .trim_start_matches([' ', '\t', '\x0c']);
        if separator == trimmed.len() {
            // A valueless key needs a separator to be added before it can be edited.
            continue;
        }
        let parsed = match value {
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            _ => value
                .parse::<i64>()
                .ok()
                .map(|v| json!(v))
                .or_else(|| {
                    value
                        .parse::<f64>()
                        .ok()
                        .filter(|v| v.is_finite())
                        .map(|v| json!(v))
                })
                .unwrap_or_else(|| json!(value)),
        };
        rows.push((
            key.to_owned(),
            parsed,
            (start + body.len() - value.len())..(start + body.len()),
        ));
    }
    Ok(rows)
}
