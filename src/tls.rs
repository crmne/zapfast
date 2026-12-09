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

/// The certificates in the PEM file at `path`; `None`, after saying why, when
/// it cannot be read or holds none.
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
    let certs: Vec<_> = CertificateDer::pem_slice_iter(&bytes)
        .filter_map(Result::ok)
        .collect();
    if certs.is_empty() {
        log::error!(
            "{VAR} {}: no certificates found; using the built-in roots",
            path.display()
        );
        return None;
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
    let (added, ignored) = roots.add_parsable_certificates(certs.iter().cloned());
    if ignored > 0 {
        log::warn!("{VAR}: {ignored} certificates could not be used ({added} were)");
    }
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
    use super::*;

    const CERT: &str = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";

    #[test]
    fn reads_every_certificate_in_a_bundle() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bundle.crt");
        std::fs::write(&path, format!("# comment\n{CERT}\n{CERT}")).unwrap();
        assert_eq!(read_bundle(&path).unwrap().len(), 2);
    }

    #[test]
    fn a_missing_or_empty_bundle_falls_back_to_the_built_in_roots() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read_bundle(&dir.path().join("missing.crt")).is_none());
        let empty = dir.path().join("empty.crt");
        std::fs::write(&empty, "not a certificate").unwrap();
        assert!(read_bundle(&empty).is_none());
    }
}
