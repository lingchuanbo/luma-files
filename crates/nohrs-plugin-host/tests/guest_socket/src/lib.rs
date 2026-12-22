//! Socket-permission test fixture: an fs plugin that opens one TCP connection
//! on demand and returns the server's reply.
//!
//! Built for `wasm32-wasip2` from the real WIT in `../../wit`; the compiled
//! artifact is checked in as `tests/fixtures/socket_guest.wasm`.
//!
//! `execute(path, verb::command(command))` understands:
//!
//! * `"connect <host>:<port>"` — create a TCP socket for the target's family,
//!   `start-connect` + `finish-connect`, write `ping\n`, read one line back
//!   and return it trimmed as `exec-result::navigate(reply)`. IPv4 literals
//!   are used as-is; anything else is resolved through
//!   `wasi:sockets/ip-name-lookup`, and each resolved address is tried in
//!   turn (IPv4 first) until one connects. Socket errors become
//!   `plugin-error::network("<stage>: <error-code Debug>")`, so a denial by
//!   the host shows up as `... AccessDenied`.
//! * `"bind"` — try `start-bind` on `127.0.0.1:0`; succeeds only if the host
//!   lets the guest bind a concrete local address.
//! * `"listen"` — try `start-bind` on `0.0.0.0:0` followed by `start-listen`;
//!   succeeds only if the host lets the guest listen.
//!
//! Every other entry point is a stub (`root-name` is `"Socket FS"`,
//! `capabilities` advertises `execute` only, `list` is empty).

wit_bindgen::generate!({
    path: "../../wit",
    world: "lumafiles:plugin/fs-plugin",
    // Generate every WASI interface the fs world imports in-crate, so the
    // guest needs no extra `wasi` dependency.
    with: {
        "wasi:io/error@0.2.0": generate,
        "wasi:io/poll@0.2.0": generate,
        "wasi:io/streams@0.2.0": generate,
        "wasi:clocks/monotonic-clock@0.2.0": generate,
        "wasi:sockets/network@0.2.0": generate,
        "wasi:sockets/instance-network@0.2.0": generate,
        "wasi:sockets/tcp@0.2.0": generate,
        "wasi:sockets/tcp-create-socket@0.2.0": generate,
        "wasi:sockets/ip-name-lookup@0.2.0": generate,
    },
});

use exports::lumafiles::plugin::fs_provider::{self, ExecResult, FsCapabilities, Verb};
use exports::lumafiles::plugin::lifecycle::{self, PluginConfig};
use lumafiles::plugin::host::Progress;
use lumafiles::plugin::types::{Attrs, Entry, Image, PluginError, Timestamp};
use wasi::io::streams::{InputStream, OutputStream, StreamError};
use wasi::sockets::instance_network::instance_network;
use wasi::sockets::ip_name_lookup::resolve_addresses;
use wasi::sockets::network::{
    ErrorCode, IpAddress, IpAddressFamily, IpSocketAddress, Ipv4SocketAddress, Ipv6SocketAddress,
    Network,
};
use wasi::sockets::tcp::TcpSocket;
use wasi::sockets::tcp_create_socket::create_tcp_socket;

/// The plugin type `export!` hands to the host.
struct SocketFs;

/// One empty listing: this fixture has no files.
struct SocketListing;

impl fs_provider::GuestListing for SocketListing {
    fn next(&self, _max: u32) -> Result<Vec<Entry>, PluginError> {
        Ok(Vec::new())
    }
}

impl fs_provider::Guest for SocketFs {
    type Listing = SocketListing;

    fn root_name() -> String {
        "Socket FS".into()
    }

    fn capabilities() -> FsCapabilities {
        FsCapabilities::EXECUTE
    }

    fn list(_path: String) -> Result<fs_provider::Listing, PluginError> {
        Ok(fs_provider::Listing::new(SocketListing))
    }

    fn get_file(
        _remote: String,
        _sink: OutputStream,
        _offset: u64,
        _progress: &Progress,
    ) -> Result<(), PluginError> {
        Err(PluginError::NotSupported)
    }

    fn put_file(
        _remote: String,
        _source: InputStream,
        _size: Option<u64>,
        _overwrite: bool,
        _offset: u64,
        _progress: &Progress,
    ) -> Result<(), PluginError> {
        Err(PluginError::NotSupported)
    }

