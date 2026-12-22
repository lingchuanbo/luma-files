//! `[permissions] sockets` rules: parsing, host resolution and enforcement.
//!
//! A manifest opts a filesystem plugin into outbound TCP with
//! `[permissions] sockets = ["host:port", ...]`. Each entry is parsed and
//! validated by [`SocketRule::parse`] when the manifest loads (syntax errors
//! are [`crate::HostError::Manifest`]); [`SocketAllowlist::resolve`] turns the
//! rules into the concrete addresses checked at connect time.
//!
//! # Matching semantics
//!
//! wasmtime-wasi's `socket_addr_check` receives the **resolved** [`SocketAddr`]
//! and the [`SocketAddrUse`], never the host name, so matching happens on IP
//! addresses:
//!
//! * `host` is an IPv4 literal (`127.0.0.1`), a bracketed IPv6 literal
//!   (`[::1]`), a concrete DNS host name (`sftp.example.com`), or `*` (any
//!   address).
//! * `port` is a TCP port `1..=65535` or `*` (any port).
//! * Host names are resolved once with [`ToSocketAddrs`] when the plugin is
//!   opened; the resulting addresses are the allowlist for that instance. If
//!   DNS changes, reopen the plugin. An unresolvable host name fails
//!   [`SocketAllowlist::resolve`], so opening the plugin reports it instead of
//!   silently denying every connection.
//! * Wildcard host names such as `*.example.com` are **rejected** at manifest
//!   validation: an IP-only check cannot enforce a domain suffix. List the
//!   concrete hosts (or use `*` for any address).
//! * Only `TcpConnect` to an allowed address is permitted. wasmtime performs
//!   the implicit bind of an unbound socket through the address check as
//!   `TcpBind` of the unspecified address on port 0; that single shape is
//!   allowed so `start-connect` works on an unbound socket. Explicit binds to
//!   any real address, `TcpListen`, `TcpAccept` and every UDP use are denied.
//! * IPv4-mapped IPv6 addresses (`::ffff:127.0.0.1`) are compared as the IPv4
//!   address they map to, so `127.0.0.1:22` also matches that form.
//!
//! Name lookup (`wasi:sockets/ip-name-lookup`) is enabled by the caller
//! whenever at least one rule exists; only TCP connects are filtered. UDP and
//! HTTP are not enabled at all.

use std::fmt;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};

use wasmtime_wasi::sockets::SocketAddrUse;

/// The host part of a `[permissions] sockets` rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SocketHost {
    /// `*`: any IPv4 or IPv6 address.
    Any,
    /// An IPv4 or IPv6 literal. IPv6 literals are written in brackets
    /// (`[::1]:22`) because the rule itself is `host:port`.
    Ip(IpAddr),
    /// A concrete DNS host name, lowercased with at most one trailing dot
    /// removed. It is resolved once when the plugin is opened.
    Name(String),
}

/// The port part of a `[permissions] sockets` rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SocketPort {
    /// `*`: any TCP port.
    Any,
    /// One TCP port in `1..=65535`.
    Fixed(u16),
}

/// One validated `[permissions] sockets` entry: `host:port`.
///
/// ```text
/// 127.0.0.1:2222      one IPv4 address, one port
/// [::1]:2222          one IPv6 address, one port (brackets are required)
/// sftp.example.com:22 one concrete host name (resolved when the plugin opens)
/// 127.0.0.1:*         one address, any port
/// *:22                any address, one port
/// *:*                 any address and any port (unrestricted TCP)
/// ```
///
/// Wildcard host names (`*.example.com`) are rejected; see the module docs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SocketRule {
    /// Address matcher: an IP literal, a concrete host name, or any address.
    pub host: SocketHost,
    /// Port matcher: one port or any port.
    pub port: SocketPort,
}

