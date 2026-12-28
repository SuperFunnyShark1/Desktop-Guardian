#![cfg_attr(windows, windows_subsystem = "windows")]

mod ipc_worker;
mod theme;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Color32, CornerRadius, Event, IconData, Key, RichText, ScrollArea, Stroke, TextEdit,
    TextureHandle, TextureOptions, Vec2,
};
use ipc_worker::{AddDomainsReport, BulkImportReport, IpcWorker, WorkerCmd, WorkerEvent};
use shared::challenge::{ChallengePrompt, ProtectedAction};
use shared::domain::{generate_tld_variants, COMMON_MIRROR_TLDS};
use shared::ipc::{ServiceStatus, DEFAULT_PIPE_NAME};
use shared::list_import::DEFAULT_MAX_DOMAINS;
use shared::schema::unix_now_secs;
use shared::youtube::{YoutubeBudgetStatus, YoutubeEvalRecord};

const WINDOW_TITLE: &str = "Desktop Guardian";
const SINGLE_INSTANCE_MUTEX: &str = r"Local\DesktopGuardianGui";

const ICON_32_RGBA: &[u8] = include_bytes!("../../../assets/tray_32.rgba");
const ICON_64_RGBA: &[u8] = include_bytes!("../../../assets/icon_64.rgba");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Overview,
    AddDomain,
    BlockedSites,
    UrlPaths,
    Keywords,
    YoutubeGuard,
    SteamGuard,
    Pause,
    Uninstall,
    Challenge,
}

struct ChallengeViewState {
    prompt: ChallengePrompt,
    return_page: Page,
    started_at: Instant,
    input: String,
    error: Option<String>,
    consumed: bool,
    submitting: bool,
}

struct GuardGuiApp {
    worker: IpcWorker,
    page: Page,
    status: Option<ServiceStatus>,
    status_error: Option<(String, bool)>,
    loading_status: bool,
    last_status_refresh: Instant,
    banner: Option<(String, Color32)>,
    hero_texture: Option<TextureHandle>,
    dark_titlebar_applied: bool,

    // Add Domain view
    add_input: String,
    add_expand_variants: bool,
    add_busy: bool,
    last_add_report: Option<AddDomainsReport>,
    import_busy: bool,
    import_progress: Option<(usize, usize)>,
    last_import_report: Option<BulkImportReport>,

    // Blocked Sites view
    search_query: String,

    // Keywords view
    keyword_input: String,
    keyword_busy: bool,
    keyword_feedback: Option<(String, Color32)>,

    // URL Paths view
    url_path_input: String,
    url_path_busy: bool,
    url_path_feedback: Option<(String, Color32)>,

    // YouTube AI Guard view
    yt_check_input: String,
    yt_check_busy: bool,
    yt_last_verdict: Option<YoutubeEvalRecord>,
    yt_check_err: Option<String>,
    yt_override_input: String,
    yt_override_busy: bool,
    yt_override_feedback: Option<(String, Color32)>,

    // Steam Games Guard view
    steam_override_busy: bool,
    steam_override_feedback: Option<(String, Color32)>,

    // Pause view
    pause_minutes: u32,
    pause_custom_text: String,

    // Challenge view
    challenge: Option<ChallengeViewState>,
    challenge_loading: bool,
    challenge_err: Option<String>,
    quit_tray_mode: bool,
}

/// Pure helper checking whether a key press is a blocked copy/paste/cut shortcut.
pub fn is_blocked_challenge_key(key: Key, ctrl_or_cmd: bool, shift: bool) -> bool {
    if ctrl_or_cmd && matches!(key, Key::V | Key::C | Key::X) {
        return true;
    }
    if (shift || ctrl_or_cmd) && key == Key::Insert {
        return true;
    }
    false
}

/// Strips clipboard events (`Paste`/`Copy`/`Cut`) and blocked shortcuts from an
/// egui event queue before the challenge `TextEdit` processes input.
pub fn filter_challenge_events(events: &mut Vec<Event>) {
    events.retain(|ev| match ev {
        Event::Paste(_) | Event::Copy | Event::Cut => false,
        Event::Key {
            key, modifiers, ..
        } => {
            let ctrl = modifiers.ctrl || modifiers.command;
            !is_blocked_challenge_key(*key, ctrl, modifiers.shift)
        }
        _ => true,
    });
}

/// Computes `(progress_0_to_1, remaining_secs, submit_enabled)` for the challenge
/// reflection timer.
pub fn format_timer_state(elapsed_secs: f32, min_seconds: u64) -> (f32, u64, bool) {
    if min_seconds == 0 {
        return (1.0, 0, true);
    }
    let min_f = min_seconds as f32;
    let progress = (elapsed_secs / min_f).clamp(0.0, 1.0);
    let remaining = if elapsed_secs >= min_f {
        0
    } else {
        (min_f - elapsed_secs).ceil() as u64
    };
    (progress, remaining, elapsed_secs >= min_f)
}

impl GuardGuiApp {
    fn new(cc: &eframe::CreationContext<'_>, pipe_name: String, start_quit_tray: bool) -> Self {
        theme::apply_steam_theme(&cc.egui_ctx);

        let image = egui::ColorImage::from_rgba_unmultiplied([64, 64], ICON_64_RGBA);
        let hero_texture = Some(cc.egui_ctx.load_texture(
            "dg-hero-icon",
            image,
            TextureOptions::LINEAR,
        ));

        let worker = IpcWorker::spawn(pipe_name, cc.egui_ctx.clone());
        worker.send(WorkerCmd::FetchStatus);

        let mut app = Self {
            worker,
            page: Page::Overview,
            status: None,
            status_error: None,
            loading_status: true,
            last_status_refresh: Instant::now(),
            banner: None,
            hero_texture,
            dark_titlebar_applied: false,
            add_input: String::new(),
            add_expand_variants: false,
            add_busy: false,
            last_add_report: None,
            import_busy: false,
            import_progress: None,
            last_import_report: None,
            search_query: String::new(),
            keyword_input: String::new(),
            keyword_busy: false,
            keyword_feedback: None,
            url_path_input: String::new(),
            url_path_busy: false,
            url_path_feedback: None,
            yt_check_input: String::new(),
            yt_check_busy: false,
            yt_last_verdict: None,
            yt_check_err: None,
            yt_override_input: String::new(),
            yt_override_busy: false,
            yt_override_feedback: None,
            steam_override_busy: false,
            steam_override_feedback: None,
            pause_minutes: 15,
            pause_custom_text: "15".to_string(),
            challenge: None,
            challenge_loading: false,
            challenge_err: None,
            quit_tray_mode: start_quit_tray,
        };
        if start_quit_tray {
            app.start_challenge(ProtectedAction::QuitTray, Page::Overview);
        }
        app
    }

    fn start_challenge(&mut self, action: ProtectedAction, return_page: Page) {
        self.challenge = None;
        self.challenge_err = None;
        self.challenge_loading = true;
        self.page = Page::Challenge;
        self.worker.send(WorkerCmd::RequestChallenge { action });
        let _ = return_page;
        // Remember where to return on cancel via a lightweight tag
        self.last_return_page_hint(return_page);
    }

    fn last_return_page_hint(&mut self, _page: Page) {
        // Stored when ChallengeReady arrives via challenge_return_page helper.
    }

