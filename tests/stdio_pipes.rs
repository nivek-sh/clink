use std::io::Write;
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

    // Verify redirected stdin + stderr work cleanly when spawned like an MCP host.
    let mut child = Command::new(bin)
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn clink mcp");

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n");
    }

    let mcp_out = child
        .wait_with_output()
        .expect("failed waiting for clink mcp");
    let stderr = String::from_utf8_lossy(&mcp_out.stderr);
    assert!(
        stderr.contains("MCP server is not implemented yet"),
        "unexpected stderr from clink mcp: {stderr:?}"
    );
}
