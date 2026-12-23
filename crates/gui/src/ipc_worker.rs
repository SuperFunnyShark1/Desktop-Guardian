use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use eframe::egui;
use shared::challenge::{ChallengePrompt, ProtectedAction};
use shared::domain::normalize_domain;
use shared::ipc::{Request, RequestEnvelope, Response, ServiceStatus};
use shared::pipe::send_request;

#[derive(Debug, Clone)]
pub struct AddDomainsReport {
    pub added: Vec<String>,
    pub already_blocked: Vec<String>,
    pub rejected: Vec<(String, String)>,
    pub errors: Vec<String>,
    pub total_blocked: usize,
}

#[derive(Debug, Clone)]
pub enum WorkerCmd {
    FetchStatus,
    AddDomains {
        raw: String,
        existing: Vec<String>,
    },
    RequestChallenge {
        action: ProtectedAction,
    },
    VerifyAndExecute {
        challenge_id: String,
        response: String,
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
    ChallengeReady(ChallengePrompt),
    ChallengeRequestErr(String),
    ChallengeWait {
        message: String,
    },
    ChallengeFailed {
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

fn handle_cmd(pipe: &str, cmd: WorkerCmd) -> Vec<WorkerEvent> {
    match cmd {
        WorkerCmd::FetchStatus => vec![fetch_status_event(pipe)],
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
            match call_pipe(pipe, Request::RequestChallenge { action }) {
                Ok(Response::ChallengeIssued(prompt)) => vec![WorkerEvent::ChallengeReady(prompt)],
                Ok(Response::Error { code, message }) => {
                    vec![WorkerEvent::ChallengeRequestErr(format!("[{code}] {message}"))]
                }
                Ok(other) => vec![WorkerEvent::ChallengeRequestErr(format!(
                    "Unexpected response: {other:?}"
                ))],
                Err((msg, _)) => vec![WorkerEvent::ChallengeRequestErr(msg)],
            }
        }
        WorkerCmd::VerifyAndExecute {
            challenge_id,
            response,
            action,
        } => {
            let token = match call_pipe(
                pipe,
                Request::VerifyChallenge {
                    challenge_id,
                    response,
                },
            ) {
                Ok(Response::TokenIssued(issued)) => issued.token,
                Ok(Response::Error { code, message })
                    if code == "challenge_failed" && message.starts_with("please wait ") =>
                {
                    return vec![WorkerEvent::ChallengeWait { message }];
                }
                Ok(Response::Error { code, message }) => {
                    return vec![WorkerEvent::ChallengeFailed {
                        message: format!("[{code}] {message}"),
                    }];
                }
                Ok(other) => {
                    return vec![WorkerEvent::ChallengeFailed {
                        message: format!("Unexpected response: {other:?}"),
                    }];
                }
                Err((msg, _)) => return vec![WorkerEvent::ChallengeFailed { message: msg }],
            };

            let follow_req = match &action {
                ProtectedAction::RemoveDomain { domain } => Request::RemoveDomain {
                    domain: domain.clone(),
                    token,
                },
                ProtectedAction::Pause { minutes } => Request::Pause {
                    minutes: *minutes,
                    token,
                },
                ProtectedAction::Uninstall => Request::UninstallToken { token },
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