    fn poll_events(&mut self) {
        while let Some(ev) = self.worker.try_recv() {
            match ev {
                WorkerEvent::StatusOk(st) => {
                    self.status = Some(st);
                    self.status_error = None;
                    self.loading_status = false;
                    self.last_status_refresh = Instant::now();
                }
                WorkerEvent::StatusErr {
                    message,
                    is_pipe_missing,
                } => {
                    self.status_error = Some((message, is_pipe_missing));
                    self.loading_status = false;
                    self.last_status_refresh = Instant::now();
                }
                WorkerEvent::AddDomainsDone(report) => {
                    self.add_busy = false;
                    if !report.added.is_empty() && report.rejected.is_empty() && report.errors.is_empty() {
                        self.add_input.clear();
                    }
                    self.last_add_report = Some(report);
                }
                WorkerEvent::BulkImportProgress { sent, total } => {
                    self.import_progress = Some((sent, total));
                }
                WorkerEvent::BulkImportDone(report) => {
                    self.import_busy = false;
                    self.import_progress = None;
                    self.last_import_report = Some(report);
                }
                WorkerEvent::KeywordAdded { keyword } => {
                    self.keyword_busy = false;
                    self.keyword_input.clear();
                    self.keyword_feedback = Some((
                        format!("Added keyword '{keyword}'."),
                        theme::STATUS_GREEN,
                    ));
                }
                WorkerEvent::KeywordErr(msg) => {
                    self.keyword_busy = false;
                    self.keyword_feedback = Some((msg, theme::STATUS_RED));
                }
                WorkerEvent::UrlPathAdded { message } => {
                    self.url_path_busy = false;
                    self.url_path_input.clear();
                    self.url_path_feedback = Some((message, theme::STATUS_GREEN));
                }
                WorkerEvent::UrlPathErr(msg) => {
                    self.url_path_busy = false;
                    self.url_path_feedback = Some((msg, theme::STATUS_RED));
                }
                WorkerEvent::YoutubeCheckDone(rec) => {
                    self.yt_check_busy = false;
                    self.yt_check_err = None;
                    self.yt_last_verdict = Some(rec);
                }
                WorkerEvent::YoutubeCheckErr(msg) => {
                    self.yt_check_busy = false;
                    self.yt_check_err = Some(msg);
                }
                WorkerEvent::YoutubeOverrideDone(msg) => {
                    self.yt_override_busy = false;
                    self.yt_override_input.clear();
                    self.yt_override_feedback = Some((msg, theme::STATUS_GREEN));
                }
                WorkerEvent::YoutubeOverrideErr(msg) => {
                    self.yt_override_busy = false;
                    self.yt_override_feedback = Some((msg, theme::STATUS_RED));
                }
                WorkerEvent::SteamOverrideDone(msg) => {
                    self.steam_override_busy = false;
                    self.steam_override_feedback = Some((msg, theme::STATUS_GREEN));
                }
                WorkerEvent::SteamOverrideErr(msg) => {
                    self.steam_override_busy = false;
                    self.steam_override_feedback = Some((msg, theme::STATUS_RED));
                }
                WorkerEvent::YoutubeGuardToggled { enabled } => {
                    self.banner = Some((
                        format!(
                            "YouTube AI Guard is now {}.",
                            if enabled { "ENABLED" } else { "DISABLED" }
                        ),
                        theme::STATUS_GREEN,
                    ));
                }
                WorkerEvent::ChallengeReady(prompt) => {
                    let return_page = match &prompt.action {
                        ProtectedAction::RemoveDomain { .. } => Page::BlockedSites,
                        ProtectedAction::RemoveUrlPath { .. } => Page::UrlPaths,
                        ProtectedAction::RemoveKeyword { .. } => Page::Keywords,
                        ProtectedAction::DisableYoutubeGuard => Page::YoutubeGuard,
                        ProtectedAction::Pause { .. } => Page::Pause,
                        ProtectedAction::Uninstall => Page::Uninstall,
                        ProtectedAction::QuitTray => Page::Overview,
                    };
                    self.challenge_loading = false;
                    self.challenge_err = None;
                    self.challenge = Some(ChallengeViewState {
                        prompt,
                        return_page,
                        started_at: Instant::now(),
                        input: String::new(),
                        error: None,
                        consumed: false,
                        submitting: false,
                    });
                }
                WorkerEvent::ChallengeRequestErr(msg) => {
                    self.challenge_loading = false;
                    self.challenge_err = Some(msg);
                }
                WorkerEvent::ChallengeWait { message } => {
                    if let Some(ch) = self.challenge.as_mut() {
                        ch.submitting = false;
                        ch.error = Some(message);
                    }
                }
                WorkerEvent::ChallengeFailed { message } => {
                    if let Some(ch) = self.challenge.as_mut() {
                        ch.submitting = false;
                        ch.consumed = true;
                        ch.error = Some(message);
                    }
                }
                WorkerEvent::ActionSucceeded {
                    action,
                    message,
                    stand_down_file,
                } => {
                    let target_page = match action {
                        ProtectedAction::RemoveDomain { .. } => Page::BlockedSites,
                        ProtectedAction::RemoveUrlPath { .. } => Page::UrlPaths,
                        ProtectedAction::RemoveKeyword { .. } => Page::Keywords,
                        ProtectedAction::DisableYoutubeGuard => Page::YoutubeGuard,
                        ProtectedAction::Pause { .. } => Page::Overview,
                        ProtectedAction::Uninstall => Page::Uninstall,
                        ProtectedAction::QuitTray => {
                            #[cfg(windows)]
                            signal_tray_authorized_quit();
                            self.quit_tray_mode = false;
                            Page::Overview
                        }
                    };
                    self.challenge = None;
                    self.challenge_loading = false;
                    self.banner = Some((message, theme::STATUS_GREEN));
                    self.page = target_page;

                    if let Some(sd_file) = stand_down_file {
                        if let Err(err) = launch_elevated_uninstall() {
                            self.banner = Some((
                                format!(
                                    "Stand-down written to {sd_file}, but elevated uninstall could not start: {err}"
                                ),
                                theme::STATUS_AMBER,
                            ));
                        }
                    }
                }
                WorkerEvent::ActionFailed { message } => {
                    if let Some(ch) = self.challenge.as_mut() {
                        ch.submitting = false;
                        ch.consumed = true;
                        ch.error = Some(message);
                    } else {
                        self.banner = Some((message, theme::STATUS_RED));
                    }
                }
            }
        }
    }

