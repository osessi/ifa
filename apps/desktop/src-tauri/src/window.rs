//! Placement des fenêtres : orbe toujours visible, saisie et bulle près de l'orbe.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tauri::{AppHandle, LogicalPosition, LogicalSize, Manager, Monitor, State, WebviewWindow};

/// Rectangle d'écran en pixels logiques.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// The orb window's own size (`tauri.conf.json`), crown folded.
pub const ORB_SIZE: u32 = 160;
/// How far the crown of buttons may reach past the orb window on each side: the window grows by
/// this while the crown is open, and windows placed by the orb meanwhile keep clear of it.
pub const CROWN_INSET: u32 = 90;

/// Sphere radius in points (radius 1 in a ±1.2 view of the 160 pt orb), plus a few points that
/// still count as on the orb (`ORB_HIT_PX` in `orb/crownLogic.ts`).
pub const ORB_HIT: f64 = 80.0 / 1.2 + 7.0;
/// A crown button's radius, its hit slack, and its label box (`orb/crownLogic.ts`, `index.css`).
pub const CROWN_BUTTON_R: f64 = 22.0;
pub const CROWN_HIT_SLACK: f64 = 4.0;
pub const CROWN_LABEL_W: f64 = 96.0;
pub const CROWN_LABEL_H: f64 = 16.0;
pub const CROWN_LABEL_GAP: f64 = 3.0;
/// Room kept between the crown and the screen's visible edge.
const CROWN_EDGE_MARGIN: f64 = 4.0;

/// One crown button: its centre from the orb's centre (points, y down) and where its label goes.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CrownItem {
    pub x: f64,
    pub y: f64,
    pub label_above: bool,
}

/// The five buttons in their fixed order: talk, today, settings, memory, meeting recording
/// (clockwise from the top when there is room all round).
pub type CrownLayout = [CrownItem; 5];

fn crown_item(angle_deg: f64, r: f64) -> CrownItem {
    let a = angle_deg.to_radians();
    let (x, y) = (r * a.cos(), r * a.sin());
    CrownItem {
        x,
        y,
        label_above: y < -30.0,
    }
}

/// Box (x0, y0, x1, y1) covered by a button and its label, from the orb's centre.
fn crown_box(it: &CrownItem) -> (f64, f64, f64, f64) {
    let r = CROWN_BUTTON_R;
    let label = CROWN_LABEL_GAP + CROWN_LABEL_H;
    let (top, bottom) = if it.label_above {
        (it.y - r - label, it.y + r)
    } else {
        (it.y - r, it.y + r + label)
    };
    let half = (CROWN_LABEL_W / 2.0).max(r);
    (it.x - half, top, it.x + half, bottom)
}

/// Where the crown's buttons go for an orb centred at `centre` on a screen whose visible area is
/// `visible` (logical points): the cross when there is room all round, else a half ring, then a
/// tighter quarter ring, turned toward the free side, so all five stay on screen.
pub fn crown_layout(centre: (f64, f64), visible: Rect) -> CrownLayout {
    let (cx, cy) = centre;
    let (vx0, vy0) = (f64::from(visible.x), f64::from(visible.y));
    let (vx1, vy1) = (
        vx0 + f64::from(visible.width),
        vy0 + f64::from(visible.height),
    );
    let fits = |l: &CrownLayout| {
        l.iter().all(|it| {
            let (x0, y0, x1, y1) = crown_box(it);
            cx + x0 >= vx0 + CROWN_EDGE_MARGIN
                && cy + y0 >= vy0 + CROWN_EDGE_MARGIN
                && cx + x1 <= vx1 - CROWN_EDGE_MARGIN
                && cy + y1 <= vy1 - CROWN_EDGE_MARGIN
        })
    };
    let ring =
        |centre_deg: f64, spread: [f64; 5], r: f64| spread.map(|d| crown_item(centre_deg + d, r));
    let cross = ring(0.0, [-90.0, -18.0, 54.0, 126.0, 198.0], 100.0);
    if fits(&cross) {
        return cross;
    }
    // Toward the roomiest side: away from the edges the orb is close to.
    let (left, right, top, bottom) = (cx - vx0, vx1 - cx, cy - vy0, vy1 - cy);
    let dir = (bottom - top).atan2(right - left).to_degrees();
    let half = ring(dir, [-80.0, -40.0, 0.0, 40.0, 80.0], 100.0);
    if fits(&half) {
        return half;
    }
    ring(dir, [-48.0, -24.0, 0.0, 24.0, 48.0], 120.0)
}

/// The pointer at (dx, dy) points from the orb's centre is on the orb or, with `crown` open, on a
/// button or its label: there the orb window takes the clicks, elsewhere they go to the apps behind.
pub fn on_orb_shape(dx: f64, dy: f64, crown: Option<&CrownLayout>) -> bool {
    if dx.hypot(dy) <= ORB_HIT {
        return true;
    }
    crown.is_some_and(|items| {
        items.iter().any(|it| {
            let (x0, y0, x1, y1) = crown_box(it);
            (dx - it.x).hypot(dy - it.y) <= CROWN_BUTTON_R + CROWN_HIT_SLACK
                || (dx >= x0 && dx <= x1 && dy >= y0 && dy <= y1)
        })
    })
}

