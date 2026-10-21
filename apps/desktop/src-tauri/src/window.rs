//! Placement des fenêtres : orbe toujours visible, saisie et bulle près de l'orbe.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tauri::{AppHandle, LogicalPosition, LogicalSize, Manager, Monitor, State, WebviewWindow};

/// Rectangle d'écran en pixels logiques.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Marge à laisser entre l'orbe et les bords de l'écran principal lors d'un repli.
pub const EDGE_MARGIN: i32 = 24;

/// Vrai si l'orbe de `size` posé en `pos` recouvre au moins un pixel de `r`.
fn intersects(pos: (i32, i32), size: (u32, u32), r: &Rect) -> bool {
    let (px, py) = (i64::from(pos.0), i64::from(pos.1));
    let (pr, pb) = (px + i64::from(size.0), py + i64::from(size.1));
    let (rx, ry) = (i64::from(r.x), i64::from(r.y));
    let (rr, rb) = (rx + i64::from(r.width), ry + i64::from(r.height));
    px < rr && pr > rx && py < rb && pb > ry
}

/// Garde l'orbe visible : si elle ne touche aucun écran (écran débranché), la replace en bas à
/// droite de l'écran principal, à `EDGE_MARGIN` des bords. Par convention `monitors[0]` est
/// l'écran principal. Sans écran connu, la position est rendue telle quelle.
pub fn clamp_to_visible(pos: (i32, i32), size: (u32, u32), monitors: &[Rect]) -> (i32, i32) {
    let Some(primary) = monitors.first() else {
        return pos;
    };
    if monitors.iter().any(|m| intersects(pos, size, m)) {
        return pos;
    }
    let x = i64::from(primary.x) + i64::from(primary.width)
        - i64::from(size.0)
        - i64::from(EDGE_MARGIN);
    let y = i64::from(primary.y) + i64::from(primary.height)
        - i64::from(size.1)
        - i64::from(EDGE_MARGIN);
    (x as i32, y as i32)
}

/// Écart entre l'orbe et une fenêtre posée à côté, et marge minimale aux bords de l'écran.
pub const NEAR_ORB_MARGIN: i32 = 12;

/// Rend `v` dans `[lo, hi]` ; si l'intervalle est vide (fenêtre trop grande), `lo`.
fn clamp_or_low(v: i64, lo: i64, hi: i64) -> i64 {
    if hi < lo {
        lo
    } else {
        v.clamp(lo, hi)
    }
}

/// Position d'une fenêtre de `size` à côté de l'orbe : à gauche, centrée verticalement sur
/// l'orbe ; s'il n'y a pas la place, à droite ; toujours entièrement dans `monitor`, à `margin`
/// de ses bords (une fenêtre plus grande que l'écran est collée à son coin haut gauche).
pub fn place_near_orb(orb: Rect, size: (u32, u32), monitor: Rect, margin: i32) -> (i32, i32) {
    let (w, h) = (i64::from(size.0), i64::from(size.1));
    let m = i64::from(margin);
    let (left, top) = (i64::from(monitor.x) + m, i64::from(monitor.y) + m);
    let right = i64::from(monitor.x) + i64::from(monitor.width) - m;
    let bottom = i64::from(monitor.y) + i64::from(monitor.height) - m;
    let (ox, oy) = (i64::from(orb.x), i64::from(orb.y));
    let (ow, oh) = (i64::from(orb.width), i64::from(orb.height));
    let on_left = ox - m - w;
    let on_right = ox + ow + m;
    let x = if on_left >= left {
        on_left
    } else if on_right + w <= right {
        on_right
    } else {
        // Ni à gauche ni à droite : au plus près de l'orbe, dans l'écran.
        on_left
    };
    let x = clamp_or_low(x, left, right - w);
    let y = clamp_or_low(oy + oh / 2 - h / 2, top, bottom - h);
    (x as i32, y as i32)
}

/// Position d'une fenêtre dont la hauteur suivra son contenu jusqu'à `max_height` : placée
/// comme `place_near_orb`, puis remontée si besoin pour qu'à sa hauteur maximale elle tienne
/// encore dans l'écran. Son bord haut reste ensuite fixe : elle grandit vers le bas, jamais
/// recentrée sous le curseur.
pub fn anchor_near_orb(
    orb: Rect,
    size: (u32, u32),
    monitor: Rect,
    margin: i32,
    max_height: u32,
) -> (i32, i32) {
    let (x, y) = place_near_orb(orb, size, monitor, margin);
    let top = i64::from(monitor.y) + i64::from(margin);
    let lowest = i64::from(monitor.y) + i64::from(monitor.height)
        - i64::from(margin)
        - i64::from(max_height.max(size.1));
    (x, clamp_or_low(i64::from(y), top, lowest) as i32)
}

