//! Catalogue des applications installées : bundles `.app` des dossiers d'applications (et d'un
//! niveau de sous-dossier, comme Utilitaires), lus sans lancer quoi que ce soit.

use std::path::{Path, PathBuf};

use objc2_foundation::{NSBundle, NSFileManager, NSString};

use crate::AppEntry;

pub trait AppCatalog: Send + Sync {
    /// Applications trouvées sous `roots`, dans l'ordre des dossiers.
    fn entries(&self, roots: &[PathBuf]) -> Vec<AppEntry>;
}

impl<F: Fn() -> Vec<AppEntry> + Send + Sync> AppCatalog for F {
    fn entries(&self, _roots: &[PathBuf]) -> Vec<AppEntry> {
        self()
    }
}

/// Forme NFC (le système de fichiers peut rendre des noms décomposés).
pub(crate) fn nfc(s: &str) -> String {
    NSString::from_str(s)
        .precomposedStringWithCanonicalMapping()
        .to_string()
}

fn is_app(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("app"))
}

fn sorted_children(dir: &Path) -> Vec<PathBuf> {
    let mut children: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|it| it.filter_map(|e| e.ok().map(|e| e.path())).collect())
        .unwrap_or_default();
    children.sort();
    children
}

/// Lecture réelle : NSBundle (identifiant) et NSFileManager (nom affiché localisé).
pub struct InstalledApps;

impl InstalledApps {
    fn entry(root: &Path, app: &Path) -> Option<AppEntry> {
        // Un lien vers un bundle situé ailleurs n'est pas retenu.
        let real = app.canonicalize().ok()?;
        let real_root = root.canonicalize().ok()?;
        if !real.starts_with(&real_root) {
            return None;
        }
        let path_str = NSString::from_str(real.to_str()?);
        let bundle_id = NSBundle::bundleWithPath(&path_str)?
            .bundleIdentifier()?
            .to_string();
        let display_name = nfc(&NSFileManager::defaultManager()
            .displayNameAtPath(&path_str)
            .to_string());
        Some(AppEntry {
            path: real,
            bundle_id,
            display_name,
        })
    }
}

impl AppCatalog for InstalledApps {
    fn entries(&self, roots: &[PathBuf]) -> Vec<AppEntry> {
        let mut out = Vec::new();
        for root in roots {
            for child in sorted_children(root) {
                if is_app(&child) {
                    out.extend(Self::entry(root, &child));
                } else if child.is_dir() {
                    for sub in sorted_children(&child) {
                        if is_app(&sub) {
                            out.extend(Self::entry(root, &sub));
                        }
                    }
                }
            }
        }
        out
    }
}
