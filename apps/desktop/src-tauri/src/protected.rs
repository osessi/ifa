//! Actions protégées (corbeille, déplacement) : texte rédigé par le cœur, empreintes liées aux
//! chemins canoniques et à l'identité de l'élément, confirmations par clic en attente.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use ifa_platform::{ItemRef, PlatformError, SystemControl};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::approvals::{action_digest, ActionDigest};
use crate::brain::InboundError;
use crate::core_api::{parse, platform_error};

/// Longueur maximale du texte d'une invite ou d'une bulle de confirmation.
pub const TEXT_MAX_CHARS: usize = 200;
/// Longest brain-written card, and of an address to open (the full address, 2048 bytes at most, and its text).
pub const CARD_TEXT_MAX_CHARS: usize = 2_200;
/// Délai, fixé par le cœur, pendant lequel un clic peut approuver une demande.
pub const CONFIRM_WINDOW: Duration = Duration::from_secs(60);
/// Délai minimal entre l'affichage d'une demande et son approbation : un clic qui arrive plus
/// tôt (carte apparue sous le curseur, double clic, clic synthétique) n'approuve rien. Un refus
/// passe toujours tout de suite.
pub const MIN_APPROVE_DELAY: Duration = Duration::from_millis(700);

/// Invisible format characters (bidi controls, zero width, tags, variation selectors, Hangul
/// fillers, line and paragraph separators), the same set the brain strips: they could disguise
/// a name.
fn is_format_char(c: char) -> bool {
    matches!(c as u32,
        0x00AD | 0x061C | 0x115F | 0x1160 | 0x180E | 0x200B..=0x200F | 0x202A..=0x202E
        | 0x2028 | 0x2029 | 0x2060..=0x2064 | 0x2066..=0x206F | 0x3164 | 0xFE00..=0xFE0F | 0xFEFF | 0xFFA0
        | 0xFFF9..=0xFFFB | 0xE0000..=0xE007F | 0xE0100..=0xE01EF)
}

/// Sans caractère de contrôle ni de format ; élidé au milieu au-delà de `max` caractères.
pub fn display_text(s: &str, max: usize) -> String {
    let chars: Vec<char> = s
        .chars()
        .filter(|c| !c.is_control() && !is_format_char(*c))
        .collect();
    if chars.len() <= max {
        return chars.into_iter().collect();
    }
    let head = (max - 1) / 2;
    let tail = max - 1 - head;
    let mut out: String = chars[..head].iter().collect();
    out.push('…');
    out.extend(&chars[chars.len() - tail..]);
    out
}

/// Overwrites every string of `v` in place (typed and message texts of a card, once sent to
/// the bubble): nothing of them stays in freed memory.
pub(crate) fn zeroize_json(v: &mut Value) {
    use zeroize::Zeroize;
    match v {
        Value::String(s) => s.zeroize(),
        Value::Array(items) => items.iter_mut().for_each(zeroize_json),
        Value::Object(map) => map.values_mut().for_each(zeroize_json),
        _ => {}
    }
}

/// Remplit `template` (chaque `{}` reçoit une partie, dans l'ordre) en élidant les parties au
/// milieu pour que le tout tienne en `TEXT_MAX_CHARS` : les plus courtes gardent leur longueur,
/// le reste est partagé entre les autres. Le texte fixe et la fin de chaque partie restent.
pub(crate) fn fit(template: &str, parts: &[String]) -> String {
    let pieces: Vec<&str> = template.split("{}").collect();
    debug_assert_eq!(pieces.len(), parts.len() + 1);
    let fixed: usize = pieces.iter().map(|p| p.chars().count()).sum();
    let mut remaining = TEXT_MAX_CHARS.saturating_sub(fixed);
    let lens: Vec<usize> = parts.iter().map(|p| p.chars().count()).collect();
    let mut order: Vec<usize> = (0..parts.len()).collect();
    order.sort_by_key(|&i| lens[i]);
    let mut budgets = vec![0; parts.len()];
    for (k, &i) in order.iter().enumerate() {
        let share = remaining / (parts.len() - k);
        budgets[i] = lens[i].min(share.max(1));
        remaining = remaining.saturating_sub(budgets[i]);
    }
    let mut out = String::from(pieces[0]);
    for (i, part) in parts.iter().enumerate() {
        out.push_str(&display_text(part, budgets[i]));
        out.push_str(pieces[i + 1]);
    }
    out
}

