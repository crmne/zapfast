//! Extra trust roots from the file named by `ZAPFAST_CA_BUNDLE`.
//!
//! The protocol library trusts only the Mozilla roots built into the binary,
//! so a network that re-signs TLS with a company authority fails with "TLS
//! failure". When the variable names a PEM bundle, such as
//! `/etc/ssl/certs/ca-certificates.crt`, its certificates replace the built-in
//! roots for the WhatsApp WebSocket and for the downloads that use the shared
//! HTTP agent.

use std::path::Path;
use std::sync::{Arc, OnceLock};

use rustls::RootCertStore;
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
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

/// The roots for ureq clients: the bundle when set, otherwise ureq's default.
pub fn ureq_config() -> ureq::tls::TlsConfig {
    let mut builder = ureq::tls::TlsConfig::builder();
    if let Some(certs) = bundle() {
        let certs: Vec<_> = certs
            .iter()
            .map(|der| ureq::tls::Certificate::from_der(der.as_ref()).to_owned())
            .collect();
        builder = builder.root_certs(ureq::tls::RootCerts::new_with_certs(&certs));
    }
    builder.build()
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
mod tests {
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

    fn authority() -> CertificateDer<'static> {
        CertificateDer::from_pem_slice(AUTHORITY.as_bytes()).unwrap()
    }

    fn other_authority() -> CertificateDer<'static> {
        CertificateDer::from_pem_slice(OTHER_AUTHORITY.as_bytes()).unwrap()
    }
}
