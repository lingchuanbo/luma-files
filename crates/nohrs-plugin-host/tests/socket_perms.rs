//! Integration tests for the `[permissions] sockets` gate on filesystem
//! plugins, driving `tests/fixtures/socket_guest.wasm` (built from
//! `tests/guest_socket/`) against a real local `TcpListener`.
//!
//! Covered end to end through the host + WASI sockets implementation:
//! allowed connects for IP, host-name, wildcard-host and wildcard-port rules;
//! denial with no rules or an empty list; denial for a wrong port or wrong
//! host; denial of bind/listen even when connects are allowed; and that the
//! existing filesystem world (root name, capabilities, empty listing) still
//! works with the new imports.

// Test code only: assertions and scratch-file setup are allowed to panic and
// to use synchronous std::fs directly (the workspace `disallowed_methods`
// lint targets app/UI code; see docs/testing.md §3).
#![allow(clippy::disallowed_methods, clippy::expect_used, clippy::unwrap_used)]

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, TcpListener, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use nohrs_plugin_host::{
    HostError, HostOptions, PluginManifest, WasmExecResult, WasmFsPlugin, WasmFsVerb,
};

/// The compiled guest fixture (see `tests/guest_socket/`).
const FIXTURE: &str = "socket_guest.wasm";

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(FIXTURE)
}

/// Build a valid fs manifest. `None` omits `[permissions]` entirely;
/// `Some(rules)` writes `[permissions] sockets = [...]`.
fn manifest_with_sockets(sockets: Option<&[&str]>) -> PluginManifest {
    let mut text = String::from(
        "[plugin]\nid = \"socketguest\"\nname = \"Socket FS\"\nversion = \"0.1.0\"\napi = \"0.2\"\nkinds = [\"fs\"]\n\n[fs]\nroot_name = \"Socket FS\"\n",
    );
    if let Some(rules) = sockets {
        text.push_str("\n[permissions]\nsockets = [");
        for (index, rule) in rules.iter().enumerate() {
            if index > 0 {
                text.push_str(", ");
            }
            text.push_str(&format!("{rule:?}"));
        }
        text.push_str("]\n");
    }
    PluginManifest::from_toml_str(&text).expect("fixture manifest should be valid")
}