/// The orb's footprint with its crown room, centred on the orb window (whatever its current size).
pub fn orb_footprint(window: Rect) -> Rect {
    let half = (ORB_SIZE / 2 + CROWN_INSET) as i32;
    let (cx, cy) = (
        window.x + (window.width / 2) as i32,
        window.y + (window.height / 2) as i32,
    );
    Rect {
        x: cx - half,
        y: cy - half,
        width: 2 * half as u32,
        height: 2 * half as u32,
    }
}

/// The orb as other windows must keep clear of it: its window, or the crown's room while the crown
/// is open (asked to fold: placing a bubble, alerts or the panel is not a moment for the crown).
fn orb_placement_rect(app: &AppHandle, orb: &WebviewWindow) -> Result<Rect, String> {
    let r = logical_rect(orb)?;
    if crown_open(app) {
        use tauri::Emitter;
        let _ = app.emit_to(ORB_LABEL, "orb-fold", ());
        return Ok(orb_footprint(r));
    }
    Ok(r)
}

/// Top-left corner of the orb itself (crown folded) in a window of any size around the same centre.
pub fn orb_corner(window: Rect) -> (i32, i32) {
    let half = (ORB_SIZE / 2) as i32;
    (
        window.x + (window.width / 2) as i32 - half,
        window.y + (window.height / 2) as i32 - half,
    )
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

/// Frame of the memory graph window: the work area of the orb's screen (a normal window, never a
/// separate full-screen Space).
pub fn graph_frame(orb: Rect, monitors: &[Rect]) -> Option<Rect> {
    monitor_for(orb, monitors)
}

/// Area of the graph window its HUD must leave free, in the window's local logical coordinates:
/// the orb, Legba's bubble at its tallest (wherever `anchor_near_orb` puts it, whatever its
/// height when it was shown) and the alerts at their tallest (next to the orb, or wherever
/// `place_alerts_by_bubble` moves them), plus `NEAR_ORB_MARGIN`, clipped to the window. `None`:
/// the orb is elsewhere.
pub fn graph_keepout(orb: Rect, monitor: Rect, window: Rect) -> Option<Rect> {
    use crate::agent::{BUBBLE_MAX_HEIGHT, BUBBLE_MIN_HEIGHT, BUBBLE_WIDTH};
    let m = i64::from(NEAR_ORB_MARGIN);
    let (mut left, mut upper) = (i64::from(orb.x), i64::from(orb.y));
    let mut right = left + i64::from(orb.width);
    let mut lower = upper + i64::from(orb.height);
    let mut add = |(x, y): (i32, i32), (w, h): (u32, u32)| {
        left = left.min(i64::from(x));
        upper = upper.min(i64::from(y));
        right = right.max(i64::from(x) + i64::from(w));
        lower = lower.max(i64::from(y) + i64::from(h));
    };
    // Each window's top is fixed when shown (from its first height); it then grows to its max.
    let bubble_size = (BUBBLE_WIDTH, BUBBLE_MAX_HEIGHT);
    let alerts_size = (ALERTS_SIZE.0, ALERTS_MAX_HEIGHT);
    for first in BUBBLE_MIN_HEIGHT..=BUBBLE_MAX_HEIGHT {
        let (bx, by) = anchor_near_orb(
            orb,
            (BUBBLE_WIDTH, first),
            monitor,
            NEAR_ORB_MARGIN,
            BUBBLE_MAX_HEIGHT,
        );
        add((bx, by), bubble_size);
        let bubble = Rect {
            x: bx,
            y: by,
            width: BUBBLE_WIDTH,
            height: first,
        };
        if let Some(pos) = place_alerts_by_bubble(orb, bubble, monitor, NEAR_ORB_MARGIN) {
            add(pos, alerts_size);
        }
    }
    for first in ALERTS_MIN_HEIGHT..=ALERTS_MAX_HEIGHT {
        let pos = anchor_near_orb(
            orb,
            (ALERTS_SIZE.0, first),
            monitor,
            NEAR_ORB_MARGIN,
            ALERTS_MAX_HEIGHT,
        );
        add(pos, alerts_size);
    }
    let (wx, wy) = (i64::from(window.x), i64::from(window.y));
    let (ww, wh) = (i64::from(window.width), i64::from(window.height));
    let (x0, y0) = ((left - m - wx).max(0), (upper - m - wy).max(0));
    let (x1, y1) = ((right + m - wx).min(ww), (lower + m - wy).min(wh));
    (x0 < x1 && y0 < y1).then(|| Rect {
        x: x0 as i32,
        y: y0 as i32,
        width: (x1 - x0) as u32,
        height: (y1 - y0) as u32,
    })
}

/// Where the alerts window goes while the bubble is shown: at the alerts' tallest, clear of the
/// bubble at its tallest (a card must never cover a confirm card), under the bubble, above it, or
/// on the other side of the orb; `None` when none of these fits on `monitor` (alerts held hidden).
pub fn place_alerts_by_bubble(
    orb: Rect,
    bubble: Rect,
    monitor: Rect,
    margin: i32,
) -> Option<(i32, i32)> {
    let size = (ALERTS_SIZE.0, ALERTS_MAX_HEIGHT);
    let bubble = Rect {
        height: bubble.height.max(crate::agent::BUBBLE_MAX_HEIGHT),
        ..bubble
    };
    let m = i64::from(margin);
    let (w, h) = (i64::from(size.0), i64::from(size.1));
    let left = i64::from(monitor.x) + m;
    let right = i64::from(monitor.x) + i64::from(monitor.width) - m;
    let top = i64::from(monitor.y) + m;
    let bottom = i64::from(monitor.y) + i64::from(monitor.height) - m;
    let (bx, by, bh) = (
        i64::from(bubble.x),
        i64::from(bubble.y),
        i64::from(bubble.height),
    );
    let (ox, oy) = (i64::from(orb.x), i64::from(orb.y));
    let (ow, oh) = (i64::from(orb.width), i64::from(orb.height));
    let x_by_bubble = clamp_or_low(bx, left, right - w);
    let x_other_side = if bx + i64::from(bubble.width) / 2 < ox + ow / 2 {
        ox + ow + m
    } else {
        ox - m - w
    };
    let candidates = [
        (x_by_bubble, by + bh + m),
        (x_by_bubble, by - m - h),
        (
            x_other_side,
            clamp_or_low(oy + oh / 2 - h / 2, top, bottom - h),
        ),
    ];
    candidates
        .into_iter()
        .filter(|&(x, y)| x >= left && x + w <= right && y >= top && y + h <= bottom)
        .map(|(x, y)| (x as i32, y as i32))
        .find(|&pos| !intersects(pos, size, &bubble))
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
        Some(place_near_orb(orb, size, monitor, NEAR_ORB_MARGIN))
    })
    .map(drop)
}

