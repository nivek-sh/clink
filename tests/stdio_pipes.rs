use std::process::{Command, Stdio};

#[test]
fn windows_subsystem_binary_preserves_piped_stdout_and_stderr() {
    let bin = env!("CARGO_BIN_EXE_clink");

    // Verify redirected stdout works even when compiled with `windows_subsystem = "windows"`.
    let version_out = Command::new(bin)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("failed to spawn clink --version");

    assert!(version_out.status.success());
    let stdout = String::from_utf8_lossy(&version_out.stdout);
    assert!(
        stdout.starts_with("clink "),
        "unexpected stdout from clink --version: {stdout:?}"
    );

    // Verify `clink mcp` keeps stdout completely clean and writes diagnostics only to stderr
    // when stdin closes before the MCP initialize handshake.
    let mcp_out = Command::new(bin)
        .arg("mcp")
        .env("CLINK_NO_AUTOSTART", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("failed to spawn clink mcp");

    assert!(!mcp_out.status.success());
    assert!(
        mcp_out.stdout.is_empty(),
        "clink mcp wrote unexpected bytes to stdout: {:?}",
        String::from_utf8_lossy(&mcp_out.stdout)
    );
    let stderr = String::from_utf8_lossy(&mcp_out.stderr);
    assert!(
        stderr.contains("initialize"),
        "expected initialize diagnostic on stderr, got: {stderr:?}"
    );
}
