#![cfg(target_os = "windows")]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use clink::ipc::{NO_AUTOSTART_ENV, PIPE_NAME_ENV, spawn_pipe_server};
use clink::protocol::{
    AskResponse, DeferReason, IpcRequest, IpcResponse, NotifyDoneResponse, SkipReason,
};
use rmcp::{ServiceExt, model::CallToolRequestParams, transport::TokioChildProcess};
use serde_json::{Value, json};
use tokio::process::Command;

fn parse_tool_json(result: &rmcp::model::CallToolResult) -> Value {
    if let Some(structured) = &result.structured_content {
        return structured.clone();
    }
    let text = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.as_str())
        .expect("tool result had neither structured_content nor text content");
    serde_json::from_str(text).expect("tool text content was not valid JSON")
}

#[tokio::test]
async fn mcp_stdio_server_end_to_end_with_mock_daemon() {
    let pipe_name = format!(r"\\.\pipe\clink-mcp-e2e-{}", uuid::Uuid::new_v4());
    let received_requests = Arc::new(Mutex::new(Vec::<IpcRequest>::new()));
    let captured = Arc::clone(&received_requests);

    let server_handle = spawn_pipe_server(pipe_name.clone(), move |req, _cancel| {
        let captured = Arc::clone(&captured);
        async move {
            captured.lock().unwrap().push(req.clone());
            match req {
                IpcRequest::Ping => IpcResponse::Pong {
                    version: "0.1.0".into(),
                },
                IpcRequest::Ask(ask) => match ask.question.as_str() {
                    "pick-option" => IpcResponse::Ask(AskResponse::Answered {
                        selected_option: Some("A".into()),
                        text: None,
                    }),
                    "defer-view" => IpcResponse::Ask(AskResponse::Deferred {
                        reason: DeferReason::View,
                    }),
                    "when-disabled" => IpcResponse::Ask(AskResponse::Disabled),
                    "when-focused" => IpcResponse::Ask(AskResponse::Skipped {
                        reason: SkipReason::OriginFocused,
                    }),
                    _ => IpcResponse::Ask(AskResponse::Answered {
                        selected_option: None,
                        text: Some("custom reply".into()),
                    }),
                },
                IpcRequest::NotifyDone(_) => IpcResponse::NotifyDone(NotifyDoneResponse::Shown),
                _ => IpcResponse::Ok,
            }
        }
    })
    .expect("failed to start mock daemon pipe server");

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_clink"));
    cmd.arg("mcp")
        .env(PIPE_NAME_ENV, &pipe_name)
        .env(NO_AUTOSTART_ENV, "1");

    let transport = TokioChildProcess::new(cmd).expect("failed to spawn clink mcp child");
    let client = ().serve(transport).await.expect("MCP initialize handshake failed");

    // 1. Verify server identity and instructions.
    let peer_info = client
        .peer_info()
        .expect("missing peer info after initialize");
    assert_eq!(
        peer_info.server_info.as_ref().map(|i| i.name.as_str()),
        Some("clink")
    );
    let instructions = peer_info
        .instructions
        .as_deref()
        .expect("server instructions should be set");
    assert!(instructions.contains("deferred"));
    assert!(instructions.contains("human-only"));

    // 2. Verify only `ask` and `notify_done` are exposed (no config tools).
    let tools = client
        .list_tools(Default::default())
        .await
        .expect("list_tools failed");
    let mut tool_names: Vec<&str> = tools.tools.iter().map(|t| t.name.as_ref()).collect();
    tool_names.sort();
    assert_eq!(tool_names, vec!["ask", "notify_done"]);

    // 3. Call `ask` with options + custom source_label.
    let res = client
        .call_tool(
            CallToolRequestParams::new("ask").with_arguments(
                json!({
                    "question": "pick-option",
                    "options": [
                        { "id": "A", "label": "Use Rust" },
                        { "id": "B", "label": "Use TypeScript" }
                    ],
                    "source_label": "clink-workspace"
                })
                .as_object()
                .unwrap()
                .clone(),
            ),
        )
        .await
        .expect("ask call failed");
    assert_eq!(
        parse_tool_json(&res),
        json!({ "status": "answered", "selected_option": "A" })
    );

    // 4. Call `ask` for deferred / disabled / skipped flows.
    for (question, expected) in [
        (
            "defer-view",
            json!({ "status": "deferred", "reason": "view" }),
        ),
        ("when-disabled", json!({ "status": "disabled" })),
        (
            "when-focused",
            json!({ "status": "skipped", "reason": "origin_focused" }),
        ),
    ] {
        let out = client
            .call_tool(
                CallToolRequestParams::new("ask")
                    .with_arguments(json!({ "question": question }).as_object().unwrap().clone()),
            )
            .await
            .expect("ask call failed");
        assert_eq!(parse_tool_json(&out), expected);
    }

    // 5. Call `notify_done`.
    let done_res = client
        .call_tool(
            CallToolRequestParams::new("notify_done").with_arguments(
                json!({
                    "summary": "All integration tests passed",
                    "source_label": "clink"
                })
                .as_object()
                .unwrap()
                .clone(),
            ),
        )
        .await
        .expect("notify_done call failed");
    assert_eq!(parse_tool_json(&done_res), json!({ "status": "shown" }));

    // 6. Verify invalid empty question is rejected.
    let empty_err = client
        .call_tool(
            CallToolRequestParams::new("ask")
                .with_arguments(json!({ "question": "   " }).as_object().unwrap().clone()),
        )
        .await;
    assert!(empty_err.is_err(), "empty question should fail validation");

    // 7. Verify the mock daemon received origin metadata & source_label overrides.
    {
        let log = received_requests.lock().unwrap();
        // The session introduces itself first, naming its client.
        match &log[0] {
            IpcRequest::Hello { origin } => assert!(origin.client_name.is_some()),
            other => panic!("expected a hello first: {other:?}"),
        }
        let log: Vec<_> = log[1..].to_vec();
        assert_eq!(log.len(), 5);
        match &log[0] {
            IpcRequest::Ask(ask) => {
                assert_eq!(ask.origin.source_label.as_deref(), Some("clink-workspace"));
                assert!(!ask.allow_free_text);
                assert_eq!(ask.options.len(), 2);
            }
            other => panic!("unexpected first request: {other:?}"),
        }
    }

    tokio::time::timeout(Duration::from_secs(5), client.cancel())
        .await
        .expect("client cancel timed out")
        .expect("client cancel failed");
    server_handle.shutdown().await;
}

