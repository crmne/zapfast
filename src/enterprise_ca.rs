use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Mutex};

use base64::Engine;

use anyhow::Context;
use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, TrustAnchor, UnixTime};
use rustls::{DigitallySignedStruct, Error, SignatureScheme};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use whatsapp_rust::wacore::net::HttpError;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeRoot {
    pub der: Vec<u8>,
    pub sha256: [u8; 32],
}

impl NativeRoot {
    pub fn fingerprint(&self) -> String {
        self.sha256
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect::<Vec<_>>()
            .join(":")
    }
}

fn native_roots() -> impl Iterator<Item = NativeRoot> {
    std::iter::once_with(rustls_native_certs::load_native_certs)
        .flat_map(|result| result.certs)
        .map(|cert| {
            let der = cert.as_ref().to_vec();
            let sha256 = Sha256::digest(&der).into();
            NativeRoot { der, sha256 }
        })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresentedChain {
    pub end_entity: Vec<u8>,
    pub intermediates: Vec<Vec<u8>>,
}

pub type CapturedChain = Arc<Mutex<Option<PresentedChain>>>;

#[derive(Debug)]
pub struct CapturingWebPkiVerifier {
    inner: Arc<WebPkiServerVerifier>,
    captured: CapturedChain,
}

impl CapturingWebPkiVerifier {
    pub fn new(
        captured: CapturedChain,
        extra_roots: impl IntoIterator<Item = CertificateDer<'static>>,
        webpki_roots: bool,
    ) -> anyhow::Result<Self> {
        let mut roots = if webpki_roots {
            rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned())
        } else {
            rustls::RootCertStore::empty()
        };

        for root in extra_roots {
            roots
                .add(root)
                .context("could not add extra TLS probe root")?;
        }

        let provider = Arc::new(rustls::crypto::ring::default_provider());

        let inner = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider)
            .build()
            .context("could not build WebPKI certificate verifier")?;

        Ok(Self { inner, captured })
    }
}

impl ServerCertVerifier for CapturingWebPkiVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let result = self.inner.verify_server_cert(
            end_entity,
            intermediates,
            server_name,
            ocsp_response,
            now,
        );

        if matches!(
            result,
            Err(Error::InvalidCertificate(
                rustls::CertificateError::UnknownIssuer
            ))
        ) {
            let chain = PresentedChain {
                end_entity: end_entity.as_ref().to_vec(),
                intermediates: intermediates
                    .iter()
                    .map(|cert| cert.as_ref().to_vec())
                    .collect(),
            };

            *self
                .captured
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = Some(chain);
        }

        result
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

pub fn capturing_tls_connector(
    captured: CapturedChain,
    extra_roots: impl IntoIterator<Item = CertificateDer<'static>>,
) -> anyhow::Result<whatsapp_rust::transport::Connector> {
    capturing_tls_connector_with_roots(captured, extra_roots, true)
}

fn capturing_tls_connector_with_roots(
    captured: CapturedChain,
    extra_roots: impl IntoIterator<Item = CertificateDer<'static>>,
    webpki_roots: bool,
) -> anyhow::Result<whatsapp_rust::transport::Connector> {
    use tokio_rustls::TlsConnector;
    use whatsapp_rust::transport::Connector;

    let _ = rustls::crypto::ring::default_provider().install_default();

    let verifier = Arc::new(CapturingWebPkiVerifier::new(
        captured,
        extra_roots,
        webpki_roots,
    )?);

    let mut config = rustls::ClientConfig::builder()
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();

    config.resumption = rustls::client::Resumption::in_memory_sessions(16);

    Ok(Connector::Rustls(TlsConnector::from(Arc::new(config))))
}

pub async fn probe_server_chain_with_roots(
    host: &str,
    port: u16,
    extra_roots: impl IntoIterator<Item = CertificateDer<'static>>,
    webpki_roots: bool,
) -> anyhow::Result<Option<PresentedChain>> {
    let proxy = crate::proxy::for_host(host);
    probe_server_chain_via(
        host,
        port,
        extra_roots,
        proxy,
        std::time::Duration::from_secs(10),
        webpki_roots,
    )
    .await
}

