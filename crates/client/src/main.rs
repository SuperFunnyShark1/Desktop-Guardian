use std::io::{self, BufRead, Write};

use shared::challenge::ProtectedAction;
use shared::ipc::{Request, RequestEnvelope, Response, DEFAULT_PIPE_NAME};
use shared::pipe::send_request;

enum Command {
    Status,
    Add(String),
    Remove(String),
    Pause(u32),
    UninstallToken,
}

fn parse_args() -> Result<(String, Command), String> {
    let mut pipe_name = DEFAULT_PIPE_NAME.to_string();
    let mut positional = Vec::new();

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--pipe" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--pipe requires a pipe name".to_string())?;
                pipe_name = val;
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
        "remove" => {
            if positional.len() != 2 {
                return Err("usage: guard-client remove <domain>".to_string());
            }
            Command::Remove(positional[1].clone())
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
    println!("  guard-client [--pipe <name>] remove <domain>");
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
    let prompt = match call_pipe(pipe_name, Request::RequestChallenge { action })? {
        Response::ChallengeIssued(p) => p,
        Response::Error { code, message } => return Err(format!("[{code}] {message}")),
        other => return Err(format!("unexpected response: {other:?}")),
    };

    if !prompt.title.is_empty() {
        println!("=== {} ===", prompt.title);
    }
    println!("{}", prompt.prompt);
    if prompt.min_seconds > 0 {
        println!("(Minimum reflection timer: {} second(s))", prompt.min_seconds);
    }
    print!("Response: ");
    io::stdout().flush().map_err(|e| e.to_string())?;

    let mut line = String::new();
    io::stdin()
        .lock()
        .read_line(&mut line)
        .map_err(|e| format!("failed to read challenge response: {e}"))?;

    loop {
        match call_pipe(
            pipe_name,
            Request::VerifyChallenge {
                challenge_id: prompt.challenge_id.clone(),
                response: line.clone(),
            },
        )? {
            Response::TokenIssued(issued) => return Ok(issued.token),
            Response::Error { code, message }
                if code == "challenge_failed" && message.starts_with("please wait ") =>
            {
                println!("{message}");
                print!("Press Enter when ready to retry: ");
                io::stdout().flush().map_err(|e| e.to_string())?;
                let mut _dummy = String::new();
                io::stdin()
                    .lock()
                    .read_line(&mut _dummy)
                    .map_err(|e| format!("failed to wait for retry: {e}"))?;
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
                println!("Config HMAC valid: {}", st.config_hmac_valid);
                if let Some(sd) = &st.active_stand_down {
                    println!("Stand-down state:  {sd}");
                }
                println!("Hosts target:      {}", st.hosts_target);
                println!("Hosts status:      {}", st.hosts_status);
                println!("DoH status:        {}", st.doh_status);
                if st.steam_running {
                    println!("Steam watcher:     running (pids={:?})", st.steam_pids);
                } else {
                    println!("Steam watcher:     not running");
                }
                println!("Steam hook:        {}", st.steam_policy_status);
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