    fn draw_sidebar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if let Some(tex) = &self.hero_texture {
                ui.image((tex.id(), Vec2::splat(26.0)));
            }
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.label(
                    RichText::new("Desktop Guardian")
                        .color(theme::TEXT_PRIMARY)
                        .size(13.5)
                        .strong(),
                );
                ui.label(RichText::new("v0.1.0").color(theme::TEXT_MUTED).size(10.5));
            });
        });
        ui.add_space(12.0);
        ui.separator();
        ui.add_space(6.0);

        let items = [
            (Page::Overview, "Overview"),
            (Page::AddDomain, "Add Domain"),
            (Page::BlockedSites, "Blocked Sites"),
            (Page::UrlPaths, "URL Paths"),
            (Page::Keywords, "Keywords"),
            (Page::YoutubeGuard, "YouTube AI"),
            (Page::SteamGuard, "Steam Games"),
            (Page::Pause, "Pause"),
            (Page::Uninstall, "Uninstall"),
        ];

        for (target, label) in items {
            let active = self.page == target
                || (self.page == Page::Challenge
                    && self
                        .challenge
                        .as_ref()
                        .is_some_and(|c| c.return_page == target));
            let fill = if active {
                theme::SURFACE_ELEV
            } else {
                Color32::TRANSPARENT
            };
            let text_color = if active {
                theme::ACCENT_LIGHT
            } else {
                theme::TEXT_PRIMARY
            };

            let resp = egui::Frame::new()
                .fill(fill)
                .stroke(if active {
                    Stroke::new(1.0_f32, theme::BORDER_SUBTLE)
                } else {
                    Stroke::NONE
                })
                .corner_radius(CornerRadius::same(6))
                .inner_margin(egui::Margin::symmetric(10, 7))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal(|ui| {
                        if active {
                            let (bar, _) =
                                ui.allocate_exact_size(Vec2::new(3.0, 14.0), egui::Sense::hover());
                            ui.painter()
                                .rect_filled(bar, CornerRadius::same(2), theme::ACCENT_BLUE);
                        }
                        ui.label(RichText::new(label).color(text_color).size(13.0).strong());
                    });
                })
                .response
                .interact(egui::Sense::click());

            if resp.clicked() {
                self.page = target;
                if target == Page::Overview {
                    self.loading_status = true;
                    self.worker.send(WorkerCmd::FetchStatus);
                }
            }
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
        }

        ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
            ui.add_space(4.0);
            if let Some(st) = &self.status {
                let (label, color) = if st.paused {
                    ("PAUSED", theme::STATUS_AMBER)
                } else {
                    ("ACTIVE", theme::STATUS_GREEN)
                };
                theme::status_pill(ui, label, color);
            } else if self.status_error.is_some() {
                theme::status_pill(ui, "OFFLINE", theme::STATUS_RED);
            }
            ui.add_space(4.0);
            ui.separator();
        });
    }

    fn draw_overview(&mut self, ui: &mut egui::Ui) {
        // Hero card
        theme::card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                if let Some(tex) = &self.hero_texture {
                    ui.image((tex.id(), Vec2::splat(64.0)));
                }
                ui.add_space(6.0);
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new("Desktop Guardian")
                            .size(22.0)
                            .strong()
                            .color(theme::TEXT_PRIMARY),
                    );
                    ui.add_space(2.0);
                    if let Some(st) = &self.status {
                        if st.paused {
                            theme::status_pill(ui, "PAUSED", theme::STATUS_AMBER);
                        } else {
                            theme::status_pill(ui, "ACTIVE", theme::STATUS_GREEN);
                        }
                    } else if self.status_error.is_some() {
                        theme::status_pill(ui, "SERVICE UNREACHABLE", theme::STATUS_RED);
                    } else {
                        theme::status_pill(ui, "CONNECTING...", theme::ACCENT_LIGHT);
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::accent_button(
                        ui,
                        if self.loading_status {
                            "Refreshing..."
                        } else {
                            "Refresh"
                        },
                        !self.loading_status,
                    )
                    .clicked()
                    {
                        self.loading_status = true;
                        self.last_status_refresh = Instant::now();
                        self.worker.send(WorkerCmd::FetchStatus);
                    }
                });
            });
        });

        ui.add_space(12.0);

        if let Some((err, is_pipe_missing)) = &self.status_error {
            egui::Frame::new()
                .fill(Color32::from_rgba_unmultiplied(
                    theme::STATUS_RED.r(),
                    theme::STATUS_RED.g(),
                    theme::STATUS_RED.b(),
                    28,
                ))
                .stroke(Stroke::new(1.0_f32, theme::STATUS_RED))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(egui::Margin::same(14))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new("Service Connection Error")
                            .color(theme::STATUS_RED)
                            .strong(),
                    );
                    ui.label(RichText::new(err).color(theme::TEXT_PRIMARY).size(12.5));
                    if *is_pipe_missing {
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new("Troubleshooting (os error 2 — pipe not found):")
                                .color(theme::ACCENT_LIGHT)
                                .size(12.0)
                                .strong(),
                        );
                        ui.label(
                            RichText::new(
                                "• Check status:  sc.exe query DesktopGuardianService\n• Start service: sc.exe start DesktopGuardianService\n• Or for local testing: guard-service.exe --console",
                            )
                            .color(theme::TEXT_MUTED)
                            .size(11.5)
                            .monospace(),
                        );
                    }
                });
            return;
        }

        let Some(st) = &self.status else {
            ui.label(RichText::new("Fetching service status...").color(theme::TEXT_MUTED));
            return;
        };

        let avail = ui.available_width();
        let card_w = ((avail - 16.0) / 3.0).max(140.0);

        ui.horizontal_wrapped(|ui| {
            theme::stat_card(
                ui,
                card_w,
                "Blocked Domains",
                &st.blocked_count.to_string(),
                theme::ACCENT_LIGHT,
                "hosts entries active",
            );
            theme::stat_card(
                ui,
                card_w,
                "Hosts Sync",
                if st.hosts_status.starts_with("in-sync") {
                    "In Sync"
                } else if st.hosts_status.starts_with("dry-run") {
                    "Dry-Run"
                } else {
                    "Updated"
                },
                if st.hosts_status.starts_with("in-sync") {
                    theme::STATUS_GREEN
                } else {
                    theme::STATUS_AMBER
                },
                &st.hosts_status,
            );
            theme::stat_card(
                ui,
                card_w,
                "DoH Policy",
                if st.doh_status.starts_with("in-sync") {
                    "Enforced"
                } else if st.doh_status.starts_with("paused") {
                    "Paused"
                } else if st.doh_status.starts_with("dry-run") {
                    "Dry-Run"
                } else {
                    "Active"
                },
                if st.doh_status.starts_with("errors") {
                    theme::STATUS_RED
                } else if st.doh_status.starts_with("paused") {
                    theme::STATUS_AMBER
                } else {
                    theme::STATUS_GREEN
                },
                &st.doh_status,
            );
            theme::stat_card(
                ui,
                card_w,
                "Steam Watcher",
                if st.steam_running {
                    "Running"
                } else {
                    "Idle"
                },
                if st.steam_running {
                    theme::ACCENT_LIGHT
                } else {
                    theme::TEXT_MUTED
                },
                if st.steam_running {
                    "steam.exe detected"
                } else {
                    "steam.exe not running"
                },
            );
            theme::stat_card(
                ui,
                card_w,
                "Config HMAC",
                if st.config_hmac_valid {
                    "Valid"
                } else {
                    "Invalid"
                },
                if st.config_hmac_valid {
                    theme::STATUS_GREEN
                } else {
                    theme::STATUS_RED
                },
                &st.mode,
            );
            let dns_ok = st.dns_filtering_status.contains("CleanBrowsing");
            let dns_mixed = st.dns_filtering_status.contains("Mixed");
            theme::stat_card(
                ui,
                card_w,
                "DNS Resolver",
                if dns_ok {
                    "Filtered"
                } else if dns_mixed {
                    "Mixed"
                } else {
                    "Unfiltered"
                },
                if dns_ok {
                    theme::STATUS_GREEN
                } else if dns_mixed {
                    theme::STATUS_AMBER
                } else {
                    theme::TEXT_MUTED
                },
                &st.dns_filtering_status,
            );
            if !st.process_enforcer_status.is_empty() {
                let proc_active = st.process_enforcer_status.starts_with("active");
                let proc_paused = st.process_enforcer_status.starts_with("paused");
                theme::stat_card(
                    ui,
                    card_w,
                    "Process Guard",
                    if proc_active {
                        "Active"
                    } else if proc_paused {
                        "Paused"
                    } else {
                        "Dry-Run"
                    },
                    if proc_active {
                        theme::STATUS_GREEN
                    } else if proc_paused {
                        theme::STATUS_AMBER
                    } else {
                        theme::TEXT_MUTED
                    },
                    &format!(
                        "{} killed ({}s poll)",
                        st.process_terminations, st.process_interval_secs
                    ),
                );
            }
            {
                let now_unix = unix_now_secs();
                let (used_secs, limit_reached, _) = st.steam_budget.effective_at(now_unix);
                let override_active = st
                    .steam_budget
                    .override_until
                    .is_some_and(|u| now_unix < u);
                let (st_label, st_color) = if override_active {
                    ("Override", theme::ACCENT_LIGHT)
                } else if limit_reached {
                    ("Limit Reached", theme::STATUS_RED)
                } else if st.steam_budget.playing_game.is_some() {
                    ("Playing", theme::STATUS_GREEN)
                } else {
                    ("Ready", theme::TEXT_MUTED)
                };
                let used_m = used_secs / 60;
                let limit_m = st.steam_budget.limit_secs / 60;
                let sub = if let Some(game) = &st.steam_budget.playing_game {
                    format!("{used_m}m / {limit_m}m • {game}")
                } else if limit_reached {
                    format!("{used_m}m / {limit_m}m — blocking games")
                } else {
                    format!("{used_m}m / {limit_m}m played")
                };
                theme::stat_card(ui, card_w, "Steam Games", st_label, st_color, &sub);
            }
            if !st.youtube_guard_status.is_empty() {
                let now_unix = unix_now_secs();
                let (used_secs, limit_reached, _) = st.youtube_budget.effective_at(now_unix);
                let (yt_label, yt_color) = if !st.youtube_guard_enabled {
                    ("Disabled", theme::STATUS_AMBER)
                } else if limit_reached {
                    ("Limit Reached", theme::STATUS_RED)
                } else if st.youtube_guard_ready {
                    ("Ready", theme::STATUS_GREEN)
                } else if st.youtube_guard_status.starts_with("error:") {
                    ("Error", theme::STATUS_RED)
                } else {
                    ("Loading", theme::ACCENT_LIGHT)
                };
                let used_m = used_secs / 60;
                let limit_m = st.youtube_budget.limit_secs / 60;
                let sub = if limit_reached {
                    format!("{used_m}m / {limit_m}m — blocking active")
                } else {
                    format!(
                        "{used_m}m / {limit_m}m watched ({} checked)",
                        st.youtube_guard_checked
                    )
                };
                theme::stat_card(ui, card_w, "YouTube AI", yt_label, yt_color, &sub);
            }
        });

        ui.add_space(10.0);
        theme::subtle_card_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(
                RichText::new("Hosts target:")
                    .color(theme::TEXT_MUTED)
                    .size(11.5),
            );
            ui.label(
                RichText::new(&st.hosts_target)
                    .color(theme::TEXT_PRIMARY)
                    .size(12.0)
                    .monospace(),
            );
            if !st.safesearch_status.is_empty() {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!("SafeSearch: {}", st.safesearch_status))
                        .color(theme::TEXT_MUTED)
                        .size(11.5),
                );
            }
            if !st.url_policy_status.is_empty() {
                ui.add_space(2.0);
                ui.label(
                    RichText::new(format!("URL paths: {}", st.url_policy_status))
                        .color(theme::TEXT_MUTED)
                        .size(11.5),
                );
            }
            if !st.steam_cef_status.is_empty() {
                ui.add_space(2.0);
                ui.label(
                    RichText::new(format!("Steam CEF: {}", st.steam_cef_status))
                        .color(if st.steam_cef_reachable {
                            theme::STATUS_GREEN
                        } else {
                            theme::TEXT_MUTED
                        })
                        .size(11.5),
                );
            }
            if let Some(last_killed) = &st.last_terminated_process {
                ui.add_space(2.0);
                ui.label(
                    RichText::new(format!("Last blocked process: {last_killed}"))
                        .color(theme::STATUS_AMBER)
                        .size(11.5),
                );
            }
            if !st.blocked_keywords.is_empty() {
                ui.add_space(2.0);
                ui.label(
                    RichText::new(format!(
                        "Keyword watcher: {} active keyword(s) (via guard-tray.exe, no keyboard hook)",
                        st.blocked_keywords.len()
                    ))
                    .color(theme::TEXT_MUTED)
                    .size(11.5),
                );
            }
            if let Some(until) = st.paused_until {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!("Paused until unix epoch {until}"))
                        .color(theme::STATUS_AMBER)
                        .size(12.0),
                );
            }
        });
    }

    fn draw_add_domain(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Add Domain(s)").size(20.0).strong());
        ui.label(
            RichText::new(
                "Enter one or more domains (comma- or newline-separated). No challenge required. Wildcards like *.example.com are rejected.",
            )
            .color(theme::TEXT_MUTED)
            .size(12.5),
        );
        ui.add_space(10.0);

        theme::card_frame().show(ui, |ui| {
            ui.add(
                TextEdit::multiline(&mut self.add_input)
                    .hint_text("example.com\nhttps://www.another-site.org/path")
                    .desired_rows(7)
                    .desired_width(f32::INFINITY)
                    .font(egui::TextStyle::Monospace),
            );
            ui.add_space(6.0);
            ui.checkbox(
                &mut self.add_expand_variants,
                format!(
                    "Expand common TLD variants ({} mirrors per name, e.g. erome -> erome.com, erome.de, ...)",
                    COMMON_MIRROR_TLDS.len()
                ),
            );
            let mut preview_variants: Vec<String> = Vec::new();
            let mut preview_errors: Vec<(String, String)> = Vec::new();
            if self.add_expand_variants && !self.add_input.trim().is_empty() {
                for entry in ipc_worker::parse_domain_entries(&self.add_input) {
                    match generate_tld_variants(&entry) {
                        Ok(vs) => {
                            for v in vs {
                                if !preview_variants.contains(&v) {
                                    preview_variants.push(v);
                                }
                            }
                        }
                        Err(e) => preview_errors.push((entry, e.to_string())),
                    }
                }
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!("Preview ({} domains):", preview_variants.len()))
                        .color(theme::TEXT_MUTED)
                        .size(11.5),
                );
                ui.horizontal_wrapped(|ui| {
                    for v in preview_variants.iter().take(28) {
                        theme::chip(ui, v, theme::ACCENT_LIGHT);
                    }
                    if preview_variants.len() > 28 {
                        theme::chip(
                            ui,
                            &format!("+{} more", preview_variants.len() - 28),
                            theme::TEXT_MUTED,
                        );
                    }
                    for (raw, err) in &preview_errors {
                        theme::chip(ui, &format!("{raw}: {err}"), theme::STATUS_AMBER);
                    }
                });
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let can_submit = !self.add_busy && !self.import_busy && !self.add_input.trim().is_empty();
                if theme::accent_button(
                    ui,
                    if self.add_busy {
                        "Blocking..."
                    } else if self.add_expand_variants {
                        "Block Variants"
                    } else {
                        "Block Domains"
                    },
                    can_submit,
                )
                .clicked()
                {
                    let existing = self
                        .status
                        .as_ref()
                        .map(|s| s.blocked_domains.clone())
                        .unwrap_or_default();
                    let raw_payload = if self.add_expand_variants {
                        let mut parts = preview_variants.clone();
                        for (raw, _) in &preview_errors {
                            parts.push(raw.clone());
                        }
                        parts.join("\n")
                    } else {
                        self.add_input.clone()
                    };
                    self.add_busy = true;
                    self.worker.send(WorkerCmd::AddDomains {
                        raw: raw_payload,
                        existing,
                    });
                }

                if ui
                    .add_enabled(
                        !self.import_busy && !self.add_busy,
                        egui::Button::new(if self.import_busy {
                            "Importing..."
                        } else {
                            "Import List..."
                        })
                        .min_size(Vec2::new(120.0, 32.0)),
                    )
                    .clicked()
                {
                    #[cfg(windows)]
                    if let Some(path) = open_list_file_dialog() {
                        let existing = self
                            .status
                            .as_ref()
                            .map(|s| s.blocked_domains.clone())
                            .unwrap_or_default();
                        self.import_busy = true;
                        self.import_progress = None;
                        self.last_import_report = None;
                        self.worker.send(WorkerCmd::ImportListFile {
                            path,
                            existing,
                            max_domains: DEFAULT_MAX_DOMAINS,
                        });
                    }
                }

                if ui
                    .add_enabled(
                        !self.import_busy && !self.add_busy,
                        egui::Button::new("Add Tor Domains").min_size(Vec2::new(130.0, 32.0)),
                    )
                    .clicked()
                {
                    self.import_busy = true;
                    self.import_progress = None;
                    self.last_import_report = None;
                    self.worker.send(WorkerCmd::AddPreset {
                        name: "tor".to_string(),
                    });
                }
            });
            if let Some((sent, total)) = self.import_progress {
                ui.add_space(6.0);
                let frac = if total == 0 {
                    1.0_f32
                } else {
                    (sent as f32 / total as f32).clamp(0.0, 1.0)
                };
                ui.add(
                    egui::ProgressBar::new(frac)
                        .fill(theme::ACCENT_BLUE)
                        .text(format!("Importing {sent} / {total} domains...")),
                );
            }
        });

        if let Some(imp) = &self.last_import_report {
            ui.add_space(10.0);
            theme::subtle_card_frame().show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(
                    RichText::new(format!(
                        "Bulk Import Summary (total blocked: {})",
                        imp.total_blocked
                    ))
                    .strong(),
                );
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    theme::chip(ui, &format!("Added: {}", imp.added), theme::STATUS_GREEN);
                    theme::chip(
                        ui,
                        &format!("Duplicates: {}", imp.duplicates),
                        theme::ACCENT_LIGHT,
                    );
                    if imp.invalid > 0 {
                        theme::chip(ui, &format!("Invalid: {}", imp.invalid), theme::STATUS_AMBER);
                    }
                    if imp.capped > 0 {
                        theme::chip(ui, &format!("Capped: {}", imp.capped), theme::STATUS_RED);
                    }
                });
                if let Some(err) = &imp.error {
                    ui.add_space(4.0);
                    theme::chip(ui, &format!("Error: {err}"), theme::STATUS_RED);
                }
                if let Some(warn) = &imp.warning {
                    ui.add_space(4.0);
                    ui.label(RichText::new(warn).color(theme::STATUS_AMBER).size(11.5));
                }
            });
        }

        if let Some(rep) = &self.last_add_report {
            ui.add_space(10.0);
            theme::subtle_card_frame().show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(
                    RichText::new(format!(
                        "Results (total blocked: {})",
                        rep.total_blocked
                    ))
                    .strong(),
                );
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    for d in &rep.added {
                        theme::chip(ui, &format!("Added: {d}"), theme::STATUS_GREEN);
                    }
                    for d in &rep.already_blocked {
                        theme::chip(ui, &format!("Already blocked: {d}"), theme::ACCENT_LIGHT);
                    }
                    for (raw, reason) in &rep.rejected {
                        theme::chip(
                            ui,
                            &format!("Rejected '{raw}': {reason}"),
                            theme::STATUS_AMBER,
                        );
                    }
                    for err in &rep.errors {
                        theme::chip(ui, &format!("Error: {err}"), theme::STATUS_RED);
                    }
                });
            });
        }
    }

    fn draw_blocked_sites(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Blocked Sites").size(20.0).strong());
        ui.label(
            RichText::new("Removing a domain requires completing the anti-copy-paste challenge.")
                .color(theme::TEXT_MUTED)
                .size(12.5),
        );
        ui.add_space(8.0);

        ui.horizontal(|ui| {
            ui.add(
                TextEdit::singleline(&mut self.search_query)
                    .hint_text("Search blocked domains...")
                    .desired_width(ui.available_width() - 130.0),
            );
            if theme::accent_button(ui, "Refresh", !self.loading_status).clicked() {
                self.loading_status = true;
                self.worker.send(WorkerCmd::FetchStatus);
            }
        });
        ui.add_space(8.0);

        let domains = self
            .status
            .as_ref()
            .map(|s| s.blocked_domains.clone())
            .unwrap_or_default();
        let needle = self.search_query.trim().to_ascii_lowercase();
        let filtered: Vec<String> = domains
            .into_iter()
            .filter(|d| needle.is_empty() || d.to_ascii_lowercase().contains(&needle))
            .collect();

        if filtered.is_empty() {
            theme::card_frame().show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(
                    RichText::new(if needle.is_empty() {
                        "No custom domains blocked yet. Add some from the Add Domain tab."
                    } else {
                        "No blocked domains match your search."
                    })
                    .color(theme::TEXT_MUTED),
                );
            });
            return;
        }

        let mut remove_target: Option<String> = None;
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for domain in &filtered {
                    theme::card_frame().inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(domain)
                                    .color(theme::TEXT_PRIMARY)
                                    .size(13.0)
                                    .monospace(),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if theme::danger_button(ui, "Remove").clicked() {
                                        remove_target = Some(domain.clone());
                                    }
                                },
                            );
                        });
                    });
                    ui.add_space(4.0);
                }
            });

        if let Some(domain) = remove_target {
            self.start_challenge(ProtectedAction::RemoveDomain { domain }, Page::BlockedSites);
        }
    }

    fn draw_url_paths(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Blocked URL Paths").size(20.0).strong());
        ui.label(
            RichText::new(
                "Blocks specific host/path URLs via browser URLBlocklist / Firefox WebsiteFilter policies (keeping the rest of the host reachable, e.g. store.steampowered.com/app/...). Steam foreground pages navigate back safely without killing Steam. Adding is immediate; removing requires the challenge.",
            )
            .color(theme::TEXT_MUTED)
            .size(12.0),
        );
        ui.add_space(10.0);

        theme::card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add(
                    TextEdit::singleline(&mut self.url_path_input)
                        .hint_text("e.g., store.steampowered.com/adultonly")
                        .desired_width((ui.available_width() - 280.0).max(150.0)),
                );
                let can_add = !self.url_path_busy && !self.url_path_input.trim().is_empty();
                if theme::accent_button(
                    ui,
                    if self.url_path_busy {
                        "Adding..."
                    } else {
                        "Add Path"
                    },
                    can_add,
                )
                .clicked()
                {
                    self.url_path_busy = true;
                    self.worker.send(WorkerCmd::AddUrlPath {
                        url_path: self.url_path_input.clone(),
                    });
                }
                if ui
                    .add_enabled(
                        !self.url_path_busy,
                        egui::Button::new("Add Steam Preset").min_size(Vec2::new(130.0, 32.0)),
                    )
                    .clicked()
                {
                    self.url_path_busy = true;
                    self.worker.send(WorkerCmd::AddSteamUrlPreset);
                }
            });
            if let Some((msg, color)) = &self.url_path_feedback {
                ui.add_space(6.0);
                theme::chip(ui, msg, *color);
            }
            if let Some(st) = &self.status {
                if !st.url_policy_status.is_empty() {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!("Policy sync: {}", st.url_policy_status))
                            .color(theme::TEXT_MUTED)
                            .size(11.5),
                    );
                }
                if !st.steam_cef_status.is_empty() {
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new(format!("Steam CEF: {}", st.steam_cef_status))
                            .color(if st.steam_cef_reachable {
                                theme::STATUS_GREEN
                            } else {
                                theme::TEXT_MUTED
                            })
                            .size(11.5),
                    );
                }
            }
        });

        ui.add_space(10.0);

        let paths = self
            .status
            .as_ref()
            .map(|s| s.blocked_url_paths.clone())
            .unwrap_or_default();

        if paths.is_empty() {
            theme::card_frame().show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(
                    RichText::new("No URL-path blocks configured. Click 'Add Steam Preset' to block Adult Only & Store Preferences.")
                        .color(theme::TEXT_MUTED),
                );
            });
            return;
        }

        let mut remove_target: Option<String> = None;
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for path in &paths {
                    theme::card_frame()
                        .inner_margin(egui::Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(path)
                                        .color(theme::TEXT_PRIMARY)
                                        .size(13.0)
                                        .monospace(),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if theme::danger_button(ui, "Remove").clicked() {
                                            remove_target = Some(path.clone());
                                        }
                                    },
                                );
                            });
                        });
                    ui.add_space(4.0);
                }
            });

        if let Some(url_path) = remove_target {
            self.start_challenge(ProtectedAction::RemoveUrlPath { url_path }, Page::UrlPaths);
        }
    }

    fn draw_keywords(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Browser Keywords").size(20.0).strong());
        ui.label(
            RichText::new(
                "guard-tray.exe polls the active browser address bar every ~500 ms via UI Automation (no global keyboard hook) and closes the window on word-boundary keyword matches. Adding is immediate; removing requires the challenge.",
            )
            .color(theme::TEXT_MUTED)
            .size(12.0),
        );
        ui.add_space(10.0);

        theme::card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add(
                    TextEdit::singleline(&mut self.keyword_input)
                        .hint_text("Enter keyword or phrase (e.g., decoyword)...")
                        .desired_width((ui.available_width() - 140.0).max(160.0)),
                );
                let can_add = !self.keyword_busy && !self.keyword_input.trim().is_empty();
                if theme::accent_button(
                    ui,
                    if self.keyword_busy {
                        "Adding..."
                    } else {
                        "Add Keyword"
                    },
                    can_add,
                )
                .clicked()
                {
                    self.keyword_busy = true;
                    self.worker.send(WorkerCmd::AddKeyword {
                        keyword: self.keyword_input.clone(),
                    });
                }
            });
            if let Some((msg, color)) = &self.keyword_feedback {
                ui.add_space(6.0);
                theme::chip(ui, msg, *color);
            }
        });

        ui.add_space(10.0);

        let keywords = self
            .status
            .as_ref()
            .map(|s| s.blocked_keywords.clone())
            .unwrap_or_default();

        if keywords.is_empty() {
            theme::subtle_card_frame().show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(
                    RichText::new(
                        "No keywords configured yet. Try adding a harmless decoy word first to test browser closing.",
                    )
                    .color(theme::TEXT_MUTED),
                );
            });
            return;
        }

        let mut remove_target: Option<String> = None;
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for kw in &keywords {
                    theme::card_frame()
                        .inner_margin(egui::Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(kw)
                                        .color(theme::TEXT_PRIMARY)
                                        .size(13.0)
                                        .monospace(),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if theme::danger_button(ui, "Remove").clicked() {
                                            remove_target = Some(kw.clone());
                                        }
                                    },
                                );
                            });
                        });
                    ui.add_space(4.0);
                }
            });

        if let Some(keyword) = remove_target {
            self.start_challenge(ProtectedAction::RemoveKeyword { keyword }, Page::Keywords);
        }
    }

    fn draw_youtube_guard(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("YouTube AI Productivity Guard").size(20.0).strong());
        ui.label(
            RichText::new(
                "Uses the local CatGuard ONNX models (MobileNetV3-Small + all-MiniLM-L6-v2) + rules.toml to classify YouTube videos. Unproductive watch time accumulates toward a 40-minute limit (resetting every 6 hours); once reached, unproductive videos navigate back (then close the tab if still open). Disabling requires the challenge.",
            )
            .color(theme::TEXT_MUTED)
            .size(12.0),
        );
        ui.add_space(10.0);

        let now_unix = unix_now_secs();
        let (enabled, ready, status_text, checked, blocked, allowed, errors, recent, budget) = self
            .status
            .as_ref()
            .map(|s| {
                (
                    s.youtube_guard_enabled,
                    s.youtube_guard_ready,
                    s.youtube_guard_status.clone(),
                    s.youtube_guard_checked,
                    s.youtube_guard_blocked,
                    s.youtube_guard_allowed,
                    s.youtube_guard_errors,
                    s.youtube_recent_evals.clone(),
                    s.youtube_budget.clone(),
                )
            })
            .unwrap_or((
                false,
                false,
                "service offline".to_string(),
                0,
                0,
                0,
                0,
                Vec::new(),
                YoutubeBudgetStatus::default(),
            ));

        let (used_secs, limit_reached, remaining_window) = budget.effective_at(now_unix);

        theme::card_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                let (pill_label, pill_color) = if !enabled {
                    ("DISABLED", theme::STATUS_AMBER)
                } else if limit_reached {
                    ("BLOCKING", theme::STATUS_RED)
                } else if ready {
                    ("READY", theme::STATUS_GREEN)
                } else if status_text.starts_with("error:") {
                    ("ERROR", theme::STATUS_RED)
                } else {
                    ("LOADING", theme::ACCENT_LIGHT)
                };
                theme::status_pill(ui, pill_label, pill_color);
                ui.add_space(6.0);
                ui.label(RichText::new(&status_text).color(theme::TEXT_MUTED).size(12.0));

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if enabled {
                        if theme::danger_button(ui, "Disable AI Guard").clicked() {
                            self.start_challenge(
                                ProtectedAction::DisableYoutubeGuard,
                                Page::YoutubeGuard,
                            );
                        }
                    } else if theme::accent_button(ui, "Enable AI Guard", true).clicked() {
                        self.worker.send(WorkerCmd::EnableYoutubeGuard);
                    }
                    if ui
                        .add_enabled(
                            !self.loading_status,
                            egui::Button::new("Refresh").min_size(Vec2::new(72.0, 28.0)),
                        )
                        .clicked()
                    {
                        self.loading_status = true;
                        self.last_status_refresh = Instant::now();
                        self.worker.send(WorkerCmd::FetchStatus);
                    }
                });
            });
            ui.add_space(8.0);
            let frac = if budget.limit_secs == 0 {
                0.0_f32
            } else {
                (used_secs as f32 / budget.limit_secs as f32).clamp(0.0, 1.0)
            };
            let bar_color = if limit_reached {
                theme::STATUS_RED
            } else if frac >= 0.8 {
                theme::STATUS_AMBER
            } else {
                theme::ACCENT_BLUE
            };
            let bar_text = if limit_reached {
                format!(
                    "{} / {} unproductive — LIMIT REACHED (blocking active)",
                    YoutubeBudgetStatus::format_duration_mm_ss(used_secs),
                    YoutubeBudgetStatus::format_duration_mm_ss(budget.limit_secs)
                )
            } else {
                format!(
                    "{} / {} unproductive watched",
                    YoutubeBudgetStatus::format_duration_mm_ss(used_secs),
                    YoutubeBudgetStatus::format_duration_mm_ss(budget.limit_secs)
                )
            };
            ui.add(
                egui::ProgressBar::new(frac)
                    .fill(bar_color)
                    .text(bar_text),
            );
            ui.add_space(4.0);
            let reset_text = match remaining_window {
                Some(rem) => format!(
                    "Resets in {} (6-hour window)",
                    YoutubeBudgetStatus::format_duration_hh_mm(rem)
                ),
                None => "6-hour window starts on first unproductive video.".to_string(),
            };
            ui.label(RichText::new(reset_text).color(theme::TEXT_MUTED).size(11.5));
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                theme::chip(ui, &format!("Checked: {checked}"), theme::ACCENT_LIGHT);
                theme::chip(ui, &format!("Unproductive: {blocked}"), theme::STATUS_RED);
                theme::chip(ui, &format!("Allowed: {allowed}"), theme::STATUS_GREEN);
                if errors > 0 {
                    theme::chip(ui, &format!("Errors: {errors}"), theme::STATUS_AMBER);
                }
            });
        });

        ui.add_space(10.0);
        theme::card_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new("1-Video Override (Once Every 4 Days)").strong());
            ui.label(
                RichText::new(
                    "When your 40-minute YouTube budget is maxed out, allow one specific video for the rest of the current 6-hour window. Usable once every 4 days.",
                )
                .color(theme::TEXT_MUTED)
                .size(11.5),
            );
            ui.add_space(6.0);
            if let Some(ov_id) = &budget.override_video_id {
                if budget.is_video_overridden_at(ov_id, now_unix) {
                    theme::chip(
                        ui,
                        &format!("Active override: {ov_id}"),
                        theme::STATUS_GREEN,
                    );
                    ui.add_space(4.0);
                }
            }
            if !budget.override_available {
                if let Some(avail) = budget.override_available_at {
                    let rem = avail.saturating_sub(now_unix);
                    theme::chip(
                        ui,
                        &format!(
                            "Cooldown: {} remaining",
                            YoutubeBudgetStatus::format_duration_days_hh_mm(rem)
                        ),
                        theme::STATUS_AMBER,
                    );
                    ui.add_space(4.0);
                }
            }
            let last_unprod_id = recent.iter().find(|r| r.block).map(|r| r.video_id.clone());
            ui.horizontal(|ui| {
                ui.add(
                    TextEdit::singleline(&mut self.yt_override_input)
                        .hint_text("YouTube URL or 11-char video ID to allow...")
                        .desired_width((ui.available_width() - 270.0).max(160.0)),
                );
                if ui
                    .add_enabled(
                        last_unprod_id.is_some(),
                        egui::Button::new("Use Last Blocked").min_size(Vec2::new(115.0, 28.0)),
                    )
                    .clicked()
                {
                    if let Some(id) = last_unprod_id {
                        self.yt_override_input = id;
                    }
                }
                let can_override = !self.yt_override_busy
                    && limit_reached
                    && budget.override_available
                    && !self.yt_override_input.trim().is_empty();
                if theme::accent_button(
                    ui,
                    if self.yt_override_busy {
                        "Activating..."
                    } else {
                        "Override 1 Video"
                    },
                    can_override,
                )
                .clicked()
                {
                    self.yt_override_busy = true;
                    self.yt_override_feedback = None;
                    self.worker.send(WorkerCmd::ActivateYoutubeOverride {
                        raw: self.yt_override_input.clone(),
                    });
                }
            });
            if !limit_reached && budget.override_available {
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Available once your 40-minute limit is reached.")
                        .color(theme::TEXT_MUTED)
                        .size(11.0),
                );
            }
            if let Some((msg, col)) = &self.yt_override_feedback {
                ui.add_space(6.0);
                theme::chip(ui, msg, *col);
            }
        });

        ui.add_space(10.0);
        theme::card_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new("Manual Video Check").strong());
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.add(
                    TextEdit::singleline(&mut self.yt_check_input)
                        .hint_text("Paste YouTube URL or 11-char video ID...")
                        .desired_width((ui.available_width() - 140.0).max(180.0)),
                );
                let can_check = !self.yt_check_busy && !self.yt_check_input.trim().is_empty();
                if theme::accent_button(
                    ui,
                    if self.yt_check_busy {
                        "Checking..."
                    } else {
                        "Check Video"
                    },
                    can_check,
                )
                .clicked()
                {
                    self.yt_check_busy = true;
                    self.yt_check_err = None;
                    self.worker.send(WorkerCmd::CheckYoutubeVideo {
                        raw: self.yt_check_input.clone(),
                    });
                }
            });

            if let Some(err) = &self.yt_check_err {
                ui.add_space(6.0);
                theme::chip(ui, err, theme::STATUS_RED);
            }

            if let Some(rec) = &self.yt_last_verdict {
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    let (lbl, col) = if rec.block {
                        ("UNPRODUCTIVE", theme::STATUS_RED)
                    } else {
                        ("ALLOW", theme::STATUS_GREEN)
                    };
                    theme::status_pill(ui, lbl, col);
                    if let Some(p) = rec.prob_percent() {
                        theme::chip(ui, &format!("{p:.1}% unproductive"), col);
                    }
                    theme::chip(ui, &rec.reason, theme::TEXT_MUTED);
                    if rec.cached {
                        theme::chip(ui, "cached", theme::ACCENT_LIGHT);
                    }
                });
                if let Some(title) = &rec.title {
                    ui.add_space(4.0);
                    ui.label(RichText::new(title).color(theme::TEXT_PRIMARY).strong());
                }
                if let Some(ch) = &rec.channel_name {
                    ui.label(RichText::new(ch).color(theme::TEXT_MUTED).size(12.0));
                }
                if let Some(msg) = &rec.error_message {
                    ui.label(RichText::new(msg).color(theme::STATUS_AMBER).size(11.5));
                }
            }
        });

        ui.add_space(10.0);
        ui.label(RichText::new("Recent Evaluations").strong());
        ui.add_space(4.0);
        if recent.is_empty() {
            theme::subtle_card_frame().show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(
                    RichText::new("No YouTube videos evaluated yet in this session.")
                        .color(theme::TEXT_MUTED),
                );
            });
            return;
        }

        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for rec in &recent {
                    theme::card_frame()
                        .inner_margin(egui::Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let (lbl, col) = if rec.block {
                                    ("UNPRODUCTIVE", theme::STATUS_RED)
                                } else {
                                    ("ALLOW", theme::STATUS_GREEN)
                                };
                                theme::status_pill(ui, lbl, col);
                                ui.vertical(|ui| {
                                    let headline = rec
                                        .title
                                        .as_deref()
                                        .unwrap_or(rec.video_id.as_str());
                                    ui.label(
                                        RichText::new(headline)
                                            .color(theme::TEXT_PRIMARY)
                                            .size(12.5)
                                            .strong(),
                                    );
                                    let ch = rec.channel_name.as_deref().unwrap_or("");
                                    let prob = rec
                                        .prob_percent()
                                        .map(|p| format!("{p:.1}%"))
                                        .unwrap_or_else(|| "n/a".to_string());
                                    let sub = if ch.is_empty() {
                                        format!("{}  •  p={prob}  •  {}", rec.video_id, rec.reason)
                                    } else {
                                        format!("{ch}  •  {}  •  p={prob}  •  {}", rec.video_id, rec.reason)
                                    };
                                    ui.label(RichText::new(sub).color(theme::TEXT_MUTED).size(11.0));
                                });
                            });
                        });
                    ui.add_space(4.0);
                }
            });
    }

    fn draw_steam_guard(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Steam Games Timer").size(20.0).strong());
        ui.label(
            RichText::new(
                "Tracks active Steam gameplay only (never counts while Steam is just open/idle). After 40 minutes inside a 6-hour window, active Steam game processes are closed without killing Steam itself.",
            )
            .color(theme::TEXT_MUTED)
            .size(12.0),
        );
        ui.add_space(10.0);

        let now_unix = unix_now_secs();
        let budget = self
            .status
            .as_ref()
            .map(|s| s.steam_budget.clone())
            .unwrap_or_default();
        let (used_secs, limit_reached, remaining_window) = budget.effective_at(now_unix);
        let weekend_pass_rem = budget
            .override_until
            .filter(|&u| now_unix < u)
            .map(|u| u.saturating_sub(now_unix));

        theme::card_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                let (pill_label, pill_color) = if weekend_pass_rem.is_some() {
                    ("WEEKEND OVERRIDE", theme::ACCENT_LIGHT)
                } else if limit_reached {
                    ("LIMIT REACHED", theme::STATUS_RED)
                } else if budget.playing_game.is_some() {
                    ("PLAYING", theme::STATUS_GREEN)
                } else {
                    ("IDLE", theme::TEXT_MUTED)
                };
                theme::status_pill(ui, pill_label, pill_color);
                ui.add_space(6.0);
                let game_text = match &budget.playing_game {
                    Some(g) => format!("Active game: {g}"),
                    None => "No Steam game running".to_string(),
                };
                ui.label(RichText::new(game_text).color(theme::TEXT_MUTED).size(12.0));

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add_enabled(
                            !self.loading_status,
                            egui::Button::new("Refresh").min_size(Vec2::new(72.0, 28.0)),
                        )
                        .clicked()
                    {
                        self.loading_status = true;
                        self.last_status_refresh = Instant::now();
                        self.worker.send(WorkerCmd::FetchStatus);
                    }
                });
            });

            ui.add_space(8.0);
            let frac = if budget.limit_secs == 0 {
                0.0_f32
            } else {
                (used_secs as f32 / budget.limit_secs as f32).clamp(0.0, 1.0)
            };
            let bar_color = if weekend_pass_rem.is_some() {
                theme::ACCENT_LIGHT
            } else if limit_reached {
                theme::STATUS_RED
            } else if frac >= 0.8 {
                theme::STATUS_AMBER
            } else {
                theme::ACCENT_BLUE
            };
            let bar_text = if let Some(rem) = weekend_pass_rem {
                format!(
                    "Weekend override active — allowed until 11:00 PM ({} remaining)",
                    YoutubeBudgetStatus::format_duration_hh_mm(rem)
                )
            } else if limit_reached {
                format!(
                    "{} / {} played — LIMIT REACHED (closing games)",
                    YoutubeBudgetStatus::format_duration_mm_ss(used_secs),
                    YoutubeBudgetStatus::format_duration_mm_ss(budget.limit_secs)
                )
            } else {
                format!(
                    "{} / {} played",
                    YoutubeBudgetStatus::format_duration_mm_ss(used_secs),
                    YoutubeBudgetStatus::format_duration_mm_ss(budget.limit_secs)
                )
            };
            ui.add(
                egui::ProgressBar::new(frac)
                    .fill(bar_color)
                    .text(bar_text),
            );
            ui.add_space(4.0);
            let reset_text = match remaining_window {
                Some(rem) => format!(
                    "Resets in {} (6-hour window)",
                    YoutubeBudgetStatus::format_duration_hh_mm(rem)
                ),
                None => "6-hour window starts when you launch a Steam game.".to_string(),
            };
            ui.label(RichText::new(reset_text).color(theme::TEXT_MUTED).size(11.5));
        });

        ui.add_space(10.0);
        theme::card_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new("Weekly Steam Override (Once Every 7 Days)").strong());
            ui.label(
                RichText::new(
                    "When your Steam timer hits its limit, activate once per week to add +1 hour. If activated on Friday or Saturday after 7:00 PM (checked via internet time, local fallback), you can play until 11:00 PM.",
                )
                .color(theme::TEXT_MUTED)
                .size(11.5),
            );
            ui.add_space(8.0);
            if !budget.override_available {
                if let Some(avail) = budget.override_available_at {
                    let rem = avail.saturating_sub(now_unix);
                    theme::chip(
                        ui,
                        &format!(
                            "Cooldown: {} remaining",
                            YoutubeBudgetStatus::format_duration_days_hh_mm(rem)
                        ),
                        theme::STATUS_AMBER,
                    );
                    ui.add_space(6.0);
                }
            }
            let can_override =
                !self.steam_override_busy && limit_reached && budget.override_available;
            if theme::accent_button(
                ui,
                if self.steam_override_busy {
                    "Checking time & activating..."
                } else {
                    "Activate Weekly Override"
                },
                can_override,
            )
            .clicked()
            {
                self.steam_override_busy = true;
                self.steam_override_feedback = None;
                self.worker.send(WorkerCmd::ActivateSteamOverride);
            }
            if !limit_reached && budget.override_available {
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Available once your current Steam limit is reached.")
                        .color(theme::TEXT_MUTED)
                        .size(11.0),
                );
            }
            if let Some((msg, col)) = &self.steam_override_feedback {
                ui.add_space(6.0);
                theme::chip(ui, msg, *col);
            }
        });
    }

    fn draw_pause(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Pause Protection").size(20.0).strong());
        ui.label(
            RichText::new(
                "Temporarily suspends blocking and writes an HMAC-signed pause stand-down state. Protection resumes automatically when the timer expires.",
            )
            .color(theme::TEXT_MUTED)
            .size(12.5),
        );
        ui.add_space(10.0);

        theme::card_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new("Quick Duration").color(theme::TEXT_MUTED).size(12.0));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                for (mins, label) in [(5, "5m"), (15, "15m"), (30, "30m"), (60, "60m")] {
                    let selected = self.pause_minutes == mins;
                    let btn = egui::Button::new(
                        RichText::new(label)
                            .color(if selected {
                                Color32::WHITE
                            } else {
                                theme::TEXT_PRIMARY
                            })
                            .strong(),
                    )
                    .fill(if selected {
                        theme::ACCENT_BLUE
                    } else {
                        theme::BG_CHARCOAL
                    })
                    .stroke(Stroke::new(
                        1.0_f32,
                        if selected {
                            theme::ACCENT_LIGHT
                        } else {
                            theme::BORDER_SUBTLE
                        },
                    ))
                    .min_size(Vec2::new(64.0, 30.0));
                    if ui.add(btn).clicked() {
                        self.pause_minutes = mins;
                        self.pause_custom_text = mins.to_string();
                    }
                }
            });

            ui.add_space(12.0);
            ui.label(
                RichText::new("Custom Minutes (1–1440)")
                    .color(theme::TEXT_MUTED)
                    .size(12.0),
            );
            ui.add_space(4.0);
            if ui
                .add(
                    TextEdit::singleline(&mut self.pause_custom_text)
                        .desired_width(120.0),
                )
                .changed()
            {
                if let Ok(m) = self.pause_custom_text.trim().parse::<u32>() {
                    if (1..=1440).contains(&m) {
                        self.pause_minutes = m;
                    }
                }
            }

            let parsed_valid = self
                .pause_custom_text
                .trim()
                .parse::<u32>()
                .ok()
                .filter(|&m| (1..=1440).contains(&m));

            if parsed_valid.is_none() {
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Enter a whole number between 1 and 1440.")
                        .color(theme::STATUS_AMBER)
                        .size(11.5),
                );
            }

            ui.add_space(14.0);
            if theme::accent_button(
                ui,
                "Start Pause Challenge",
                parsed_valid.is_some(),
            )
            .clicked()
            {
                if let Some(minutes) = parsed_valid {
                    self.start_challenge(ProtectedAction::Pause { minutes }, Page::Pause);
                }
            }
        });
    }

    fn draw_uninstall(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Uninstall Desktop Guardian").size(20.0).strong());
        ui.add_space(10.0);

        egui::Frame::new()
            .fill(Color32::from_rgba_unmultiplied(
                theme::STATUS_AMBER.r(),
                theme::STATUS_AMBER.g(),
                theme::STATUS_AMBER.b(),
                24,
            ))
            .stroke(Stroke::new(1.0_f32, theme::STATUS_AMBER))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(egui::Margin::same(16))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(
                    RichText::new("Before you uninstall")
                        .color(theme::STATUS_AMBER)
                        .size(15.0)
                        .strong(),
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new(
                        "• Completing the challenge writes an HMAC-signed stand-down.json authorizing service removal (valid 15 minutes).\n• DesktopGuardianWatchdog and DesktopGuardianService will be stopped and deleted.\n• Managed hosts entries, browser DoH policies, Safe DNS, tray autostart, and data directory cleanup run elevated via scripts\\uninstall.ps1.",
                    )
                    .color(theme::TEXT_PRIMARY)
                    .size(12.5),
                );
                ui.add_space(14.0);
                if theme::danger_button(ui, "Start Uninstall Challenge").clicked() {
                    self.start_challenge(ProtectedAction::Uninstall, Page::Uninstall);
                }
            });
    }

    fn draw_challenge(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        if self.challenge_loading {
            theme::card_frame().show(ui, |ui| {
                ui.label(RichText::new("Loading challenge from service...").color(theme::TEXT_MUTED));
            });
            return;
        }

        if let Some(err) = self.challenge_err.clone() {
            theme::card_frame().show(ui, |ui| {
                ui.label(
                    RichText::new("Could not start challenge")
                        .color(theme::STATUS_RED)
                        .strong(),
                );
                ui.label(RichText::new(err).color(theme::TEXT_PRIMARY));
                ui.add_space(8.0);
                if theme::accent_button(ui, "Back to Overview", true).clicked() {
                    self.challenge_err = None;
                    self.page = Page::Overview;
                }
            });
            return;
        }

        let Some(ch) = self.challenge.as_mut() else {
            self.page = Page::Overview;
            return;
        };

        // Anti-copy-paste input defense: drop pasted/copied/cut events, blocked
        // shortcuts, and dropped files BEFORE TextEdit sees them.
        ctx.input_mut(|i| {
            filter_challenge_events(&mut i.events);
            i.raw.dropped_files.clear();
        });

        let elapsed = ch.started_at.elapsed().as_secs_f32();
        let (progress, remaining, ready) = format_timer_state(elapsed, ch.prompt.min_seconds);
        if !ready {
            ctx.request_repaint_after(Duration::from_millis(200));
        }

        let title = if ch.prompt.title.is_empty() {
            "Confirmation Challenge"
        } else {
            &ch.prompt.title
        };
        ui.label(RichText::new(title).size(20.0).strong());
        ui.label(
            RichText::new(format!(
                "Action: {}  •  Copy, paste, cut, context menus, and drag-drop are disabled.",
                ch.prompt.action.description()
            ))
            .color(theme::TEXT_MUTED)
            .size(12.0),
        );
        ui.add_space(10.0);

        // Non-selectable passage card
        theme::subtle_card_frame().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.add(
                egui::Label::new(
                    RichText::new(&ch.prompt.expected_text)
                        .color(theme::ACCENT_LIGHT)
                        .size(14.5)
                        .strong(),
                )
                .selectable(false)
                .wrap(),
            );
        });

        ui.add_space(10.0);

        // Live reflection timer bar
        let timer_text = if ready {
            format!(
                "Reflection timer complete ({}s). You may submit.",
                ch.prompt.min_seconds
            )
        } else {
            format!(
                "Reflection timer: {}s / {}s ({}s remaining)",
                elapsed.floor() as u64,
                ch.prompt.min_seconds,
                remaining
            )
        };
        ui.add(
            egui::ProgressBar::new(progress)
                .fill(if ready {
                    theme::STATUS_GREEN
                } else {
                    theme::ACCENT_BLUE
                })
                .text(RichText::new(timer_text).color(Color32::WHITE).size(12.0)),
        );

        ui.add_space(10.0);

        // Input box (no context menu attached)
        ui.add_enabled(
            !ch.consumed && !ch.submitting,
            TextEdit::multiline(&mut ch.input)
                .hint_text("Type the exact passage above...")
                .desired_rows(4)
                .desired_width(f32::INFINITY)
                .interactive(!ch.consumed && !ch.submitting),
        );

        if let Some(err) = &ch.error {
            ui.add_space(6.0);
            theme::chip(ui, err, theme::STATUS_RED);
        }

        ui.add_space(12.0);

        let mut cancel = false;
        let mut retry_action: Option<(ProtectedAction, Page)> = None;
        let mut submit_payload: Option<(String, String, ProtectedAction)> = None;

        ui.horizontal(|ui| {
            if ch.consumed {
                if theme::accent_button(ui, "New Challenge", true).clicked() {
                    retry_action = Some((ch.prompt.action.clone(), ch.return_page));
                }
            } else if theme::accent_button(
                ui,
                if ch.submitting { "Verifying..." } else { "Submit" },
                ready && !ch.submitting && !ch.input.trim().is_empty(),
            )
            .clicked()
            {
                ch.submitting = true;
                ch.error = None;
                submit_payload = Some((
                    ch.prompt.challenge_id.clone(),
                    ch.input.clone(),
                    ch.prompt.action.clone(),
                ));
            }

            if ui.button("Cancel").clicked() {
                cancel = true;
            }
        });

        if let Some((challenge_id, response, action)) = submit_payload {
            self.worker.send(WorkerCmd::VerifyAndExecute {
                challenge_id,
                response,
                action,
            });
        } else if let Some((action, return_page)) = retry_action {
            self.start_challenge(action, return_page);
        } else if cancel {
            let ret = ch.return_page;
            self.challenge = None;
            self.page = ret;
        }
    }
}

