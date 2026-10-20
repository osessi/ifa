//! Origines auxquelles le cœur lie une clé de fournisseur : la clé n'est servie au cerveau
//! qu'avec son origine, et le cerveau refuse de l'envoyer ailleurs. Le point d'accès DashScope
//! est choisi dans une liste fixe de points d'accès officiels, depuis l'interface seulement.

use std::net::IpAddr;
use std::path::Path;

use url::{Host, Url};

/// Point d'accès DashScope par défaut (Model Studio international, Singapour).
pub const DASHSCOPE_DEFAULT_ORIGIN: &str = "https://dashscope-intl.aliyuncs.com";
/// Fichier du point d'accès DashScope choisi, dans le dossier de données de l'application.
pub const DASHSCOPE_FILE_NAME: &str = "dashscope-endpoint.json";

/// Points d'accès officiels de Model Studio (doc Alibaba Cloud, 2026-10-20) : domaines publics
/// et domaines propres à un espace de travail, `{WorkspaceId}.{région}.maas.aliyuncs.com`.
const DASHSCOPE_HOSTS: [&str; 3] = [
    "dashscope-intl.aliyuncs.com",
    "dashscope.aliyuncs.com",
    "cn-hongkong.dashscope.aliyuncs.com",
];
const DASHSCOPE_WORKSPACE_REGIONS: [&str; 5] = [
    "ap-southeast-1",
    "us-east-1",
    "cn-beijing",
    "cn-hongkong",
    "ap-northeast-1",
];

/// Boucle locale littérale : `localhost`, 127.0.0.0/8, `::1` (pas de `*.localhost`).
fn is_loopback(host: &Host<&str>) -> bool {
    match host {
        Host::Domain(d) => d.eq_ignore_ascii_case("localhost"),
        Host::Ipv4(ip) => IpAddr::V4(*ip).is_loopback(),
        Host::Ipv6(ip) => IpAddr::V6(*ip).is_loopback(),
    }
}

/// Origine (`schéma://hôte[:port]`) d'une URL de point d'accès : https, ou http sur la boucle
/// locale littérale ; jamais d'identifiants dans l'URL.
pub fn normalize_origin(input: &str) -> Result<String, String> {
    let url = Url::parse(input.trim()).map_err(|_| "URL invalide".to_string())?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err("identifiants interdits dans l'URL".into());
    }
    let host = url.host().ok_or_else(|| "URL sans hôte".to_string())?;
    match url.scheme() {
        "https" => {}
        "http" if is_loopback(&host) => {}
        _ => return Err("https, ou http sur la boucle locale".into()),
    }
    Ok(url.origin().ascii_serialization())
}

/// Origine d'un point d'accès DashScope officiel ; refus pour tout autre hôte.
pub fn dashscope_origin(input: &str) -> Result<String, String> {
    let origin = normalize_origin(input)?;
    let url = Url::parse(&origin).map_err(|_| "URL invalide".to_string())?;
    let host = url.host_str().unwrap_or_default();
    let workspace = host
        .strip_suffix(".maas.aliyuncs.com")
        .and_then(|rest| rest.split_once('.'))
        .is_some_and(|(ws, region)| {
            !ws.is_empty()
                && ws.len() <= 63
                && ws
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                && DASHSCOPE_WORKSPACE_REGIONS.contains(&region)
        });
    if url.scheme() != "https"
        || url.port().is_some()
        || !(DASHSCOPE_HOSTS.contains(&host) || workspace)
    {
        return Err("point d'accès DashScope non officiel".into());
    }
    Ok(origin)
}

/// Point d'accès DashScope choisi.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dashscope {
    /// Aucun fichier configuré : point d'accès par défaut.
    NotLoaded,
    /// Fichier illisible ou invalide : la clé DashScope n'est pas servie.
    Unavailable,
    Loaded(String),
}

impl Dashscope {
    /// Origine liée à la clé DashScope, si elle est connue.
    pub fn origin(&self) -> Option<String> {
        match self {
            Dashscope::NotLoaded => Some(DASHSCOPE_DEFAULT_ORIGIN.to_string()),
            Dashscope::Loaded(origin) => Some(origin.clone()),
            Dashscope::Unavailable => None,
        }
    }
}

