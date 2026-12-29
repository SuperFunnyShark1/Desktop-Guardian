use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Margin, RichText, Stroke,
    Vec2,
};

// Steam-inspired dark palette
pub const BG_CHARCOAL: Color32 = Color32::from_rgb(0x17, 0x1a, 0x21); // #171a21
pub const PANEL_DARK: Color32 = Color32::from_rgb(0x1b, 0x28, 0x38); // #1b2838
pub const SURFACE_ELEV: Color32 = Color32::from_rgb(0x22, 0x30, 0x41); // #223041
pub const BORDER_SUBTLE: Color32 = Color32::from_rgb(0x2f, 0x41, 0x56); // #2f4156
pub const ACCENT_BLUE: Color32 = Color32::from_rgb(0x1a, 0x9f, 0xff); // #1a9fff
pub const ACCENT_LIGHT: Color32 = Color32::from_rgb(0x66, 0xc0, 0xf4); // #66c0f4
pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(0xe6, 0xed, 0xf3); // #e6edf3
pub const TEXT_MUTED: Color32 = Color32::from_rgb(0x8f, 0xa3, 0xb8); // #8fa3b8
pub const QUOTE_IVORY: Color32 = Color32::from_rgb(0xf4, 0xec, 0xd8); // warm authoritative parchment ivory

pub const STATUS_GREEN: Color32 = Color32::from_rgb(0x3f, 0xb9, 0x50);
pub const STATUS_AMBER: Color32 = Color32::from_rgb(0xd2, 0x99, 0x22);
pub const STATUS_RED: Color32 = Color32::from_rgb(0xf8, 0x51, 0x49);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeMode {
    DefaultDark,
    QotdLight,
    ChallengeObsidian,
}

// Quote of the Day — Radiant Dawn Light Palette (hopeful, brilliant, power, perseverance, a new day)
pub const QOTD_BG: Color32 = Color32::from_rgb(0xFB, 0xF7, 0xEE);
pub const QOTD_SIDEBAR: Color32 = Color32::from_rgb(0xF3, 0xEC, 0xDC);
pub const QOTD_CARD: Color32 = Color32::from_rgb(0xFF, 0xFF, 0xFF);
pub const QOTD_CARD_WARM: Color32 = Color32::from_rgb(0xFF, 0xF9, 0xEC);
pub const QOTD_BORDER: Color32 = Color32::from_rgb(0xE6, 0xD5, 0xB0);
pub const QOTD_GOLD: Color32 = Color32::from_rgb(0xC9, 0x8A, 0x1C);
pub const QOTD_GOLD_DEEP: Color32 = Color32::from_rgb(0x9A, 0x63, 0x0A);
pub const QOTD_SUNBEAM: Color32 = Color32::from_rgb(0xF2, 0xB7, 0x38);
pub const QOTD_INK: Color32 = Color32::from_rgb(0x1E, 0x1B, 0x16);
pub const QOTD_MUTED: Color32 = Color32::from_rgb(0x5F, 0x55, 0x44);
pub const QOTD_HOPE_GREEN: Color32 = Color32::from_rgb(0x1D, 0x7A, 0x4C);

// Challenge — Pitch-Black Obsidian Palette (consequences, remember, think, do not give up, know what you are doing)
pub const CH_BG_BLACK: Color32 = Color32::from_rgb(0x07, 0x07, 0x08);
pub const CH_SIDEBAR_BLACK: Color32 = Color32::from_rgb(0x04, 0x04, 0x05);
pub const CH_SURFACE: Color32 = Color32::from_rgb(0x0E, 0x0E, 0x10);
pub const CH_SURFACE_DEEP: Color32 = Color32::from_rgb(0x09, 0x09, 0x0B);
pub const CH_BORDER: Color32 = Color32::from_rgb(0x24, 0x24, 0x28);
pub const CH_BORDER_STRONG: Color32 = Color32::from_rgb(0x3D, 0x3D, 0x44);
pub const CH_CRIMSON: Color32 = Color32::from_rgb(0xC2, 0x3B, 0x33);
pub const CH_EMBER: Color32 = Color32::from_rgb(0xD4, 0x8A, 0x29);
pub const CH_BTN_FILL: Color32 = Color32::from_rgb(0x19, 0x19, 0x1D);
pub const CH_TEXT: Color32 = Color32::from_rgb(0xEA, 0xE8, 0xE3);
pub const CH_MUTED: Color32 = Color32::from_rgb(0x8A, 0x88, 0x84);

