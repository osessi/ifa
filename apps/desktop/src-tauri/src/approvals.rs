//! Approbations biométriques à usage unique, liées à une action exacte du cœur.
//!
//! `auth.biometric { action }` : le cœur rédige l'invite à partir de l'action structurée, puis,
//! si l'utilisateur accepte, émet un jeton aléatoire lié à l'empreinte SHA-256 du JSON canonique
//! `{"params":…,"tool":…}`. L'opération irréversible correspondante (`system.trash`) ne s'exécute
//! qu'avec un jeton non expiré dont l'empreinte est celle de ses propres paramètres ; le jeton est
//! consommé à la première présentation, qu'elle réussisse ou non. Tout reste en mémoire.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use rand::rngs::OsRng;
use rand::RngCore;
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Durée de validité d'un jeton.
pub const APPROVAL_TTL: Duration = Duration::from_secs(120);

pub type ActionDigest = [u8; 32];

/// JSON aux clés triées à tous les niveaux, sans espace.
fn canonical(v: &Value) -> String {
    match v {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let body: Vec<String> = keys
                .into_iter()
                .map(|k| format!("{}:{}", Value::String(k.clone()), canonical(&map[k])))
                .collect();
            format!("{{{}}}", body.join(","))
        }
        Value::Array(items) => {
            let body: Vec<String> = items.iter().map(canonical).collect();
            format!("[{}]", body.join(","))
        }
        other => other.to_string(),
    }
}

/// Empreinte de l'action `{tool, params}`.
pub fn action_digest(tool: &str, params: &Value) -> ActionDigest {
    let doc = serde_json::json!({ "tool": tool, "params": params });
    Sha256::digest(canonical(&doc).as_bytes()).into()
}

struct Pending {
    digest: ActionDigest,
    expires: Instant,
}

pub struct Approvals {
    ttl: Duration,
    pending: Mutex<HashMap<String, Pending>>,
}

impl Approvals {
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            pending: Mutex::new(HashMap::new()),
        }
    }

    pub fn issue(&self, digest: ActionDigest) -> String {
        self.issue_at(digest, Instant::now())
    }

    /// Émet un jeton de 256 bits (hexadécimal) ; purge au passage les jetons expirés.
    pub fn issue_at(&self, digest: ActionDigest, now: Instant) -> String {
        let mut bytes = [0u8; 32];
        OsRng.fill_bytes(&mut bytes);
        let token = hex::encode(bytes);
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        pending.retain(|_, p| p.expires > now);
        pending.insert(
            token.clone(),
            Pending {
                digest,
                expires: now + self.ttl,
            },
        );
        token
    }

    pub fn consume(&self, token: &str, digest: ActionDigest) -> bool {
        self.consume_at(token, digest, Instant::now())
    }

    /// Vrai si le jeton existe, n'a pas expiré et couvre exactement `digest`. Toujours consommé.
    pub fn consume_at(&self, token: &str, digest: ActionDigest, now: Instant) -> bool {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        match pending.remove(token) {
            Some(p) => p.expires > now && p.digest == digest,
            None => false,
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.pending.lock().unwrap().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::{Duration, Instant};

    #[test]
    fn digest_is_canonical_and_bound_to_tool_and_params() {
        let a = action_digest(
            "system.trash",
            &json!({ "path": "/h/a.txt", "x": { "b": 1, "a": 2 } }),
        );
        let b = action_digest(
            "system.trash",
            &json!({ "x": { "a": 2, "b": 1 }, "path": "/h/a.txt" }),
        );
        assert_eq!(a, b);
        assert_ne!(
            a,
            action_digest("system.trash", &json!({ "path": "/h/b.txt" }))
        );
        assert_ne!(
            action_digest("system.trash", &json!({ "path": "/h/a.txt" })),
            action_digest("system.move", &json!({ "path": "/h/a.txt" }))
        );
    }

    #[test]
    fn token_is_single_use_and_bound() {
        let approvals = Approvals::new(APPROVAL_TTL);
        let d = action_digest("system.trash", &json!({ "path": "/h/a.txt" }));
        let other = action_digest("system.trash", &json!({ "path": "/h/b.txt" }));
        let t = approvals.issue(d);
        assert_eq!(t.len(), 64);
        assert_ne!(t, approvals.issue(d));
        // Mauvaise action : refusé, et le jeton est brûlé.
        assert!(!approvals.consume(&t, other));
        assert!(!approvals.consume(&t, d));
        let t = approvals.issue(d);
        assert!(approvals.consume(&t, d));
        assert!(!approvals.consume(&t, d));
        assert!(!approvals.consume("inconnu", d));
    }

    #[test]
    fn token_expires() {
        let approvals = Approvals::new(Duration::from_secs(120));
        let d = action_digest("system.trash", &json!({ "path": "/h/a.txt" }));
        let now = Instant::now();
        let t = approvals.issue_at(d, now);
        assert!(!approvals.consume_at(&t, d, now + Duration::from_secs(121)));
        let t = approvals.issue_at(d, now);
        assert!(approvals.consume_at(&t, d, now + Duration::from_secs(119)));
    }

    #[test]
    fn expired_tokens_are_purged() {
        let approvals = Approvals::new(Duration::from_secs(120));
        let d = action_digest("system.trash", &json!({ "path": "/h/a.txt" }));
        let now = Instant::now();
        for _ in 0..10 {
            approvals.issue_at(d, now);
        }
        approvals.issue_at(d, now + Duration::from_secs(200));
        assert_eq!(approvals.len(), 1);
    }
}
