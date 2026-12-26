//! Messages exchanged between the Vozerio app and server.
//!
//! - Control: one reliable QUIC stream carrying `postcard` messages prefixed by their size (u32 BE).
//! - Voice: QUIC datagrams. App → server: `flags (u8) + SFrame frame`.
//!   Server → app: `speaker (u32 BE) + flags (u8) + SFrame frame`.
//!   The frame is end-to-end encrypted; the flags are in the clear, but authenticated.
//! - Screen and remote input: one QUIC stream per frame or batch of input, `kind (u8) + SFrame frame`,
//!   read in the order they were opened. The server passes a screen only to who is watching it, and
//!   input only from the person the screen's owner allowed.
//! - Keys: MLS exchanges its messages over the control stream. The server only orders and forwards them.
//! - Joining: each server has a key the server never sees. The invite code only unlocks a copy of it,
//!   and when it changes the owner sends it to each member, sealed to that member's ID.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const PROTOCOL_VERSION: u32 = 5;
pub const DEFAULT_PORT: u16 = 4720;
pub const ALPN: &[u8] = b"vozerio/1";

/// Label used to derive from the TLS session the bytes the app signs when logging in.
pub const AUTH_LABEL: &[u8] = b"EXPORTER-vozerio-auth-v1";

/// QUIC close code: the same ID logged in on another connection.
pub const CLOSE_REPLACED: u32 = 1;

/// Before identifying themselves, a person only sends the greeting.
pub const MAX_HELLO_MSG: usize = 4 * 1024;
/// A key exchange in a full call goes over 10 KB.
pub const MAX_CLIENT_MSG: usize = 64 * 1024;
pub const MAX_SERVER_MSG: usize = 4 * 1024 * 1024;
pub const MAX_OPUS_BYTES: usize = 1000;
/// A request to join the keys (key package and invite signature) is about 500 bytes.
pub const MAX_JOIN_BYTES: usize = 2 * 1024;
/// The server key and the code, encrypted under the code, are about 90 bytes.
pub const MAX_ENVELOPE_BYTES: usize = 256;
/// The server key sealed for one person and signed by the owner is about 180 bytes.
pub const MAX_GRANT_BYTES: usize = 384;
pub const MAX_GRANTS_PER_MSG: usize = 100;
/// Frame flag that ends a stretch of speech.
pub const VOICE_END: u8 = 1;
/// Flags, SFrame header (up to 17 bytes), Opus and a 16-byte tag.
pub const MAX_VOICE_BYTES: usize = 1 + 17 + MAX_OPUS_BYTES + 16;
/// Kinds of packet that travel in a stream of their own. They start where the voice flags end, so
/// that what was encrypted as one can never be opened as the other.
pub const PACKET_FRAME: u8 = 2;
/// A frame that can be shown without the ones before it.
pub const PACKET_KEYFRAME: u8 = 3;
pub const PACKET_INPUT: u8 = 4;
/// Frames sent and not confirmed yet that keep 30 per second going, however far the other end is.
pub fn frames_on_the_way(rtt: std::time::Duration) -> usize {
    (2 + rtt.as_millis() as usize / 33).min(10)
}

/// A whole 4K screen in one frame stays well below this.
pub const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_INPUT_BYTES: usize = 2 * 1024;
pub const MAX_NAME_CHARS: usize = 32;
pub const MAX_GROUP_PARTICIPANTS: usize = 25;
pub const MAX_GROUPS_PER_SERVER: usize = 50;
pub const MAX_SERVERS_PER_USER: usize = 50;

pub const SAMPLE_RATE: u32 = 48_000;
/// 20 ms, mono, 48 kHz.
pub const FRAME_SAMPLES: usize = 960;

/// Ed25519 public key: the person's unique ID.
pub type UserId = [u8; 32];
/// Identifies a connection inside voice packets.
pub type SpeakerId = u32;
pub type ServerId = i64;
pub type GroupId = i64;
/// Random name the owner gives a server's keys, so that they follow it around.
pub type SpaceId = [u8; 16];
/// Derived from the invite code: enough to find the server, not to learn the code.
pub type LookupId = [u8; 16];
pub type MemberMac = [u8; 32];

/// A server's colour, chosen by whoever creates it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServerColor {
    #[default]
    Guava,
    PassionFruit,
    Herb,
    Sky,
    Ipe,
}

impl ServerColor {
    /// The position in this list is the number stored in the database: do not reorder.
    pub const ALL: [Self; 5] = [Self::Guava, Self::PassionFruit, Self::Herb, Self::Sky, Self::Ipe];
}

/// A server's invite, as the server is allowed to know it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Invitation {
    pub lookup: LookupId,
    /// What someone with the code needs, encrypted under the code.
    pub envelope: Vec<u8>,
}