/// Comme `place_next_to_orb`, mais ancrée pour grandir jusqu'à `max_height` (voir
/// `anchor_near_orb`).
pub fn anchor_next_to_orb(
    window: &WebviewWindow,
    size: (u32, u32),
    max_height: u32,
) -> Result<(), String> {
    place_with(window, size, |orb, monitor| {
        Some(anchor_near_orb(
            orb,
            size,
            monitor,
            NEAR_ORB_MARGIN,
            max_height,
        ))
    })
    .map(drop)
}

/// False when the window was not moved: no orb, no known screen, or no `position`.
fn place_with(
    window: &WebviewWindow,
    size: (u32, u32),
    position: impl Fn(Rect, Rect) -> Option<(i32, i32)>,
) -> Result<bool, String> {
    let app = window.app_handle();
    let Some(orb) = app.get_webview_window(ORB_LABEL) else {
        return Ok(false);
    };
    let orb_rect = orb_placement_rect(app, &orb)?;
    let monitors = logical_monitors(&orb).map_err(|e| e.to_string())?;
    let Some((x, y)) = monitor_for(orb_rect, &monitors).and_then(|m| position(orb_rect, m)) else {
        return Ok(false);
    };
    window
        .set_size(LogicalSize::new(f64::from(size.0), f64::from(size.1)))
        .map_err(|e| e.to_string())?;
    window
        .set_position(LogicalPosition::new(f64::from(x), f64::from(y)))
        .map_err(|e| e.to_string())?;
    Ok(true)
}

/// Sizes the graph window to the work area of the orb's screen (no orb or screen: unchanged).
pub fn fill_orb_screen(window: &WebviewWindow) -> Result<(), String> {
    let app = window.app_handle();
    let Some(orb) = app.get_webview_window(ORB_LABEL) else {
        return Ok(());
    };
    let monitors = logical_monitors(&orb).map_err(|e| e.to_string())?;
    let Some(frame) = graph_frame(logical_rect(&orb)?, &monitors) else {
        return Ok(());
    };
    window
        .set_size(LogicalSize::new(
            f64::from(frame.width),
            f64::from(frame.height),
        ))
        .map_err(|e| e.to_string())?;
    window
        .set_position(LogicalPosition::new(f64::from(frame.x), f64::from(frame.y)))
        .map_err(|e| e.to_string())
}

