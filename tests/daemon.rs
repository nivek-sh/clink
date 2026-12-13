#![cfg(target_os = "windows")]
//! Runs the real `clink` binary as a daemon on an isolated pipe and config file.

use std::os::windows::io::AsRawHandle;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use clink::config::CONFIG_PATH_ENV;
use clink::ipc::{PIPE_NAME_ENV, send_request};
use clink::protocol::{AskRequest, AskResponse, IpcRequest, IpcResponse, OriginInfo};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::time::timeout;
use windows_sys::Win32::Foundation::{HWND, LPARAM};
use windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindowThreadProcessId, PostMessageW, WM_CLOSE,
};

const TIMEOUT: Duration = Duration::from_secs(15);

struct Sandbox {
    pipe: String,
    dir: PathBuf,
}

impl Sandbox {
    fn new(config: &str) -> Self {
        let id = uuid::Uuid::new_v4();
        let dir = std::env::temp_dir().join(format!("clink-daemon-e2e-{id}"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("config.toml"), config).unwrap();
        Self {
            pipe: format!(r"\\.\pipe\clink-daemon-e2e-{id}"),
            dir,
        }
    }

    fn clink(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_clink"));
        command
            .args(args)
            .env(PIPE_NAME_ENV, &self.pipe)
            .env(CONFIG_PATH_ENV, self.dir.join("config.toml"))
            .kill_on_drop(true);
        command
    }

    /// Wait until the daemon answers on this sandbox's pipe.
    async fn wait_until_ready(&self) {
        let ready = async {
            while send_request(&self.pipe, &IpcRequest::Ping, false)
                .await
                .is_err()
            {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        };
        timeout(TIMEOUT, ready).await.expect("daemon never started");
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Process id of the daemon serving `pipe`.
async fn daemon_pid(pipe: &str) -> u32 {
    let connect = async {
        loop {
            // Transiently busy while the daemon replaces the instance used by the last client.
            match std::fs::File::options().read(true).write(true).open(pipe) {
                Ok(client) => break client,
                Err(_) => tokio::time::sleep(Duration::from_millis(25)).await,
            }
        }
    };
    let client = timeout(TIMEOUT, connect).await.expect("pipe unavailable");
    let mut pid = 0;
    let ok = unsafe { GetNamedPipeServerProcessId(client.as_raw_handle(), &mut pid) };
    assert_ne!(ok, 0, "GetNamedPipeServerProcessId failed");
    pid
}

/// Find the hidden tray window owned by process `pid`.
fn tray_window(pid: u32) -> Option<isize> {
    unsafe extern "system" fn visit(hwnd: HWND, search: LPARAM) -> i32 {
        let search = unsafe { &mut *(search as *mut (u32, isize)) };
        let mut class = [0u16; 32];
        let mut owner = 0;
        let len = unsafe {
            GetWindowThreadProcessId(hwnd, &mut owner);
            GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32)
        };
        if owner == search.0 && String::from_utf16_lossy(&class[..len as usize]) == "clink-mcp-tray"
        {
            search.1 = hwnd as isize;
        }
        1
    }
    let mut search = (pid, 0);
    unsafe { EnumWindows(Some(visit), &mut search as *mut _ as LPARAM) };
    (search.1 != 0).then_some(search.1)
}

/// Ask a daemon to quit the same way the tray menu does, so its icon is removed cleanly.
async fn quit_daemon(pid: u32) {
    let find = async {
        loop {
            // The daemon starts listening shortly before its tray exists.
            match tray_window(pid) {
                Some(hwnd) => break hwnd,
                None => tokio::time::sleep(Duration::from_millis(25)).await,
            }
        }
    };
    let hwnd = timeout(TIMEOUT, find).await.expect("no tray window");
    unsafe { PostMessageW(hwnd as HWND, WM_CLOSE, 0, 0) };
}

#[tokio::test]
async fn daemon_is_single_instance_and_resolves_pending_questions_on_quit() {
    let sandbox = Sandbox::new("enabled = true\n");
    let mut daemon = sandbox.clink(&["--background"]).spawn().unwrap();
    sandbox.wait_until_ready().await;

    let second = timeout(TIMEOUT, sandbox.clink(&["--background"]).output())
        .await
        .expect("second instance should exit on its own")
        .unwrap();
    assert!(second.status.success());
    assert!(String::from_utf8_lossy(&second.stderr).contains("already running"));

    let pipe = sandbox.pipe.clone();
    let pending = tokio::spawn(async move {
        let request = IpcRequest::Ask(AskRequest {
            request_id: "pending".into(),
            question: "clink integration test".into(),
            options: vec![],
            allow_free_text: true,
            context: None,
            origin: OriginInfo::default(),
            wait_limit_ms: None,
        });
        send_request(&pipe, &request, false).await
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!pending.is_finished(), "ask must wait for the user");

    quit_daemon(daemon.id().unwrap()).await;

    let answer = timeout(TIMEOUT, pending).await.unwrap().unwrap().unwrap();
    assert_eq!(answer, IpcResponse::Ask(AskResponse::Disabled));
    let status = timeout(TIMEOUT, daemon.wait()).await.unwrap().unwrap();
    assert!(status.success());
}

/// `clink quit --restart` (used by updates) ends the daemon but tells waiting sessions to send
/// their questions again instead of giving up on them.
#[tokio::test]
async fn quit_for_a_restart_keeps_pending_questions() {
    let sandbox = Sandbox::new("enabled = true\n");
    let mut daemon = sandbox.clink(&["--background"]).spawn().unwrap();
    sandbox.wait_until_ready().await;

    let pipe = sandbox.pipe.clone();
    let pending = tokio::spawn(async move {
        let request = IpcRequest::Ask(AskRequest {
            request_id: "kept".into(),
            question: "clink integration test".into(),
            options: vec![],
            allow_free_text: true,
            context: None,
            origin: OriginInfo::default(),
            wait_limit_ms: None,
        });
        send_request(&pipe, &request, false).await
    });
    tokio::time::sleep(Duration::from_millis(500)).await;

    let quit = timeout(TIMEOUT, sandbox.clink(&["quit", "--restart"]).output())
        .await
        .expect("quit should return once the daemon exited")
        .unwrap();
    assert!(
        quit.status.success(),
        "{}",
        String::from_utf8_lossy(&quit.stderr)
    );
    let answer = timeout(TIMEOUT, pending).await.unwrap().unwrap().unwrap();
    assert_eq!(answer, IpcResponse::Retry);
    let status = timeout(TIMEOUT, daemon.wait()).await.unwrap().unwrap();
    assert!(status.success());

    // Nothing to quit any more.
    let again = timeout(TIMEOUT, sandbox.clink(&["quit"]).output())
        .await
        .unwrap()
        .unwrap();
    assert!(again.status.success());
}

/// Closing the MCP session must not stop the daemon it launched, and that daemon must not keep the
/// session's stdio pipes open: the MCP host would wait forever for `clink mcp` to finish.
#[tokio::test]
async fn auto_launched_daemon_outlives_the_session_without_holding_its_pipes() {
    let sandbox = Sandbox::new("enabled = false\n");
    let mut mcp = sandbox
        .clink(&["mcp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = mcp.stdin.take().unwrap();
    let mut stdout = BufReader::new(mcp.stdout.take().unwrap());

    for message in [
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "test", "version": "0" }
        }}),
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
            "name": "ask",
            "arguments": { "question": "Anyone there?" }
        }}),
    ] {
        stdin
            .write_all(format!("{message}\n").as_bytes())
            .await
            .unwrap();
    }

    let mut responses = String::new();
    for _ in 0..2 {
        timeout(TIMEOUT, stdout.read_line(&mut responses))
            .await
            .expect("clink mcp did not answer")
            .unwrap();
    }
    let answer: Value = serde_json::from_str(responses.lines().last().unwrap()).unwrap();
    assert_eq!(
        answer["result"]["structuredContent"],
        json!({ "status": "disabled" })
    );

    drop(stdin);
    let mut rest = Vec::new();
    timeout(TIMEOUT, stdout.read_to_end(&mut rest))
        .await
        .expect("the daemon is holding the MCP session's stdout open")
        .unwrap();
    timeout(TIMEOUT, mcp.wait()).await.unwrap().unwrap();

    quit_daemon(daemon_pid(&sandbox.pipe).await).await;
}
