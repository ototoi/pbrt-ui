//! Alone in its file: it uses up the file descriptors of its whole process.
#![cfg(unix)]
use core::{CoreHost, socket::SocketHost};
use protocol::commands::Limits;
use protocol::{Method, Request, Response};
use serde_json::json;
use std::fs::File;
use std::io::BufReader;
use std::os::unix::{fs::PermissionsExt, net::UnixStream};
use std::time::Duration;

#[track_caller]
fn hello(stream: &mut UnixStream) -> Response {
    let request = Request {
        protocol: protocol::PROTOCOL_VERSION.into(),
        request_id: uuid::Uuid::new_v4().to_string(),
        method: Method::AppHello,
        params: json!({"client_name":"test","supported_protocols":[protocol::PROTOCOL_VERSION]}),
    };
    protocol::ndjson::write_message(stream, &request).unwrap();
    protocol::ndjson::read_message(&mut BufReader::new(&*stream))
        .unwrap()
        .expect("the host closed the connection")
}

#[test]
fn test_socket_keeps_serving_after_running_out_of_file_descriptors() {
    let mut limit: libc::rlimit = unsafe { std::mem::zeroed() };
    unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) };
    limit.rlim_cur = 128;
    assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limit) }, 0);
    let directory = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let endpoint = directory.path().join("control.sock");
    let host = CoreHost::start(Limits::default());
    let _socket = SocketHost::bind(host.handle(), Some(endpoint.clone())).unwrap();
    let mut old = UnixStream::connect(&endpoint).unwrap();
    old.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    assert!(hello(&mut old).error.is_none());

    // One descriptor is left for the client; the host's accept gets none.
    let mut held: Vec<File> = std::iter::from_fn(|| File::open("/dev/null").ok()).collect();
    held.pop();
    let mut new = UnixStream::connect(&endpoint).unwrap();
    new.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    drop(held);

    assert!(hello(&mut old).error.is_none(), "the old connection");
    // macOS closes a connection it has no descriptor for; the client connects again.
    if cfg!(target_os = "macos") {
        new = UnixStream::connect(&endpoint).unwrap();
        new.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    }
    assert!(hello(&mut new).error.is_none(), "the new connection");
}
