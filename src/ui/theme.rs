use eframe::egui::{self, Color32 as Color, Stroke};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Appearance {
    Light,
    Dark,
    System,
}

impl Appearance {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Light => "浅色",
            Self::Dark => "深色",
            Self::System => "跟随系统",
        }
    }

    pub(super) fn preference(self) -> egui::ThemePreference {
        match self {
            Self::Light => egui::ThemePreference::Light,
            Self::Dark => egui::ThemePreference::Dark,
            Self::System => egui::ThemePreference::System,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Palette {
    pub blue: Color,
    pub green: Color,
    pub red: Color,
    pub amber: Color,
    pub muted: Color,
    pub canvas: Color,
    pub sky: Color,
    pub lilac: Color,
    pub slate: Color,
    pub syn_default: Color,
    pub syn_keyword: Color,
    pub syn_type: Color,
    pub syn_string: Color,
    pub syn_number: Color,
    pub syn_call: Color,
    pub syn_comment: Color,
    pub syn_preproc: Color,
    // Lines not compiled into the image: dimmer than code, still legible on the canvas.
    pub code_muted: Color,
    pub line_select_bg: Color,
    pub pc_line_bg: Color,
    pub bp_idle: Color,
    pub plot_grid: Color,
    pub plot_colors: [Color; 6],
}

pub(super) const DARK: Palette = Palette {
    blue: Color::from_rgb(56, 189, 248),
    green: Color::from_rgb(52, 211, 153),
    red: Color::from_rgb(248, 113, 113),
    amber: Color::from_rgb(251, 191, 36),
    muted: Color::from_rgb(153, 163, 178),
    canvas: Color::from_rgb(10, 14, 18),
    sky: Color::from_rgb(125, 211, 252),
    lilac: Color::from_rgb(192, 148, 255),
    slate: Color::from_rgb(173, 193, 213),
    syn_default: Color::from_gray(214),
    syn_keyword: Color::from_rgb(198, 120, 221),
    syn_type: Color::from_rgb(86, 182, 194),
    syn_string: Color::from_rgb(152, 195, 121),
    syn_number: Color::from_rgb(209, 154, 102),
    syn_call: Color::from_rgb(97, 175, 239),
    syn_comment: Color::from_rgb(153, 163, 178),
    syn_preproc: Color::from_rgb(251, 191, 36),
    code_muted: Color::from_rgb(118, 126, 138),
    line_select_bg: Color::from_rgb(20, 48, 71),
    pc_line_bg: Color::from_rgb(65, 57, 29),
    bp_idle: Color::from_gray(71),
    plot_grid: Color::from_rgb(35, 43, 53),
    plot_colors: [
        Color::from_rgb(56, 189, 248),
        Color::from_rgb(52, 211, 153),
        Color::from_rgb(251, 191, 36),
        Color::from_rgb(186, 138, 253),
        Color::from_rgb(248, 113, 113),
        Color::from_rgb(103, 232, 249),
    ],
};

pub(super) const LIGHT: Palette = Palette {
    blue: Color::from_rgb(2, 105, 178),
    green: Color::from_rgb(16, 122, 70),
    red: Color::from_rgb(192, 36, 44),
    amber: Color::from_rgb(152, 92, 0),
    muted: Color::from_rgb(96, 106, 118),
    canvas: Color::from_rgb(252, 253, 254),
    sky: Color::from_rgb(14, 105, 168),
    lilac: Color::from_rgb(110, 60, 175),
    slate: Color::from_rgb(72, 92, 115),
    syn_default: Color::from_rgb(30, 34, 40),
    syn_keyword: Color::from_rgb(125, 35, 170),
    syn_type: Color::from_rgb(0, 104, 118),
    syn_string: Color::from_rgb(20, 112, 44),
    syn_number: Color::from_rgb(158, 76, 12),
    syn_call: Color::from_rgb(14, 88, 178),
    syn_comment: Color::from_rgb(100, 110, 122),
    syn_preproc: Color::from_rgb(146, 88, 0),
    code_muted: Color::from_rgb(108, 116, 126),
    line_select_bg: Color::from_rgb(203, 226, 250),
    pc_line_bg: Color::from_rgb(255, 240, 192),
    bp_idle: Color::from_gray(155),
    plot_grid: Color::from_rgb(214, 220, 228),
    plot_colors: [
        Color::from_rgb(0, 108, 185),
        Color::from_rgb(16, 130, 72),
        Color::from_rgb(178, 108, 0),
        Color::from_rgb(124, 62, 196),
        Color::from_rgb(200, 38, 48),
        Color::from_rgb(0, 138, 158),
    ],
};

static PALETTE: std::sync::RwLock<Palette> = std::sync::RwLock::new(DARK);

pub(super) fn pal() -> Palette {
    *PALETTE.read().unwrap_or_else(|e| e.into_inner())
}

fn set_pal(p: Palette) {
    *PALETTE.write().unwrap_or_else(|e| e.into_inner()) = p;
}

// Keep the custom palette in sync with the currently resolved egui theme
// (including OS light/dark changes while in "follow system" mode).
pub(super) fn sync_palette(ctx: &egui::Context) {
    let target = match ctx.theme() {
        egui::Theme::Light => LIGHT,
        egui::Theme::Dark => DARK,
    };
    let current = pal();
    if current.blue != target.blue {
        set_pal(target);
    }
}

fn dark_visuals() -> egui::Visuals {
    let mut v = egui::Visuals::dark();
    v.panel_fill = Color::from_rgb(18, 22, 27);
    v.window_fill = v.panel_fill;
    v.extreme_bg_color = DARK.canvas;
    v.selection.bg_fill = Color::from_rgb(20, 75, 107);
    v.hyperlink_color = DARK.blue;
    v
}

fn light_visuals() -> egui::Visuals {
    let mut v = egui::Visuals::light();
    v.panel_fill = Color::from_rgb(238, 241, 245);
    v.window_fill = Color::from_rgb(255, 255, 255);
    v.extreme_bg_color = Color::from_rgb(255, 255, 255);
    v.faint_bg_color = Color::from_rgb(226, 231, 238);
    v.selection.bg_fill = Color::from_rgb(190, 220, 248);
    v.selection.stroke = Stroke::new(1.0_f32, LIGHT.blue);
    v.hyperlink_color = LIGHT.blue;
    v.window_stroke = Stroke::new(1.0_f32, Color::from_rgb(186, 196, 208));
    v.widgets.noninteractive.bg_stroke =
        Stroke::new(1.0_f32, Color::from_rgb(196, 204, 214));
    v.widgets.noninteractive.fg_stroke =
        Stroke::new(1.0_f32, Color::from_rgb(36, 44, 54));
    v.widgets.inactive.bg_fill = Color::from_rgb(247, 249, 251);
    v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, Color::from_rgb(182, 192, 204));
    v.widgets.hovered.bg_fill = Color::from_rgb(224, 235, 248);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, Color::from_rgb(120, 165, 215));
    v.widgets.active.bg_fill = Color::from_rgb(204, 224, 248);
    v.widgets.open.bg_fill = Color::from_rgb(224, 235, 248);
    v
}

