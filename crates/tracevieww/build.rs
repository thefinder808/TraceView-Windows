//! Embeds the launcher's resources: TraceView's manifest and icon, so a file
//! type registered for it shows TraceView's icon, and the version info
//! Explorer shows.

fn main() {
    println!("cargo:rerun-if-changed=../traceview/traceview.manifest");
    println!("cargo:rerun-if-changed=../traceview/traceview.ico");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_none() {
        return;
    }
    let here = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets the manifest folder");
    let mut resources = winresource::WindowsResource::new();
    resources
        .set_manifest_file(&format!(r"{here}\..\traceview\traceview.manifest"))
        .set_icon(&format!(r"{here}\..\traceview\traceview.ico"))
        .set_language(0x0409)
        .set("ProductName", "TraceView")
        .set("FileDescription", "TraceView")
        .set("CompanyName", "Nathaniel Graham")
        .set("LegalCopyright", "Copyright © 2026 Nathaniel Graham")
        .set("OriginalFilename", "tracevieww.exe")
        .set("InternalName", "tracevieww");
    resources
        .compile_for("tracevieww")
        .expect("resources should compile, which needs the Windows SDK's rc.exe");
}
