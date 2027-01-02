use std::path::PathBuf;
use std::process::Command;

use eframe::egui::{self, Color32, CornerRadius, FontId, RichText, Stroke, Vec2};
use shared::ext_install::{
    resolve_ext_host_exe, resolve_extension_root, BrowserExtensionStatus, BrowserKind,
    CHROMIUM_EXTENSION_ID, NATIVE_HOST_NAME,
};
use shared::schema::unix_now_secs;
use shared::service_info::default_service_data_dir;
use shared::subtitles::{
    parse_hex_rgb, GlossCountMode, GlossedSentenceResult, SubtitlePreset, SubtitleRuntimeStatus,
    SubtitleSettings, FONT_STACK_OPTIONS,
};

use crate::ipc_worker::{IpcWorker, WorkerCmd};
use crate::theme;

pub struct SubtitlesPageState {
    pub draft: SubtitleSettings,
    pub synced_from_service: bool,
    pub saving: bool,
    /// Settings as last reported by the service; `draft` differs while edits are unsaved.
    last_synced: SubtitleSettings,
    /// Draft carried by the save in progress.
    sent: Option<SubtitleSettings>,
    /// The draft changed again while a save was in progress.
    save_again: bool,
    pub feedback: Option<(String, Color32)>,
    pub test_input: String,
    pub test_busy: bool,
    pub test_result: Option<GlossedSentenceResult>,
    pub test_err: Option<String>,
    pub browser_statuses: Vec<BrowserExtensionStatus>,
    pub ext_feedback: Option<(String, Color32)>,
}

impl Default for SubtitlesPageState {
    fn default() -> Self {
        Self {
            draft: SubtitleSettings::default(),
            synced_from_service: false,
            saving: false,
            last_synced: SubtitleSettings::default(),
            sent: None,
            save_again: false,
            feedback: None,
            test_input: "Ho dimenticato le chiavi sul tavolo.".to_string(),
            test_busy: false,
            test_result: None,
            test_err: None,
            browser_statuses: Vec::new(),
            ext_feedback: None,
        }
    }
}

impl SubtitlesPageState {
    pub fn sync_from_status(&mut self, sub_status: &SubtitleRuntimeStatus) {
        self.sync_draft(&sub_status.settings);
        self.refresh_browser_statuses(sub_status);
    }

    /// Follows changes made elsewhere (browser popup, CLI) unless there are unsaved edits.
    fn sync_draft(&mut self, settings: &SubtitleSettings) {
        if !self.synced_from_service || (!self.saving && self.draft == self.last_synced) {
            self.draft = settings.clone();
            self.last_synced = settings.clone();
            self.synced_from_service = true;
        }
    }

    fn begin_save(&mut self) -> SubtitleSettings {
        self.draft.normalize();
        self.saving = true;
        self.save_again = false;
        self.sent = Some(self.draft.clone());
        self.draft.clone()
    }

    /// Handles a save/reshuffle reply. Returns the draft when it was edited while the
    /// save was running and still has to be sent.
    pub fn finish_save(&mut self, saved: SubtitleSettings) -> Option<SubtitleSettings> {
        self.saving = false;
        self.synced_from_service = true;
        let untouched = self.draft == *self.sent.as_ref().unwrap_or(&self.last_synced);
        self.sent = None;
        self.last_synced = saved.clone();
        if untouched {
            self.draft = saved;
            self.save_again = false;
            return None;
        }
        // Keep newer edits, but not an outdated word-picking seed.
        self.draft.session_seed = saved.session_seed;
        self.save_again.then(|| self.begin_save())
    }

    pub fn fail_save(&mut self) {
        self.saving = false;
        self.save_again = false;
        self.sent = None;
    }

    pub fn refresh_browser_statuses(&mut self, sub_status: &SubtitleRuntimeStatus) {
        #[cfg(windows)]
        {
            self.browser_statuses = shared::ext_install::win_ext::detect_browser_extension_statuses(
                sub_status.last_extension_heartbeat_at,
                sub_status.last_extension_browser.as_deref(),
                unix_now_secs(),
            );
        }
        #[cfg(not(windows))]
        {
            let _ = sub_status;
        }
    }
}

