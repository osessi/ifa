//! Politique d'ouverture de `system.open` sur un chemin : liste blanche par type (première
//! barrière), puis application par défaut sûre et authentique (dernière barrière).

use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use core_foundation::url::CFURL;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::NSWorkspace;
use objc2_foundation::{
    NSBundle, NSNumber, NSString, NSURLContentTypeKey, NSURLIsApplicationKey, NSURLIsPackageKey,
    NSURLResourceKey, NSURL,
};
use objc2_uniform_type_identifiers::UTType;
use security_framework::os::macos::code_signing::{Flags, SecRequirement, SecStaticCode};

use super::system::{invalid, io_error};
use crate::Result;

/// Extensions refusées d'emblée (défense en profondeur, en plus de la liste blanche par type) :
/// ce qu'`open` lancerait ou installerait au lieu de l'afficher, ce qui embarque du code
/// (documents Office à macros, compléments) et ce qui en charge (archives web, listes de lecture,
/// espaces de travail VS Code), liens de tableur (SYLK) et requêtes web ou de données d'Excel.
const LAUNCHABLE_EXTENSIONS: [&str; 60] = [
    "app",
    "command",
    "tool",
    "terminal",
    "term",
    "workflow",
    "action",
    "scpt",
    "scptd",
    "applescript",
    "osax",
    "pkg",
    "mpkg",
    "fileloc",
    "webloc",
    "inetloc",
    "jar",
    "prefpane",
    "saver",
    "mobileconfig",
    "shortcut",
    "configprofile",
    "provisionprofile",
    "jnlp",
    "wflow",
    "oxt",
    "networkconnect",
    "internetconnect",
    "crx",
    "webarchive",
    "m3u",
    "m3u8",
    "pls",
    "rmp",
    "docm",
    "dotm",
    "xlsm",
    "xltm",
    "xlsb",
    "xlam",
    "xla",
    "xll",
    "pptm",
    "potm",
    "ppsm",
    "ppam",
    "ppa",
    "sldm",
    "code-workspace",
    "vsix",
    "slk",
    "sylk",
    "iqy",
    "dqy",
    "rqy",
    "oqy",
    "ole",
    "xlm",
    "xlw",
    "wbk",
];

/// Formats binaires anciens d'Office (macros possibles, sans marque dans l'extension) : jamais
/// ouverts, quelle que soit l'application, seulement montrés dans le Finder.
const REVEAL_ONLY_EXTENSIONS: [&str; 7] = ["doc", "dot", "xls", "xlt", "ppt", "pot", "pps"];

/// Types des mêmes formats, lus sur le fichier.
const REVEAL_ONLY_TYPES: [&str; 7] = [
    "com.microsoft.word.doc",
    "com.microsoft.word.dot",
    "com.microsoft.excel.xls",
    "com.microsoft.excel.xlt",
    "com.microsoft.powerpoint.ppt",
    "com.microsoft.powerpoint.pot",
    "com.microsoft.powerpoint.pps",
];

/// Seules applications auxquelles un RTF (`public.rtf`) est confié : Word y exécuterait des
/// objets incorporés.
const RICH_TEXT_HANDLERS: [&str; 2] = ["com.apple.TextEdit", "com.apple.iWork.Pages"];

/// Types jamais ouverts : code, applications, paquets et paquets de fichiers.
const REFUSED_TYPES: [&str; 5] = [
    "public.executable",
    "com.apple.application",
    "com.apple.bundle",
    "com.apple.package",
    "public.script",
];