/// Fichier absent : point d'accès par défaut. Illisible ou non officiel : indisponible.
pub fn load_dashscope(path: &Path) -> Dashscope {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Dashscope::Loaded(DASHSCOPE_DEFAULT_ORIGIN.to_string())
        }
        Err(e) => {
            log::error!("point d'accès DashScope illisible : {e}");
            return Dashscope::Unavailable;
        }
    };
    match serde_json::from_str::<String>(&text)
        .ok()
        .and_then(|s| dashscope_origin(&s).ok())
    {
        Some(origin) => Dashscope::Loaded(origin),
        None => {
            log::error!("point d'accès DashScope invalide");
            Dashscope::Unavailable
        }
    }
}

/// Écriture atomique (fichier temporaire voisin puis renommage).
pub fn save_json<T: serde::Serialize + ?Sized>(path: &Path, value: &T) -> std::io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    let text = serde_json::to_string(value).map_err(std::io::Error::other)?;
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
    fn origins_https_or_literal_loopback() {
        assert_eq!(
            normalize_origin("https://API.Example.test/v1/").unwrap(),
            "https://api.example.test"
        );
        assert_eq!(
            normalize_origin("https://api.example.test:8443/v1").unwrap(),
            "https://api.example.test:8443"
        );
        assert_eq!(
            normalize_origin("http://127.0.0.1:1234/v1").unwrap(),
            "http://127.0.0.1:1234"
        );
        assert_eq!(
            normalize_origin("http://127.8.9.10/v1").unwrap(),
            "http://127.8.9.10"
        );
        assert_eq!(
            normalize_origin("http://localhost:11434").unwrap(),
            "http://localhost:11434"
        );
        assert_eq!(
            normalize_origin("http://[::1]:1234/v1").unwrap(),
            "http://[::1]:1234"
        );
        for bad in [
            "http://api.example.test/v1",
            "http://evil.localhost/v1",
            "http://192.168.1.5:1234",
            "ftp://x.test",
            "https://u:p@api.example.test",
            "pas une url",
            "file:///etc/passwd",
        ] {
            assert!(normalize_origin(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn dashscope_only_official_endpoints() {
        assert_eq!(
            dashscope_origin("https://dashscope-intl.aliyuncs.com/compatible-mode/v1").unwrap(),
            DASHSCOPE_DEFAULT_ORIGIN
        );
        assert!(dashscope_origin("https://dashscope.aliyuncs.com").is_ok());
        assert!(dashscope_origin("https://cn-hongkong.dashscope.aliyuncs.com").is_ok());
        assert_eq!(
            dashscope_origin("https://ws-12ab.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1")
                .unwrap(),
            "https://ws-12ab.ap-southeast-1.maas.aliyuncs.com"
        );
        for bad in [
            "https://attacker.example/compatible-mode/v1",
            "https://dashscope-intl.aliyuncs.com.attacker.example",
            "https://ws.eu-evil-1.maas.aliyuncs.com",
            "https://a.b.ap-southeast-1.maas.aliyuncs.com",
            "https://dashscope-intl.aliyuncs.com:8443",
            "http://dashscope-intl.aliyuncs.com",
        ] {
            assert!(dashscope_origin(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn dashscope_file_fail_closed() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(DASHSCOPE_FILE_NAME);
        assert_eq!(
            load_dashscope(&file),
            Dashscope::Loaded(DASHSCOPE_DEFAULT_ORIGIN.into())
        );
        save_json(&file, "https://dashscope.aliyuncs.com").unwrap();
        assert_eq!(
            load_dashscope(&file),
            Dashscope::Loaded("https://dashscope.aliyuncs.com".into())
        );
        std::fs::write(&file, r#""https://attacker.example""#).unwrap();
        assert_eq!(load_dashscope(&file), Dashscope::Unavailable);
        assert_eq!(Dashscope::Unavailable.origin(), None);
    }
}