impl eframe::App for GuardGuiApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        #[cfg(windows)]
        if !self.dark_titlebar_applied {
            theme::apply_dark_titlebar_by_title(WINDOW_TITLE);
            self.dark_titlebar_applied = true;
        }

        self.poll_events();

        if matches!(
            self.page,
            Page::Overview | Page::YoutubeGuard | Page::SteamGuard
        ) {
            ctx.request_repaint_after(Duration::from_secs(3));
            if !self.loading_status && self.last_status_refresh.elapsed() >= Duration::from_secs(3)
            {
                self.last_status_refresh = Instant::now();
                self.worker.send(WorkerCmd::FetchStatus);
            }
        }

        egui::SidePanel::left("dg_sidebar")
            .exact_width(184.0)
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(theme::BG_CHARCOAL)
                    .stroke(Stroke::new(1.0_f32, theme::BORDER_SUBTLE))
                    .inner_margin(egui::Margin::same(12)),
            )
            .show(ctx, |ui| {
                self.draw_sidebar(ui);
            });

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(theme::PANEL_DARK)
                    .inner_margin(egui::Margin::same(20)),
            )
            .show(ctx, |ui| {
                if let Some((msg, color)) = self.banner.clone() {
                    ui.horizontal(|ui| {
                        theme::chip(ui, &msg, color);
                        if ui.small_button("Dismiss").clicked() {
                            self.banner = None;
                        }
                    });
                    ui.add_space(8.0);
                }

                match self.page {
                    Page::Overview => self.draw_overview(ui),
                    Page::AddDomain => self.draw_add_domain(ui),
                    Page::BlockedSites => self.draw_blocked_sites(ui),
                    Page::UrlPaths => self.draw_url_paths(ui),
                    Page::Keywords => self.draw_keywords(ui),
                    Page::YoutubeGuard => self.draw_youtube_guard(ui),
                    Page::SteamGuard => self.draw_steam_guard(ui),
                    Page::Pause => self.draw_pause(ui),
                    Page::Uninstall => self.draw_uninstall(ui),
                    Page::Challenge => self.draw_challenge(ctx, ui),
                }
            });
    }
}