/// Types qui se conforment à `public.content` (ou pourraient) mais lancent ou installent quelque
/// chose : profils, raccourcis, sessions Terminal, emplacements Internet, réglages, Java,
/// extensions ; archives web (pages et scripts enregistrés) ; listes de lecture (adresses
/// distantes chargées par le lecteur).
const DENIED_CONTENT_TYPES: [&str; 20] = [
    "com.apple.mobileconfig",
    "com.apple.shortcut",
    "com.apple.terminal.session",
    "com.apple.terminal.settings",
    "com.apple.internet-location",
    "com.apple.web-internet-location",
    "com.apple.file-internet-location",
    "com.apple.inetloc",
    "com.apple.systempreference.prefpane",
    "com.apple.systempreference.screen-saver",
    "com.sun.java-archive",
    "com.apple.configprofile",
    "com.apple.provisionprofile",
    "com.sun.java-web-start",
    "com.apple.shortcuts.workflow-file",
    "org.openoffice.extension",
    "org.chromium.extension",
    "com.apple.preference.network",
    "com.apple.webarchive",
    "public.playlist",
];

/// Applications par défaut auxquelles un document peut être confié (dernière barrière de
/// `system.open`) : lecteurs, éditeurs et navigateurs qui affichent sans installer ni lancer de
/// code. Toute autre application (ou aucune) : l'élément est montré dans le Finder. Chacune doit
/// en plus porter la signature exigée par `signature_requirement`.
pub const SAFE_HANDLERS: [&str; 18] = [
    "com.apple.Preview",
    "com.apple.TextEdit",
    "com.apple.QuickTimePlayerX",
    "com.apple.Music",
    "com.apple.TV",
    "com.apple.iWork.Pages",
    "com.apple.iWork.Numbers",
    "com.apple.iWork.Keynote",
    "com.apple.Safari",
    "com.brave.Browser",
    "com.google.Chrome",
    "org.mozilla.firefox",
    "company.thebrowser.Browser",
    "com.microsoft.edgemac",
    "com.microsoft.Word",
    "com.microsoft.Excel",
    "com.microsoft.Powerpoint",
    "com.microsoft.VSCode",
];

/// Seule application admise pour un dossier ordinaire (ou aucune).
pub(super) const FINDER: &str = "com.apple.finder";

/// iWork, distribué seulement par l'App Store.
const IWORK: [&str; 3] = [
    "com.apple.iWork.Pages",
    "com.apple.iWork.Numbers",
    "com.apple.iWork.Keynote",
];

/// Office, aussi distribué par l'App Store (signature de l'App Store admise, liée à l'identifiant).
const OFFICE: [&str; 3] = [
    "com.microsoft.Word",
    "com.microsoft.Excel",
    "com.microsoft.Powerpoint",
];

/// Seules extensions qu'Office reçoit, et seulement si le contenu est un vrai ZIP.
const OOXML_EXTENSIONS: [&str; 7] = ["docx", "xlsx", "pptx", "dotx", "xltx", "potx", "ppsx"];

/// En-tête local d'un ZIP non vide (`PK\x03\x04`) : début de tout document OOXML.
const ZIP_LOCAL_HEADER: [u8; 4] = *b"PK\x03\x04";

/// Signature de l'App Store (champ de certificat propre à Apple ; les identifiants y sont
/// réservés à leur éditeur).
const MAC_APP_STORE: &str =
    "anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.9] exists";

/// Équipes de développement (champ OU du certificat Developer ID) des applications tierces sûres.
/// Brave, Chrome et VS Code : relevées avec `codesign -dv --verbose=4` ; Firefox (Mozilla), Arc
/// (The Browser Company), Edge et Office (Microsoft) : identifiants publiés par leurs éditeurs.
const VENDOR_TEAMS: [(&str, &str); 9] = [
    ("com.brave.Browser", "KL8N8XSYF4"),
    ("com.google.Chrome", "EQHXZ8M8AV"),
    ("org.mozilla.firefox", "43AQ936H96"),
    ("company.thebrowser.Browser", "S6N382Y83G"),
    ("com.microsoft.edgemac", "UBF8T346G9"),
    ("com.microsoft.Word", "UBF8T346G9"),
    ("com.microsoft.Excel", "UBF8T346G9"),
    ("com.microsoft.Powerpoint", "UBF8T346G9"),
    ("com.microsoft.VSCode", "UBF8T346G9"),
];

