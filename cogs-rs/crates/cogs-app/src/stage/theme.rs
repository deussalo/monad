//! The app's themes: one colour per role, read through `pal()` wherever something is drawn. The roles are Nord's
//! (the first theme, and the look the app was drawn in); each other theme maps its own palette onto them, so the
//! ground stays the ground, lines stay quieter than text, the flash stays the hottest thing on the stage.
//!
//! The current theme is a global (`set_theme`), cheap to read every draw: an index into THEMES.

use egui::{Color32, Stroke};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

pub struct Theme {
    /// Its name in saves (`nord`) and in the menu (`Nord`).
    pub key: &'static str,
    pub name: &'static str,
    /// The ground: the stage, the sheets.
    pub bg: Color32,
    /// Text and the parts' outlines.
    pub fg: Color32,
    /// Text a step brighter than fg: the synth editor's.
    pub bright: Color32,
    /// Quiet strokes and words.
    pub dim: Color32,
    /// Just off the ground: faint rings and outlines.
    pub faint: Color32,
    /// Lines, rules, wells.
    pub line: Color32,
    /// The theme's signature: what is chosen or on in the editors and the menu (the selected tab, a knob's arc, the
    /// play button). Kept apart from hot (sounding) and sel (the selection on the stage).
    pub accent: Color32,
    /// A flash, what is sounding or lit.
    pub hot: Color32,
    /// The selection.
    pub sel: Color32,
    /// Errors and what removes.
    pub bad: Color32,
    /// Readers and their styluses.
    pub read: Color32,
    /// Cards and pads: a step above the ground.
    pub pad: Color32,
    /// The darkest well: text fields, graph backgrounds.
    pub deep: Color32,
    /// Captions and quiet labels: between dim and fg.
    pub caption: Color32,
    /// Raised and pressed fills.
    pub raise: Color32,
    pub raise2: Color32,
    /// Text on an accent fill.
    pub ink: Color32,
    /// The part colours: synth sources, fields, the deck's label.
    pub orange: Color32,
    pub green: Color32,
    pub purple: Color32,
    pub blue: Color32,
    pub deepblue: Color32,
    /// egui's own stock greys for widget glyphs (slider handles, combo arrows), as the app first drew them: Nord only.
    pub stock_glyphs: bool,
    /// The background glow's palette, low to high frequency (GlowParams::low/mid/high).
    pub glow: [[f32; 3]; 3],
}

const fn hex(h: u32) -> Color32 {
    Color32::from_rgb((h >> 16) as u8, (h >> 8) as u8, h as u8)
}

