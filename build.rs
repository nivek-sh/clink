//! Embeds the executable's icon and version information on Windows.
//!
//! The application manifest (DPI awareness, common controls) is embedded by gpui.

use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/clink.ico");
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
            VALUE "FileDescription", "clink"
            VALUE "FileVersion", "{version}"
            VALUE "LegalCopyright", "MIT License"
            VALUE "OriginalFilename", "clink.exe"
            VALUE "ProductName", "clink"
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
