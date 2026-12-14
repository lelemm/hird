//! The TLS hop to the RDP server.
//!
//! RDP servers present a self-signed certificate (Windows makes its own), so it is not checked
//! against a CA but **pinned** (P695): the caller passes the SHA-256 the hub has pinned, or the
//! one the user accepted from an inspection, and any other certificate ends the handshake before a
//! credential, a token or a key press is sent. CredSSP also binds the password to the
//! certificate's public key; the pin is what protects TLS-only and Entra sessions.

use std::io::{self, Read, Write};
use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme, StreamOwned};
use sha2::{Digest, Sha256};

use crate::Failure;

/// Accepts exactly the pinned certificate (any, with no pin: inspection or tests). The signature over the
/// handshake is still checked, so the server holds the pinned certificate's key.
#[derive(Debug)]
struct Pinned {
    provider: Arc<CryptoProvider>,
    expected: Option<String>,
    /// The certificate refused, for [`Failure::CertificateChanged`]: rustls keeps no peer
    /// certificate after a refusal.
    refused: Arc<std::sync::Mutex<Option<Vec<u8>>>>,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        match &self.expected {
            Some(pin) if !pin.eq_ignore_ascii_case(&fingerprint(end_entity.as_ref())) => {
                *self.refused.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(end_entity.as_ref().to_vec());
                Err(rustls::Error::InvalidCertificate(rustls::CertificateError::ApplicationVerificationFailure))
            }
            _ => Ok(ServerCertVerified::assertion()),
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

/// The upgraded stream, the server's public key (for CredSSP) and the certificate's SHA-256.
pub(crate) type Upgraded<S> = (StreamOwned<ClientConnection, S>, Vec<u8>, String);

pub(crate) fn upgrade<S: Read + Write>(stream: S, server_name: &str, expected: Option<&str>) -> Result<Upgraded<S>, Failure> {
    let other = |e: String| Failure::Other(e);
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let refused = Arc::new(std::sync::Mutex::new(None));
    let verifier = Pinned { provider: provider.clone(), expected: expected.map(str::to_owned), refused: refused.clone() };
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| other(format!("TLS: {e}")))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    // An address or an internal name: nothing for SNI to select.
    config.enable_sni = false;
    // CredSSP needs the key of the certificate this handshake used, not a resumed one.
    config.resumption = rustls::client::Resumption::disabled();
    let name = ServerName::try_from(server_name.to_owned()).map_err(|e| other(format!("TLS: {e}")))?;
    let conn = ClientConnection::new(Arc::new(config), name).map_err(|e| other(format!("TLS: {e}")))?;
    let mut tls = StreamOwned::new(conn, stream);
    // Drive the handshake until the server's certificate has arrived and been checked.
    while tls.conn.is_handshaking() {
        if let Err(e) = tls.conn.complete_io(&mut tls.sock) {
            if let Some(der) = refused.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() {
                return Err(Failure::CertificateChanged { seen: fingerprint(&der), name: common_name(&der) });
            }
            return Err(other(format!("TLS handshake: {e}")));
        }
    }
    tls.flush().map_err(|e: io::Error| other(format!("TLS: {e}")))?;
    let cert = tls.conn.peer_certificates().and_then(|c| c.first()).ok_or_else(|| other("The server sent no certificate".into()))?;
    let key = public_key(cert.as_ref()).map_err(other)?;
    let fingerprint = fingerprint(cert.as_ref());
    Ok((tls, key, fingerprint))
}

/// The subject's common name, if it has one.
pub(crate) fn common_name(der: &[u8]) -> Option<String> {
    use x509_cert::der::Decode as _;
    let cert = x509_cert::Certificate::from_der(der).ok()?;
    cert.tbs_certificate.subject.0.iter().flat_map(|rdn| rdn.0.iter()).find(|atv| atv.oid == x509_cert::der::asn1::ObjectIdentifier::new_unwrap("2.5.4.3")).and_then(|atv| {
        atv.value.decode_as::<x509_cert::der::asn1::Utf8StringRef<'_>>().map(|s| s.as_str().to_owned()).ok()
            .or_else(|| atv.value.decode_as::<x509_cert::der::asn1::PrintableStringRef<'_>>().map(|s| s.as_str().to_owned()).ok())
    })
}

/// The subject public key, as CredSSP's public key binding expects it.
fn public_key(der: &[u8]) -> Result<Vec<u8>, String> {
    use x509_cert::der::Decode as _;
    let cert = x509_cert::Certificate::from_der(der).map_err(|e| format!("The server's certificate cannot be read: {e}"))?;
    cert.tbs_certificate
        .subject_public_key_info
        .subject_public_key
        .as_bytes()
        .map(<[u8]>::to_vec)
        .ok_or_else(|| "The server's public key cannot be read".to_owned())
}

/// `AB:CD:…`, as Windows shows certificate thumbprints.
pub(crate) fn fingerprint(der: &[u8]) -> String {
    Sha256::digest(der).iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":")
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_fingerprint_is_colon_separated_sha256() {
        let f = super::fingerprint(b"");
        assert!(f.starts_with("E3:B0:C4:42"));
        assert_eq!(f.len(), 32 * 3 - 1);
    }
}
