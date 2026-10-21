//! Superviseur : lance le cerveau, l'initialise, le relance avec un délai croissant.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::process::Child;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use zeroize::Zeroizing;

use super::{
    spawn_brain, BrainClient, BrainProcess, BrainStatus, CommandSpec, InboundHandler, RpcError,
    DEFAULT_CALL_TIMEOUT,
};

/// Paramètres de `brain.init`. La clé est effacée de la mémoire à la destruction.
pub struct BrainInit {
    pub db_path: PathBuf,
    pub db_key_hex: Zeroizing<String>,
    /// Dossier des modèles locaux (`modelsDir`), omis s'il est absent.
    pub models_dir: Option<PathBuf>,
    /// Sonde matérielle (`hardware`), omise si elle est absente.
    pub hardware: Option<ifa_platform::HardwareInfo>,
}

impl std::fmt::Debug for BrainInit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrainInit")
            .field("db_path", &self.db_path)
            .field("db_key_hex", &"<masquée>")
            .field("models_dir", &self.models_dir)
            .field("hardware", &self.hardware)
            .finish()
    }
}

/// Échec de préparation de `brain.init` ; le message est générique et sans secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitError(pub String);

/// Fournit les paramètres de `brain.init` à chaque (re)démarrage.
pub type InitFn = Arc<dyn Fn() -> Result<BrainInit, InitError> + Send + Sync>;

/// Politique de relance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestartPolicy {
    pub base_delay: Duration,
    pub max_delay: Duration,
    pub max_failures: u32,
    pub stable_after: Duration,
}

impl Default for RestartPolicy {
    fn default() -> Self {
        Self {
            base_delay: Duration::from_millis(1000),
            max_delay: Duration::from_millis(30_000),
            max_failures: 10,
            stable_after: Duration::from_secs(60),
        }
    }
}

#[derive(Clone)]
pub struct SupervisorConfig {
    pub init: Option<InitFn>,
    pub call_timeout: Duration,
    pub policy: RestartPolicy,
    /// Traite les requêtes et notifications du cerveau vers le cœur.
    pub inbound: Option<Arc<dyn InboundHandler>>,
}

impl Default for SupervisorConfig {
    fn default() -> Self {
        Self {
            init: None,
            call_timeout: DEFAULT_CALL_TIMEOUT,
            policy: RestartPolicy::default(),
            inbound: None,
        }
    }
}

/// Délai avant la relance qui suit le `failures`-ième échec consécutif (1 s, 2 s, 4 s … plafonné).
pub fn backoff_delay(policy: &RestartPolicy, failures: u32) -> Duration {
    let factor = 2u32.saturating_pow(failures.saturating_sub(1));
    policy
        .base_delay
        .saturating_mul(factor)
        .min(policy.max_delay)
}

struct Shared {
    status: Mutex<BrainStatus>,
    client: Mutex<Option<BrainClient>>,
    shutdown: watch::Sender<bool>,
}

/// Lance le cerveau et le maintient en vie. L'état courant est émis à chaque changement.
pub struct Supervisor {
    shared: Arc<Shared>,
    task: Mutex<Option<JoinHandle<()>>>,
}

/// Issue d'un lancement du cerveau.
enum Outcome {
    /// Le cerveau s'est arrêté ou n'a pas répondu ; `stable` s'il a tourné assez longtemps.
    Crashed {
        stable: bool,
    },
    /// Échec qu'une relance ne corrigerait pas.
    Fatal(String),
    Shutdown,
}

const MSG_TOO_MANY_FAILURES: &str = "le cerveau s'arrête sans cesse";
const MSG_DB_REFUSED: &str = "le cerveau n'a pas pu ouvrir la base";
const MSG_HANDSHAKE_REFUSED: &str = "le cerveau a refusé le démarrage";

impl Supervisor {
    /// Démarre la supervision. Doit être appelé dans un runtime tokio.
    pub fn spawn(
        cmd: CommandSpec,
        config: SupervisorConfig,
        on_status: impl Fn(BrainStatus) + Send + Sync + 'static,
    ) -> Self {
        let (shutdown, _) = watch::channel(false);
        let shared = Arc::new(Shared {
            status: Mutex::new(BrainStatus::Starting),
            client: Mutex::new(None),
            shutdown,
        });
        let task = tokio::spawn(supervise(cmd, config, shared.clone(), on_status));
        Self {
            shared,
            task: Mutex::new(Some(task)),
        }
    }

    /// Dernier état émis.
    pub fn status(&self) -> BrainStatus {
        self.shared.status.lock().unwrap().clone()
    }

    /// Appelle le cerveau s'il est prêt, sinon `RpcError::NotReady`.
    pub async fn call(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        let client = self.shared.client.lock().unwrap().clone();
        match client {
            Some(client) => client.call(method, params).await,
            None => Err(RpcError::NotReady),
        }
    }

    /// Notifie le cerveau s'il est prêt, sinon `RpcError::NotReady` (la notification est
    /// perdue : elle n'est pas rejouée au redémarrage).
    pub async fn notify(&self, method: &str, params: Value) -> Result<(), RpcError> {
        let client = self.shared.client.lock().unwrap().clone();
        match client {
            Some(client) => client.notify(method, params).await,
            None => Err(RpcError::NotReady),
        }
    }

    /// Arrête la supervision et tue le cerveau ; rend la main une fois le processus terminé.
    pub async fn shutdown(&self) {
        self.shared.shutdown.send_replace(true);
        let task = self.task.lock().unwrap().take();
        if let Some(task) = task {
            let _ = task.await;
        }
    }
}

