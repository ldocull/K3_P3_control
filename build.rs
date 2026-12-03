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

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=wr9r.ico");

    #[cfg(windows)]
    {
        if std::path::Path::new("wr9r.ico").exists() {
            let mut res = winres::WindowsResource::new();
            res.set_icon("wr9r.ico");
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
