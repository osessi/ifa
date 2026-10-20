//! Ce que le cœur offre au cerveau (`secrets.get`, `system.*`, `auth.biometric`,
//! `hardware.probe`) et gestion des clés d'API des fournisseurs.
//!
//! Les clés vivent uniquement dans le coffre système. Rien ici ne les journalise ni ne les renvoie
//! à l'interface : celle-ci ne connaît que « présente / absente ».

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use ifa_platform::{
    BiometricUnlock, HardwareProbe, MediaAction, OpenTarget, PlatformError, Player, SearchKind,
    SearchQuery, SystemControl, VolumeAction,
};
use ifa_vault::{provider_key_entry, Vault, PROVIDERS};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use zeroize::Zeroize;

use crate::approvals::{action_digest, Approvals, APPROVAL_TTL};
use crate::brain::{InboundError, InboundHandler};

/// Code JSON-RPC : le cerveau demande un secret hors de la liste blanche.
pub const SECRET_NOT_ALLOWED: i64 = -32010;

const KEY_MIN_LEN: usize = 8;
const KEY_MAX_LEN: usize = 512;

/// Codes JSON-RPC des échecs du système (`PlatformError`).
pub const PLATFORM_INVALID: i64 = -32020;
pub const PLATFORM_NOT_FOUND: i64 = -32021;
pub const PLATFORM_UNSUPPORTED: i64 = -32022;
pub const PLATFORM_FAILED: i64 = -32023;
/// Code JSON-RPC : opération irréversible sans jeton d'approbation valide pour cette action.
pub const APPROVAL_REQUIRED: i64 = -32024;

/// Longueur maximale de la raison affichée dans l'invite d'authentification.
const REASON_MAX_CHARS: usize = 200;
/// Longueur maximale d'un nom d'élément cité dans l'invite.
const NAME_MAX_CHARS: usize = 80;

/// Requêtes du cerveau vers le cœur.
pub struct CoreApi {
    vault: Arc<dyn Vault>,
    system: Arc<dyn SystemControl>,
    biometric: Arc<dyn BiometricUnlock>,
    hardware: Arc<dyn HardwareProbe>,
    approvals: Approvals,
}

fn invalid_params() -> InboundError {
    InboundError {
        code: -32602,
        message: "Invalid params".into(),
    }
}

fn parse<T: DeserializeOwned>(params: Value) -> Result<T, InboundError> {
    serde_json::from_value(params).map_err(|_| invalid_params())
}

fn platform_error(e: PlatformError) -> InboundError {
    let code = match e {
        PlatformError::InvalidInput(_) => PLATFORM_INVALID,
        PlatformError::NotFound => PLATFORM_NOT_FOUND,
        PlatformError::Unsupported => PLATFORM_UNSUPPORTED,
        PlatformError::Timeout | PlatformError::Failed(_) => PLATFORM_FAILED,
    };
    InboundError {
        code,
        message: e.to_string(),
    }
}

/// Les appels au système bloquent le fil (commandes, invite Touch ID) : hors du runtime.
async fn blocking<T: Serialize + Send + 'static>(
    f: impl FnOnce() -> Result<T, PlatformError> + Send + 'static,
) -> Result<Value, InboundError> {
    let value = tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| InboundError::internal())?
        .map_err(platform_error)?;
    serde_json::to_value(value).map_err(|_| InboundError::internal())
}

