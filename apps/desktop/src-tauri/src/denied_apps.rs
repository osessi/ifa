//! Liste des applications interdites tenue par le cœur : son propre fichier, écrit seulement
//! par le cœur quand l'interface l'enregistre. Jamais tirée d'une réponse du cerveau.

use std::path::Path;

/// Nom du fichier dans le dossier de données de l'application.
pub const FILE_NAME: &str = "denied-apps.json";

/// État de la liste : tant qu'elle n'est pas chargée, aucune application n'est ouverte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeniedApps {
    /// Aucun fichier configuré.
    NotLoaded,
    /// Fichier illisible ou invalide.
    Unavailable,
    /// Identifiants de bundle, en minuscules.
    Loaded(Vec<String>),
}

/// Forme d'un identifiant de bundle : au moins deux segments `[A-Za-z0-9-]` séparés par des
/// points, sans suffixe `.app`.
pub fn is_bundle_id(s: &str) -> bool {
    let segments: Vec<&str> = s.split('.').collect();
    segments.len() >= 2
        && !s.to_ascii_lowercase().ends_with(".app")
        && segments.iter().all(|seg| {
            !seg.is_empty() && seg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

/// Fichier absent : liste vide (premier lancement). Illisible, JSON invalide ou entrée qui
/// n'est pas un identifiant de bundle : erreur.
pub fn load(path: &Path) -> DeniedApps {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return DeniedApps::Loaded(Vec::new()),
        Err(e) => {
            log::error!("liste des applications interdites illisible : {e}");
            return DeniedApps::Unavailable;
        }
    };
    match serde_json::from_str::<Vec<String>>(&text) {
        Ok(ids) if ids.iter().all(|id| is_bundle_id(id)) => {
            DeniedApps::Loaded(ids.into_iter().map(|id| id.to_lowercase()).collect())
        }
        _ => {
            log::error!("liste des applications interdites invalide");
            DeniedApps::Unavailable
        }
    }
}

/// Écriture atomique (fichier temporaire voisin puis renommage).
pub fn save(path: &Path, ids: &[String]) -> std::io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    let text = serde_json::to_string(ids).map_err(std::io::Error::other)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_id_shape() {
        for ok in [
            "com.apple.Terminal",
            "org.mozilla.firefox",
            "com.microsoft.VSCode",
            "a-b.c",
        ] {
            assert!(is_bundle_id(ok), "{ok}");
        }
        for bad in [
            "Terminal",
            "Notes.app",
            "com..x",
            ".com.x",
            "com.x.",
            "com.apple Terminal",
            "",
        ] {
            assert!(!is_bundle_id(bad), "{bad}");
        }
    }

    #[test]
    fn save_then_load_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sous").join(FILE_NAME);
        save(&file, &["com.apple.terminal".to_string()]).unwrap();
        assert_eq!(
            load(&file),
            DeniedApps::Loaded(vec!["com.apple.terminal".into()])
        );
        assert_eq!(
            load(&dir.path().join("absent.json")),
            DeniedApps::Loaded(vec![])
        );
        std::fs::write(&file, "[1]").unwrap();
        assert_eq!(load(&file), DeniedApps::Unavailable);
    }
}
