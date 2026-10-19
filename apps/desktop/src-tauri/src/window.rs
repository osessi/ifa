//! Fenêtre orbe : placement sûr à l'écran.

use tauri::{LogicalPosition, Monitor, WebviewWindow};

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

/// Écrans connus en pixels logiques (zone utile), l'écran principal en premier.
fn logical_monitors(window: &WebviewWindow, scale: f64) -> tauri::Result<Vec<Rect>> {
    let to_rect = |m: &Monitor| {
        let area = m.work_area();
        Rect {
            x: (f64::from(area.position.x) / scale).round() as i32,
            y: (f64::from(area.position.y) / scale).round() as i32,
            width: (f64::from(area.size.width) / scale).round() as u32,
            height: (f64::from(area.size.height) / scale).round() as u32,
        }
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

/// Place l'orbe à `position` (pixels logiques) si elle est visible, sinon en bas à droite de
/// l'écran principal ; sans position, c'est la position par défaut. Puis affiche la fenêtre.
/// Rend la position retenue.
#[tauri::command]
pub fn orb_place(
    window: WebviewWindow,
    position: Option<(i32, i32)>,
) -> Result<(i32, i32), String> {
    let scale = window.scale_factor().map_err(|e| e.to_string())?;
    let size = window.outer_size().map_err(|e| e.to_string())?;
    let size = (
        (f64::from(size.width) / scale).round() as u32,
        (f64::from(size.height) / scale).round() as u32,
    );
    let monitors = logical_monitors(&window, scale).map_err(|e| e.to_string())?;
    // Sans position enregistrée, on part d'un point hors écran pour obtenir le repli par défaut.
    let wanted = position.unwrap_or((i32::MAX / 2, i32::MAX / 2));
    let (x, y) = clamp_to_visible(wanted, size, &monitors);
    window
        .set_position(LogicalPosition::new(f64::from(x), f64::from(y)))
        .map_err(|e| e.to_string())?;
    window.show().map_err(|e| e.to_string())?;
    Ok((x, y))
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
}