pub fn quote_serif_family() -> FontFamily {
    FontFamily::Name("QuoteSerif".into())
}

pub fn quote_serif_bold_family() -> FontFamily {
    FontFamily::Name("QuoteSerifBold".into())
}

pub fn quote_serif_italic_family() -> FontFamily {
    FontFamily::Name("QuoteSerifItalic".into())
}

fn load_system_font(candidates: &[&str]) -> Option<Vec<u8>> {
    let windir = std::env::var_os("WINDIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"));
    let fonts_dir = windir.join("Fonts");
    for name in candidates {
        let p = fonts_dir.join(name);
        if let Ok(bytes) = std::fs::read(&p) {
            return Some(bytes);
        }
    }
    None
}

/// Registers a serious, authoritative literary serif typeface (Georgia, falling
/// back to Palatino Linotype, Cambria, or Times New Roman) for quote passages,
/// attributions, and typing text boxes without bloating the binary or
/// redistributing proprietary system fonts.
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let default_prop = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();

    let reg = load_system_font(&["georgia.ttf", "pala.ttf", "times.ttf", "cambria.ttc"]);
    let bold = load_system_font(&["georgiab.ttf", "palab.ttf", "timesbd.ttf", "cambriab.ttf"]);
    let italic = load_system_font(&["georgiai.ttf", "palai.ttf", "timesi.ttf", "cambriai.ttf"]);

    let mut reg_stack = Vec::new();
    if let Some(bytes) = reg {
        fonts
            .font_data
            .insert("quote_serif_reg".to_owned(), FontData::from_owned(bytes).into());
        reg_stack.push("quote_serif_reg".to_owned());
    }
    reg_stack.extend(default_prop.iter().cloned());
    fonts.families.insert(quote_serif_family(), reg_stack.clone());

    let mut bold_stack = Vec::new();
    if let Some(bytes) = bold {
        fonts
            .font_data
            .insert("quote_serif_bold".to_owned(), FontData::from_owned(bytes).into());
        bold_stack.push("quote_serif_bold".to_owned());
    } else if fonts.font_data.contains_key("quote_serif_reg") {
        bold_stack.push("quote_serif_reg".to_owned());
    }
    bold_stack.extend(default_prop.iter().cloned());
    fonts.families.insert(quote_serif_bold_family(), bold_stack);

    let mut italic_stack = Vec::new();
    if let Some(bytes) = italic {
        fonts.font_data.insert(
            "quote_serif_italic".to_owned(),
            FontData::from_owned(bytes).into(),
        );
        italic_stack.push("quote_serif_italic".to_owned());
    } else if fonts.font_data.contains_key("quote_serif_reg") {
        italic_stack.push("quote_serif_reg".to_owned());
    }
    italic_stack.extend(default_prop);
    fonts
        .families
        .insert(quote_serif_italic_family(), italic_stack);

    ctx.set_fonts(fonts);
}

pub fn apply_steam_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = BG_CHARCOAL;
    visuals.panel_fill = PANEL_DARK;
    visuals.faint_bg_color = SURFACE_ELEV;
    visuals.extreme_bg_color = Color32::from_rgb(0x12, 0x16, 0x1c);
    visuals.code_bg_color = SURFACE_ELEV;
    visuals.override_text_color = Some(TEXT_PRIMARY);
    visuals.selection.bg_fill = ACCENT_BLUE.linear_multiply(0.35);
    visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT_LIGHT);
    visuals.window_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);

    let r = CornerRadius::same(6);
    visuals.widgets.noninteractive.bg_fill = PANEL_DARK;
    visuals.widgets.noninteractive.weak_bg_fill = PANEL_DARK;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.noninteractive.corner_radius = r;

    visuals.widgets.inactive.bg_fill = SURFACE_ELEV;
    visuals.widgets.inactive.weak_bg_fill = SURFACE_ELEV;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.inactive.corner_radius = r;

    visuals.widgets.hovered.bg_fill = Color32::from_rgb(0x2a, 0x3b, 0x50);
    visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(0x2a, 0x3b, 0x50);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT_LIGHT);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    visuals.widgets.hovered.corner_radius = r;

    visuals.widgets.active.bg_fill = ACCENT_BLUE;
    visuals.widgets.active.weak_bg_fill = ACCENT_BLUE;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, ACCENT_LIGHT);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    visuals.widgets.active.corner_radius = r;

    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 8.0);
    style.spacing.button_padding = Vec2::new(12.0, 6.0);
    style.spacing.window_margin = Margin::same(12);
    ctx.set_style(style);
}

