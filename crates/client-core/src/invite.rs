//! The full invite and the vault of secrets.
//!
//! An invite is `code + secret + server fingerprint`. The server only knows the code; the secret only
//! passes from person to person and is what keeps the server itself out of the calls.

use anyhow::{Context, Result, anyhow};
use std::{
    collections::BTreeMap,
    io::Write,
    path::{Path, PathBuf},
};

/// The same characters as the server's codes, without the look-alikes (0/O, 1/I/L).
const ALPHABET: &[u8; 31] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
const CODE_CHARS: usize = 10;
/// 26 characters hold 128 bits.
const SECRET_CHARS: usize = 26;
/// 16 characters hold 79 bits of the fingerprint, enough that it cannot be forged.
const PRINT_CHARS: usize = 16;
pub const INVITE_CHARS: usize = CODE_CHARS + SECRET_CHARS + PRINT_CHARS;

pub type Secret = [u8; 16];

#[derive(Clone, PartialEq)]
pub struct Invite {
    /// The part that goes to the server.
    pub code: String,
    pub secret: Secret,
    print: u128,
}

impl Invite {
    pub fn new(code: &str, secret: Secret, fingerprint: &str) -> Option<Self> {
        Some(Self { code: code.to_owned(), secret, print: print_of(fingerprint)? })
    }

    /// Accepts the text with or without dashes and spaces.
    pub fn parse(input: &str) -> Option<Self> {
        let chars: Vec<u8> =
            input.chars().filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_uppercase() as u8).collect();
        if chars.len() != INVITE_CHARS || chars.iter().any(|c| !ALPHABET.contains(c)) {
            return None;
        }
        let (code, rest) = chars.split_at(CODE_CHARS);
        let (secret, print) = rest.split_at(SECRET_CHARS);
        Some(Self {
            code: String::from_utf8(code.to_vec()).ok()?,
            secret: decode(secret)?.to_be_bytes(),
            print: decode(print)?,
        })
    }

    /// The text to copy, in blocks of five.
    pub fn text(&self) -> String {
        let all = format!(
            "{}{}{}",
            self.code,
            encode(u128::from_be_bytes(self.secret), SECRET_CHARS),
            encode(self.print, PRINT_CHARS)
        );
        let mut out = String::new();
        for (i, c) in all.chars().enumerate() {
            if i > 0 && i % 5 == 0 {
                out.push('-');
            }
            out.push(c);
        }
        out
    }

    /// Was the invite made for the server with this certificate?
    pub fn is_for(&self, fingerprint: &str) -> bool {
        print_of(fingerprint) == Some(self.print)
    }
}

fn print_of(fingerprint: &str) -> Option<u128> {
    let bits = u128::from_str_radix(fingerprint.get(..32)?, 16).ok()?;
    Some(bits % 31u128.pow(PRINT_CHARS as u32))
}

fn encode(mut value: u128, len: usize) -> String {
    let mut out = vec![0; len];
    for c in out.iter_mut().rev() {
        *c = ALPHABET[(value % 31) as usize];
        value /= 31;
    }
    out.into_iter().map(char::from).collect()
}

fn decode(chars: &[u8]) -> Option<u128> {
    chars.iter().try_fold(0u128, |value, c| {
        let digit = ALPHABET.iter().position(|a| a == c)? as u128;
        value.checked_mul(31)?.checked_add(digit)
    })
}

/// What a secret belongs to: the code **on that** server. Another server repeating the code does not
/// make the app use the same secret.
pub fn scope(fingerprint: &str, code: &str) -> String {
    format!("{fingerprint}/{code}")
}

pub fn new_secret() -> Result<Secret> {
    let mut secret = Secret::default();
    getrandom::fill(&mut secret).map_err(|e| anyhow!("random generator: {e}"))?;
    Ok(secret)
}

/// Secrets of the servers the person is in, by `scope`. They never go to the log.
pub struct Vault {
    path: PathBuf,
    secrets: BTreeMap<String, String>,
}

impl Vault {
    pub fn open(dir: &Path) -> Result<Self> {
        let path = dir.join("invites.json");
        let secrets = match std::fs::read(&path) {
            Ok(raw) => serde_json::from_slice(&raw).with_context(|| format!("reading {}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        Ok(Self { path, secrets })
    }

    pub fn get(&self, scope: &str) -> Option<Secret> {
        u128::from_str_radix(self.secrets.get(scope)?, 16).ok().map(u128::to_be_bytes)
    }

    pub fn put(&mut self, scope: &str, secret: Secret) -> Result<()> {
        let hex = format!("{:032x}", u128::from_be_bytes(secret));
        // Only counts in memory once written, so a failure does not look like success later.
        let mut secrets = self.secrets.clone();
        if secrets.insert(scope.to_owned(), hex.clone()) == Some(hex) {
            return Ok(());
        }
        let tmp = self.path.with_extension("json.tmp");
        let _ = std::fs::remove_file(&tmp);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options.open(&tmp)?.write_all(&serde_json::to_vec_pretty(&secrets)?)?;
        std::fs::rename(&tmp, &self.path)?;
        self.secrets = secrets;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRINT: &str = "ffeeddccbbaa99887766554433221100ffeeddccbbaa99887766554433221100";

    #[test]
    fn invite_round_trip() {
        for secret in [[0; 16], [255; 16], new_secret().unwrap()] {
            let invite = Invite::new("K7QF2MXR9T", secret, PRINT).unwrap();
            let text = invite.text();
            assert_eq!(text.chars().filter(|c| *c != '-').count(), INVITE_CHARS);
            let back = Invite::parse(&format!("  {}  ", text.to_lowercase())).unwrap();
            assert!(back == invite);
            assert!(back.is_for(PRINT));
            assert!(!back.is_for(&PRINT.replace("ffee", "0000")));
        }
    }

    #[test]
    fn incomplete_or_odd_invites_are_refused() {
        for bad in ["", "K7QF2MXR9T", &"A".repeat(INVITE_CHARS - 1), &"0".repeat(INVITE_CHARS)] {
            assert!(Invite::parse(bad).is_none(), "{bad}");
        }
        // 26 high characters exceed 128 bits.
        assert!(Invite::parse(&format!("K7QF2MXR9T{}{}", "9".repeat(SECRET_CHARS), "A".repeat(PRINT_CHARS))).is_none());
    }

    #[test]
    fn vault_keeps_and_protects() {
        let dir = std::env::temp_dir().join(format!("vozerio-vault-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut vault = Vault::open(&dir).unwrap();
        assert_eq!(vault.get("K7QF2MXR9T"), None);
        vault.put("K7QF2MXR9T", [7; 16]).unwrap();
        vault.put("K7QF2MXR9T", [9; 16]).unwrap();
        assert_eq!(Vault::open(&dir).unwrap().get("K7QF2MXR9T"), Some([9; 16]));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join("invites.json")).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
