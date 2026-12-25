//! QUIC connection to the server and certificate check.

use anyhow::{Context, Result, anyhow};
use ed25519_dalek::{Signer, SigningKey};
use quinn::{Connection, Endpoint, RecvStream, SendStream};
use rustls::{
    DigitallySignedStruct, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{CryptoProvider, verify_tls13_signature},
    pki_types::{CertificateDer, ServerName, UnixTime},
};
use sha2::{Digest, Sha256};
use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{Arc, Mutex},
    time::Duration,
};
use vozerio_protocol::*;

pub struct Link {
    pub conn: Connection,
    pub send: SendStream,
    pub recv: RecvStream,
    pub speaker: SpeakerId,
    /// Certificate fingerprint, to remember on the first connection.
    pub fingerprint: String,
}

/// Why the connection stopped. The app words it in the person's language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// The same ID logged in from another window or computer.
    Replaced,
    Refused(Refusal),
    VersionMismatch,
    UnexpectedReply,
    InvalidAddress,
    InvalidPort(String),
    AddressNotFound(String),
    NoAnswer,
    CannotConnect,
}

/// For the log; the app has its own translated text.
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(self, f)
    }
}

impl std::error::Error for Failure {}

#[derive(Debug)]
pub enum ConnectError {
    /// Trying again does not help.
    Fatal(Failure),
    /// The certificate is not the remembered one: fingerprints before and now.
    Changed { known: String, seen: String },
    Retry(anyhow::Error),
}

impl<E: Into<anyhow::Error>> From<E> for ConnectError {
    fn from(e: E) -> Self {
        Self::Retry(e.into())
    }
}

/// `known` is the fingerprint seen before at this address; `None` accepts and returns the current one.
pub async fn connect(
    server: &str,
    key: &SigningKey,
    name: &str,
    known: Option<&str>,
) -> Result<Link, ConnectError> {
    let (conn, fingerprint) = open(server, known).await?;
    let user = key.verifying_key().to_bytes();
    let hello = ClientMsg::Hello {
        version: PROTOCOL_VERSION,
        user,
        signature: key.sign(&session_proof(&conn, &user)?).to_bytes().to_vec(),
        name: name.to_owned(),
    };
    let (send, recv, speaker) = login(&conn, &hello).await?;
    Ok(Link { conn, send, recv, speaker, fingerprint })
}

/// Opens the encrypted connection, without saying who you are yet.
pub async fn open(server: &str, known: Option<&str>) -> Result<(Connection, String), ConnectError> {
    let (host, port) = split_address(server).map_err(ConnectError::Fatal)?;
    let addr = tokio::net::lookup_host((host.as_str(), port))
        .await
        .with_context(|| Failure::AddressNotFound(host.clone()))?
        .next()
        .with_context(|| Failure::AddressNotFound(host.clone()))?;

    let pin = Arc::new(Pin {
        known: known.map(str::to_owned),
        seen: Mutex::new(None),
        provider: Arc::new(crypto_provider()),
    });
    let local: IpAddr =
        if addr.is_ipv4() { Ipv4Addr::UNSPECIFIED.into() } else { Ipv6Addr::UNSPECIFIED.into() };
    let mut endpoint = Endpoint::client(SocketAddr::new(local, 0))?;
    endpoint.set_default_client_config(client_config(pin.clone())?);

    let attempt = async { anyhow::Ok(endpoint.connect(addr, "vozerio")?.await?) };
    let result = tokio::time::timeout(Duration::from_secs(8), attempt).await;
    let seen = pin.seen.lock().unwrap().clone();
    if let (Some(known), Some(seen)) = (known, &seen)
        && known != seen
    {
        return Err(ConnectError::Changed { known: known.to_owned(), seen: seen.clone() });
    }
    let conn = result.map_err(|_| Failure::NoAnswer)?.context(Failure::CannotConnect)?;
    let fingerprint = seen.context("server without a certificate")?;

    Ok((conn, fingerprint))
}

/// Bytes unique to this connection, known only to both ends. Signing them proves ownership of the key.
pub fn session_proof(conn: &Connection, user: &UserId) -> Result<[u8; 32]> {
    let mut proof = [0; 32];
    conn.export_keying_material(&mut proof, AUTH_LABEL, user)
        .map_err(|_| anyhow!("could not prepare the session"))?;
    Ok(proof)
}

