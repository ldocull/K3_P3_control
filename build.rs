// Build script: embeds the application icon / version info into the Windows
// executable. On non-Windows targets this is a no-op.
//
// Requires in Cargo.toml:
//
//   [target.'cfg(windows)'.build-dependencies]
//   winres = "0.1"
//
// The icon is expected at the project root: ./wr9r.ico
// (src/main.rs also embeds it for the window icon via include_bytes!("../wr9r.ico")).

/// The app version, from the GitHub release tags:
///  1. a tag build on GitHub Actions: the tag itself (e.g. "v1.9.1"); its checkout has
///     no tags, so it comes from GITHUB_REF_NAME
///  2. a local build: `git describe --tags`, e.g. "v1.9.1", or "v1.9.1-3-gabc1234" for
///     the 3rd commit after that tag
///  3. no git: "v" + the Cargo.toml version
fn app_version() -> String {
    if std::env::var("GITHUB_REF_TYPE").as_deref() == Ok("tag") {
        if let Ok(tag) = std::env::var("GITHUB_REF_NAME") {
            return tag;
        }
    }
    let described = std::process::Command::new("git")
        .args(["describe", "--tags", "--always"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| s.starts_with('v'));
    described.unwrap_or_else(|| format!("v{}", std::env::var("CARGO_PKG_VERSION").unwrap()))
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=wr9r.ico");
    // Re-work out the version when the commit or the tags change
    println!("cargo:rerun-if-changed=.git/HEAD");
    println!("cargo:rerun-if-changed=.git/refs/heads");
    println!("cargo:rerun-if-changed=.git/refs/tags");
    println!("cargo:rerun-if-changed=.git/packed-refs");
    println!("cargo:rerun-if-env-changed=GITHUB_REF_NAME");

    let version = app_version();
    println!("cargo:rustc-env=APP_VERSION={}", version);

    #[cfg(windows)]
    {
        if std::path::Path::new("wr9r.ico").exists() {
            let mut res = winres::WindowsResource::new();
            res.set_icon("wr9r.ico");
            res.set("ProductVersion", &version);
            res.set("ProductName", "K3 P3 Control Application");
            res.set("FileDescription", "Elecraft K3/P3 Control");
            res.set("CompanyName", "WR9R");
            res.set("LegalCopyright", "Larry O'Cull");
            if let Err(e) = res.compile() {
                println!("cargo:warning=Failed to embed Windows resources: {}", e);
            }
        } else {
            println!("cargo:warning=wr9r.ico not found; skipping Windows icon embedding");
        }
    }
}
