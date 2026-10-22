//! Approbations à usage unique, liées à une action exacte du cœur.
//!
//! Le cœur seul émet un jeton : au clic de l'utilisateur sur la bulle (`Kind::Click`, commande
//! Tauri de la fenêtre de l'orbe) ou après Touch ID (`Kind::Biometric`). Le jeton est lié à
//! l'empreinte SHA-256 du JSON canonique `{"params":…,"tool":…}` calculée par le cœur à partir
//! de ses propres chemins canoniques et de l'identité de l'élément. L'opération protégée ne
//! s'exécute qu'avec un jeton non expiré, d'une sorte acceptée, couvrant exactement son action ;
//! le jeton est consommé à la première présentation, qu'elle réussisse ou non. Tout reste en
//! mémoire.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use rand::rngs::OsRng;
use rand::RngCore;
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Durée de validité d'un jeton d'approbation.
pub const APPROVAL_TTL: Duration = Duration::from_secs(120);
/// Durée de validité du jeton d'annulation rendu par la corbeille ou un déplacement.
pub const UNDO_TTL: Duration = Duration::from_secs(10 * 60);

pub type ActionDigest = [u8; 32];

/// Comment l'utilisateur a approuvé.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Click,
    Biometric,
    /// The owner's verified spoken « oui » on a send card (step 5 Task 9): never biometric.
    Voice,
    /// A standing send grant matched by the core at an automation's run (step 5 Task 13):
    /// never biometric.
    Grant,
    /// Annulation d'une mise à la corbeille, émise par le cœur avec son résultat.
    Undo,
    /// Annulation d'un déplacement (déplacement inverse), émise par le cœur avec son résultat.
    UndoMove,
}

/// Sortes de jetons qu'une opération accepte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Accept {
    /// Clic ou biométrie (corbeille, déplacement).
    AnyApproval,
    /// Biométrie seulement (opérations irréversibles à venir, comme les paiements).
    BiometricOnly,
}

impl Accept {
    fn allows(self, kind: Kind) -> bool {
        match self {
            Accept::AnyApproval => true,
            Accept::BiometricOnly => kind == Kind::Biometric,
        }
    }
}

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
    kind: Kind,
    expires: Instant,
}

#[derive(Default)]
pub struct Approvals {
    pending: Mutex<HashMap<String, Pending>>,
}

impl Approvals {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn issue(&self, digest: ActionDigest, kind: Kind, ttl: Duration) -> String {
        self.issue_at(digest, kind, ttl, Instant::now())
    }

    /// Émet un jeton de 256 bits (hexadécimal) ; purge au passage les jetons expirés.
    pub fn issue_at(
        &self,
        digest: ActionDigest,
        kind: Kind,
        ttl: Duration,
        now: Instant,
    ) -> String {
        let mut bytes = [0u8; 32];
        OsRng.fill_bytes(&mut bytes);
        let token = hex::encode(bytes);
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        pending.retain(|_, p| p.expires > now);
        pending.insert(
            token.clone(),
            Pending {
                digest,
                kind,
                expires: now + ttl,
            },
        );
        token
    }

    pub fn consume(&self, token: &str, digest: ActionDigest, accept: Accept) -> bool {
        self.consume_at(token, digest, accept, Instant::now())
    }

    /// Vrai si le jeton existe, n'a pas expiré, est d'une sorte acceptée et couvre exactement
    /// `digest`. Toujours consommé.
    pub fn consume_at(
        &self,
        token: &str,
        digest: ActionDigest,
        accept: Accept,
        now: Instant,
    ) -> bool {
        self.consume_kind_at(token, digest, accept, now).is_some()
    }

    /// Comme `consume`, en rendant la sorte du jeton accepté.
    pub fn consume_kind(&self, token: &str, digest: ActionDigest, accept: Accept) -> Option<Kind> {
        self.consume_kind_at(token, digest, accept, Instant::now())
    }