/// Chemin affiché : relatif au dossier personnel (`~/…`) quand il s'y trouve.
fn display_path(path: &Path, home: Option<&Path>) -> String {
    let shown = match home.and_then(|h| path.strip_prefix(h).ok()) {
        Some(rel) if rel.as_os_str().is_empty() => "~".to_string(),
        Some(rel) => format!("~/{}", rel.to_string_lossy()),
        None => path.to_string_lossy().into_owned(),
    };
    display_text(&shown, usize::MAX)
}

fn item_parts(item: &ItemRef, home: Option<&Path>) -> (String, String) {
    let name = item
        .path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let dir = item
        .path
        .parent()
        .map(|d| display_path(d, home))
        .unwrap_or_default();
    (display_text(&name, usize::MAX), dir)
}

fn path_str(path: &Path) -> Result<&str, InboundError> {
    path.to_str()
        .ok_or_else(|| platform_error(PlatformError::InvalidInput("chemin non UTF-8".into())))
}

/// Empreinte de la mise à la corbeille de cet élément précis.
pub fn trash_digest(item: &ItemRef) -> Result<ActionDigest, InboundError> {
    Ok(action_digest(
        "system.trash",
        &json!({ "path": path_str(&item.path)?, "dev": item.dev, "ino": item.ino }),
    ))
}

/// Empreinte du déplacement de cet élément précis vers `dest` (destination canonique).
pub fn move_digest(from: &ItemRef, dest: &Path) -> Result<ActionDigest, InboundError> {
    Ok(action_digest(
        "system.move",
        &json!({
            "from": path_str(&from.path)?,
            "dev": from.dev,
            "ino": from.ino,
            "to": path_str(dest)?,
        }),
    ))
}

/// Texte affiché et empreinte d'une action protégée.
#[derive(Debug)]
pub struct Described {
    pub text: String,
    pub digest: ActionDigest,
}

/// Décrit une action à partir de ses paramètres exacts, canonicalisés par le système. Seules
/// les actions connues du cœur sont acceptées. Bloque le fil (lecture des métadonnées).
pub fn describe(
    sys: &dyn SystemControl,
    home: Option<&Path>,
    tool: &str,
    params: Value,
) -> Result<Described, InboundError> {
    let (text, digest) = match tool {
        "system.trash" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct P {
                path: String,
            }
            let P { path } = parse(params)?;
            let item = sys.item_ref(Path::new(&path)).map_err(platform_error)?;
            let (name, dir) = item_parts(&item, home);
            (
                fit("Ifa veut mettre à la corbeille « {} » ({})", &[name, dir]),
                trash_digest(&item)?,
            )
        }
        "system.move" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct P {
                from: String,
                to: String,
            }
            let P { from, to } = parse(params)?;
            let item = sys.item_ref(Path::new(&from)).map_err(platform_error)?;
            let dest = sys.dest_ref(Path::new(&to)).map_err(platform_error)?;
            let (name, dir) = item_parts(&item, home);
            (
                fit(
                    "Ifa veut déplacer « {} » ({}) vers {}",
                    &[name, dir, display_path(&dest, home)],
                ),
                move_digest(&item, &dest)?,
            )
        }
        // A module tool call (step 9): the brain runs it only with the exact arguments whose
        // digest this approval is bound to; `shown` is its bounded view of them.
        "module.call" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields, rename_all = "camelCase")]
            struct P {
                module: String,
                tool: String,
                args_digest: String,
                shown: String,
            }
            let p: P = parse(params)?;
            if p.args_digest.len() != 64 || !p.args_digest.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(platform_error(PlatformError::InvalidInput(
                    "empreinte invalide".into(),
                )));
            }
            let text = if display_text(&p.shown, TEXT_MAX_CHARS).is_empty() {
                fit(
                    "Ifa veut utiliser « {} » du module « {} »",
                    &[p.tool.clone(), p.module.clone()],
                )
            } else {
                fit(
                    "Ifa veut utiliser « {} » du module « {} » : {}",
                    &[p.tool.clone(), p.module.clone(), p.shown.clone()],
                )
            };
            let digest = action_digest(
                "module.call",
                &json!({ "module": p.module, "tool": p.tool, "argsDigest": p.args_digest, "shown": p.shown }),
            );
            (text, digest)
        }
        _ => {
            return Err(platform_error(PlatformError::InvalidInput(
                "action non approuvable".into(),
            )))
        }
    };
    Ok(Described {
        text: text.chars().take(TEXT_MAX_CHARS).collect(),
        digest,
    })
}