/// `graph_keepout` in screen logical coordinates, on the orb's `monitor`: the orb, Legba's bubble
/// and the alerts at their tallest, plus `NEAR_ORB_MARGIN`. Settings and setup stay clear of it.
pub fn orb_keepout(orb: Rect, monitor: Rect) -> Rect {
    graph_keepout(orb, monitor, monitor).map_or(orb, |k| Rect {
        x: k.x + monitor.x,
        y: k.y + monitor.y,
        ..k
    })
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
/// the edges; if nothing fits, the corner farthest from the keep-out. Always inside `work`, its
/// top-left corner first when the window is larger (never under the menu bar).
pub fn place_clear_of(keepout: Rect, size: (f64, f64), work: Rect, margin: f64) -> (f64, f64) {
    let (x, y) = place_anywhere(keepout, size, work, margin);
    let (wx, wy) = (f64::from(work.x), f64::from(work.y));
    let (right, bottom) = (wx + f64::from(work.width), wy + f64::from(work.height));
    (
        x.min(right - size.0).max(wx),
        y.min(bottom - size.1).max(wy),
    )
}

fn place_anywhere(keepout: Rect, size: (f64, f64), work: Rect, margin: f64) -> (f64, f64) {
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
    let orb_rect = orb_placement_rect(app, &orb)?;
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

/// `orb_keepout` for the orb as it is now (its crown's room while open); `None` while it is hidden.
pub fn orb_keepout_now(app: &AppHandle) -> Option<Rect> {
    let orb = app.get_webview_window(ORB_LABEL)?;
    if !orb.is_visible().unwrap_or(false) {
        return None;
    }
    let r = logical_rect(&orb).ok()?;
    let r = if crown_open(app) { orb_footprint(r) } else { r };
    Some(orb_keepout(
        r,
        monitor_for(r, &logical_monitors(&orb).ok()?)?,
    ))
}

/// `graph_keepout` for the current orb and graph windows; `None` if either is missing.
pub fn graph_keepout_now(app: &AppHandle) -> Option<Rect> {
    let orb = app.get_webview_window(ORB_LABEL)?;
    let graph = app.get_webview_window(crate::graph_cmd::GRAPH_LABEL)?;
    let orb_rect = logical_rect(&orb).ok()?;
    let orb_rect = if crown_open(app) {
        orb_footprint(orb_rect)
    } else {
        orb_rect
    };
    let monitor = monitor_for(orb_rect, &logical_monitors(&orb).ok()?)?;
    // The title bar is an overlay: the webview starts at the window's top-left corner.
    graph_keepout(orb_rect, monitor, logical_rect(&graph).ok()?)
}

/// Étiquette de la fenêtre de l'orbe.
pub const ORB_LABEL: &str = "orb";
/// Daily panel and reminder alerts windows (created by the daily UI).
pub const PANEL_LABEL: &str = "panel";
pub const ALERTS_LABEL: &str = "alerts";
/// Alerts window: one card, growing down to three.
pub const ALERTS_SIZE: (u32, u32) = (320, 120);
pub const ALERTS_MIN_HEIGHT: u32 = 60;
pub const ALERTS_MAX_HEIGHT: u32 = 420;
/// Daily panel, beside the orb.
pub const PANEL_SIZE: (u32, u32) = (360, 560);

/// Alerts hidden while a confirm card is up (or with no room clear of the bubble), to show again
/// on `release_alerts`.
#[derive(Default)]
pub struct AlertsHeld(AtomicBool);

fn set_held(app: &AppHandle, held: bool) -> bool {
    app.try_state::<AlertsHeld>()
        .is_some_and(|h| h.0.swap(held, Ordering::SeqCst))
}

/// A confirm card, a code request or synthetic input is up: alert cards stay hidden.
fn confirm_up(app: &AppHandle) -> bool {
    app.try_state::<std::sync::Arc<crate::core_api::CoreApi>>()
        .is_some_and(|core| core.confirm_pending() || core.screen().holds_alerts())
}

fn hold(app: &AppHandle, window: &WebviewWindow) {
    set_held(app, true);
    if let Err(e) = window.hide() {
        log::warn!("alerts window not hidden: {e}");
    }
}

/// Shows the alerts window without focus (its window config): clear of the bubble when it is
/// shown, next to the orb otherwise; nothing if the window does not exist or is already shown.
/// Held hidden instead while a confirm card is up or when no spot clear of the bubble fits.
pub fn show_alerts(app: &AppHandle) {
    let Some(window) = app.get_webview_window(ALERTS_LABEL) else {
        return;
    };
    if confirm_up(app) {
        return hold(app, &window);
    }
    if window.is_visible().unwrap_or(false) {
        return;
    }
    let bubble = app
        .get_webview_window(crate::agent::BUBBLE_LABEL)
        .filter(|b| b.is_visible().unwrap_or(false))
        .and_then(|b| logical_rect(&b).ok());
    // The cards may already have sized the window (`alerts_fit`) before it is shown.
    let height = logical_rect(&window)
        .map(|r| r.height)
        .unwrap_or(ALERTS_SIZE.1)
        .clamp(ALERTS_MIN_HEIGHT, ALERTS_MAX_HEIGHT);
    let size = (ALERTS_SIZE.0, height);
    let placed = match bubble {
        Some(bubble) => place_with(&window, size, |orb, monitor| {
            place_alerts_by_bubble(orb, bubble, monitor, NEAR_ORB_MARGIN)
        }),
        None => anchor_next_to_orb(&window, size, ALERTS_MAX_HEIGHT).map(|()| true),
    };
    match placed {
        Ok(true) => {
            if let Err(e) = window.show() {
                log::warn!("alerts window not shown: {e}");
            }
        }
        Ok(false) => hold(app, &window),
        Err(e) => log::warn!("alerts window not shown: {e}"),
    }
}

/// A confirm card or a new bubble is coming: shown alerts are hidden until `release_alerts`.
pub fn hold_alerts(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(ALERTS_LABEL) {
        if window.is_visible().unwrap_or(false) {
            hold(app, &window);
        }
    }
}

/// Shows held alerts again once no confirm card is up, placed against the bubble as it is now.
pub fn release_alerts(app: &AppHandle) {
    if !confirm_up(app) && set_held(app, false) {
        show_alerts(app);
    }
}

/// The cards are all gone: nothing to show again.
pub fn drop_held_alerts(app: &AppHandle) {
    set_held(app, false);
}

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
    // Placed as the folded orb; an open crown's window sits `CROWN_INSET` further up and left.
    let size = (ORB_SIZE, ORB_SIZE);
    let crown = crown_open(window.app_handle());
    let monitors = logical_monitors(window).map_err(|e| e.to_string())?;
    // Sans position enregistrée, on part d'un point hors écran pour obtenir le repli par défaut.
    let wanted = position.unwrap_or((i32::MAX / 2, i32::MAX / 2));
    let target = match (monitors.is_empty(), position) {
        // Aucun écran connu : on ne peut rien calculer, la fenêtre garde sa place.
        (true, None) => None,
        _ => Some(clamp_to_visible(wanted, size, &monitors)),
    };
    if let Some((x, y)) = target {
        let inset = if crown { CROWN_INSET as i32 } else { 0 };
        window
            .set_position(LogicalPosition::new(
                f64::from(x - inset),
                f64::from(y - inset),
            ))
            .map_err(|e| e.to_string())?;
    }
    // Hidden from the menu bar: placed, but stays hidden until « Afficher l'orbe ».
    if !orb_hidden(window.app_handle()) {
        window.show().map_err(|e| e.to_string())?;
    }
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
    if !placed.0.swap(true, Ordering::SeqCst) {
        // The first launch can open the assistant before the orb is placed: it moves clear of the
        // orb's real place now.
        if let Some(setup) = window
            .app_handle()
            .get_webview_window(crate::agent::SETUP_LABEL)
        {
            if setup.is_visible().unwrap_or(false) {
                crate::setup::place(&setup);
            }
        }
    }
    Ok(result)
}

/// Position logique de l'orbe (coin haut gauche), pour l'enregistrer après un glisser.
#[tauri::command]
pub fn orb_position(window: WebviewWindow) -> Result<(i32, i32), String> {
    if window.label() != ORB_LABEL {
        return Err("fenêtre non autorisée".into());
    }
    let corner = orb_corner(logical_rect(&window)?);
    crate::graph_cmd::emit_keepout(window.app_handle());
    Ok(corner)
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

/// The crown of buttons around the orb: open (the window is `CROWN_INSET` larger on each side)
/// and where its buttons are.
#[derive(Default)]
pub struct OrbCrown {
    open: AtomicBool,
    layout: std::sync::Mutex<Option<CrownLayout>>,
}

impl OrbCrown {
    /// The open crown's buttons (`None` while folded).
    pub fn layout(&self) -> Option<CrownLayout> {
        *self.layout.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn crown_open(app: &AppHandle) -> bool {
    app.try_state::<OrbCrown>()
        .is_some_and(|c| c.open.load(Ordering::SeqCst))
}

/// The owner hid the orb from the menu bar: placing it never shows it again.
#[derive(Default)]
pub struct OrbHidden(pub AtomicBool);

pub fn orb_hidden(app: &AppHandle) -> bool {
    app.try_state::<OrbHidden>()
        .is_some_and(|h| h.0.load(Ordering::SeqCst))
}

/// The orb opens or folds its crown: the window grows (or shrinks) around the same centre, in one
/// native frame change, so the orb itself never moves. Opening answers where the buttons go: the
/// cross, or a ring turned away from a screen edge, so all four stay visible.
#[tauri::command]
pub fn orb_crown(
    window: WebviewWindow,
    crown: State<'_, OrbCrown>,
    open: bool,
) -> Result<Option<CrownLayout>, String> {
    if window.label() != ORB_LABEL {
        return Err("fenêtre non autorisée".into());
    }
    let layout = if open {
        let r = logical_rect(&window)?;
        let monitors = logical_monitors(&window).map_err(|e| e.to_string())?;
        let visible = monitor_for(r, &monitors).unwrap_or(r);
        let centre = (
            f64::from(r.x) + f64::from(r.width) / 2.0,
            f64::from(r.y) + f64::from(r.height) / 2.0,
        );
        Some(crown_layout(centre, visible))
    } else {
        None
    };
    if crown.open.load(Ordering::SeqCst) != open {
        let side = f64::from(if open {
            ORB_SIZE + 2 * CROWN_INSET
        } else {
            ORB_SIZE
        });
        set_centred_size(&window, side)?;
        crown.open.store(open, Ordering::SeqCst);
    }
    *crown.layout.lock().unwrap_or_else(|e| e.into_inner()) = layout;
    Ok(layout)
}

/// The windows that make up Ifa's presence: they follow the owner to every Space, full-screen
/// apps included, instead of staying on the desktop where they were created.
pub const EVERYWHERE_LABELS: [&str; 6] = [
    ORB_LABEL,
    crate::agent::BUBBLE_LABEL,
    crate::agent::ASK_LABEL,
    ALERTS_LABEL,
    PANEL_LABEL,
    crate::band::BAND_LABEL,
];

/// Puts each of [`EVERYWHERE_LABELS`] on all Spaces and over full-screen apps.
pub fn follow_all_spaces(app: &AppHandle) {
    for label in EVERYWHERE_LABELS {
        if let Some(window) = app.get_webview_window(label) {
            join_all_spaces(&window);
        }
    }
}

#[cfg(target_os = "macos")]
fn join_all_spaces(window: &WebviewWindow) {
    use objc2_app_kit::{NSWindow, NSWindowCollectionBehavior};
    let target = window.clone();
    let _ = window.run_on_main_thread(move || {
        let Ok(ptr) = target.ns_window() else {
            return;
        };
        // SAFETY: Tauri's live NSWindow, used on the main thread.
        let ns: &NSWindow = unsafe { &*ptr.cast::<NSWindow>() };
        let mut behavior = ns.collectionBehavior();
        behavior.remove(
            NSWindowCollectionBehavior::MoveToActiveSpace
                | NSWindowCollectionBehavior::FullScreenPrimary,
        );
        behavior.insert(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::Stationary,
        );
        ns.setCollectionBehavior(behavior);
    });
}

#[cfg(not(target_os = "macos"))]
fn join_all_spaces(window: &WebviewWindow) {
    let _ = window.set_visible_on_all_workspaces(true);
}

/// Resizes `window` to a `side` × `side` square around its current centre, in one step.
#[cfg(target_os = "macos")]
fn set_centred_size(window: &WebviewWindow, side: f64) -> Result<(), String> {
    use objc2_app_kit::NSWindow;
    use objc2_foundation::{NSPoint, NSRect, NSSize};
    let target = window.clone();
    window
        .run_on_main_thread(move || {
            let Ok(ptr) = target.ns_window() else {
                return;
            };
            // SAFETY: Tauri's live NSWindow, used on the main thread.
            let ns: &NSWindow = unsafe { &*ptr.cast::<NSWindow>() };
            let f = ns.frame();
            let (cx, cy) = (
                f.origin.x + f.size.width / 2.0,
                f.origin.y + f.size.height / 2.0,
            );
            let half = side / 2.0;
            ns.setFrame_display(
                NSRect::new(NSPoint::new(cx - half, cy - half), NSSize::new(side, side)),
                true,
            );
        })
        .map_err(|e| e.to_string())
}

#[cfg(not(target_os = "macos"))]
fn set_centred_size(window: &WebviewWindow, side: f64) -> Result<(), String> {
    let r = logical_rect(window)?;
    let (cx, cy) = (
        f64::from(r.x) + f64::from(r.width) / 2.0,
        f64::from(r.y) + f64::from(r.height) / 2.0,
    );
    window
        .set_size(LogicalSize::new(side, side))
        .map_err(|e| e.to_string())?;
    window
        .set_position(LogicalPosition::new(cx - side / 2.0, cy - side / 2.0))
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DESK: Rect = Rect {
        x: 0,
        y: 25,
        width: 1512,
        height: 900,
    };

    fn on_screen(centre: (f64, f64), l: &CrownLayout) -> bool {
        l.iter().all(|it| {
            let (x0, y0, x1, y1) = crown_box(it);
            centre.0 + x0 >= f64::from(DESK.x)
                && centre.1 + y0 >= f64::from(DESK.y)
                && centre.0 + x1 <= f64::from(DESK.x) + f64::from(DESK.width)
                && centre.1 + y1 <= f64::from(DESK.y) + f64::from(DESK.height)
        })
    }

    #[test]
    fn crown_is_a_cross_with_room_and_turns_away_from_edges() {
        let middle = (756.0, 470.0);
        let cross = crown_layout(middle, DESK);
        assert!(
            (cross[0].y + 100.0).abs() < 1e-9 && cross[0].x.abs() < 1e-9,
            "talk on top"
        );
        assert!(cross[0].label_above && !cross[2].label_above);
        // Under the menu bar, in a corner, at each side: all five on screen, inside the window's room.
        let half = f64::from(ORB_SIZE / 2 + CROWN_INSET);
        for centre in [
            (756.0, 110.0),
            (1430.0, 470.0),
            (85.0, 470.0),
            (756.0, 840.0),
            (1430.0, 110.0),
            (85.0, 840.0),
        ] {
            let l = crown_layout(centre, DESK);
            assert!(on_screen(centre, &l), "{centre:?} {l:?}");
            for it in &l {
                let (x0, y0, x1, y1) = crown_box(it);
                assert!(
                    x0 >= -half && y0 >= -half && x1 <= half && y1 <= half,
                    "{centre:?} {it:?}"
                );
                // Never on the orb itself.
                assert!(it.x.hypot(it.y) >= ORB_HIT + CROWN_BUTTON_R - 1.0);
            }
        }
        // Near the top, nothing goes up.
        assert!(crown_layout((756.0, 110.0), DESK)
            .iter()
            .all(|it| it.y > -40.0));
    }

    #[test]
    fn clicks_go_through_outside_the_orb_and_its_buttons() {
        let l = crown_layout((756.0, 470.0), DESK);
        assert!(on_orb_shape(0.0, 0.0, None));
        assert!(on_orb_shape(ORB_HIT - 0.5, 0.0, None));
        // The folded window's corner (its 160 pt square) is not the orb.
        assert!(!on_orb_shape(70.0, 70.0, None));
        assert!(!on_orb_shape(0.0, -100.0, None));
        assert!(on_orb_shape(0.0, -100.0, Some(&l)), "on « Parler »");
        assert!(on_orb_shape(0.0, -130.0, Some(&l)), "its label, above");
        assert!(
            on_orb_shape(58.0, 110.0, Some(&l)),
            "« Réglages » label, below"
        );
        // Between two buttons, the corridor is not live.
        assert!(!on_orb_shape(75.0, -75.0, Some(&l)));
    }

    #[test]
    fn footprint_is_the_orb_with_its_crown_room_open_or_folded() {
        let folded = Rect {
            x: 1000,
            y: 600,
            width: ORB_SIZE,
            height: ORB_SIZE,
        };
        let room = Rect {
            x: 1000 - CROWN_INSET as i32,
            y: 600 - CROWN_INSET as i32,
            width: ORB_SIZE + 2 * CROWN_INSET,
            height: ORB_SIZE + 2 * CROWN_INSET,
        };
        assert_eq!(orb_footprint(folded), room);
        // The open crown's window is the footprint itself; the orb's corner stays where it was.
        assert_eq!(orb_footprint(room), room);
        assert_eq!(orb_corner(folded), (1000, 600));
        assert_eq!(orb_corner(room), (1000, 600));
    }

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
    fn graph_frame_uses_orb_monitor() {
        let second = Rect {
            x: 1920,
            y: -100,
            width: 1440,
            height: 875,
        };
        assert_eq!(
            graph_frame(orb_at(1920 + 1200, 600), &[SCREEN, second]),
            Some(second)
        );
        assert_eq!(
            graph_frame(orb_at(100, 100), &[SCREEN, second]),
            Some(SCREEN)
        );
    }

    #[test]
    fn keepout_covers_orb_tallest_bubble_and_alerts() {
        let screen = Rect {
            x: 0,
            y: 0,
            width: 1440,
            height: 900,
        };
        use crate::agent::{BUBBLE_MAX_HEIGHT, BUBBLE_MIN_HEIGHT, BUBBLE_WIDTH};
        let contains = |k: &Rect, x: i32, y: i32| {
            x >= k.x && y >= k.y && x < k.x + k.width as i32 && y < k.y + k.height as i32
        };
        // Bottom right, middle right and top left; window = the whole screen.
        for orb in [
            orb_at(1440 - 160 - 24, 900 - 160 - 24),
            orb_at(1256, 380),
            orb_at(24, 24),
        ] {
            let k = graph_keepout(orb, screen, screen).expect("on this screen");
            for (x, y) in [(orb.x, orb.y), (orb.x + 159, orb.y + 159)] {
                assert!(contains(&k, x, y), "orb {orb:?} {k:?}");
            }
            // Whatever height the bubble had when shown, it then grows down to 240.
            for first in (BUBBLE_MIN_HEIGHT..=BUBBLE_MAX_HEIGHT).step_by(4) {
                let (bx, by) = anchor_near_orb(
                    orb,
                    (BUBBLE_WIDTH, first),
                    screen,
                    NEAR_ORB_MARGIN,
                    BUBBLE_MAX_HEIGHT,
                );
                for (x, y) in [
                    (bx, by),
                    (bx + BUBBLE_WIDTH as i32 - 1, by),
                    (bx, by + BUBBLE_MAX_HEIGHT as i32 - 1),
                    (
                        bx + BUBBLE_WIDTH as i32 - 1,
                        by + BUBBLE_MAX_HEIGHT as i32 - 1,
                    ),
                ] {
                    assert!(
                        contains(&k, x, y),
                        "bubble {first} at {bx},{by} outside {k:?}"
                    );
                }
            }
            // Alerts at their tallest, next to the orb or moved clear of a shown bubble.
            for first in (ALERTS_MIN_HEIGHT..=ALERTS_MAX_HEIGHT).step_by(8) {
                let (ax, ay) = anchor_near_orb(
                    orb,
                    (ALERTS_SIZE.0, first),
                    screen,
                    NEAR_ORB_MARGIN,
                    ALERTS_MAX_HEIGHT,
                );
                let bubble = Rect {
                    x: 0,
                    y: 0,
                    width: BUBBLE_WIDTH,
                    height: first.min(BUBBLE_MAX_HEIGHT),
                };
                let (bx, by) = anchor_near_orb(
                    orb,
                    (BUBBLE_WIDTH, bubble.height),
                    screen,
                    NEAR_ORB_MARGIN,
                    BUBBLE_MAX_HEIGHT,
                );
                let by_bubble = place_alerts_by_bubble(
                    orb,
                    Rect {
                        x: bx,
                        y: by,
                        ..bubble
                    },
                    screen,
                    NEAR_ORB_MARGIN,
                );
                for (x, y) in std::iter::once((ax, ay)).chain(by_bubble) {
                    let far = (
                        x + ALERTS_SIZE.0 as i32 - 1,
                        y + ALERTS_MAX_HEIGHT as i32 - 1,
                    );
                    assert!(
                        contains(&k, x, y) && contains(&k, far.0, far.1),
                        "alerts at {x},{y} outside {k:?}"
                    );
                }
            }
            // Never larger than the window.
            assert!(k.x >= 0 && k.y >= 0);
            assert!(k.x + k.width as i32 <= 1440 && k.y + k.height as i32 <= 900);
        }
        // In the window's own coordinates: a window offset by (100, 50) shifts the keep-out.
        let orb = orb_at(1256, 380);
        let whole = graph_keepout(orb, screen, screen).unwrap();
        let window = Rect {
            x: 100,
            y: 50,
            width: 1340,
            height: 850,
        };
        let local = graph_keepout(orb, screen, window).unwrap();
        assert_eq!((local.x, local.y), (whole.x - 100, whole.y - 50));
    }

    #[test]
    fn orb_keepout_is_the_graph_keepout_in_screen_coordinates() {
        let screen = Rect {
            x: 1440,
            y: -100,
            width: 1440,
            height: 900,
        };
        let orb = orb_at(1440 + 1256, 380);
        let local = graph_keepout(orb, screen, screen).unwrap();
        let k = orb_keepout(orb, screen);
        assert_eq!((k.x, k.y), (local.x + 1440, local.y - 100));
        assert_eq!((k.width, k.height), (local.width, local.height));
        // The alerts at their tallest next to the orb are inside (step 6's window).
        let (ax, ay) = anchor_near_orb(
            orb,
            (ALERTS_SIZE.0, ALERTS_MAX_HEIGHT),
            screen,
            NEAR_ORB_MARGIN,
            ALERTS_MAX_HEIGHT,
        );
        assert!(ax >= k.x && ay >= k.y);
        assert!(ax + ALERTS_SIZE.0 as i32 <= k.x + k.width as i32);
        assert!(ay + ALERTS_MAX_HEIGHT as i32 <= k.y + k.height as i32);
    }

    #[test]
    fn keepout_none_on_other_monitor() {
        let second = Rect {
            x: 1920,
            y: 0,
            width: 1440,
            height: 900,
        };
        // The orb on the main screen, the graph filling the second one.
        assert_eq!(graph_keepout(orb_at(1736, 896), SCREEN, second), None);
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

    /// The bubble at its tallest, where `bubble_show` anchors it.
    fn bubble_max(orb: Rect, monitor: Rect, height: u32) -> Rect {
        let (x, y) = anchor_near_orb(
            orb,
            (crate::agent::BUBBLE_WIDTH, height),
            monitor,
            NEAR_ORB_MARGIN,
            crate::agent::BUBBLE_MAX_HEIGHT,
        );
        Rect {
            x,
            y,
            width: crate::agent::BUBBLE_WIDTH,
            height: crate::agent::BUBBLE_MAX_HEIGHT,
        }
    }

    /// Whatever the orb position and screen, the alerts at their tallest never cover the bubble at
    /// its tallest (a card over a confirm card would hide what is confirmed), and stay on screen.
    #[test]
    fn alerts_never_overlap_the_bubble_max_rect() {
        let monitors = [
            (0, 0, 1440, 900),
            (0, 0, 1280, 800),
            (0, 0, 1024, 768),
            (0, 0, 1920, 1080),
            (1920, -200, 2560, 1440),
            (0, 0, 800, 600),
        ];
        let max = (ALERTS_SIZE.0, ALERTS_MAX_HEIGHT);
        for (mx, my, mw, mh) in monitors {
            let monitor = Rect {
                x: mx,
                y: my,
                width: mw,
                height: mh,
            };
            let mut placed = 0;
            for ox in (mx..mx + mw as i32).step_by(40) {
                for oy in (my..my + mh as i32).step_by(40) {
                    let orb = orb_at(ox, oy);
                    for h in [
                        crate::agent::BUBBLE_MIN_HEIGHT,
                        120,
                        crate::agent::BUBBLE_MAX_HEIGHT,
                    ] {
                        let shown = Rect {
                            height: h,
                            ..bubble_max(orb, monitor, h)
                        };
                        let Some(pos) =
                            place_alerts_by_bubble(orb, shown, monitor, NEAR_ORB_MARGIN)
                        else {
                            continue;
                        };
                        placed += 1;
                        let bubble = bubble_max(orb, monitor, h);
                        assert!(
                            !intersects(pos, max, &bubble),
                            "{monitor:?} {orb:?} {h}: {pos:?}"
                        );
                        assert!(
                            inside(pos, max, &monitor, NEAR_ORB_MARGIN),
                            "{monitor:?} {orb:?}: {pos:?}"
                        );
                    }
                }
            }
            if mh >= 768 {
                assert!(placed > 0, "{monitor:?}: alerts always held");
            }
        }
    }

    #[test]
    fn alerts_beside_the_bubble_at_the_default_orb_spot() {
        let monitor = Rect {
            x: 0,
            y: 0,
            width: 1440,
            height: 900,
        };
        // Bottom-right orb: the bubble sits low on its left; the alerts go above it.
        let orb = orb_at(1440 - 24 - 160, 900 - 24 - 160);
        let bubble = Rect {
            height: 120,
            ..bubble_max(orb, monitor, 120)
        };
        let pos = place_alerts_by_bubble(orb, bubble, monitor, NEAR_ORB_MARGIN).unwrap();
        assert!(
            pos.1 + ALERTS_MAX_HEIGHT as i32 + NEAR_ORB_MARGIN <= bubble.y,
            "{pos:?} {bubble:?}"
        );
        // Too small a screen: held rather than placed over it.
        let tiny = Rect {
            x: 0,
            y: 0,
            width: 400,
            height: 500,
        };
        let orb = orb_at(200, 300);
        let bubble = Rect {
            height: 44,
            ..bubble_max(orb, tiny, 44)
        };
        assert_eq!(
            place_alerts_by_bubble(orb, bubble, tiny, NEAR_ORB_MARGIN),
            None
        );
    }
}
