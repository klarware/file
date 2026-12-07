use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/klar-file.ico");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let ico_path = manifest_dir.join("assets").join("klar-file.ico");
    let ico_str = ico_path.to_string_lossy().replace('\\', "/");

    let rc_path = out_dir.join("klar-file.rc");
    fs::write(&rc_path, format!("1 ICON \"{ico_str}\"\n")).expect("write .rc file");

    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_env == "msvc" {
        let Some(rc_exe) = find_windows_rc_exe() else {
            println!(
                "cargo:warning=rc.exe not found; building klar-file.exe without embedded icon"
            );
            return;
        };
        let res_path = out_dir.join("klar-file.res");
        let status = Command::new(&rc_exe)
            .args(["/nologo", "/fo"])
            .arg(&res_path)
            .arg(&rc_path)
            .status();
        match status {
            Ok(s) if s.success() => println!("cargo:rustc-link-arg-bins={}", res_path.display()),
            _ => println!(
                "cargo:warning=rc.exe failed to compile icon resource; building klar-file.exe without embedded icon"
            ),
        }
    } else {
        let obj_path = out_dir.join("klar-file-icon.o");
        let windres = if env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("x86") {
            "i686-w64-mingw32-windres"
        } else {
            "x86_64-w64-mingw32-windres"
        };
        let status = Command::new(windres)
            .arg(&rc_path)
            .arg("-O")
            .arg("coff")
            .arg("-o")
            .arg(&obj_path)
            .status()
            .or_else(|_| {
                Command::new("windres")
                    .arg(&rc_path)
                    .arg("-O")
                    .arg("coff")
                    .arg("-o")
                    .arg(&obj_path)
                    .status()
            });
        match status {
            Ok(s) if s.success() => println!("cargo:rustc-link-arg-bins={}", obj_path.display()),
            _ => println!(
                "cargo:warning=windres failed or not found; building klar-file.exe without embedded icon"
            ),
        }
    }
}

fn find_windows_rc_exe() -> Option<PathBuf> {
    if Command::new("rc.exe").arg("/?").output().is_ok() {
        return Some(PathBuf::from("rc.exe"));
    }

    let arch = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86") => "x86",
        Ok("aarch64") => "arm64",
        _ => "x64",
    };

    let kit_roots = [
        r"C:\Program Files (x86)\Windows Kits\10\bin",
        r"C:\Program Files\Windows Kits\10\bin",
    ];

    for root in kit_roots {
        let root_path = Path::new(root);
        let Ok(entries) = fs::read_dir(root_path) else {
            continue;
        };
        let mut versions: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        versions.sort();
        versions.reverse();

        for ver_dir in versions {
            let candidate = ver_dir.join(arch).join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }

        let direct = root_path.join(arch).join("rc.exe");
        if direct.is_file() {
            return Some(direct);
        }
    }

    None
}