fn ok() -> Value {
    json!({ "ok": true })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum VolumeParam {
    Get,
    Set,
    Up,
    Down,
    Mute,
    Unmute,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum MediaParam {
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
    PlayQuery,
}

impl CoreApi {
    /// Coffre fourni ; système, biométrie et matériel de la plateforme courante.
    #[cfg(not(test))]
    pub fn new(vault: Arc<dyn Vault>) -> Self {
        Self::with_platform(
            vault,
            Arc::from(ifa_platform::default_system()),
            Arc::from(ifa_platform::default_biometric()),
            Arc::from(ifa_platform::default_hardware()),
        )
    }

    /// En test, jamais le vrai système : aucun test ne peut lancer `open`, `osascript` ni
    /// afficher Touch ID par cette voie.
    #[cfg(test)]
    pub fn new(vault: Arc<dyn Vault>) -> Self {
        Self::with_platform(
            vault,
            Arc::new(ifa_platform::UnsupportedSystem),
            Arc::new(ifa_platform::UnsupportedBiometric),
            Arc::new(ifa_platform::BasicHardware),
        )
    }

    pub fn with_platform(
        vault: Arc<dyn Vault>,
        system: Arc<dyn SystemControl>,
        biometric: Arc<dyn BiometricUnlock>,
        hardware: Arc<dyn HardwareProbe>,
    ) -> Self {
        Self {
            vault,
            system,
            biometric,
            hardware,
            approvals: Approvals::new(APPROVAL_TTL),
        }
    }

    async fn system_call(&self, method: &str, params: Value) -> Result<Value, InboundError> {
        let sys = self.system.clone();
        match method {
            "system.open" => {
                #[derive(Deserialize)]
                struct P {
                    target: OpenTarget,
                }
                let P { target } = parse(params)?;
                let revealed = blocking(move || {
                    sys.open(&target)
                        .map(|outcome| outcome == ifa_platform::OpenOutcome::Revealed)
                })
                .await?;
                Ok(json!({ "ok": true, "revealed": revealed }))
            }
            "system.search" => {
                #[derive(Deserialize)]
                struct P {
                    query: String,
                    kind: SearchKind,
                    limit: usize,
                }
                let P { query, kind, limit } = parse(params)?;
                let q = SearchQuery { query, kind, limit };
                let items = blocking(move || sys.search(&q)).await?;
                Ok(json!({ "items": items }))
            }
            "system.volume" => {
                #[derive(Deserialize)]
                struct P {
                    action: VolumeParam,
                    level: Option<u8>,
                }
                let P { action, level } = parse(params)?;
                let action = match action {
                    VolumeParam::Get => VolumeAction::Get,
                    VolumeParam::Set => VolumeAction::Set(level.ok_or_else(|| {
                        platform_error(PlatformError::InvalidInput("niveau manquant".into()))
                    })?),
                    VolumeParam::Up => VolumeAction::Up,
                    VolumeParam::Down => VolumeAction::Down,
                    VolumeParam::Mute => VolumeAction::Mute,
                    VolumeParam::Unmute => VolumeAction::Unmute,
                };
                blocking(move || sys.volume(action)).await
            }
            "system.media" => {
                #[derive(Deserialize)]
                struct P {
                    player: Player,
                    action: MediaParam,
                    query: Option<String>,
                }
                let P {
                    player,
                    action,
                    query,
                } = parse(params)?;
                let action = match action {
                    MediaParam::Play => MediaAction::Play,
                    MediaParam::Pause => MediaAction::Pause,
                    MediaParam::Toggle => MediaAction::Toggle,
                    MediaParam::Next => MediaAction::Next,
                    MediaParam::Previous => MediaAction::Previous,
                    MediaParam::PlayQuery => MediaAction::PlayQuery(query.ok_or_else(|| {
                        platform_error(PlatformError::InvalidInput("recherche manquante".into()))
                    })?),
                };
                blocking(move || sys.media(player, action)).await?;
                Ok(ok())
            }
            "system.trash" => {
                #[derive(Deserialize)]
                struct P {
                    path: String,
                    approval: Option<String>,
                }
                let P { path, approval } = parse(params)?;
                // Jeton consommé avant tout appel au système, même si la corbeille échoue ensuite.
                let digest = trash_digest(&path);
                if !approval.is_some_and(|t| self.approvals.consume(&t, digest)) {
                    return Err(InboundError {
                        code: APPROVAL_REQUIRED,
                        message: "approbation requise".into(),
                    });
                }
                let path = std::path::PathBuf::from(path);
                let trashed = blocking(move || sys.trash(&path)).await?;
                Ok(json!({ "trashedPath": trashed }))
            }
            "system.move" => {
                #[derive(Deserialize)]
                struct P {
                    from: std::path::PathBuf,
                    to: std::path::PathBuf,
                }
                let P { from, to } = parse(params)?;
                blocking(move || sys.move_item(&from, &to)).await?;
                Ok(ok())
            }
            _ => Err(InboundError::method_not_found()),
        }
    }

    /// `{reason}` : texte libre, simple oui/non sans jeton. `{action}` : le cœur rédige l'invite
    /// à partir de l'action structurée et, si l'utilisateur accepte, rend un jeton lié à elle.
    async fn auth_biometric(&self, params: Value) -> Result<Value, InboundError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Action {
            tool: String,
            params: Value,
        }
        #[derive(Deserialize)]
        struct P {
            reason: Option<String>,
            action: Option<Action>,
        }
        let (reason, digest) = match parse::<P>(params)? {
            P {
                reason: Some(reason),
                action: None,
            } => {
                let len = reason.chars().count();
                if len == 0 || len > REASON_MAX_CHARS {
                    return Err(platform_error(PlatformError::InvalidInput(
                        "raison vide ou trop longue".into(),
                    )));
                }
                (reason, None)
            }
            P {
                reason: None,
                action: Some(Action { tool, params }),
            } => {
                let (reason, digest) = describe_action(&tool, params)?;
                (reason, Some(digest))
            }
            _ => return Err(invalid_params()),
        };
        let biometric = self.biometric.clone();
        let ok = blocking(move || biometric.authenticate(&reason))
            .await?
            .as_bool()
            .unwrap_or(false);
        match digest {
            Some(digest) if ok => Ok(json!({ "ok": true, "token": self.approvals.issue(digest) })),
            _ => Ok(json!({ "ok": ok })),
        }
    }

    async fn hardware_probe(&self) -> Result<Value, InboundError> {
        let hardware = self.hardware.clone();
        blocking(move || Ok(hardware.probe())).await
    }

    async fn secrets_get(&self, params: Value) -> Result<Value, InboundError> {
        #[derive(Deserialize)]
        struct Params {
            name: String,
        }
        let Params { name } = parse(params)?;
        if !is_provider_entry(&name) {
            return Err(InboundError {
                code: SECRET_NOT_ALLOWED,
                message: "secret non autorisé".into(),
            });
        }
        // Le trousseau système bloque le fil : hors du runtime asynchrone.
        let vault = self.vault.clone();
        let stored = tokio::task::spawn_blocking(move || vault.get(&name))
            .await
            .map_err(|_| InboundError::internal())?
            .map_err(|e| {
                log::error!("lecture d'un secret impossible : {e}");
                InboundError::internal()
            })?;
        let value = match stored {
            // Les octets passent dans la chaîne sans copie ; en cas d'échec ils sont effacés.
            Some(mut bytes) => match String::from_utf8(std::mem::take(&mut bytes)) {
                Ok(text) => Value::String(text),
                Err(e) => {
                    e.into_bytes().zeroize();
                    return Err(InboundError::internal());
                }
            },
            None => Value::Null,
        };
        Ok(json!({ "value": value }))
    }
}

fn trash_digest(path: &str) -> crate::approvals::ActionDigest {
    action_digest("system.trash", &json!({ "path": path }))
}

/// Nom affichable : sans caractère de contrôle, borné.
fn display_name(s: &str) -> String {
    let clean: String = s.chars().filter(|c| !c.is_control()).collect();
    if clean.chars().count() > NAME_MAX_CHARS {
        let cut: String = clean.chars().take(NAME_MAX_CHARS - 1).collect();
        format!("{cut}…")
    } else {
        clean
    }
}

/// Texte de l'invite et empreinte d'une action approuvable. Seules les actions connues du cœur
/// sont acceptées, avec exactement leurs paramètres.
fn describe_action(
    tool: &str,
    params: Value,
) -> Result<(String, crate::approvals::ActionDigest), InboundError> {
    match tool {
        "system.trash" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct P {
                path: String,
            }
            let P { path } = parse(params)?;
            let p = std::path::Path::new(&path);
            let name = p
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|_| p.is_absolute())
                .ok_or_else(|| {
                    platform_error(PlatformError::InvalidInput("chemin invalide".into()))
                })?;
            let parent = p
                .parent()
                .and_then(|d| d.file_name())
                .and_then(|n| n.to_str())
                .map(|d| format!(" (dossier {})", display_name(d)))
                .unwrap_or_default();
            let reason = format!(
                "Ifa veut mettre à la corbeille « {} »{parent}",
                display_name(name)
            );
            let reason: String = reason.chars().take(REASON_MAX_CHARS).collect();
            Ok((reason, trash_digest(&path)))
        }
        _ => Err(platform_error(PlatformError::InvalidInput(
            "action non approuvable".into(),
        ))),
    }
}

