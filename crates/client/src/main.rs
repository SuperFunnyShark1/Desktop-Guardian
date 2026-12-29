use std::collections::BTreeSet;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::path::PathBuf;

use shared::challenge::ProtectedAction;
use shared::domain::{generate_tld_variants, preset_domains};
use shared::ipc::{Request, RequestEnvelope, Response, DEFAULT_PIPE_NAME};
use shared::list_import::{parse_import_stream, DEFAULT_MAX_DOMAINS, IMPORT_CHUNK_SIZE};
use shared::pipe::send_request;
use shared::quote_challenge::{ChallengeStep, StepSubmission};
use shared::schema::unix_now_secs;
use shared::url_path::{is_hidden_default_url_path, STEAM_URL_PATH_PRESET};
use shared::youtube::{parse_youtube_video_id_or_url, YoutubeBudgetStatus};

enum Command {
    Status,
    Add(String),
    AddPreset(String),
    AddVariants {
        base: String,
        yes: bool,
    },
    Remove(String),
    ImportList {
        path: PathBuf,
        max_domains: usize,
    },
    Keywords,
    AddKeyword(String),
    RemoveKeyword(String),
    UrlBlockList,
    UrlBlockAdd(String),
    UrlBlockRemove(String),
    UrlBlockPreset(String),
    YoutubeCheck(String),
    YoutubeOverride(String),
    SteamOverride,
    YoutubeGuardSet(bool),
    Pause(u32),
    UninstallToken,
}

fn parse_args() -> Result<(String, Command), String> {
    let mut pipe_name = DEFAULT_PIPE_NAME.to_string();
    let mut max_domains = DEFAULT_MAX_DOMAINS;
    let mut assume_yes = false;
    let mut positional = Vec::new();

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--yes" | "-y" => assume_yes = true,
            "--pipe" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--pipe requires a pipe name".to_string())?;
                pipe_name = val;
            }
            "--max-domains" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--max-domains requires a number".to_string())?;
                max_domains = val
                    .parse::<usize>()
                    .map_err(|_| "--max-domains must be a positive integer".to_string())?;
                if max_domains == 0 {
                    return Err("--max-domains must be at least 1".to_string());
                }
            }
            "--help" | "-h" => return Err("USAGE".to_string()),
            other => positional.push(other.to_string()),
        }
    }

    if positional.is_empty() {
        return Err("missing command".to_string());
    }

    let cmd = match positional[0].as_str() {
        "status" => Command::Status,
        "add" => {
            if positional.len() != 2 {
                return Err("usage: guard-client add <domain>".to_string());
            }
            Command::Add(positional[1].clone())
        }
        "add-preset" => {
            if positional.len() != 2 {
                return Err("usage: guard-client add-preset <tor>".to_string());
            }
            Command::AddPreset(positional[1].clone())
        }
        "add-variants" => {
            if positional.len() != 2 {
                return Err("usage: guard-client add-variants <base-name> [--yes]".to_string());
            }
            Command::AddVariants {
                base: positional[1].clone(),
                yes: assume_yes,
            }
        }
        "remove" => {
            if positional.len() != 2 {
                return Err("usage: guard-client remove <domain>".to_string());
            }
            Command::Remove(positional[1].clone())
        }
        "import-list" => {
            if positional.len() != 2 {
                return Err("usage: guard-client import-list <path> [--max-domains <n>]".to_string());
            }
            Command::ImportList {
                path: PathBuf::from(&positional[1]),
                max_domains,
            }
        }
        "keywords" => Command::Keywords,
        "add-keyword" => {
            if positional.len() < 2 {
                return Err("usage: guard-client add-keyword <word or phrase>".to_string());
            }
            Command::AddKeyword(positional[1..].join(" "))
        }
        "remove-keyword" => {
            if positional.len() < 2 {
                return Err("usage: guard-client remove-keyword <word or phrase>".to_string());
            }
            Command::RemoveKeyword(positional[1..].join(" "))
        }
        "url-block" => {
            if positional.len() < 2 {
                return Err("usage: guard-client url-block <list|add|remove|preset> [arg]".to_string());
            }
            match positional[1].as_str() {
                "list" => Command::UrlBlockList,
                "add" => {
                    if positional.len() != 3 {
                        return Err("usage: guard-client url-block add <host/path>".to_string());
                    }
                    Command::UrlBlockAdd(positional[2].clone())
                }
                "remove" => {
                    if positional.len() != 3 {
                        return Err("usage: guard-client url-block remove <host/path>".to_string());
                    }
                    Command::UrlBlockRemove(positional[2].clone())
                }
                "preset" => {
                    if positional.len() != 3 {
                        return Err("usage: guard-client url-block preset steam".to_string());
                    }
                    Command::UrlBlockPreset(positional[2].clone())
                }
                other => return Err(format!("unknown url-block subcommand: {other}")),
            }
        }
        "youtube-check" => {
            if positional.len() != 2 {
                return Err("usage: guard-client youtube-check <url-or-video-id>".to_string());
            }
            Command::YoutubeCheck(positional[1].clone())
        }
        "youtube-override" => {
            if positional.len() != 2 {
                return Err("usage: guard-client youtube-override <url-or-video-id>".to_string());
            }
            Command::YoutubeOverride(positional[1].clone())
        }
        "steam-override" => Command::SteamOverride,
        "youtube-guard" => {
            if positional.len() != 2 {
                return Err("usage: guard-client youtube-guard <enable|disable>".to_string());
            }
            match positional[1].as_str() {
                "enable" => Command::YoutubeGuardSet(true),
                "disable" => Command::YoutubeGuardSet(false),
                other => return Err(format!("unknown youtube-guard subcommand: {other}")),
            }
        }
        "pause" => {
            if positional.len() != 2 {
                return Err("usage: guard-client pause <minutes>".to_string());
            }
            let minutes: u32 = positional[1]
                .parse()
                .map_err(|_| "minutes must be a positive integer".to_string())?;
            Command::Pause(minutes)
        }
        "uninstall-token" => Command::UninstallToken,
        other => return Err(format!("unknown command: {other}")),
    };

    Ok((pipe_name, cmd))
}