pub const THEMES: [Theme; 8] = [
    // nordtheme.com: the app's own look
    Theme {
        key: "nord", name: "Nord",
        bg: hex(0x2e3440), fg: hex(0xd8dee9), bright: hex(0xe5e9f0), dim: hex(0x616e88), faint: hex(0x363c4a), line: hex(0x434c5e),
        accent: hex(0xd08770), hot: hex(0xebcb8b), sel: hex(0x88c0d0), bad: hex(0xbf616a), read: hex(0x8fbcbb), pad: hex(0x3b4252), deep: hex(0x242933),
        caption: hex(0x8f9bb3), raise: hex(0x4c566a), raise2: hex(0x5a657c), ink: hex(0x2e3440),
        orange: hex(0xd08770), green: hex(0xa3be8c), purple: hex(0xb48ead), blue: hex(0x81a1c1), deepblue: hex(0x5e81ac),
        // the glow's own ember
        stock_glyphs: true, glow: [[1.0, 0.42, 0.16], [0.16, 0.82, 0.86], [0.72, 0.84, 1.0]],
    },
    // stock black, after Omarchy's Matte Black: a pure black ground, neutral greys, amber the one accent (the
    // selection is white, so the amber means only lit and on)
    Theme {
        key: "black", name: "Black",
        bg: hex(0x000000), fg: hex(0xbebebe), bright: hex(0xeaeaea), dim: hex(0x6a6a6a), faint: hex(0x161616), line: hex(0x2a2a2a),
        accent: hex(0xe68e0d), hot: hex(0xffc107), sel: hex(0xeaeaea), bad: hex(0xd35f5f), read: hex(0x9a9a9a), pad: hex(0x1c1c1c), deep: hex(0x0c0c0c),
        caption: hex(0x8a8a8d), raise: hex(0x3a3a3a), raise2: hex(0x474747), ink: hex(0x000000),
        orange: hex(0xe68e0d), green: hex(0xc8c8c8), purple: hex(0xa07878), blue: hex(0x8a8a8d), deepblue: hex(0x515151),
        stock_glyphs: false, glow: [[1.00, 0.43, 0.00], [1.00, 0.64, 0.00], [1.00, 1.00, 1.00]],
    },
    // Tokyo Night (night)
    Theme {
        key: "tokyo-night", name: "Tokyo Night",
        bg: hex(0x1a1b26), fg: hex(0xa9b1d6), bright: hex(0xc0caf5), dim: hex(0x565f89), faint: hex(0x1f2131), line: hex(0x292e42),
        accent: hex(0x7aa2f7), hot: hex(0xe0af68), sel: hex(0xbb9af7), bad: hex(0xf7768e), read: hex(0x73daca), pad: hex(0x24283b), deep: hex(0x16161e),
        caption: hex(0x787c99), raise: hex(0x3b4261), raise2: hex(0x414868), ink: hex(0x1a1b26),
        orange: hex(0xff9e64), green: hex(0x9ece6a), purple: hex(0xbb9af7), blue: hex(0x7aa2f7), deepblue: hex(0x3d59a1),
        stock_glyphs: false, glow: [[0.24, 0.48, 1.00], [0.64, 0.44, 1.00], [0.24, 0.72, 1.00]],
    },
    // Catppuccin Mocha
    Theme {
        key: "catppuccin", name: "Catppuccin",
        bg: hex(0x1e1e2e), fg: hex(0xcdd6f4), bright: hex(0xdfe5fa), dim: hex(0x6c7086), faint: hex(0x252536), line: hex(0x313244),
        accent: hex(0xcba6f7), hot: hex(0xf9e2af), sel: hex(0x89dceb), bad: hex(0xf38ba8), read: hex(0x94e2d5), pad: hex(0x2a2b3c), deep: hex(0x181825),
        caption: hex(0x9399b2), raise: hex(0x45475a), raise2: hex(0x585b70), ink: hex(0x1e1e2e),
        orange: hex(0xfab387), green: hex(0xa6e3a1), purple: hex(0xf5c2e7), blue: hex(0x89b4fa), deepblue: hex(0x74c7ec),
        stock_glyphs: false, glow: [[0.73, 0.51, 1.00], [1.00, 0.69, 0.91], [1.00, 0.57, 0.31]],
    },
    // Gruvbox, as Omarchy has it (gruvbox-material dark)
    Theme {
        key: "gruvbox", name: "Gruvbox",
        bg: hex(0x282828), fg: hex(0xd4be98), bright: hex(0xddc7a1), dim: hex(0x7c6f64), faint: hex(0x2e2c2b), line: hex(0x3c3836),
        accent: hex(0xe78a4e), hot: hex(0xd8a657), sel: hex(0x7daea3), bad: hex(0xea6962), read: hex(0x89b482), pad: hex(0x32302f), deep: hex(0x1d2021),
        caption: hex(0xa89984), raise: hex(0x45403d), raise2: hex(0x5a524c), ink: hex(0x282828),
        orange: hex(0xe78a4e), green: hex(0xa9b665), purple: hex(0xd3869b), blue: hex(0x7daea3), deepblue: hex(0x458588),
        stock_glyphs: false, glow: [[1.00, 0.40, 0.01], [1.00, 0.65, 0.10], [0.64, 1.00, 0.58]],
    },
    // Everforest (dark, medium)
    Theme {
        key: "everforest", name: "Everforest",
        bg: hex(0x2d353b), fg: hex(0xd3c6aa), bright: hex(0xe0d7c0), dim: hex(0x7a8478), faint: hex(0x343f44), line: hex(0x475258),
        accent: hex(0xa7c080), hot: hex(0xdbbc7f), sel: hex(0x7fbbb3), bad: hex(0xe67e80), read: hex(0x83c092), pad: hex(0x3d484d), deep: hex(0x232a2e),
        caption: hex(0x9da9a0), raise: hex(0x4f585e), raise2: hex(0x56635f), ink: hex(0x2d353b),
        orange: hex(0xe69875), green: hex(0x83c092), purple: hex(0xd699b6), blue: hex(0x7fbbb3), deepblue: hex(0x5a8a87),
        stock_glyphs: false, glow: [[0.80, 1.00, 0.50], [0.52, 1.00, 0.64], [1.00, 0.79, 0.37]],
    },
    // Kanagawa (wave)
    Theme {
        key: "kanagawa", name: "Kanagawa",
        bg: hex(0x1f1f28), fg: hex(0xdcd7ba), bright: hex(0xe8e4cf), dim: hex(0x727169), faint: hex(0x25252f), line: hex(0x363646),
        accent: hex(0xffa066), hot: hex(0xe6c384), sel: hex(0x7fb4ca), bad: hex(0xe46876), read: hex(0x7aa89f), pad: hex(0x2a2a37), deep: hex(0x16161d),
        caption: hex(0xa09e8e), raise: hex(0x43435a), raise2: hex(0x54546d), ink: hex(0x1f1f28),
        orange: hex(0xffa066), green: hex(0x98bb6c), purple: hex(0x957fb8), blue: hex(0x7e9cd8), deepblue: hex(0x2d4f67),
        stock_glyphs: false, glow: [[1.00, 0.44, 0.10], [0.38, 0.58, 1.00], [0.44, 0.84, 1.00]],
    },
    // Rosé Pine (main: Omarchy ships the light Dawn, and this app's ground is dark)
    Theme {
        key: "rose-pine", name: "Rosé Pine",
        bg: hex(0x191724), fg: hex(0xe0def4), bright: hex(0xeceaf9), dim: hex(0x6e6a86), faint: hex(0x1f1d2e), line: hex(0x2f2c44),
        accent: hex(0xebbcba), hot: hex(0xf6c177), sel: hex(0x9ccfd8), bad: hex(0xeb6f92), read: hex(0xc4a7e7), pad: hex(0x26233a), deep: hex(0x13111c),
        caption: hex(0x908caa), raise: hex(0x403d52), raise2: hex(0x524f67), ink: hex(0x191724),
        orange: hex(0xebbcba), green: hex(0x3e8fb0), purple: hex(0xc4a7e7), blue: hex(0x9ccfd8), deepblue: hex(0x31748f),
        stock_glyphs: false, glow: [[1.00, 0.21, 0.43], [0.77, 0.58, 1.00], [0.58, 0.94, 1.00]],
    },
];

