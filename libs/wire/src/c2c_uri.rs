// SPDX-License-Identifier: Apache-2.0
//! Locality-explicit C2C endpoint URI parser (`local:`, `node:`, `ssh://`, `guest:`)
//! with strict lexical anti-flag-injection rules.

#![forbid(unsafe_code)]

use alloc::string::String;

/// Maximum byte length of a C2C identifier (`service`, `method`, `user`, `peer`, `vm`).
pub const MAX_URI_IDENT_LEN: usize = 64;
/// Maximum byte length of an RFC-1123 hostname or bracketed IPv6 literal.
pub const MAX_URI_HOST_LEN: usize = 253;

/// Lexical or structural URI validation errors (maps to CLI exit code `2`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum C2cUriError {
    Empty,
    UnknownScheme,
    InvalidServiceIdent,
    InvalidMethodIdent,
    InvalidPeerOrVmIdent,
    InvalidUser,
    InvalidHost,
    InvalidPort,
    MissingSeparator,
}

/// Parsed locality-explicit C2C endpoint target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum C2cUri {
    /// Same-node kernel-registered service (`local:<service>`).
    Local { service: String },
    /// Cluster peer node (`node:<peer>/<service>`; gated on `AC-012`).
    Node { peer: String, service: String },
    /// Operational developer SSH bridge (`ssh://<user>@<host>[:<port>]/<service>`).
    Ssh {
        user: String,
        host: String,
        port: Option<u16>,
        service: String,
    },
    /// Tier-3 Linux microVM endpoint (`guest:<vm>/<service>`).
    Guest { vm: String, service: String },
}

/// Validate a C2C `service` or `method` identifier: `[A-Za-z][A-Za-z0-9_]*` (`1..=64` B).
///
/// Requiring a leading ASCII letter strictly prevents option/flag injection (`-p`, `--json`)
/// and shell metacharacter smuggling across every transport.
pub fn is_valid_c2c_ident(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_URI_IDENT_LEN {
        return false;
    }
    if !bytes[0].is_ascii_alphabetic() {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

/// Validate a C2C method name against `[A-Za-z][A-Za-z0-9_]*`.
pub fn validate_method_name(method: &str) -> Result<(), C2cUriError> {
    if is_valid_c2c_ident(method) {
        Ok(())
    } else {
        Err(C2cUriError::InvalidMethodIdent)
    }
}

/// Validate an SSH `user`, cluster `peer`, or guest `vm` label:
/// `[A-Za-z0-9_][A-Za-z0-9._-]*` (`1..=64` B, leading `-` and `.` forbidden).
pub fn is_valid_principal_label(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_URI_IDENT_LEN {
        return false;
    }
    if !(bytes[0].is_ascii_alphanumeric() || bytes[0] == b'_') {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(*b, b'.' | b'_' | b'-'))
}

fn is_valid_ipv4(raw: &str) -> bool {
    let mut parts = 0usize;
    for part in raw.split('.') {
        parts += 1;
        if parts > 4 || part.is_empty() || (part.len() > 1 && part.starts_with('0')) {
            return false;
        }
        if part.parse::<u8>().is_err() {
            return false;
        }
    }
    parts == 4
}

fn is_valid_ipv6_unbracketed(raw: &str) -> bool {
    if raw.is_empty() || raw.len() > 45 || !raw.contains(':') {
        return false;
    }
    // Delegate exact IPv6 grammar check to `core::net::Ipv6Addr`.
    raw.parse::<core::net::Ipv6Addr>().is_ok()
}

/// Validate a host matching `vissh::args::parse_host` (IPv4, IPv6, or RFC-1123 domain).
pub fn validate_host(raw: &str) -> Result<String, C2cUriError> {
    if raw.is_empty() || raw.len() > MAX_URI_HOST_LEN || raw.starts_with('-') {
        return Err(C2cUriError::InvalidHost);
    }
    if is_valid_ipv4(raw) {
        return Ok(String::from(raw));
    }
    if is_valid_ipv6_unbracketed(raw) {
        return Ok(String::from(raw));
    }
    let name = raw.strip_suffix('.').unwrap_or(raw);
    let ok = (1..=MAX_URI_HOST_LEN).contains(&name.len())
        && name.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
        && !name.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    if !ok {
        return Err(C2cUriError::InvalidHost);
    }
    Ok(name.to_ascii_lowercase())
}

fn parse_port(raw: &str) -> Result<u16, C2cUriError> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(C2cUriError::InvalidPort);
    }
    let port: u16 = raw.parse().map_err(|_| C2cUriError::InvalidPort)?;
    if port == 0 {
        return Err(C2cUriError::InvalidPort);
    }
    Ok(port)
}