#[tokio::test]
async fn mcp_client_disconnect_cancels_inflight_ask_on_daemon() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::sync::Notify;

    let pipe_name = format!(r"\\.\pipe\clink-mcp-cancel-{}", uuid::Uuid::new_v4());
    let started = Arc::new(Notify::new());
    let cancelled = Arc::new(Notify::new());
    let saw_cancel = Arc::new(AtomicBool::new(false));

    let started_cb = Arc::clone(&started);
    let cancelled_cb = Arc::clone(&cancelled);
    let saw_cancel_cb = Arc::clone(&saw_cancel);

    let server_handle = spawn_pipe_server(pipe_name.clone(), move |req, mut cancel| {
        let started = Arc::clone(&started_cb);
        let cancelled = Arc::clone(&cancelled_cb);
        let saw_cancel = Arc::clone(&saw_cancel_cb);
        async move {
            match req {
                IpcRequest::Ask(_) => {
                    started.notify_one();
                    cancel.cancelled().await;
                    saw_cancel.store(true, Ordering::SeqCst);
                    cancelled.notify_one();
                    IpcResponse::Ask(AskResponse::Disabled)
                }
                _ => IpcResponse::Error {
                    message: "unexpected request".into(),
                },
            }
        }
    })
    .expect("failed to start cancel test pipe server");

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_clink"));
    cmd.arg("mcp")
        .env(PIPE_NAME_ENV, &pipe_name)
        .env(NO_AUTOSTART_ENV, "1");

    let transport = TokioChildProcess::new(cmd).expect("failed to spawn clink mcp child");
    let client = ().serve(transport).await.expect("MCP initialize handshake failed");

    let peer = client.peer().clone();
    let inflight = tokio::spawn(async move {
        let _ = peer
            .call_tool(
                CallToolRequestParams::new("ask").with_arguments(
                    json!({ "question": "waiting for user" })
                        .as_object()
                        .unwrap()
                        .clone(),
                ),
            )
            .await;
    });

    tokio::time::timeout(Duration::from_secs(5), started.notified())
        .await
        .expect("daemon never received ask request");

    // Closing the MCP client session terminates `clink mcp` and must cancel the daemon's wait.
    let _ = tokio::time::timeout(Duration::from_secs(5), client.cancel()).await;
    inflight.abort();

    tokio::time::timeout(Duration::from_secs(5), cancelled.notified())
        .await
        .expect("daemon did not observe cancellation after MCP client closed");
    assert!(saw_cancel.load(Ordering::SeqCst));

    server_handle.shutdown().await;
}