pub fn apply_theme_mode(ctx: &egui::Context, mode: ThemeMode) {
    match mode {
        ThemeMode::DefaultDark => apply_steam_theme(ctx),
        ThemeMode::QotdLight => apply_qotd_light_theme(ctx),
        ThemeMode::ChallengeObsidian => apply_challenge_obsidian_theme(ctx),
    }
}

fn apply_qotd_light_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::light();
    visuals.window_fill = QOTD_CARD;
    visuals.panel_fill = QOTD_BG;
    visuals.faint_bg_color = QOTD_CARD_WARM;
    visuals.extreme_bg_color = QOTD_CARD;
    visuals.code_bg_color = QOTD_CARD_WARM;
    visuals.override_text_color = Some(QOTD_INK);
    visuals.selection.bg_fill = QOTD_SUNBEAM.linear_multiply(0.35);
    visuals.selection.stroke = Stroke::new(1.0_f32, QOTD_GOLD);
    visuals.window_stroke = Stroke::new(1.0_f32, QOTD_BORDER);

    let r = CornerRadius::same(8);
    visuals.widgets.noninteractive.bg_fill = QOTD_BG;
    visuals.widgets.noninteractive.weak_bg_fill = QOTD_CARD_WARM;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, QOTD_BORDER);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, QOTD_INK);
    visuals.widgets.noninteractive.corner_radius = r;

    visuals.widgets.inactive.bg_fill = QOTD_CARD;
    visuals.widgets.inactive.weak_bg_fill = QOTD_CARD_WARM;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, QOTD_BORDER);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, QOTD_INK);
    visuals.widgets.inactive.corner_radius = r;

    visuals.widgets.hovered.bg_fill = QOTD_CARD_WARM;
    visuals.widgets.hovered.weak_bg_fill = QOTD_CARD_WARM;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, QOTD_GOLD);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, QOTD_INK);
    visuals.widgets.hovered.corner_radius = r;

    visuals.widgets.active.bg_fill = QOTD_GOLD;
    visuals.widgets.active.weak_bg_fill = QOTD_GOLD;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, QOTD_SUNBEAM);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    visuals.widgets.active.corner_radius = r;

    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 8.0);
    style.spacing.button_padding = Vec2::new(12.0, 6.0);
    style.spacing.window_margin = Margin::same(12);
    ctx.set_style(style);
}

fn apply_challenge_obsidian_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = CH_SIDEBAR_BLACK;
    visuals.panel_fill = CH_BG_BLACK;
    visuals.faint_bg_color = CH_SURFACE;
    visuals.extreme_bg_color = Color32::from_rgb(0x03, 0x03, 0x04);
    visuals.code_bg_color = CH_SURFACE;
    visuals.override_text_color = Some(CH_TEXT);
    visuals.selection.bg_fill = CH_EMBER.linear_multiply(0.30);
    visuals.selection.stroke = Stroke::new(1.0_f32, CH_EMBER);
    visuals.window_stroke = Stroke::new(1.0_f32, CH_BORDER);

    let r = CornerRadius::same(6);
    visuals.widgets.noninteractive.bg_fill = CH_BG_BLACK;
    visuals.widgets.noninteractive.weak_bg_fill = CH_SURFACE;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, CH_BORDER);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, CH_TEXT);
    visuals.widgets.noninteractive.corner_radius = r;

    visuals.widgets.inactive.bg_fill = CH_BTN_FILL;
    visuals.widgets.inactive.weak_bg_fill = CH_SURFACE;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, CH_BORDER_STRONG);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, CH_TEXT);
    visuals.widgets.inactive.corner_radius = r;

    visuals.widgets.hovered.bg_fill = Color32::from_rgb(0x22, 0x22, 0x27);
    visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(0x22, 0x22, 0x27);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, CH_EMBER);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    visuals.widgets.hovered.corner_radius = r;

    visuals.widgets.active.bg_fill = CH_EMBER;
    visuals.widgets.active.weak_bg_fill = CH_EMBER;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, CH_TEXT);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::BLACK);
    visuals.widgets.active.corner_radius = r;

    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 8.0);
    style.spacing.button_padding = Vec2::new(12.0, 6.0);
    style.spacing.window_margin = Margin::same(12);
    ctx.set_style(style);
}

