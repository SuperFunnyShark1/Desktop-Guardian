use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn find_rc_exe() -> Option<PathBuf> {
    if let Ok(output) = Command::new("where.exe").arg("rc.exe").output() {
        if output.status.success() {
            if let Some(first) = String::from_utf8_lossy(&output.stdout).lines().next() {
                let p = PathBuf::from(first.trim());
                if p.exists() {
                    return Some(p);
                }
            }
        }
    }

    // Fallback search inside standard Windows 10/11 SDK locations.
    let kits_bin = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    if kits_bin.is_dir() {
        if let Ok(entries) = fs::read_dir(kits_bin) {
            let mut versions: Vec<PathBuf> = entries
                .filter_map(Result::ok)
                .map(|e| e.path().join("x64").join("rc.exe"))
                .filter(|p| p.exists())
                .collect();
            versions.sort();
            return versions.pop();
        }
    }
    None
}

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let ico_path = manifest_dir
        .join("..")
        .join("..")
        .join("assets")
        .join("app_icon.ico")
        .canonicalize()
        .expect("assets/app_icon.ico must exist");

    println!("cargo:rerun-if-changed={}", ico_path.display());

    let Some(rc_exe) = find_rc_exe() else {
        println!("cargo:warning=rc.exe not found; guard-tray.exe will build without embedded Explorer icon resource");
        return;
    };

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let rc_file = out_dir.join("app_icon.rc");
    let res_file = out_dir.join("app_icon.res");

    // Strip Windows extended-length prefix (\\?\) which rc.exe does not accept.
    let ico_str = ico_path
        .display()
        .to_string()
        .strip_prefix(r"\\?\")
        .unwrap_or(&ico_path.display().to_string())
        .replace('\\', r"\\");
    let rc_contents = format!("1 ICON \"{ico_str}\"\n");
    fs::write(&rc_file, rc_contents).expect("failed to write app_icon.rc");

    let status = Command::new(&rc_exe)
        .args(["/nologo", "/fo"])
        .arg(&res_file)
        .arg(&rc_file)
        .status()
        .expect("failed to invoke rc.exe");

    if !status.success() {
        panic!("rc.exe failed with status {status}");
    }

    println!("cargo:rustc-link-arg-bins={}", res_file.display());
}