/// Écran sous le centre de l'orbe ; à défaut, l'écran principal (`monitors[0]`).
pub fn monitor_for(orb: Rect, monitors: &[Rect]) -> Option<Rect> {
    let center = (
        i64::from(orb.x) + i64::from(orb.width) / 2,
        i64::from(orb.y) + i64::from(orb.height) / 2,
    );
    monitors
        .iter()
        .find(|m| {
            let (mx, my) = (i64::from(m.x), i64::from(m.y));
            center.0 >= mx
                && center.0 < mx + i64::from(m.width)
                && center.1 >= my
                && center.1 < my + i64::from(m.height)
        })
        .or_else(|| monitors.first())
        .copied()
}

/// Convertit le rectangle physique d'un écran en pixels logiques avec l'échelle de cet écran.
pub fn monitor_rect(position: (i32, i32), size: (u32, u32), scale: f64) -> Rect {
    Rect {
        x: (f64::from(position.0) / scale).round() as i32,
        y: (f64::from(position.1) / scale).round() as i32,
        width: (f64::from(size.0) / scale).round() as u32,
        height: (f64::from(size.1) / scale).round() as u32,
    }
}

/// Écrans connus en pixels logiques (zone utile, échelle propre à chaque écran), principal en premier.
fn logical_monitors(window: &WebviewWindow) -> tauri::Result<Vec<Rect>> {
    let to_rect = |m: &Monitor| {
        let area = m.work_area();
        monitor_rect(
            (area.position.x, area.position.y),
            (area.size.width, area.size.height),
            m.scale_factor(),
        )
    };
    let primary = window.primary_monitor()?.map(|m| to_rect(&m));
    let mut rects: Vec<Rect> = primary.into_iter().collect();
    for m in window.available_monitors()? {
        let r = to_rect(&m);
        if !rects.contains(&r) {
            rects.push(r);
        }
    }
    Ok(rects)
}

/// Rectangle logique d'une fenêtre (position et taille extérieures).
fn logical_rect(window: &WebviewWindow) -> Result<Rect, String> {
    let scale = window.scale_factor().map_err(|e| e.to_string())?;
    let pos = window
        .outer_position()
        .map_err(|e| e.to_string())?
        .to_logical::<f64>(scale);
    let size = window
        .outer_size()
        .map_err(|e| e.to_string())?
        .to_logical::<f64>(scale);
    Ok(Rect {
        x: pos.x.round() as i32,
        y: pos.y.round() as i32,
        width: size.width.round() as u32,
        height: size.height.round() as u32,
    })
}

/// Pose `window` (taille logique `size`) à côté de l'orbe, sur l'écran de l'orbe. Sans orbe ni
/// écran connu, la fenêtre garde sa place.
pub fn place_next_to_orb(window: &WebviewWindow, size: (u32, u32)) -> Result<(), String> {
    place_with(window, size, |orb, monitor| {
        place_near_orb(orb, size, monitor, NEAR_ORB_MARGIN)
    })
}

/// Comme `place_next_to_orb`, mais ancrée pour grandir jusqu'à `max_height` (voir
/// `anchor_near_orb`).
pub fn anchor_next_to_orb(
    window: &WebviewWindow,
    size: (u32, u32),
    max_height: u32,
) -> Result<(), String> {
    place_with(window, size, |orb, monitor| {
        anchor_near_orb(orb, size, monitor, NEAR_ORB_MARGIN, max_height)
    })
}

fn place_with(
    window: &WebviewWindow,
    size: (u32, u32),
    position: impl Fn(Rect, Rect) -> (i32, i32),
) -> Result<(), String> {
    let app = window.app_handle();
    let Some(orb) = app.get_webview_window(ORB_LABEL) else {
        return Ok(());
    };
    let orb_rect = logical_rect(&orb)?;
    let monitors = logical_monitors(&orb).map_err(|e| e.to_string())?;
    let Some(monitor) = monitor_for(orb_rect, &monitors) else {
        return Ok(());
    };
    let (x, y) = position(orb_rect, monitor);
    window
        .set_size(LogicalSize::new(f64::from(size.0), f64::from(size.1)))
        .map_err(|e| e.to_string())?;
    window
        .set_position(LogicalPosition::new(f64::from(x), f64::from(y)))
        .map_err(|e| e.to_string())
}

