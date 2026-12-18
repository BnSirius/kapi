//! Outgoing TLS for every reqwest client in the workspace (decision K48).
//!
//! One place builds the `rustls::ClientConfig`: the aws-lc-rs crypto provider (not ring) with
//! the `prefer-post-quantum` feature, so the ClientHello offers the hybrid `X25519MLKEM768`
//! group first and falls back to classical `X25519` / P-256 / P-384 when the server does not
//! support it. Trust roots are the bundled Mozilla set (`webpki-roots`), the same roots
//! reqwest's `rustls-tls` used before; the system store is never consulted.
use std::sync::Arc;

use rustls::crypto::aws_lc_rs::default_provider;
use rustls::{ClientConfig, RootCertStore};

/// The provider used for outgoing TLS (aws-lc-rs, hybrid post-quantum preferred).
pub fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(default_provider())
}

/// The shared client configuration: aws-lc-rs provider, bundled web roots, default (safe)
/// protocol versions (TLS 1.3 and 1.2), no client authentication.
pub fn client_config() -> ClientConfig {
    let roots = RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .expect("aws-lc-rs supports the default protocol versions")
        .with_root_certificates(roots)
        .with_no_client_auth()
}

/// A `reqwest::ClientBuilder` that already uses [`client_config`]. Callers add their own
/// hardening (proxy, redirects, timeouts, resolver) on top.
pub fn client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder().use_preconfigured_tls(client_config())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::NamedGroup;

    #[test]
    fn kx_groups_prefer_hybrid_with_classical_fallback() {
        let groups: Vec<NamedGroup> = provider().kx_groups.iter().map(|g| g.name()).collect();
        assert_eq!(groups[0], NamedGroup::X25519MLKEM768, "{groups:?}");
        assert!(groups.contains(&NamedGroup::X25519), "{groups:?}");
    }

    #[test]
    fn client_hello_offers_hybrid_group_first() {
        let config = Arc::new(client_config());
        let name = "localhost".try_into().unwrap();
        let mut conn = rustls::ClientConnection::new(config, name).unwrap();
        let mut hello = Vec::new();
        conn.write_tls(&mut hello).unwrap();
        let groups = supported_groups(&hello);
        assert_eq!(groups.first(), Some(&0x11ec), "{groups:x?}");
        assert!(groups.contains(&0x001d), "X25519 fallback: {groups:x?}");
    }

    /// Minimal ClientHello walk returning the `supported_groups` extension values.
    fn supported_groups(record: &[u8]) -> Vec<u16> {
        let u16at = |b: &[u8], i: usize| u16::from_be_bytes([b[i], b[i + 1]]) as usize;
        // record header (5) + handshake header (4) + version (2) + random (32)
        let mut i = 5 + 4 + 2 + 32;
        i += 1 + record[i] as usize; // session id
        i += 2 + u16at(record, i); // cipher suites
        i += 1 + record[i] as usize; // compression methods
        let end = i + 2 + u16at(record, i);
        i += 2;
        while i + 4 <= end {
            let (kind, len) = (u16at(record, i), u16at(record, i + 2));
            if kind == 0x000a {
                let list = u16at(record, i + 4);
                return (0..list / 2)
                    .map(|n| u16at(record, i + 6 + 2 * n) as u16)
                    .collect();
            }
            i += 4 + len;
        }
        Vec::new()
    }

    #[test]
    fn builder_produces_a_client() {
        client_builder().build().unwrap();
    }
}
