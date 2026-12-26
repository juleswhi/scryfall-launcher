//! Colour themes. The current one is global so drawing code anywhere can ask
//! for `accent()`, `bg()` and so on; `set` switches it and restyles egui.

use eframe::egui::{self, Color32, CornerRadius, Stroke};
use std::sync::atomic::{AtomicUsize, Ordering};

pub struct Theme {
    pub name: &'static str,
    /// Highlights, headings, the focused search bar and selected buttons.
    pub accent: Color32,
    /// The window background.
    pub bg: Color32,
    /// Text boxes and the search bar.
    pub bg_dark: Color32,
    /// Buttons, menus and dialogs.
    pub bg_raised: Color32,
    pub border: Color32,
    pub text: Color32,
    pub error: Color32,
    pub dark: bool,
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

pub const THEMES: &[Theme] = &[
    Theme {
        name: "Gruvbox",
        accent: rgb(0xfabd2f),
        bg: rgb(0x1a1813),
        bg_dark: rgb(0x11100c),
        bg_raised: rgb(0x26231b),
        border: rgb(0x3d3729),
        text: rgb(0xebe3d0),
        error: rgb(0xfb4934),
        dark: true,
    },
    Theme {
        name: "Catppuccin Mocha",
        accent: rgb(0xcba6f7),
        bg: rgb(0x1e1e2e),
        bg_dark: rgb(0x181825),
        bg_raised: rgb(0x313244),
        border: rgb(0x45475a),
        text: rgb(0xcdd6f4),
        error: rgb(0xf38ba8),
        dark: true,
    },
    Theme {
        name: "Tokyo Night",
        accent: rgb(0x7aa2f7),
        bg: rgb(0x1a1b26),
        bg_dark: rgb(0x16161e),
        bg_raised: rgb(0x24283b),
        border: rgb(0x3b4261),
        text: rgb(0xc0caf5),
        error: rgb(0xf7768e),
        dark: true,
    },
    Theme {
        name: "Nord",
        accent: rgb(0x88c0d0),
        bg: rgb(0x2e3440),
        bg_dark: rgb(0x272c36),
        bg_raised: rgb(0x3b4252),
        border: rgb(0x4c566a),
        text: rgb(0xeceff4),
        error: rgb(0xbf616a),
        dark: true,
    },
    Theme {
        name: "Rosé Pine",
        accent: rgb(0xebbcba),
        bg: rgb(0x191724),
        bg_dark: rgb(0x12101a),
        bg_raised: rgb(0x26233a),
        border: rgb(0x403d52),
        text: rgb(0xe0def4),
        error: rgb(0xeb6f92),
        dark: true,
    },
    Theme {
        name: "Everforest",
        accent: rgb(0xa7c080),
        bg: rgb(0x2d353b),
        bg_dark: rgb(0x232a2e),
        bg_raised: rgb(0x343f44),
        border: rgb(0x475258),
        text: rgb(0xd3c6aa),
        error: rgb(0xe67e80),
        dark: true,
    },
    Theme {
        name: "Dracula",
        accent: rgb(0xbd93f9),
        bg: rgb(0x282a36),
        bg_dark: rgb(0x21222c),
        bg_raised: rgb(0x343746),
        border: rgb(0x44475a),
        text: rgb(0xf8f8f2),
        error: rgb(0xff5555),
        dark: true,
    },
    Theme {
        name: "Gruvbox Light",
        accent: rgb(0xb57614),
        bg: rgb(0xfbf1c7),
        bg_dark: rgb(0xf9f5d7),
        bg_raised: rgb(0xebdbb2),
        border: rgb(0xd5c4a1),
        text: rgb(0x3c3836),
        error: rgb(0x9d0006),
        dark: false,
    },
];

static CURRENT: AtomicUsize = AtomicUsize::new(0);

pub fn current() -> &'static Theme {
    &THEMES[CURRENT.load(Ordering::Relaxed)]
}

pub fn accent() -> Color32 {
    current().accent
}
pub fn bg() -> Color32 {
    current().bg
}
pub fn bg_dark() -> Color32 {
    current().bg_dark
}
pub fn bg_raised() -> Color32 {
    current().bg_raised
}
pub fn border() -> Color32 {
    current().border
}
pub fn text() -> Color32 {
    current().text
}
pub fn error() -> Color32 {
    current().error
}

/// Switch to the theme called `name` (the first one if there's none by that
/// name) and restyle egui with it.
pub fn set(ctx: &egui::Context, name: &str) {
    let index = THEMES.iter().position(|t| t.name == name).unwrap_or(0);
    CURRENT.store(index, Ordering::Relaxed);
    apply(ctx, current());
}

fn apply(ctx: &egui::Context, t: &Theme) {
    let mut v = if t.dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    v.panel_fill = t.bg;
    v.window_fill = t.bg_raised;
    v.window_stroke = Stroke::new(1.0, t.border);
    v.extreme_bg_color = t.bg_dark;
    v.text_edit_bg_color = Some(t.bg_dark);
    v.faint_bg_color = t.bg_raised;
    v.override_text_color = Some(t.text);
    v.hyperlink_color = t.accent;
    v.error_fg_color = t.error;
    v.selection.bg_fill = t.accent.gamma_multiply(0.35);
    // Also the border of the focused search bar.
    v.selection.stroke = Stroke::new(2.0, t.accent);
    // Hidden: the search bar paints its own block cursor (`block_cursor`).
    v.text_cursor.stroke = Stroke::NONE;
    v.text_cursor.blink = false;

    let radius = CornerRadius::same(8);
    let w = &mut v.widgets;
    w.noninteractive.bg_stroke = Stroke::new(1.0, t.border);
    w.inactive.bg_stroke = Stroke::new(1.0, t.border);
    w.inactive.weak_bg_fill = t.bg_raised;
    w.inactive.bg_fill = t.bg_raised;
    w.hovered.bg_stroke = Stroke::new(1.0, t.accent.gamma_multiply(0.6));
    w.hovered.weak_bg_fill = t.bg_raised;
    w.active.bg_stroke = Stroke::new(1.0, t.accent);
    // Spinners and menu text use the foreground strokes.
    w.noninteractive.fg_stroke.color = t.accent;
    w.hovered.fg_stroke.color = t.accent;
    w.active.fg_stroke.color = t.accent;
    for state in [&mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
        state.corner_radius = radius;
    }

    let theme = if t.dark {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    };
    ctx.set_theme(theme);
    ctx.set_visuals_of(theme, v);
}