/// Seuls les noms d'entrée rendus par `provider_key_entry` sont servis.
fn is_provider_entry(name: &str) -> bool {
    PROVIDERS
        .iter()
        .any(|p| provider_key_entry(p).as_deref() == Some(name))
}

#[async_trait]
impl InboundHandler for CoreApi {
    async fn request(&self, method: &str, params: Value) -> Result<Value, InboundError> {
        match method {
            "secrets.get" => self.secrets_get(params).await,
            "auth.biometric" => self.auth_biometric(params).await,
            "hardware.probe" => self.hardware_probe().await,
            m if m.starts_with("system.") => self.system_call(m, params).await,
            _ => Err(InboundError::method_not_found()),
        }
    }

    fn notify(&self, method: &str, _params: Value) {
        log::debug!("notification du cerveau ignorée : {method}");
    }
}

/// Clé rognée, 8 à 512 caractères, ASCII imprimable sans espace, ni `"` ni `\\`
/// (la valeur reste ainsi identique une fois sérialisée en JSON, donc masquable telle quelle).
/// Les messages d'erreur ne citent jamais la clé.
pub fn validate_provider_key(key: &str) -> Result<String, String> {
    let key = key.trim();
    if key.len() < KEY_MIN_LEN || key.len() > KEY_MAX_LEN {
        return Err(format!(
            "la clé doit faire entre {KEY_MIN_LEN} et {KEY_MAX_LEN} caractères"
        ));
    }
    if !key
        .bytes()
        .all(|b| b.is_ascii_graphic() && b != b'"' && b != b'\\')
    {
        return Err("la clé contient des caractères non autorisés".into());
    }
    Ok(key.to_owned())
}