static CURRENT: AtomicUsize = AtomicUsize::new(0);

/// The theme everything is drawn in now.
#[inline]
pub fn pal() -> &'static Theme {
    &THEMES[CURRENT.load(Relaxed).min(THEMES.len() - 1)]
}
/// Its place in THEMES.
pub fn theme_index() -> usize {
    CURRENT.load(Relaxed).min(THEMES.len() - 1)
}
pub fn set_theme_index(i: usize) {
    CURRENT.store(i.min(THEMES.len() - 1), Relaxed)
}
/// Switch by key (`nord`, `black`, `tokyo-night`, ...; any case, spaces for dashes). False if there is no such theme.
pub fn set_theme(key: &str) -> bool {
    let k = key.trim().to_lowercase().replace(' ', "-").replace('é', "e");
    match THEMES.iter().position(|t| t.key == k) {
        Some(i) => { set_theme_index(i); true }
        None => false,
    }
}

/// egui's own widgets in a theme: the sheets', the popups', the synth editor's base.
pub fn visuals(t: &Theme) -> egui::Visuals {
    let mut v = egui::Visuals::dark();
    v.panel_fill = t.bg;
    v.window_fill = t.pad;
    v.window_stroke = Stroke::new(1.0, t.line);
    v.extreme_bg_color = t.deep;
    v.faint_bg_color = t.faint;
    v.code_bg_color = t.deep;
    v.hyperlink_color = t.sel;
    v.warn_fg_color = t.orange;
    v.error_fg_color = t.bad;
    v.override_text_color = Some(t.fg);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, t.line);
    v.widgets.noninteractive.bg_fill = t.bg;
    v.widgets.noninteractive.weak_bg_fill = t.bg;
    if !t.stock_glyphs { v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, t.fg) }
    for (w, fg) in [(&mut v.widgets.inactive, t.fg), (&mut v.widgets.hovered, t.bright), (&mut v.widgets.active, t.bright), (&mut v.widgets.open, t.fg)] {
        w.corner_radius = egui::CornerRadius::same(8);
        if !t.stock_glyphs { w.fg_stroke = Stroke::new(w.fg_stroke.width, fg) }
    }
    v.widgets.noninteractive.corner_radius = egui::CornerRadius::same(8);
    v.widgets.inactive.weak_bg_fill = t.pad;
    v.widgets.inactive.bg_fill = t.pad;
    v.widgets.hovered.weak_bg_fill = t.pad;
    v.widgets.hovered.bg_fill = t.raise;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, t.raise);
    v.widgets.active.weak_bg_fill = t.line;
    v.widgets.active.bg_fill = t.raise;
    v.widgets.active.bg_stroke = Stroke::new(1.0, t.raise2);
    v.widgets.open.weak_bg_fill = t.line;
    v.widgets.open.bg_fill = t.pad;
    v.widgets.open.bg_stroke = Stroke::new(1.0, t.line);
    v.selection.bg_fill = t.hot.gamma_multiply(0.35);
    v.selection.stroke = Stroke::new(1.0, t.hot);
    v.handle_shape = egui::style::HandleShape::Circle;
    v
}