fn rgb_color(hex: &str, alpha: u8) -> Color32 {
    let (r, g, b) = parse_hex_rgb(hex);
    Color32::from_rgba_unmultiplied(r, g, b, alpha)
}

fn open_folder_in_explorer(path: &std::path::Path) -> Result<(), String> {
    Command::new("explorer.exe")
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("failed to open Explorer: {e}"))
}

fn launch_browser_extensions_page(browser_exe: Option<&str>, url: &str) -> Result<(), String> {
    if let Some(exe) = browser_exe {
        Command::new(exe)
            .arg(url)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("failed to launch browser: {e}"))
    } else {
        Err("browser executable not detected on this PC".to_string())
    }
}

fn run_native_host_self_test() -> Result<String, String> {
    use std::io::{Read, Write};
    use std::process::Stdio;

    let exe = resolve_ext_host_exe(None)
        .ok_or_else(|| "guard-ext-host.exe not found beside guard-gui.exe".to_string())?;
    let mut child = Command::new(&exe)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("failed to spawn {}: {e}", exe.display()))?;

    let payload = br#"{"id":"gui-test","type":"ping","browser":"Desktop Guardian GUI"}"#;
    {
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| "failed to open native host stdin".to_string())?;
        let len_bytes = (payload.len() as u32).to_le_bytes();
        stdin
            .write_all(&len_bytes)
            .and_then(|_| stdin.write_all(payload))
            .and_then(|_| stdin.flush())
            .map_err(|e| format!("failed to write native frame: {e}"))?;
    }

    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| "failed to open native host stdout".to_string())?;
    let mut len_buf = [0u8; 4];
    stdout
        .read_exact(&mut len_buf)
        .map_err(|e| format!("native host closed without response: {e}"))?;
    let resp_len = u32::from_le_bytes(len_buf) as usize;
    if resp_len == 0 || resp_len > 65_536 {
        return Err(format!("unexpected native host frame size: {resp_len}"));
    }
    let mut resp_buf = vec![0u8; resp_len];
    stdout
        .read_exact(&mut resp_buf)
        .map_err(|e| format!("failed to read native host response: {e}"))?;
    let _ = child.wait();

    let val: serde_json::Value =
        serde_json::from_slice(&resp_buf).map_err(|e| format!("invalid JSON response: {e}"))?;
    if val.get("ok").and_then(|v| v.as_bool()) == Some(true) {
        Ok("Native Messaging Host round-trip succeeded (connected to guard-service.exe).".to_string())
    } else {
        let err = val
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown error");
        Err(format!("Native host returned error: {err}"))
    }
}