impl SocketRule {
    /// Parse and validate one `sockets = [...]` entry.
    ///
    /// # Errors
    ///
    /// Returns a human-readable reason when the entry is empty, is not written
    /// as `host:port`, has an invalid host (including wildcard host names
    /// other than a lone `*`), or has a port that is not `*` or a number in
    /// `1..=65535`.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let raw = raw.trim();
        if raw.is_empty() {
            return Err("expected `host:port`, got an empty entry".to_owned());
        }
        if raw.chars().any(char::is_whitespace) {
            return Err("must not contain whitespace".to_owned());
        }
        let (host_text, port_text) = split_host_port(raw)?;
        let port = parse_port(port_text)?;
        let host = parse_host(host_text)?;
        Ok(Self { host, port })
    }

    /// Whether this rule names a DNS host name rather than an IP literal.
    pub fn is_hostname(&self) -> bool {
        matches!(self.host, SocketHost::Name(_))
    }
}

impl fmt::Display for SocketRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.host {
            SocketHost::Any => f.write_str("*")?,
            SocketHost::Ip(ip @ IpAddr::V4(_)) => write!(f, "{ip}")?,
            SocketHost::Ip(ip @ IpAddr::V6(_)) => write!(f, "[{ip}]")?,
            SocketHost::Name(name) => f.write_str(name)?,
        }
        f.write_str(":")?;
        match self.port {
            SocketPort::Any => f.write_str("*"),
            SocketPort::Fixed(port) => write!(f, "{port}"),
        }
    }
}

/// Split `raw` into host and port text, handling the bracketed IPv6 form.
fn split_host_port(raw: &str) -> Result<(&str, &str), String> {
    if let Some(rest) = raw.strip_prefix('[') {
        let Some((host, after)) = rest.split_once(']') else {
            return Err("bracketed IPv6 address is missing `]`".to_owned());
        };
        let Some(port) = after.strip_prefix(':') else {
            return Err("expected `:port` after the bracketed address".to_owned());
        };
        if host.is_empty() {
            return Err("missing host before `:port`".to_owned());
        }
        if host.parse::<std::net::Ipv6Addr>().is_err() {
            return Err(
                "brackets are only for IPv6 addresses such as `[::1]:22` (zone IDs are not supported)"
                    .to_owned(),
            );
        }
        return Ok((host, port));
    }
    let Some((host, port)) = raw.rsplit_once(':') else {
        return Err("missing `:port` (expected `host:port`)".to_owned());
    };
    if host.is_empty() {
        return Err("missing host before `:port`".to_owned());
    }
    if host.contains('/') {
        return Err("must be `host:port` without a scheme or path".to_owned());
    }
    if host.contains(':') {
        return Err("IPv6 addresses must be bracketed, for example `[::1]:22`".to_owned());
    }
    Ok((host, port))
}

/// Parse the port part: `*` or a TCP port in `1..=65535`.
fn parse_port(text: &str) -> Result<SocketPort, String> {
    if text == "*" {
        return Ok(SocketPort::Any);
    }
    if text.is_empty() {
        return Err("missing port after `:`".to_owned());
    }
    if !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(format!(
            "invalid port {text:?} (expected a number from 1 to 65535, or `*`)"
        ));
    }
    let port: u16 = text.parse().map_err(|_| {
        format!("invalid port {text:?} (expected a number from 1 to 65535, or `*`)")
    })?;
    if port == 0 {
        return Err("port 0 is not a valid TCP destination (use 1 to 65535, or `*`)".to_owned());
    }
    Ok(SocketPort::Fixed(port))
}

/// Parse the host part: `*`, an IP literal or a concrete DNS host name.
fn parse_host(text: &str) -> Result<SocketHost, String> {
    if text == "*" {
        return Ok(SocketHost::Any);
    }
    if text.contains('*') {
        return Err(format!(
            "wildcard host pattern {text:?} is not supported (the host sees only resolved \
             IP addresses, so a domain pattern cannot be enforced); list concrete host names \
             or IP addresses, or use `*` for any address"
        ));
    }
    if text.contains('[') || text.contains(']') {
        return Err("unexpected brackets in host".to_owned());
    }
    if let Ok(ip) = text.parse::<IpAddr>() {
        return Ok(SocketHost::Ip(ip));
    }
    // Strings made only of digits and dots that did not parse as an IPv4
    // address (for example `256.0.0.1` or `1.2.3`) are malformed addresses,
    // not host names to hand to DNS.
    if text
        .bytes()
        .all(|byte| byte.is_ascii_digit() || byte == b'.')
    {
        return Err(format!(
            "invalid IPv4 address {text:?} (expected four octets 0-255)"
        ));
    }
    validate_hostname(text)?;
    let name = text.trim_end_matches('.').to_ascii_lowercase();
    Ok(SocketHost::Name(name))
}

