//! The invite code and the server key it unlocks.
//!
//! Each server has a random 128-bit key, made by the owner's app, that the server never sees. That key
//! is what protects the calls. The code people share is short and only unlocks a copy of it:
//!
//! - Argon2id turns the code, salted with the server's certificate fingerprint, into a lookup ID (which
//!   the server uses to find the server entry) and a wrapping key (which stays in the app). Guessing the
//!   code from what the server holds costs one Argon2id run per try, out of 2^59.
//! - The server keeps the key encrypted under that wrapping key (the envelope).
//! - When the key changes, the owner's app seals it to each member's ID (HPKE, RFC 9180) and signs it,
//!   so nobody has to share a code again.
//!
//! A server with another certificate leads to another lookup ID and wrapping key: nothing opens.

use anyhow::{Result, anyhow};
use argon2::{Algorithm, Argon2, Params, Version};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use openmls::prelude::{
    HpkeAeadType, HpkeCiphertext, HpkeConfig, HpkeKdfType, HpkeKemType, OpenMlsCrypto, OpenMlsProvider,
};
use openmls_rust_crypto::OpenMlsRustCrypto;
use ring::{aead, hmac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use vozerio_protocol::{Invitation, LookupId, MemberMac, SpaceId, UserId};

/// Without the look-alikes (0/O, 1/I/L).
const ALPHABET: &[u8; 31] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
/// 12 characters of 31 are 59 bits.
pub const CODE_CHARS: usize = 12;
/// Memory, passes and lanes of Argon2id (RFC 9106 asks for at least 64 MiB and 3 passes).
const MEMORY_KIB: u32 = 64 * 1024;
const PASSES: u32 = 3;
const LANES: u32 = 1;
const HPKE: HpkeConfig =
    HpkeConfig(HpkeKemType::DhKem25519, HpkeKdfType::HkdfSha256, HpkeAeadType::AesGcm128);

/// A server's key, the one that goes into the calls.
pub type Secret = [u8; 16];

/// What someone needs to take part in a server.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Bundle {
    pub key: Secret,
    /// The code that lets others in, without dashes.
    pub code: String,
    /// Only keys signed by this ID are accepted later on.
    pub owner: UserId,
}

/// What a code leads to.
pub struct CodeKeys {
    /// The only part that goes to the server.
    pub lookup: LookupId,
    wrap: [u8; 32],
}

/// The text someone typed or pasted, as a code: dashes, spaces and case do not matter.
pub fn parse_code(input: &str) -> Option<String> {
    let code: String = input
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| c.to_ascii_uppercase())
        .collect();
    (code.len() == CODE_CHARS && code.bytes().all(|c| ALPHABET.contains(&c))).then_some(code)
}

/// The one code inside what someone pasted: the code alone, or a whole message around it.
/// `None` when there is none, or more than one and no telling which.
pub fn find_code(input: &str) -> Option<String> {
    if let Some(code) = parse_code(input) {
        return Some(code);
    }
    let is_dash = |c: char| matches!(c, '-' | '\u{2010}'..='\u{2015}' | '\u{2212}');
    let (mut in_blocks, mut in_one_piece) = (Vec::new(), Vec::new());
    for token in input.split(|c: char| !c.is_alphanumeric() && !is_dash(c)) {
        let token = token.trim_matches(is_dash);
        let blocks: Vec<&str> = token.split(is_dash).collect();
        let Some(code) = parse_code(&blocks.concat()) else { continue };
        if blocks.len() == 3 && blocks.iter().all(|b| b.len() == 4) {
            in_blocks.push(code);
        // A plain twelve-letter word could pass for a code: it has to look like one.
        } else if blocks.len() == 1 && token.bytes().any(|c| c.is_ascii_uppercase() || c.is_ascii_digit()) {
            in_one_piece.push(code);
        }
    }
    let mut found = if in_blocks.is_empty() { in_one_piece } else { in_blocks };
    found.sort();
    found.dedup();
    if found.len() == 1 { found.pop() } else { None }
}