fn print_usage() {
    println!("guard-client (Desktop Guardian)");
    println!("Usage:");
    println!("  guard-client [--pipe <name>] status");
    println!("  guard-client [--pipe <name>] add <domain>");
    println!("  guard-client [--pipe <name>] add-preset tor");
    println!("  guard-client [--pipe <name>] add-variants <base-name> [--yes]");
    println!("  guard-client [--pipe <name>] remove <domain>");
    println!("  guard-client [--pipe <name>] import-list <path> [--max-domains <n>]");
    println!("  guard-client [--pipe <name>] keywords");
    println!("  guard-client [--pipe <name>] add-keyword <word or phrase>");
    println!("  guard-client [--pipe <name>] remove-keyword <word or phrase>");
    println!("  guard-client [--pipe <name>] url-block list");
    println!("  guard-client [--pipe <name>] url-block add <host/path>");
    println!("  guard-client [--pipe <name>] url-block remove <host/path>");
    println!("  guard-client [--pipe <name>] url-block preset steam");
    println!("  guard-client [--pipe <name>] youtube-check <url-or-video-id>");
    println!("  guard-client [--pipe <name>] youtube-override <url-or-video-id>");
    println!("  guard-client [--pipe <name>] steam-override");
    println!("  guard-client [--pipe <name>] youtube-guard <enable|disable>");
    println!("  guard-client [--pipe <name>] pause <minutes>");
    println!("  guard-client [--pipe <name>] uninstall-token");
}

fn call_pipe(pipe_name: &str, request: Request) -> Result<Response, String> {
    let env = RequestEnvelope::new(request);
    let reply = send_request(pipe_name, &env).map_err(|e| {
        format!("failed to contact guard-service on '{pipe_name}': {e}")
    })?;
    Ok(reply.response)
}

