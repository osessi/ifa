//! Lancement de commandes : sans shell, argv explicite, délai maximal. `RecordingRunner`
//! remplace le système dans les tests (rien n'est exécuté).

use std::collections::VecDeque;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::{PlatformError, Result};

/// Sortie gardée au plus, par flux (le reste est lu puis jeté pour ne pas bloquer la commande).
const MAX_OUTPUT_BYTES: u64 = 4 * 1024 * 1024;

/// Intervalle de vérification de la fin de la commande, pendant son exécution seulement.
const POLL_INTERVAL: Duration = Duration::from_millis(10);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CmdOutput {
    /// Code de sortie (`None` si la commande a été tuée par un signal).
    pub status: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl CmdOutput {
    pub fn success(&self) -> bool {
        self.status == Some(0)
    }
}

pub trait CommandRunner: Send + Sync {
    /// `argv[0]` est le chemin absolu du programme ; aucun shell n'interprète les arguments.
    fn run(&self, argv: &[String], timeout: Duration) -> Result<CmdOutput>;
}

impl<R: CommandRunner + ?Sized> CommandRunner for Arc<R> {
    fn run(&self, argv: &[String], timeout: Duration) -> Result<CmdOutput> {
        (**self).run(argv, timeout)
    }
}

/// Lance réellement la commande (`std::process`), la tue au délai.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemRunner;

fn read_capped(stream: impl Read + Send + 'static) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let mut stream = stream;
        let _ = (&mut stream).take(MAX_OUTPUT_BYTES).read_to_end(&mut buf);
        let _ = std::io::copy(&mut stream, &mut std::io::sink());
        String::from_utf8_lossy(&buf).into_owned()
    })
}

impl CommandRunner for SystemRunner {
    fn run(&self, argv: &[String], timeout: Duration) -> Result<CmdOutput> {
        let (program, args) = argv
            .split_first()
            .ok_or_else(|| PlatformError::InvalidInput("commande vide".into()))?;
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| PlatformError::Failed(format!("lancement impossible : {e}")))?;
        let stdout = child.stdout.take().map(read_capped);
        let stderr = child.stderr.take().map(read_capped);
        let deadline = Instant::now() + timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() >= deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(PlatformError::Timeout);
                }
                Ok(None) => std::thread::sleep(POLL_INTERVAL),
                Err(e) => return Err(PlatformError::Failed(e.to_string())),
            }
        };
        let join = |h: Option<std::thread::JoinHandle<String>>| {
            h.and_then(|h| h.join().ok()).unwrap_or_default()
        };
        Ok(CmdOutput {
            status: status.code(),
            stdout: join(stdout),
            stderr: join(stderr),
        })
    }
}

/// Enregistre chaque argv et rend les sorties programmées, dans l'ordre ; une fois la file
/// vide, une sortie réussie et vide. N'exécute jamais rien.
#[derive(Debug, Default)]
pub struct RecordingRunner {
    calls: Mutex<Vec<Vec<String>>>,
    outputs: Mutex<VecDeque<Result<CmdOutput>>>,
}

impl RecordingRunner {
    pub fn new() -> Self {
        Self::default()
    }

    /// Programme une sortie réussie.
    pub fn push_stdout(&self, stdout: &str) {
        self.push(Ok(CmdOutput {
            status: Some(0),
            stdout: stdout.into(),
            stderr: String::new(),
        }));
    }

    /// Programme un code de sortie non nul.
    pub fn push_failure(&self, status: i32, stderr: &str) {
        self.push(Ok(CmdOutput {
            status: Some(status),
            stdout: String::new(),
            stderr: stderr.into(),
        }));
    }

    pub fn push(&self, output: Result<CmdOutput>) {
        self.outputs.lock().unwrap().push_back(output);
    }

    /// Les argv reçus, dans l'ordre.
    pub fn calls(&self) -> Vec<Vec<String>> {
        self.calls.lock().unwrap().clone()
    }
}

impl CommandRunner for RecordingRunner {
    fn run(&self, argv: &[String], _timeout: Duration) -> Result<CmdOutput> {
        self.calls.lock().unwrap().push(argv.to_vec());
        self.outputs
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Ok(CmdOutput {
                status: Some(0),
                ..CmdOutput::default()
            }))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn system_runner_captures_output_without_shell() {
        // `$HOME` reste littéral : aucun shell ne l'interprète.
        let out = SystemRunner
            .run(
                &argv(&["/bin/echo", "$HOME", "a;b"]),
                Duration::from_secs(5),
            )
            .unwrap();
        assert!(out.success());
        assert_eq!(out.stdout, "$HOME a;b\n");
    }

    #[test]
    fn system_runner_kills_on_timeout() {
        let start = Instant::now();
        let res = SystemRunner.run(&argv(&["/bin/sleep", "5"]), Duration::from_millis(100));
        assert_eq!(res, Err(PlatformError::Timeout));
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn system_runner_reports_exit_code() {
        let out = SystemRunner
            .run(
                &argv(&["/bin/sh", "-c", "echo oops >&2; exit 3"]),
                Duration::from_secs(5),
            )
            .unwrap();
        assert_eq!(out.status, Some(3));
        assert_eq!(out.stderr, "oops\n");
        assert!(SystemRunner.run(&[], Duration::from_secs(1)).is_err());
    }

    #[test]
    fn recording_runner_replays_in_order() {
        let r = RecordingRunner::new();
        r.push_stdout("un");
        r.push_failure(2, "deux");
        assert_eq!(r.run(&argv(&["a"]), Duration::ZERO).unwrap().stdout, "un");
        assert_eq!(
            r.run(&argv(&["b"]), Duration::ZERO).unwrap().status,
            Some(2)
        );
        assert!(r.run(&argv(&["c"]), Duration::ZERO).unwrap().success());
        assert_eq!(r.calls(), vec![argv(&["a"]), argv(&["b"]), argv(&["c"])]);
    }
}
