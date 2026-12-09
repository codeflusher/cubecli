use serde_json::{Value, json};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Format {
    Legacy,
    Modern,
}

impl Format {
    pub(crate) fn for_version(version: &str) -> Option<Self> {
        match version {
            "1.20.1" => Some(Self::Legacy),
            "26.3" => Some(Self::Modern),
            _ => None,
        }
    }

    pub(crate) fn directory(self) -> &'static str {
        match self {
            Self::Legacy => "recipes",
            Self::Modern => "recipe",
        }
    }

    pub(crate) fn metadata(self) -> String {
        let pack = match self {
            Self::Legacy => json!({"pack_format": 15, "description": "Managed by cubecli tune"}),
            Self::Modern => {
                json!({"min_format": [121, 0], "max_format": [121, 0], "description": "Managed by cubecli tune"})
            }
        };
        pretty(&json!({"pack": pack}))
    }
}

pub(crate) fn pretty(value: &Value) -> String {
    format!(
        "{}\n",
        serde_json::to_string_pretty(value).expect("JSON value serializes")
    )
}

pub(crate) fn valid_id(id: &str) -> bool {
    let Some((namespace, path)) = id.split_once(':') else {
        return false;
    };
    let valid_part = |s: &str| {
        !s.is_empty()
            && s.bytes().all(|b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.')
            })
    };
    id.len() <= 240
        && valid_part(namespace)
        && namespace != "."
        && namespace != ".."
        && path
            .split('/')
            .all(|segment| valid_part(segment) && segment != "." && segment != "..")
}
