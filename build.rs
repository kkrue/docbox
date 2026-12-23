// Windows only: give docbox.exe its icon, version details and manifest.
fn main() {
    println!("cargo:rerun-if-changed=packaging/icon.ico");
    println!("cargo:rerun-if-changed=packaging/docbox.exe.manifest");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("packaging/icon.ico")
            .set_manifest_file("packaging/docbox.exe.manifest")
            .set("ProductName", "DocBox")
            .set("FileDescription", "DocBox")
            .set("CompanyName", "DocBox")
            .set("LegalCopyright", "DocBox");
        if let Err(e) = res.compile() {
            panic!("couldn't add the Windows icon and details: {e}");
        }
    }
}