/// Validate a DNS host name: dot-separated labels of ASCII letters, digits and
/// hyphens, 1..=63 characters per label, 253 characters total, no leading or
/// trailing hyphen in a label. A single trailing dot is allowed and ignored.
fn validate_hostname(text: &str) -> Result<(), String> {
    let name = text.strip_suffix('.').unwrap_or(text);
    if name.is_empty() {
        return Err("missing host name".to_owned());
    }
    if !name.is_ascii() {
        return Err(format!(
            "host name {text:?} must be ASCII (use its punycode form for international names)"
        ));
    }
    if name.len() > 253 {
        return Err(format!("host name {text:?} is longer than 253 characters"));
    }
    for label in name.split('.') {
        if label.is_empty() {
            return Err(format!("host name {text:?} contains an empty label"));
        }
        if label.len() > 63 {
            return Err(format!(
                "host name {text:?} has a label longer than 63 characters"
            ));
        }
        let bad_char = label
            .bytes()
            .any(|byte| !(byte.is_ascii_alphanumeric() || byte == b'-'));
        if bad_char {
            return Err(format!(
                "host name {text:?} contains characters other than ASCII letters, digits, \
                 hyphens and dots"
            ));
        }
        if label.starts_with('-') || label.ends_with('-') {
            return Err(format!(
                "host name {text:?} has a label that starts or ends with `-`"
            ));
        }
    }
    Ok(())
}

/// Map an IPv4-mapped IPv6 address to its IPv4 address so both spellings
/// compare equal.
fn canonical_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        },
        v4 => v4,
    }
}

/// A rule after host names have been resolved to IP addresses.
#[derive(Debug, Clone)]
struct ResolvedRule {
    /// `None` means any address; otherwise the exact allowed addresses.
    hosts: Option<Vec<IpAddr>>,
    port: SocketPort,
}

impl ResolvedRule {
    fn allows(&self, ip: IpAddr, port: u16) -> bool {
        let port_ok = match self.port {
            SocketPort::Any => true,
            SocketPort::Fixed(allowed) => allowed == port,
        };
        if !port_ok {
            return false;
        }
        match &self.hosts {
            None => true,
            Some(hosts) => hosts.contains(&ip),
        }
    }
}

/// The concrete allowlist built from a manifest's validated socket rules.
///
/// Created once per [`crate::WasmFsPlugin`] instance by resolving host-name
/// rules, then consulted by wasmtime-wasi's `socket_addr_check` for every
/// address use. An empty allowlist denies everything.
#[derive(Debug, Clone, Default)]
pub(crate) struct SocketAllowlist {
    rules: Vec<ResolvedRule>,
}

impl SocketAllowlist {
    /// Resolve `rules` into concrete addresses.
    ///
    /// IP literals need no lookup. Every host-name rule is resolved once with
    /// the system resolver; if any host name cannot be resolved this returns a
    /// human-readable error so opening the plugin fails fast rather than
    /// silently denying every connection.
    pub(crate) fn resolve(rules: &[SocketRule]) -> Result<Self, String> {
        Self::resolve_with(rules, |name, port| {
            (name, port).to_socket_addrs().map(Iterator::collect)
        })
    }

    /// [`Self::resolve`] with an injectable host-name lookup, so tests can
    /// exercise resolution failures without touching real DNS.
    fn resolve_with<F>(rules: &[SocketRule], mut lookup: F) -> Result<Self, String>
    where
        F: FnMut(&str, u16) -> std::io::Result<Vec<SocketAddr>>,
    {
        let mut resolved = Vec::with_capacity(rules.len());
        for rule in rules {
            let hosts = match &rule.host {
                SocketHost::Any => None,
                SocketHost::Ip(ip) => Some(vec![canonical_ip(*ip)]),
                SocketHost::Name(name) => {
                    let addresses = lookup(name, 0)
                        .map_err(|error| format!("cannot resolve socket rule `{rule}`: {error}"))?;
                    let mut ips: Vec<IpAddr> = addresses
                        .into_iter()
                        .map(|address| canonical_ip(address.ip()))
                        .collect();
                    if ips.is_empty() {
                        return Err(format!(
                            "cannot resolve socket rule `{rule}`: the resolver returned no addresses"
                        ));
                    }
                    ips.sort_by_key(|ip| ip.to_string());
                    ips.dedup();
                    Some(ips)
                }
            };
            resolved.push(ResolvedRule {
                hosts,
                port: rule.port,
            });
        }
        Ok(Self { rules: resolved })
    }

