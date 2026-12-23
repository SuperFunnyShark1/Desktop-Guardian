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

fn rc_escape_path(path: &Path) -> String {
    let raw = path.display().to_string();
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    stripped.replace('\\', r"\\")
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
    let app_manifest = manifest_dir
        .join("app.manifest")
        .canonicalize()
        .expect("crates/tray/app.manifest must exist");

    println!("cargo:rerun-if-changed={}", ico_path.display());
    println!("cargo:rerun-if-changed={}", app_manifest.display());

    let Some(rc_exe) = find_rc_exe() else {
        println!("cargo:warning=rc.exe not found; guard-tray.exe will build without embedded icon/manifest resources");
        return;
    };

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let rc_file = out_dir.join("app_resources.rc");
    let res_file = out_dir.join("app_resources.res");

    // Resource ID 1 = icon; Resource ID 1 type 24 (RT_MANIFEST) = CREATEPROCESS_MANIFEST_RESOURCE_ID.
    let rc_contents = format!(
        "1 ICON \"{}\"\n1 24 \"{}\"\n",
        rc_escape_path(&ico_path),
        rc_escape_path(&app_manifest)
    );
    fs::write(&rc_file, rc_contents).expect("failed to write app_resources.rc");

    let status = Command::new(&rc_exe)
        .args(["/nologo", "/fo"])
        .arg(&res_file)
        .arg(&rc_file)
        .status()
        .expect("failed to invoke rc.exe");

    if !status.success() {
        panic!("rc.exe failed with status {status}");
    }

    println!("cargo:rustc-link-arg-bins=/MANIFEST:NO");
    println!("cargo:rustc-link-arg-bins={}", res_file.display());
}
