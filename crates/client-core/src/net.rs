//! Conexão QUIC com o servidor e verificação do certificado.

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
    /// Impressão digital do certificado, para memorizar na primeira conexão.
    pub fingerprint: String,
}

#[derive(Debug)]
pub enum ConnectError {
    /// Tentar de novo não resolve.
    Fatal(String),
    /// O certificado não é o memorizado: impressões digitais de antes e de agora.
    Changed { known: String, seen: String },
    Retry(String),
}

impl<E: Into<anyhow::Error>> From<E> for ConnectError {
    fn from(e: E) -> Self {
        Self::Retry(format!("{:#}", e.into()))
    }
}

/// `known` é a impressão digital vista antes neste endereço; `None` aceita e devolve a atual.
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

/// Abre a conexão criptografada, ainda sem dizer quem é.
pub async fn open(server: &str, known: Option<&str>) -> Result<(Connection, String), ConnectError> {
    let (host, port) = split_address(server).map_err(|e| ConnectError::Fatal(e.to_string()))?;
    let addr = tokio::net::lookup_host((host.as_str(), port))
        .await
        .with_context(|| format!("Endereço não encontrado: {host}"))?
        .next()
        .with_context(|| format!("Endereço não encontrado: {host}"))?;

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
    let conn = result.map_err(|_| anyhow!("O servidor não respondeu."))?.context("Não foi possível conectar")?;
    let fingerprint = seen.context("servidor sem certificado")?;

    Ok((conn, fingerprint))
}

/// Bytes únicos desta conexão, conhecidos só pelas duas pontas. Assiná-los prova a posse da chave.
pub fn session_proof(conn: &Connection, user: &UserId) -> Result<[u8; 32]> {
    let mut proof = [0; 32];
    conn.export_keying_material(&mut proof, AUTH_LABEL, user)
        .map_err(|_| anyhow!("Falha ao preparar a sessão."))?;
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
        .map_err(|_| anyhow!("O servidor não respondeu."))??;
    match reply {
        ServerMsg::Welcome { speaker } => Ok((send, recv, speaker)),
        ServerMsg::Rejected(reason) => Err(ConnectError::Fatal(reason)),
        _ => Err(ConnectError::Fatal("Resposta inesperada do servidor.".into())),
    }
}

// `ring` compila sem dependências extras em todos os sistemas; o aviso é só sobre pós-quântico.
#[allow(deprecated)]
fn crypto_provider() -> CryptoProvider {
    rustls::crypto::ring::default_provider()
}

/// Aceita `host`, `host:porta`, IPv6 puro e `[ipv6]:porta`.
pub fn split_address(input: &str) -> Result<(String, u16)> {
    let input = input.trim();
    if let Ok(addr) = input.parse::<SocketAddr>() {
        return Ok((addr.ip().to_string(), addr.port()));
    }
    if let Ok(ip) = input.trim_start_matches('[').trim_end_matches(']').parse::<IpAddr>() {
        return Ok((ip.to_string(), DEFAULT_PORT));
    }
    let (host, port) = match input.rsplit_once(':') {
        Some((host, port)) => (host, port.parse().map_err(|_| anyhow!("Porta inválida: {port}"))?),
        None => (input, DEFAULT_PORT),
    };
    if host.is_empty() || host.contains(|c: char| c.is_whitespace() || c == '/' || c == ':') {
        return Err(anyhow!("Endereço do servidor inválido."));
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
    // Sem retomada: toda conexão mostra o certificado e é conferida.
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

/// Confia no certificado visto na primeira conexão e exige o mesmo nas seguintes, como o SSH.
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
        Err(rustls::Error::General("TLS 1.2 não é aceito".into()))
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
    fn enderecos() {
        let ok = |s: &str| split_address(s).unwrap();
        assert_eq!(ok("exemplo.com"), ("exemplo.com".into(), 4720));
        assert_eq!(ok(" exemplo.com:99 "), ("exemplo.com".into(), 99));
        assert_eq!(ok("10.0.0.1:5"), ("10.0.0.1".into(), 5));
        assert_eq!(ok("::1"), ("::1".into(), 4720));
        assert_eq!(ok("[::1]:7"), ("::1".into(), 7));
        for bad in ["", ":4720", "a b", "host:porta", "http://x"] {
            assert!(split_address(bad).is_err(), "{bad}");
        }
    }
}