/// The code to show and copy, in blocks of four.
pub fn code_text(code: &str) -> String {
    let blocks: Vec<&str> = code.as_bytes().chunks(4).map(|b| std::str::from_utf8(b).unwrap_or_default()).collect();
    blocks.join("-")
}

pub fn new_code() -> Result<String> {
    let mut out = String::with_capacity(CODE_CHARS);
    while out.len() < CODE_CHARS {
        let [byte] = random()?;
        // Discards the remainder so every character stays equally likely.
        if usize::from(byte) < 256 - 256 % ALPHABET.len() {
            out.push(ALPHABET[usize::from(byte) % ALPHABET.len()].into());
        }
    }
    Ok(out)
}

pub fn random<const N: usize>() -> Result<[u8; N]> {
    let mut out = [0; N];
    getrandom::fill(&mut out).map_err(|e| anyhow!("random generator: {e}"))?;
    Ok(out)
}

/// What a server's keys are filed under: this space **on that** server.
pub fn scope(fingerprint: &str, space: &SpaceId) -> String {
    let space: String = space.iter().map(|b| format!("{b:02x}")).collect();
    format!("{fingerprint}/{space}")
}

/// One key of that scope. Everything made with the key is tied to this.
pub fn bound(scope: &str, epoch: u32) -> String {
    format!("{scope}/{epoch}")
}

impl CodeKeys {
    /// Takes a noticeable fraction of a second, on purpose: not for the screen's thread.
    pub fn derive(code: &str, fingerprint: &str) -> Result<Self> {
        let salt = Sha256::digest(format!("vozerio invite v1 {fingerprint}"));
        let params = Params::new(MEMORY_KIB, PASSES, LANES, Some(32)).map_err(|e| anyhow!("argon2: {e}"))?;
        let mut root = [0; 32];
        // One at a time: each takes 64 MiB, and an owner may have many servers to make keys for.
        static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password_into(code.as_bytes(), &salt, &mut root)
            .map_err(|e| anyhow!("argon2: {e}"))?;
        let root = hmac::Key::new(hmac::HMAC_SHA256, &root);
        let derive = |label: &[u8]| hmac::sign(&root, label);
        let mut out = Self { lookup: [0; 16], wrap: [0; 32] };
        out.lookup.copy_from_slice(&derive(b"lookup").as_ref()[..16]);
        out.wrap.copy_from_slice(derive(b"wrap").as_ref());
        Ok(out)
    }

    /// The invite as the server keeps it.
    pub fn invitation(&self, bound: &str, bundle: &Bundle) -> Result<Invitation> {
        let nonce: [u8; aead::NONCE_LEN] = random()?;
        let mut data = postcard::to_stdvec(bundle)?;
        self.cipher()?
            .seal_in_place_append_tag(aead::Nonce::assume_unique_for_key(nonce), envelope_aad(bound), &mut data)
            .map_err(|_| anyhow!("encrypting the invite"))?;
        Ok(Invitation { lookup: self.lookup, envelope: [&nonce[..], &data].concat() })
    }

    /// `None`: not the envelope of this code, or tampered with.
    pub fn open(&self, bound: &str, envelope: &[u8]) -> Option<Bundle> {
        let (nonce, data) = envelope.split_at_checked(aead::NONCE_LEN)?;
        let nonce = aead::Nonce::try_assume_unique_for_key(nonce).ok()?;
        let mut data = data.to_vec();
        let plain = self.cipher().ok()?.open_in_place(nonce, envelope_aad(bound), &mut data).ok()?;
        postcard::from_bytes(plain).ok()
    }

    fn cipher(&self) -> Result<aead::LessSafeKey> {
        let key = aead::UnboundKey::new(&aead::AES_256_GCM, &self.wrap).map_err(|_| anyhow!("encryption key"))?;
        Ok(aead::LessSafeKey::new(key))
    }
}

fn envelope_aad(bound: &str) -> aead::Aad<Vec<u8>> {
    aead::Aad::from(format!("vozerio envelope v1 {bound}").into_bytes())
}

#[derive(Serialize, Deserialize)]
struct Grant {
    kem: Vec<u8>,
    sealed: Vec<u8>,
    signature: Vec<u8>,
}

