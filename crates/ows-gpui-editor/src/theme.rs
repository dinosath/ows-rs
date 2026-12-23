//! The editor's palette. By default it is dark and fixed, like the Dioxus editor it mirrors.
//! A host with a theme of its own calls [`follow_app_theme`], and each of the editor's colours
//! is then taken from the application's current theme. The constants below name the colours;
//! their values are the fixed palette.

use gpui_kit::component::theme::{Theme, ThemeColor, ThemeConfig, ThemeMode};
use gpui_kit::{App, Global, Hsla, rgb, rgba};
use serde_json::json;
use std::cell::Cell;
use std::rc::Rc;

pub(crate) const BACKGROUND: u32 = 0x101114;
pub(crate) const TOOLBAR: u32 = 0x191b1f;
pub(crate) const PANEL: u32 = 0x191c21;
pub(crate) const RAISED: u32 = 0x20252c;
pub(crate) const CANVAS: u32 = 0x15171a;
pub(crate) const CANVAS_DOT: u32 = 0x3a3e45;
pub(crate) const LINE: u32 = 0x30343b;
pub(crate) const BORDER: u32 = 0x3a3e46;
pub(crate) const BORDER_HOVER: u32 = 0x737a86;
pub(crate) const NODE_BORDER: u32 = 0x6b7480;
pub(crate) const TRIGGER_BORDER: u32 = 0x667348;
pub(crate) const TRIGGER_BG: u32 = 0x252a22;
pub(crate) const TEXT: u32 = 0xe7e9ee;
pub(crate) const TEXT_SOFT: u32 = 0xc5cad2;
pub(crate) const MUTED: u32 = 0x9aa1ac;
/// The outline of a field, strong enough to show where to click.
pub(crate) const FIELD_BORDER: u32 = 0x737b87;
pub(crate) const ACCENT: u32 = 0xc8f169;
pub(crate) const ACCENT_INK: u32 = 0x1d2810;
pub(crate) const EDGE: u32 = 0x636b77;
pub(crate) const PORT: u32 = 0x8a929f;
pub(crate) const DANGER: u32 = 0xff8a7a;
pub(crate) const DANGER_BORDER: u32 = 0x704b4b;
pub(crate) const SUCCESS: u32 = 0x9fd46c;
pub(crate) const RUNNING: u32 = 0x7fb8ff;

/// Set on the application when the editor takes its colours from the application's theme.
struct FollowAppTheme;

impl Global for FollowAppTheme {}

thread_local! {
    /// The application's colours while the editor is being drawn, if it follows them.
    static APP_COLORS: Cell<Option<ThemeColor>> = const { Cell::new(None) };
}

/// Makes the editor use the application's current theme, light or dark, in place of its own
/// palette. A later change of theme is picked up at the next draw. Call it once, and do not
/// also call [`apply_theme`].
pub fn follow_app_theme(cx: &mut App) {
    cx.set_global(FollowAppTheme);
}

/// Reads the application's colours for the draw that is starting.
pub(crate) fn sync(cx: &App) {
    let colors = cx
        .has_global::<FollowAppTheme>()
        .then(|| Theme::global(cx).colors);
    APP_COLORS.set(colors);
}

pub(crate) fn color(hex: u32) -> Hsla {
    APP_COLORS
        .get()
        .and_then(|colors| themed(&colors, hex))
        .unwrap_or_else(|| rgb(hex).into())
}

/// A colour with alpha, written as 0xRRGGBBAA.
pub(crate) fn tint(hex_alpha: u32) -> Hsla {
    APP_COLORS
        .get()
        .and_then(|colors| themed_tint(&colors, hex_alpha))
        .unwrap_or_else(|| rgba(hex_alpha).into())
}

/// The application's colour for one of the editor's. `None` keeps the editor's own, as for the
/// node badges and the white initials on them.
fn themed(colors: &ThemeColor, hex: u32) -> Option<Hsla> {
    Some(match hex {
        BACKGROUND | CANVAS => colors.background,
        TOOLBAR | RAISED => colors.muted,
        PANEL => colors.popover,
        0x202329 => colors.secondary,
        0x22252a | 0x24282e | 0x242b2c | 0x25282e => colors.accent,
        LINE | BORDER | CANVAS_DOT | 0x363b43 | 0x393e46 | 0x3b4048 | 0x3c424b | 0x424851 => {
            colors.border
        }
        // Outlines and lines needed to use a control stay strong enough to see.
        BORDER_HOVER | NODE_BORDER | EDGE | PORT | FIELD_BORDER => colors.muted_foreground,
        TEXT | TEXT_SOFT => colors.foreground,
        MUTED | 0x9298a2 | 0xb9bec7 => colors.muted_foreground,
        ACCENT | TRIGGER_BORDER => colors.primary,
        ACCENT_INK => colors.primary_foreground,
        TRIGGER_BG => colors.background.blend(colors.primary.opacity(0.1)),
        DANGER | 0xffc1b8 => colors.danger,
        DANGER_BORDER => colors.danger.opacity(0.5),
        SUCCESS => colors.success,
        RUNNING => colors.info,
        _ => return None,
    })
}