    fn transfer_within(
        _from: String,
        _to: String,
        _move: bool,
        _overwrite: bool,
    ) -> Result<(), PluginError> {
        Err(PluginError::NotSupported)
    }

    fn delete(_path: String) -> Result<(), PluginError> {
        Err(PluginError::NotSupported)
    }

    fn make_dir(_path: String) -> Result<(), PluginError> {
        Err(PluginError::NotSupported)
    }

    fn remove_dir(_path: String) -> Result<(), PluginError> {
        Err(PluginError::NotSupported)
    }

    fn set_attrs(_path: String, _attrs: Attrs) -> Result<(), PluginError> {
        Err(PluginError::NotSupported)
    }

    fn set_times(
        _path: String,
        _modified: Option<Timestamp>,
        _created: Option<Timestamp>,
        _accessed: Option<Timestamp>,
    ) -> Result<(), PluginError> {
        Err(PluginError::NotSupported)
    }

    fn execute(_path: String, verb: Verb) -> Result<ExecResult, PluginError> {
        match verb {
            Verb::Command(command) => run_command(&command),
            _ => Err(PluginError::NotSupported),
        }
    }

    fn disconnect(_root: String) {}

    fn preview(_path: String, _width: u32, _height: u32) -> Option<Image> {
        None
    }

    fn icon(_path: String, _size: u32) -> Option<Image> {
        None
    }
}

/// Run one fixture command; see the module docs.
fn run_command(command: &str) -> Result<ExecResult, PluginError> {
    let command = command.trim();
    if command == "bind" {
        let network = instance_network();
        let socket = tcp_socket(IpAddressFamily::Ipv4)?;
        match socket.start_bind(
            &network,
            IpSocketAddress::Ipv4(Ipv4SocketAddress {
                port: 0,
                address: (127, 0, 0, 1),
            }),
        ) {
            Ok(()) => {
                socket
                    .finish_bind()
                    .map_err(|error| PluginError::Network(format!("finish-bind: {error:?}")))?;
                Ok(ExecResult::Navigate("bound".into()))
            }
            Err(error) => Err(PluginError::Network(format!("start-bind: {error:?}"))),
        }
    } else if command == "listen" {
        let network = instance_network();
        let socket = tcp_socket(IpAddressFamily::Ipv4)?;
        socket
            .start_bind(
                &network,
                IpSocketAddress::Ipv4(Ipv4SocketAddress {
                    port: 0,
                    address: (0, 0, 0, 0),
                }),
            )
            .map_err(|error| PluginError::Network(format!("start-bind: {error:?}")))?;
        socket
            .finish_bind()
            .map_err(|error| PluginError::Network(format!("finish-bind: {error:?}")))?;
        match socket.start_listen() {
            Ok(()) => Ok(ExecResult::Navigate("listening".into())),
            Err(error) => Err(PluginError::Network(format!("start-listen: {error:?}"))),
        }
    } else if let Some(target) = command.strip_prefix("connect ") {
        connect(target.trim())
    } else {
        Err(PluginError::Network(format!(
            "unknown fixture command {command:?}"
        )))
    }
}

/// Create one TCP socket of `family`, reporting a host denial clearly.
fn tcp_socket(family: IpAddressFamily) -> Result<TcpSocket, PluginError> {
    create_tcp_socket(family)
        .map_err(|error| PluginError::Network(format!("create-tcp-socket: {error:?}")))
}