fn obtain_unlock_token(pipe_name: &str, action: ProtectedAction) -> Result<String, String> {
    let mut session = match call_pipe(pipe_name, Request::StartChallengeSession { action })? {
        Response::ChallengeSessionUpdate(view) => view,
        Response::Error { code, message } => return Err(format!("[{code}] {message}")),
        other => return Err(format!("unexpected response: {other:?}")),
    };

    println!("=== Desktop Guardian Quote Challenge ===");
    println!(
        "Action: {} ({} quote(s), {} total words)",
        session.action.description(),
        session.total_quotes,
        session.total_words
    );
    if let Some(notice) = &session.notice {
        println!("Note: {notice}");
    }

    loop {
        let q = &session.current_quote;
        let submission = match &session.current_step {
            ChallengeStep::ListenAudio { .. } => {
                println!(
                    "\n--- Quote {}/{} [{}] ({}w, {:?}) ---",
                    session.current_quote_index + 1,
                    session.total_quotes,
                    q.category.display_name(),
                    q.word_count,
                    q.length_tier
                );
                println!("{} - {} ({} | {})", q.author, q.work, q.reference, q.translation);
                println!("Passage: \"{}\"", q.text);
                println!("Audio clip: challenges/{}", q.audio_file);
                print!("Press Enter after reading/listening to begin typing (3 segments): ");
                io::stdout().flush().map_err(|e| e.to_string())?;
                let mut _dummy = String::new();
                io::stdin()
                    .lock()
                    .read_line(&mut _dummy)
                    .map_err(|e| format!("failed to read input: {e}"))?;
                StepSubmission::AudioListened
            }
            ChallengeStep::TypeSegment {
                segment_index,
                total_segments,
                expected_text,
                ..
            } => {
                println!(
                    "\n[Quote {}/{} | Segment {}/{}] Type carefully (no copy/paste):",
                    session.current_quote_index + 1,
                    session.total_quotes,
                    segment_index + 1,
                    total_segments
                );
                println!("> {expected_text}");
                print!("Type: ");
                io::stdout().flush().map_err(|e| e.to_string())?;
                let mut line = String::new();
                io::stdin()
                    .lock()
                    .read_line(&mut line)
                    .map_err(|e| format!("failed to read input: {e}"))?;
                StepSubmission::SegmentTyped { text: line }
            }
            ChallengeStep::Cooldown { seconds } => {
                println!("\nWaiting {seconds}s confirmation pause before continuing...");
                for rem in (1..=*seconds).rev() {
                    print!("\r  {rem}s remaining... ");
                    io::stdout().flush().map_err(|e| e.to_string())?;
                    std::thread::sleep(std::time::Duration::from_secs(1));
                }
                println!("\r  Ready.              ");
                StepSubmission::CooldownComplete
            }
            ChallengeStep::SpeakQuote { skippable, .. } => {
                println!(
                    "\n[Quote {}/{} | Speak Step] Read aloud:",
                    session.current_quote_index + 1,
                    session.total_quotes
                );
                println!("> \"{}\"", q.text);
                println!("(Use guard-gui.exe for offline microphone verification with Moonshine v2 + Silero VAD.)");
                if *skippable {
                    println!("Press Enter to skip microphone step (adds +1 extra quote per session policy).");
                    let mut _dummy = String::new();
                    io::stdin()
                        .lock()
                        .read_line(&mut _dummy)
                        .map_err(|e| format!("failed to read input: {e}"))?;
                    StepSubmission::SkipMicrophone
                } else {
                    return Err("microphone verification required but STT backend unavailable".to_string());
                }
            }
            ChallengeStep::ExternalProof {
                provider,
                requirement,
                challenge_nonce,
                ..
            } => {
                return Err(format!(
                    "external smartwatch proof required ({provider:?} / {requirement:?}, nonce={challenge_nonce})"
                ));
            }
        };

        match call_pipe(
            pipe_name,
            Request::AdvanceChallengeStep {
                session_id: session.session_id.clone(),
                submission,
            },
        )? {
            Response::ChallengeSessionUpdate(next) => {
                if let Some(notice) = &next.notice {
                    println!("Note: {notice}");
                }
                session = next;
            }
            Response::TokenIssued(issued) => return Ok(issued.token),
            Response::Error { code, message } if code == "challenge_failed" => {
                println!("Try again: {message}");
            }
            Response::Error { code, message } => return Err(format!("[{code}] {message}")),
            other => return Err(format!("unexpected response: {other:?}")),
        }
    }
}