pub async fn login(
    conn: &Connection,
    hello: &ClientMsg,
) -> Result<(SendStream, RecvStream, SpeakerId), ConnectError> {
    let (mut send, mut recv) = conn.open_bi().await?;
    write_msg(&mut send, hello).await?;
    let reply = tokio::time::timeout(Duration::from_secs(8), read_msg(&mut recv, MAX_SERVER_MSG))
        .await
        .map_err(|_| Failure::NoAnswer)??;
    match reply {
        ServerMsg::Welcome { speaker } => Ok((send, recv, speaker)),
        ServerMsg::Rejected(_) => Err(ConnectError::Fatal(Failure::VersionMismatch)),
        ServerMsg::Refused(reason) => Err(ConnectError::Fatal(Failure::Refused(reason))),
        _ => Err(ConnectError::Fatal(Failure::UnexpectedReply)),
    }
}

// `ring` builds without extra dependencies on every system; the warning is only about post-quantum.
#[allow(deprecated)]
fn crypto_provider() -> CryptoProvider {
    rustls::crypto::ring::default_provider()
}

/// Accepts `host`, `host:port`, bare IPv6 and `[ipv6]:port`.
pub fn split_address(input: &str) -> Result<(String, u16), Failure> {
    let input = input.trim();
    if let Ok(addr) = input.parse::<SocketAddr>() {
        return Ok((addr.ip().to_string(), addr.port()));
    }
    if let Ok(ip) = input.trim_start_matches('[').trim_end_matches(']').parse::<IpAddr>() {
        return Ok((ip.to_string(), DEFAULT_PORT));
    }
    let (host, port) = match input.rsplit_once(':') {
        Some((host, port)) => (host, port.parse().map_err(|_| Failure::InvalidPort(port.to_owned()))?),
        None => (input, DEFAULT_PORT),
    };
    if host.is_empty() || host.contains(|c: char| c.is_whitespace() || c == '/' || c == ':') {
        return Err(Failure::InvalidAddress);
    }
    Ok((host.to_owned(), port))
}

fn client_config(pin: Arc<Pin>) -> Result<quinn::ClientConfig> {
    let mut tls = rustls::ClientConfig::builder_with_provider(pin.provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(pin)
        .with_no_client_auth();
    tls.alpn_protocols = vec![ALPN.to_vec()];
    // No resumption: every connection shows the certificate and is checked.
    tls.resumption = rustls::client::Resumption::disabled();
    let mut config =
        quinn::ClientConfig::new(Arc::new(quinn::crypto::rustls::QuicClientConfig::try_from(tls)?));
    let mut transport = quinn::TransportConfig::default();
    transport
        .keep_alive_interval(Some(Duration::from_secs(4)))
        .max_idle_timeout(Some(Duration::from_secs(15).try_into()?))
        .datagram_send_buffer_size(8 * 1024);
    config.transport_config(Arc::new(transport));
    Ok(config)
}

/// Trusts the certificate seen on the first connection and demands the same afterwards, like SSH.
#[derive(Debug)]
struct Pin {
    known: Option<String>,
    seen: Mutex<Option<String>>,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Pin {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let fingerprint: String = Sha256::digest(cert).iter().map(|b| format!("{b:02x}")).collect();
        let ok = self.known.as_ref().is_none_or(|k| *k == fingerprint);
        *self.seen.lock().unwrap() = Some(fingerprint);
        if ok {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::InvalidCertificate(rustls::CertificateError::ApplicationVerificationFailure))
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("TLS 1.2 is not accepted".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::split_address;

    #[test]
    fn addresses() {
        let ok = |s: &str| split_address(s).unwrap();
        assert_eq!(ok("example.com"), ("example.com".into(), 4720));
        assert_eq!(ok(" example.com:99 "), ("example.com".into(), 99));
        assert_eq!(ok("10.0.0.1:5"), ("10.0.0.1".into(), 5));
        assert_eq!(ok("::1"), ("::1".into(), 4720));
        assert_eq!(ok("[::1]:7"), ("::1".into(), 7));
        for bad in ["", ":4720", "a b", "host:port", "http://x"] {
            assert!(split_address(bad).is_err(), "{bad}");
        }
    }
}
