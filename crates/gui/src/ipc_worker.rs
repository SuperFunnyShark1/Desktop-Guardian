use std::collections::BTreeSet;
use std::fs::File;
use std::io::BufReader;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use eframe::egui;
use shared::challenge::ProtectedAction;
use shared::domain::{normalize_domain, preset_domains};
use shared::ipc::{Request, RequestEnvelope, Response, ServiceStatus};
use shared::list_import::{parse_import_stream, DEFAULT_MAX_DOMAINS, IMPORT_CHUNK_SIZE};
use shared::pipe::send_request;
use shared::quote_challenge::{ChallengeSessionView, StepSubmission};
use shared::subtitles::{GlossedSentenceResult, SubtitleSentenceInput, SubtitleSettings};
use shared::youtube::{parse_youtube_video_id_or_url, YoutubeEvalRecord};

#[derive(Debug, Clone)]
pub struct AddDomainsReport {
    pub added: Vec<String>,
    pub already_blocked: Vec<String>,
    pub rejected: Vec<(String, String)>,
    pub errors: Vec<String>,
    pub total_blocked: usize,
}

#[derive(Debug, Clone)]
pub struct BulkImportReport {
    pub added: usize,
    pub duplicates: usize,
    pub invalid: usize,
    pub capped: usize,
    pub total_blocked: usize,
    pub warning: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub enum WorkerCmd {
    FetchStatus,
    AddDomains {
        raw: String,
        existing: Vec<String>,
    },
    AddPreset {
        name: String,
    },
    ImportListFile {
        path: PathBuf,
        existing: Vec<String>,
        max_domains: usize,
    },
    AddKeyword {
        keyword: String,
    },
    AddUrlPath {
        url_path: String,
    },
    CheckYoutubeVideo {
        raw: String,
    },
    ActivateYoutubeOverride {
        raw: String,
    },
    ActivateSteamOverride,
    EnableYoutubeGuard,
    UpdateSubtitleSettings {
        settings: SubtitleSettings,
    },
    ReshuffleSubtitleSeed,
    TestSubtitleSentence {
        sentence: String,
        include_full_english: bool,
    },
    RequestChallenge {
        action: ProtectedAction,
    },
    AdvanceStep {
        session_id: String,
        submission: StepSubmission,
        action: ProtectedAction,
    },
}

#[derive(Debug, Clone)]
pub enum WorkerEvent {
    StatusOk(ServiceStatus),
    StatusErr {
        message: String,
        is_pipe_missing: bool,
    },
    AddDomainsDone(AddDomainsReport),
    BulkImportProgress {
        sent: usize,
        total: usize,
    },
    BulkImportDone(BulkImportReport),
    KeywordAdded {
        keyword: String,
    },
    KeywordErr(String),
    UrlPathAdded {
        message: String,
    },
    UrlPathErr(String),
    YoutubeCheckDone(YoutubeEvalRecord),
    YoutubeCheckErr(String),
    YoutubeOverrideDone(String),
    YoutubeOverrideErr(String),
    SteamOverrideDone(String),
    SteamOverrideErr(String),
    YoutubeGuardToggled {
        enabled: bool,
    },
    SubtitleSettingsSaved(SubtitleSettings),
    SubtitleSettingsErr(String),
    SubtitleTestDone(GlossedSentenceResult),
    SubtitleTestErr(String),
    ChallengeSessionReady(ChallengeSessionView),
    ChallengeRequestErr(String),
    ChallengeStepRejected {
        message: String,
    },
    ActionSucceeded {
        action: ProtectedAction,
        message: String,
        stand_down_file: Option<String>,
    },
    ActionFailed {
        message: String,
    },
}

pub struct IpcWorker {
    tx: Sender<WorkerCmd>,
    rx: Receiver<WorkerEvent>,
}

impl IpcWorker {
    pub fn spawn(pipe_name: String, ctx: egui::Context) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerCmd>();
        let (ev_tx, ev_rx) = mpsc::channel::<WorkerEvent>();

        thread::spawn(move || {
            while let Ok(cmd) = cmd_rx.recv() {
                if let WorkerCmd::ImportListFile {
                    path,
                    existing,
                    max_domains,
                } = cmd
                {
                    handle_import_file(&pipe_name, path, existing, max_domains, &ev_tx, &ctx);
                    continue;
                }
                let events = handle_cmd(&pipe_name, cmd);
                for ev in events {
                    if ev_tx.send(ev).is_err() {
                        return;
                    }
                }
                ctx.request_repaint();
            }
        });

