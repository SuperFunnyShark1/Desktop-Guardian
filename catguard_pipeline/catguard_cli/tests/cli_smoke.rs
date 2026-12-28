use std::path::PathBuf;
use std::process::Command;

fn cli_bin() -> &'static str {
    env!("CARGO_BIN_EXE_catguard_cli")
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}

#[test]
fn cli_check_bundle_succeeds_and_bad_bundle_fails() {
    let ok = Command::new(cli_bin())
        .args(["check-bundle", "--bundle"])
        .arg(repo_root().join("tests/fixtures/mock_bundle"))
        .output()
        .expect("run check-bundle");
    assert_eq!(ok.status.code(), Some(0), "stderr: {}", String::from_utf8_lossy(&ok.stderr));
    let json: serde_json::Value = serde_json::from_slice(&ok.stdout).expect("valid json from check-bundle");
    assert_eq!(json["status"], "ok");
    assert!(!json["bundle_version"].as_str().unwrap_or("").trim().is_empty());

    let bad = Command::new(cli_bin())
        .args(["check-bundle", "--bundle", "nonexistent_dir_xyz"])
        .output()
        .expect("run check-bundle bad");
    assert_eq!(bad.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&bad.stderr).contains("2001"));
}

#[test]
fn cli_test_rules_matches_fuzzy_and_skips_short_word_false_friends() {
    let hit = Command::new(cli_bin())
        .args(["test-rules", "--rules"])
        .arg(repo_root().join("bundle/rules.toml"))
        .args(["--title", "ashtma attack first aid"])
        .output()
        .expect("run test-rules hit");
    assert_eq!(hit.status.code(), Some(0));
    let json: serde_json::Value = serde_json::from_slice(&hit.stdout).unwrap();
    assert!(!json["tier1_match"].is_null());

    let miss = Command::new(cli_bin())
        .args(["test-rules", "--rules"])
        .arg(repo_root().join("bundle/rules.toml"))
        .args(["--title", "get your pet ready"])
        .output()
        .expect("run test-rules miss");
    assert_eq!(miss.status.code(), Some(0));
    let json_miss: serde_json::Value = serde_json::from_slice(&miss.stdout).unwrap();
    assert!(json_miss["tier1_match"].is_null());
}

#[test]
fn cli_eval_debug_exit_codes_allow_and_block() {
    let bundle = repo_root().join("tests/fixtures/mock_bundle");

    // Tier-1 allowlist -> exit 0
    let allow = Command::new(cli_bin())
        .args(["eval", "--bundle"])
        .arg(&bundle)
        .args([
            "--video-id",
            "v_allow",
            "--title",
            "first aid emergency",
            "--mock-text-logit",
            "5.0",
            "--debug",
        ])
        .output()
        .expect("run eval allow");
    assert_eq!(allow.status.code(), Some(0), "stderr: {}", String::from_utf8_lossy(&allow.stderr));
    let allow_json: serde_json::Value = serde_json::from_slice(&allow.stdout).unwrap();
    assert_eq!(allow_json["block"], false);

    // High mock text logit -> exit 1 (block)
    let block = Command::new(cli_bin())
        .args(["eval", "--bundle"])
        .arg(&bundle)
        .args([
            "--video-id",
            "v_block",
            "--title",
            "funny cat memes",
            "--mock-text-logit",
            "3.0",
            "--debug",
        ])
        .output()
        .expect("run eval block");
    assert_eq!(block.status.code(), Some(1), "stderr: {}", String::from_utf8_lossy(&block.stderr));
    let block_json: serde_json::Value = serde_json::from_slice(&block.stdout).unwrap();
    assert_eq!(block_json["block"], true);
}

#[test]
fn cli_override_appends_jsonl() {
    let log_path = std::env::temp_dir().join(format!("catguard_cli_ov_{}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&log_path);

    let out = Command::new(cli_bin())
        .args(["override", "--log"])
        .arg(&log_path)
        .args([
            "--video-id",
            "abc123",
            "--predicted-block",
            "true",
            "--user-block",
            "false",
            "--note",
            "should allow",
        ])
        .output()
        .expect("run override");
    assert_eq!(out.status.code(), Some(0), "stderr: {}", String::from_utf8_lossy(&out.stderr));

    let content = std::fs::read_to_string(&log_path).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(content.trim()).unwrap();
    assert_eq!(parsed["video_id"], "abc123");
    assert_eq!(parsed["predicted_block"], true);
    assert_eq!(parsed["user_block"], false);
    let _ = std::fs::remove_file(&log_path);
}