/// A clean scratch data/cache pair under `target/verify/` (never a real
/// profile) for one test.
fn scratch_dir(tag: &str) -> PathBuf {
    let scratch = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("target")
        .join("verify")
        .join(format!("p4-socket-test-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(scratch.join("data")).unwrap();
    std::fs::create_dir_all(scratch.join("cache")).unwrap();
    scratch
}

fn options(scratch: &Path) -> HostOptions {
    HostOptions::new("socketguest", scratch.join("data"), scratch.join("cache"))
}

/// Open the socket fixture with the given socket rules.
fn open_plugin(tag: &str, sockets: Option<&[&str]>) -> Result<(WasmFsPlugin, PathBuf), HostError> {
    let scratch = scratch_dir(tag);
    let plugin = WasmFsPlugin::open(
        manifest_with_sockets(sockets),
        &fixture(),
        options(&scratch),
    )?;
    Ok((plugin, scratch))
}

fn command(plugin: &mut WasmFsPlugin, verb: &str) -> Result<WasmExecResult, HostError> {
    plugin.execute("\\", WasmFsVerb::Command(verb.to_owned()))
}

/// Whether this machine's resolver maps `localhost` to `127.0.0.1` (the
/// address the test listener binds). Tests that combine a host-name rule with
/// the listener skip themselves when it does not, instead of failing on an
/// unusual resolver configuration.
fn localhost_resolves_to_ipv4_loopback() -> bool {
    ("localhost", 0u16)
        .to_socket_addrs()
        .map(|addresses| {
            addresses
                .into_iter()
                .any(|address| address.ip() == IpAddr::V4(Ipv4Addr::LOCALHOST))
        })
        .unwrap_or(false)
}

/// A one-shot local TCP echo server: accepts one connection, records the
/// request it received, answers `ping\n` with `pong\n`, then exits.
///
/// The listener is non-blocking and the worker polls until a connection
/// arrives or the test stops it, so a denied connection can be asserted by
/// waiting briefly and seeing that no request arrived.
struct TestServer {
    port: u16,
    requests: Receiver<String>,
    stop_flag: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl TestServer {
    fn start() -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind test listener");
        listener
            .set_nonblocking(true)
            .expect("test listener should be non-blocking");
        let port = listener.local_addr().unwrap().port();
        let (sender, requests) = mpsc::channel();
        let stop_flag = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop_flag);
        let worker = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(15);
            while !worker_stop.load(Ordering::Relaxed) && Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut stream, _peer)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut request = Vec::new();
                        let mut buffer = [0u8; 64];
                        loop {
                            match stream.read(&mut buffer) {
                                Ok(0) => break,
                                Ok(read) => {
                                    request.extend_from_slice(&buffer[..read]);
                                    if request.contains(&b'\n') {
                                        break;
                                    }
                                }
                                Err(_) => break,
                            }
                        }
                        let request_text = String::from_utf8_lossy(&request).into_owned();
                        let _ = sender.send(request_text);
                        if request == b"ping\n" {
                            let _ = stream.write_all(b"pong\n");
                            let _ = stream.flush();
                        }
                        // One connection per server is enough for a test.
                        break;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            port,
            requests,
            stop_flag,
            worker: Some(worker),
        }
    }

    /// The request the guest sent, if a connection arrived in time.
    fn request(&self) -> Option<String> {
        self.requests.recv_timeout(Duration::from_secs(3)).ok()
    }

    /// Assert that the guest never reached the listener.
    fn assert_no_connection(&self) {
        match self.requests.recv_timeout(Duration::from_millis(300)) {
            Ok(request) => panic!("guest unexpectedly connected and sent {request:?}"),
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {}
        }
    }

    fn stop(mut self) {
        self.shut_down();
    }

    fn shut_down(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.shut_down();
    }
}

/// A port number different from `port` (used to build a rule that must not
/// match the listener).
fn other_port(port: u16) -> u16 {
    if port == u16::MAX { port - 1 } else { port + 1 }
}

#[test]
fn allowed_exact_address_sends_ping_and_returns_reply() {
    let server = TestServer::start();
    let rule = format!("127.0.0.1:{}", server.port);
    let (mut plugin, scratch) = open_plugin("exact", Some(&[rule.as_str()])).expect("open");

    // The new socket imports must not disturb the regular fs world.
    assert_eq!(plugin.root_name().unwrap(), "Socket FS");
    let caps = plugin.capabilities().unwrap();
    assert!(caps.execute);
    assert!(!caps.get && !caps.put);
    assert!(plugin.list("\\", 8).unwrap().is_empty());

    let reply = command(&mut plugin, &format!("connect 127.0.0.1:{}", server.port))
        .expect("connect to the permitted address should succeed");
    assert_eq!(reply, WasmExecResult::Navigate("pong".into()));
    assert_eq!(
        server.request().as_deref(),
        Some("ping\n"),
        "the listener should have received the guest's request"
    );
    server.stop();

    // A second, separately opened plugin instance works the same way.
    let second = TestServer::start();
    let second_rule = format!("127.0.0.1:{}", second.port);
    let (mut plugin2, scratch2) =
        open_plugin("exact-second", Some(&[second_rule.as_str()])).expect("open second");
    let reply2 = command(&mut plugin2, &format!("connect 127.0.0.1:{}", second.port))
        .expect("second plugin instance should connect");
    assert_eq!(reply2, WasmExecResult::Navigate("pong".into()));
    assert_eq!(second.request().as_deref(), Some("ping\n"));
    second.stop();

    let _ = std::fs::remove_dir_all(&scratch);
    let _ = std::fs::remove_dir_all(&scratch2);
}

