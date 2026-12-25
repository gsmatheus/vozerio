//! The keys of the servers this computer is in. They never go to the log.

use crate::invite::Secret;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io::Write,
    path::{Path, PathBuf},
};
use vozerio_protocol::UserId;

/// What is known about one server.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Held {
    /// Whoever sends the next keys.
    pub owner: UserId,
    pub keys: BTreeMap<u32, Key>,
    /// The newest epoch the server showed: an older one is not accepted again.
    pub seen: u32,
    /// For the owner: who was removed and in which epoch. No key is sent to them again.
    pub removed: Vec<(UserId, u32)>,
    /// For the owner: keys sent to the server that it has not shown back yet.
    pub pending: Vec<Pending>,
}

/// A change of key that was asked for. It only counts, with the removal that came with it, once the
/// server shows this envelope: a request that got lost or was turned down changes nothing.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Pending {
    pub epoch: u32,
    pub key: Key,
    pub envelope: Vec<u8>,
    pub removing: Option<UserId>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Key {
    pub secret: Secret,
    pub code: String,
}

impl Held {
    pub fn new(owner: UserId) -> Self {
        Self { owner, keys: BTreeMap::new(), seen: 0, removed: Vec::new(), pending: Vec::new() }
    }

    /// The key to use when the server says it is at `epoch`.
    pub fn current(&self, epoch: u32) -> Option<&Key> {
        self.keys.get(&epoch).filter(|_| epoch >= self.seen)
    }
}

/// Servers by `invite::scope`.
pub struct Vault {
    path: PathBuf,
    servers: BTreeMap<String, Held>,
}

impl Vault {
    pub fn open(dir: &Path) -> Result<Self> {
        let path = dir.join("servers.json");
        let servers = match std::fs::read(&path) {
            Ok(raw) => serde_json::from_slice(&raw).with_context(|| format!("reading {}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        Ok(Self { path, servers })
    }

    pub fn get(&self, scope: &str) -> Option<&Held> {
        self.servers.get(scope)
    }

    pub fn put(&mut self, scope: &str, held: Held) -> Result<()> {
        if self.servers.get(scope) == Some(&held) {
            return Ok(());
        }
        // Only counts in memory once written, so a failure does not look like success later.
        let mut servers = self.servers.clone();
        servers.insert(scope.to_owned(), held);
        let tmp = self.path.with_extension("json.tmp");
        let _ = std::fs::remove_file(&tmp);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options.open(&tmp)?.write_all(&serde_json::to_vec_pretty(&servers)?)?;
        std::fs::rename(&tmp, &self.path)?;
        self.servers = servers;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vault_keeps_and_protects() {
        let dir = std::env::temp_dir().join(format!("vozerio-vault-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut vault = Vault::open(&dir).unwrap();
        assert!(vault.get("server").is_none());
        let mut held = Held::new([1; 32]);
        held.keys.insert(1, Key { secret: [7; 16], code: "K7QF2MXR9TDW".into() });
        held.removed.push(([2; 32], 2));
        vault.put("server", held.clone()).unwrap();
        held.keys.insert(2, Key { secret: [9; 16], code: "ABCDEFGHJKMN".into() });
        held.seen = 2;
        vault.put("server", held.clone()).unwrap();
        assert!(Vault::open(&dir).unwrap().get("server") == Some(&held));
        assert_eq!(held.current(2).map(|k| k.secret), Some([9; 16]));
        assert!(held.current(1).is_none(), "the server does not go back");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join("servers.json")).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
