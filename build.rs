//! Gives the Windows program its icon and name.
fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-env-changed=EMBERSTREAM_SETUP_PAYLOAD");
    println!("cargo:rerun-if-env-changed=EMBERSTREAM_APP_SHA256");
    if std::env::var_os("CARGO_FEATURE_INSTALLER_UI").is_some() {
        let out =
            std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("setup-payload.exe");
        if let Some(payload) = std::env::var_os("EMBERSTREAM_SETUP_PAYLOAD") {
            println!(
                "cargo:rerun-if-changed={}",
                std::path::Path::new(&payload).display()
            );
            let sha = std::env::var("EMBERSTREAM_APP_SHA256")
                .expect("set EMBERSTREAM_APP_SHA256 to the application SHA-256");
            assert!(
                sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit()),
                "invalid application SHA-256"
            );
            std::fs::copy(payload, out).expect("copy setup payload");
            println!("cargo:rustc-env=EMBERSTREAM_APP_SHA256={sha}");
        } else {
            // A payload-free build is available for UI tests, but cannot install anything.
            std::fs::write(out, []).unwrap();
        }
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let version = std::env::var("CARGO_PKG_VERSION").unwrap();
    let numbers = version.replace('.', ",") + ",0";
    let icon = format!(
        "{}/assets/icon.ico",
        std::env::var("CARGO_MANIFEST_DIR")
            .unwrap()
            .replace('\\', "/")
    );
    let rc = format!(
        r#"1 ICON "{icon}"
1 VERSIONINFO
FILEVERSION {numbers}
PRODUCTVERSION {numbers}
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "FileDescription", "EmberStream"
      VALUE "ProductName", "EmberStream"
      VALUE "FileVersion", "{version}"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    );
    let path = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("app.rc");
    std::fs::write(&path, rc).unwrap();
    embed_resource::compile(&path, embed_resource::NONE)
        .manifest_optional()
        .unwrap();
}