struct PendingConfirm {
    digest: Option<ActionDigest>,
    /// The card could not show everything it approves (a typed text cut or not kept): only a
    /// click approves it, never a spoken « oui ».
    click_only: bool,
    /// A verified spoken answer may close it (step 5 Task 9: a whole send card, risk not
    /// financial, voice approvals on).
    voice_ok: bool,
    registered_at: Instant,
    deadline: Instant,
}

/// Demandes de confirmation relayées à l'interface, en attente d'un clic.
#[derive(Default)]
pub struct Confirms {
    pending: Mutex<HashMap<String, PendingConfirm>>,
    /// Last time a request was registered or removed (spoken answers check it).
    changed: Mutex<Option<Instant>>,
}

/// Pourquoi un clic n'a rien approuvé.
#[derive(Debug, PartialEq, Eq)]
pub enum AnswerError {
    Unknown,
    Expired,
    /// Approbation arrivée avant `MIN_APPROVE_DELAY` : la demande reste en attente.
    TooFast,
    /// A spoken answer to a card that is not voice-eligible: the request stays pending.
    NotVoice,
}

impl Confirms {
    /// Faux si `request_id` est déjà en attente (doublon refusé, la première reste).
    pub fn register(
        &self,
        request_id: &str,
        digest: Option<ActionDigest>,
        click_only: bool,
        voice_ok: bool,
        now: Instant,
    ) -> bool {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        pending.retain(|_, p| p.deadline > now);
        if pending.contains_key(request_id) {
            return false;
        }
        self.mark_changed(now);
        pending.insert(
            request_id.to_string(),
            PendingConfirm {
                digest,
                click_only,
                voice_ok: voice_ok && !click_only,
                registered_at: now,
                deadline: now + CONFIRM_WINDOW,
            },
        );
        true
    }

    /// `request_id` is pending and may only be approved by a click (see `PendingConfirm`);
    /// the voice approval (step 5 Task 9) must refuse it.
    pub fn is_click_only(&self, request_id: &str) -> bool {
        let pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        pending.get(request_id).is_some_and(|p| p.click_only)
    }

    fn mark_changed(&self, now: Instant) {
        let mut changed = self.changed.lock().unwrap_or_else(|e| e.into_inner());
        *changed = Some(changed.map_or(now, |c| c.max(now)));
    }

    /// A request was registered or removed after `t`.
    pub fn changed_since(&self, t: Instant) -> bool {
        let changed = self.changed.lock().unwrap_or_else(|e| e.into_inner());
        changed.is_some_and(|c| c > t)
    }

    /// Requests still open at `now`: `(request_id, shown_at, voice_ok)`.
    pub fn open(&self, now: Instant) -> Vec<(String, Instant, bool)> {
        let pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        pending
            .iter()
            .filter(|(_, p)| p.deadline > now)
            .map(|(id, p)| (id.clone(), p.registered_at, p.voice_ok))
            .collect()
    }

    /// A confirm card is up: some request is still waiting for its click.
    pub fn any_pending(&self, now: Instant) -> bool {
        let pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        pending.values().any(|p| p.deadline > now)
    }

    /// Le cerveau a clos la demande (réponse, expiration, annulation).
    pub fn close(&self, request_id: &str) {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if pending.remove(request_id).is_some() {
            self.mark_changed(Instant::now());
        }
    }

    /// Retire la demande (usage unique) ; rend l'empreinte de l'action protégée, s'il y en a une.
    /// Une approbation trop rapide est refusée sans retirer la demande (un vrai clic peut suivre).
    pub fn take(
        &self,
        request_id: &str,
        approved: bool,
        now: Instant,
    ) -> Result<Option<ActionDigest>, AnswerError> {
        self.take_as(request_id, approved, false, now)
    }