/// Exigence de signature (langage des exigences de code) qu'une application sûre doit satisfaire,
/// toujours liée à son identifiant :
/// - applications du système (`com.apple.*` de la liste, Finder) : `anchor apple` ;
/// - iWork (les trois identifiants listés) : `anchor apple` ou signature de l'App Store ;
/// - applications tierces : certificat émis par Apple au nom de l'équipe de l'éditeur ; pour
///   Office, ou signature de l'App Store.
///
/// `None` : identifiant hors liste ou hors de `[A-Za-z0-9.-]` (jamais inséré dans l'exigence).
pub fn signature_requirement(bundle_id: &str) -> Option<String> {
    if bundle_id.is_empty()
        || !bundle_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return None;
    }
    let id = format!("identifier \"{bundle_id}\" and ");
    if IWORK.contains(&bundle_id) {
        return Some(format!("{id}(anchor apple or {MAC_APP_STORE})"));
    }
    if bundle_id == FINDER
        || (bundle_id.starts_with("com.apple.") && SAFE_HANDLERS.contains(&bundle_id))
    {
        return Some(format!("{id}anchor apple"));
    }
    let (_, team) = VENDOR_TEAMS.iter().find(|(v, _)| *v == bundle_id)?;
    let developer = format!("anchor apple generic and certificate leaf[subject.OU] = \"{team}\"");
    Some(if OFFICE.contains(&bundle_id) {
        format!("{id}({developer} or {MAC_APP_STORE})")
    } else {
        format!("{id}{developer}")
    })
}

/// Application par défaut d'un fichier : identifiant de bundle déclaré et emplacement du bundle
/// (dont la signature est vérifiée).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefaultHandler {
    pub bundle_id: String,
    pub app: PathBuf,
}

/// Application par défaut d'un fichier. Injectable : les tests ne consultent jamais
/// LaunchServices.
pub trait HandlerResolver: Send + Sync {
    fn default_handler(&self, path: &Path) -> Option<DefaultHandler>;
}

impl<F: Fn(&Path) -> Option<DefaultHandler> + Send + Sync> HandlerResolver for F {
    fn default_handler(&self, path: &Path) -> Option<DefaultHandler> {
        self(path)
    }
}

/// LaunchServices via `NSWorkspace.URLForApplicationToOpenURL:` : simple lecture, sans invite.
#[derive(Debug, Clone, Copy, Default)]
pub struct LaunchServicesHandlers;

impl HandlerResolver for LaunchServicesHandlers {
    fn default_handler(&self, path: &Path) -> Option<DefaultHandler> {
        let url = NSURL::from_file_path(path)?;
        let app_url = NSWorkspace::sharedWorkspace().URLForApplicationToOpenURL(&url)?;
        let bundle_id = NSBundle::bundleWithURL(&app_url)?
            .bundleIdentifier()?
            .to_string();
        Some(DefaultHandler {
            bundle_id,
            app: app_url.to_file_path()?,
        })
    }
}

/// Contrôle de la signature d'une application. Injectable : les tests n'appellent jamais
/// Security.framework, hors d'un test d'échec sur un dossier temporaire.
pub trait SignatureVerifier: Send + Sync {
    /// Vrai si le bundle `app` porte une signature valide satisfaisant `requirement`.
    fn satisfies(&self, app: &Path, requirement: &str) -> bool;
}

impl<F: Fn(&Path, &str) -> bool + Send + Sync> SignatureVerifier for F {
    fn satisfies(&self, app: &Path, requirement: &str) -> bool {
        self(app, requirement)
    }
}

/// Security.framework : `SecStaticCodeCreateWithPath` puis `SecStaticCodeCheckValidity` avec
/// l'exigence (exécutable principal et ressources du bundle vérifiés, contrôle strict, sans
/// réseau). Lecture seule, sans invite ; toute erreur vaut refus.
#[derive(Debug, Clone, Copy, Default)]
pub struct CodeSignatures;