/// Connect to `host:port`, send `ping\n`, read one reply line and return it
/// (trimmed) as `navigate(reply)`.
fn connect(target: &str) -> Result<ExecResult, PluginError> {
    let Some((host, port_text)) = target.rsplit_once(':') else {
        return Err(PluginError::Network(format!(
            "target {target:?} is not host:port"
        )));
    };
    let port: u16 = port_text
        .parse()
        .map_err(|_| PluginError::Network(format!("invalid port in {target:?}")))?;
    let network = instance_network();
    let addresses = resolve_target(&network, host, port)?;
    let mut last_error = None;
    for (family, address) in addresses {
        let socket = match tcp_socket(family) {
            Ok(socket) => socket,
            Err(error) => {
                last_error = Some(error);
                continue;
            }
        };
        if let Err(error) = socket.start_connect(&network, address) {
            last_error = Some(PluginError::Network(format!("start-connect: {error:?}")));
            continue;
        }
        // wasmtime-wasi's synchronous `finish-connect` does not block: it
        // returns `would-block` until the connect completes, and the socket's
        // pollable signals readiness. Wait on it and retry.
        let connected = loop {
            match socket.finish_connect() {
                Ok(streams) => break Ok(streams),
                Err(ErrorCode::WouldBlock) => {
                    let pollable = socket.subscribe();
                    let _ = wasi::io::poll::poll(&[&pollable]);
                }
                Err(error) => break Err(error),
            }
        };
        match connected {
            Ok((input, output)) => return round_trip(input, output),
            Err(error) => {
                last_error = Some(PluginError::Network(format!("finish-connect: {error:?}")));
            }
        }
    }
    Err(last_error
        .unwrap_or_else(|| PluginError::Network(format!("{target:?}: no usable address"))))
}

/// Resolve `host` to socket addresses, IPv4 first. IPv4 literals bypass name
/// lookup; other names go through `wasi:sockets/ip-name-lookup`, polling while
/// the resolver is pending.
fn resolve_target(
    network: &Network,
    host: &str,
    port: u16,
) -> Result<Vec<(IpAddressFamily, IpSocketAddress)>, PluginError> {
    if let Ok(ip) = host.parse::<std::net::Ipv4Addr>() {
        let octets = ip.octets();
        return Ok(vec![(
            IpAddressFamily::Ipv4,
            IpSocketAddress::Ipv4(Ipv4SocketAddress {
                port,
                address: (octets[0], octets[1], octets[2], octets[3]),
            }),
        )]);
    }
    let stream = resolve_addresses(network, host)
        .map_err(|error| PluginError::Network(format!("resolve-addresses {host:?}: {error:?}")))?;
    let mut addresses = Vec::new();
    loop {
        match stream.resolve_next_address() {
            Ok(Some(IpAddress::Ipv4(ip))) => addresses.push((
                IpAddressFamily::Ipv4,
                IpSocketAddress::Ipv4(Ipv4SocketAddress { port, address: ip }),
            )),
            Ok(Some(IpAddress::Ipv6(ip))) => addresses.push((
                IpAddressFamily::Ipv6,
                IpSocketAddress::Ipv6(Ipv6SocketAddress {
                    port,
                    flow_info: 0,
                    address: ip,
                    scope_id: 0,
                }),
            )),
            Ok(None) => break,
            Err(ErrorCode::WouldBlock) => {
                let pollable = stream.subscribe();
                let _ = wasi::io::poll::poll(&[&pollable]);
            }
            Err(error) => {
                return Err(PluginError::Network(format!(
                    "resolve-next-address {host:?}: {error:?}"
                )));
            }
        }
    }
    addresses.sort_by_key(|(family, _)| match family {
        IpAddressFamily::Ipv4 => 0u8,
        IpAddressFamily::Ipv6 => 1u8,
    });
    if addresses.is_empty() {
        return Err(PluginError::Network(format!(
            "{host:?} resolved to no addresses"
        )));
    }
    Ok(addresses)
}

/// Write `ping\n` and read the reply up to the first newline (or EOF).
fn round_trip(input: InputStream, output: OutputStream) -> Result<ExecResult, PluginError> {
    output
        .blocking_write_and_flush(b"ping\n")
        .map_err(|error| PluginError::Network(format!("write: {error:?}")))?;
    let mut reply = Vec::new();
    loop {
        match input.blocking_read(64) {
            Ok(chunk) if chunk.is_empty() => break,
            Ok(chunk) => {
                reply.extend_from_slice(&chunk);
                if reply.contains(&b'\n') {
                    break;
                }
            }
            Err(StreamError::Closed) => break,
            Err(error) => return Err(PluginError::Network(format!("read: {error:?}"))),
        }
    }
    let reply = String::from_utf8_lossy(&reply).trim().to_owned();
    Ok(ExecResult::Navigate(reply))
}

impl lifecycle::Guest for SocketFs {
    fn init(_config: PluginConfig) -> Result<(), String> {
        Ok(())
    }

    fn shutdown() {}

    fn settings_schema() -> Option<String> {
        None
    }

    fn apply_settings(_json: String) -> Result<(), String> {
        Ok(())
    }
}

export!(SocketFs);