fn find_uninstall_script() -> Option<PathBuf> {
    let exe_dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let candidates = [
        exe_dir.join("scripts").join("uninstall.ps1"),
        exe_dir.join("uninstall.ps1"),
    ];
    candidates.into_iter().find(|p| p.exists())
}

#[cfg(windows)]
fn launch_elevated_uninstall() -> Result<(), String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOW;

    let script = find_uninstall_script()
        .ok_or_else(|| "uninstall.ps1 not found beside guard-gui.exe".to_string())?;
    let to_wide = |s: &str| -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    };

    let ps_args = format!(
        "-NoProfile -ExecutionPolicy Bypass -File \"{}\" -RemoveManagedHosts -RemoveDoHPolicies -RemoveSafeDns -RemoveData",
        script.display()
    );
    let verb = to_wide("runas");
    let file = to_wide("powershell.exe");
    let params = to_wide(&ps_args);
    let rc = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            params.as_ptr(),
            std::ptr::null(),
            SW_SHOW,
        )
    };
    if (rc as isize) <= 32 {
        return Err(format!("ShellExecuteW returned {}", rc as isize));
    }
    Ok(())
}

#[cfg(not(windows))]
fn launch_elevated_uninstall() -> Result<(), String> {
    Err("Elevated uninstall is only supported on Windows".to_string())
}

