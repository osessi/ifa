//! The owner's own choice for the apps the core protects by default (WhatsApp: local only),
//! held by the core in its own file and written only when the settings window saves
//! `privacy.sources`. Never taken from the brain. Missing, unreadable or invalid file: the
//! default (fail closed).

use std::path::Path;

use serde_json::Value;

/// File name in the application data folder.
pub const FILE_NAME: &str = "owner-sources.json";

/// Sources the core holds a default for.
const HELD: [&str; 1] = ["whatsapp"];

/// The owner's choice for one source (`SourcePolicy` in the protocol).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Access {
    Online,
    Local,
    Refuse,
}

/// The owner's choices for the held sources.
pub type Choices = std::collections::BTreeMap<String, Access>;

/// The held sources' entries of a saved `privacy.sources` value (`null` or not a record: back
/// to the defaults). An entry that is not a policy is left out (its default applies).
pub fn from_setting(value: &Value) -> Choices {
    let Some(map) = value.as_object() else {
        return Choices::new();
    };
    HELD.iter()
        .filter_map(|s| {
            let access = serde_json::from_value::<Access>(map.get(*s)?.clone()).ok()?;
            Some((s.to_string(), access))
        })
        .collect()
}

/// Missing file: no choice yet. Unreadable or invalid: no choice (the defaults apply).
pub fn load(path: &Path) -> Choices {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str::<Choices>(&text)
            .map(|c| {
                c.into_iter()
                    .filter(|(k, _)| HELD.contains(&k.as_str()))
                    .collect()
            })
            .unwrap_or_else(|_| {
                log::error!("owner source choices invalid: defaults apply");
                Choices::new()
            }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Choices::new(),
        Err(e) => {
            log::error!("owner source choices unreadable: {e}");
            Choices::new()
        }
    }
}

/// Atomic write (sibling temporary file, then rename).
pub fn save(path: &Path, choices: &Choices) -> std::io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    let text = serde_json::to_string(choices).map_err(std::io::Error::other)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_held_sources_and_valid_policies_are_kept() {
        let c = from_setting(&json!({ "whatsapp": "online", "gmail": "refuse" }));
        assert_eq!(c, Choices::from([("whatsapp".into(), Access::Online)]));
        assert!(from_setting(&json!({ "whatsapp": "wide-open" })).is_empty());
        assert!(from_setting(&json!(null)).is_empty());
        assert!(from_setting(&json!(["whatsapp"])).is_empty());
    }

    #[test]
    fn save_then_load_and_bad_file_is_default() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sub").join(FILE_NAME);
        let c = Choices::from([("whatsapp".into(), Access::Refuse)]);
        save(&file, &c).unwrap();
        assert_eq!(load(&file), c);
        assert!(load(&dir.path().join("absent.json")).is_empty());
        std::fs::write(&file, "{").unwrap();
        assert!(load(&file).is_empty());
        std::fs::write(&file, r#"{"gmail":"online"}"#).unwrap();
        assert!(load(&file).is_empty());
    }
}