/// Area the orb and Legba's bubble at its tallest can cover (wherever `anchor_near_orb` puts it,
/// whatever its height when shown), plus `NEAR_ORB_MARGIN`, in screen logical coordinates.
// shortcut: same geometry as step 8's `graph_keepout` (unclipped); use it once step 8 is merged.
pub fn orb_keepout(orb: Rect, monitor: Rect) -> Rect {
    use crate::agent::{BUBBLE_MAX_HEIGHT, BUBBLE_MIN_HEIGHT, BUBBLE_WIDTH};
    let at = |h| {
        anchor_near_orb(
            orb,
            (BUBBLE_WIDTH, h),
            monitor,
            NEAR_ORB_MARGIN,
            BUBBLE_MAX_HEIGHT,
        )
    };
    // The bubble's top is fixed when shown and moves up as its first height grows.
    let (bx, top) = at(BUBBLE_MAX_HEIGHT);
    let (_, low) = at(BUBBLE_MIN_HEIGHT);
    let m = i64::from(NEAR_ORB_MARGIN);
    let left = i64::from(orb.x).min(i64::from(bx)) - m;
    let right =
        (i64::from(orb.x) + i64::from(orb.width)).max(i64::from(bx) + i64::from(BUBBLE_WIDTH)) + m;
    let upper = i64::from(orb.y).min(i64::from(top)) - m;
    let lower = (i64::from(orb.y) + i64::from(orb.height))
        .max(i64::from(low) + i64::from(BUBBLE_MAX_HEIGHT))
        + m;
    Rect {
        x: left as i32,
        y: upper as i32,
        width: (right - left) as u32,
        height: (lower - upper) as u32,
    }
}

fn clear_of(pos: (f64, f64), size: (f64, f64), k: Rect) -> bool {
    let (kx, ky) = (f64::from(k.x), f64::from(k.y));
    pos.0 >= kx + f64::from(k.width)
        || pos.0 + size.0 <= kx
        || pos.1 >= ky + f64::from(k.height)
        || pos.1 + size.1 <= ky
}

/// Position of a window of `size` in `work`: centred if that is clear of `keepout`; else centred
/// on the side of `work` opposite the keep-out (left/right first, then top/bottom), `margin` from
/// the edges; if nothing fits, the corner farthest from the keep-out.
pub fn place_clear_of(keepout: Rect, size: (f64, f64), work: Rect, margin: f64) -> (f64, f64) {
    let (w, h) = size;
    let (wx, wy) = (f64::from(work.x), f64::from(work.y));
    let (ww, wh) = (f64::from(work.width), f64::from(work.height));
    let centre = (wx + (ww - w) / 2.0, wy + (wh - h) / 2.0);
    if clear_of(centre, size, keepout) {
        return centre;
    }
    let (kx, ky) = (f64::from(keepout.x), f64::from(keepout.y));
    let (kw, kh) = (f64::from(keepout.width), f64::from(keepout.height));
    let (left, top) = (wx + margin, wy + margin);
    let (right, bottom) = (wx + ww - margin, wy + wh - margin);
    let (kcx, kcy) = (kx + kw / 2.0, ky + kh / 2.0);
    // Free band opposite the keep-out on each axis.
    let (h_lo, h_hi) = if kcx >= wx + ww / 2.0 {
        (left, kx - margin)
    } else {
        (kx + kw + margin, right)
    };
    if h_hi - h_lo >= w && bottom - top >= h {
        return (
            h_lo + (h_hi - h_lo - w) / 2.0,
            centre.1.clamp(top, bottom - h),
        );
    }
    let (v_lo, v_hi) = if kcy >= wy + wh / 2.0 {
        (top, ky - margin)
    } else {
        (ky + kh + margin, bottom)
    };
    if v_hi - v_lo >= h && right - left >= w {
        return (
            centre.0.clamp(left, right - w),
            v_lo + (v_hi - v_lo - h) / 2.0,
        );
    }
    let corners = [
        (left, top),
        (right - w, top),
        (left, bottom - h),
        (right - w, bottom - h),
    ];
    let distance = |p: &(f64, f64)| (p.0 + w / 2.0 - kcx).hypot(p.1 + h / 2.0 - kcy);
    corners
        .into_iter()
        .max_by(|a, b| distance(a).total_cmp(&distance(b)))
        .unwrap_or(centre)
}