fn themed_tint(colors: &ThemeColor, hex_alpha: u32) -> Option<Hsla> {
    let alpha = (hex_alpha & 0xff) as f32 / 255.0;
    Some(match hex_alpha >> 8 {
        0x15171a => colors.muted,
        0x1b1e23 => colors.popover.opacity(alpha),
        0x2a2e35 => colors.accent,
        // The error card sits over the canvas, so it is opaque enough to read.
        0x332222 => colors.background.blend(colors.danger.opacity(0.12)),
        0xc8f169 => colors.primary.opacity(alpha),
        // Fully clear borders and the dimming behind the node library stay as they are.
        _ => return None,
    })
}

/// Dresses the component library (inputs, buttons, checkboxes, scrollbars) in the editor's
/// palette. Without this it starts in its light theme. Call it once, after `gpui_kit::init`.
pub fn apply_theme(cx: &mut App) {
    let hex = |value: u32| format!("#{value:06x}");
    let config = json!({
        "name": "OWS Editor",
        "mode": "dark",
        "font.family": "IBM Plex Sans",
        "mono_font.family": "JetBrains Mono",
        "radius": 6,
        "radius.lg": 10,
        "colors": {
            "background": hex(BACKGROUND),
            "foreground": hex(TEXT),
            "border": hex(BORDER),
            "input.border": hex(FIELD_BORDER),
            "ring": hex(ACCENT),
            "caret": hex(TEXT),
            "selection.background": "#c8f16950",
            "primary.background": hex(ACCENT),
            "primary.foreground": hex(ACCENT_INK),
            "primary.hover.background": "#d8f794",
            "primary.active.background": "#b4dc55",
            "secondary.background": hex(RAISED),
            "secondary.foreground": hex(TEXT),
            "secondary.hover.background": "#2b313a",
            "secondary.active.background": "#353c47",
            "muted.background": hex(RAISED),
            "muted.foreground": hex(MUTED),
            "accent.background": "#2b313a",
            "accent.foreground": hex(TEXT),
            "popover.background": hex(PANEL),
            "popover.foreground": hex(TEXT),
            "danger.background": hex(DANGER),
            "danger.foreground": "#2a0f0b",
            "scrollbar.thumb.background": "#4b535fcc",
        }
    });
    match serde_json::from_value::<ThemeConfig>(config) {
        Ok(config) => {
            Theme::global_mut(cx).dark_theme = Rc::new(config);
            Theme::change(ThemeMode::Dark, None, cx);
        }
        // The built-in dark theme still beats light fields on dark panels.
        Err(_) => Theme::change(ThemeMode::Dark, None, cx),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The relative luminance of WCAG 2.1.
    fn luminance(hex: u32) -> f64 {
        let channel = |shift: u32| {
            let value = f64::from((hex >> shift) & 0xff) / 255.0;
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
    }

    fn contrast(a: u32, b: u32) -> f64 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// WCAG 2.1 AA: 4.5:1 for text, 3:1 for the outlines and lines needed to use a control.
    #[test]
    fn the_editor_takes_its_colours_from_the_application() {
        let light = *ThemeColor::light();
        assert_eq!(themed(&light, BACKGROUND), Some(light.background));
        assert_eq!(themed(&light, TEXT), Some(light.foreground));
        assert_eq!(themed(&light, ACCENT), Some(light.primary));
        assert_eq!(themed_tint(&light, 0x2a2e35ff), Some(light.accent));
        // The initials on the node badges are white in every theme.
        assert_eq!(themed(&light, 0xffffff), None);
        assert_eq!(themed_tint(&light, 0x00000000), None);
    }

    #[test]
    fn colours_meet_wcag_aa() {
        let surfaces = [BACKGROUND, TOOLBAR, PANEL, RAISED, CANVAS];
        for text in [TEXT, TEXT_SOFT, MUTED, ACCENT, DANGER, SUCCESS, RUNNING] {
            for surface in surfaces {
                let ratio = contrast(text, surface);
                assert!(ratio >= 4.5, "text {text:06x} on {surface:06x}: {ratio:.2}");
            }
        }
        for outline in [FIELD_BORDER, NODE_BORDER, TRIGGER_BORDER, EDGE, PORT] {
            for surface in [PANEL, CANVAS] {
                let ratio = contrast(outline, surface);
                assert!(
                    ratio >= 3.0,
                    "outline {outline:06x} on {surface:06x}: {ratio:.2}"
                );
            }
        }
        assert!(contrast(ACCENT_INK, ACCENT) >= 4.5);
        for badge in crate::catalog::BADGE_COLORS {
            let ratio = contrast(0xffffff, badge);
            assert!(ratio >= 4.5, "initials on {badge:06x}: {ratio:.2}");
        }
    }
}