fn main() {
    let (pipe_name, cmd) = match parse_args() {
        Ok(parsed) => parsed,
        Err(msg) if msg == "USAGE" => {
            print_usage();
            return;
        }
        Err(msg) => {
            eprintln!("Error: {msg}\n");
            print_usage();
            std::process::exit(2);
        }
    };

    let result = match cmd {
        Command::Status => call_pipe(&pipe_name, Request::Status).map(|resp| match resp {
            Response::Status(st) => {
                println!("Mode:              {} (dry_run={})", st.mode, st.dry_run);
                println!("Paused:            {}", st.paused);
                if let Some(until) = st.paused_until {
                    println!("Paused until:      {until} (unix epoch)");
                }
                println!("Blocked domains:   {}", st.blocked_count);
                for d in &st.blocked_domains {
                    println!("  - {d}");
                }
                println!("Blocked keywords:  {}", st.blocked_keywords.len());
                let visible_paths: Vec<&String> = st
                    .blocked_url_paths
                    .iter()
                    .filter(|p| !is_hidden_default_url_path(p))
                    .collect();
                println!("Blocked URL paths: {}", visible_paths.len());
                for p in visible_paths {
                    println!("  - {p}");
                }
                if !st.url_policy_status.is_empty() {
                    println!("URL policy status: {}", st.url_policy_status);
                }
                println!("Config HMAC valid: {}", st.config_hmac_valid);
                if let Some(sd) = &st.active_stand_down {
                    println!("Stand-down state:  {sd}");
                }
                println!("Hosts target:      {}", st.hosts_target);
                println!("Hosts status:      {}", st.hosts_status);
                println!("DoH status:        {}", st.doh_status);
                if !st.safesearch_status.is_empty() {
                    println!("SafeSearch status: {}", st.safesearch_status);
                }
                if !st.dns_filtering_status.is_empty() {
                    println!("DNS filtering:     {}", st.dns_filtering_status);
                }
                if !st.dns_servers.is_empty() {
                    println!("DNS servers:       {}", st.dns_servers.join(", "));
                }
                for warn in &st.dns_warnings {
                    println!("DNS warning:       {warn}");
                }
                if st.steam_running {
                    println!("Steam watcher:     running (pids={:?})", st.steam_pids);
                } else {
                    println!("Steam watcher:     not running");
                }
                println!("Steam hook:        {}", st.steam_policy_status);
                if !st.steam_cef_status.is_empty() {
                    println!(
                        "Steam CEF:         {} (port={}, reachable={}, redirects={})",
                        st.steam_cef_status,
                        st.steam_cef_port,
                        st.steam_cef_reachable,
                        st.steam_cef_redirects
                    );
                }
                if !st.youtube_guard_status.is_empty() {
                    println!(
                        "YouTube AI Guard:  {} (enabled={}, ready={}, checked={}, unproductive={}, allowed={}, errors={})",
                        st.youtube_guard_status,
                        st.youtube_guard_enabled,
                        st.youtube_guard_ready,
                        st.youtube_guard_checked,
                        st.youtube_guard_blocked,
                        st.youtube_guard_allowed,
                        st.youtube_guard_errors
                    );
                    let (used, blocking, rem) = st.youtube_budget.effective_at(unix_now_secs());
                    let reset_info = match rem {
                        Some(r) => format!(
                            "resets in {}",
                            YoutubeBudgetStatus::format_duration_hh_mm(r)
                        ),
                        None => "idle, window=6h".to_string(),
                    };
                    println!(
                        "YouTube Watch:     {} / {} (blocking_active={blocking}, {reset_info})",
                        YoutubeBudgetStatus::format_duration_mm_ss(used),
                        YoutubeBudgetStatus::format_duration_mm_ss(st.youtube_budget.limit_secs)
                    );
                    if let Some(ov_id) = &st.youtube_budget.override_video_id {
                        if st
                            .youtube_budget
                            .is_video_overridden_at(ov_id, unix_now_secs())
                        {
                            println!("YouTube Override:  active for '{ov_id}'");
                        }
                    }
                    let (s_used, s_blocking, s_rem) =
                        st.steam_budget.effective_at(unix_now_secs());
                    let s_reset = match s_rem {
                        Some(r) => format!(
                            "resets in {}",
                            YoutubeBudgetStatus::format_duration_hh_mm(r)
                        ),
                        None => "idle, window=6h".to_string(),
                    };
                    let s_game = st
                        .steam_budget
                        .playing_game
                        .as_deref()
                        .unwrap_or("none");
                    println!(
                        "Steam Games:       {} / {} (playing={s_game}, blocking_active={s_blocking}, {s_reset})",
                        YoutubeBudgetStatus::format_duration_mm_ss(s_used),
                        YoutubeBudgetStatus::format_duration_mm_ss(st.steam_budget.limit_secs)
                    );
                }
                if !st.process_enforcer_status.is_empty() {
                    println!(
                        "Process guard:     {} (interval={}s, terminations={})",
                        st.process_enforcer_status,
                        st.process_interval_secs,
                        st.process_terminations
                    );
                }
                if let Some(last) = &st.last_terminated_process {
                    println!("Last terminated:   {last}");
                }
                if !st.tray_sentinel_status.is_empty() {
                    println!("Tray sentinel:     {}", st.tray_sentinel_status);
                }
                for alert in &st.heuristic_process_alerts {
                    println!("Heuristic alert:   {alert}");
                }
                if let Some(ts) = st.last_integrity_check {
                    println!(
                        "Integrity check:   last={} (interval={}s)",
                        ts, st.check_interval_secs
                    );
                }
                println!("Data dir:          {}", st.data_dir);
                Ok(())
            }
            Response::Error { code, message } => Err(format!("[{code}] {message}")),
            other => Err(format!("unexpected response: {other:?}")),
        }),
        Command::Add(domain) => {
            call_pipe(&pipe_name, Request::AddDomain { domain }).map(|resp| match resp {
                Response::DomainAdded {
                    domain,
                    total_blocked,
                } => {
                    println!("Added '{domain}'. Total blocked domains: {total_blocked}");
                    Ok(())
                }
                Response::Error { code, message } => Err(format!("[{code}] {message}")),
                other => Err(format!("unexpected response: {other:?}")),
            })
        }
        Command::AddPreset(name) => {
            let Some(domains) = preset_domains(&name) else {
                eprintln!("Error: unknown preset '{name}'. Available presets: tor");
                std::process::exit(2);
            };
            let list: Vec<String> = domains.iter().map(|s| (*s).to_string()).collect();
            call_pipe(
                &pipe_name,
                Request::ImportDomains {
                    domains: list,
                    max_domains: None,
                },
            )
            .map(|resp| match resp {
                Response::DomainsImported {
                    added,
                    duplicates,
                    total_blocked,
                    warning,
                    ..
                } => {
                    println!(
                        "Preset '{name}' applied: added={added}, already_blocked={duplicates}, total_blocked={total_blocked}"
                    );
                    if let Some(w) = warning {
                        println!("Warning: {w}");
                    }
                    Ok(())
                }
                Response::Error { code, message } => Err(format!("[{code}] {message}")),
                other => Err(format!("unexpected response: {other:?}")),
            })
        }
        Command::AddVariants { base, yes } => {
            let variants = match generate_tld_variants(&base) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("Error: {e}");
                    std::process::exit(2);
                }
            };
            println!("Preview TLD variants for '{base}' ({}):", variants.len());
            for v in &variants {
                println!("  - {v}");
            }
            if !yes {
                print!("Add these {} domains? [y/N]: ", variants.len());
                let _ = io::stdout().flush();
                let mut answer = String::new();
                if io::stdin().lock().read_line(&mut answer).is_err() {
                    eprintln!("Error: failed to read confirmation.");
                    std::process::exit(1);
                }
                let a = answer.trim().to_ascii_lowercase();
                if a != "y" && a != "yes" {
                    println!("Cancelled.");
                    return;
                }
            }
            call_pipe(
                &pipe_name,
                Request::ImportDomains {
                    domains: variants,
                    max_domains: None,
                },
            )
            .map(|resp| match resp {
                Response::DomainsImported {
                    added,
                    duplicates,
                    total_blocked,
                    warning,
                    ..
                } => {
                    println!(
                        "Variants applied: added={added}, already_blocked={duplicates}, total_blocked={total_blocked}"
                    );
                    if let Some(w) = warning {
                        println!("Warning: {w}");
                    }
                    Ok(())
                }
                Response::Error { code, message } => Err(format!("[{code}] {message}")),
                other => Err(format!("unexpected response: {other:?}")),
            })
        }
        Command::Remove(domain) => {
            obtain_unlock_token(
                &pipe_name,
                ProtectedAction::RemoveDomain {
                    domain: domain.clone(),
                },
            )
            .and_then(|token| call_pipe(&pipe_name, Request::RemoveDomain { domain, token }))
            .map(|resp| match resp {
                Response::DomainRemoved {
                    domain,
                    total_blocked,
                } => {
                    println!("Removed '{domain}'. Total blocked domains: {total_blocked}");
                    Ok(())
                }
                Response::Error { code, message } => Err(format!("[{code}] {message}")),
                other => Err(format!("unexpected response: {other:?}")),
            })
        }
        Command::ImportList { path, max_domains } => {
            let existing: BTreeSet<String> = match call_pipe(&pipe_name, Request::Status) {
                Ok(Response::Status(st)) => st.blocked_domains.into_iter().collect(),
                Ok(Response::Error { code, message }) => {
                    eprintln!("Error: [{code}] {message}");
                    std::process::exit(1);
                }
                Ok(other) => {
                    eprintln!("Error: unexpected response: {other:?}");
                    std::process::exit(1);
                }
                Err(e) => {
                    eprintln!("Error: {e}");
                    std::process::exit(1);
                }
            };

            let file = match File::open(&path) {
                Ok(f) => f,
                Err(e) => {
                    eprintln!("Error: failed to open '{}': {e}", path.display());
                    std::process::exit(1);
                }
            };
            let parsed = match parse_import_stream(BufReader::new(file), &existing, max_domains) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("Error: failed to parse '{}': {e}", path.display());
                    std::process::exit(1);
                }
            };

            let mut total_added = 0usize;
            let mut total_dups = parsed.skipped_duplicates;
            let mut total_invalid = parsed.skipped_invalid;
            let mut total_capped = parsed.skipped_cap;
            let mut total_blocked = existing.len();
            let mut warning = parsed.warning;

            for chunk in parsed.new_domains.chunks(IMPORT_CHUNK_SIZE) {
                match call_pipe(
                    &pipe_name,
                    Request::ImportDomains {
                        domains: chunk.to_vec(),
                        max_domains: Some(max_domains),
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
                    }
                    Ok(Response::Error { code, message }) => {
                        eprintln!("Error: [{code}] {message}");
                        std::process::exit(1);
                    }
                    Ok(other) => {
                        eprintln!("Error: unexpected response: {other:?}");
                        std::process::exit(1);
                    }
                    Err(e) => {
                        eprintln!("Error: {e}");
                        std::process::exit(1);
                    }
                }
            }

            println!(
                "Import complete: added={total_added}, duplicates={total_dups}, invalid={total_invalid}, capped={total_capped}, total_blocked={total_blocked}"
            );
            if let Some(w) = warning {
                println!("Warning: {w}");
            }
            Ok(Ok(()))
        }
        Command::Keywords => call_pipe(&pipe_name, Request::Status).map(|resp| match resp {
            Response::Status(st) => {
                println!("Blocked keywords ({}):", st.blocked_keywords.len());
                for k in &st.blocked_keywords {
                    println!("  - {k}");
                }
                Ok(())
            }
            Response::Error { code, message } => Err(format!("[{code}] {message}")),
            other => Err(format!("unexpected response: {other:?}")),
        }),
        Command::AddKeyword(keyword) => {
            call_pipe(&pipe_name, Request::AddKeyword { keyword }).map(|resp| match resp {
                Response::KeywordAdded {
                    keyword,
                    total_keywords,
                } => {
                    println!("Added keyword '{keyword}'. Total keywords: {total_keywords}");
                    Ok(())
                }
                Response::Error { code, message } => Err(format!("[{code}] {message}")),
                other => Err(format!("unexpected response: {other:?}")),
            })
        }
        Command::RemoveKeyword(keyword) => obtain_unlock_token(
            &pipe_name,
            ProtectedAction::RemoveKeyword {
                keyword: keyword.clone(),
            },
        )
        .and_then(|token| call_pipe(&pipe_name, Request::RemoveKeyword { keyword, token }))
        .map(|resp| match resp {
            Response::KeywordRemoved {
                keyword,
                total_keywords,
            } => {
                println!("Removed keyword '{keyword}'. Total keywords: {total_keywords}");
                Ok(())
            }
            Response::Error { code, message } => Err(format!("[{code}] {message}")),
            other => Err(format!("unexpected response: {other:?}")),
        }),
        Command::UrlBlockList => call_pipe(&pipe_name, Request::Status).map(|resp| match resp {
            Response::Status(st) => {
                let visible_paths: Vec<&String> = st
                    .blocked_url_paths
                    .iter()
                    .filter(|p| !is_hidden_default_url_path(p))
                    .collect();
                println!("Blocked URL paths ({}):", visible_paths.len());
                for p in visible_paths {
                    println!("  - {p}");
                }
                if !st.url_policy_status.is_empty() {
                    println!("Policy status: {}", st.url_policy_status);
                }
                Ok(())
            }
            Response::Error { code, message } => Err(format!("[{code}] {message}")),
            other => Err(format!("unexpected response: {other:?}")),
        }),
        Command::UrlBlockAdd(url_path) => {
            call_pipe(&pipe_name, Request::AddUrlPath { url_path }).map(|resp| match resp {
                Response::UrlPathAdded {
                    url_path,
                    total_url_paths,
                } => {
                    println!("Added URL path '{url_path}'. Total URL paths: {total_url_paths}");
                    println!("Note: verify Vivaldi URLBlocklist support at vivaldi://policy");
                    Ok(())
                }
                Response::Error { code, message } => Err(format!("[{code}] {message}")),
                other => Err(format!("unexpected response: {other:?}")),
            })
        }
        Command::UrlBlockRemove(url_path) => obtain_unlock_token(
            &pipe_name,
            ProtectedAction::RemoveUrlPath {
                url_path: url_path.clone(),
            },
        )
        .and_then(|token| call_pipe(&pipe_name, Request::RemoveUrlPath { url_path, token }))
        .map(|resp| match resp {
            Response::UrlPathRemoved {
                url_path,
                total_url_paths,
            } => {
                println!("Removed URL path '{url_path}'. Total URL paths: {total_url_paths}");
                Ok(())
            }
            Response::Error { code, message } => Err(format!("[{code}] {message}")),
            other => Err(format!("unexpected response: {other:?}")),
        }),
        Command::UrlBlockPreset(name) => {
            if !name.trim().eq_ignore_ascii_case("steam") {
                eprintln!("Error: unknown url-block preset '{name}'. Available: steam");
                std::process::exit(2);
            }
            for entry in STEAM_URL_PATH_PRESET {
                match call_pipe(
                    &pipe_name,
                    Request::AddUrlPath {
                        url_path: (*entry).to_string(),
                    },
                ) {
                    Ok(Response::UrlPathAdded {
                        url_path,
                        total_url_paths,
                    }) => println!("Added URL path '{url_path}' (total={total_url_paths})"),
                    Ok(Response::Error { code, message }) => {
                        eprintln!("Error: [{code}] {message}");
                        std::process::exit(1);
                    }
                    Ok(other) => {
                        eprintln!("Error: unexpected response: {other:?}");
                        std::process::exit(1);
                    }
                    Err(e) => {
                        eprintln!("Error: {e}");
                        std::process::exit(1);
                    }
                }
            }
            println!("Note: verify Vivaldi URLBlocklist support at vivaldi://policy");
            Ok(Ok(()))
        }
        Command::YoutubeCheck(raw) => match parse_youtube_video_id_or_url(&raw) {
            Ok(video_id) => call_pipe(&pipe_name, Request::EvaluateYoutubeVideo { video_id }).map(
                |resp| match resp {
                    Response::YoutubeVerdict(rec) => {
                        let verdict = if rec.block { "UNPRODUCTIVE" } else { "ALLOW" };
                        println!("Verdict:  {verdict} ({})", rec.video_id);
                        if let Some(title) = &rec.title {
                            println!("Title:    {title}");
                        }
                        if let Some(ch) = &rec.channel_name {
                            println!("Channel:  {ch}");
                        }
                        if let Some(p) = rec.prob_percent() {
                            println!("Prob:     {p:.2}% unproductive");
                        }
                        println!("Reason:   {}", rec.reason);
                        println!("Cached:   {}", rec.cached);
                        if let Some(code) = rec.error_code {
                            println!(
                                "Error:    [{code}] {}",
                                rec.error_message.as_deref().unwrap_or("")
                            );
                        } else if let Some(msg) = &rec.error_message {
                            println!("Note:     {msg}");
                        }
                        Ok(())
                    }
                    Response::Error { code, message } => Err(format!("[{code}] {message}")),
                    other => Err(format!("unexpected response: {other:?}")),
                },
            ),
            Err(msg) => Ok(Err(msg)),
        },
        Command::YoutubeOverride(raw) => match parse_youtube_video_id_or_url(&raw) {
            Ok(video_id) => {
                call_pipe(&pipe_name, Request::ActivateYoutubeOverride { video_id }).map(|resp| {
                    match resp {
                        Response::YoutubeOverrideActivated { message, .. } => {
                            println!("{message}");
                            Ok(())
                        }
                        Response::Error { code, message } => Err(format!("[{code}] {message}")),
                        other => Err(format!("unexpected response: {other:?}")),
                    }
                })
            }
            Err(msg) => Ok(Err(msg)),
        },
        Command::SteamOverride => {
            call_pipe(&pipe_name, Request::ActivateSteamOverride).map(|resp| match resp {
                Response::SteamOverrideActivated { message, .. } => {
                    println!("{message}");
                    Ok(())
                }
                Response::Error { code, message } => Err(format!("[{code}] {message}")),
                other => Err(format!("unexpected response: {other:?}")),
            })
        }
        Command::YoutubeGuardSet(enabled) => {
            let token_res = if enabled {
                Ok(None)
            } else {
                obtain_unlock_token(&pipe_name, ProtectedAction::DisableYoutubeGuard).map(Some)
            };
            token_res
                .and_then(|token| {
                    call_pipe(&pipe_name, Request::SetYoutubeGuardEnabled { enabled, token })
                })
                .map(|resp| match resp {
                    Response::YoutubeGuardUpdated { enabled } => {
                        println!(
                            "YouTube AI Guard is now {}.",
                            if enabled { "ENABLED" } else { "DISABLED" }
                        );
                        Ok(())
                    }
                    Response::Error { code, message } => Err(format!("[{code}] {message}")),
                    other => Err(format!("unexpected response: {other:?}")),
                })
        }
        Command::Pause(minutes) => obtain_unlock_token(&pipe_name, ProtectedAction::Pause { minutes })
            .and_then(|token| call_pipe(&pipe_name, Request::Pause { minutes, token }))
            .map(|resp| match resp {
                Response::Paused {
                    paused_until,
                    stand_down_file,
                } => {
                    println!("Paused until {paused_until} (unix epoch).");
                    println!("Signed stand-down state: {stand_down_file}");
                    Ok(())
                }
                Response::Error { code, message } => Err(format!("[{code}] {message}")),
                other => Err(format!("unexpected response: {other:?}")),
            }),
        Command::UninstallToken => obtain_unlock_token(&pipe_name, ProtectedAction::Uninstall)
            .and_then(|token| call_pipe(&pipe_name, Request::UninstallToken { token }))
            .map(|resp| match resp {
                Response::UninstallAuthorized {
                    stand_down_file,
                    expires_at,
                    nonce,
                } => {
                    println!("Uninstall stand-down authorized.");
                    println!("  Nonce:      {nonce}");
                    println!("  Expires at: {expires_at} (unix epoch)");
                    println!("  State file: {stand_down_file}");
                    Ok(())
                }
                Response::Error { code, message } => Err(format!("[{code}] {message}")),
                other => Err(format!("unexpected response: {other:?}")),
            }),
    };

    if let Err(err) = result.and_then(|inner| inner) {
        eprintln!("Error: {err}");
        std::process::exit(1);
    }
}
