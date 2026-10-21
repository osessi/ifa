//! Client JSON-RPC 2.0 vers le cerveau (une ligne JSON par message, 1 Mo max).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::oneshot;
use zeroize::Zeroize;

use super::inbound::InboundHandler;

/// Délai maximal d'attente d'une réponse.
pub const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(10);

/// Taille maximale d'un message, en octets, saut de ligne exclu (miroir de `MAX_MESSAGE_BYTES`).
pub const MAX_MESSAGE_BYTES: usize = 1_048_576;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RpcError {
    #[error("le cerveau n'a pas répondu à temps")]
    Timeout,
    #[error("le cerveau n'est pas disponible")]
    NotReady,
    #[error("la connexion au cerveau est fermée")]
    Closed,
    #[error("message trop grand")]
    TooLarge,
    #[error("erreur du cerveau {code} : {message}")]
    Remote { code: i64, message: String },
}

type Reply = Result<Value, RpcError>;

#[derive(Default)]
struct Pending {
    closed: bool,
    waiting: HashMap<u64, oneshot::Sender<Reply>>,
}

type SharedPending = Arc<Mutex<Pending>>;

struct Inner {
    writer: tokio::sync::Mutex<Box<dyn AsyncWrite + Send + Unpin>>,
    pending: SharedPending,
    next_id: AtomicU64,
    timeout: Duration,
}

/// Client partageable (clonage bon marché). Les identifiants de requête sont croissants à partir de 1.
#[derive(Clone)]
pub struct BrainClient {
    inner: Arc<Inner>,
}

impl BrainClient {
    /// Branche le client sur la sortie (`reader`) et l'entrée (`writer`) du cerveau.
    /// Doit être appelé dans un runtime tokio : une tâche lit les réponses.
    /// `inbound` reçoit les notifications que le cerveau adresse au cœur.
    pub fn new<R, W>(
        reader: R,
        writer: W,
        timeout: Duration,
        inbound: Option<Arc<dyn InboundHandler>>,
    ) -> Self
    where
        R: AsyncRead + Send + Unpin + 'static,
        W: AsyncWrite + Send + Unpin + 'static,
    {
        let pending = SharedPending::default();
        tokio::spawn(read_responses(
            BufReader::new(reader),
            pending.clone(),
            inbound,
        ));
        Self {
            inner: Arc::new(Inner {
                writer: tokio::sync::Mutex::new(Box::new(writer)),
                pending,
                next_id: AtomicU64::new(1),
                timeout,
            }),
        }
    }

    /// Appelle `method`. `params` nul est omis. Les paramètres sont effacés de la mémoire après l'envoi
    /// (ils peuvent contenir la clé de la base) et ne sont jamais journalisés.
    pub async fn call(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        let inner = &self.inner;
        let id = inner.next_id.fetch_add(1, Ordering::Relaxed);
        let mut request = json!({ "jsonrpc": "2.0", "id": id, "method": method });
        if !params.is_null() {
            request["params"] = params;
        }
        let mut line = serde_json::to_vec(&request).expect("une valeur JSON se sérialise toujours");
        scrub(request);
        if line.len() > MAX_MESSAGE_BYTES {
            line.zeroize();
            return Err(RpcError::TooLarge);
        }
        line.push(b'\n');

        let (tx, rx) = oneshot::channel();
        {
            let mut pending = inner.pending.lock().unwrap();
            if pending.closed {
                line.zeroize();
                return Err(RpcError::Closed);
            }
            pending.waiting.insert(id, tx);
        }
        // Retire l'attente si l'appel échoue ou est abandonné (délai dépassé, annulation).
        let _guard = PendingGuard {
            pending: &inner.pending,
            id,
        };

        let exchange = async {
            let written = {
                let mut writer = inner.writer.lock().await;
                let res = writer.write_all(&line).await;
                match res {
                    Ok(()) => writer.flush().await,
                    Err(e) => Err(e),
                }
            };
            line.zeroize();
            written.map_err(|_| RpcError::Closed)?;
            rx.await.unwrap_or(Err(RpcError::Closed))
        };
        tokio::time::timeout(inner.timeout, exchange)
            .await
            .unwrap_or(Err(RpcError::Timeout))
    }

    /// Notification vers le cerveau (sans réponse). Ne doit jamais porter de secret : rien
    /// n'est effacé après l'envoi. Un échec d'écriture (cerveau arrêté) est ignoré.
    pub async fn notify(&self, method: &str, params: Value) -> Result<(), RpcError> {
        let message = json!({ "jsonrpc": "2.0", "method": method, "params": params });
        let mut line = serde_json::to_vec(&message).expect("une valeur JSON se sérialise toujours");
        if line.len() > MAX_MESSAGE_BYTES {
            return Err(RpcError::TooLarge);
        }
        line.push(b'\n');
        let write = async {
            let mut writer = self.inner.writer.lock().await;
            writer.write_all(&line).await?;
            writer.flush().await
        };
        tokio::time::timeout(self.inner.timeout, write)
            .await
            .map_err(|_| RpcError::Timeout)?
            .map_err(|_| RpcError::Closed)
    }
}

struct PendingGuard<'a> {
    pending: &'a SharedPending,
    id: u64,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        self.pending.lock().unwrap().waiting.remove(&self.id);
    }
}