/// What a grant's encryption and signature are tied to: which key, and for whom.
fn grant_info(bound: &str, recipient: &UserId) -> Vec<u8> {
    [format!("vozerio grant v1 {bound} ").as_bytes(), recipient].concat()
}

fn signed_grant(info: &[u8], kem: &[u8], sealed: &[u8]) -> Vec<u8> {
    [info, kem, sealed].concat()
}

/// The owner sends a server's key to one member. Only that member can open it.
pub fn grant(owner: &SigningKey, recipient: &UserId, bound: &str, bundle: &Bundle) -> Result<Vec<u8>> {
    // An Ed25519 ID has one matching X25519 key, so nothing else needs to be published or trusted.
    let public = VerifyingKey::from_bytes(recipient)?;
    anyhow::ensure!(!public.is_weak(), "not a usable ID");
    let info = grant_info(bound, recipient);
    let plain = postcard::to_stdvec(bundle)?;
    let out = OpenMlsRustCrypto::default()
        .crypto()
        .hpke_seal(HPKE, &public.to_montgomery().to_bytes(), &info, &[], &plain)
        .map_err(|e| anyhow!("sealing the key: {e}"))?;
    let (kem, sealed) = (out.kem_output.as_slice().to_vec(), out.ciphertext.as_slice().to_vec());
    let signature = owner.sign(&signed_grant(&info, &kem, &sealed)).to_bytes().to_vec();
    Ok(postcard::to_stdvec(&Grant { kem, sealed, signature })?)
}

/// `None`: not for this person, not from the owner, or not for this key.
pub fn open_grant(me: &SigningKey, owner: &UserId, bound: &str, data: &[u8]) -> Option<Bundle> {
    let grant: Grant = postcard::from_bytes(data).ok()?;
    let info = grant_info(bound, &me.verifying_key().to_bytes());
    let signature = Signature::from_slice(&grant.signature).ok()?;
    VerifyingKey::from_bytes(owner)
        .ok()?
        .verify_strict(&signed_grant(&info, &grant.kem, &grant.sealed), &signature)
        .ok()?;
    let input = HpkeCiphertext { kem_output: grant.kem.into(), ciphertext: grant.sealed.into() };
    let plain = OpenMlsRustCrypto::default()
        .crypto()
        .hpke_open(HPKE, &input, &me.to_scalar_bytes(), &info, &[])
        .ok()?;
    let bundle: Bundle = postcard::from_bytes(&plain).ok()?;
    (bundle.owner == *owner).then_some(bundle)
}

/// Shows the owner that a member holds a server's key.
pub fn proof(key: &Secret, bound: &str, user: &UserId) -> MemberMac {
    let tag = hmac::sign(&proof_key(key), &proof_message(bound, user));
    let mut out = MemberMac::default();
    out.copy_from_slice(tag.as_ref());
    out
}

pub fn proof_is_right(key: &Secret, bound: &str, user: &UserId, mac: &MemberMac) -> bool {
    hmac::verify(&proof_key(key), &proof_message(bound, user), mac).is_ok()
}

fn proof_key(key: &Secret) -> hmac::Key {
    hmac::Key::new(hmac::HMAC_SHA256, key)
}

