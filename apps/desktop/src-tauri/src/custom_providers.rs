//! Fournisseurs personnalisés (points d'accès compatibles OpenAI à clé) enregistrés par
//! l'interface : identifiant `^[a-z0-9-]{1,32}$` et origine à laquelle la clé est liée, tenus par
//! le cœur dans son propre fichier. Le cerveau ne peut ni en ajouter ni en retirer ;
//! `secrets.get` ne sert la clé que d'un identifiant de cette liste, avec son origine.
//! Fichier illisible ou invalide : aucune clé personnalisée servie.

use std::path::Path;

use ifa_vault::is_custom_provider_slug;
use serde::{Deserialize, Serialize};

use crate::endpoints::normalize_origin;

pub use crate::endpoints::save_json as save;

/// Nom du fichier dans le dossier de données de l'application.
pub const FILE_NAME: &str = "custom-providers.json";
/// Nombre maximal de fournisseurs personnalisés.
pub const MAX_CUSTOM_PROVIDERS: usize = 50;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomProvider {
    pub slug: String,
    /// `schéma://hôte[:port]` : https, ou http sur la boucle locale littérale.
    pub origin: String,
}

/// État de la liste : tant qu'elle n'est pas chargée, aucune clé personnalisée n'est servie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CustomProviders {
    /// Aucun fichier configuré.
    NotLoaded,
    /// Fichier illisible ou invalide.
    Unavailable,
    Loaded(Vec<CustomProvider>),
}

/// Valide la liste choisie dans l'interface : identifiants bien formés et uniques, origines
/// normalisées (une URL complète est acceptée et réduite à son origine). Ordre conservé.
pub fn validate(entries: Vec<CustomProvider>) -> Result<Vec<CustomProvider>, String> {
    let mut out: Vec<CustomProvider> = Vec::new();
    for entry in entries {
        let slug = entry.slug.trim().to_string();
        if !is_custom_provider_slug(&slug) {
            return Err(format!("identifiant de fournisseur invalide : {slug}"));
        }
        if out.iter().any(|e| e.slug == slug) {
            return Err(format!("identifiant de fournisseur en double : {slug}"));
        }
        let origin = normalize_origin(&entry.origin).map_err(|e| format!("{slug} : {e}"))?;
        out.push(CustomProvider { slug, origin });
    }
    if out.len() > MAX_CUSTOM_PROVIDERS {
        return Err(format!(
            "au plus {MAX_CUSTOM_PROVIDERS} fournisseurs personnalisés"
        ));
    }
    Ok(out)
}

/// Fichier absent : liste vide (premier lancement). Illisible, JSON invalide, identifiant ou
/// origine mal formés : indisponible.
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
    match serde_json::from_str::<Vec<CustomProvider>>(&text) {
        Ok(entries)
            if entries.iter().all(|e| {
                is_custom_provider_slug(&e.slug)
                    && normalize_origin(&e.origin).as_deref() == Ok(e.origin.as_str())
            }) =>
        {
            CustomProviders::Loaded(entries)
        }
        _ => {
            log::error!("liste des fournisseurs personnalisés invalide");
            CustomProviders::Unavailable
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cp(slug: &str, origin: &str) -> CustomProvider {
        CustomProvider {
            slug: slug.into(),
            origin: origin.into(),
        }
    }

    #[test]
    fn validate_normalizes_and_refuses_bad_entries() {
        assert_eq!(
            validate(vec![
                cp(" groq ", "https://API.groq.example/openai/v1"),
                cp("lm-1", "http://127.0.0.1:1234/v1")
            ])
            .unwrap(),
            vec![
                cp("groq", "https://api.groq.example"),
                cp("lm-1", "http://127.0.0.1:1234")
            ]
        );
        assert!(validate(vec![cp("Groq", "https://a.test")]).is_err());
        assert!(validate(vec![cp("a/b", "https://a.test")]).is_err());
        assert!(validate(vec![cp("g", "https://a.test"), cp("g", "https://b.test")]).is_err());
        assert!(validate(vec![cp("g", "http://lan.example.test")]).is_err());
        let many: Vec<CustomProvider> = (0..=MAX_CUSTOM_PROVIDERS)
            .map(|i| cp(&format!("p{i}"), "https://a.test"))
            .collect();
        assert!(validate(many).is_err());
    }

    #[test]
    fn save_then_load_roundtrip_fail_closed() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sous").join(FILE_NAME);
        let entries = vec![cp("groq", "https://api.groq.example")];
        save(&file, &entries).unwrap();
        assert_eq!(load(&file), CustomProviders::Loaded(entries));
        assert_eq!(
            load(&dir.path().join("absent.json")),
            CustomProviders::Loaded(vec![])
        );
        std::fs::write(&file, r#"[{"slug":"../db-key","origin":"https://a.test"}]"#).unwrap();
        assert_eq!(load(&file), CustomProviders::Unavailable);
        std::fs::write(&file, r#"[{"slug":"g","origin":"http://evil.example"}]"#).unwrap();
        assert_eq!(load(&file), CustomProviders::Unavailable);
        std::fs::write(&file, r#"["groq"]"#).unwrap();
        assert_eq!(load(&file), CustomProviders::Unavailable);
    }
}