#[cfg(windows)]
fn open_list_file_dialog() -> Option<PathBuf> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };

    let filter: Vec<u16> = OsStr::new("Domain / Hosts Lists (*.txt;*.list;hosts)\0*.txt;*.list;hosts\0All Files (*.*)\0*.*\0\0")
        .encode_wide()
        .collect();
    let title: Vec<u16> = OsStr::new("Import Blocklist File")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut file_buf = vec![0u16; 1024];

    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = file_buf.as_mut_ptr();
    ofn.nMaxFile = file_buf.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST;

    let ok = unsafe { GetOpenFileNameW(&mut ofn) };
    if ok == 0 {
        return None;
    }
    let len = file_buf
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(file_buf.len());
    Some(PathBuf::from(String::from_utf16_lossy(&file_buf[..len])))
}

#[cfg(windows)]
fn signal_tray_authorized_quit() {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW, WM_APP};

    const WM_DG_AUTHORIZED_QUIT: u32 = WM_APP + 3;
    let cls: Vec<u16> = OsStr::new("DesktopGuardianTrayMsgWnd")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let hwnd = unsafe { FindWindowW(cls.as_ptr(), std::ptr::null()) };
    if !hwnd.is_null() {
        unsafe {
            PostMessageW(hwnd, WM_DG_AUTHORIZED_QUIT, 0, 0);
        }
    }
}

