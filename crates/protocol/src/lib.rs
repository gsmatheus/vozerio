//! Mensagens trocadas entre o app e o servidor do Vozerio.
//!
//! - Controle: um stream QUIC confiável, com mensagens `postcard` prefixadas por tamanho (u32 BE).
//! - Voz: datagramas QUIC. App → servidor: `marcas (u8) + quadro SFrame`.
//!   Servidor → app: `falante (u32 BE) + marcas (u8) + quadro SFrame`.
//!   O quadro vai cifrado de ponta a ponta; as marcas ficam abertas, mas autenticadas.
//! - Chaves: o MLS troca mensagens pelo stream de controle. O servidor só as ordena e repassa.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const PROTOCOL_VERSION: u32 = 3;
pub const DEFAULT_PORT: u16 = 4720;
pub const ALPN: &[u8] = b"vozerio/1";

/// Rótulo usado para derivar da sessão TLS os bytes que o app assina ao entrar.
pub const AUTH_LABEL: &[u8] = b"EXPORTER-vozerio-auth-v1";

/// Código de fechamento QUIC: o mesmo ID entrou por outra conexão.
pub const CLOSE_REPLACED: u32 = 1;

/// Antes de se identificar, a pessoa só manda a apresentação.
pub const MAX_HELLO_MSG: usize = 4 * 1024;
/// Uma troca de chaves de uma chamada cheia passa dos 10 KB.
pub const MAX_CLIENT_MSG: usize = 64 * 1024;
pub const MAX_SERVER_MSG: usize = 4 * 1024 * 1024;
pub const MAX_OPUS_BYTES: usize = 1000;
/// Um pedido de entrada nas chaves (pacote de chaves e assinatura do convite) tem uns 500 bytes.
pub const MAX_JOIN_BYTES: usize = 2 * 1024;
/// Marca de quadro que encerra um trecho de fala.
pub const VOICE_END: u8 = 1;
/// Marcas, cabeçalho SFrame (até 17 bytes), Opus e selo de 16 bytes.
pub const MAX_VOICE_BYTES: usize = 1 + 17 + MAX_OPUS_BYTES + 16;
pub const MAX_NAME_CHARS: usize = 32;

pub const SAMPLE_RATE: u32 = 48_000;
/// 20 ms, mono, 48 kHz.
pub const FRAME_SAMPLES: usize = 960;

/// Chave pública Ed25519: é o ID único da pessoa.
pub type UserId = [u8; 32];
/// Identifica uma conexão dentro dos pacotes de voz.
pub type SpeakerId = u32;
pub type ServerId = i64;
pub type GroupId = i64;

/// Cor de um servidor, escolhida por quem o cria.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServerColor {
    #[default]
    Goiaba,
    Maracuja,
    Erva,
    Ceu,
    Ipe,
}