    fn consume_kind_at(
        &self,
        token: &str,
        digest: ActionDigest,
        accept: Accept,
        now: Instant,
    ) -> Option<Kind> {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        let p = pending.remove(token)?;
        (p.expires > now && p.digest == digest && accept.allows(p.kind)).then_some(p.kind)
    }

    #[cfg(test)]
    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> usize {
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
        let approvals = Approvals::new();
        let d = action_digest("system.trash", &json!({ "path": "/h/a.txt" }));
        let other = action_digest("system.trash", &json!({ "path": "/h/b.txt" }));
        let t = approvals.issue(d, Kind::Click, APPROVAL_TTL);
        assert_eq!(t.len(), 64);
        assert_ne!(t, approvals.issue(d, Kind::Click, APPROVAL_TTL));
        // Mauvaise action : refusé, et le jeton est brûlé.
        assert!(!approvals.consume(&t, other, Accept::AnyApproval));
        assert!(!approvals.consume(&t, d, Accept::AnyApproval));
        let t = approvals.issue(d, Kind::Click, APPROVAL_TTL);
        assert!(approvals.consume(&t, d, Accept::AnyApproval));
        assert!(!approvals.consume(&t, d, Accept::AnyApproval));
        assert!(!approvals.consume("inconnu", d, Accept::AnyApproval));
    }

    #[test]
    fn click_token_refused_for_biometric_only_operation() {
        let approvals = Approvals::new();
        let d = action_digest("payment.send", &json!({ "amount": 10 }));
        let click = approvals.issue(d, Kind::Click, APPROVAL_TTL);
        assert!(!approvals.consume(&click, d, Accept::BiometricOnly));
        let bio = approvals.issue(d, Kind::Biometric, APPROVAL_TTL);
        assert!(approvals.consume(&bio, d, Accept::BiometricOnly));
        let voice = approvals.issue(d, Kind::Voice, APPROVAL_TTL);
        assert!(!approvals.consume(&voice, d, Accept::BiometricOnly));
        let voice = approvals.issue(d, Kind::Voice, APPROVAL_TTL);
        assert!(approvals.consume(&voice, d, Accept::AnyApproval));
    }

    #[test]
    fn grant_token_never_accepted_biometric_only() {
        let approvals = Approvals::new();
        let d = action_digest("screen.act", &json!({ "snapshotId": "s:1" }));
        let grant = approvals.issue(d, Kind::Grant, APPROVAL_TTL);
        assert!(!approvals.consume(&grant, d, Accept::BiometricOnly));
        let grant = approvals.issue(d, Kind::Grant, APPROVAL_TTL);
        assert_eq!(
            approvals.consume_kind(&grant, d, Accept::AnyApproval),
            Some(Kind::Grant)
        );
    }

    #[test]
    fn token_expires() {
        let approvals = Approvals::new();
        let d = action_digest("system.trash", &json!({ "path": "/h/a.txt" }));
        let now = Instant::now();
        let ttl = Duration::from_secs(120);
        let t = approvals.issue_at(d, Kind::Biometric, ttl, now);
        assert!(!approvals.consume_at(&t, d, Accept::AnyApproval, now + Duration::from_secs(121)));
        let t = approvals.issue_at(d, Kind::Biometric, ttl, now);
        assert!(approvals.consume_at(&t, d, Accept::AnyApproval, now + Duration::from_secs(119)));
    }

    #[test]
    fn expired_tokens_are_purged() {
        let approvals = Approvals::new();
        let d = action_digest("system.trash", &json!({ "path": "/h/a.txt" }));
        let now = Instant::now();
        for _ in 0..10 {
            approvals.issue_at(d, Kind::Click, APPROVAL_TTL, now);
        }
        approvals.issue_at(d, Kind::Click, APPROVAL_TTL, now + Duration::from_secs(200));
        assert_eq!(approvals.len(), 1);
    }
}