/// `place_clear_of` with the first of `sizes` (largest first) that stays clear of `keepout`;
/// otherwise the last size, wherever `place_clear_of` puts it.
pub fn fit_clear_of(
    keepout: Rect,
    sizes: &[(f64, f64)],
    work: Rect,
    margin: f64,
) -> ((f64, f64), (f64, f64)) {
    let mut last = ((f64::from(work.x), f64::from(work.y)), (0.0, 0.0));
    for &size in sizes {
        let pos = place_clear_of(keepout, size, work, margin);
        last = (pos, size);
        if clear_of(pos, size, keepout) {
            break;
        }
    }
    last
}

/// Places `window` on the orb's screen, clear of the orb and its bubble (`fit_clear_of`). Without
/// an orb or a known screen, the window keeps its place.
pub fn place_clear_of_orb(
    window: &WebviewWindow,
    sizes: &[(f64, f64)],
    margin: f64,
) -> Result<(), String> {
    let app = window.app_handle();
    let Some(orb) = app.get_webview_window(ORB_LABEL) else {
        return Ok(());
    };
    let orb_rect = logical_rect(&orb)?;
    let monitors = logical_monitors(&orb).map_err(|e| e.to_string())?;
    let Some(monitor) = monitor_for(orb_rect, &monitors) else {
        return Ok(());
    };
    let ((x, y), (w, h)) = fit_clear_of(orb_keepout(orb_rect, monitor), sizes, monitor, margin);
    window
        .set_size(LogicalSize::new(w, h))
        .map_err(|e| e.to_string())?;
    window
        .set_position(LogicalPosition::new(x, y))
        .map_err(|e| e.to_string())
}

/// Logical outer size of `window`.
pub fn logical_size(window: &WebviewWindow) -> Result<(f64, f64), String> {
    logical_rect(window).map(|r| (f64::from(r.width), f64::from(r.height)))
}

/// Étiquette de la fenêtre de l'orbe.
pub const ORB_LABEL: &str = "orb";

/// Unit-clamped direction from the orb's centre to the target's centre, y up; `(0, 0)` when the
/// centres coincide. Far targets give a unit vector; closer than 320 pt, a shorter one.
pub fn gaze_toward(orb: Rect, target: Rect) -> (f64, f64) {
    let centre = |r: Rect| {
        (
            f64::from(r.x) + f64::from(r.width) / 2.0,
            f64::from(r.y) + f64::from(r.height) / 2.0,
        )
    };
    let (ox, oy) = centre(orb);
    let (tx, ty) = centre(target);
    let (dx, dy) = (tx - ox, oy - ty);
    let d = dx.hypot(dy);
    if d < 1.0 {
        return (0.0, 0.0);
    }
    let k = (d / 320.0).min(1.0) / d;
    (dx * k, dy * k)
}

/// Payload of `orb-gaze` (`null` when the card is gone).
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct Gaze {
    pub x: f64,
    pub y: f64,
}

/// Tells the orb where Legba's bubble is (`None`: hidden), so its eyes look at the card.
pub fn emit_gaze(app: &AppHandle, bubble: Option<&WebviewWindow>) {
    use tauri::Emitter;
    let gaze = bubble.and_then(|b| {
        let orb = app.get_webview_window(ORB_LABEL)?;
        let (x, y) = gaze_toward(logical_rect(&orb).ok()?, logical_rect(b).ok()?);
        Some(Gaze { x, y })
    });
    let _ = app.emit_to(ORB_LABEL, "orb-gaze", gaze);
}

/// Indique si l'orbe a déjà été placée (et donc affichée) ; sert au filet de sécurité du démarrage.
#[derive(Default)]
pub struct OrbPlaced(AtomicBool);

fn place(window: &WebviewWindow, position: Option<(i32, i32)>) -> Result<(i32, i32), String> {
    let scale = window.scale_factor().map_err(|e| e.to_string())?;
    let size = window.outer_size().map_err(|e| e.to_string())?;
    let size = (
        (f64::from(size.width) / scale).round() as u32,
        (f64::from(size.height) / scale).round() as u32,
    );
    let monitors = logical_monitors(window).map_err(|e| e.to_string())?;
    // Sans position enregistrée, on part d'un point hors écran pour obtenir le repli par défaut.
    let wanted = position.unwrap_or((i32::MAX / 2, i32::MAX / 2));
    let target = match (monitors.is_empty(), position) {
        // Aucun écran connu : on ne peut rien calculer, la fenêtre garde sa place.
        (true, None) => None,
        _ => Some(clamp_to_visible(wanted, size, &monitors)),
    };
    if let Some((x, y)) = target {
        window
            .set_position(LogicalPosition::new(f64::from(x), f64::from(y)))
            .map_err(|e| e.to_string())?;
    }
    window.show().map_err(|e| e.to_string())?;
    Ok(target.unwrap_or_default())
}