        Self { tx: cmd_tx, rx: ev_rx }
    }

    pub fn send(&self, cmd: WorkerCmd) {
        let _ = self.tx.send(cmd);
    }

    pub fn try_recv(&self) -> Option<WorkerEvent> {
        self.rx.try_recv().ok()
    }
}

pub fn parse_domain_entries(raw: &str) -> Vec<String> {
    raw.split(|c: char| c == ',' || c == ';' || c == '\n' || c == '\r')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

pub fn classify_domain_entries(
    raw: &str,
    existing: &[String],
) -> (Vec<String>, Vec<String>, Vec<(String, String)>) {
    let mut to_add = Vec::new();
    let mut already_blocked = Vec::new();
    let mut invalid = Vec::new();

    for item in parse_domain_entries(raw) {
        match normalize_domain(&item) {
            Ok(canonical) => {
                if existing.contains(&canonical) || to_add.contains(&canonical) {
                    if !already_blocked.contains(&canonical) {
                        already_blocked.push(canonical);
                    }
                } else {
                    to_add.push(canonical);
                }
            }
            Err(e) => invalid.push((item, e.to_string())),
        }
    }

    (to_add, already_blocked, invalid)
}

fn call_pipe(pipe: &str, req: Request) -> Result<Response, (String, bool)> {
    let env = RequestEnvelope::new(req);
    send_request(pipe, &env)
        .map(|reply| reply.response)
        .map_err(|e| {
            let missing = e.raw_os_error() == Some(2)
                || e.to_string().contains("os error 2");
            (
                format!("Could not reach Desktop Guardian service on '{pipe}': {e}"),
                missing,
            )
        })
}

fn fetch_status_event(pipe: &str) -> WorkerEvent {
    match call_pipe(pipe, Request::Status) {
        Ok(Response::Status(st)) => WorkerEvent::StatusOk(st),
        Ok(Response::Error { code, message }) => WorkerEvent::StatusErr {
            message: format!("[{code}] {message}"),
            is_pipe_missing: false,
        },
        Ok(other) => WorkerEvent::StatusErr {
            message: format!("Unexpected response: {other:?}"),
            is_pipe_missing: false,
        },
        Err((message, is_pipe_missing)) => WorkerEvent::StatusErr {
            message,
            is_pipe_missing,
        },
    }
}

fn handle_import_file(
    pipe: &str,
    path: PathBuf,
    existing: Vec<String>,
    max_domains: usize,
    ev_tx: &Sender<WorkerEvent>,
    ctx: &egui::Context,
) {
    let cap = if max_domains == 0 {
        DEFAULT_MAX_DOMAINS
    } else {
        max_domains
    };
    let existing_set: BTreeSet<String> = existing.into_iter().collect();
    let file = match File::open(&path) {
        Ok(f) => f,
        Err(e) => {
            let _ = ev_tx.send(WorkerEvent::BulkImportDone(BulkImportReport {
                added: 0,
                duplicates: 0,
                invalid: 0,
                capped: 0,
                total_blocked: existing_set.len(),
                warning: None,
                error: Some(format!("Failed to open '{}': {e}", path.display())),
            }));
            ctx.request_repaint();
            return;
        }
    };
    let parsed = match parse_import_stream(BufReader::new(file), &existing_set, cap) {
        Ok(p) => p,
        Err(e) => {
            let _ = ev_tx.send(WorkerEvent::BulkImportDone(BulkImportReport {
                added: 0,
                duplicates: 0,
                invalid: 0,
                capped: 0,
                total_blocked: existing_set.len(),
                warning: None,
                error: Some(format!("Failed to parse '{}': {e}", path.display())),
            }));
            ctx.request_repaint();
            return;
        }
    };

    let mut total_added = 0usize;
    let mut total_dups = parsed.skipped_duplicates;
    let mut total_invalid = parsed.skipped_invalid;
    let mut total_capped = parsed.skipped_cap;
    let mut total_blocked = existing_set.len();
    let mut warning = parsed.warning;
    let mut error = None;
    let total_to_send = parsed.new_domains.len();
    let mut sent = 0usize;

    for chunk in parsed.new_domains.chunks(IMPORT_CHUNK_SIZE) {
        match call_pipe(
            pipe,
            Request::ImportDomains {
                domains: chunk.to_vec(),
                max_domains: Some(cap),
            },
        ) {
            Ok(Response::DomainsImported {
                added,
                duplicates,
                invalid,
                capped,
                total_blocked: total,
                warning: w,
            }) => {
                total_added += added;
                total_dups += duplicates;
                total_invalid += invalid;
                total_capped += capped;
                total_blocked = total;
                if w.is_some() {
                    warning = w;
                }
                sent += chunk.len();
                let _ = ev_tx.send(WorkerEvent::BulkImportProgress {
                    sent,
                    total: total_to_send,
                });
                ctx.request_repaint();
            }
            Ok(Response::Error { code, message }) => {
                error = Some(format!("[{code}] {message}"));
                break;
            }
            Ok(other) => {
                error = Some(format!("Unexpected response: {other:?}"));
                break;
            }
            Err((msg, _)) => {
                error = Some(msg);
                break;
            }
        }
    }

    let _ = ev_tx.send(WorkerEvent::BulkImportDone(BulkImportReport {
        added: total_added,
        duplicates: total_dups,
        invalid: total_invalid,
        capped: total_capped,
        total_blocked,
        warning,
        error,
    }));
    let _ = ev_tx.send(fetch_status_event(pipe));
    ctx.request_repaint();
}

fn handle_cmd(pipe: &str, cmd: WorkerCmd) -> Vec<WorkerEvent> {
    match cmd {
        WorkerCmd::ImportListFile { .. } => Vec::new(),
        WorkerCmd::FetchStatus => vec![fetch_status_event(pipe)],
        WorkerCmd::AddPreset { name } => {
            let Some(domains) = preset_domains(&name) else {
                return vec![WorkerEvent::BulkImportDone(BulkImportReport {
                    added: 0,
                    duplicates: 0,
                    invalid: 0,
                    capped: 0,
                    total_blocked: 0,
                    warning: None,
                    error: Some(format!("Unknown preset '{name}'.")),
                })];
            };
            let list: Vec<String> = domains.iter().map(|s| (*s).to_string()).collect();
            let ev = match call_pipe(
                pipe,
                Request::ImportDomains {
                    domains: list,
                    max_domains: None,
                },
            ) {
                Ok(Response::DomainsImported {
                    added,
                    duplicates,
                    invalid,
                    capped,
                    total_blocked,
                    warning,
                }) => WorkerEvent::BulkImportDone(BulkImportReport {
                    added,
                    duplicates,
                    invalid,
                    capped,
                    total_blocked,
                    warning,
                    error: None,
                }),
                Ok(Response::Error { code, message }) => {
                    WorkerEvent::BulkImportDone(BulkImportReport {
                        added: 0,
                        duplicates: 0,
                        invalid: 0,
                        capped: 0,
                        total_blocked: 0,
                        warning: None,
                        error: Some(format!("[{code}] {message}")),
                    })
                }
                Ok(other) => WorkerEvent::BulkImportDone(BulkImportReport {
                    added: 0,
                    duplicates: 0,
                    invalid: 0,
                    capped: 0,
                    total_blocked: 0,
                    warning: None,
                    error: Some(format!("Unexpected response: {other:?}")),
                }),
                Err((msg, _)) => WorkerEvent::BulkImportDone(BulkImportReport {
                    added: 0,
                    duplicates: 0,
                    invalid: 0,
                    capped: 0,
                    total_blocked: 0,
                    warning: None,
                    error: Some(msg),
                }),
            };
            vec![ev, fetch_status_event(pipe)]
        }
        WorkerCmd::AddKeyword { keyword } => {
            match call_pipe(pipe, Request::AddKeyword { keyword }) {
                Ok(Response::KeywordAdded { keyword, .. }) => vec![
                    WorkerEvent::KeywordAdded { keyword },
                    fetch_status_event(pipe),
                ],
                Ok(Response::Error { code, message }) => {
                    vec![WorkerEvent::KeywordErr(format!("[{code}] {message}"))]
                }
                Ok(other) => vec![WorkerEvent::KeywordErr(format!(
                    "Unexpected response: {other:?}"
                ))],
                Err((msg, _)) => vec![WorkerEvent::KeywordErr(msg)],
            }
        }
        WorkerCmd::AddUrlPath { url_path } => {
            match call_pipe(pipe, Request::AddUrlPath { url_path }) {
                Ok(Response::UrlPathAdded { url_path, .. }) => vec![
                    WorkerEvent::UrlPathAdded {
                        message: format!("Added URL path '{url_path}'."),
                    },
                    fetch_status_event(pipe),
                ],
                Ok(Response::Error { code, message }) => {
                    vec![WorkerEvent::UrlPathErr(format!("[{code}] {message}"))]
                }
                Ok(other) => vec![WorkerEvent::UrlPathErr(format!(
                    "Unexpected response: {other:?}"
                ))],
                Err((msg, _)) => vec![WorkerEvent::UrlPathErr(msg)],
            }
        }
        WorkerCmd::CheckYoutubeVideo { raw } => {
            let video_id = match parse_youtube_video_id_or_url(&raw) {
                Ok(id) => id,
                Err(msg) => return vec![WorkerEvent::YoutubeCheckErr(msg)],
            };
            match call_pipe(pipe, Request::EvaluateYoutubeVideo { video_id }) {
                Ok(Response::YoutubeVerdict(rec)) => vec![
                    WorkerEvent::YoutubeCheckDone(rec),
                    fetch_status_event(pipe),
                ],
                Ok(Response::Error { code, message }) => {
                    vec![WorkerEvent::YoutubeCheckErr(format!("[{code}] {message}"))]
                }
                Ok(other) => vec![WorkerEvent::YoutubeCheckErr(format!(
                    "Unexpected response: {other:?}"
                ))],
                Err((msg, _)) => vec![WorkerEvent::YoutubeCheckErr(msg)],
            }
        }
        WorkerCmd::ActivateYoutubeOverride { raw } => {
            let video_id = match parse_youtube_video_id_or_url(&raw) {
                Ok(id) => id,
                Err(msg) => return vec![WorkerEvent::YoutubeOverrideErr(msg)],
            };
            match call_pipe(pipe, Request::ActivateYoutubeOverride { video_id }) {
                Ok(Response::YoutubeOverrideActivated { message, .. }) => vec![
                    WorkerEvent::YoutubeOverrideDone(message),
                    fetch_status_event(pipe),
                ],
                Ok(Response::Error { code, message }) => {
                    vec![WorkerEvent::YoutubeOverrideErr(format!("[{code}] {message}"))]
                }
                Ok(other) => vec![WorkerEvent::YoutubeOverrideErr(format!(
                    "Unexpected response: {other:?}"
                ))],
                Err((msg, _)) => vec![WorkerEvent::YoutubeOverrideErr(msg)],
            }
        }
        WorkerCmd::ActivateSteamOverride => {
            match call_pipe(pipe, Request::ActivateSteamOverride) {
                Ok(Response::SteamOverrideActivated { message, .. }) => vec![
                    WorkerEvent::SteamOverrideDone(message),
                    fetch_status_event(pipe),
                ],
                Ok(Response::Error { code, message }) => {
                    vec![WorkerEvent::SteamOverrideErr(format!("[{code}] {message}"))]
                }
                Ok(other) => vec![WorkerEvent::SteamOverrideErr(format!(
                    "Unexpected response: {other:?}"
                ))],
                Err((msg, _)) => vec![WorkerEvent::SteamOverrideErr(msg)],
            }
        }
        WorkerCmd::EnableYoutubeGuard => {
            match call_pipe(
                pipe,
                Request::SetYoutubeGuardEnabled {
                    enabled: true,
                    token: None,
                },
            ) {
                Ok(Response::YoutubeGuardUpdated { enabled }) => vec![
                    WorkerEvent::YoutubeGuardToggled { enabled },
                    fetch_status_event(pipe),
                ],
                Ok(Response::Error { code, message }) => {
                    vec![WorkerEvent::YoutubeCheckErr(format!("[{code}] {message}"))]
                }
                Ok(other) => vec![WorkerEvent::YoutubeCheckErr(format!(
                    "Unexpected response: {other:?}"
                ))],
                Err((msg, _)) => vec![WorkerEvent::YoutubeCheckErr(msg)],
            }
        }
        WorkerCmd::UpdateSubtitleSettings { settings } => {
            match call_pipe(pipe, Request::UpdateSubtitleSettings { settings }) {
                Ok(Response::SubtitleSettingsUpdated { settings }) => vec![
                    WorkerEvent::SubtitleSettingsSaved(settings),
                    fetch_status_event(pipe),
                ],
                Ok(Response::Error { code, message }) => {
                    vec![WorkerEvent::SubtitleSettingsErr(format!("[{code}] {message}"))]
                }
                Ok(other) => vec![WorkerEvent::SubtitleSettingsErr(format!(
                    "Unexpected response: {other:?}"
                ))],
                Err((msg, _)) => vec![WorkerEvent::SubtitleSettingsErr(msg)],
            }
        }
        WorkerCmd::ReshuffleSubtitleSeed => {
            match call_pipe(pipe, Request::ReshuffleSubtitleSeed) {
                Ok(Response::SubtitleSettingsUpdated { settings }) => vec![
                    WorkerEvent::SubtitleSettingsSaved(settings),
                    fetch_status_event(pipe),
                ],
                Ok(Response::Error { code, message }) => {
                    vec![WorkerEvent::SubtitleSettingsErr(format!("[{code}] {message}"))]
                }
                Ok(other) => vec![WorkerEvent::SubtitleSettingsErr(format!(
                    "Unexpected response: {other:?}"
                ))],
                Err((msg, _)) => vec![WorkerEvent::SubtitleSettingsErr(msg)],
            }
        }
        WorkerCmd::TestSubtitleSentence {
            sentence,
            include_full_english,
        } => {
            match call_pipe(
                pipe,
                Request::GlossItalianSentences {
                    video_id: "dQw4w9WgXcQ".to_string(),
                    sentences: vec![SubtitleSentenceInput {
                        sentence_index: 0,
                        text: sentence,
                    }],
                    context_prefix: Vec::new(),
                    context_suffix: Vec::new(),
                    session_seed_override: None,
                    prefer_content_words_override: None,
                    include_full_english,
                },
            ) {
                Ok(Response::ItalianSentencesGlossed { mut sentences, .. }) => {
                    if let Some(first) = sentences.pop() {
                        vec![WorkerEvent::SubtitleTestDone(first)]
                    } else {
                        vec![WorkerEvent::SubtitleTestErr(
                            "No gloss result returned.".to_string(),
                        )]
                    }
                }
                Ok(Response::Error { code, message }) => {
                    vec![WorkerEvent::SubtitleTestErr(format!("[{code}] {message}"))]
                }
                Ok(other) => vec![WorkerEvent::SubtitleTestErr(format!(
                    "Unexpected response: {other:?}"
                ))],
                Err((msg, _)) => vec![WorkerEvent::SubtitleTestErr(msg)],
            }
        }
        WorkerCmd::AddDomains { raw, existing } => {
            let (to_add, already_blocked, rejected) = classify_domain_entries(&raw, &existing);
            let mut added = Vec::new();
            let mut errors = Vec::new();
            let mut total_blocked = existing.len();

            for domain in to_add {
                match call_pipe(pipe, Request::AddDomain { domain: domain.clone() }) {
                    Ok(Response::DomainAdded { domain: d, total_blocked: total }) => {
                        added.push(d);
                        total_blocked = total;
                    }
                    Ok(Response::Error { code, message }) => {
                        errors.push(format!("{domain}: [{code}] {message}"));
                    }
                    Ok(other) => errors.push(format!("{domain}: unexpected response {other:?}")),
                    Err((msg, _)) => {
                        errors.push(msg);
                        break;
                    }
                }
            }

            vec![
                WorkerEvent::AddDomainsDone(AddDomainsReport {
                    added,
                    already_blocked,
                    rejected,
                    errors,
                    total_blocked,
                }),
                fetch_status_event(pipe),
            ]
        }
        WorkerCmd::RequestChallenge { action } => {
            match call_pipe(pipe, Request::StartChallengeSession { action }) {
                Ok(Response::ChallengeSessionUpdate(view)) => {
                    vec![WorkerEvent::ChallengeSessionReady(view)]
                }
                Ok(Response::Error { code, message }) => {
                    vec![WorkerEvent::ChallengeRequestErr(format!("[{code}] {message}"))]
                }
                Ok(other) => vec![WorkerEvent::ChallengeRequestErr(format!(
                    "Unexpected response: {other:?}"
                ))],
                Err((msg, _)) => vec![WorkerEvent::ChallengeRequestErr(msg)],
            }
        }
        WorkerCmd::AdvanceStep {
            session_id,
            submission,
            action,
        } => {
            let token = match call_pipe(
                pipe,
                Request::AdvanceChallengeStep {
                    session_id,
                    submission,
                },
            ) {
                Ok(Response::ChallengeSessionUpdate(view)) => {
                    return vec![WorkerEvent::ChallengeSessionReady(view)];
                }
                Ok(Response::TokenIssued(issued)) => issued.token,
                Ok(Response::Error { code, message }) if code == "challenge_failed" => {
                    return vec![WorkerEvent::ChallengeStepRejected { message }];
                }
                Ok(Response::Error { code, message }) => {
                    return vec![WorkerEvent::ChallengeStepRejected {
                        message: format!("[{code}] {message}"),
                    }];
                }
                Ok(other) => {
                    return vec![WorkerEvent::ChallengeStepRejected {
                        message: format!("Unexpected response: {other:?}"),
                    }];
                }
                Err((msg, _)) => return vec![WorkerEvent::ChallengeStepRejected { message: msg }],
            };

            let follow_req = match &action {
                ProtectedAction::RemoveDomain { domain } => Request::RemoveDomain {
                    domain: domain.clone(),
                    token,
                },
                ProtectedAction::RemoveKeyword { keyword } => Request::RemoveKeyword {
                    keyword: keyword.clone(),
                    token,
                },
                ProtectedAction::RemoveUrlPath { url_path } => Request::RemoveUrlPath {
                    url_path: url_path.clone(),
                    token,
                },
                ProtectedAction::Pause { minutes } => Request::Pause {
                    minutes: *minutes,
                    token,
                },
                ProtectedAction::Uninstall => Request::UninstallToken { token },
                ProtectedAction::DisableYoutubeGuard => Request::SetYoutubeGuardEnabled {
                    enabled: false,
                    token: Some(token),
                },
                ProtectedAction::QuitTray => {
                    return vec![WorkerEvent::ActionSucceeded {
                        action,
                        message: "Quit tray authorized. Closing tray icon...".to_string(),
                        stand_down_file: None,
                    }];
                }
            };

            match call_pipe(pipe, follow_req) {
                Ok(Response::DomainRemoved { domain, total_blocked }) => vec![
                    WorkerEvent::ActionSucceeded {
                        action,
                        message: format!("Removed '{domain}'. Total blocked: {total_blocked}."),
                        stand_down_file: None,
                    },
                    fetch_status_event(pipe),
                ],
                Ok(Response::KeywordRemoved {
                    keyword,
                    total_keywords,
                }) => vec![
                    WorkerEvent::ActionSucceeded {
                        action,
                        message: format!("Removed keyword '{keyword}'. Total keywords: {total_keywords}."),
                        stand_down_file: None,
                    },
                    fetch_status_event(pipe),
                ],
                Ok(Response::UrlPathRemoved {
                    url_path,
                    total_url_paths,
                }) => vec![
                    WorkerEvent::ActionSucceeded {
                        action,
                        message: format!(
                            "Removed URL path '{url_path}'. Total URL paths: {total_url_paths}."
                        ),
                        stand_down_file: None,
                    },
                    fetch_status_event(pipe),
                ],
                Ok(Response::Paused { paused_until, .. }) => vec![
                    WorkerEvent::ActionSucceeded {
                        action,
                        message: format!(
                            "Protection paused until unix epoch {paused_until}. It will resume automatically."
                        ),
                        stand_down_file: None,
                    },
                    fetch_status_event(pipe),
                ],
                Ok(Response::UninstallAuthorized {
                    stand_down_file,
                    expires_at,
                    ..
                }) => vec![WorkerEvent::ActionSucceeded {
                    action,
                    message: format!(
                        "Uninstall authorized (expires at {expires_at}). Launching elevated uninstaller..."
                    ),
                    stand_down_file: Some(stand_down_file),
                }],
                Ok(Response::YoutubeGuardUpdated { enabled }) => vec![
                    WorkerEvent::ActionSucceeded {
                        action,
                        message: format!(
                            "YouTube AI Guard is now {}.",
                            if enabled { "ENABLED" } else { "DISABLED" }
                        ),
                        stand_down_file: None,
                    },
                    fetch_status_event(pipe),
                ],
                Ok(Response::Error { code, message }) => vec![WorkerEvent::ActionFailed {
                    message: format!("[{code}] {message}"),
                }],
                Ok(other) => vec![WorkerEvent::ActionFailed {
                    message: format!("Unexpected response: {other:?}"),
                }],
                Err((msg, _)) => vec![WorkerEvent::ActionFailed { message: msg }],
            }
        }
    }
}
