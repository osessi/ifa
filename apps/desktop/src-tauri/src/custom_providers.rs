//! Fournisseurs personnalisés (points d'accès compatibles OpenAI à clé) enregistrés par
//! l'interface : identifiants `^[a-z0-9-]{1,32}$` tenus par le cœur dans son propre fichier.
//! Le cerveau ne peut ni en ajouter ni en retirer ; `secrets.get` ne sert la clé que d'un
//! identifiant de cette liste. Fichier illisible ou invalide : aucune clé personnalisée servie.

use std::path::Path;

use ifa_vault::is_custom_provider_slug;

/// Nom du fichier dans le dossier de données de l'application.
pub const FILE_NAME: &str = "custom-providers.json";
/// Nombre maximal de fournisseurs personnalisés.
pub const MAX_CUSTOM_PROVIDERS: usize = 50;

/// État de la liste : tant qu'elle n'est pas chargée, aucune clé personnalisée n'est servie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CustomProviders {
    /// Aucun fichier configuré.
    NotLoaded,
    /// Fichier illisible ou invalide.
    Unavailable,
    Loaded(Vec<String>),
}

/// Valide et dédoublonne la liste choisie dans l'interface (ordre conservé).
pub fn validate(slugs: Vec<String>) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for slug in slugs {
        let slug = slug.trim().to_string();
        if !is_custom_provider_slug(&slug) {
            return Err(format!("identifiant de fournisseur invalide : {slug}"));
        }
        if !out.contains(&slug) {
            out.push(slug);
        }
    }
    if out.len() > MAX_CUSTOM_PROVIDERS {
        return Err(format!(
            "au plus {MAX_CUSTOM_PROVIDERS} fournisseurs personnalisés"
        ));
    }
    Ok(out)
}

/// Fichier absent : liste vide (premier lancement). Illisible, JSON invalide ou identifiant
/// mal formé : indisponible.
pub fn load(path: &Path) -> CustomProviders {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return CustomProviders::Loaded(Vec::new())
        }
        Err(e) => {
            log::error!("liste des fournisseurs personnalisés illisible : {e}");
            return CustomProviders::Unavailable;
        }
    };
    match serde_json::from_str::<Vec<String>>(&text) {
        Ok(slugs) if slugs.iter().all(|s| is_custom_provider_slug(s)) => {
            CustomProviders::Loaded(slugs)
        }
        _ => {
            log::error!("liste des fournisseurs personnalisés invalide");
            CustomProviders::Unavailable
        }
    }
}

/// Écriture atomique (fichier temporaire voisin puis renommage).
pub fn save(path: &Path, slugs: &[String]) -> std::io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    let text = serde_json::to_string(slugs).map_err(std::io::Error::other)?;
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
    fn validate_dedups_and_refuses_bad_slugs() {
        assert_eq!(
            validate(vec!["groq".into(), " groq ".into(), "lm-1".into()]).unwrap(),
            vec!["groq".to_string(), "lm-1".to_string()]
        );
        assert!(validate(vec!["Groq".into()]).is_err());
        assert!(validate(vec!["a/b".into()]).is_err());
        let many: Vec<String> = (0..=MAX_CUSTOM_PROVIDERS)
            .map(|i| format!("p{i}"))
            .collect();
        assert!(validate(many).is_err());
    }

    #[test]
    fn save_then_load_roundtrip_fail_closed() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sous").join(FILE_NAME);
        save(&file, &["groq".to_string()]).unwrap();
        assert_eq!(load(&file), CustomProviders::Loaded(vec!["groq".into()]));
        assert_eq!(
            load(&dir.path().join("absent.json")),
            CustomProviders::Loaded(vec![])
        );
        std::fs::write(&file, r#"["../db-key"]"#).unwrap();
        assert_eq!(load(&file), CustomProviders::Unavailable);
        std::fs::write(&file, "{").unwrap();
        assert_eq!(load(&file), CustomProviders::Unavailable);
    }
}