#[test]
fn wildcard_port_rule_allows_any_port_on_the_listed_address() {
    let server = TestServer::start();
    let (mut plugin, scratch) = open_plugin("wildcard-port", Some(&["127.0.0.1:*"])).expect("open");
    let reply = command(&mut plugin, &format!("connect 127.0.0.1:{}", server.port))
        .expect("127.0.0.1:* should allow any port on loopback");
    assert_eq!(reply, WasmExecResult::Navigate("pong".into()));
    assert_eq!(server.request().as_deref(), Some("ping\n"));
    server.stop();
    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn wildcard_host_rule_with_fixed_port_allows_the_listener() {
    let server = TestServer::start();
    let rule = format!("*:{}", server.port);
    let (mut plugin, scratch) = open_plugin("wildcard-host", Some(&[rule.as_str()])).expect("open");
    let reply = command(&mut plugin, &format!("connect 127.0.0.1:{}", server.port))
        .expect("*:port should allow loopback on the listed port");
    assert_eq!(reply, WasmExecResult::Navigate("pong".into()));
    assert_eq!(server.request().as_deref(), Some("ping\n"));
    server.stop();
    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn hostname_rule_is_resolved_at_open_and_allows_the_loopback_ip() {
    if !localhost_resolves_to_ipv4_loopback() {
        eprintln!("skipping: localhost does not resolve to 127.0.0.1 on this machine");
        return;
    }
    let server = TestServer::start();
    let rule = format!("localhost:{}", server.port);
    let (mut plugin, scratch) = open_plugin("hostname-ip", Some(&[rule.as_str()])).expect("open");
    let reply = command(&mut plugin, &format!("connect 127.0.0.1:{}", server.port))
        .expect("resolved localhost rule should allow 127.0.0.1 on the same port");
    assert_eq!(reply, WasmExecResult::Navigate("pong".into()));
    assert_eq!(server.request().as_deref(), Some("ping\n"));
    server.stop();
    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn hostname_rule_allows_the_guest_to_resolve_and_connect_by_name() {
    if !localhost_resolves_to_ipv4_loopback() {
        eprintln!("skipping: localhost does not resolve to 127.0.0.1 on this machine");
        return;
    }
    let server = TestServer::start();
    let rule = format!("localhost:{}", server.port);
    let (mut plugin, scratch) = open_plugin("hostname-dns", Some(&[rule.as_str()])).expect("open");
    // The guest calls wasi:sockets/ip-name-lookup for "localhost", then
    // connects to the resolved address; the host checks the resolved
    // SocketAddr against the snapshot built at open.
    let reply = command(&mut plugin, &format!("connect localhost:{}", server.port))
        .expect("guest should resolve localhost and connect");
    assert_eq!(reply, WasmExecResult::Navigate("pong".into()));
    assert_eq!(server.request().as_deref(), Some("ping\n"));
    server.stop();
    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn ip_rule_enables_name_lookup_so_the_guest_may_connect_by_name() {
    if !localhost_resolves_to_ipv4_loopback() {
        eprintln!("skipping: localhost does not resolve to 127.0.0.1 on this machine");
        return;
    }
    let server = TestServer::start();
    let rule = format!("127.0.0.1:{}", server.port);
    let (mut plugin, scratch) = open_plugin("ip-dns", Some(&[rule.as_str()])).expect("open");
    // Even with an IP-literal rule, any socket permission enables WASI name
    // lookup; the resolved address still has to match the rule.
    let reply = command(&mut plugin, &format!("connect localhost:{}", server.port))
        .expect("name lookup is enabled by any socket rule; resolved 127.0.0.1 matches");
    assert_eq!(reply, WasmExecResult::Navigate("pong".into()));
    assert_eq!(server.request().as_deref(), Some("ping\n"));
    server.stop();
    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn no_permissions_denies_connect_and_never_reaches_the_listener() {
    let server = TestServer::start();
    let (mut plugin, scratch) = open_plugin("no-permissions", None).expect("open");
    let error = command(&mut plugin, &format!("connect 127.0.0.1:{}", server.port))
        .expect_err("without [permissions] sockets a connect must be denied");
    match &error {
        HostError::Plugin(message) => {
            assert!(
                message.contains("create-tcp-socket"),
                "expected the TCP socket creation to be denied: {message}"
            );
            assert!(
                message.contains("access-denied"),
                "expected an access-denied error code: {message}"
            );
        }
        other => panic!("expected HostError::Plugin, got {other:?}"),
    }
    server.assert_no_connection();
    server.stop();
    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn empty_socket_list_denies_like_no_permissions() {
    let server = TestServer::start();
    let (mut plugin, scratch) = open_plugin("empty-list", Some(&[])).expect("open");
    let error = command(&mut plugin, &format!("connect 127.0.0.1:{}", server.port))
        .expect_err("an empty sockets list must deny every connect");
    match &error {
        HostError::Plugin(message) => {
            assert!(message.contains("access-denied"), "{message}");
        }
        other => panic!("expected HostError::Plugin, got {other:?}"),
    }
    server.assert_no_connection();
    server.stop();
    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn a_rule_for_another_port_denies_the_listener_port() {
    let server = TestServer::start();
    let wrong = format!("127.0.0.1:{}", other_port(server.port));
    let (mut plugin, scratch) = open_plugin("wrong-port", Some(&[wrong.as_str()])).expect("open");
    let error = command(&mut plugin, &format!("connect 127.0.0.1:{}", server.port))
        .expect_err("a rule for another port must not allow the listener");
    match &error {
        HostError::Plugin(message) => {
            assert!(
                message.contains("finish-connect"),
                "the permission check should fail when connecting: {message}"
            );
            assert!(
                message.contains("access-denied"),
                "expected an access-denied error code: {message}"
            );
        }
        other => panic!("expected HostError::Plugin, got {other:?}"),
    }
    server.assert_no_connection();
    server.stop();
    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn a_rule_for_another_host_denies_the_listener() {
    let server = TestServer::start();
    let wrong = format!("127.0.0.2:{}", server.port);
    let (mut plugin, scratch) = open_plugin("wrong-host", Some(&[wrong.as_str()])).expect("open");
    let error = command(&mut plugin, &format!("connect 127.0.0.1:{}", server.port))
        .expect_err("a rule for 127.0.0.2 must not allow 127.0.0.1");
    match &error {
        HostError::Plugin(message) => {
            assert!(message.contains("finish-connect"), "{message}");
            assert!(message.contains("access-denied"), "{message}");
        }
        other => panic!("expected HostError::Plugin, got {other:?}"),
    }
    server.assert_no_connection();
    server.stop();
    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn bind_and_listen_are_denied_even_while_connects_are_allowed() {
    let server = TestServer::start();
    let (mut plugin, scratch) = open_plugin("bind-listen", Some(&["*:*"])).expect("open");

    // Binding a concrete local address is never permitted.
    let bind_error = command(&mut plugin, "bind").expect_err("explicit bind must be denied");
    match &bind_error {
        HostError::Plugin(message) => {
            assert!(message.contains("start-bind"), "{message}");
            assert!(message.contains("access-denied"), "{message}");
        }
        other => panic!("expected HostError::Plugin, got {other:?}"),
    }

    // Listening is never permitted either: the implicit unspecified-address
    // ephemeral bind succeeds, then listen is denied by the TcpListen check.
    let listen_error = command(&mut plugin, "listen").expect_err("listen must be denied");
    match &listen_error {
        HostError::Plugin(message) => {
            assert!(message.contains("start-listen"), "{message}");
            assert!(message.contains("access-denied"), "{message}");
        }
        other => panic!("expected HostError::Plugin, got {other:?}"),
    }

    // The same instance can still connect to an allowed address.
    let reply = command(&mut plugin, &format!("connect 127.0.0.1:{}", server.port))
        .expect("*:* should allow the outbound connect");
    assert_eq!(reply, WasmExecResult::Navigate("pong".into()));
    assert_eq!(server.request().as_deref(), Some("ping\n"));
    server.stop();
    let _ = std::fs::remove_dir_all(&scratch);
}