impl C2cUri {
    /// Parse a locality-explicit C2C endpoint URI.
    pub fn parse(raw: &str) -> Result<Self, C2cUriError> {
        if raw.is_empty() {
            return Err(C2cUriError::Empty);
        }
        if let Some(service) = raw.strip_prefix("local:") {
            if !is_valid_c2c_ident(service) {
                return Err(C2cUriError::InvalidServiceIdent);
            }
            return Ok(Self::Local {
                service: String::from(service),
            });
        }
        if let Some(rest) = raw.strip_prefix("node:") {
            let (peer, service) = rest.split_once('/').ok_or(C2cUriError::MissingSeparator)?;
            if !is_valid_principal_label(peer) {
                return Err(C2cUriError::InvalidPeerOrVmIdent);
            }
            if !is_valid_c2c_ident(service) {
                return Err(C2cUriError::InvalidServiceIdent);
            }
            return Ok(Self::Node {
                peer: String::from(peer),
                service: String::from(service),
            });
        }
        if let Some(rest) = raw.strip_prefix("guest:") {
            let (vm, service) = rest.split_once('/').ok_or(C2cUriError::MissingSeparator)?;
            if !is_valid_principal_label(vm) {
                return Err(C2cUriError::InvalidPeerOrVmIdent);
            }
            if !is_valid_c2c_ident(service) {
                return Err(C2cUriError::InvalidServiceIdent);
            }
            return Ok(Self::Guest {
                vm: String::from(vm),
                service: String::from(service),
            });
        }
        if let Some(rest) = raw.strip_prefix("ssh://") {
            let (authority, service) = rest.split_once('/').ok_or(C2cUriError::MissingSeparator)?;
            if !is_valid_c2c_ident(service) {
                return Err(C2cUriError::InvalidServiceIdent);
            }
            let (user, host_port) = authority
                .split_once('@')
                .ok_or(C2cUriError::MissingSeparator)?;
            if !is_valid_principal_label(user) {
                return Err(C2cUriError::InvalidUser);
            }
            let (host, port) = if let Some(after_open) = host_port.strip_prefix('[') {
                let (v6, tail) = after_open.split_once(']').ok_or(C2cUriError::InvalidHost)?;
                if !is_valid_ipv6_unbracketed(v6) {
                    return Err(C2cUriError::InvalidHost);
                }
                let port = if tail.is_empty() {
                    None
                } else if let Some(p) = tail.strip_prefix(':') {
                    Some(parse_port(p)?)
                } else {
                    return Err(C2cUriError::InvalidPort);
                };
                (String::from(v6), port)
            } else if let Some((h, p)) = host_port.rsplit_once(':') {
                if h.contains(':') {
                    // Unbracketed IPv6 in URI authority is ambiguous with `:port` -> require `[::1]`
                    return Err(C2cUriError::InvalidHost);
                }
                (validate_host(h)?, Some(parse_port(p)?))
            } else {
                (validate_host(host_port)?, None)
            };
            return Ok(Self::Ssh {
                user: String::from(user),
                host,
                port,
                service: String::from(service),
            });
        }
        Err(C2cUriError::UnknownScheme)
    }

    /// Target service short alias / identifier extracted from the URI.
    pub fn service(&self) -> &str {
        match self {
            Self::Local { service }
            | Self::Node { service, .. }
            | Self::Ssh { service, .. }
            | Self::Guest { service, .. } => service,
        }
    }

    /// Whether this URI addresses the local node directly without child processes or network.
    pub const fn is_local(&self) -> bool {
        matches!(self, Self::Local { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_four_locality_schemes_including_ipv6_and_ports() {
        assert_eq!(
            C2cUri::parse("local:diag"),
            Ok(C2cUri::Local {
                service: String::from("diag")
            })
        );
        assert_eq!(
            C2cUri::parse("node:worker_01/verify"),
            Ok(C2cUri::Node {
                peer: String::from("worker_01"),
                service: String::from("verify")
            })
        );
        assert_eq!(
            C2cUri::parse("guest:chrome0/diag"),
            Ok(C2cUri::Guest {
                vm: String::from("chrome0"),
                service: String::from("diag")
            })
        );
        assert_eq!(
            C2cUri::parse("ssh://dmin@10.0.2.15:2222/diag"),
            Ok(C2cUri::Ssh {
                user: String::from("dmin"),
                host: String::from("10.0.2.15"),
                port: Some(2222),
                service: String::from("diag")
            })
        );
        assert_eq!(
            C2cUri::parse("ssh://dev_user@[::1]:2200/verify"),
            Ok(C2cUri::Ssh {
                user: String::from("dev_user"),
                host: String::from("::1"),
                port: Some(2200),
                service: String::from("verify")
            })
        );
    }

    #[test]
    fn blocks_flag_injection_and_shell_metacharacters_across_every_field() {
        let hostile_uris = [
            "local:-p",
            "local:123bad",
            "local:diag;id",
            "node:-oProxyCommand/diag",
            "guest:-flag/diag",
            "ssh://-oProxyCommand=sh@example.com/diag",
            "ssh://dmin@-flag.example.com/diag",
            "ssh://dmin@example.com/--json",
            "ssh://dmin@example.com:0/diag",
            "ssh://dmin@example.com:99999/diag",
            "ssh://dmin@example.com/diag/extra",
            "http://example.com/diag",
        ];
        for bad in hostile_uris {
            assert!(C2cUri::parse(bad).is_err(), "must reject {bad}");
        }
        for bad_method in ["-p", "--help", "1Ping", "Ping;ls", "Ping$IFS", ""] {
            assert_eq!(
                validate_method_name(bad_method),
                Err(C2cUriError::InvalidMethodIdent),
                "must reject method {bad_method}"
            );
        }
        assert_eq!(validate_method_name("StreamSeq"), Ok(()));
    }
}