fn entry_for(provider: &str) -> Result<String, String> {
    provider_key_entry(provider).ok_or_else(|| "fournisseur inconnu".to_string())
}

/// Enregistre la clé ; rend le nom de l'entrée (à signaler au cerveau).
pub fn set_provider_key(vault: &dyn Vault, provider: &str, key: &str) -> Result<String, String> {
    let entry = entry_for(provider)?;
    let mut key = validate_provider_key(key)?;
    let res = vault.set(&entry, key.as_bytes());
    key.zeroize();
    res.map_err(|e| e.to_string())?;
    Ok(entry)
}

/// Supprime la clé (absente = succès) ; rend le nom de l'entrée.
pub fn delete_provider_key(vault: &dyn Vault, provider: &str) -> Result<String, String> {
    let entry = entry_for(provider)?;
    vault.delete(&entry).map_err(|e| e.to_string())?;
    Ok(entry)
}

/// Présence de chaque clé, sans jamais en exposer la valeur.
pub fn provider_keys_status(vault: &dyn Vault) -> HashMap<String, bool> {
    PROVIDERS
        .iter()
        .map(|p| {
            let present = provider_key_entry(p)
                .map(|entry| match vault.get(&entry) {
                    Ok(Some(mut bytes)) => {
                        bytes.zeroize();
                        true
                    }
                    _ => false,
                })
                .unwrap_or(false);
            (p.to_string(), present)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ifa_platform::{
        FakeBiometric, FoundItem, HardwareInfo, MediaAction, OpenOutcome, OpenTarget, Player,
        SearchQuery, VolumeAction, VolumeState,
    };
    use ifa_vault::MemoryVault;
    use serde_json::json;

    fn api_with(vault: Arc<MemoryVault>) -> CoreApi {
        CoreApi::new(vault)
    }

    #[tokio::test]
    async fn secrets_get_refuses_db_key() {
        let vault = Arc::new(MemoryVault::new());
        vault.set("db-key", b"super-secret-db-key").unwrap();
        let api = api_with(vault);
        let err = api
            .request("secrets.get", json!({ "name": "db-key" }))
            .await
            .unwrap_err();
        assert_eq!(err.code, -32010);
        assert_eq!(err.message, "secret non autorisé");
        let err = api
            .request("secrets.get", json!({ "name": "voiceprint" }))
            .await
            .unwrap_err();
        assert_eq!(err.code, -32010);
    }

    #[tokio::test]
    async fn secrets_get_returns_provider_key_or_null() {
        let vault = Arc::new(MemoryVault::new());
        vault
            .set("provider.anthropic.api_key", b"sk-ant-xyz")
            .unwrap();
        let api = api_with(vault);
        let got = api
            .request(
                "secrets.get",
                json!({ "name": "provider.anthropic.api_key" }),
            )
            .await
            .unwrap();
        assert_eq!(got, json!({ "value": "sk-ant-xyz" }));
        let none = api
            .request("secrets.get", json!({ "name": "provider.openai.api_key" }))
            .await
            .unwrap();
        assert_eq!(none, json!({ "value": null }));
    }

    #[tokio::test]
    async fn unknown_method_and_bad_params() {
        let api = api_with(Arc::new(MemoryVault::new()));
        assert_eq!(
            api.request("system.nope", json!({}))
                .await
                .unwrap_err()
                .code,
            -32601
        );
        assert_eq!(
            api.request("system.open", json!({}))
                .await
                .unwrap_err()
                .code,
            -32602
        );
        assert_eq!(
            api.request("secrets.get", json!({ "name": 3 }))
                .await
                .unwrap_err()
                .code,
            -32602
        );
    }

    #[test]
    fn key_validation() {
        assert_eq!(
            validate_provider_key("  sk-abcdefgh \n").unwrap(),
            "sk-abcdefgh"
        );
        assert!(validate_provider_key("short").is_err());
        assert!(validate_provider_key(&"a".repeat(513)).is_err());
        assert!(validate_provider_key(&"a".repeat(512)).is_ok());
        assert!(validate_provider_key("abcd efgh").is_err());
        assert!(validate_provider_key("clé-abcdefgh").is_err());
        // Ni guillemet ni barre oblique inverse : la valeur reste identique une fois en JSON.
        assert!(validate_provider_key("sk-abc\"defgh").is_err());
        assert!(validate_provider_key("sk-abc\\defgh").is_err());
    }

    #[test]
    fn errors_never_quote_the_key() {
        let vault = MemoryVault::new();
        let key = "sk-abc\"defgh-very-secret";
        for err in [
            set_provider_key(&vault, "openai", key).unwrap_err(),
            set_provider_key(&vault, "nope", key).unwrap_err(),
            set_provider_key(&vault, "openai", &"x".repeat(600)).unwrap_err(),
        ] {
            assert!(!err.contains("very-secret"), "{err}");
            assert!(!err.contains("xxxxxxxx"), "{err}");
        }
    }

    #[tokio::test]
    async fn secrets_get_invalid_utf8_is_internal_error() {
        let vault = Arc::new(MemoryVault::new());
        vault
            .set("provider.openai.api_key", &[0xff, 0xfe, 0x00])
            .unwrap();
        let err = api_with(vault)
            .request("secrets.get", json!({ "name": "provider.openai.api_key" }))
            .await
            .unwrap_err();
        assert_eq!(err.code, -32603);
    }

    /// Coffre dont la lecture bloque le fil (comme le trousseau système).
    struct SlowVault;

    impl Vault for SlowVault {
        fn get(&self, _name: &str) -> Result<Option<Vec<u8>>, ifa_vault::VaultError> {
            std::thread::sleep(std::time::Duration::from_millis(300));
            Ok(Some(b"sk-slow-abcdefgh".to_vec()))
        }
        fn set(&self, _name: &str, _value: &[u8]) -> Result<(), ifa_vault::VaultError> {
            Ok(())
        }
        fn delete(&self, _name: &str) -> Result<(), ifa_vault::VaultError> {
            Ok(())
        }
    }

    /// Runtime à un seul fil : une lecture bloquante en ligne figerait le minuteur.
    #[tokio::test]
    async fn secrets_get_does_not_block_the_runtime() {
        let api = Arc::new(CoreApi::new(Arc::new(SlowVault)));
        let pending = tokio::spawn({
            let api = api.clone();
            async move {
                api.request("secrets.get", json!({ "name": "provider.openai.api_key" }))
                    .await
            }
        });
        let start = std::time::Instant::now();
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        assert!(
            start.elapsed() < std::time::Duration::from_millis(150),
            "runtime bloqué {:?}",
            start.elapsed()
        );
        let got = pending.await.unwrap().unwrap();
        assert_eq!(got, json!({ "value": "sk-slow-abcdefgh" }));
    }

    #[test]
    fn set_status_delete_roundtrip() {
        let vault = MemoryVault::new();
        assert!(!provider_keys_status(&vault)["anthropic"]);
        let entry = set_provider_key(&vault, "anthropic", " sk-ant-abcdefgh ").unwrap();
        assert_eq!(entry, "provider.anthropic.api_key");
        assert!(provider_keys_status(&vault)["anthropic"]);
        assert_eq!(provider_keys_status(&vault).len(), 7);
        delete_provider_key(&vault, "anthropic").unwrap();
        assert!(!provider_keys_status(&vault)["anthropic"]);
    }

    /// Faux système : rend l'erreur programmée, ou enregistre l'appel et réussit.
    #[derive(Default)]
    struct FakeSystem {
        fail: Option<PlatformError>,
        calls: std::sync::Mutex<Vec<String>>,
    }

    impl FakeSystem {
        fn record(&self, what: String) -> Result<(), PlatformError> {
            self.calls.lock().unwrap().push(what);
            match &self.fail {
                Some(e) => Err(e.clone()),
                None => Ok(()),
            }
        }
    }

    impl SystemControl for FakeSystem {
        fn open(&self, t: &OpenTarget) -> Result<OpenOutcome, PlatformError> {
            self.record(format!("open {t:?}"))?;
            Ok(match t {
                OpenTarget::Reveal { .. } => OpenOutcome::Revealed,
                _ => OpenOutcome::Opened,
            })
        }
        fn search(&self, q: &SearchQuery) -> Result<Vec<FoundItem>, PlatformError> {
            self.record(format!("search {q:?}"))?;
            Ok(vec![FoundItem {
                path: "/h/a.txt".into(),
                name: "a.txt".into(),
                kind: "document".into(),
                parent: "h".into(),
                modified_at: 7,
            }])
        }
        fn volume(&self, a: VolumeAction) -> Result<VolumeState, PlatformError> {
            self.record(format!("volume {a:?}"))?;
            Ok(VolumeState {
                level: 30,
                muted: false,
            })
        }
        fn media(&self, player: Player, a: MediaAction) -> Result<(), PlatformError> {
            self.record(format!("media {player:?} {a:?}"))
        }
        fn trash(&self, path: &std::path::Path) -> Result<std::path::PathBuf, PlatformError> {
            self.record(format!("trash {}", path.display()))?;
            Ok("/h/.Trash/a.txt".into())
        }
        fn move_item(
            &self,
            from: &std::path::Path,
            to: &std::path::Path,
        ) -> Result<(), PlatformError> {
            self.record(format!("move {} {}", from.display(), to.display()))
        }
    }

    struct FakeHardware;

    impl HardwareProbe for FakeHardware {
        fn probe(&self) -> HardwareInfo {
            HardwareInfo {
                os: "macos".into(),
                arch: "x86_64".into(),
                apple_silicon: false,
                ram_gb: 16.0,
                physical_cores: 4,
                gpu: "none".into(),
                vram_gb: None,
                on_battery: false,
                cpu_brand: "Test CPU".into(),
            }
        }
    }

    fn platform_api(system: Arc<FakeSystem>, biometric: Arc<FakeBiometric>) -> CoreApi {
        CoreApi::with_platform(
            Arc::new(MemoryVault::new()),
            system,
            biometric,
            Arc::new(FakeHardware),
        )
    }

    /// En test, `CoreApi::new` ne branche jamais le vrai système : rien ne peut lancer
    /// `open`/`osascript` ni afficher Touch ID.
    #[tokio::test]
    async fn new_is_unsupported_under_test() {
        let api = api_with(Arc::new(MemoryVault::new()));
        for (method, params) in [
            ("system.volume", json!({ "action": "get" })),
            (
                "system.open",
                json!({ "target": { "kind": "app", "name": "Notes" } }),
            ),
            ("auth.biometric", json!({ "reason": "test" })),
        ] {
            assert_eq!(
                api.request(method, params).await.unwrap_err().code,
                -32022,
                "{method}"
            );
        }
        let hw = api.request("hardware.probe", json!({})).await.unwrap();
        assert_eq!(hw["gpu"], json!("none"));
    }

    #[tokio::test]
    async fn core_api_biometric_uses_fake() {
        let bio = Arc::new(FakeBiometric::new(false));
        let api = platform_api(Arc::new(FakeSystem::default()), bio.clone());
        let got = api
            .request(
                "auth.biometric",
                json!({ "reason": "supprimer un fichier" }),
            )
            .await
            .unwrap();
        assert_eq!(got, json!({ "ok": false }));
        assert_eq!(bio.calls(), 1);
    }

    #[tokio::test]
    async fn core_api_routes_system_methods() {
        let sys = Arc::new(FakeSystem::default());
        let api = platform_api(sys.clone(), Arc::new(FakeBiometric::new(true)));
        let cases = [
            (
                "system.open",
                json!({ "target": { "kind": "reveal", "path": "/h/a.txt" } }),
                json!({ "ok": true, "revealed": true }),
            ),
            (
                "system.open",
                json!({ "target": { "kind": "app", "name": "Notes" } }),
                json!({ "ok": true, "revealed": false }),
            ),
            (
                "system.search",
                json!({ "query": "a", "kind": "document", "limit": 3 }),
                json!({ "items": [{ "path": "/h/a.txt", "name": "a.txt", "kind": "document", "parent": "h", "modifiedAt": 7 }] }),
            ),
            (
                "system.volume",
                json!({ "action": "set", "level": 30 }),
                json!({ "level": 30, "muted": false }),
            ),
            (
                "system.media",
                json!({ "player": "music", "action": "playQuery", "query": "Fela" }),
                json!({ "ok": true }),
            ),
            (
                "system.move",
                json!({ "from": "/h/a.txt", "to": "/h/b" }),
                json!({ "ok": true }),
            ),
        ];
        for (method, params, expected) in cases {
            assert_eq!(
                api.request(method, params).await.unwrap(),
                expected,
                "{method}"
            );
        }
        assert_eq!(
            *sys.calls.lock().unwrap(),
            vec![
                "open Reveal { path: \"/h/a.txt\" }".to_string(),
                "open App { name: \"Notes\" }".to_string(),
                "search SearchQuery { query: \"a\", kind: Document, limit: 3 }".to_string(),
                "volume Set(30)".to_string(),
                "media Music PlayQuery(\"Fela\")".to_string(),
                "move /h/a.txt /h/b".to_string(),
            ]
        );
        let hw = api.request("hardware.probe", json!({})).await.unwrap();
        assert_eq!(hw["appleSilicon"], json!(false));
        assert_eq!(hw["cpuBrand"], json!("Test CPU"));
    }

    #[tokio::test]
    async fn core_api_maps_platform_errors() {
        let cases = [
            (PlatformError::InvalidInput("x".into()), -32020),
            (PlatformError::NotFound, -32021),
            (PlatformError::Unsupported, -32022),
            (PlatformError::Timeout, -32023),
            (PlatformError::Failed("x".into()), -32023),
        ];
        for (fail, code) in cases {
            let sys = Arc::new(FakeSystem {
                fail: Some(fail.clone()),
                ..FakeSystem::default()
            });
            let api = platform_api(sys, Arc::new(FakeBiometric::new(true)));
            let err = api
                .request("system.move", json!({ "from": "/h/a.txt", "to": "/h/b" }))
                .await
                .unwrap_err();
            assert_eq!(err.code, code, "{fail:?}");
        }
        // Paramètres sémantiquement incomplets : invalides côté plateforme.
        let api = platform_api(
            Arc::new(FakeSystem::default()),
            Arc::new(FakeBiometric::new(true)),
        );
        for (method, params) in [
            ("system.volume", json!({ "action": "set" })),
            (
                "system.media",
                json!({ "player": "music", "action": "playQuery" }),
            ),
        ] {
            assert_eq!(
                api.request(method, params).await.unwrap_err().code,
                -32020,
                "{method}"
            );
        }
        assert_eq!(
            api.request(
                "system.search",
                json!({ "query": "a", "kind": "nope", "limit": 3 })
            )
            .await
            .unwrap_err()
            .code,
            -32602
        );
    }

    /// Faux déverrouillage qui garde le texte de chaque invite.
    struct RecordingBiometric {
        answer: bool,
        reasons: std::sync::Mutex<Vec<String>>,
    }

    impl RecordingBiometric {
        fn new(answer: bool) -> Arc<Self> {
            Arc::new(Self {
                answer,
                reasons: std::sync::Mutex::new(Vec::new()),
            })
        }
        fn reasons(&self) -> Vec<String> {
            self.reasons.lock().unwrap().clone()
        }
    }

    impl BiometricUnlock for RecordingBiometric {
        fn authenticate(&self, reason: &str) -> Result<bool, PlatformError> {
            self.reasons.lock().unwrap().push(reason.to_string());
            Ok(self.answer)
        }
    }

    fn approval_api(sys: Arc<FakeSystem>, bio: Arc<RecordingBiometric>) -> CoreApi {
        CoreApi::with_platform(
            Arc::new(MemoryVault::new()),
            sys,
            bio,
            Arc::new(FakeHardware),
        )
    }

    fn trash_action(path: &str) -> Value {
        json!({ "action": { "tool": "system.trash", "params": { "path": path } } })
    }

    #[tokio::test]
    async fn biometric_reason_is_built_by_core_from_action() {
        let bio = RecordingBiometric::new(true);
        let api = approval_api(Arc::new(FakeSystem::default()), bio.clone());
        let got = api
            .request("auth.biometric", trash_action("/h/Factures/a.txt"))
            .await
            .unwrap();
        assert_eq!(got["ok"], json!(true));
        let token = got["token"].as_str().unwrap();
        assert_eq!(token.len(), 64);
        assert!(token.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(
            bio.reasons(),
            vec!["Ifa veut mettre à la corbeille « a.txt » (dossier Factures)".to_string()]
        );
    }

    #[tokio::test]
    async fn biometric_reason_is_sanitized_and_bounded() {
        let bio = RecordingBiometric::new(true);
        let api = approval_api(Arc::new(FakeSystem::default()), bio.clone());
        let long = format!("/h/Dossier\u{7}\n/{}.pdf", "é".repeat(300));
        api.request("auth.biometric", trash_action(&long))
            .await
            .unwrap();
        let reason = &bio.reasons()[0];
        assert!(reason.chars().count() <= 200, "{reason}");
        assert!(!reason.chars().any(char::is_control), "{reason}");
        assert!(reason.starts_with("Ifa veut mettre à la corbeille « éé"));
    }

    #[tokio::test]
    async fn biometric_declined_issues_no_token() {
        let api = approval_api(
            Arc::new(FakeSystem::default()),
            RecordingBiometric::new(false),
        );
        let got = api
            .request("auth.biometric", trash_action("/h/a.txt"))
            .await
            .unwrap();
        assert_eq!(got, json!({ "ok": false }));
    }

    #[tokio::test]
    async fn biometric_free_reason_issues_no_token() {
        let api = approval_api(
            Arc::new(FakeSystem::default()),
            RecordingBiometric::new(true),
        );
        let got = api
            .request("auth.biometric", json!({ "reason": "texte libre" }))
            .await
            .unwrap();
        assert_eq!(got, json!({ "ok": true }));
    }

    #[tokio::test]
    async fn biometric_action_must_be_known_and_exact() {
        let bio = RecordingBiometric::new(true);
        let api = approval_api(Arc::new(FakeSystem::default()), bio.clone());
        let cases = [
            (
                json!({ "action": { "tool": "system.open", "params": { "path": "/h/a" } } }),
                -32020,
            ),
            (
                json!({ "action": { "tool": "system.trash", "params": { "path": "/h/a", "approval": "x" } } }),
                -32602,
            ),
            (
                json!({ "action": { "tool": "system.trash", "params": { "path": 3 } } }),
                -32602,
            ),
            (
                json!({ "action": { "tool": "system.trash", "params": { "path": "relatif" } } }),
                -32020,
            ),
            (
                json!({ "reason": "x", "action": { "tool": "system.trash", "params": { "path": "/h/a" } } }),
                -32602,
            ),
            (json!({}), -32602),
        ];
        for (params, code) in cases {
            assert_eq!(
                api.request("auth.biometric", params.clone())
                    .await
                    .unwrap_err()
                    .code,
                code,
                "{params}"
            );
        }
        assert!(bio.reasons().is_empty());
    }

    #[tokio::test]
    async fn trash_requires_matching_unused_token() {
        let sys = Arc::new(FakeSystem::default());
        let api = approval_api(sys.clone(), RecordingBiometric::new(true));
        let token = |v: Value| v["token"].as_str().unwrap().to_string();

        // Sans jeton, ou jeton inconnu : refusé avant tout appel au système.
        for params in [
            json!({ "path": "/h/a.txt" }),
            json!({ "path": "/h/a.txt", "approval": "f".repeat(64) }),
        ] {
            assert_eq!(
                api.request("system.trash", params).await.unwrap_err().code,
                APPROVAL_REQUIRED
            );
        }
        // Jeton d'une autre action.
        let other = token(
            api.request("auth.biometric", trash_action("/h/b.txt"))
                .await
                .unwrap(),
        );
        assert_eq!(
            api.request(
                "system.trash",
                json!({ "path": "/h/a.txt", "approval": other })
            )
            .await
            .unwrap_err()
            .code,
            APPROVAL_REQUIRED
        );
        assert!(sys.calls.lock().unwrap().is_empty());

        // Bon jeton : une seule fois.
        let t = token(
            api.request("auth.biometric", trash_action("/h/a.txt"))
                .await
                .unwrap(),
        );
        let params = json!({ "path": "/h/a.txt", "approval": t });
        assert_eq!(
            api.request("system.trash", params.clone()).await.unwrap(),
            json!({ "trashedPath": "/h/.Trash/a.txt" })
        );
        assert_eq!(
            api.request("system.trash", params).await.unwrap_err().code,
            APPROVAL_REQUIRED
        );
        assert_eq!(
            *sys.calls.lock().unwrap(),
            vec!["trash /h/a.txt".to_string()]
        );
    }

    #[test]
    fn set_refuses_unknown_provider_and_bad_key() {
        let vault = MemoryVault::new();
        assert!(set_provider_key(&vault, "db-key", "sk-abcdefgh").is_err());
        assert!(set_provider_key(&vault, "openai", "x").is_err());
        assert!(delete_provider_key(&vault, "../x").is_err());
        assert_eq!(vault.get("db-key"), Ok(None));
    }
}