/// Efface les chaînes contenues dans une valeur JSON avant de la libérer.
fn scrub(value: Value) {
    match value {
        Value::String(mut s) => s.zeroize(),
        Value::Array(items) => items.into_iter().for_each(scrub),
        Value::Object(map) => map.into_iter().for_each(|(_, v)| scrub(v)),
        _ => {}
    }
}

/// Résultat de la lecture d'une ligne bornée.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ReadLine {
    /// Une ligne complète est dans le tampon (sans le saut de ligne).
    Line,
    /// Ligne trop longue : elle a été ignorée jusqu'à son saut de ligne.
    TooLong,
    Eof,
}

/// Lit une ligne d'au plus `max` octets dans `buf`. Une ligne plus longue est consommée sans être gardée.
/// En fin de flux, `buf` contient l'éventuelle dernière ligne non terminée.
pub(crate) async fn read_line_limited<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max: usize,
) -> std::io::Result<ReadLine> {
    buf.clear();
    let mut too_long = false;
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(ReadLine::Eof);
        }
        let (chunk, found) = match available.iter().position(|&b| b == b'\n') {
            Some(pos) => (&available[..pos], Some(pos)),
            None => (available, None),
        };
        if !too_long && buf.len() + chunk.len() <= max {
            buf.extend_from_slice(chunk);
        } else {
            too_long = true;
            buf.clear();
        }
        let consumed = found.map_or(chunk.len(), |pos| pos + 1);
        reader.consume(consumed);
        if found.is_some() {
            return Ok(if too_long {
                ReadLine::TooLong
            } else {
                ReadLine::Line
            });
        }
    }
}

/// Aperçu tronqué d'une ligne, pour le journal.
pub(crate) fn preview(line: &[u8]) -> String {
    let text = String::from_utf8_lossy(line);
    let mut out: String = text.chars().take(200).collect();
    if text.chars().count() > 200 {
        out.push('…');
    }
    out
}

async fn read_responses<R: AsyncRead + Unpin>(
    mut reader: BufReader<R>,
    pending: SharedPending,
    inbound: Option<Arc<dyn InboundHandler>>,
) {
    let mut buf = Vec::new();
    loop {
        match read_line_limited(&mut reader, &mut buf, MAX_MESSAGE_BYTES).await {
            Ok(ReadLine::Line) => dispatch(&buf, &pending, inbound.as_deref()),
            Ok(ReadLine::TooLong) => log::warn!("message du cerveau de plus de 1 Mo ignoré"),
            Ok(ReadLine::Eof) => break,
            Err(e) => {
                log::warn!("lecture de la sortie du cerveau impossible : {e}");
                break;
            }
        }
    }
    let mut pending = pending.lock().unwrap();
    pending.closed = true;
    for (_, tx) in pending.waiting.drain() {
        let _ = tx.send(Err(RpcError::Closed));
    }
}

fn dispatch(line: &[u8], pending: &SharedPending, inbound: Option<&dyn InboundHandler>) {
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    if line.iter().all(u8::is_ascii_whitespace) {
        return;
    }
    let msg: Value = match serde_json::from_slice(line) {
        Ok(v) => v,
        Err(_) => {
            log::warn!(
                "ligne non JSON ignorée sur la sortie du cerveau : {}",
                preview(line)
            );
            return;
        }
    };
    let Some(id) = msg.get("id").and_then(Value::as_u64) else {
        if let Some(method) = msg.get("method").and_then(Value::as_str) {
            if msg.get("id").is_some() {
                log::warn!("requête du cerveau ignorée : {method}");
                return;
            }
            let params = msg.get("params").cloned().unwrap_or(Value::Null);
            match inbound {
                Some(handler) => handler.notify(method, params),
                None => log::debug!("notification du cerveau ignorée : {method}"),
            }
        } else {
            log::warn!("message du cerveau sans identifiant ignoré");
        }
        return;
    };
    let reply = if let Some(err) = msg.get("error") {
        Err(RpcError::Remote {
            code: err.get("code").and_then(Value::as_i64).unwrap_or(0),
            message: err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        })
    } else if let Some(result) = msg.get("result") {
        Ok(result.clone())
    } else {
        log::warn!("réponse du cerveau sans résultat ni erreur (id {id})");
        return;
    };
    match pending.lock().unwrap().waiting.remove(&id) {
        Some(tx) => {
            let _ = tx.send(reply);
        }
        None => log::warn!("réponse du cerveau à une requête inconnue ou expirée (id {id})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn lines(input: &[u8], max: usize) -> Vec<(ReadLine, Vec<u8>)> {
        let mut reader = BufReader::with_capacity(4, input);
        let mut buf = Vec::new();
        let mut out = Vec::new();
        loop {
            let r = read_line_limited(&mut reader, &mut buf, max).await.unwrap();
            if r == ReadLine::Eof {
                return out;
            }
            out.push((r, buf.clone()));
        }
    }

    #[tokio::test]
    async fn oversized_line_is_skipped_and_reading_resumes() {
        let got = lines(b"abc\n0123456789\nok\npartial", 5).await;
        assert_eq!(
            got,
            vec![
                (ReadLine::Line, b"abc".to_vec()),
                (ReadLine::TooLong, vec![]),
                (ReadLine::Line, b"ok".to_vec()),
            ]
        );
    }

    #[tokio::test]
    async fn line_of_exactly_max_bytes_is_kept() {
        let got = lines(b"12345\n", 5).await;
        assert_eq!(got, vec![(ReadLine::Line, b"12345".to_vec())]);
    }
}