impl ServerColor {
    /// A posição na lista é o número gravado no banco: não reordene.
    pub const ALL: [Self; 5] = [Self::Goiaba, Self::Maracuja, Self::Erva, Self::Ceu, Self::Ipe];
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ClientMsg {
    /// Primeira mensagem. `signature` cobre os bytes exportados da sessão TLS,
    /// então não pode ser reaproveitada em outra conexão.
    Hello { version: u32, user: UserId, signature: Vec<u8>, name: String },
    SetName(String),
    CreateServer { name: String, color: ServerColor },
    JoinServer { invite: String },
    LeaveServer(ServerId),
    DeleteServer(ServerId),
    CreateGroup { server: ServerId, name: String },
    DeleteGroup(GroupId),
    /// `join` é o pedido de entrada nas chaves da chamada, assinado com o segredo do convite.
    /// `attempt` numera os pedidos da pessoa e volta em `CallStart`.
    EnterGroup { group: GroupId, attempt: u32, join: Vec<u8> },
    LeaveGroup,
    SetMuted(bool),
    /// Resposta a `CallChange`. `commit` vazio: não havia o que mudar.
    CallCommit { group: GroupId, epoch: u64, commit: Vec<u8>, welcome: Vec<u8>, refused: Vec<UserId> },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ServerMsg {
    Welcome { speaker: SpeakerId },
    /// Entrada recusada; o servidor fecha a conexão em seguida.
    Rejected(String),
    /// Tudo o que a pessoa pode ver. Substitui o estado anterior.
    State(Snapshot),
    /// Quem está falando agora nos grupos que a pessoa pode ver.
    Speaking(Vec<SpeakerId>),
    /// Um pedido falhou, mas a conexão continua.
    Error(String),
    /// Você é a primeira pessoa da chamada: crie as chaves.
    CallStart { group: GroupId, attempt: u32 },
    /// Troque as chaves para pôr e tirar estas pessoas.
    CallChange { group: GroupId, epoch: u64, add: Vec<Joiner>, remove: Vec<UserId> },
    /// Troca de chaves aceita. `mine`: foi você quem a fez.
    CallCommit { group: GroupId, commit: Vec<u8>, mine: bool },
    /// Você entrou nas chaves da chamada.
    CallWelcome { group: GroupId, welcome: Vec<u8> },
    /// A entrada na chamada não foi aceita.
    CallRefused { group: GroupId, reason: String },
}

/// Alguém esperando entrar nas chaves de uma chamada.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Joiner {
    pub user: UserId,
    pub join: Vec<u8>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub servers: Vec<ServerInfo>,
    /// Grupo de voz em que esta conexão está.
    pub current_group: Option<GroupId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerInfo {
    pub id: ServerId,
    pub name: String,
    pub color: ServerColor,
    pub invite: String,
    pub is_owner: bool,
    pub groups: Vec<GroupInfo>,
    pub members: Vec<Member>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroupInfo {
    pub id: GroupId,
    pub name: String,
    /// Há quantos segundos a conversa começou, no momento do envio.
    pub talking_for: Option<u32>,
    pub participants: Vec<Participant>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Participant {
    pub speaker: SpeakerId,
    pub user: UserId,
    pub name: String,
    pub muted: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Member {
    pub user: UserId,
    pub name: String,
    pub online: bool,
}

pub async fn write_msg<W: AsyncWrite + Unpin, T: Serialize>(w: &mut W, msg: &T) -> Result<()> {
    let body = postcard::to_stdvec(msg)?;
    let mut buf = Vec::with_capacity(4 + body.len());
    buf.extend_from_slice(&u32::try_from(body.len())?.to_be_bytes());
    buf.extend_from_slice(&body);
    w.write_all(&buf).await?;
    Ok(())
}

/// Não é cancel-safe: use em uma tarefa própria, nunca direto em `select!`.
pub async fn read_msg<R: AsyncRead + Unpin, T: DeserializeOwned>(r: &mut R, max: usize) -> Result<T> {
    let len = r.read_u32().await.context("conexão encerrada")? as usize;
    if len > max {
        bail!("mensagem grande demais ({len} bytes)");
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body).await?;
    postcard::from_bytes(&body).context("mensagem inválida")
}

/// Remove espaços das pontas e valida o tamanho de nomes de pessoas, servidores e grupos.
pub fn clean_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() {
        bail!("O nome não pode ficar vazio.");
    }
    if name.chars().count() > MAX_NAME_CHARS {
        bail!("O nome pode ter no máximo {MAX_NAME_CHARS} caracteres.");
    }
    if name.chars().any(char::is_control) {
        bail!("O nome tem caracteres inválidos.");
    }
    Ok(name.to_owned())
}

/// Forma curta do ID, para mostrar na tela.
pub fn short_id(user: &UserId) -> String {
    let hex: String = user[..6].iter().map(|b| format!("{b:02x}")).collect();
    format!("{}-{}-{}", &hex[..4], &hex[4..8], &hex[8..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn mensagem_vai_e_volta() {
        let (mut a, mut b) = tokio::io::duplex(1024);
        write_msg(&mut a, &ClientMsg::CreateServer { name: "Casa".into(), color: ServerColor::Erva }).await.unwrap();
        let got: ClientMsg = read_msg(&mut b, MAX_CLIENT_MSG).await.unwrap();
        assert!(matches!(got, ClientMsg::CreateServer { name, color: ServerColor::Erva } if name == "Casa"));
    }

    #[tokio::test]
    async fn recusa_mensagem_grande() {
        let (mut a, mut b) = tokio::io::duplex(1024);
        a.write_all(&u32::MAX.to_be_bytes()).await.unwrap();
        assert!(read_msg::<_, ClientMsg>(&mut b, MAX_CLIENT_MSG).await.is_err());
    }

    #[test]
    fn valida_nomes() {
        assert_eq!(clean_name("  Ana ").unwrap(), "Ana");
        assert!(clean_name("   ").is_err());
        assert!(clean_name("a\nb").is_err());
        assert!(clean_name(&"é".repeat(32)).is_ok());
        assert!(clean_name(&"é".repeat(33)).is_err());
    }
}
