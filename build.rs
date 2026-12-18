//! Записывает в сборку SHA коммита (`WIER_GIT_SHA`) и дату сборки (`WIER_BUILD_DATE`).
//! CI передаёт их переменными окружения; без CI SHA берётся из git, иначе "unknown".

use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn main() {
    println!("cargo:rerun-if-env-changed=WIER_GIT_SHA");
    println!("cargo:rerun-if-env-changed=WIER_BUILD_DATE");
    println!("cargo:rerun-if-changed=.git/HEAD");
    let sha = std::env::var("WIER_GIT_SHA")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let sha = git(&["rev-parse", "HEAD"])?;
            let dirty = git(&["status", "--porcelain"]).is_some_and(|s| !s.is_empty());
            Some(if dirty { format!("{sha}-dirty") } else { sha })
        })
        .unwrap_or_else(|| "unknown".into());
    let date = std::env::var("WIER_BUILD_DATE").unwrap_or_else(|_| "unknown".into());
    println!("cargo:rustc-env=WIER_GIT_SHA={sha}");
    println!("cargo:rustc-env=WIER_BUILD_DATE={date}");
}