impl SignatureVerifier for CodeSignatures {
    fn satisfies(&self, app: &Path, requirement: &str) -> bool {
        let Ok(requirement) = SecRequirement::from_str(requirement) else {
            return false;
        };
        let Some(url) = CFURL::from_path(app, true) else {
            return false;
        };
        let Ok(code) = SecStaticCode::from_path(&url, Flags::NONE) else {
            return false;
        };
        code.check_validity(
            Flags::STRICT_VALIDATE | Flags::NO_NETWORK_ACCESS,
            &requirement,
        )
        .is_ok()
    }
}

/// Quatre premiers octets d'un fichier. Injectable : les tests simulent une erreur de lecture.
pub trait HeaderReader: Send + Sync {
    /// `None` : élément qui n'est pas un fichier ordinaire, erreur, ou moins de quatre octets.
    fn first_bytes(&self, path: &Path) -> Option<[u8; 4]>;
}

impl<F: Fn(&Path) -> Option<[u8; 4]> + Send + Sync> HeaderReader for F {
    fn first_bytes(&self, path: &Path) -> Option<[u8; 4]> {
        self(path)
    }
}

/// Lecture directe : `O_NOFOLLOW` (un lien n'est pas suivi), `O_NONBLOCK` (un tube ne bloque
/// pas), puis fichier ordinaire exigé sur le descripteur ouvert.
#[derive(Debug, Clone, Copy, Default)]
pub struct FileHeaders;

impl HeaderReader for FileHeaders {
    fn first_bytes(&self, path: &Path) -> Option<[u8; 4]> {
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .ok()?;
        if !file.metadata().ok()?.is_file() {
            return None;
        }
        let mut bytes = [0u8; 4];
        file.read_exact(&mut bytes).ok()?;
        Some(bytes)
    }
}

/// Word et Excel choisissent le format d'après le contenu, pas l'extension : un fichier OLE,
/// RTF, MHT, XML 2003 ou SYLK renommé en `.docx` y serait ouvert comme tel. Office ne reçoit donc
/// qu'un fichier d'extension OOXML dont le contenu commence par l'en-tête local d'un ZIP.
///
/// Résidus acceptés : le contenu réécrit entre ce contrôle et le lancement (seul un processus
/// local de l'utilisateur, qui a déjà ses droits, le pourrait) ; dans un vrai OOXML, les modèles
/// distants et liens externes, qui relèvent des réglages de sécurité d'Office.
fn genuine_ooxml(path: &Path, headers: &dyn HeaderReader) -> bool {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    OOXML_EXTENSIONS.contains(&ext.as_str()) && headers.first_bytes(path) == Some(ZIP_LOCAL_HEADER)
}

/// Vrai si `handler` est l'application authentique de l'identifiant qu'il déclare (signature
/// conforme à l'exigence propre à cet identifiant).
fn authentic(handler: &DefaultHandler, signatures: &dyn SignatureVerifier) -> bool {
    signature_requirement(&handler.bundle_id)
        .is_some_and(|requirement| signatures.satisfies(&handler.app, &requirement))
}

/// Nature d'un chemin admis par `open_policy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OpenKind {
    /// Dossier ordinaire : ouvert s'il revient au vrai Finder (ou à aucune application).
    Folder,
    /// Document : ouvert seulement si son application par défaut est sûre et authentique.
    Document,
    /// RTF : ouvert seulement dans le vrai TextEdit ou Pages.
    RichText,
    /// Format binaire ancien d'Office : toujours montré, jamais ouvert.
    RevealOnly,
}