/// A new server key and a new code, always together.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rekey {
    pub space: SpaceId,
    /// One more than the current one; the first is 1.
    pub epoch: u32,
    pub invitation: Invitation,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ClientMsg {
    /// First message. `signature` covers bytes exported from the TLS session,
    /// so it cannot be replayed on another connection.
    Hello { version: u32, user: UserId, signature: Vec<u8>, name: String },
    SetName(String),
    CreateServer { name: String, color: ServerColor, key: Rekey },
    JoinServer { lookup: LookupId },
    LeaveServer(ServerId),
    DeleteServer(ServerId),
    CreateGroup { server: ServerId, name: String },
    DeleteGroup(GroupId),
    /// `join` is the request to join the call's keys, signed with the invite secret.
    /// `attempt` numbers the person's requests and comes back in `CallStart`.
    EnterGroup { group: GroupId, attempt: u32, join: Vec<u8> },
    LeaveGroup,
    SetMuted(bool),
    /// Reply to `CallChange`. Empty `commit`: there was nothing to change.
    CallCommit { group: GroupId, epoch: u64, commit: Vec<u8>, welcome: Vec<u8>, refused: Vec<UserId> },
    /// The owner takes someone out of the server, which also replaces the key and the code.
    RemoveMember { server: ServerId, user: UserId, key: Rekey },
    /// The owner replaces the key and the code without removing anyone.
    Rekey { server: ServerId, key: Rekey },
    /// A member shows the owner that they hold the server key of `epoch`.
    Prove { server: ServerId, epoch: u32, mac: MemberMac },
    /// The owner sends the key of `epoch` to members who do not have it.
    Grant { server: ServerId, epoch: u32, grants: Vec<(UserId, Vec<u8>)> },
    /// Starts or stops showing the screen to the call.
    ShareScreen(bool),
    /// Whose screen to receive. Sent again, it asks for a whole frame.
    Watch(Option<UserId>),
    /// Asks the owner of the screen being watched to let you use their mouse and keyboard.
    AskControl(UserId),
    /// The owner of a screen says who may use it; `None` takes it back.
    AllowControl(Option<Control>),
    /// The owner of a screen says no to who asked.
    RefuseControl(UserId),
    /// Gives up asking or, if already allowed, gives the mouse and keyboard back.
    LeaveControl,
    /// The owner says why what the other person does is being ignored for now.
    HoldControl(Option<Hold>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ServerMsg {
    Welcome { speaker: SpeakerId },
    /// Login turned down because the versions differ; the server then closes the connection.
    /// The text is only for apps older than the reason codes, so keep this variant where it is.
    Rejected(String),
    /// Everything the person may see. Replaces the previous state.
    State(Snapshot),
    /// Who is speaking right now in the groups the person may see.
    Speaking(Vec<SpeakerId>),
    /// A request failed, but the connection stays up.
    Error(Refusal),
    /// You are the first person in the call: create the keys.
    CallStart { group: GroupId, attempt: u32 },
    /// Change the keys to add and remove these people.
    CallChange { group: GroupId, epoch: u64, add: Vec<Joiner>, remove: Vec<UserId> },
    /// Key exchange accepted. `mine`: you were the one who made it.
    CallCommit { group: GroupId, commit: Vec<u8>, mine: bool },
    /// You are now part of the call's keys.
    CallWelcome { group: GroupId, welcome: Vec<u8> },
    /// Joining the call was not accepted.
    CallRefused { group: GroupId, reason: Refusal },
    /// Login turned down for any other reason; the server then closes the connection.
    Refused(Refusal),
    /// Someone watching needs a whole frame.
    KeyframeWanted,
}

/// Permission to use someone's mouse and keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Control {
    pub user: UserId,
    /// Chosen at random by the owner each time, so that input from an earlier permission is worthless.
    pub grant: u64,
}

/// Why the mouse and keyboard lent to someone do not answer right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Hold {
    /// The owner is using the mouse.
    OwnerActive,
    /// The window in front belongs to an administrator: the system takes only the owner's clicks.
    AdminWindow,
}

/// Why the server turned something down. The app words it in the person's language.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Refusal {
    EmptyName,
    NameTooLong,
    NameInvalidCharacters,
    UnexpectedMessage,
    InvalidSession,
    UnconfirmedId,
    NoNewPeople,
    TooManyNewIds,
    NoNewServers,
    TooManyNewServers,
    ServerLimit,
    GroupLimit,
    InviteNotFound,
    OwnerCannotLeave,
    OwnerOnly,
    GroupNotFound,
    GroupFull,
    InvalidJoinRequest,
    OutdatedInvite,
    KeyExchangeTimeout,
    NotAMember,
    OwnerCannotBeRemoved,
    StaleKey,
    Internal,
    NotInCall,
    NotSharing,
    NotWatching,
}