fn parse_cli_args() -> (String, bool) {
    let mut pipe = DEFAULT_PIPE_NAME.to_string();
    let mut quit_tray = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--pipe" => {
                if let Some(val) = args.next() {
                    pipe = val;
                }
            }
            "--quit-tray" => quit_tray = true,
            _ => {}
        }
    }
    (pipe, quit_tray)
}

#[cfg(windows)]
fn acquire_single_instance_or_focus() -> Option<windows_sys::Win32::Foundation::HANDLE> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE,
    };

    let to_wide = |s: &str| -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    };

    let mutex_name = to_wide(SINGLE_INSTANCE_MUTEX);
    let mutex = unsafe { CreateMutexW(std::ptr::null(), 0, mutex_name.as_ptr()) };
    if !mutex.is_null() && unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        let title_w = to_wide(WINDOW_TITLE);
        let existing = unsafe { FindWindowW(std::ptr::null(), title_w.as_ptr()) };
        if !existing.is_null() {
            unsafe {
                ShowWindow(existing, SW_RESTORE);
                SetForegroundWindow(existing);
            }
        }
        unsafe {
            CloseHandle(mutex);
        }
        return None;
    }
    Some(mutex)
}

fn main() -> eframe::Result<()> {
    #[cfg(windows)]
    let mutex_guard = match acquire_single_instance_or_focus() {
        Some(h) => h,
        None => return Ok(()),
    };

    let (pipe_name, quit_tray) = parse_cli_args();

    let icon = IconData {
        rgba: ICON_32_RGBA.to_vec(),
        width: 32,
        height: 32,
    };

    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Glow,
        centered: true,
        viewport: egui::ViewportBuilder::default()
            .with_title(WINDOW_TITLE)
            .with_inner_size([760.0, 500.0])
            .with_min_inner_size([680.0, 440.0])
            .with_icon(icon),
        ..Default::default()
    };

    let res = eframe::run_native(
        WINDOW_TITLE,
        options,
        Box::new(move |cc| Ok(Box::new(GuardGuiApp::new(cc, pipe_name, quit_tray)))),
    );

    #[cfg(windows)]
    if !mutex_guard.is_null() {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(mutex_guard);
        }
    }

    res
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::Modifiers;

    #[test]
    fn parses_and_classifies_domain_entries() {
        let existing = vec!["existing.com".to_string()];
        let (to_add, already, rejected) = ipc_worker::classify_domain_entries(
            "HTTPS://www.NewSite.com/foo, existing.com\n*.bad.com; newsite.com",
            &existing,
        );
        assert_eq!(to_add, vec!["newsite.com"]);
        assert_eq!(already, vec!["existing.com", "newsite.com"]);
        assert_eq!(rejected.len(), 1);
        assert_eq!(rejected[0].0, "*.bad.com");
    }

    #[test]
    fn filters_clipboard_events_and_shortcuts() {
        let mut events = vec![
            Event::Paste("cheated".to_string()),
            Event::Copy,
            Event::Cut,
            Event::Key {
                key: Key::V,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers {
                    ctrl: true,
                    ..Modifiers::NONE
                },
            },
            Event::Key {
                key: Key::Insert,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers {
                    shift: true,
                    ..Modifiers::NONE
                },
            },
            Event::Text("a".to_string()),
        ];

        filter_challenge_events(&mut events);
        assert_eq!(events.len(), 1);
        assert!(matches!(&events[0], Event::Text(s) if s == "a"));
    }

    #[test]
    fn timer_state_gates_submit_until_elapsed() {
        let (p0, r0, ok0) = format_timer_state(0.0, 10);
        assert_eq!(p0, 0.0);
        assert_eq!(r0, 10);
        assert!(!ok0);

        let (p1, r1, ok1) = format_timer_state(4.2, 10);
        assert!((p1 - 0.42).abs() < 0.01);
        assert_eq!(r1, 6);
        assert!(!ok1);

        let (p2, r2, ok2) = format_timer_state(10.0, 10);
        assert_eq!(p2, 1.0);
        assert_eq!(r2, 0);
        assert!(ok2);
    }
}