/// Comment `open` traite un élément admis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Launch {
    /// `open -- <chemin>` : dossier sans application par défaut (le Finder l'ouvre).
    Default,
    /// `open -a <bundle validé> -- <chemin>` : l'application dont la signature a été vérifiée,
    /// et non celle que LaunchServices désignerait au moment de l'ouverture.
    With(PathBuf),
    /// `open -R -- <chemin>` : montré dans le Finder.
    Reveal,
}

impl OpenKind {
    /// Dernière barrière : l'application par défaut peut-elle recevoir l'élément ? Sinon, il est
    /// seulement montré dans le Finder. Un dossier validé comme revenant au Finder est lui aussi
    /// ouvert par le bundle du Finder vérifié (`open -a`), comme les documents.
    ///
    /// L'ouverture passe par le chemin du bundle validé : un changement d'application par défaut
    /// entre ce contrôle et `open` reste sans effet. Course résiduelle acceptée : le bundle
    /// lui-même remplacé entre la vérification et le lancement, ce qui exige d'écrire dans son
    /// dossier (`/System`, `/Applications`), donc des droits que l'agent n'ajoute pas.
    /// Une application Office validée ne reçoit qu'un vrai OOXML (`genuine_ooxml`).
    pub(super) fn launch(
        self,
        path: &Path,
        handler: Option<&DefaultHandler>,
        signatures: &dyn SignatureVerifier,
        headers: &dyn HeaderReader,
    ) -> Launch {
        let allowed: &[&str] = match self {
            OpenKind::RevealOnly => return Launch::Reveal,
            OpenKind::Folder if handler.is_none() => return Launch::Default,
            OpenKind::Folder => &[FINDER],
            OpenKind::Document => &SAFE_HANDLERS,
            OpenKind::RichText => &RICH_TEXT_HANDLERS,
        };
        match handler {
            Some(h)
                if allowed.contains(&h.bundle_id.as_str())
                    && authentic(h, signatures)
                    && (!OFFICE.contains(&h.bundle_id.as_str())
                        || genuine_ooxml(path, headers)) =>
            {
                Launch::With(h.app.clone())
            }
            _ => Launch::Reveal,
        }
    }
}

/// Valeur booléenne d'une ressource d'URL (`NSURLIsPackageKey`…) ; absente → faux.
fn url_flag(url: &NSURL, key: &NSURLResourceKey) -> bool {
    let mut value: Option<Retained<AnyObject>> = None;
    // SAFETY : la clé est une clé de ressource booléenne ; la valeur rendue est un NSNumber.
    if unsafe { url.getResourceValue_forKey_error(&mut value, key) }.is_err() {
        return false;
    }
    value
        .and_then(|v| v.downcast::<NSNumber>().ok())
        .is_some_and(|n| n.as_bool())
}

/// Type du contenu (`NSURLContentTypeKey`), lu sur le fichier et non déduit de l'extension.
fn url_content_type(url: &NSURL) -> Option<Retained<UTType>> {
    let mut value: Option<Retained<AnyObject>> = None;
    // SAFETY : la valeur rendue pour cette clé est un UTType.
    unsafe { url.getResourceValue_forKey_error(&mut value, NSURLContentTypeKey) }.ok()?;
    value?.downcast::<UTType>().ok()
}

/// Égal à `id` ou s'y conformant. Un identifiant inconnu du système ne vaut que par égalité.
fn conforms(t: &UTType, id: &str) -> bool {
    if t.identifier().to_string() == id {
        return true;
    }
    UTType::typeWithIdentifier(&NSString::from_str(id))
        .is_some_and(|other| t.conformsToType(&other))
}

