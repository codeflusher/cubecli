use std::io::{Cursor, Read, Seek};

use serde_json::Value;
use zip::ZipArchive;

use super::resources::{Resources, resource_id};
use crate::tuning::files::MAX_TEXT;

const MAX_BUNDLED_JAR: u64 = 128 * 1024 * 1024;

impl Resources {
    pub(super) fn read_archive(
        &mut self,
        file: impl Read + Seek,
        source: &str,
        owner: &str,
        version: Option<&str>,
        nested: bool,
    ) {
        let Ok(mut archive) = ZipArchive::new(file) else {
            return;
        };
        let matched_version = version.is_none_or(|version| {
            let Ok(file) = archive.by_name("version.json") else {
                return false;
            };
            let mut text = String::new();
            if file.take(MAX_TEXT).read_to_string(&mut text).is_err() {
                return false;
            }
            serde_json::from_str::<Value>(&text)
                .ok()
                .is_some_and(|value| value.get("id").and_then(Value::as_str) == Some(version))
        });
        let names: Vec<_> = archive
            .file_names()
            .filter_map(Result::ok)
            .filter(|name| {
                name.starts_with("data/")
                    || (nested && name.starts_with("META-INF/versions/") && name.ends_with(".jar"))
            })
            .map(std::borrow::Cow::into_owned)
            .collect();
        for name in names {
            if name.ends_with(".jar") && name.starts_with("META-INF/versions/") {
                if let Ok(entry) = archive.by_name(&name) {
                    if entry.size() <= MAX_BUNDLED_JAR {
                        let mut bytes = Vec::new();
                        if entry
                            .take(MAX_BUNDLED_JAR + 1)
                            .read_to_end(&mut bytes)
                            .is_ok()
                            && bytes.len() as u64 <= MAX_BUNDLED_JAR
                        {
                            self.read_archive(Cursor::new(bytes), source, owner, version, false);
                        }
                    }
                }
                continue;
            }
            if !matched_version {
                continue;
            }
            let Some((id, kind)) = resource_id(&name) else {
                continue;
            };
            if kind == "tag" {
                self.tags.insert(id);
                continue;
            }
            let Ok(entry) = archive.by_name(&name) else {
                continue;
            };
            let mut text = String::new();
            if entry.take(MAX_TEXT + 1).read_to_string(&mut text).is_ok()
                && text.len() as u64 <= MAX_TEXT
            {
                self.add_recipe(
                    id,
                    source.to_string(),
                    owner,
                    &text,
                    version.is_some(),
                    false,
                );
            }
        }
    }
}