fn proof_message(bound: &str, user: &UserId) -> Vec<u8> {
    [format!("vozerio member v1 {bound} ").as_bytes(), user].concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRINT: &str = "ffeeddccbbaa99887766554433221100ffeeddccbbaa99887766554433221100";

    fn id(key: &SigningKey) -> UserId {
        key.verifying_key().to_bytes()
    }

    #[test]
    fn codes_are_short_and_forgiving() {
        let code = new_code().unwrap();
        assert_eq!(code.len(), CODE_CHARS);
        assert_ne!(code, new_code().unwrap());
        let text = code_text(&code);
        assert_eq!(text.len(), 14, "{text}");
        assert_eq!(parse_code(&format!("  {} ", text.to_lowercase())), Some(code));
        for bad in ["", "ABCD-EFGH", "ABCD-EFGH-JKMN-P", "0000-0000-0000", "ABCD-EFGH-JKMI", "ABCD.EFGH.JKMN"] {
            assert_eq!(parse_code(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_code_is_found_inside_a_pasted_message() {
        let code = Some("K7QF2MXR9TDW".to_string());
        for text in [
            "k7qf 2mxr 9tdw",
            "Entra no nosso grupo de voz, “Os de Sempre”. Baixe em github.com/gsmatheus/vozerio/releases \
             e cole este código: K7QF-2MXR-9TDW",
            "código:\u{a0}K7QF–2MXR–9TDW.",
            "*K7QF-2MXR-9TDW*",
            "o código é K7QF2MXR9TDW, entra lá",
            "K7QF-2MXR-9TDW (repito: k7qf-2mxr-9tdw)",
            "eles atravessaram a sala: K7QF-2MXR-9TDW",
        ] {
            assert_eq!(find_code(text), code, "{text}");
        }
        for text in [
            "",
            "entra lá no grupo",
            "eles atravessaram a sala",
            "K7QF-2MXR-9TDW ou K7QF-2MXR-9TDX",
            "códigoK7QF-2MXR-9TDW",
            "K7QF-2MXR-9TDW-ABCD",
        ] {
            assert_eq!(find_code(text), None, "{text}");
        }
    }

    #[test]
    fn only_the_right_code_opens_the_envelope() {
        let bundle = Bundle { key: [5; 16], code: "K7QF2MXR9TDW".into(), owner: [1; 32] };
        let keys = CodeKeys::derive(&bundle.code, PRINT).unwrap();
        let bound = bound(&scope(PRINT, &[2; 16]), 1);
        let invitation = keys.invitation(&bound, &bundle).unwrap();
        assert_eq!(invitation.lookup, keys.lookup);
        assert!(keys.open(&bound, &invitation.envelope) == Some(bundle.clone()));
        assert!(keys.open("another", &invitation.envelope).is_none());

        let mut tampered = invitation.envelope.clone();
        *tampered.last_mut().unwrap() ^= 1;
        assert!(keys.open(&bound, &tampered).is_none());

        for other in [("K7QF2MXR9TDX", PRINT), (bundle.code.as_str(), "another certificate")] {
            let other = CodeKeys::derive(other.0, other.1).unwrap();
            assert_ne!(other.lookup, keys.lookup);
            assert!(other.open(&bound, &invitation.envelope).is_none());
        }
    }

    #[test]
    fn a_grant_is_for_one_person_and_from_the_owner() {
        let [owner, bia, caio] = [1, 2, 3].map(|n| SigningKey::from_bytes(&[n; 32]));
        let bundle = Bundle { key: [5; 16], code: "K7QF2MXR9TDW".into(), owner: id(&owner) };
        let data = grant(&owner, &id(&bia), "server/2", &bundle).unwrap();
        assert!(data.len() <= vozerio_protocol::MAX_GRANT_BYTES, "{}", data.len());
        assert!(open_grant(&bia, &id(&owner), "server/2", &data) == Some(bundle.clone()));
        assert!(open_grant(&caio, &id(&owner), "server/2", &data).is_none(), "someone else");
        assert!(open_grant(&bia, &id(&owner), "server/3", &data).is_none(), "another key");
        // Sealed to the right person, but not signed by the owner: the server cannot make one up.
        let forged = grant(&caio, &id(&bia), "server/2", &bundle).unwrap();
        assert!(open_grant(&bia, &id(&owner), "server/2", &forged).is_none());
    }

    #[test]
    fn a_proof_needs_the_key() {
        let mac = proof(&[5; 16], "server/1", &[2; 32]);
        assert!(proof_is_right(&[5; 16], "server/1", &[2; 32], &mac));
        assert!(!proof_is_right(&[6; 16], "server/1", &[2; 32], &mac));
        assert!(!proof_is_right(&[5; 16], "server/2", &[2; 32], &mac));
        assert!(!proof_is_right(&[5; 16], "server/1", &[3; 32], &mac));
    }
}