/// Liste blanche de `system.open` sur un chemin (`path` canonique, liens résolus) :
/// - refus : extension de la liste noire, fichier au bit exécutable, application ou paquet
///   (`isApplication`, `isPackage`), type conforme à `REFUSED_TYPES` ou `DENIED_CONTENT_TYPES`,
///   type inconnu ;
/// - dossier ordinaire (`public.folder`, pas un paquet) : `OpenKind::Folder` ;
/// - fichier : conforme à `public.content` (écarte `dyn.*` et `public.data` nu), sauf un fichier
///   sans extension de type exactement `public.data` (non exécutable, vérifié plus haut).
///
/// Les paquets et bundles (`.prefPane`, `.bundle`…) sont refusés plutôt que montrés : la cible
/// `reveal` reste disponible pour les montrer dans le Finder sans rien lancer.
/// Décision acceptée : les types qu'ouvre un navigateur (`public.html`, `.xhtml`, `.svg`,
/// `.mht`/`.mhtml`, `.xml`) sont admis ; ils s'affichent dans le bac à sable du navigateur, et la
/// liste des applications sûres reste la dernière barrière. Exception décidée à la relecture :
/// les archives web (`com.apple.webarchive`) sont refusées.
///
/// Course résiduelle acceptée : entre ce contrôle et `open`, l'élément peut être remplacé (aucune
/// API ne lie le contrôle à l'ouverture) ; seul un processus local de l'utilisateur, qui a déjà
/// ses droits, pourrait l'exploiter.
pub(super) fn open_policy(path: &Path) -> Result<OpenKind> {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if LAUNCHABLE_EXTENSIONS.contains(&ext.as_str()) {
        return Err(invalid("élément exécutable : utiliser la cible « app »"));
    }
    let meta = std::fs::metadata(path).map_err(io_error)?;
    if meta.is_file() && std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o111 != 0 {
        return Err(invalid("fichier exécutable"));
    }
    let url = NSURL::from_path(path, meta.is_dir(), None)
        .ok_or_else(|| invalid("chemin non représentable"))?;
    // SAFETY : clés de ressource statiques de Foundation.
    let (is_app, is_package) = unsafe {
        (
            url_flag(&url, NSURLIsApplicationKey),
            url_flag(&url, NSURLIsPackageKey),
        )
    };
    if is_app || is_package {
        return Err(invalid(
            "application ou paquet : utiliser « app » ou « reveal »",
        ));
    }
    let t = url_content_type(&url).ok_or_else(|| invalid("type de fichier inconnu"))?;
    if REFUSED_TYPES
        .iter()
        .chain(DENIED_CONTENT_TYPES.iter())
        .any(|id| conforms(&t, id))
    {
        return Err(invalid("type de fichier non autorisé à l'ouverture"));
    }
    if meta.is_dir() {
        return if conforms(&t, "public.folder") {
            Ok(OpenKind::Folder)
        } else {
            Err(invalid("dossier d'un type non autorisé"))
        };
    }
    if REVEAL_ONLY_EXTENSIONS.contains(&ext.as_str())
        || REVEAL_ONLY_TYPES.iter().any(|id| conforms(&t, id))
    {
        return Ok(OpenKind::RevealOnly);
    }
    if conforms(&t, "public.rtf") {
        return Ok(OpenKind::RichText);
    }
    if conforms(&t, "public.content") {
        return Ok(OpenKind::Document);
    }
    if ext.is_empty() && t.identifier().to_string() == "public.data" {
        return Ok(OpenKind::Document);
    }
    Err(invalid("type de fichier non autorisé à l'ouverture"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Chaque exigence se compile (`SecRequirementCreateWithString`, sans accès disque ni invite).
    #[test]
    fn signature_requirements_compile() {
        for id in SAFE_HANDLERS.iter().chain([FINDER].iter()) {
            let requirement = signature_requirement(id).unwrap();
            assert!(
                SecRequirement::from_str(&requirement).is_ok(),
                "{requirement}"
            );
        }
    }

    #[test]
    fn unknown_apple_ids_have_no_requirement() {
        assert_eq!(signature_requirement("com.apple.Terminal"), None);
        assert_eq!(signature_requirement("com.apple.Photos"), None);
        assert_eq!(signature_requirement("com.apple.iBooksX"), None);
    }
}
