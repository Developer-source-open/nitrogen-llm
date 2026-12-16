use std::path::PathBuf;

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let ui_dir = manifest.join("ui");
    let dist_index = ui_dir.join("dist").join("index.html");

    println!("cargo:rerun-if-changed=ui/src");
    println!("cargo:rerun-if-changed=ui/style");
    println!("cargo:rerun-if-changed=ui/public");
    println!("cargo:rerun-if-changed=ui/index.html");
    println!("cargo:rerun-if-changed=ui/Cargo.toml");
    println!("cargo:rerun-if-changed=ui/Trunk.toml");
    println!("cargo:rerun-if-env-changed=NITROGEN_SKIP_UI_BUILD");

    if std::env::var("NITROGEN_SKIP_UI_BUILD").is_err() {
        // Use a separate target directory: the parent cargo process holds the workspace target lock.
        let target_dir = manifest.join("..").join("..").join("target").join("ui-build");
        let status = std::process::Command::new("trunk")
            .args(["build", "--release", "--dist", "dist"])
            .current_dir(&ui_dir)
            .env("CARGO_TARGET_DIR", &target_dir)
            .status();
        match status {
            Ok(code) if code.success() => {}
            Ok(code) => panic!("trunk build failed with status {code}. Install Trunk 0.22+ (cargo install trunk or brew install trunk)."),
            Err(err) => panic!("could not run `trunk` to build the UI ({err}). Install Trunk 0.22+ (cargo install trunk or brew install trunk), or set NITROGEN_SKIP_UI_BUILD=1 to use an existing dist."),
        }
    } else if !dist_index.exists() {
        panic!("NITROGEN_SKIP_UI_BUILD is set but crates/app/ui/dist/index.html does not exist; run `trunk build --release` in crates/app/ui first.");
    }

    tauri_build::build()
}
