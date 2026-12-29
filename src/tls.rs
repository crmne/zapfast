//! Extra trust roots from the file named by `ZAPFAST_CA_BUNDLE`.
//!
//! The protocol library trusts only the Mozilla roots built into the binary,
//! so a network that re-signs TLS with a company authority fails with "TLS
//! failure". When the variable names a PEM bundle, such as
//! `/etc/ssl/certs/ca-certificates.crt`, its certificates replace the built-in
//! roots for the WhatsApp WebSocket, for the library's own HTTP requests (one of
//! which linking needs), and for the downloads that use the shared HTTP agent.

use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use rustls::RootCertStore;
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use whatsapp_rust::http::UreqHttpClient;
use whatsapp_rust::transport::{Connector, default_tls_connector};

const VAR: &str = "ZAPFAST_CA_BUNDLE";

/// Single-host resumption sizing, as the library's own connector uses.
const RESUMPTION_TICKETS: usize = 16;

/// The certificates in the PEM file at `path` that can serve as trust roots;
/// `None`, after saying why, when it cannot be read or holds none.
fn read_bundle(path: &Path) -> Option<Vec<CertificateDer<'static>>> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            log::error!(
                "{VAR} {}: {error}; using the built-in roots",
                path.display()
            );
            return None;
        }
    };
    // A PEM block can decode without holding a certificate. Either client
    // would then trust no root at all, so each one is checked here first.
    let mut certs = Vec::new();
    let mut unusable = 0;
    for item in CertificateDer::pem_slice_iter(&bytes) {
        match item {
            Ok(cert) if RootCertStore::empty().add(cert.clone()).is_ok() => certs.push(cert),
            _ => unusable += 1,
        }
    }
    if certs.is_empty() {
        log::error!(
            "{VAR} {}: no usable certificates found; using the built-in roots",
            path.display()
        );
        return None;
    }
    if unusable > 0 {
        log::warn!(
            "{VAR} {}: {unusable} certificates could not be used ({} were)",
            path.display(),
            certs.len()
        );
    }
    log::info!(
        "trusting {} certificates from {VAR} {}",
        certs.len(),
        path.display()
    );
    Some(certs)
}

fn bundle() -> Option<&'static [CertificateDer<'static>]> {
    static BUNDLE: OnceLock<Option<Vec<CertificateDer<'static>>>> = OnceLock::new();
    BUNDLE
        .get_or_init(|| {
            let path = std::env::var_os(VAR).filter(|path| !path.is_empty())?;
            read_bundle(Path::new(&path))
        })
        .as_deref()
}