pub fn draw_italian_subtitles_page(
    ui: &mut egui::Ui,
    state: &mut SubtitlesPageState,
    sub_status: Option<&SubtitleRuntimeStatus>,
    worker: &IpcWorker,
) {
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new("Italian Learning Subtitles")
                .size(22.0)
                .strong()
                .color(theme::TEXT_PRIMARY),
        );
        if state.draft.enabled {
            theme::status_pill(ui, "ENABLED", theme::STATUS_GREEN);
        } else {
            theme::status_pill(ui, "DISABLED", theme::STATUS_AMBER);
        }
        if let Some(st) = sub_status {
            if st.lexicon_loaded {
                theme::chip(
                    ui,
                    &format!("{} lemmas offline", st.lexicon_lemmas),
                    theme::ACCENT_LIGHT,
                );
            } else {
                theme::chip(ui, "Core fallback lexicon", theme::STATUS_AMBER);
            }
            if st.opus_mt_available {
                theme::chip(ui, "Opus-MT it->en ready", theme::STATUS_GREEN);
            }
        }
    });
    ui.label(
        RichText::new(
            "Displays Italian YouTube subtitles with randomly glossed English words translated in ±2-sentence context via local AI. Click any Italian word on YouTube to translate it on demand. Changes sync live (no quote challenge required).",
        )
        .color(theme::TEXT_MUTED)
        .size(12.5),
    );
    ui.add_space(10.0);

    let mut dirty = false;
    let gloss_options_before = state.draft.options_fingerprint();

    // -------------------------------------------------------------------------
    // 1. Live Preview + Master Toggle & Presets
    // -------------------------------------------------------------------------
    theme::card_frame().show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            if ui
                .checkbox(
                    &mut state.draft.enabled,
                    RichText::new("Enable Italian Learning Subtitles on YouTube")
                        .color(theme::TEXT_PRIMARY)
                        .strong(),
                )
                .changed()
            {
                dirty = true;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::accent_button(
                    ui,
                    if state.saving { "Saving..." } else { "Save & Sync" },
                    !state.saving,
                )
                .clicked()
                {
                    dirty = true;
                }
                if ui
                    .add_enabled(!state.saving, egui::Button::new("Reshuffle Words"))
                    .clicked()
                {
                    state.saving = true;
                    worker.send(WorkerCmd::ReshuffleSubtitleSeed);
                }
            });
        });

        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Presets:").color(theme::TEXT_MUTED).size(12.5));
            for preset in [
                SubtitlePreset::DefaultClean,
                SubtitlePreset::HighContrastStudy,
                SubtitlePreset::CinemaSoft,
            ] {
                let selected = state.draft.preset == preset;
                if ui
                    .selectable_label(selected, preset.display_name())
                    .clicked()
                {
                    state.draft.apply_preset_visuals(preset);
                    dirty = true;
                }
            }
            if ui.button("Reset to Default").clicked() {
                let keep_enabled = state.draft.enabled;
                state.draft = SubtitleSettings::default();
                state.draft.enabled = keep_enabled;
                dirty = true;
            }
        });

        ui.add_space(10.0);
        // Live subtitle preview stage mimicking a dark YouTube video player with vertical height positioning
        egui::Frame::new()
            .fill(Color32::from_rgb(16, 20, 28))
            .stroke(Stroke::new(1.0_f32, theme::BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(egui::Margin::symmetric(16, 12))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                let stage_h = 130.0_f32;
                let frac_from_bottom = (f32::from(state.draft.bottom_offset_pct) / 85.0).clamp(0.0, 1.0);
                let top_pad = (stage_h - 46.0) * (1.0 - frac_from_bottom);
                let bottom_pad = (stage_h - 46.0) * frac_from_bottom;

                ui.vertical_centered(|ui| {
                    ui.add_space(top_pad.max(4.0));
                    let bg_alpha =
                        ((u16::from(state.draft.bg_opacity_pct) * 255) / 100).min(255) as u8;
                    let bg_col = rgb_color(&state.draft.bg_color, bg_alpha);
                    let txt_col = rgb_color(&state.draft.text_color, 255);
                    let gloss_col = rgb_color(&state.draft.gloss_color, 255);
                    let preview_size = (state.draft.font_size_px as f32 * 0.78).clamp(13.0, 34.0);
                    let font_family = if state.draft.font_family.to_ascii_lowercase().contains("serif")
                        && !state.draft.font_family.to_ascii_lowercase().contains("sans-serif")
                    {
                        theme::quote_serif_family()
                    } else if state.draft.font_family.to_ascii_lowercase().contains("mono")
                        || state.draft.font_family.to_ascii_lowercase().contains("consolas")
                    {
                        egui::FontFamily::Monospace
                    } else {
                        egui::FontFamily::Proportional
                    };

                    egui::Frame::new()
                        .fill(bg_col)
                        .corner_radius(CornerRadius::same(state.draft.border_radius_px.min(24) as u8))
                        .inner_margin(egui::Margin::symmetric(
                            state.draft.padding_x_px.min(36) as i8,
                            state.draft.padding_y_px.min(24) as i8,
                        ))
                        .show(ui, |ui| {
                            let mut job = egui::text::LayoutJob::default();
                            let base_fmt = egui::TextFormat {
                                font_id: FontId::new(preview_size, font_family.clone()),
                                color: txt_col,
                                ..Default::default()
                            };
                            let mut word_fmt = base_fmt.clone();
                            if state.draft.highlight_glossed_word {
                                word_fmt.underline = Stroke::new(2.0_f32, gloss_col);
                            }
                            let gloss_fmt = egui::TextFormat {
                                font_id: FontId::new(preview_size, font_family),
                                color: gloss_col,
                                ..Default::default()
                            };

                            if let Some(res) = &state.test_result {
                                if !res.glossed_words.is_empty() {
                                    let chars: Vec<char> = res.original_text.chars().collect();
                                    let mut cursor = 0usize;
                                    for sp in &res.glossed_words {
                                        let s = (sp.char_start as usize).min(chars.len());
                                        let e = (sp.char_end as usize).clamp(s, chars.len());
                                        if s > cursor {
                                            let seg: String = chars[cursor..s].iter().collect();
                                            job.append(&seg, 0.0, base_fmt.clone());
                                        }
                                        let word: String = chars[s..e].iter().collect();
                                        job.append(&word, 0.0, word_fmt.clone());
                                        job.append(&format!(" ({})", sp.gloss), 0.0, gloss_fmt.clone());
                                        cursor = e;
                                    }
                                    if cursor < chars.len() {
                                        let tail: String = chars[cursor..].iter().collect();
                                        job.append(&tail, 0.0, base_fmt);
                                    }
                                } else {
                                    job.append(&res.rendered_text, 0.0, base_fmt);
                                }
                            } else {
                                let preview_count = state.draft.target_gloss_count(3);
                                job.append("Ho ", 0.0, base_fmt.clone());
                                if preview_count >= 2 {
                                    job.append("dimenticato", 0.0, word_fmt.clone());
                                    job.append(" (forgot)", 0.0, gloss_fmt.clone());
                                } else {
                                    job.append("dimenticato", 0.0, base_fmt.clone());
                                }
                                job.append(" le ", 0.0, base_fmt.clone());
                                job.append("chiavi", 0.0, word_fmt.clone());
                                job.append(" (keys)", 0.0, gloss_fmt.clone());
                                job.append(" sul ", 0.0, base_fmt.clone());
                                if preview_count >= 3 {
                                    job.append("tavolo", 0.0, word_fmt);
                                    job.append(" (table)", 0.0, gloss_fmt);
                                    job.append(".", 0.0, base_fmt);
                                } else {
                                    job.append("tavolo.", 0.0, base_fmt);
                                }
                            }
                            ui.label(job);
                        });

                    if state.draft.show_full_sentence_on_hover {
                        ui.add_space(4.0);
                        let tip = state
                            .test_result
                            .as_ref()
                            .and_then(|r| r.full_english.as_deref())
                            .unwrap_or("I forgot the keys on the table.  (hover preview)");
                        ui.label(RichText::new(tip).color(theme::TEXT_MUTED).size(11.5));
                    }
                    ui.add_space(bottom_pad.max(4.0));
                });
            });

        if let Some((msg, col)) = &state.feedback {
            ui.add_space(6.0);
            ui.label(RichText::new(msg).color(*col).size(12.0));
        }
    });

    ui.add_space(10.0);

    // -------------------------------------------------------------------------
    // 2. Timing, Filtering & Sentence Tester
    // -------------------------------------------------------------------------
    theme::card_frame().show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.label(
            RichText::new("Timing, Tracks & Vocabulary Selection")
                .size(15.0)
                .strong()
                .color(theme::TEXT_PRIMARY),
        );
        ui.add_space(6.0);

        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Global timing offset (ms):").color(theme::TEXT_MUTED));
            if ui
                .add(
                    egui::Slider::new(&mut state.draft.timing_offset_ms, -3000..=3000)
                        .step_by(50.0)
                        .suffix(" ms"),
                )
                .changed()
            {
                dirty = true;
            }
            if ui.small_button("Reset 0ms").clicked() {
                state.draft.timing_offset_ms = 0;
                dirty = true;
            }
        });

        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Min cue duration:").color(theme::TEXT_MUTED));
            if ui
                .add(
                    egui::Slider::new(&mut state.draft.min_cue_duration_ms, 400..=5000)
                        .step_by(100.0)
                        .suffix(" ms"),
                )
                .changed()
            {
                dirty = true;
            }
            ui.add_space(10.0);
            ui.label(RichText::new("Max cue duration:").color(theme::TEXT_MUTED));
            if ui
                .add(
                    egui::Slider::new(&mut state.draft.max_cue_duration_ms, 2000..=15000)
                        .step_by(250.0)
                        .suffix(" ms"),
                )
                .changed()
            {
                dirty = true;
            }
        });

        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Max chars per line:").color(theme::TEXT_MUTED));
            if ui
                .add(egui::Slider::new(&mut state.draft.max_chars_per_line, 24..=120).suffix(" ch"))
                .changed()
            {
                dirty = true;
            }
        });

        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Words to translate:").color(theme::TEXT_MUTED));
            for mode in [GlossCountMode::FixedCount, GlossCountMode::Percentage] {
                if ui
                    .selectable_label(state.draft.gloss_count_mode == mode, mode.display_name())
                    .clicked()
                {
                    state.draft.gloss_count_mode = mode;
                    dirty = true;
                }
            }
            ui.add_space(8.0);
            match state.draft.gloss_count_mode {
                GlossCountMode::FixedCount => {
                    if ui
                        .add(
                            egui::Slider::new(&mut state.draft.gloss_words_per_sentence, 1..=10)
                                .suffix(" words"),
                        )
                        .changed()
                    {
                        dirty = true;
                    }
                }
                GlossCountMode::Percentage => {
                    if ui
                        .add(
                            egui::Slider::new(&mut state.draft.gloss_percentage, 5..=100)
                                .step_by(5.0)
                                .suffix("% of phrase"),
                        )
                        .changed()
                    {
                        dirty = true;
                    }
                }
            }
        });

        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("Subtitle height (distance from bottom of video):")
                    .color(theme::TEXT_MUTED),
            );
            if ui
                .add(egui::Slider::new(&mut state.draft.bottom_offset_pct, 0..=85).suffix("%"))
                .changed()
            {
                state.draft.preset = SubtitlePreset::Custom;
                dirty = true;
            }
            if ui.small_button("Reset 9%").clicked() {
                state.draft.bottom_offset_pct = 9;
                dirty = true;
            }
        });

        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            if ui
                .checkbox(
                    &mut state.draft.contextual_ai_translation,
                    "Translate words in ±2-sentence context (local Opus-MT AI)",
                )
                .changed()
            {
                dirty = true;
            }
            if ui
                .checkbox(
                    &mut state.draft.prefer_content_words,
                    "Prefer content words (skip articles/prepositions)",
                )
                .changed()
            {
                dirty = true;
            }
            if ui
                .checkbox(
                    &mut state.draft.prefer_manual_it_track,
                    "Prefer manual IT track over auto-generated (a.it)",
                )
                .changed()
            {
                dirty = true;
            }
            if ui
                .checkbox(
                    &mut state.draft.show_full_sentence_on_hover,
                    "Show full English sentence & lemma on hover/click",
                )
                .changed()
            {
                dirty = true;
            }
        });

        if !shared::IS_FINAL_USER_BUILD {
            ui.add_space(8.0);
            ui.separator();
            ui.add_space(6.0);
            ui.label(
                RichText::new("Test Glossing Engine (updates live preview above):")
                    .color(theme::TEXT_MUTED)
                    .size(12.0),
            );
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut state.test_input)
                        .desired_width((ui.available_width() - 125.0).max(160.0))
                        .hint_text("Type an Italian sentence..."),
                );
                if theme::accent_button(
                    ui,
                    if state.test_busy { "Testing..." } else { "Test Gloss" },
                    !state.test_busy && !state.test_input.trim().is_empty(),
                )
                .clicked()
                {
                    state.test_busy = true;
                    state.test_err = None;
                    worker.send(WorkerCmd::TestSubtitleSentence {
                        sentence: state.test_input.trim().to_string(),
                        include_full_english: state.draft.show_full_sentence_on_hover,
                    });
                }
            });
            if let Some(res) = &state.test_result {
                ui.label(
                    RichText::new(format!(
                        "Word: {} -> ({})  |  lemma: {}  |  source: {}",
                        res.chosen_word.as_deref().unwrap_or("-"),
                        res.gloss.as_deref().unwrap_or("-"),
                        res.lemma.as_deref().unwrap_or("-"),
                        res.source
                    ))
                    .color(theme::ACCENT_LIGHT)
                    .size(11.5),
                );
            }
            if let Some(err) = &state.test_err {
                ui.label(RichText::new(err).color(theme::STATUS_RED).size(12.0));
            }
        }
    });

    ui.add_space(10.0);

    // -------------------------------------------------------------------------
    // 3. Typography & Colors
    // -------------------------------------------------------------------------
    theme::card_frame().show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.label(
            RichText::new("Typography & Appearance")
                .size(15.0)
                .strong()
                .color(theme::TEXT_PRIMARY),
        );
        ui.add_space(6.0);

        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Font stack:").color(theme::TEXT_MUTED));
            let current_label = FONT_STACK_OPTIONS
                .iter()
                .find(|(_, stack)| *stack == state.draft.font_family)
                .map(|(label, _)| *label)
                .unwrap_or("Custom");
            egui::ComboBox::from_id_salt("sub_font_combo")
                .selected_text(current_label)
                .show_ui(ui, |ui| {
                    for &(label, stack) in FONT_STACK_OPTIONS {
                        if ui
                            .selectable_label(state.draft.font_family == stack, label)
                            .clicked()
                        {
                            state.draft.font_family = stack.to_string();
                            state.draft.preset = SubtitlePreset::Custom;
                            dirty = true;
                        }
                    }
                });
        });

        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Font size:").color(theme::TEXT_MUTED));
            if ui
                .add(egui::Slider::new(&mut state.draft.font_size_px, 14..=56).suffix(" px"))
                .changed()
            {
                state.draft.preset = SubtitlePreset::Custom;
                dirty = true;
            }
            ui.add_space(10.0);
            ui.label(RichText::new("Weight:").color(theme::TEXT_MUTED));
            if ui
                .add(
                    egui::Slider::new(&mut state.draft.font_weight, 300..=900)
                        .step_by(100.0),
                )
                .changed()
            {
                state.draft.preset = SubtitlePreset::Custom;
                dirty = true;
            }
        });

        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Line height:").color(theme::TEXT_MUTED));
            if ui
                .add(egui::Slider::new(&mut state.draft.line_height_pct, 100..=200).suffix("%"))
                .changed()
            {
                state.draft.preset = SubtitlePreset::Custom;
                dirty = true;
            }
            ui.add_space(10.0);
            ui.label(RichText::new("Letter spacing:").color(theme::TEXT_MUTED));
            if ui
                .add(
                    egui::Slider::new(&mut state.draft.letter_spacing_tenths_px, -10..=40)
                        .suffix(" (×0.1 px)"),
                )
                .changed()
            {
                state.draft.preset = SubtitlePreset::Custom;
                dirty = true;
            }
        });

        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Background opacity:").color(theme::TEXT_MUTED));
            if ui
                .add(egui::Slider::new(&mut state.draft.bg_opacity_pct, 0..=100).suffix("%"))
                .changed()
            {
                state.draft.preset = SubtitlePreset::Custom;
                dirty = true;
            }
            ui.add_space(10.0);
            ui.label(RichText::new("Radius:").color(theme::TEXT_MUTED));
            if ui
                .add(egui::Slider::new(&mut state.draft.border_radius_px, 0..=24).suffix(" px"))
                .changed()
            {
                state.draft.preset = SubtitlePreset::Custom;
                dirty = true;
            }
            ui.add_space(10.0);
            ui.label(RichText::new("Outline:").color(theme::TEXT_MUTED));
            if ui
                .add(egui::Slider::new(&mut state.draft.text_outline_px, 0..=4).suffix(" px"))
                .changed()
            {
                state.draft.preset = SubtitlePreset::Custom;
                dirty = true;
            }
        });

        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Text hex:").color(theme::TEXT_MUTED));
            if ui
                .add(egui::TextEdit::singleline(&mut state.draft.text_color).desired_width(76.0))
                .changed()
            {
                state.draft.preset = SubtitlePreset::Custom;
            }
            ui.label(RichText::new("Gloss hex:").color(theme::TEXT_MUTED));
            if ui
                .add(egui::TextEdit::singleline(&mut state.draft.gloss_color).desired_width(76.0))
                .changed()
            {
                state.draft.preset = SubtitlePreset::Custom;
            }
            ui.label(RichText::new("BG hex:").color(theme::TEXT_MUTED));
            if ui
                .add(egui::TextEdit::singleline(&mut state.draft.bg_color).desired_width(76.0))
                .changed()
            {
                state.draft.preset = SubtitlePreset::Custom;
            }
            if ui
                .checkbox(&mut state.draft.highlight_glossed_word, "Highlight glossed word")
                .changed()
            {
                state.draft.preset = SubtitlePreset::Custom;
                dirty = true;
            }
            if ui
                .checkbox(&mut state.draft.text_shadow_enabled, "Drop shadow")
                .changed()
            {
                state.draft.preset = SubtitlePreset::Custom;
                dirty = true;
            }
        });
    });

    ui.add_space(10.0);

    // -------------------------------------------------------------------------
    // 4. Browser Extension Manager
    // -------------------------------------------------------------------------
    theme::card_frame().show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("Browser Extension Manager")
                    .size(15.0)
                    .strong()
                    .color(theme::TEXT_PRIMARY),
            );
            if !shared::IS_FINAL_USER_BUILD {
                theme::chip(ui, &format!("Host: {NATIVE_HOST_NAME}"), theme::ACCENT_LIGHT);
                theme::chip(ui, &format!("ID: {CHROMIUM_EXTENSION_ID}"), theme::TEXT_MUTED);
            }
        });

        let ext_root = resolve_extension_root(None)
            .unwrap_or_else(|| PathBuf::from(r"C:\Program Files\Desktop Guardian\extension"));
        let chromium_dir = ext_root.join("chromium");

        ui.add_space(4.0);
        ui.label(
            RichText::new(format!(
                "Staged Chromium extension path: {}",
                chromium_dir.display()
            ))
            .color(theme::TEXT_MUTED)
            .size(12.0)
            .monospace(),
        );

        if let Some(st) = sub_status {
            if let Some(ver) = &st.last_extension_version {
                let outdated = ver != shared::ext_install::EXPECTED_EXTENSION_VERSION;
                ui.label(
                    RichText::new(if outdated {
                        format!(
                            "Browser extension v{ver} is OUTDATED (latest v{}). Open your browser's Extensions page, click Reload on 'Desktop Guardian \u{2014} Italian Learning Subtitles', then refresh the YouTube tab.",
                            shared::ext_install::EXPECTED_EXTENSION_VERSION
                        )
                    } else {
                        format!("Browser extension v{ver} is up to date.")
                    })
                    .color(if outdated { theme::STATUS_AMBER } else { theme::STATUS_GREEN })
                    .size(12.0),
                );
            }
            if let Some(vid) = &st.last_video_id {
                ui.label(
                    RichText::new(format!(
                        "Last video seen by extension: {} — {}",
                        vid,
                        st.last_video_status.as_deref().unwrap_or("unknown")
                    ))
                    .color(theme::ACCENT_LIGHT)
                    .size(12.0),
                );
            }
        }

        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            if theme::accent_button(ui, "Install / Repair Native Host", true).clicked() {
                #[cfg(windows)]
                {
                    let host_exe = resolve_ext_host_exe(None).unwrap_or_else(|| {
                        PathBuf::from(r"C:\Program Files\Desktop Guardian\guard-ext-host.exe")
                    });
                    let manifest_dir = std::env::var("LOCALAPPDATA")
                        .map(|l| PathBuf::from(l).join("DesktopGuardian").join("native-messaging"))
                        .unwrap_or_else(|_| default_service_data_dir().join("native-messaging"));
                    let tracking = manifest_dir.join("managed-extension-install.json");
                    match shared::ext_install::win_ext::install_native_messaging_hosts(
                        &host_exe,
                        &ext_root,
                        &manifest_dir,
                        &tracking,
                        None,
                        false,
                    ) {
                        Ok(m) => {
                            state.ext_feedback = Some((
                                format!(
                                    "Registered Native Messaging host for {} browsers. Load '{}' once in your browser's Extensions page.",
                                    m.registry_keys.len(),
                                    chromium_dir.display()
                                ),
                                theme::STATUS_GREEN,
                            ));
                            if let Some(st) = sub_status {
                                state.refresh_browser_statuses(st);
                            }
                        }
                        Err(e) => {
                            state.ext_feedback = Some((
                                format!("Install failed: {e}"),
                                theme::STATUS_RED,
                            ));
                        }
                    }
                }
            }
            if ui.button("Copy Extension Path").clicked() {
                ui.ctx().copy_text(chromium_dir.display().to_string());
                state.ext_feedback = Some((
                    "Copied Chromium extension path to clipboard.".to_string(),
                    theme::STATUS_GREEN,
                ));
            }
            if ui.button("Open Extension Folder").clicked() {
                if let Err(e) = open_folder_in_explorer(&chromium_dir) {
                    state.ext_feedback = Some((e, theme::STATUS_RED));
                }
            }
            if !shared::IS_FINAL_USER_BUILD && ui.button("Test Native Host").clicked() {
                match run_native_host_self_test() {
                    Ok(msg) => state.ext_feedback = Some((msg, theme::STATUS_GREEN)),
                    Err(e) => state.ext_feedback = Some((e, theme::STATUS_RED)),
                }
            }
        });

        if let Some((msg, col)) = &state.ext_feedback {
            ui.add_space(6.0);
            ui.label(RichText::new(msg).color(*col).size(12.0));
        }

        ui.add_space(8.0);
        for b in &state.browser_statuses {
            ui.horizontal_wrapped(|ui| {
                ui.allocate_ui_with_layout(
                    Vec2::new(135.0, 20.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.label(
                            RichText::new(b.browser.display_name())
                                .strong()
                                .color(theme::TEXT_PRIMARY),
                        );
                    },
                );
                let col = if b.status_label == "Installed & Connected" {
                    theme::STATUS_GREEN
                } else if b.status_label == "Needs One-Time Load" {
                    theme::ACCENT_LIGHT
                } else if b.status_label == "Browser Not Found" {
                    theme::TEXT_MUTED
                } else {
                    theme::STATUS_AMBER
                };
                theme::chip(ui, &b.status_label, col);
                if b.browser_installed
                    && ui
                        .small_button(format!("Open {}", b.extensions_url))
                        .clicked()
                {
                    if let Err(e) =
                        launch_browser_extensions_page(b.browser_exe.as_deref(), &b.extensions_url)
                    {
                        state.ext_feedback = Some((e, theme::STATUS_RED));
                    }
                }
            });
        }
        let _ = BrowserKind::ALL;
    });

    if state.draft.options_fingerprint() != gloss_options_before {
        // The tested sentence was glossed with the old options; go back to the sample preview.
        state.test_result = None;
    }
    if dirty {
        if state.saving {
            state.save_again = true;
        } else {
            let settings = state.begin_save();
            worker.send(WorkerCmd::UpdateSubtitleSettings { settings });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_words(n: u32) -> SubtitleSettings {
        let mut s = SubtitleSettings::default();
        s.gloss_words_per_sentence = n as _;
        s
    }

    #[test]
    fn edits_made_while_saving_are_kept_and_sent_afterwards() {
        let mut st = SubtitlesPageState::default();
        st.sync_draft(&with_words(1));

        // Dragging the slider 1 -> 2 -> 5: the first step is being saved meanwhile.
        st.draft.gloss_words_per_sentence = 2;
        let first = st.begin_save();
        st.draft.gloss_words_per_sentence = 5;
        st.save_again = true;

        let next = st.finish_save(first).expect("newer edit must be sent");
        assert_eq!(next.gloss_words_per_sentence, 5);
        assert!(st.saving);
        assert!(st.finish_save(next).is_none());
        assert!(!st.saving);
        assert_eq!(st.draft.gloss_words_per_sentence, 5);
    }

    #[test]
    fn follows_external_changes_but_never_drops_unsaved_edits() {
        let mut st = SubtitlesPageState::default();
        st.sync_draft(&with_words(1));
        st.sync_draft(&with_words(4)); // e.g. changed in the browser popup
        assert_eq!(st.draft.gloss_words_per_sentence, 4);

        st.draft.text_color = "#12".to_string(); // hex field is still being typed
        st.sync_draft(&with_words(6));
        assert_eq!(st.draft.text_color, "#12");
    }
}
