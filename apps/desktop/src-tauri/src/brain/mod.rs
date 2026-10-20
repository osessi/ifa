//! Supervision du cerveau Node : lancement, client JSON-RPC (NDJSON sur stdio), relance.

pub mod client;
pub mod inbound;
pub mod supervisor;

pub use client::{BrainClient, RpcError, DEFAULT_CALL_TIMEOUT};
pub use inbound::{InboundError, InboundHandler};
pub use supervisor::{BrainInit, InitError, InitFn, RestartPolicy, Supervisor, SupervisorConfig};

use std::ffi::OsString;
use std::io;
use std::path::PathBuf;
use std::time::Duration;

use std::process::Stdio;
use std::sync::Arc;

use serde::Serialize;
use tokio::io::BufReader;
use tokio::process::{Child, ChildStderr};

/// Commande qui lance le cerveau (Node + tsx en dev, sidecar Node + bundle en prod, faux cerveau en test).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub cwd: Option<PathBuf>,
}

/// État du cerveau, émis vers l'interface (événement `brain-status`).
/// Miroir TypeScript : `packages/protocol/src/brainStatus.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum BrainStatus {
    Starting,
    Ready,
    Restarting { attempt: u32, delay_ms: u64 },
    Failed { message: String },
}

/// Seules variables d'environnement transmises au cerveau (Windows : ce dont Node a besoin).
const BRAIN_ENV_ALLOWLIST: &[&str] = &[
    "PATH",
    "HOME",
    "TMPDIR",
    "SystemRoot",
    "TEMP",
    "TMP",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
];

/// Processus cerveau lancé, avec son client RPC branché sur stdin/stdout.
pub struct BrainProcess {
    pub child: Child,
    pub client: BrainClient,
}

/// Lance le cerveau : stdin/stdout pour le protocole, stderr relayé vers le journal de l'app.
/// Le processus est tué si `child` est détruit. Doit être appelé dans un runtime tokio.
/// `inbound` traite les requêtes et notifications du cerveau.
pub fn spawn_brain(
    spec: &CommandSpec,
    call_timeout: Duration,
    inbound: Option<Arc<dyn InboundHandler>>,
) -> io::Result<BrainProcess> {
    let mut cmd = tokio::process::Command::new(&spec.program);
    cmd.args(&spec.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // Environnement minimal : un NODE_OPTIONS hérité pourrait injecter du code dans le cerveau,
    // qui reçoit la clé de la base.
    cmd.env_clear();
    for name in BRAIN_ENV_ALLOWLIST {
        if let Some(value) = std::env::var_os(name) {
            cmd.env(name, value);
        }
    }
    if let Some(cwd) = &spec.cwd {
        cmd.current_dir(cwd);
    }
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW : pas de console pour le cerveau.

    let mut child = cmd.spawn()?;
    let stdin = child.stdin.take().expect("stdin redirigé");
    let stdout = child.stdout.take().expect("stdout redirigé");
    let stderr = child.stderr.take().expect("stderr redirigé");
    tokio::spawn(forward_stderr(stderr));
    Ok(BrainProcess {
        child,
        client: BrainClient::new(stdout, stdin, call_timeout, inbound),
    })
}

/// Relaie chaque ligne de stderr du cerveau vers le journal de l'application.
async fn forward_stderr(stderr: ChildStderr) {
    let mut reader = BufReader::new(stderr);
    let mut buf = Vec::new();
    loop {
        match client::read_line_limited(&mut reader, &mut buf, client::MAX_MESSAGE_BYTES).await {
            Ok(client::ReadLine::Line) => {
                log::info!(target: "ifa::brain", "{}", String::from_utf8_lossy(&buf))
            }
            Ok(client::ReadLine::TooLong) => {
                log::warn!(target: "ifa::brain", "ligne de journal du cerveau trop longue ignorée")
            }
            Ok(client::ReadLine::Eof) => {
                if !buf.is_empty() {
                    log::info!(target: "ifa::brain", "{}", String::from_utf8_lossy(&buf));
                }
                return;
            }
            Err(_) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Forme attendue par le miroir TypeScript `BrainStatus`.
    #[test]
    fn brain_status_serializes_like_ts_mirror() {
        let cases = [
            (BrainStatus::Starting, json!({ "kind": "starting" })),
            (BrainStatus::Ready, json!({ "kind": "ready" })),
            (
                BrainStatus::Restarting {
                    attempt: 2,
                    delay_ms: 2000,
                },
                json!({ "kind": "restarting", "attempt": 2, "delayMs": 2000 }),
            ),
            (
                BrainStatus::Failed {
                    message: "x".into(),
                },
                json!({ "kind": "failed", "message": "x" }),
            ),
        ];
        for (status, expected) in cases {
            assert_eq!(serde_json::to_value(&status).unwrap(), expected);
        }
    }
}