/// A question survives a daemon restart (`Retry`) and a client wait limit (`pending`), and the
/// agent gets its answer by asking again with the question id.
#[tokio::test]
async fn questions_survive_restarts_and_short_client_time_limits() {
    let pipe_name = format!(r"\\.\pipe\clink-mcp-resume-{}", uuid::Uuid::new_v4());
    let log = Arc::new(Mutex::new(Vec::<IpcRequest>::new()));
    let captured = Arc::clone(&log);

    let server_handle = spawn_pipe_server(pipe_name.clone(), move |req, _cancel| {
        let captured = Arc::clone(&captured);
        async move {
            let asks_before = captured
                .lock()
                .unwrap()
                .iter()
                .filter(|r| matches!(r, IpcRequest::Ask(_)))
                .count();
            captured.lock().unwrap().push(req.clone());
            match req {
                IpcRequest::Ask(_) => match asks_before {
                    0 => IpcResponse::Retry,
                    1 => IpcResponse::Ask(AskResponse::Pending),
                    _ => IpcResponse::Ask(AskResponse::Answered {
                        selected_option: Some("B".into()),
                        text: None,
                    }),
                },
                IpcRequest::AskResume(_) => IpcResponse::Ask(AskResponse::Expired),
                _ => IpcResponse::Ok,
            }
        }
    })
    .expect("failed to start mock daemon pipe server");

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_clink"));
    cmd.args(["mcp", "--max-wait", "7"])
        .env(PIPE_NAME_ENV, &pipe_name)
        .env(NO_AUTOSTART_ENV, "1");
    let transport = TokioChildProcess::new(cmd).expect("failed to spawn clink mcp child");
    let client = ().serve(transport).await.expect("MCP initialize handshake failed");
    let call = |arguments: Value| {
        let client = client.peer().clone();
        async move {
            client
                .call_tool(
                    CallToolRequestParams::new("ask")
                        .with_arguments(arguments.as_object().unwrap().clone()),
                )
                .await
        }
    };

    let options = json!([{ "id": "A", "label": "First" }, { "id": "B", "label": "Second" }]);
    let first = call(json!({ "question": "Which one?", "options": options }))
        .await
        .unwrap();
    let first = parse_tool_json(&first);
    assert_eq!(first["status"], "pending");
    let id = first["question_id"].as_str().unwrap().to_string();

    let second = call(json!({ "question_id": id })).await.unwrap();
    assert_eq!(
        parse_tool_json(&second),
        json!({ "status": "answered", "selected_option": "B" })
    );

    // Unknown ids are asked about at the daemon, which no longer has them.
    let unknown = call(json!({ "question_id": "never-asked" })).await.unwrap();
    assert_eq!(parse_tool_json(&unknown), json!({ "status": "expired" }));

    // Ambiguous options never reach the daemon.
    let duplicate = json!([{ "id": "A", "label": "One" }, { "id": "A", "label": "Two" }]);
    assert!(
        call(json!({ "question": "Bad", "options": duplicate }))
            .await
            .is_err()
    );
    assert!(
        call(json!({ "question": "Bad", "options": [{ "id": "A", "label": " " }] }))
            .await
            .is_err()
    );

    {
        let log = log.lock().unwrap();
        let asks: Vec<_> = log
            .iter()
            .filter_map(|r| match r {
                IpcRequest::Ask(ask) => Some(ask),
                _ => None,
            })
            .collect();
        assert_eq!(asks.len(), 3, "sent again after the restart and to resume");
        assert!(asks.iter().all(|ask| ask.request_id == id));
        assert!(asks.iter().all(|ask| ask.wait_limit_ms == Some(7_000)));
    }

    tokio::time::timeout(Duration::from_secs(5), client.cancel())
        .await
        .expect("client cancel timed out")
        .expect("client cancel failed");
    server_handle.shutdown().await;
}