    /// Whether the allowlist has no rules at all (every socket use denied).
    pub(crate) fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// Whether `use_` of `addr` is permitted.
    ///
    /// Only outbound TCP connects to an allowed address/port pass. The
    /// implicit unspecified-address ephemeral bind wasmtime performs before
    /// checking a connect on an unbound socket is allowed so that connect
    /// works; every other bind/listen/accept use and all UDP uses are denied.
    pub(crate) fn allows(&self, addr: SocketAddr, use_: SocketAddrUse) -> bool {
        if self.rules.is_empty() {
            return false;
        }
        match use_ {
            SocketAddrUse::TcpConnect => {
                let ip = canonical_ip(addr.ip());
                self.rules.iter().any(|rule| rule.allows(ip, addr.port()))
            }
            SocketAddrUse::TcpBind => canonical_ip(addr.ip()).is_unspecified() && addr.port() == 0,
            SocketAddrUse::TcpListen
            | SocketAddrUse::TcpAccept
            | SocketAddrUse::UdpBind
            | SocketAddrUse::UdpSend
            | SocketAddrUse::UdpReceive => false,
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn rule(raw: &str) -> SocketRule {
        SocketRule::parse(raw).unwrap_or_else(|error| panic!("{raw:?} should parse: {error}"))
    }

    fn addr(text: &str) -> SocketAddr {
        text.parse().unwrap()
    }

    fn allows(allowlist: &SocketAllowlist, target: &str, use_: SocketAddrUse) -> bool {
        allowlist.allows(addr(target), use_)
    }

    #[test]
    fn parses_valid_rules_and_normalizes_names() {
        assert_eq!(
            rule("127.0.0.1:2222"),
            SocketRule {
                host: SocketHost::Ip("127.0.0.1".parse().unwrap()),
                port: SocketPort::Fixed(2222),
            }
        );
        assert_eq!(
            rule("[::1]:22"),
            SocketRule {
                host: SocketHost::Ip("::1".parse().unwrap()),
                port: SocketPort::Fixed(22),
            }
        );
        assert_eq!(
            rule("Sftp.Example.COM.:22"),
            SocketRule {
                host: SocketHost::Name("sftp.example.com".to_owned()),
                port: SocketPort::Fixed(22),
            }
        );
        assert_eq!(rule("localhost:022").port, SocketPort::Fixed(22));
        assert_eq!(rule("127.0.0.1:*").port, SocketPort::Any);
        assert_eq!(rule("*:22").host, SocketHost::Any);
        assert_eq!(rule("*:*").port, SocketPort::Any);
        assert_eq!(rule("*:*").host, SocketHost::Any);
        assert_eq!(rule("  example.com:443  ").to_string(), "example.com:443");
        assert!(rule("sftp.example.com:22").is_hostname());
        assert!(!rule("127.0.0.1:22").is_hostname());
        assert_eq!(rule("[::1]:2222").to_string(), "[::1]:2222");
        assert_eq!(rule("*:22").to_string(), "*:22");
    }

    #[test]
    fn error_messages_name_the_problem() {
        for (raw, expected) in [
            ("", "empty"),
            ("example.com", "host:port"),
            (":22", "missing host"),
            ("example.com:", "missing port"),
            ("example.com:0", "port 0"),
            ("example.com:65536", "invalid port"),
            ("example.com:abc", "invalid port"),
            ("example.com:+22", "invalid port"),
            ("example.com:22:33", "bracketed"),
            ("::1:22", "bracketed"),
            ("[::1:22", "missing `]`"),
            ("[::1]22", "`:port`"),
            ("[]:22", "missing host"),
            ("[example.com]:22", "only for IPv6"),
            ("[127.0.0.1]:22", "only for IPv6"),
            ("*.example.com:22", "wildcard host pattern"),
            ("*sftp.example.com:22", "wildcard host pattern"),
            ("bad host:22", "whitespace"),
            ("https://example.com:443", "scheme or path"),
            ("sftp/example.com:22", "scheme or path"),
            ("-bad.example.com:22", "starts or ends with"),
            ("bad-.example.com:22", "starts or ends with"),
            ("a..example.com:22", "empty label"),
            (".example.com:22", "empty label"),
            ("256.0.0.1:22", "invalid IPv4"),
            ("1.2.3:22", "invalid IPv4"),
            ("exämple.com:22", "ASCII"),
        ] {
            let error = SocketRule::parse(raw)
                .err()
                .unwrap_or_else(|| panic!("{raw:?} should be rejected"));
            assert!(
                error.contains(expected),
                "{raw:?}: {error:?} should mention {expected:?}"
            );
        }
    }

    #[test]
    fn malformed_rules_are_all_rejected() {
        let cases = [
            "",
            "   ",
            "example.com",
            ":22",
            "example.com:",
            "example.com:0",
            "example.com:65536",
            "example.com:abc",
            "example.com:+22",
            "example.com:22:33",
            "::1:22",
            "[::1:22",
            "[::1]22",
            "[]:22",
            "[example.com]:22",
            "[127.0.0.1]:22",
            "*.example.com:22",
            "*sftp.example.com:22",
            "bad host:22",
            "https://example.com:443",
            "sftp/example.com:22",
            "-bad.example.com:22",
            "bad-.example.com:22",
            "a..example.com:22",
            ".example.com:22",
            "256.0.0.1:22",
            "1.2.3:22",
            "exämple.com:22",
        ];
        for raw in cases {
            assert!(
                SocketRule::parse(raw).is_err(),
                "{raw:?} should be rejected"
            );
        }
    }

    #[test]
    fn an_empty_allowlist_denies_every_use() {
        let allowlist = SocketAllowlist::resolve(&[]).unwrap();
        assert!(allowlist.is_empty());
        for target in ["127.0.0.1:22", "0.0.0.0:0", "[::]:0"] {
            assert!(!allows(&allowlist, target, SocketAddrUse::TcpConnect));
            assert!(!allows(&allowlist, target, SocketAddrUse::TcpBind));
        }
        assert!(!allows(
            &allowlist,
            "127.0.0.1:22",
            SocketAddrUse::TcpListen
        ));
        assert!(!allows(&allowlist, "127.0.0.1:22", SocketAddrUse::UdpSend));
    }

    #[test]
    fn connects_are_matched_on_host_and_port() {
        let allowlist =
            SocketAllowlist::resolve(&[rule("127.0.0.1:2222"), rule("10.0.0.5:*"), rule("*:8022")])
                .unwrap();
        // Exact address and port.
        assert!(allows(
            &allowlist,
            "127.0.0.1:2222",
            SocketAddrUse::TcpConnect
        ));
        assert!(!allows(
            &allowlist,
            "127.0.0.1:2223",
            SocketAddrUse::TcpConnect
        ));
        assert!(!allows(
            &allowlist,
            "127.0.0.2:2222",
            SocketAddrUse::TcpConnect
        ));
        // Fixed host with any port.
        assert!(allows(&allowlist, "10.0.0.5:1", SocketAddrUse::TcpConnect));
        assert!(allows(
            &allowlist,
            "10.0.0.5:65535",
            SocketAddrUse::TcpConnect
        ));
        assert!(!allows(
            &allowlist,
            "10.0.0.6:22",
            SocketAddrUse::TcpConnect
        ));
        // Any host with one fixed port.
        assert!(allows(
            &allowlist,
            "192.168.1.9:8022",
            SocketAddrUse::TcpConnect
        ));
        assert!(allows(
            &allowlist,
            "[2001:db8::1]:8022",
            SocketAddrUse::TcpConnect
        ));
        assert!(!allows(
            &allowlist,
            "192.168.1.9:22",
            SocketAddrUse::TcpConnect
        ));
    }

    #[test]
    fn ipv4_mapped_ipv6_matches_the_ipv4_rule() {
        let allowlist = SocketAllowlist::resolve(&[rule("127.0.0.1:2222")]).unwrap();
        assert!(allows(
            &allowlist,
            "[::ffff:127.0.0.1]:2222",
            SocketAddrUse::TcpConnect
        ));
        assert!(!allows(
            &allowlist,
            "[::ffff:127.0.0.1]:2223",
            SocketAddrUse::TcpConnect
        ));
    }

    #[test]
    fn wildcard_host_and_port_allow_everything_explicitly() {
        let allowlist = SocketAllowlist::resolve(&[rule("*:*")]).unwrap();
        assert!(allows(
            &allowlist,
            "203.0.113.4:443",
            SocketAddrUse::TcpConnect
        ));
        assert!(allows(
            &allowlist,
            "[2001:db8::7]:22",
            SocketAddrUse::TcpConnect
        ));
    }

    #[test]
    fn only_outbound_tcp_connect_and_the_implicit_bind_are_allowed() {
        let allowlist = SocketAllowlist::resolve(&[rule("*:*")]).unwrap();
        // wasmtime checks the unspecified address (port 0) before implicitly
        // binding an unbound socket in `start-connect`.
        assert!(allows(&allowlist, "0.0.0.0:0", SocketAddrUse::TcpBind));
        assert!(allows(&allowlist, "[::]:0", SocketAddrUse::TcpBind));
        // A real bind, listening, accepting and UDP are never permitted.
        assert!(!allows(&allowlist, "127.0.0.1:0", SocketAddrUse::TcpBind));
        assert!(!allows(&allowlist, "0.0.0.0:2222", SocketAddrUse::TcpBind));
        assert!(!allows(
            &allowlist,
            "127.0.0.1:2222",
            SocketAddrUse::TcpListen
        ));
        assert!(!allows(
            &allowlist,
            "127.0.0.1:2222",
            SocketAddrUse::TcpAccept
        ));
        assert!(!allows(&allowlist, "0.0.0.0:0", SocketAddrUse::UdpBind));
        assert!(!allows(
            &allowlist,
            "127.0.0.1:2222",
            SocketAddrUse::UdpSend
        ));
        assert!(!allows(
            &allowlist,
            "127.0.0.1:2222",
            SocketAddrUse::UdpReceive
        ));
    }

    #[test]
    fn host_names_resolve_to_addresses_at_open() {
        // `localhost` is local-only; every supported OS resolves it without
        // external DNS. The rule uses port `*` so only resolution matters.
        let allowlist = SocketAllowlist::resolve(&[rule("localhost:*")]).unwrap();
        let addresses: Vec<SocketAddr> = ("localhost", 0u16)
            .to_socket_addrs()
            .unwrap()
            .map(|address| SocketAddr::new(address.ip(), 2222))
            .collect::<Vec<_>>();
        assert!(!addresses.is_empty());
        for target in addresses {
            assert!(
                allowlist.allows(target, SocketAddrUse::TcpConnect),
                "{target} should be allowed by the resolved localhost rule"
            );
        }
    }

    #[test]
    fn a_host_name_rule_does_not_match_other_addresses() {
        let allowlist = SocketAllowlist::resolve(&[rule("localhost:2222")]).unwrap();
        assert!(!allows(
            &allowlist,
            "192.0.2.1:2222",
            SocketAddrUse::TcpConnect
        ));
        assert!(!allows(
            &allowlist,
            "192.0.2.1:2223",
            SocketAddrUse::TcpConnect
        ));
    }

    #[test]
    fn an_unresolvable_host_name_rule_is_reported_instead_of_ignored() {
        let rules = [rule("missing.invalid:22")];
        let failed = SocketAllowlist::resolve_with(&rules, |name, port| {
            assert_eq!((name, port), ("missing.invalid", 0));
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "no such host is known",
            ))
        })
        .expect_err("a resolver failure must fail the allowlist");
        assert!(failed.contains("cannot resolve socket rule"), "{failed}");
        assert!(failed.contains("missing.invalid:22"), "{failed}");
        assert!(failed.contains("no such host is known"), "{failed}");

        let empty = SocketAllowlist::resolve_with(&rules, |_, _| Ok(Vec::new()))
            .expect_err("an empty resolver answer must fail the allowlist");
        assert!(empty.contains("no addresses"), "{empty}");
        assert!(empty.contains("missing.invalid:22"), "{empty}");
    }
}