/// Place l'orbe à `position` (pixels logiques) si elle est visible, sinon en bas à droite de
/// l'écran principal ; sans position, c'est la position par défaut. Puis affiche la fenêtre.
/// Rend la position retenue.
#[tauri::command]
pub fn orb_place(
    window: WebviewWindow,
    placed: State<'_, OrbPlaced>,
    position: Option<(i32, i32)>,
) -> Result<(i32, i32), String> {
    if window.label() != ORB_LABEL {
        return Err("fenêtre non autorisée".into());
    }
    let result = place(&window, position)?;
    placed.0.store(true, Ordering::SeqCst);
    Ok(result)
}

/// Position logique de l'orbe (coin haut gauche), pour l'enregistrer après un glisser.
#[tauri::command]
pub fn orb_position(window: WebviewWindow) -> Result<(i32, i32), String> {
    if window.label() != ORB_LABEL {
        return Err("fenêtre non autorisée".into());
    }
    let r = logical_rect(&window)?;
    Ok((r.x, r.y))
}

/// Filet de sécurité : si l'interface n'a pas placé l'orbe après `delay`, l'affiche au défaut.
pub fn show_orb_after(app: &AppHandle, delay: Duration) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(delay).await;
        let placed = app.state::<OrbPlaced>();
        if placed.0.load(Ordering::SeqCst) {
            return;
        }
        if let Some(window) = app.get_webview_window(ORB_LABEL) {
            log::warn!("l'interface n'a pas placé l'orbe : affichage par défaut");
            let _ = place(&window, None);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Rect = Rect {
        x: 0,
        y: 0,
        width: 1920,
        height: 1080,
    };

    #[test]
    fn gaze_points_at_bubble() {
        let orb = orb_at(1700, 900);
        // Bubble below-left of the orb.
        let bubble = Rect {
            x: 1300,
            y: 1000,
            width: 320,
            height: 240,
        };
        let (x, y) = gaze_toward(orb, bubble);
        assert!(x < 0.0 && y < 0.0, "{x} {y}");
        assert!((x.hypot(y) - 1.0).abs() < 1e-9);
        assert_eq!(gaze_toward(orb, orb), (0.0, 0.0));
        // A close card gives a shorter look.
        let near = Rect {
            x: orb.x + 100,
            ..orb
        };
        let (nx, ny) = gaze_toward(orb, near);
        assert!(nx > 0.0 && nx < 1.0 && ny.abs() < 1e-9);
    }

    #[test]
    fn keeps_position_inside_a_screen() {
        assert_eq!(
            clamp_to_visible((100, 200), (160, 160), &[SCREEN]),
            (100, 200)
        );
    }

    #[test]
    fn moves_orb_of_unplugged_screen_to_bottom_right_of_primary() {
        assert_eq!(
            clamp_to_visible((5000, 300), (160, 160), &[SCREEN]),
            (1920 - 160 - 24, 1080 - 160 - 24)
        );
    }

    #[test]
    fn partial_overlap_counts_as_visible() {
        assert_eq!(
            clamp_to_visible((1850, 100), (160, 160), &[SCREEN]),
            (1850, 100)
        );
    }

    #[test]
    fn accepts_a_secondary_screen_and_offsets_the_fallback() {
        let second = Rect {
            x: 1920,
            y: 0,
            width: 1280,
            height: 720,
        };
        assert_eq!(
            clamp_to_visible((2500, 100), (160, 160), &[SCREEN, second]),
            (2500, 100)
        );
        let primary = Rect {
            x: 100,
            y: 50,
            width: 800,
            height: 600,
        };
        assert_eq!(
            clamp_to_visible((-9000, 0), (160, 160), &[primary]),
            (100 + 800 - 160 - 24, 50 + 600 - 160 - 24)
        );
    }

    #[test]
    fn no_monitor_leaves_position_unchanged() {
        assert_eq!(clamp_to_visible((5, 6), (160, 160), &[]), (5, 6));
    }

    const ORB: (u32, u32) = (160, 160);

    fn orb_at(x: i32, y: i32) -> Rect {
        Rect {
            x,
            y,
            width: ORB.0,
            height: ORB.1,
        }
    }

    fn inside(pos: (i32, i32), size: (u32, u32), screen: &Rect, margin: i32) -> bool {
        pos.0 >= screen.x + margin
            && pos.1 >= screen.y + margin
            && pos.0 + size.0 as i32 <= screen.x + screen.width as i32 - margin
            && pos.1 + size.1 as i32 <= screen.y + screen.height as i32 - margin
    }

    #[test]
    fn place_near_orb_at_right_edge_goes_left() {
        let orb = orb_at(1920 - 160 - 24, 500);
        let (x, y) = place_near_orb(orb, (320, 240), SCREEN, 12);
        assert_eq!(x, orb.x - 12 - 320);
        // Centrée verticalement sur l'orbe.
        assert_eq!(y, 500 + 80 - 120);
    }

    #[test]
    fn place_near_orb_at_left_edge_goes_right() {
        let orb = orb_at(10, 300);
        let (x, _) = place_near_orb(orb, (320, 240), SCREEN, 12);
        assert_eq!(x, 10 + 160 + 12);
    }

    #[test]
    fn place_near_orb_never_leaves_the_screen() {
        let sizes = [(320, 240), (360, 52), (1900, 50), (100, 1070)];
        let spots = [
            (-500, -500),
            (0, 0),
            (1760, 920),
            (900, 1000),
            (5000, 5000),
            (800, -100),
        ];
        for size in sizes {
            for (x, y) in spots {
                let pos = place_near_orb(orb_at(x, y), size, SCREEN, 12);
                let fits = size.0 as i32 <= 1920 - 24 && size.1 as i32 <= 1080 - 24;
                if fits {
                    assert!(
                        inside(pos, size, &SCREEN, 12),
                        "{size:?} {x},{y} -> {pos:?}"
                    );
                } else {
                    // Trop grande pour la marge : collée au coin haut gauche de la zone utile.
                    assert!(pos.0 >= 12 && pos.1 >= 12, "{size:?} {x},{y} -> {pos:?}");
                }
            }
        }
        // Écran secondaire décalé : jamais sur l'écran principal.
        let second = Rect {
            x: 1920,
            y: -200,
            width: 1280,
            height: 800,
        };
        let pos = place_near_orb(orb_at(1925, -190), (320, 240), second, 12);
        assert!(inside(pos, (320, 240), &second, 12), "{pos:?}");
    }

    #[test]
    fn anchored_window_keeps_room_to_grow_down() {
        // Orbe au milieu : même place que `place_near_orb` (place pour grandir).
        let mid = orb_at(1736, 400);
        assert_eq!(
            anchor_near_orb(mid, (320, 60), SCREEN, 12, 240),
            place_near_orb(mid, (320, 60), SCREEN, 12)
        );
        // Orbe en bas : remontée pour qu'une bulle de 240 tienne au-dessus de la marge.
        let low = orb_at(1736, 1080 - 160 - 12);
        let (_, y) = anchor_near_orb(low, (320, 60), SCREEN, 12, 240);
        assert_eq!(y, 1080 - 12 - 240);
        // Orbe en haut : jamais au-dessus de l'écran.
        let (_, y) = anchor_near_orb(orb_at(1736, -50), (320, 60), SCREEN, 12, 240);
        assert_eq!(y, 12);
    }

    #[test]
    fn monitor_for_picks_the_screen_under_the_orb_center() {
        let second = Rect {
            x: 1920,
            y: 0,
            width: 1280,
            height: 720,
        };
        let screens = [SCREEN, second];
        assert_eq!(monitor_for(orb_at(2000, 100), &screens), Some(second));
        assert_eq!(monitor_for(orb_at(100, 100), &screens), Some(SCREEN));
        // Hors de tout écran : l'écran principal.
        assert_eq!(monitor_for(orb_at(-9000, 0), &screens), Some(SCREEN));
        assert_eq!(monitor_for(orb_at(0, 0), &[]), None);
    }

    #[test]
    fn converts_each_monitor_with_its_own_scale() {
        // Principal Retina 2x (3840x2160 physiques), secondaire 1x à sa droite.
        let primary = monitor_rect((0, 0), (3840, 2160), 2.0);
        let secondary = monitor_rect((3840, 0), (1920, 1080), 1.0);
        assert_eq!(
            primary,
            Rect {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080
            }
        );
        assert_eq!(
            secondary,
            Rect {
                x: 3840,
                y: 0,
                width: 1920,
                height: 1080
            }
        );
    }
}
