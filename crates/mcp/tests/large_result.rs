//! The bridge against a host whose answer does not fit in one MCP line.
#![cfg(unix)]
use protocol::{Request, Response};
use serde_json::{Value, json};
use std::io::{BufReader, Write};
use std::os::unix::net::UnixListener;
use std::process::{Command, Stdio};

#[test]
fn test_a_result_over_the_line_limit_is_an_error_and_the_bridge_goes_on() {
    let directory = tempfile::tempdir().unwrap();
    let endpoint = directory.path().join("control.sock");
    let listener = UnixListener::bind(&endpoint).unwrap();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        while let Ok(Some(request)) = protocol::ndjson::read_message::<Request>(&mut reader) {
            let result = match request.method {
                protocol::Method::AppHello => json!({"session_id":uuid::Uuid::nil()}),
                // Fits the socket's line once, but MCP carries it twice.
                protocol::Method::JobGet => json!({"text":"x".repeat(5 * 1024 * 1024)}),
                _ => json!({"small":true}),
            };
            let response = Response::ok(&request.request_id, result);
            protocol::ndjson::write_message(&mut stream, &response).unwrap();
        }
    });
    let mut bridge = Command::new(env!("CARGO_BIN_EXE_pbrt-ui-mcp"))
        .arg("--endpoint")
        .arg(&endpoint)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = bridge.stdin.take().unwrap();
    let mut output = BufReader::new(bridge.stdout.take().unwrap());
    writeln!(input, "{}", json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}})).unwrap();
    writeln!(
        input,
        "{}",
        json!({"jsonrpc":"2.0","method":"notifications/initialized"})
    )
    .unwrap();
    let ready: Value = protocol::ndjson::read_message(&mut output)
        .unwrap()
        .unwrap();
    assert!(ready["result"].is_object(), "{ready}");
    let mut call = |message: Value| -> Value {
        writeln!(input, "{message}").unwrap();
        protocol::ndjson::read_message(&mut output)
            .unwrap()
            .expect("the bridge exited")
    };
    let large = call(
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"job_get","arguments":{}}}),
    );
    assert_eq!(large["id"], 2);
    let message = large["error"]["message"].as_str().unwrap();
    assert!(message.contains("too large"), "{message}");
    let small = call(
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"app_get_state","arguments":{}}}),
    );
    assert_eq!(small["result"]["structuredContent"]["small"], true);
    drop(input);
    assert!(bridge.wait().unwrap().success());
}
