//! O convite completo e o cofre dos segredos.
//!
//! Um convite é `código + segredo + impressão do servidor`. O servidor só conhece o código; o segredo
//! passa apenas de pessoa para pessoa e é o que impede o próprio servidor de entrar nas chamadas.

use anyhow::{Context, Result, anyhow};
use std::{
    collections::BTreeMap,
    io::Write,
    path::{Path, PathBuf},
};

/// Os mesmos caracteres dos códigos do servidor, sem os que se confundem (0/O, 1/I/L).
const ALPHABET: &[u8; 31] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
const CODE_CHARS: usize = 10;
/// 26 caracteres guardam 128 bits.
const SECRET_CHARS: usize = 26;
/// 16 caracteres guardam 79 bits da impressão digital, o bastante para não dar para forjar.
const PRINT_CHARS: usize = 16;
pub const INVITE_CHARS: usize = CODE_CHARS + SECRET_CHARS + PRINT_CHARS;

pub type Secret = [u8; 16];

#[derive(Clone, PartialEq)]
pub struct Invite {
    /// A parte que vai para o servidor.
    pub code: String,
    pub secret: Secret,
    print: u128,
}

impl Invite {
    pub fn new(code: &str, secret: Secret, fingerprint: &str) -> Option<Self> {
        Some(Self { code: code.to_owned(), secret, print: print_of(fingerprint)? })
    }

    /// Aceita o texto com ou sem traços e espaços.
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

    /// O texto para copiar, em blocos de cinco.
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

    /// O convite foi feito para o servidor com este certificado?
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

/// A que o segredo pertence: ao código **naquele** servidor. Outro servidor que repita o código não
/// faz o app usar o mesmo segredo.
pub fn scope(fingerprint: &str, code: &str) -> String {
    format!("{fingerprint}/{code}")
}

pub fn new_secret() -> Result<Secret> {
    let mut secret = Secret::default();
    getrandom::fill(&mut secret).map_err(|e| anyhow!("gerador aleatório: {e}"))?;
    Ok(secret)
}

/// Segredos dos servidores em que a pessoa está, por `scope`. Nunca vão para o registro.
pub struct Vault {
    path: PathBuf,
    secrets: BTreeMap<String, String>,
}

impl Vault {
    pub fn open(dir: &Path) -> Result<Self> {
        let path = dir.join("convites.json");
        let secrets = match std::fs::read(&path) {
            Ok(raw) => serde_json::from_slice(&raw).with_context(|| format!("lendo {}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(e).with_context(|| format!("lendo {}", path.display())),
        };
        Ok(Self { path, secrets })
    }

    pub fn get(&self, scope: &str) -> Option<Secret> {
        u128::from_str_radix(self.secrets.get(scope)?, 16).ok().map(u128::to_be_bytes)
    }

    pub fn put(&mut self, scope: &str, secret: Secret) -> Result<()> {
        let hex = format!("{:032x}", u128::from_be_bytes(secret));
        // Só passa a valer na memória depois de gravado, para uma falha não parecer sucesso depois.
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
    fn convite_vai_e_volta() {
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
    fn recusa_convite_incompleto_ou_estranho() {
        for bad in ["", "K7QF2MXR9T", &"A".repeat(INVITE_CHARS - 1), &"0".repeat(INVITE_CHARS)] {
            assert!(Invite::parse(bad).is_none(), "{bad}");
        }
        // 26 caracteres altos passam de 128 bits.
        assert!(Invite::parse(&format!("K7QF2MXR9T{}{}", "9".repeat(SECRET_CHARS), "A".repeat(PRINT_CHARS))).is_none());
    }

    #[test]
    fn cofre_guarda_e_protege() {
        let dir = std::env::temp_dir().join(format!("vozerio-cofre-{}", std::process::id()));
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
            let mode = std::fs::metadata(dir.join("convites.json")).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