async fn supervise(
    cmd: CommandSpec,
    config: SupervisorConfig,
    shared: Arc<Shared>,
    on_status: impl Fn(BrainStatus) + Send + Sync,
) {
    let emit = |status: BrainStatus| {
        *shared.status.lock().unwrap() = status.clone();
        on_status(status);
    };
    let mut stop = shared.shutdown.subscribe();
    let mut failures = 0u32;
    loop {
        if *stop.borrow() {
            return;
        }
        emit(BrainStatus::Starting);
        let outcome = run_once(&cmd, &config, &shared, &emit, &mut stop).await;
        *shared.client.lock().unwrap() = None;
        match outcome {
            Outcome::Shutdown => return,
            Outcome::Fatal(message) => return emit(BrainStatus::Failed { message }),
            Outcome::Crashed { stable } => {
                failures = if stable { 1 } else { failures + 1 };
                if failures >= config.policy.max_failures {
                    log::error!("cerveau : {failures} échecs consécutifs, abandon");
                    return emit(BrainStatus::Failed {
                        message: MSG_TOO_MANY_FAILURES.into(),
                    });
                }
                let delay = backoff_delay(&config.policy, failures);
                emit(BrainStatus::Restarting {
                    attempt: failures,
                    delay_ms: u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
                });
                tokio::select! {
                    _ = tokio::time::sleep(delay) => {}
                    _ = stopped(&mut stop) => return,
                }
            }
        }
    }
}

/// Un lancement : préparation de `brain.init`, démarrage, ping, init, puis attente de l'arrêt.
async fn run_once(
    cmd: &CommandSpec,
    config: &SupervisorConfig,
    shared: &Shared,
    emit: &(impl Fn(BrainStatus) + Sync),
    stop: &mut watch::Receiver<bool>,
) -> Outcome {
    // La clé est obtenue avant le lancement : sans elle, inutile de démarrer le cerveau.
    let init = match &config.init {
        Some(init) => {
            let init = init.clone();
            match tokio::task::spawn_blocking(move || init()).await {
                Ok(Ok(params)) => Some(params),
                Ok(Err(InitError(message))) => return Outcome::Fatal(message),
                Err(_) => return Outcome::Fatal("préparation du cerveau interrompue".into()),
            }
        }
        None => None,
    };

    let BrainProcess { mut child, client } =
        match spawn_brain(cmd, config.call_timeout, config.inbound.clone()) {
            Ok(process) => process,
            Err(e) => {
                log::error!("lancement du cerveau impossible : {e}");
                return Outcome::Crashed { stable: false };
            }
        };

    // L'erreur indique l'étape : seul un refus de brain.init concerne la base.
    let handshake = async {
        client
            .call("system.ping", json!({}))
            .await
            .map_err(|e| ("system.ping", e))?;
        if let Some(init) = init {
            let mut params =
                json!({ "dbPath": init.db_path, "dbKeyHex": init.db_key_hex.as_str() });
            if let Some(dir) = &init.models_dir {
                params["modelsDir"] = json!(dir);
            }
            if let Some(hardware) = &init.hardware {
                params["hardware"] = json!(hardware);
            }
            drop(init);
            client
                .call("brain.init", params)
                .await
                .map_err(|e| ("brain.init", e))?;
        }
        Ok::<(), (&str, RpcError)>(())
    };
    let handshake_result = tokio::select! {
        r = handshake => r,
        status = child.wait() => {
            log::warn!("le cerveau s'est arrêté au démarrage ({})", describe(status));
            return Outcome::Crashed { stable: false };
        }
        _ = stopped(stop) => {
            kill(&mut child).await;
            return Outcome::Shutdown;
        }
    };
    match handshake_result {
        Ok(()) => {}
        Err((step, RpcError::Remote { code, message })) => {
            log::error!("{step} refusé ({code} : {message})");
            kill(&mut child).await;
            let message = if step == "brain.init" {
                MSG_DB_REFUSED
            } else {
                MSG_HANDSHAKE_REFUSED
            };
            return Outcome::Fatal(message.into());
        }
        Err((_, e)) => {
            log::warn!("le cerveau ne répond pas au démarrage : {e}");
            kill(&mut child).await;
            return Outcome::Crashed { stable: false };
        }
    }

    *shared.client.lock().unwrap() = Some(client);
    emit(BrainStatus::Ready);
    let ready_at = Instant::now();

    tokio::select! {
        status = child.wait() => {
            log::warn!("le cerveau s'est arrêté ({})", describe(status));
            Outcome::Crashed { stable: ready_at.elapsed() >= config.policy.stable_after }
        }
        _ = stopped(stop) => {
            kill(&mut child).await;
            Outcome::Shutdown
        }
    }
}

/// Rend la main quand l'arrêt est demandé (immédiatement s'il l'est déjà).
async fn stopped(stop: &mut watch::Receiver<bool>) {
    let _ = stop.wait_for(|stopped| *stopped).await;
}

async fn kill(child: &mut Child) {
    if let Err(e) = child.kill().await {
        log::warn!("arrêt du cerveau impossible : {e}");
    }
}

fn describe(status: std::io::Result<std::process::ExitStatus>) -> String {
    match status {
        Ok(s) => s.to_string(),
        Err(e) => e.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_then_caps() {
        let policy = RestartPolicy::default();
        let delays: Vec<u128> = (1..=8)
            .map(|n| backoff_delay(&policy, n).as_millis())
            .collect();
        assert_eq!(delays, [1000, 2000, 4000, 8000, 16000, 30000, 30000, 30000]);
        assert_eq!(backoff_delay(&policy, u32::MAX), policy.max_delay);
    }
}