// Apply both styles up front so switching ThemePreference never falls back to
// egui's built-in dark/light defaults.
pub(super) fn setup_visuals(ctx: &egui::Context) {
    ctx.set_visuals_of(egui::Theme::Dark, dark_visuals());
    ctx.set_visuals_of(egui::Theme::Light, light_visuals());
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = egui::vec2(7., 4.);
        s.spacing.button_padding = egui::vec2(9., 5.);
        s.text_styles
            .insert(egui::TextStyle::Monospace, egui::FontId::monospace(13.));
    });
}

pub(super) fn apply_appearance(ctx: &egui::Context, mode: Appearance) {
    ctx.set_theme(mode.preference());
    sync_palette(ctx);
}

fn config_path() -> Option<std::path::PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA")
            .map(std::path::PathBuf::from)
            .map(|dir| dir.join("SwdTrace").join("appearance"))
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME")
            .map(std::path::PathBuf::from)
            .map(|dir| dir.join(".config").join("swdtrace").join("appearance"))
    }
}

pub(super) fn load() -> Appearance {
    let Some(path) = config_path() else {
        return Appearance::Dark;
    };
    match std::fs::read_to_string(path)
        .unwrap_or_default()
        .trim()
    {
        "light" => Appearance::Light,
        "system" => Appearance::System,
        _ => Appearance::Dark,
    }
}