    /// [`Self::take`]; `voice`: a spoken answer, refused (request kept) unless the card is
    /// voice-eligible.
    pub fn take_as(
        &self,
        request_id: &str,
        approved: bool,
        voice: bool,
        now: Instant,
    ) -> Result<Option<ActionDigest>, AnswerError> {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        let p = pending.get(request_id).ok_or(AnswerError::Unknown)?;
        if p.deadline <= now {
            pending.remove(request_id);
            return Err(AnswerError::Expired);
        }
        if voice && !p.voice_ok {
            return Err(AnswerError::NotVoice);
        }
        if approved && now.saturating_duration_since(p.registered_at) < MIN_APPROVE_DELAY {
            return Err(AnswerError::TooFast);
        }
        self.mark_changed(now);
        Ok(pending.remove(request_id).and_then(|p| p.digest))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zeroize_json_clears_every_string() {
        let mut v = json!({ "typed": { "message": { "text": "Bonjour Maman" },
            "items": [{ "text": "J'arrive", "chars": 8 }] }, "kind": "confirm" });
        zeroize_json(&mut v);
        let left = v.to_string();
        for secret in ["Bonjour Maman", "J'arrive", "confirm"] {
            assert!(!left.contains(secret), "{left}");
        }
        assert_eq!(v["typed"]["items"][0]["chars"], 8);
    }

    #[test]
    fn display_text_strips_invisible_and_elides_middle() {
        assert_eq!(display_text("a\u{202E}b\u{200B}c\u{7}", 10), "abc");
        assert_eq!(
            display_text(
                "a\u{3164}b\u{FE0F}c\u{E0041}d\u{E0100}e\u{FFA0}f\u{2028}",
                10
            ),
            "abcdef"
        );
        let long = format!("{}X{}", "a".repeat(40), "b".repeat(40));
        let shown = display_text(&long, 21);
        assert_eq!(shown.chars().count(), 21);
        assert!(
            shown.starts_with("aaaaaaaaaa…") && shown.ends_with("bbbbbbbbbb"),
            "{shown}"
        );
    }

    #[test]
    fn fit_keeps_short_parts_and_bounds_total() {
        let short = fit("A « {} » B {}", &["court".into(), "x".repeat(500)]);
        assert!(short.starts_with("A « court » B xx"), "{short}");
        assert_eq!(short.chars().count(), TEXT_MAX_CHARS);
        let all_short = fit("A {} B {}", &["a".into(), "b".into()]);
        assert_eq!(all_short, "A a B b");
    }

    #[test]
    fn display_path_is_home_relative() {
        let home = Path::new("/Users/u");
        assert_eq!(
            display_path(Path::new("/Users/u/Factures"), Some(home)),
            "~/Factures"
        );
        assert_eq!(display_path(Path::new("/Users/u"), Some(home)), "~");
        assert_eq!(
            display_path(Path::new("/Volumes/X"), Some(home)),
            "/Volumes/X"
        );
    }

    #[test]
    fn confirms_are_single_use_bounded_and_unique() {
        let c = Confirms::default();
        let now = Instant::now();
        let later = now + MIN_APPROVE_DELAY;
        assert!(c.register("r1", Some([1; 32]), false, false, now));
        assert!(!c.register("r1", None, false, false, now));
        assert_eq!(c.take("r1", true, later), Ok(Some([1; 32])));
        assert_eq!(c.take("r1", true, later), Err(AnswerError::Unknown));
        assert!(c.register("r2", None, false, false, now));
        assert_eq!(
            c.take("r2", true, now + CONFIRM_WINDOW),
            Err(AnswerError::Expired)
        );
        assert_eq!(c.take("r2", false, now), Err(AnswerError::Unknown));
        assert!(c.register("r3", None, false, false, now));
        c.close("r3");
        assert_eq!(c.take("r3", false, now), Err(AnswerError::Unknown));
    }

    #[test]
    fn any_pending_until_closed_taken_or_expired() {
        let c = Confirms::default();
        let now = Instant::now();
        assert!(!c.any_pending(now));
        assert!(c.register("r1", None, false, false, now));
        assert!(c.any_pending(now));
        assert!(!c.any_pending(now + CONFIRM_WINDOW));
        c.close("r1");
        assert!(!c.any_pending(now));
        assert!(c.register("r2", None, false, false, now));
        assert_eq!(c.take("r2", false, now), Ok(None));
        assert!(!c.any_pending(now));
    }

    #[test]
    fn approval_before_min_delay_is_refused_and_request_stays_pending() {
        let c = Confirms::default();
        let now = Instant::now();
        assert!(c.register("r1", Some([2; 32]), false, false, now));
        assert_eq!(
            c.take("r1", true, now + Duration::from_millis(100)),
            Err(AnswerError::TooFast)
        );
        assert_eq!(
            c.take("r1", true, now + Duration::from_millis(699)),
            Err(AnswerError::TooFast)
        );
        // Toujours en attente : le vrai clic, plus tard, approuve.
        assert_eq!(
            c.take("r1", true, now + Duration::from_millis(800)),
            Ok(Some([2; 32]))
        );
        // Un refus passe tout de suite.
        assert!(c.register("r2", Some([3; 32]), false, false, now));
        assert_eq!(
            c.take("r2", false, now + Duration::from_millis(50)),
            Ok(Some([3; 32]))
        );
        assert_eq!(
            c.take("r2", true, now + Duration::from_secs(1)),
            Err(AnswerError::Unknown)
        );
    }
}
