//! The address grammar of `--serve`.
//!
//! One pure function turns the optional value of the flag into a bind
//! address: a bare port binds on loopback, a full `IP:PORT` binds where the
//! user says. A host name is never resolved — an IP literal is required — so
//! a typo cannot silently depend on the machine's DNS.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

/// Parse the value of `--serve[=ADDR]` into a bind address.
///
/// The accepted spellings:
///
/// | Typed | Binds |
/// | --- | --- |
/// | `9000` | `127.0.0.1:9000` |
/// | `0.0.0.0:9000` | `0.0.0.0:9000` |
/// | `[::1]:9000` | `[::1]:9000` |
/// | `127.0.0.1:0` | `127.0.0.1:0` (the OS picks a free port) |
///
/// Everything else — an empty value, a name such as `docs`, a host name such
/// as `localhost:80`, a port out of range, or a bare IPv6 literal — is
/// refused; IPv6 must use the bracketed form.
pub fn parse_bind_addr(value: &str) -> Result<SocketAddr, String> {
    if value.is_empty() {
        return Err("the serve address is empty: expected a port or IP:PORT".to_string());
    }

    if value.bytes().all(|byte| byte.is_ascii_digit()) {
        let port = value.parse::<u16>().map_err(|_| {
            format!("invalid serve port '{value}': expected a port between 0 and 65535")
        })?;
        return Ok(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port));
    }

    value.parse::<SocketAddr>().map_err(|_| {
        format!(
            "invalid serve address '{value}': expected a port or an IP:PORT \
             (a host name is not resolved; IPv6 needs the bracketed form)"
        )
    })
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use super::*;

    fn parse(value: &str) -> SocketAddr {
        parse_bind_addr(value).expect("value should parse")
    }

    fn refuse(value: &str) -> String {
        parse_bind_addr(value).expect_err("value should be refused")
    }

    #[test]
    fn a_bare_port_binds_on_loopback() {
        assert_eq!(parse("9000"), "127.0.0.1:9000".parse().unwrap());
    }

    #[test]
    fn an_address_binds_where_the_user_says() {
        assert_eq!(parse("0.0.0.0:9000"), "0.0.0.0:9000".parse().unwrap());
        assert_eq!(parse("127.0.0.1:8321"), "127.0.0.1:8321".parse().unwrap());
    }

    #[test]
    fn a_bracketed_ipv6_address_is_accepted() {
        assert_eq!(parse("[::1]:9000"), "[::1]:9000".parse().unwrap());
    }

    #[test]
    fn port_zero_is_accepted() {
        assert_eq!(parse("0"), "127.0.0.1:0".parse().unwrap());
        assert_eq!(parse("127.0.0.1:0"), "127.0.0.1:0".parse().unwrap());
    }

    #[test]
    fn an_out_of_range_port_is_refused() {
        let message = refuse("99999");
        assert!(
            message.contains("between 0 and 65535"),
            "unexpected error text: {message}"
        );
    }

    #[test]
    fn an_empty_value_is_refused() {
        let message = refuse("");
        assert!(
            message.contains("expected a port or IP:PORT"),
            "unexpected error text: {message}"
        );
    }

    #[test]
    fn a_host_name_is_not_resolved() {
        let message = refuse("localhost:80");
        assert!(
            message.contains("a host name is not resolved"),
            "unexpected error text: {message}"
        );
    }

    #[test]
    fn a_bare_ipv6_literal_is_refused() {
        let message = refuse("::1");
        assert!(
            message.contains("bracketed form"),
            "unexpected error text: {message}"
        );
    }

    #[test]
    fn a_non_address_is_refused() {
        let message = refuse("docs");
        assert!(
            message.contains("expected a port or an IP:PORT"),
            "unexpected error text: {message}"
        );
    }

    #[test]
    fn a_portless_address_is_refused() {
        let message = refuse("127.0.0.1");
        assert!(
            message.contains("expected a port or an IP:PORT"),
            "unexpected error text: {message}"
        );
    }

    #[test]
    fn socket_addresses_round_trip_through_display() {
        for value in ["127.0.0.1:8321", "[::1]:9000", "0.0.0.0:9000"] {
            let addr: SocketAddr = value.parse().unwrap();
            assert_eq!(parse(&addr.to_string()), addr);
        }
    }
}