pub(super) fn save(mode: Appearance) {
    let text = match mode {
        Appearance::Light => "light",
        Appearance::Dark => "dark",
        Appearance::System => "system",
    };
    if let Some(path) = config_path() {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(path, text);
    }
}

#[cfg(test)]
pub(super) fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contrast_ratio(a: Color, b: Color) -> f32 {
        let lum = |c: Color| {
            let ch = |v: u8| {
                let s = v as f32 / 255.;
                if s <= 0.04045 {
                    s / 12.92
                } else {
                    ((s + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * ch(c.r()) + 0.7152 * ch(c.g()) + 0.0722 * ch(c.b())
        };
        let (l1, l2) = (lum(a), lum(b));
        (l1.max(l2) + 0.05) / (l1.min(l2) + 0.05)
    }

    #[test]
    fn light_palette_text_colors_are_readable_on_light_backgrounds() {
        let bg = Color::from_rgb(238, 241, 245);
        for fg in [
            LIGHT.syn_default,
            LIGHT.syn_keyword,
            LIGHT.syn_type,
            LIGHT.syn_string,
            LIGHT.syn_number,
            LIGHT.syn_call,
            LIGHT.syn_comment,
            LIGHT.syn_preproc,
            LIGHT.blue,
            LIGHT.green,
            LIGHT.red,
            LIGHT.amber,
            LIGHT.muted,
            LIGHT.code_muted,
        ] {
            assert!(
                contrast_ratio(fg, bg) >= 3.8,
                "color {fg:?} contrast too low on light background"
            );
        }
        // Non-disabled code colors must stand out clearly.
        assert!(contrast_ratio(LIGHT.syn_default, bg) > 12.);

        let dark_bg = Color::from_rgb(18, 22, 27);
        for fg in [
            DARK.syn_default,
            DARK.syn_keyword,
            DARK.syn_type,
            DARK.syn_string,
            DARK.syn_number,
            DARK.syn_call,
            DARK.syn_preproc,
            DARK.blue,
            DARK.green,
            DARK.red,
            DARK.amber,
        ] {
            assert!(
                contrast_ratio(fg, dark_bg) >= 4.5,
                "color {fg:?} contrast too low on dark background"
            );
        }
    }

    #[test]
    fn dark_light_and_system_map_to_egui_preferences() {
        let _guard = test_lock();
        assert_eq!(Appearance::Light.preference(), egui::ThemePreference::Light);
        assert_eq!(Appearance::Dark.preference(), egui::ThemePreference::Dark);
        assert_eq!(Appearance::System.preference(), egui::ThemePreference::System);

        let ctx = egui::Context::default();
        setup_visuals(&ctx);
        apply_appearance(&ctx, Appearance::Light);
        assert_eq!(ctx.theme(), egui::Theme::Light);
        assert!(pal().canvas.r() > 128, "light canvas must be light");
        assert!(ctx.style().visuals.panel_fill.r() > 200);

        apply_appearance(&ctx, Appearance::Dark);
        assert_eq!(ctx.theme(), egui::Theme::Dark);
        assert!(pal().canvas.r() < 40, "dark canvas must be dark");
        assert!(ctx.style().visuals.panel_fill.r() < 40);

        // Switching back to light must use our configured light visuals, not egui defaults.
        apply_appearance(&ctx, Appearance::Light);
        assert_eq!(ctx.theme(), egui::Theme::Light);
        assert!(pal().canvas.r() > 128);
        apply_appearance(&ctx, Appearance::Dark);
    }
}
