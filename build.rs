//! Embeds the release signing key, and on Windows the executable's icon and version information.
//!
//! The application manifest (DPI awareness, common controls) is embedded by gpui.

use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/clink.ico");
    println!("cargo:rerun-if-changed=keys/minisign.pub");
    embed_release_key();
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let variable = |name: &str| env::var(name).expect("set by Cargo");
    let icon = PathBuf::from(variable("CARGO_MANIFEST_DIR")).join("assets/clink.ico");
    let version = variable("CARGO_PKG_VERSION");
    let numeric_version = format!(
        "{},{},{},0",
        variable("CARGO_PKG_VERSION_MAJOR"),
        variable("CARGO_PKG_VERSION_MINOR"),
        variable("CARGO_PKG_VERSION_PATCH"),
    );
    let script = format!(
        r#"1 ICON "{icon}"
1 VERSIONINFO
FILEVERSION {numeric_version}
PRODUCTVERSION {numeric_version}
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904b0"
        BEGIN
            VALUE "FileDescription", "clink MCP"
            VALUE "FileVersion", "{version}"
            VALUE "LegalCopyright", "MIT License"
            VALUE "OriginalFilename", "clink.exe"
            VALUE "ProductName", "clink MCP"
            VALUE "ProductVersion", "{version}"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x409, 1200
    END
END
"#,
        icon = icon.display().to_string().replace('\\', "/"),
    );

    let script_path = PathBuf::from(variable("OUT_DIR")).join("clink-resources.rc");
    fs::write(&script_path, script).expect("failed to write the resource script");
    embed_resource::compile(&script_path, embed_resource::NONE)
        .manifest_optional()
        .expect("failed to compile the executable's resources");
}

/// Updates refuse releases whose checksums are not signed by this key (`keys/minisign.pub`).
fn embed_release_key() {
    let path = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("set by Cargo"))
        .join("keys/minisign.pub");
    let Ok(text) = fs::read_to_string(path) else {
        return;
    };
    // The file holds an "untrusted comment:" line, then the key itself.
    let key = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("untrusted comment:"))
        .expect("keys/minisign.pub has no key");
    println!("cargo:rustc-env=CLINK_RELEASE_PUBLIC_KEY={key}");
}
