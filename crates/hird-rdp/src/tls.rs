//! The TLS hop to the RDP server.
//!
//! RDP servers present a self-signed certificate (Windows makes its own), so it is not checked
//! against a CA. The stream is already inside HIRD's authenticated connection to the target, and
//! the last hop stays on that machine or its WSL host's virtual network. CredSSP binds the
//! credentials to the certificate's public key, so a man in the middle cannot relay them. The
//! certificate's SHA-256 is shown to the user.

use std::io::{self, Read, Write};
use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme, StreamOwned};
use sha2::{Digest, Sha256};

#[derive(Debug)]
struct AnyCertificate(Arc<CryptoProvider>);

impl ServerCertVerifier for AnyCertificate {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// The upgraded stream, the server's public key (for CredSSP) and the certificate's SHA-256.
pub(crate) type Upgraded<S> = (StreamOwned<ClientConnection, S>, Vec<u8>, String);

pub(crate) fn upgrade<S: Read + Write>(stream: S, server_name: &str) -> Result<Upgraded<S>, String> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut config = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS: {e}"))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AnyCertificate(provider)))
        .with_no_client_auth();
    // An address or an internal name: nothing for SNI to select.
    config.enable_sni = false;
    // CredSSP needs the key of the certificate this handshake used, not a resumed one.
    config.resumption = rustls::client::Resumption::disabled();
    let name = ServerName::try_from(server_name.to_owned()).map_err(|e| format!("TLS: {e}"))?;
    let conn = ClientConnection::new(Arc::new(config), name).map_err(|e| format!("TLS: {e}"))?;
    let mut tls = StreamOwned::new(conn, stream);
    // Drive the handshake until the server's certificate has arrived.
    while tls.conn.is_handshaking() {
        tls.conn.complete_io(&mut tls.sock).map_err(|e| format!("TLS handshake: {e}"))?;
    }
    tls.flush().map_err(|e: io::Error| format!("TLS: {e}"))?;
    let cert = tls.conn.peer_certificates().and_then(|c| c.first()).ok_or("The server sent no certificate")?;
    let key = public_key(cert.as_ref())?;
    let fingerprint = fingerprint(cert.as_ref());
    Ok((tls, key, fingerprint))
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
