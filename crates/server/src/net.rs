//! The one place HTTP clients are built.
//!
//! Every `reqwest::Client` starts from [`client_builder`]; clippy.toml bans reqwest's own
//! constructors everywhere else. The builder carries a TLS configuration made here, for three
//! reasons:
//! - **Licences.** reqwest's `rustls` feature brings aws-lc, whose OpenSSL licence deny.toml
//!   refuses. The workspace enables `rustls-no-provider` instead and hands in rustls with ring
//!   (Apache-2.0 and ISC).
//! - **Roots.** The runtime image has no CA files, so the platform verifier reqwest would otherwise
//!   use trusts nothing there. The Mozilla roots from `webpki-roots` are compiled in, so HTTPS
//!   works the same in the image, on a developer's machine and in CI. No platform verifier code
//!   runs, although reqwest still compiles it in.
//! - **No panic.** With `rustls-no-provider`, a builder without a configuration panics in
//!   `build()` unless a process-wide crypto provider is installed. A preconfigured one never asks
//!   for the process default, and nothing here installs one.
//!
//! The configuration is the rustls defaults: TLS 1.2 and 1.3, certificate and host name checks,
//! no client certificate. ALPN offers only HTTP/1.1, the one protocol the workspace's reqwest
//! speaks. Callers add their own limits (timeouts, redirects, proxy). HTTPS goes only to GitHub for
//! the update check (`update::github`, ADR-139), to the Claude API (`chat::cloud`, ADR-155) and to
//! Discord, WebSockets included (`recorder`, ADR-165); the Sourcebooks gateway talks plain HTTP to
//! the RAG service.
//!
//! - **TLS settings belong in [`tls_config`].** With a preconfigured backend, reqwest ignores its
//!   own TLS options (`min_tls_version`, `add_root_certificate`, `danger_accept_invalid_certs`,
//!   `tls_sni`, `identity`, …) without an error.
//! - **The roots are as fresh as the release.** A root distrusted later stays trusted until an
//!   update, so a release first updates `webpki-roots` and `rustls` and checks the advisories.
//! - **No extra roots.** A proxy that inspects TLS can't be used, since its CA can't be added.

use std::sync::Arc;

use rustls::crypto::ring;
use rustls::{ClientConfig, RootCertStore};

/// The Mozilla root certificates compiled into this binary.
pub fn root_store() -> RootCertStore {
    RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    }
}

/// rustls on ring with the compiled-in roots and HTTP/1.1 ALPN.
pub fn tls_config() -> ClientConfig {
    tls_config_with(root_store())
}

/// [`tls_config`] with other roots, for the tests' own certificate authority.
fn tls_config_with(roots: RootCertStore) -> ClientConfig {
    let mut config = ClientConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("ring supports TLS 1.2 and 1.3")
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    config
}

/// A reqwest builder with [`tls_config`]. Build every HTTP client from this.
///
/// The configuration must be the `rustls::ClientConfig` of the rustls reqwest links against. With
/// another version reqwest would not recognise it and `build()` would fail, which the tests
/// (`tests/net.rs`) would catch.
pub fn client_builder() -> reqwest::ClientBuilder {
    builder_with(tls_config())
}

