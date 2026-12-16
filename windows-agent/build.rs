//! Stamps the Windows exe's version resource. SignPath checks ProductName and ProductVersion
//! against its metadata restrictions, so both come from here on every build.

fn main() {
    println!("cargo:rerun-if-env-changed=LITEBRIDGE_ENGINE");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("desktop.bin");
    if let Some(engine) = std::env::var_os("LITEBRIDGE_ENGINE") {
        println!("cargo:rerun-if-changed={}", engine.to_string_lossy());
        std::fs::copy(engine, out).expect("bundle hub engine");
    } else {
        std::fs::write(out, b"").unwrap();
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let version = env!("CARGO_PKG_VERSION");
    let mut res = winresource::WindowsResource::new();
    res.set("ProductName", "LiteBridge")
        .set("FileDescription", "LiteBridge")
        .set("CompanyName", "hongmono")
        .set(
            "LegalCopyright",
            "Copyright (c) 2026 hongmono. GPL-3.0-or-later",
        )
        .set("OriginalFilename", "litebridge.exe")
        .set("InternalName", "litebridge")
        .set("ProductVersion", version)
        .set("FileVersion", version);
    res.compile().expect("Windows version resource");
}
