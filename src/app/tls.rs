//! TLS for the console: normal certificate checks first; if those fail (UniFi consoles ship a
//! self-signed certificate) the certificate's SHA-256 fingerprint must match the one pinned for
//! that host. With no pin yet the first certificate seen is trusted and reported so the app pins
//! it (trust on first use). Certificate checks are never switched off.

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, Error, RootCertStore, SignatureScheme};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

#[derive(Debug, Default)]
pub struct PinState {
    /// host -> pinned fingerprint (hex)
    pub pinned: HashMap<String, String>,
    /// host -> fingerprint seen on the last handshake
    pub seen: HashMap<String, String>,
}

#[derive(Debug)]
pub struct PinVerifier {
    webpki: Arc<WebPkiServerVerifier>,
    provider: Arc<CryptoProvider>,
    pub state: Arc<Mutex<PinState>>,
}

pub fn fingerprint(cert: &[u8]) -> String {
    hex::encode(Sha256::digest(cert))
}

/// Formats a fingerprint as AB:CD:... for people.
pub fn pretty_fp(fp: &str) -> String {
    // groups of four bytes, so the line can wrap in a narrow window
    let bytes: Vec<String> = fp.as_bytes().chunks(2).map(|c| String::from_utf8_lossy(c).to_uppercase()).collect();
    bytes.chunks(4).map(|g| g.join(":")).collect::<Vec<_>>().join(" ")
}

impl ServerCertVerifier for PinVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let host = server_name.to_str().to_string();
        let fp = fingerprint(end_entity.as_ref());
        let mut st = self.state.lock().unwrap();
        st.seen.insert(host.clone(), fp.clone());
        if self.webpki.verify_server_cert(end_entity, intermediates, server_name, ocsp, now).is_ok() {
            return Ok(ServerCertVerified::assertion());
        }
        match st.pinned.get(&host) {
            Some(p) if p.eq_ignore_ascii_case(&fp) => Ok(ServerCertVerified::assertion()),
            Some(_) => Err(Error::General(format!("the console's certificate changed (now {})", pretty_fp(&fp)))),
            None => {
                // first contact: trust and pin
                st.pinned.insert(host, fp);
                Ok(ServerCertVerified::assertion())
            }
        }
    }

    fn verify_tls12_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

#[allow(deprecated)]
pub fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn roots() -> Arc<RootCertStore> {
    Arc::new(RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.iter().cloned().collect() })
}

/// TLS config for the console, with pinning.
pub fn pinned_config(state: Arc<Mutex<PinState>>) -> Arc<ClientConfig> {
    let provider = provider();
    let webpki = WebPkiServerVerifier::builder_with_provider(roots(), provider.clone()).build().expect("webpki verifier");
    let verifier = PinVerifier { webpki, provider: provider.clone(), state };
    let cfg = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("tls versions")
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    Arc::new(cfg)
}

/// Normal web TLS (for the update server).
pub fn web_config() -> ClientConfig {
    ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .expect("tls versions")
        .with_root_certificates(roots())
        .with_no_client_auth()
}