pub fn card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(SURFACE_ELEV)
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(14))
}

pub fn subtle_card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(BG_CHARCOAL)
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(14))
}

pub fn qotd_card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(QOTD_CARD)
        .stroke(Stroke::new(1.0_f32, QOTD_BORDER))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(16))
}

pub fn qotd_warm_card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(QOTD_CARD_WARM)
        .stroke(Stroke::new(1.0_f32, QOTD_BORDER))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(16))
}

pub fn qotd_primary_button(ui: &mut egui::Ui, label: &str, enabled: bool) -> egui::Response {
    let btn = egui::Button::new(
        RichText::new(label)
            .color(if enabled { Color32::WHITE } else { QOTD_MUTED })
            .strong(),
    )
    .fill(if enabled { QOTD_GOLD } else { QOTD_BORDER })
    .stroke(Stroke::new(
        1.0_f32,
        if enabled { QOTD_SUNBEAM } else { QOTD_BORDER },
    ))
    .corner_radius(CornerRadius::same(8))
    .min_size(Vec2::new(120.0, 34.0));
    ui.add_enabled(enabled, btn)
}

pub fn qotd_secondary_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let btn = egui::Button::new(RichText::new(label).color(QOTD_INK).strong())
        .fill(QOTD_CARD)
        .stroke(Stroke::new(1.0_f32, QOTD_BORDER))
        .corner_radius(CornerRadius::same(8))
        .min_size(Vec2::new(96.0, 30.0));
    ui.add(btn)
}

pub fn qotd_resolve_button(ui: &mut egui::Ui, committed: bool) -> egui::Response {
    let (label, fill, border, text_col) = if committed {
        (
            "Carried Into Today \u{2713}",
            QOTD_HOPE_GREEN,
            QOTD_HOPE_GREEN,
            Color32::WHITE,
        )
    } else {
        ("Carry Into Today", QOTD_CARD_WARM, QOTD_GOLD, QOTD_GOLD_DEEP)
    };
    let btn = egui::Button::new(RichText::new(label).color(text_col).strong())
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(CornerRadius::same(8))
        .min_size(Vec2::new(150.0, 34.0));
    ui.add(btn)
}

pub fn qotd_pill(ui: &mut egui::Ui, label: &str, color: Color32) {
    let bg = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 24);
    let border = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 120);
    egui::Frame::new()
        .fill(bg)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(10, 3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(7.0), egui::Sense::hover());
                ui.painter().circle_filled(rect.center(), 3.5, color);
                ui.label(RichText::new(label).color(color).size(11.5).strong());
            });
        });
}

pub fn challenge_card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(CH_SURFACE)
        .stroke(Stroke::new(1.0_f32, CH_BORDER))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(14))
}

pub fn challenge_deep_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(CH_SURFACE_DEEP)
        .stroke(Stroke::new(1.0_f32, CH_BORDER_STRONG))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(18))
}

pub fn challenge_reckoning_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(CH_SURFACE)
        .stroke(Stroke::new(1.2_f32, CH_CRIMSON))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(14, 10))
}

