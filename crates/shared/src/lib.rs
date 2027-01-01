/// `true` when compiled with `--features shared/final-user` (strips all
/// developer/test UI buttons, `DevSkipStep` bypasses, and dev CLI flags).
pub const IS_FINAL_USER_BUILD: bool = cfg!(feature = "final-user");

pub mod challenge;
pub mod domain;
pub mod ext_install;
pub mod hmac_util;
pub mod hosts;
pub mod ipc;
pub mod keywords;
pub mod list_import;
#[cfg(windows)]
pub mod pipe;
pub mod quote_challenge;
pub mod schema;
pub mod service_info;
pub mod speech_verify;
pub mod steam_budget;
pub mod subtitles;
pub mod url_path;
pub mod youtube;
