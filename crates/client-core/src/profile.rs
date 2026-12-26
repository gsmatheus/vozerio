//! Unique ID and preferences, saved in the person's configuration folder.

use anyhow::{Context, Result, bail};
use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io::Write,
    path::{Path, PathBuf},
};
use vozerio_protocol::UserId;

/// The cut-off of someone who never touched it.
pub const DEFAULT_GATE: f32 = 0.008;

/// The server a new install goes to, chosen when the app is built. Without one, the app asks for it.
pub const DEFAULT_SERVER: Option<&str> = match option_env!("VOZERIO_DEFAULT_SERVER") {
    Some(address) if !address.is_empty() => Some(address),
    _ => None,
};
/// The address of an install that never chose one.
pub const LOCAL_SERVER: &str = "127.0.0.1";

/// Language of the interface.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "String", into = "&'static str")]
pub enum Language {
    #[default]
    English,
    PortugueseBrazil,
}

impl Language {
    pub const ALL: [Self; 2] = [Self::English, Self::PortugueseBrazil];

    /// The code saved in the settings file.
    pub fn code(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::PortugueseBrazil => "pt-BR",
        }
    }
}

/// An unknown code, say from a newer version, falls back to English.
impl From<String> for Language {
    fn from(code: String) -> Self {
        Self::ALL.into_iter().find(|l| l.code() == code).unwrap_or_default()
    }
}

impl From<Language> for &'static str {
    fn from(language: Language) -> Self {
        language.code()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub name: String,
    pub server: String,
    /// Minimum volume for the microphone to transmit (0 always transmits).
    pub gate: f32,
    /// Chosen devices; `None` follows the system default.
    pub microphone: Option<String>,
    pub speaker: Option<String>,
    /// Dark mode; `None` follows the computer.
    pub dark: Option<bool>,
    /// Certificate fingerprint of every server visited.
    pub known_servers: BTreeMap<String, String>,
    pub language: Language,
    /// Install newer releases without being asked.
    pub auto_update: bool,
    /// The person already chose once what to show of the screen.
    pub showed_screen: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            name: String::new(),
            server: DEFAULT_SERVER.unwrap_or(LOCAL_SERVER).into(),
            gate: DEFAULT_GATE,
            microphone: None,
            speaker: None,
            dark: None,
            known_servers: BTreeMap::new(),
            language: Language::default(),
            auto_update: true,
            showed_screen: false,
        }
    }
}

pub struct Profile {
    dir: PathBuf,
    key: SigningKey,
    pub settings: Settings,
}

impl Profile {
    /// Uses `VOZERIO_HOME`, if set, or the system's configuration folder.
    pub fn load_default() -> Result<Self> {
        Self::load(&Self::default_dir()?)
    }

    /// The language chosen before, without creating anything: for errors shown before the app opens.
    pub fn saved_language() -> Language {
        let read = || {
            let raw = std::fs::read(Self::default_dir().ok()?.join("settings.json")).ok()?;
            serde_json::from_slice::<Settings>(&raw).ok()
        };
        read().map(|s| s.language).unwrap_or_default()
    }

    /// Where the identity, the settings and the log live.
    pub fn default_dir() -> Result<PathBuf> {
        Ok(match std::env::var_os("VOZERIO_HOME") {
            Some(dir) => dir.into(),
            None => dirs::config_dir().context("configuration folder not found")?.join("vozerio"),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn load(dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        let key = load_or_create_key(&dir.join("identity.key"))?;
        let path = dir.join("settings.json");
        let mut settings: Settings = match std::fs::read(&path) {
            Ok(raw) => serde_json::from_slice(&raw).with_context(|| format!("reading {}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Settings::default(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        // An earlier version saved the placeholder with the name, before connecting anywhere.
        if let Some(address) = DEFAULT_SERVER
            && settings.server == LOCAL_SERVER
            && settings.known_servers.is_empty()
        {
            settings.server = address.into();
        }
        Ok(Self { dir: dir.to_owned(), key, settings })
    }

    pub fn save(&self) -> Result<()> {
        let tmp = self.dir.join("settings.json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(&self.settings)?)?;
        std::fs::rename(&tmp, self.dir.join("settings.json"))?;
        Ok(())
    }

    pub fn key(&self) -> &SigningKey {
        &self.key
    }

    pub fn user_id(&self) -> UserId {
        self.key.verifying_key().to_bytes()
    }

    pub fn key_path(&self) -> PathBuf {
        self.dir.join("identity.key")
    }
}

/// Never replaces an existing file: losing the key is losing the ID.
fn load_or_create_key(path: &Path) -> Result<SigningKey> {
    match std::fs::read(path) {
        Ok(raw) => match <[u8; 32]>::try_from(raw) {
            Ok(secret) => Ok(SigningKey::from_bytes(&secret)),
            Err(_) => bail!("The identity file {} is damaged.", path.display()),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let mut secret = [0; 32];
            getrandom::fill(&mut secret).map_err(|e| anyhow::anyhow!("random generator: {e}"))?;
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            let mut file = options.open(path).with_context(|| format!("creating {}", path.display()))?;
            file.write_all(&secret)?;
            file.sync_all()?;
            Ok(SigningKey::from_bytes(&secret))
        }
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}