fn ureq_roots(certs: &[CertificateDer<'static>]) -> ureq::tls::RootCerts {
    let certs: Vec<_> = certs
        .iter()
        .map(|der| ureq::tls::Certificate::from_der(der.as_ref()).to_owned())
        .collect();
    ureq::tls::RootCerts::new_with_certs(&certs)
}

/// The roots for ureq clients: the bundle when set, otherwise ureq's default.
pub fn ureq_config() -> ureq::tls::TlsConfig {
    let mut builder = ureq::tls::TlsConfig::builder();
    if let Some(certs) = bundle() {
        builder = builder.root_certs(ureq_roots(certs));
    }
    builder.build()
}

/// The client for the protocol library's own requests when they go out
/// without a proxy: `None` without a bundle, which leaves the library its own.
pub fn direct_http_client() -> Option<UreqHttpClient> {
    bundle().map(library_client)
}

/// The library's own client, trusting `certs`. It limits its connections and
/// buffers as the library does (`build_agent` in its ureq client), and gives
/// up connecting as soon, so an address that never answers still leaves time
/// for the next one before the version request linking needs times out.
fn library_client(certs: &[CertificateDer<'static>]) -> UreqHttpClient {
    let agent = ureq::Agent::config_builder()
        .input_buffer_size(16 * 1024)
        .output_buffer_size(16 * 1024)
        .max_idle_connections(3)
        .max_idle_connections_per_host(2)
        .timeout_connect(Some(Duration::from_secs(10)))
        .tls_config(
            UreqHttpClient::tls_config_builder()
                .root_certs(ureq_roots(certs))
                .build(),
        )
        .build()
        .new_agent();
    UreqHttpClient::with_agent(agent)
}

/// The TLS connector for the WhatsApp WebSocket.
pub fn connector() -> Result<Connector, anyhow::Error> {
    let Some(certs) = bundle() else {
        return Ok(default_tls_connector()?);
    };
    let mut roots = RootCertStore::empty();
    roots.add_parsable_certificates(certs.iter().cloned());
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.resumption = rustls::client::Resumption::in_memory_sessions(RESUMPTION_TICKETS);
    Ok(Connector::Rustls(tokio_rustls::TlsConnector::from(
        Arc::new(config),
    )))
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::PathBuf;

    use rustls::pki_types::pem::PemObject;

    use super::*;

    /// Self-signed authorities made with `openssl req -x509`; their keys were
    /// discarded.
    const AUTHORITY: &str = "-----BEGIN CERTIFICATE-----\n\
MIIBZzCCAQ2gAwIBAgIBATAKBggqhkjOPQQDAjAjMSEwHwYDVQQDDBhaYXBGYXN0\n\
IHRlc3QgYXV0aG9yaXR5IDEwHhcNMjYxMjExMjEyNDAzWhcNMzYxMjA4MjEyNDAz\n\
WjAjMSEwHwYDVQQDDBhaYXBGYXN0IHRlc3QgYXV0aG9yaXR5IDEwWTATBgcqhkjO\n\
PQIBBggqhkjOPQMBBwNCAAR4B0WSVB4ikv/+CyANy0NggcwgEiPK+zHTFnA9XvX+\n\
DD7Lgt3NjUFsYVfRi8EDEXZ3QjFZu+g2nVabNAYXplMuozIwMDAdBgNVHQ4EFgQU\n\
s0SkUw2/j6MH1lmmGS07Qx+gM+MwDwYDVR0TAQH/BAUwAwEB/zAKBggqhkjOPQQD\n\
AgNIADBFAiEApgr3lqZy0G3IhrgJ8hXv1e8vyzJdPZirAG9J4rvG0eACIGjeXUlW\n\
yTUBq1VrM8V8NELWYdZoohKMYXaxtOred6Uv\n\
-----END CERTIFICATE-----\n";

    const OTHER_AUTHORITY: &str = "-----BEGIN CERTIFICATE-----\n\
MIIBZjCCAQ2gAwIBAgIBAjAKBggqhkjOPQQDAjAjMSEwHwYDVQQDDBhaYXBGYXN0\n\
IHRlc3QgYXV0aG9yaXR5IDIwHhcNMjYxMjExMjEyNDAzWhcNMzYxMjA4MjEyNDAz\n\
WjAjMSEwHwYDVQQDDBhaYXBGYXN0IHRlc3QgYXV0aG9yaXR5IDIwWTATBgcqhkjO\n\
PQIBBggqhkjOPQMBBwNCAASLIXSRgBbW3Ay7i4QDetMFmTV7vYe5Ce22134ORGZr\n\
KV41mvk8u9zCzJs4MGSZFrPmCVcieFbXAQMIIutYiD+eozIwMDAdBgNVHQ4EFgQU\n\
ZsqIdcwZsBxaKWuu6JZzRliE800wDwYDVR0TAQH/BAUwAwEB/zAKBggqhkjOPQQD\n\
AgNHADBEAiBzoI2DIKNfj/tcPPCJ/3uLSGe2eydJbfahwuOUN90SuwIgUgJGQRS3\n\
F6Uv54D54Hwo61grm6vNJVO9k8sSQh3IVn4=\n\
-----END CERTIFICATE-----\n";

    /// Signed `SERVER`, a certificate for localhost.
    pub(crate) const SERVER_AUTHORITY: &str = "-----BEGIN CERTIFICATE-----\n\
MIIBajCCAQ+gAwIBAgIBAzAKBggqhkjOPQQDAjAjMSEwHwYDVQQDDBhaYXBGYXN0\n\
IHRlc3QgYXV0aG9yaXR5IDMwIBcNMjYxMjI0MTM1ODQ4WhgPMjEyNjExMzAxMzU4\n\
NDhaMCMxITAfBgNVBAMMGFphcEZhc3QgdGVzdCBhdXRob3JpdHkgMzBZMBMGByqG\n\
SM49AgEGCCqGSM49AwEHA0IABNeCOlB8Ghmr3ds2UetOt3HiifkyqhIrXh3DbKLG\n\
T3+FauUCnxYhZbu4jFqGfs7U1jqncfpgOSUqNCgXg5J3hBajMjAwMB0GA1UdDgQW\n\
BBRane1mFvlyahhFdHbOLSil75RnBDAPBgNVHRMBAf8EBTADAQH/MAoGCCqGSM49\n\
BAMCA0kAMEYCIQDws8AuVLrFmSs4v05wIjv32ukXzGQ6Za3lUzyDU7UIGQIhAOjz\n\
i8rPWgkqRPnFrk9s+zUaqnleJHITwRzGckjZkm7g\n\
-----END CERTIFICATE-----\n";

    const SERVER: &str = "-----BEGIN CERTIFICATE-----\n\
MIIBcjCCARmgAwIBAgIBBDAKBggqhkjOPQQDAjAjMSEwHwYDVQQDDBhaYXBGYXN0\n\
IHRlc3QgYXV0aG9yaXR5IDMwIBcNMjYxMjI0MTM1ODQ4WhgPMjEyNjExMzAxMzU4\n\
NDhaMBQxEjAQBgNVBAMMCWxvY2FsaG9zdDBZMBMGByqGSM49AgEGCCqGSM49AwEH\n\
A0IABMcx+d30P2/4sZu8qkI3zu27/GVEVRKJukq4BIC60Fyoi1z1TgbeIDq0AneL\n\
YDBU9P0+MzfR3Jf+jzyQW9PrN1+jSzBJMBQGA1UdEQQNMAuCCWxvY2FsaG9zdDAM\n\
BgNVHRMBAf8EAjAAMA4GA1UdDwEB/wQEAwIHgDATBgNVHSUEDDAKBggrBgEFBQcD\n\
ATAKBggqhkjOPQQDAgNHADBEAiA8Td8+aFkk6su/jVQAcesqwXHLk3EKitj7FyCV\n\
g+LD0gIgBZ3PLOcVTsVGnOYyWUcRGJDdwvhW9A7APkH2poJN9wI=\n\
-----END CERTIFICATE-----\n";

    /// `SERVER`'s key, in PKCS#8. It opens nothing but this test's server.
    const SERVER_KEY: &str = "MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgoqD3taCd49CcBBgV\
        wRZKxWV3W0f/c4XOlYKYnLww54ehRANCAATHMfnd9D9v+LGbvKpCN87tu/xlRFUS\
        ibpKuASAutBcqItc9U4G3iA6tAJ3i2AwVPT9PjM30dyX/o88kFvT6zdf";

    /// Decodes as PEM without holding a certificate.
    const NOT_A_CERTIFICATE: &str =
        "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";

    /// Fails to decode: the body is not base64.
    const BROKEN_PEM: &str = "-----BEGIN CERTIFICATE-----\n!!!!\n-----END CERTIFICATE-----\n";

    /// Writes `contents` to a bundle in `dir` and returns its path.
    fn bundle(dir: &Path, contents: &str) -> PathBuf {
        let path = dir.join("bundle.crt");
        std::fs::write(&path, contents).unwrap();
        path
    }

    #[test]
    fn reads_every_certificate_in_a_bundle() {
        let dir = tempfile::tempdir().unwrap();
        let path = bundle(
            dir.path(),
            &format!("# comment\n{AUTHORITY}\n{OTHER_AUTHORITY}"),
        );
        let certs = read_bundle(&path).unwrap();
        assert_eq!(certs.len(), 2);
        assert_eq!(certs[1].as_ref(), other_authority().as_ref());
    }

    #[test]
    fn a_missing_or_empty_bundle_falls_back_to_the_built_in_roots() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read_bundle(&dir.path().join("missing.crt")).is_none());
        assert!(read_bundle(&bundle(dir.path(), "not a certificate")).is_none());
    }

    #[test]
    fn a_bundle_without_usable_certificates_falls_back_to_the_built_in_roots() {
        let dir = tempfile::tempdir().unwrap();
        let path = bundle(dir.path(), NOT_A_CERTIFICATE);
        assert!(read_bundle(&path).is_none());
    }

    #[test]
    fn keeps_the_usable_certificates_of_a_mixed_bundle() {
        let dir = tempfile::tempdir().unwrap();
        let path = bundle(
            dir.path(),
            &format!("{NOT_A_CERTIFICATE}\n{AUTHORITY}\n{NOT_A_CERTIFICATE}"),
        );
        let certs = read_bundle(&path).unwrap();
        assert_eq!(certs.len(), 1);
        assert_eq!(certs[0].as_ref(), authority().as_ref());
    }

    #[test]
    fn keeps_the_valid_certificates_after_a_block_that_does_not_decode() {
        let dir = tempfile::tempdir().unwrap();
        let path = bundle(dir.path(), &format!("{BROKEN_PEM}\n{AUTHORITY}"));
        let certs = read_bundle(&path).unwrap();
        assert_eq!(certs.len(), 1);
        assert_eq!(certs[0].as_ref(), authority().as_ref());
    }

    /// Answers every connection to a port of its own on localhost with
    /// `SERVER`'s certificate, and returns its address.
    pub(crate) fn https_server() -> String {
        use base64::Engine as _;
        use std::io::{Read as _, Write as _};
        let key = base64::engine::general_purpose::STANDARD
            .decode(SERVER_KEY)
            .unwrap();
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from_pem_slice(SERVER.as_bytes()).unwrap()],
                rustls::pki_types::PrivatePkcs8KeyDer::from(key).into(),
            )
            .unwrap();
        let config = Arc::new(config);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let session = rustls::ServerConnection::new(config.clone()).unwrap();
                let mut tls = rustls::StreamOwned::new(session, stream.unwrap());
                // A client that trusts another authority hangs up here.
                if tls.read(&mut [0; 4096]).is_ok() {
                    let _ = tls.write_all(
                        b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok",
                    );
                    let _ = tls.flush();
                }
            }
        });
        format!("https://localhost:{port}/")
    }

    #[tokio::test]
    async fn the_librarys_own_requests_trust_the_bundle_and_nothing_else() {
        use whatsapp_rust::wacore::net::{HttpClient as _, HttpRequest};
        let url = https_server();
        let trusted = CertificateDer::from_pem_slice(SERVER_AUTHORITY.as_bytes()).unwrap();
        let answer = library_client(&[trusted])
            .execute(HttpRequest::get(&url))
            .await
            .unwrap();
        assert_eq!(answer.status_code, 200);
        assert_eq!(&answer.body[..], b"ok");
        assert!(
            library_client(&[authority()])
                .execute(HttpRequest::get(&url))
                .await
                .is_err(),
            "another authority is refused"
        );
        assert!(
            UreqHttpClient::new()
                .execute(HttpRequest::get(&url))
                .await
                .is_err(),
            "the built-in roots refuse it"
        );
    }

    fn authority() -> CertificateDer<'static> {
        CertificateDer::from_pem_slice(AUTHORITY.as_bytes()).unwrap()
    }

    fn other_authority() -> CertificateDer<'static> {
        CertificateDer::from_pem_slice(OTHER_AUTHORITY.as_bytes()).unwrap()
    }
}
