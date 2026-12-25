//! ID único e preferências, gravados na pasta de configuração da pessoa.

use anyhow::{Context, Result, bail};
use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io::Write,
    path::{Path, PathBuf},
};
use vozerio_protocol::UserId;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub name: String,
    pub server: String,
    /// Volume mínimo para o microfone transmitir (0 transmite sempre).
    pub gate: f32,
    /// Aparelhos escolhidos; `None` acompanha o padrão do sistema.
    pub microphone: Option<String>,
    pub speaker: Option<String>,
    /// Modo escuro; `None` acompanha o computador.
    pub dark: Option<bool>,
    /// Impressão digital do certificado de cada servidor já visitado.
    pub known_servers: BTreeMap<String, String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            name: String::new(),
            server: "127.0.0.1".into(),
            gate: 0.008,
            microphone: None,
            speaker: None,
            dark: None,
            known_servers: BTreeMap::new(),
        }
    }
}

pub struct Profile {
    dir: PathBuf,
    key: SigningKey,
    pub settings: Settings,
}

impl Profile {
    /// Usa `VOZERIO_HOME`, se definida, ou a pasta de configuração do sistema.
    pub fn load_default() -> Result<Self> {
        Self::load(&Self::default_dir()?)
    }

    /// Onde ficam a identidade, os ajustes e o registro.
    pub fn default_dir() -> Result<PathBuf> {
        Ok(match std::env::var_os("VOZERIO_HOME") {
            Some(dir) => dir.into(),
            None => dirs::config_dir().context("pasta de configuração não encontrada")?.join("vozerio"),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn load(dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir).with_context(|| format!("criando {}", dir.display()))?;
        let key = load_or_create_key(&dir.join("identity.key"))?;
        let path = dir.join("settings.json");
        let settings = match std::fs::read(&path) {
            Ok(raw) => serde_json::from_slice(&raw).with_context(|| format!("lendo {}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Settings::default(),
            Err(e) => return Err(e).with_context(|| format!("lendo {}", path.display())),
        };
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

/// Nunca substitui um arquivo existente: perder a chave é perder o ID.
fn load_or_create_key(path: &Path) -> Result<SigningKey> {
    match std::fs::read(path) {
        Ok(raw) => match <[u8; 32]>::try_from(raw) {
            Ok(secret) => Ok(SigningKey::from_bytes(&secret)),
            Err(_) => bail!("O arquivo de identidade {} está danificado.", path.display()),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let mut secret = [0; 32];
            getrandom::fill(&mut secret).map_err(|e| anyhow::anyhow!("gerador aleatório: {e}"))?;
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            let mut file = options.open(path).with_context(|| format!("criando {}", path.display()))?;
            file.write_all(&secret)?;
            file.sync_all()?;
            Ok(SigningKey::from_bytes(&secret))
        }
        Err(e) => Err(e).with_context(|| format!("lendo {}", path.display())),
    }
}