pub fn challenge_button(ui: &mut egui::Ui, label: &str, enabled: bool) -> egui::Response {
    let btn = egui::Button::new(
        RichText::new(label)
            .color(if enabled { CH_TEXT } else { CH_MUTED })
            .strong(),
    )
    .fill(if enabled { CH_BTN_FILL } else { CH_SURFACE })
    .stroke(Stroke::new(
        1.0_f32,
        if enabled { CH_EMBER } else { CH_BORDER },
    ))
    .corner_radius(CornerRadius::same(6))
    .min_size(Vec2::new(120.0, 32.0));
    ui.add_enabled(enabled, btn)
}

pub fn challenge_keep_guard_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let bg = Color32::from_rgba_unmultiplied(STATUS_GREEN.r(), STATUS_GREEN.g(), STATUS_GREEN.b(), 26);
    let btn = egui::Button::new(RichText::new(label).color(STATUS_GREEN).strong())
        .fill(bg)
        .stroke(Stroke::new(1.0_f32, STATUS_GREEN))
        .corner_radius(CornerRadius::same(6))
        .min_size(Vec2::new(140.0, 32.0));
    ui.add(btn)
}

pub fn status_pill(ui: &mut egui::Ui, label: &str, color: Color32) {
    let bg = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 40);
    let border = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 150);
    egui::Frame::new()
        .fill(bg)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(10, 3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(7.0), egui::Sense::hover());
                ui.painter().circle_filled(rect.center(), 3.5, color);
                ui.label(RichText::new(label).color(color).size(11.5).strong());
            });
        });
}

pub fn chip(ui: &mut egui::Ui, text: &str, color: Color32) {
    let bg = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 32);
    let border = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 120);
    egui::Frame::new()
        .fill(bg)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.add(egui::Label::new(RichText::new(text).color(color).size(12.0)).wrap());
        });
}

pub fn accent_button(ui: &mut egui::Ui, label: &str, enabled: bool) -> egui::Response {
    let btn = egui::Button::new(
        RichText::new(label)
            .color(if enabled { Color32::WHITE } else { TEXT_MUTED })
            .strong(),
    )
    .fill(if enabled { ACCENT_BLUE } else { BORDER_SUBTLE })
    .stroke(Stroke::new(
        1.0_f32,
        if enabled { ACCENT_LIGHT } else { BORDER_SUBTLE },
    ))
    .corner_radius(CornerRadius::same(6))
    .min_size(Vec2::new(120.0, 32.0));
    ui.add_enabled(enabled, btn)
}

pub fn danger_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let bg = Color32::from_rgba_unmultiplied(STATUS_RED.r(), STATUS_RED.g(), STATUS_RED.b(), 40);
    let btn = egui::Button::new(RichText::new(label).color(STATUS_RED).strong())
        .fill(bg)
        .stroke(Stroke::new(1.0_f32, STATUS_RED))
        .corner_radius(CornerRadius::same(6))
        .min_size(Vec2::new(120.0, 32.0));
    ui.add(btn)
}

pub fn stat_card(ui: &mut egui::Ui, width: f32, title: &str, value: &str, value_color: Color32, subtitle: &str) {
    ui.allocate_ui_with_layout(
        Vec2::new(width, 98.0),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            card_frame().show(ui, |ui| {
                ui.set_min_size(Vec2::new((width - 28.0).max(80.0), 70.0));
                ui.label(RichText::new(title).color(TEXT_MUTED).size(11.5));
                ui.add_space(2.0);
                ui.add(
                    egui::Label::new(RichText::new(value).color(value_color).size(17.0).strong())
                        .wrap(),
                );
                if !subtitle.is_empty() {
                    ui.add(
                        egui::Label::new(RichText::new(subtitle).color(TEXT_MUTED).size(11.0))
                            .wrap(),
                    );
                }
            });
        },
    );
}

#[cfg(windows)]
pub fn set_titlebar_dark_mode(title: &str, dark: bool) {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
    use windows_sys::Win32::UI::WindowsAndMessaging::FindWindowW;

    let wide: Vec<u16> = OsStr::new(title)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let hwnd = unsafe { FindWindowW(std::ptr::null(), wide.as_ptr()) };
    if !hwnd.is_null() {
        let use_dark: i32 = i32::from(dark);
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
                &use_dark as *const _ as *const _,
                std::mem::size_of::<i32>() as u32,
            );
        }
    }
}