/// The one sanctioned use of reqwest's own constructor and TLS backend choice: everything else
/// goes through [`client_builder`] (clippy.toml).
#[allow(clippy::disallowed_methods)]
fn builder_with(tls: ClientConfig) -> reqwest::ClientBuilder {
    reqwest::Client::builder().tls_backend_preconfigured(tls)
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::SocketAddr;
    use std::time::Duration;

    use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
    use tokio::io::AsyncReadExt;
    use tokio::net::TcpListener;

    use super::*;

    // Whether a client builds with no process-wide crypto provider is in `tests/net.rs`: that is
    // process-global state, which another test here could change.

    #[test]
    fn the_compiled_in_roots_are_there() {
        assert!(!root_store().is_empty());
        assert_eq!(root_store().len(), webpki_roots::TLS_SERVER_ROOTS.len());
    }

    #[test]
    fn only_http_1_1_is_offered() {
        assert_eq!(tls_config().alpn_protocols, vec![b"http/1.1".to_vec()]);
    }

    /// An HTTPS request runs rustls on this configuration: the peer receives a TLS handshake
    /// record, and the failed handshake is an error, not a panic.
    #[tokio::test]
    async fn an_https_request_starts_a_tls_handshake() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("address").port();
        let peer = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("accept");
            let mut first = [0u8; 1];
            stream.read_exact(&mut first).await.expect("read");
            first[0]
        });

        let client = client_builder()
            .no_proxy()
            .timeout(Duration::from_secs(10))
            .build()
            .expect("client");
        let result = client.get(format!("https://127.0.0.1:{port}/")).send().await;
        assert!(result.is_err(), "the peer never answers the handshake");
        // 0x16: a TLS handshake record (the ClientHello).
        let first = tokio::time::timeout(Duration::from_secs(10), peer)
            .await
            .expect("the client connected")
            .expect("peer task");
        assert_eq!(first, 0x16);
    }

    /// A local HTTPS server whose certificate, for `name`, signs itself. It answers every request
    /// with `ok`. Returns its address and the certificate, to trust it with.
    fn https_server(name: &str) -> (SocketAddr, CertificateDer<'static>) {
        let made = rcgen::generate_simple_self_signed(vec![name.to_owned()]).expect("certificate");
        let cert = made.cert.der().clone();
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(made.signing_key.serialize_der()));
        // With its provider named, so no process-wide default is installed.
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(ring::default_provider()))
            .with_safe_default_protocol_versions()
            .expect("versions")
            .with_no_client_auth()
            .with_single_cert(vec![cert.clone()], key)
            .expect("server config");
        let config = Arc::new(config);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("address");
        std::thread::spawn(move || {
            for tcp in listener.incoming().map_while(Result::ok) {
                let config = Arc::clone(&config);
                std::thread::spawn(move || {
                    let Ok(conn) = rustls::ServerConnection::new(config) else {
                        return;
                    };
                    let mut tls = rustls::StreamOwned::new(conn, tcp);
                    let mut request = [0_u8; 1024];
                    // A refused certificate ends the handshake here, with an error.
                    if tls.read(&mut request).is_ok_and(|read| read > 0) {
                        let _ = tls.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                        );
                        tls.conn.send_close_notify();
                        let _ = tls.flush();
                    }
                });
            }
        });
        (addr, cert)
    }

    async fn fetch(roots: RootCertStore, host: &str, addr: SocketAddr) -> Result<String, String> {
        let client = builder_with(tls_config_with(roots))
            .no_proxy()
            .resolve(host, addr)
            .timeout(Duration::from_secs(10))
            .build()
            .expect("client");
        let url = format!("https://{host}:{}/", addr.port());
        match client.get(url).send().await {
            Ok(response) => Ok(response.text().await.map_err(|err| format!("{err:?}"))?),
            Err(err) => Err(format!("{err:?}")),
        }
    }

    /// The verifier is on: a certificate no root vouches for, or one for another name, is refused,
    /// and the roots handed in are the ones it checks against.
    #[tokio::test]
    async fn certificates_are_checked_against_the_roots_and_the_host_name() {
        let (addr, cert) = https_server("localhost");
        let mut trusted = RootCertStore::empty();
        trusted.add(cert).expect("the certificate is a root");

        let untrusted = fetch(root_store(), "localhost", addr)
            .await
            .expect_err("no compiled-in root vouches for it");
        assert!(untrusted.contains("UnknownIssuer"), "{untrusted}");
        assert_eq!(
            fetch(trusted.clone(), "localhost", addr)
                .await
                .expect("trusted, it is accepted"),
            "ok"
        );
        let elsewhere = fetch(trusted, "elsewhere.example", addr)
            .await
            .expect_err("it is for another name");
        assert!(elsewhere.contains("NotValidForName"), "{elsewhere}");
    }

    /// A TLS stack other than rustls on ring must not creep in through a dependency or a feature:
    /// aws-lc's licence is refused (deny.toml), and native TLS would need the image's missing CA
    /// files and OpenSSL. `Cargo.lock` lists the crates of every target and workspace feature.
    #[test]
    fn the_lock_file_has_no_other_tls_stack() {
        const BANNED: &[&str] = &[
            "aws-lc-rs",
            "aws-lc-sys",
            "aws-lc-fips-sys",
            "openssl",
            "openssl-sys",
            "native-tls",
            "hyper-tls",
            "tokio-native-tls",
        ];
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.lock");
        let lock = std::fs::read_to_string(path).expect("read Cargo.lock");
        let names: Vec<&str> = lock
            .lines()
            .filter_map(|line| line.strip_prefix("name = \""))
            .filter_map(|rest| rest.strip_suffix('"'))
            .collect();
        // Guard against a vacuous pass (an unreadable or reformatted lock file).
        for expected in ["reqwest", "rustls", "ring", "webpki-roots"] {
            assert!(names.contains(&expected), "Cargo.lock does not list {expected}");
        }
        let offenders: Vec<&str> = names
            .iter()
            .copied()
            .filter(|name| BANNED.contains(name))
            .collect();
        assert!(
            offenders.is_empty(),
            "Cargo.lock lists another TLS stack: {offenders:?}"
        );
    }
}