async fn probe_server_chain_via(
    host: &str,
    port: u16,
    extra_roots: impl IntoIterator<Item = CertificateDer<'static>>,
    proxy: Option<crate::proxy::Proxy>,
    timeout: std::time::Duration,
    webpki_roots: bool,
) -> anyhow::Result<Option<PresentedChain>> {
    let captured: CapturedChain = Arc::new(Mutex::new(None));
    let connector =
        capturing_tls_connector_with_roots(Arc::clone(&captured), extra_roots, webpki_roots)?;

    let probe = async {
        let stream = match proxy {
            Some(proxy) => proxy.connect(host, port).await,
            None => {
                let addrs = tokio::net::lookup_host((host, port)).await?.collect();
                crate::transport::dial(crate::transport::interleave(addrs))
                    .await
                    .map(|(stream, _)| stream)
            }
        }
        .with_context(|| format!("could not connect to {host}:{port} for TLS probe"))?;
        connector
            .wrap(host, stream)
            .await
            .map_err(anyhow::Error::from)
    };

    match tokio::time::timeout(timeout, probe).await {
        Err(_) => Err(anyhow::anyhow!("TLS probe for {host} timed out")),
        Ok(Ok(_)) => Ok(None),
        Ok(Err(error)) => {
            let chain = captured
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clone();

            match chain {
                Some(chain) => Ok(Some(chain)),
                None => Err(anyhow::anyhow!(
                    "TLS probe failed before a certificate chain was captured: {error}"
                )),
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CertificateInfo {
    pub subject: String,
    pub issuer: String,
    pub not_before: String,
    pub not_after: String,
    pub sha256: [u8; 32],
}

impl CertificateInfo {
    pub fn fingerprint(&self) -> String {
        self.sha256
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect::<Vec<_>>()
            .join(":")
    }
}

pub fn certificate_info(der: &[u8]) -> anyhow::Result<CertificateInfo> {
    let (remaining, cert) = x509_parser::parse_x509_certificate(der)
        .map_err(|error| anyhow::anyhow!("could not parse X.509 certificate: {error}"))?;

    anyhow::ensure!(
        remaining.is_empty(),
        "X.509 certificate contained unexpected trailing data"
    );

    Ok(CertificateInfo {
        subject: cert.subject().to_string(),
        issuer: cert.issuer().to_string(),
        not_before: cert.validity().not_before.to_string(),
        not_after: cert.validity().not_after.to_string(),
        sha256: Sha256::digest(der).into(),
    })
}

pub fn find_validated_root_candidate(
    host: &str,
    chain: &PresentedChain,
) -> anyhow::Result<Option<NativeRoot>> {
    Ok(find_validated_root_candidate_matching(
        host,
        chain,
        |_| true,
        native_roots(),
    ))
}

pub(crate) fn find_validated_non_webpki_root_candidate(
    host: &str,
    chain: &PresentedChain,
) -> Option<NativeRoot> {
    find_validated_root_candidate_matching(
        host,
        chain,
        |root| is_non_webpki_root(&root.der).unwrap_or(false),
        native_roots(),
    )
}

pub(crate) fn is_non_webpki_root(der: &[u8]) -> anyhow::Result<bool> {
    is_root_outside(der, webpki_roots::TLS_SERVER_ROOTS)
}

fn is_root_outside(der: &[u8], anchors: &[TrustAnchor<'_>]) -> anyhow::Result<bool> {
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(CertificateDer::from(der))
        .context("could not parse enterprise CA as a trust anchor")?;

    // Compare trust anchor keys so a different certificate wrapping the
    // same public CA key is excluded too.
    let key = &roots.roots[0].subject_public_key_info;
    Ok(!anchors
        .iter()
        .any(|anchor| key == &anchor.subject_public_key_info))
}

fn find_validated_root_candidate_matching(
    host: &str,
    chain: &PresentedChain,
    allowed: impl Fn(&NativeRoot) -> bool,
    native_roots: impl Iterator<Item = NativeRoot>,
) -> Option<NativeRoot> {
    let presented = chain
        .intermediates
        .iter()
        .rev()
        .chain(std::iter::once(&chain.end_entity))
        .filter_map(|presented| {
            let (remaining, cert) = x509_parser::parse_x509_certificate(presented).ok()?;

            if !remaining.is_empty()
                || !cert.is_ca()
                || cert.subject() != cert.issuer()
                || cert.verify_signature(None).is_err()
            {
                return None;
            }

            let der = presented.clone();
            let sha256 = Sha256::digest(&der).into();

            Some(NativeRoot { der, sha256 })
        });

    let native = native_roots.filter(|root| {
        x509_parser::parse_x509_certificate(&root.der)
            .is_ok_and(|(remaining, cert)| remaining.is_empty() && cert.is_ca())
    });

    presented.chain(native).find(|root| {
        allowed(root) && candidate_validates_presented_chain(host, chain, root).is_ok()
    })
}

pub fn candidate_validates_presented_chain(
    host: &str,
    chain: &PresentedChain,
    root: &NativeRoot,
) -> anyhow::Result<()> {
    let mut roots = rustls::RootCertStore::empty();

    roots
        .add(CertificateDer::from(root.der.clone()))
        .context("could not add candidate root certificate")?;

    let provider = Arc::new(rustls::crypto::ring::default_provider());

    let verifier = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider)
        .build()
        .context("could not build candidate certificate verifier")?;

    let server_name = ServerName::try_from(host.to_owned())
        .map_err(|error| anyhow::anyhow!("invalid TLS server name {host}: {error}"))?;

    let end_entity = CertificateDer::from(chain.end_entity.as_slice());

    // The trusted root belongs in RootCertStore, not in the untrusted
    // intermediate list, even if the server sent it as part of its chain.
    let intermediates: Vec<_> = chain
        .intermediates
        .iter()
        .filter(|cert| cert.as_slice() != root.der.as_slice())
        .map(|cert| CertificateDer::from(cert.as_slice()))
        .collect();

    verifier
        .verify_server_cert(
            &end_entity,
            &intermediates,
            &server_name,
            &[],
            UnixTime::now(),
        )
        .map_err(|error| {
            anyhow::anyhow!(
                "candidate root does not validate the presented chain for {host}: {error}"
            )
        })?;

    Ok(())
}

const TRUST_FILE_VERSION: u32 = 1;
static TRUST_FILE_LOCK: Mutex<()> = Mutex::new(());
static TRUST_REVISION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
#[cfg(test)]
pub(crate) static REVISION_TEST_LOCK: Mutex<()> = Mutex::new(());

pub fn trust_revision() -> u64 {
    TRUST_REVISION.load(std::sync::atomic::Ordering::Acquire)
}

pub(crate) fn ensure_trust_revision(revision: u64) -> std::io::Result<()> {
    // Serialize admission with the file replacement and revision increment.
    // Once admitted, I/O may finish independently of later trust changes.
    let _guard = TRUST_FILE_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if revision != trust_revision() {
        return Err(std::io::Error::other(
            "Enterprise CA trust settings changed",
        ));
    }
    Ok(())
}

/// Read-only network operations can use their normal trust when exceptions
/// cannot be loaded. Approval and removal must still read the file strictly.
#[derive(Clone, Default)]
pub(crate) struct NetworkTrust {
    pub trust: EnterpriseCaTrust,
    pub revision: u64,
    pub valid: bool,
}

impl NetworkTrust {
    pub fn load(path: &Path) -> Self {
        match EnterpriseCaTrust::load_snapshot(path) {
            Ok((trust, revision)) => Self {
                trust,
                revision,
                valid: true,
            },
            Err(_) => Self {
                revision: trust_revision(),
                ..Self::default()
            },
        }
    }

    /// Admit each new request separately, even within a long-running operation.
    pub fn check(&self) -> std::io::Result<()> {
        if self.trust.approved_roots.is_empty() {
            return Ok(());
        }
        ensure_trust_revision(self.revision)
    }

    pub fn redirect_policy(&self) -> reqwest::redirect::Policy {
        let snapshot = self.clone();
        reqwest::redirect::Policy::custom(move |attempt| match snapshot.check() {
            Ok(()) => reqwest::redirect::Policy::default().redirect(attempt),
            Err(error) => attempt.error(error),
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct TrustChange {
    pub changed: bool,
    pub warning: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovedEnterpriseCa {
    // Complete DER certificate (encoded as base64)
    // certificates explicitly approved by the user go here
    pub certificate_der_base64: String,

    // Uppercase colon-separated SHA-256 fingerprint shown during approval
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnterpriseCaTrust {
    pub version: u32,
    pub approved_roots: Vec<ApprovedEnterpriseCa>,
}

impl Default for EnterpriseCaTrust {
    fn default() -> Self {
        Self {
            version: TRUST_FILE_VERSION,
            approved_roots: Vec::new(),
        }
    }
}

impl ApprovedEnterpriseCa {
    pub fn native_root(&self) -> anyhow::Result<NativeRoot> {
        let der = base64::engine::general_purpose::STANDARD
            .decode(&self.certificate_der_base64)
            .context("approved enterprise CA contains invalid base64")?;

        let sha256: [u8; 32] = Sha256::digest(&der).into();

        let root = NativeRoot { der, sha256 };

        anyhow::ensure!(
            root.fingerprint() == self.sha256,
            "approved enterprise CA fingerprint does not match its certificate"
        );

        Ok(root)
    }
}

impl EnterpriseCaTrust {
    pub fn load_snapshot(path: &Path) -> anyhow::Result<(Self, u64)> {
        let _guard = TRUST_FILE_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        Ok((Self::load(path)?, trust_revision()))
    }

    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let contents = match std::fs::read(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            result => result.with_context(|| format!("could not read {}", path.display()))?,
        };

        let trust: Self = serde_json::from_slice(&contents)
            .with_context(|| format!("could not parse {}", path.display()))?;

        anyhow::ensure!(
            trust.version == TRUST_FILE_VERSION,
            "unsupported enterprise CA trust-file version {}",
            trust.version
        );

        // Reject the complete trust file if even one certificate is invalid.
        let mut roots = rustls::RootCertStore::empty();
        for approved in &trust.approved_roots {
            roots
                .add(CertificateDer::from(approved.native_root()?.der))
                .context("invalid approved enterprise CA certificate")?;
        }

        Ok(trust)
    }

    pub fn native_roots(&self) -> anyhow::Result<Vec<NativeRoot>> {
        self.approved_roots
            .iter()
            .map(ApprovedEnterpriseCa::native_root)
            .collect()
    }
}

impl ApprovedEnterpriseCa {
    pub fn from_native_root(root: &NativeRoot) -> Self {
        Self {
            certificate_der_base64: base64::engine::general_purpose::STANDARD.encode(&root.der),
            sha256: root.fingerprint(),
        }
    }
}

impl EnterpriseCaTrust {
    pub fn is_approved(&self, root: &NativeRoot) -> bool {
        let fingerprint = root.fingerprint();

        self.approved_roots
            .iter()
            .any(|approved| approved.sha256 == fingerprint)
    }

    pub fn approve(&mut self, root: &NativeRoot) -> bool {
        let fingerprint = root.fingerprint();

        if self
            .approved_roots
            .iter()
            .any(|approved| approved.sha256 == fingerprint)
        {
            return false;
        }

        self.approved_roots
            .push(ApprovedEnterpriseCa::from_native_root(root));

        true
    }

    pub fn contents(&self) -> anyhow::Result<Vec<u8>> {
        serde_json::to_vec_pretty(self).context("could not serialize enterprise CA trust file")
    }
}

impl EnterpriseCaTrust {
    /// Replaces the trust file whole, rather than modifying it in place.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let contents = self.contents().map_err(std::io::Error::other)?;
        fastframe_file::write(path, contents)
    }
}

/// The approved roots to add to platform trust for updates and link previews.
pub(crate) fn approved_reqwest_certs(
    trust: Option<&EnterpriseCaTrust>,
) -> anyhow::Result<Vec<reqwest::Certificate>> {
    let Some(trust) = trust else {
        return Ok(Vec::new());
    };
    trust
        .native_roots()?
        .iter()
        .map(|root| reqwest::Certificate::from_der(&root.der))
        .collect::<Result<_, _>>()
        .context("could not add approved enterprise CA")
}

/// Preserves WebPKI trust for clients that use it by default.
fn approved_https_config(trust: &EnterpriseCaTrust) -> anyhow::Result<rustls::ClientConfig> {
    crate::proxy::https_ready();

    let mut roots =
        rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());

    for root in trust.native_roots()? {
        roots
            .add(CertificateDer::from(root.der))
            .context("could not add approved enterprise CA")?;
    }

    let mut config = rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols.push(b"http/1.1".to_vec());
    Ok(config)
}

#[cfg(test)]
pub(crate) fn approve_and_save(path: &Path, root: &NativeRoot) -> anyhow::Result<bool> {
    let _guard = TRUST_FILE_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    approve_locked(path, root, EnterpriseCaTrust::save).map(|change| change.changed)
}

pub fn approve_at_revision(
    path: &Path,
    root: &NativeRoot,
    revision: u64,
) -> anyhow::Result<TrustChange> {
    let _guard = TRUST_FILE_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    anyhow::ensure!(
        trust_revision() == revision,
        "Certificate approval expired after trust settings changed"
    );
    approve_locked(path, root, EnterpriseCaTrust::save)
}

fn save_locked(
    path: &Path,
    trust: &EnterpriseCaTrust,
    save: impl FnOnce(&EnterpriseCaTrust, &Path) -> std::io::Result<()>,
) -> anyhow::Result<Option<String>> {
    if let Err(error) = save(trust, path) {
        let error = anyhow::Error::new(error).context(format!("could not save {}", path.display()));
        if trust
            .contents()
            .is_ok_and(|expected| std::fs::read(path).is_ok_and(|actual| actual == expected))
        {
            return Ok(Some(format!("{error:#}")));
        }
        return Err(error);
    }
    Ok(None)
}

fn approve_locked(
    path: &Path,
    root: &NativeRoot,
    save: impl FnOnce(&EnterpriseCaTrust, &Path) -> std::io::Result<()>,
) -> anyhow::Result<TrustChange> {
    let mut trust = EnterpriseCaTrust::load(path)?;

    let added = trust.approve(root);

    let warning = if added {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("could not create {}", parent.display()))?;
        }

        save_locked(path, &trust, save)?
    } else {
        None
    };

    Ok(TrustChange {
        changed: added,
        warning,
    })
}

pub fn remove_and_save(path: &Path, fingerprint: &str) -> anyhow::Result<TrustChange> {
    let _guard = TRUST_FILE_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    remove_locked(path, fingerprint, EnterpriseCaTrust::save)
}

fn remove_locked(
    path: &Path,
    fingerprint: &str,
    save: impl FnOnce(&EnterpriseCaTrust, &Path) -> std::io::Result<()>,
) -> anyhow::Result<TrustChange> {
    let mut trust = EnterpriseCaTrust::load(path)?;
    let old_len = trust.approved_roots.len();
    trust
        .approved_roots
        .retain(|root| root.sha256 != fingerprint);
    if trust.approved_roots.len() == old_len {
        return Ok(TrustChange {
            changed: false,
            warning: None,
        });
    }
    let warning = save_locked(path, &trust, save)?;
    TRUST_REVISION.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    Ok(TrustChange {
        changed: true,
        warning,
    })
}

pub fn approved_certificate_info(path: &Path) -> anyhow::Result<Vec<CertificateInfo>> {
    EnterpriseCaTrust::load(path)?
        .native_roots()?
        .iter()
        .map(|root| certificate_info(&root.der))
        .collect()
}

pub(crate) fn approved_reqwest_client(
    trust: &EnterpriseCaTrust,
    redirects: reqwest::redirect::Policy,
) -> anyhow::Result<reqwest::blocking::Client> {
    approved_reqwest_client_builder(trust, redirects)?
        .build()
        .context("could not build approved enterprise HTTP client")
}

pub(crate) fn approved_reqwest_client_builder(
    trust: &EnterpriseCaTrust,
    redirects: reqwest::redirect::Policy,
) -> anyhow::Result<reqwest::blocking::ClientBuilder> {
    Ok(reqwest::blocking::Client::builder()
        .tls_backend_preconfigured(approved_https_config(trust)?)
        .redirect(redirects)
        .connect_timeout(std::time::Duration::from_secs(10))
        .proxy(crate::proxy::approved_reqwest_proxy()))
}

const APPROVED_HTTP_MAX_BODY_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const APPROVED_HTTP_ERROR_BODY_BYTES: u64 = 64 * 1024;

fn upload_timeout(size: u64) -> std::time::Duration {
    // shortcut: uploads below 64 KiB/s can time out, increase this budget for slower links.
    std::time::Duration::from_secs(30 + size.div_ceil(64 * 1024))
}

fn read_limited(mut body: impl Read, limit: u64) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    body.by_ref().take(limit).read_to_end(&mut bytes)?;
    if bytes.len() as u64 == limit && body.read(&mut [0])? != 0 {
        return Err(std::io::Error::other(format!(
            "HTTP response exceeds the {limit}-byte body limit"
        )));
    }
    Ok(bytes)
}

pub(crate) fn read_small_http_body(body: reqwest::blocking::Response) -> anyhow::Result<Vec<u8>> {
    // Match ureq's default bound for images, stickers, and JSON.
    Ok(read_limited(body, 10 * 1024 * 1024)?)
}

fn whatsapp_http_error(error: reqwest::Error) -> HttpError {
    let error = error.without_url();
    if error.is_timeout() {
        HttpError::timeout(error)
    } else {
        HttpError::adapter(error)
    }
}

fn whatsapp_http_response(
    status: reqwest::StatusCode,
    body: impl Read,
) -> Result<whatsapp_rust::http::HttpResponse, HttpError> {
    let bytes = if status.is_success() {
        read_limited(body, APPROVED_HTTP_MAX_BODY_BYTES)?
    } else {
        let mut bytes = Vec::new();
        // Keep the status for retry and refresh decisions even if the diagnostic body fails.
        let _ = body
            .take(APPROVED_HTTP_ERROR_BODY_BYTES)
            .read_to_end(&mut bytes);
        bytes
    };
    Ok(whatsapp_rust::http::HttpResponse::new(
        status.as_u16(),
        bytes,
    ))
}

#[derive(Clone, Debug)]
pub struct ApprovedReqwestHttpClient {
    client: reqwest::blocking::Client,
    trust_revision: u64,
}

impl ApprovedReqwestHttpClient {
    pub async fn new(trust: &EnterpriseCaTrust, trust_revision: u64) -> anyhow::Result<Self> {
        let trust = trust.clone();

        let client = tokio::task::spawn_blocking(move || {
            approved_reqwest_client(&trust, reqwest::redirect::Policy::none())
        })
        .await
        .context("approved enterprise HTTP client builder task failed")??;

        Ok(Self {
            client,
            trust_revision,
        })
    }
}

#[whatsapp_rust::async_trait]
impl whatsapp_rust::http::HttpClient for ApprovedReqwestHttpClient {
    async fn execute(
        &self,
        request: whatsapp_rust::http::HttpRequest,
    ) -> Result<whatsapp_rust::http::HttpResponse, HttpError> {
        let client = self.client.clone();
        let trust_revision = self.trust_revision;

        tokio::task::spawn_blocking(move || {
            let mut builder = match request.method.as_str() {
                "GET" => client.get(&request.url),
                "POST" => client.post(&request.url),
                method => {
                    return Err(HttpError::from_boxed(
                        format!("Unsupported HTTP method: {method}").into(),
                    ));
                }
            };

            for (key, value) in &request.headers {
                builder = builder.header(key, value);
            }

            if request.method == "POST" {
                let body = request.body.map(|body| body.to_vec()).unwrap_or_default();
                builder = builder
                    .timeout(upload_timeout(body.len() as u64))
                    .body(body);
            }

            ensure_trust_revision(trust_revision)?;
            let response = builder.send().map_err(whatsapp_http_error)?;
            whatsapp_http_response(response.status(), response)
        })
        .await
        .map_err(HttpError::adapter)?
    }

    fn supports_streaming(&self) -> bool {
        true
    }

    fn execute_streaming(
        &self,
        request: whatsapp_rust::http::HttpRequest,
    ) -> Result<whatsapp_rust::wacore::net::StreamingHttpResponse, HttpError> {
        if request.method != "GET" {
            return Err(HttpError::StreamingUnsupported);
        }

        let mut builder = self.client.get(&request.url);

        for (key, value) in &request.headers {
            builder = builder.header(key, value);
        }

        ensure_trust_revision(self.trust_revision)?;
        let response = builder.send().map_err(whatsapp_http_error)?;
        let status = response.status().as_u16();

        let reader = response.take(APPROVED_HTTP_MAX_BODY_BYTES);

        Ok(whatsapp_rust::wacore::net::StreamingHttpResponse::new(
            status,
            Box::new(reader),
        ))
    }

    fn supports_upload_streaming(&self) -> bool {
        true
    }

    fn execute_upload(
        &self,
        request: whatsapp_rust::http::HttpRequest,
        body: whatsapp_rust::wacore::net::UploadBody,
        content_length: u64,
    ) -> Result<whatsapp_rust::http::HttpResponse, HttpError> {
        if request.method != "POST" {
            return Err(HttpError::UploadStreamingUnsupported);
        }

        let mut builder = self.client.post(&request.url);

        for (key, value) in &request.headers {
            builder = builder.header(key, value);
        }

        let body = reqwest::blocking::Body::sized(body, content_length);

        let builder = builder.timeout(upload_timeout(content_length)).body(body);
        ensure_trust_revision(self.trust_revision)?;
        let response = builder.send().map_err(whatsapp_http_error)?;
        whatsapp_http_response(response.status(), response)
    }
}

#[cfg(test)]
mod approval_tests {
    use super::*;
    use rustls::pki_types::{PrivateKeyDer, pem::PemObject};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn upload_deadline_scales_with_the_body() {
        use std::time::Duration;

        assert_eq!(upload_timeout(0), Duration::from_secs(30));
        assert_eq!(upload_timeout(1), Duration::from_secs(31));
        assert_eq!(upload_timeout(64 * 1024), Duration::from_secs(31));
        assert_eq!(
            upload_timeout(2 * 1024 * 1024 * 1024),
            Duration::from_secs(32_798)
        );
        assert!(upload_timeout(u64::MAX) > upload_timeout(2 * 1024 * 1024 * 1024));
    }

    fn fixture() -> (
        CertificateDer<'static>,
        CertificateDer<'static>,
        PrivateKeyDer<'static>,
    ) {
        (
            CertificateDer::from_pem_slice(include_bytes!(
                "../tests/fixtures/enterprise-ca/ca.pem"
            ))
            .unwrap(),
            CertificateDer::from_pem_slice(include_bytes!(
                "../tests/fixtures/enterprise-ca/leaf.pem"
            ))
            .unwrap(),
            PrivateKeyDer::from_pem_slice(include_bytes!(
                "../tests/fixtures/enterprise-ca/leaf.key"
            ))
            .unwrap(),
        )
    }

    #[test]
    fn http_body_limits_keep_complete_payloads_and_error_statuses() {
        assert_eq!(read_limited(&b"abc"[..], 3).unwrap().as_slice(), b"abc");
        assert!(read_limited(&b"abcd"[..], 3).is_err());

        let response =
            whatsapp_http_response(reqwest::StatusCode::FORBIDDEN, std::io::repeat(0)).unwrap();
        assert_eq!(response.status_code, 403);
        assert_eq!(response.body.len() as u64, APPROVED_HTTP_ERROR_BODY_BYTES);

        struct BrokenBody;
        impl Read for BrokenBody {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("incomplete HTTP body"))
            }
        }
        let body = Read::chain(b"partial".as_slice(), BrokenBody);
        let response = whatsapp_http_response(reqwest::StatusCode::FORBIDDEN, body).unwrap();
        assert_eq!(response.status_code, 403);
        assert_eq!(response.body.as_slice(), b"partial");
    }

    #[test]
    fn whatsapp_http_errors_strip_the_request_url() {
        use whatsapp_rust::http::{HttpClient, HttpRequest};

        let _test = REVISION_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let client = runtime
            .block_on(ApprovedReqwestHttpClient::new(
                &EnterpriseCaTrust::default(),
                trust_revision(),
            ))
            .unwrap();
        let url = "ftp://example.invalid/?token=fixture";
        let error = runtime
            .block_on(client.execute(HttpRequest::get(url)))
            .unwrap_err();
        let HttpError::Adapter(error) = error else {
            panic!("expected an HTTP adapter error");
        };
        let error = error.downcast_ref::<reqwest::Error>().unwrap();
        assert!(error.is_builder());
        assert!(error.url().is_none());
    }

    #[test]
    fn approved_whatsapp_http_rejects_revoked_snapshots_even_after_reapproval() {
        use whatsapp_rust::http::{HttpClient, HttpRequest};

        let _test = REVISION_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("trust.json");
        let (ca, _, _) = fixture();
        let root = NativeRoot {
            sha256: Sha256::digest(ca.as_ref()).into(),
            der: ca.as_ref().to_vec(),
        };
        approve_and_save(&path, &root).unwrap();
        let snapshot = NetworkTrust::load(&path);
        assert!(snapshot.valid);
        assert!(snapshot.check().is_ok());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let client = runtime
            .block_on(ApprovedReqwestHttpClient::new(
                &snapshot.trust,
                snapshot.revision,
            ))
            .unwrap();

        assert!(remove_and_save(&path, &root.fingerprint()).unwrap().changed);
        assert!(approve_and_save(&path, &root).unwrap());
        let (reapproved_trust, reapproved_revision) =
            EnterpriseCaTrust::load_snapshot(&path).unwrap();
        assert_eq!(reapproved_trust, snapshot.trust);
        assert_ne!(reapproved_revision, snapshot.revision);
        assert!(snapshot.check().is_err());
        assert!(ensure_trust_revision(reapproved_revision).is_ok());

        let url = "ftp://example.invalid/";
        let errors = [
            runtime
                .block_on(client.execute(HttpRequest::get(url)))
                .err(),
            client.execute_streaming(HttpRequest::get(url)).err(),
            client
                .execute_upload(HttpRequest::post(url), Box::new(std::io::empty()), 0)
                .err(),
        ];
        for error in errors {
            assert_eq!(
                error
                    .expect("revoked HTTP client rejected the request")
                    .to_string(),
                "Enterprise CA trust settings changed"
            );
        }
    }

    #[test]
    fn trust_snapshot_rejects_invalid_der_with_a_matching_fingerprint() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("trust.json");
        let mut trust = EnterpriseCaTrust::default();
        let der = vec![1, 2, 3];
        trust.approve(&NativeRoot {
            sha256: Sha256::digest(&der).into(),
            der,
        });
        trust.save(&path).unwrap();
        assert!(EnterpriseCaTrust::load_snapshot(&path).is_err());
    }

    #[test]
    fn candidate_must_validate_the_chain_and_hostname() {
        let (ca, leaf, _) = fixture();
        let root = NativeRoot {
            sha256: Sha256::digest(ca.as_ref()).into(),
            der: ca.as_ref().to_vec(),
        };
        let chain = PresentedChain {
            end_entity: leaf.as_ref().to_vec(),
            intermediates: vec![root.der.clone()],
        };
        assert!(candidate_validates_presented_chain("web.whatsapp.com", &chain, &root).is_ok());
        assert!(candidate_validates_presented_chain("wrong.example", &chain, &root).is_err());
        assert_eq!(
            find_validated_root_candidate("web.whatsapp.com", &chain).unwrap(),
            Some(root)
        );
        assert!(
            find_validated_root_candidate("wrong.example", &chain)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn candidate_filter_applies_to_presented_and_native_roots() {
        let (ca, leaf, _) = fixture();
        let mut excluded = rustls::RootCertStore::empty();
        excluded.add(ca.clone()).unwrap();
        let root = NativeRoot {
            sha256: Sha256::digest(ca.as_ref()).into(),
            der: ca.as_ref().to_vec(),
        };
        for presented in [false, true] {
            let chain = PresentedChain {
                end_entity: leaf.as_ref().to_vec(),
                intermediates: if presented {
                    vec![root.der.clone()]
                } else {
                    vec![]
                },
            };
            let native_roots = || (!presented).then(|| root.clone()).into_iter();
            assert_eq!(
                find_validated_root_candidate_matching(
                    "web.whatsapp.com",
                    &chain,
                    |candidate| is_non_webpki_root(&candidate.der).unwrap(),
                    native_roots(),
                ),
                Some(root.clone()),
            );
            assert_eq!(
                find_validated_root_candidate_matching(
                    "web.whatsapp.com",
                    &chain,
                    |candidate| is_root_outside(&candidate.der, &excluded.roots).unwrap(),
                    native_roots(),
                ),
                None,
            );
        }
    }

    fn save_then_fail(trust: &EnterpriseCaTrust, path: &Path) -> std::io::Result<()> {
        std::fs::write(path, trust.contents().map_err(std::io::Error::other)?)?;
        Err(std::io::Error::other("simulated directory sync failure"))
    }

    #[test]
    fn approval_reconciles_only_the_complete_installed_trust() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("trust.json");
        let (ca, leaf, _) = fixture();
        let first = NativeRoot {
            sha256: Sha256::digest(ca.as_ref()).into(),
            der: ca.as_ref().to_vec(),
        };
        let second = NativeRoot {
            sha256: Sha256::digest(leaf.as_ref()).into(),
            der: leaf.as_ref().to_vec(),
        };
        approve_and_save(&path, &first).unwrap();
        let original = std::fs::read(&path).unwrap();

        let _guard = TRUST_FILE_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let missing = directory.path().join("missing.json");
        let error = approve_locked(&missing, &second, |_, _| {
            Err(std::io::Error::other("simulated pre-replacement failure"))
        })
        .unwrap_err();
        assert!(format!("{error:#}").contains("simulated pre-replacement failure"));
        assert!(!missing.exists());

        let error = approve_locked(&path, &second, |_, _| {
            Err(std::io::Error::other("simulated pre-replacement failure"))
        })
        .unwrap_err();
        assert!(format!("{error:#}").contains("simulated pre-replacement failure"));
        assert_eq!(std::fs::read(&path).unwrap(), original);

        let error = approve_locked(&path, &second, |trust, path| {
            let incomplete = EnterpriseCaTrust {
                version: trust.version,
                approved_roots: trust.approved_roots[1..].to_vec(),
            };
            std::fs::write(path, incomplete.contents().map_err(std::io::Error::other)?)?;
            Err(std::io::Error::other("simulated incomplete replacement"))
        })
        .unwrap_err();
        assert!(format!("{error:#}").contains("simulated incomplete replacement"));
        std::fs::write(&path, original).unwrap();

        let change = approve_locked(&path, &second, save_then_fail).unwrap();
        assert!(change.changed);
        let warning = change.warning.unwrap();
        assert!(warning.contains("simulated directory sync failure"));
        assert!(warning.contains(&path.display().to_string()));
        let trust = EnterpriseCaTrust::load(&path).unwrap();
        assert!(trust.is_approved(&first));
        assert!(trust.is_approved(&second));
        assert_eq!(
            approve_locked(&path, &second, |_, _| panic!("no save expected")).unwrap(),
            TrustChange {
                changed: false,
                warning: None,
            }
        );
    }

    #[test]
    fn removal_with_sync_failure_still_invalidates_older_approvals() {
        let _test = REVISION_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("trust.json");
        let (ca, leaf, _) = fixture();
        let removed = NativeRoot {
            sha256: Sha256::digest(ca.as_ref()).into(),
            der: ca.as_ref().to_vec(),
        };
        let retained = NativeRoot {
            sha256: Sha256::digest(leaf.as_ref()).into(),
            der: leaf.as_ref().to_vec(),
        };
        approve_and_save(&path, &removed).unwrap();
        approve_and_save(&path, &retained).unwrap();
        let original = std::fs::read(&path).unwrap();
        let revision = trust_revision();

        let guard = TRUST_FILE_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let error = remove_locked(&path, &removed.fingerprint(), |_, _| {
            Err(std::io::Error::other("simulated pre-replacement failure"))
        })
        .unwrap_err();
        assert!(format!("{error:#}").contains("simulated pre-replacement failure"));
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert_eq!(trust_revision(), revision);

        let change = remove_locked(&path, &removed.fingerprint(), save_then_fail).unwrap();
        assert!(change.changed);
        assert!(
            change
                .warning
                .unwrap()
                .contains("simulated directory sync failure")
        );
        drop(guard);

        assert_eq!(trust_revision(), revision + 1);
        let trust = EnterpriseCaTrust::load(&path).unwrap();
        assert!(!trust.is_approved(&removed));
        assert!(trust.is_approved(&retained));
        assert!(approve_at_revision(&path, &removed, revision).is_err());
        assert_eq!(
            remove_and_save(&path, &removed.fingerprint()).unwrap(),
            TrustChange {
                changed: false,
                warning: None,
            }
        );
        assert_eq!(trust_revision(), revision + 1);
    }

    #[test]
    fn removing_an_authority_invalidates_earlier_approvals() {
        let _test = REVISION_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("trust.json");
        let (ca, _, _) = fixture();
        let root = NativeRoot {
            sha256: Sha256::digest(ca.as_ref()).into(),
            der: ca.as_ref().to_vec(),
        };
        approve_and_save(&path, &root).unwrap();
        let old_revision = trust_revision();
        assert!(remove_and_save(&path, &root.fingerprint()).unwrap().changed);
        assert!(
            EnterpriseCaTrust::load(&path)
                .unwrap()
                .approved_roots
                .is_empty()
        );
        assert!(approve_at_revision(&path, &root, old_revision).is_err());
        assert!(
            EnterpriseCaTrust::load(&path)
                .unwrap()
                .approved_roots
                .is_empty()
        );
        assert!(
            approve_at_revision(&path, &root, trust_revision())
                .unwrap()
                .changed
        );
    }

    #[tokio::test]
    async fn https_client_requires_explicit_approval_for_a_private_root() {
        crate::proxy::https_ready();
        let (ca, leaf, key) = fixture();
        let root = NativeRoot {
            sha256: Sha256::digest(ca.as_ref()).into(),
            der: ca.as_ref().to_vec(),
        };
        let config = rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(vec![leaf, ca], key)
            .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        for (platform_trust, approved) in
            [(false, false), (false, true), (true, false), (true, true)]
        {
            let mut trust = EnterpriseCaTrust::default();
            if approved {
                assert!(trust.approve(&root));
            }
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let acceptor = acceptor.clone();
            let server = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                if let Ok(mut stream) = acceptor.accept(stream).await {
                    let mut request = Vec::new();
                    while !request.ends_with(b"\r\n\r\n") {
                        request.push(stream.read_u8().await.unwrap());
                    }
                    stream
                        .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                        .await
                        .unwrap();
                }
            });
            let builder = reqwest::Client::builder()
                .no_proxy()
                .resolve("web.whatsapp.com", address)
                .timeout(std::time::Duration::from_secs(2));
            let builder = if platform_trust {
                builder.tls_certs_merge(approved_reqwest_certs(Some(&trust)).unwrap())
            } else {
                builder.tls_backend_preconfigured(approved_https_config(&trust).unwrap())
            };
            let response = builder
                .build()
                .unwrap()
                .get(format!("https://web.whatsapp.com:{}/", address.port()))
                .send()
                .await;
            assert_eq!(
                response.ok().map(|response| response.status().as_u16()),
                approved.then_some(204)
            );
            tokio::time::timeout(std::time::Duration::from_secs(2), server)
                .await
                .unwrap()
                .unwrap();
        }
    }

    #[tokio::test]
    async fn probe_uses_proxy_and_respects_approved_roots_and_timeout() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let (ca, leaf, key) = fixture();
        let config = rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(vec![leaf, ca.clone()], key)
            .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        for approved in [false, true] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let proxy =
                crate::proxy::Proxy::parse(&format!("http://{}", listener.local_addr().unwrap()))
                    .unwrap();
            let acceptor = acceptor.clone();
            let server = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    request.push(stream.read_u8().await.unwrap());
                }
                assert!(request.starts_with(b"CONNECT web.whatsapp.com:443 HTTP/1.1\r\n"));
                stream
                    .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                    .await
                    .unwrap();
                let _ = acceptor.accept(stream).await;
            });
            let roots = if approved { vec![ca.clone()] } else { vec![] };
            let chain = probe_server_chain_via(
                "web.whatsapp.com",
                443,
                roots,
                Some(proxy),
                std::time::Duration::from_secs(2),
                true,
            )
            .await
            .unwrap();
            assert_eq!(chain.is_some(), !approved);
            server.await.unwrap();
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy =
            crate::proxy::Proxy::parse(&format!("http://{}", listener.local_addr().unwrap()))
                .unwrap();
        let server = tokio::spawn(async move {
            let (_stream, _) = listener.accept().await.unwrap();
            std::future::pending::<()>().await;
        });
        let error = probe_server_chain_via(
            "web.whatsapp.com",
            443,
            vec![],
            Some(proxy),
            std::time::Duration::from_millis(50),
            true,
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("timed out"));
        server.abort();
    }
}