/// For logs and command-line tools; the app has its own translated text.
impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(self, f)
    }
}

impl std::error::Error for Refusal {}

/// Someone waiting to join a call's keys.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Joiner {
    pub user: UserId,
    pub join: Vec<u8>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub servers: Vec<ServerInfo>,
    /// Voice group this connection is in.
    pub current_group: Option<GroupId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerInfo {
    pub id: ServerId,
    pub name: String,
    pub color: ServerColor,
    /// `None`: the owner's app has not created the server key yet.
    pub access: Option<Access>,
    pub is_owner: bool,
    pub groups: Vec<GroupInfo>,
    pub members: Vec<Member>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Access {
    pub space: SpaceId,
    pub epoch: u32,
    pub envelope: Vec<u8>,
    /// The key of `epoch`, sealed for whoever receives this state.
    pub grant: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroupInfo {
    pub id: GroupId,
    pub name: String,
    /// How many seconds ago the conversation started, when this was sent.
    pub talking_for: Option<u32>,
    pub participants: Vec<Participant>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Participant {
    pub speaker: SpeakerId,
    pub user: UserId,
    pub name: String,
    pub muted: bool,
    /// Showing the screen to the call.
    pub sharing: bool,
    /// Who may use this person's mouse and keyboard.
    pub control: Option<Control>,
    pub hold: Option<Hold>,
    /// Whose screen this person is receiving.
    pub watching: Option<UserId>,
    /// Waiting for the owner of that screen to lend the mouse and keyboard. Each request has its
    /// own number, so that an answer is not taken for the next one.
    pub asking: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Member {
    pub user: UserId,
    pub name: String,
    pub online: bool,
    pub proof: Option<Proof>,
    /// The latest epoch whose key the owner sent them.
    pub granted: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Proof {
    pub epoch: u32,
    pub mac: MemberMac,
}

pub async fn write_msg<W: AsyncWrite + Unpin, T: Serialize>(w: &mut W, msg: &T) -> Result<()> {
    let body = postcard::to_stdvec(msg)?;
    let mut buf = Vec::with_capacity(4 + body.len());
    buf.extend_from_slice(&u32::try_from(body.len())?.to_be_bytes());
    buf.extend_from_slice(&body);
    w.write_all(&buf).await?;
    Ok(())
}

/// Not cancel-safe: run it in its own task, never directly in `select!`.
pub async fn read_msg<R: AsyncRead + Unpin, T: DeserializeOwned>(r: &mut R, max: usize) -> Result<T> {
    let len = r.read_u32().await.context("connection closed")? as usize;
    if len > max {
        bail!("message too large ({len} bytes)");
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body).await?;
    postcard::from_bytes(&body).context("invalid message")
}

/// Trims the ends and checks the length of person, server and group names.
pub fn clean_name(name: &str) -> Result<String, Refusal> {
    let name = name.trim();
    if name.is_empty() {
        return Err(Refusal::EmptyName);
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(Refusal::NameTooLong);
    }
    if name.chars().any(char::is_control) {
        return Err(Refusal::NameInvalidCharacters);
    }
    Ok(name.to_owned())
}

/// Short form of the ID, to show on screen.
pub fn short_id(user: &UserId) -> String {
    let hex: String = user[..6].iter().map(|b| format!("{b:02x}")).collect();
    format!("{}-{}-{}", &hex[..4], &hex[4..8], &hex[8..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn message_round_trip() {
        let (mut a, mut b) = tokio::io::duplex(1024);
        write_msg(&mut a, &ClientMsg::SetName("Ana".into())).await.unwrap();
        let got: ClientMsg = read_msg(&mut b, MAX_CLIENT_MSG).await.unwrap();
        assert!(matches!(got, ClientMsg::SetName(name) if name == "Ana"));
    }

    #[tokio::test]
    async fn oversized_message_is_refused() {
        let (mut a, mut b) = tokio::io::duplex(1024);
        a.write_all(&u32::MAX.to_be_bytes()).await.unwrap();
        assert!(read_msg::<_, ClientMsg>(&mut b, MAX_CLIENT_MSG).await.is_err());
    }

    #[test]
    fn names_are_checked() {
        assert_eq!(clean_name("  Ana ").unwrap(), "Ana");
        assert_eq!(clean_name("   "), Err(Refusal::EmptyName));
        assert!(clean_name("a\nb").is_err());
        assert!(clean_name(&"é".repeat(32)).is_ok());
        assert!(clean_name(&"é".repeat(33)).is_err());
    }
}
