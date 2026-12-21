//! Stamps the build with the commit it was made from, for `respot -version`.

use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn main() {
    let rev = git(&["rev-parse", "HEAD"]).unwrap_or_default();
    let dirty =
        git(&["status", "--porcelain", "--untracked-files=no"]).is_some_and(|s| !s.is_empty());
    let tag = git(&["describe", "--tags", "--exact-match", "HEAD"]).unwrap_or_default();

    println!("cargo:rustc-env=RESPOT_GIT_REV={rev}");
    println!("cargo:rustc-env=RESPOT_GIT_DIRTY={dirty}");
    println!("cargo:rustc-env=RESPOT_GIT_TAG={tag}");
    println!("cargo:rerun-if-changed=.git/HEAD");
    println!("cargo:rerun-if-changed=.git/index");
    println!("cargo:rerun-if-changed=build.rs");
}
