//! Keeps this computer's keys in step with its servers, and the members' with the owner's.

use crate::{
    invite::{self, Bundle, CodeKeys},
    vault::{Held, Key, Pending, Vault},
};
use anyhow::Result;
use ed25519_dalek::SigningKey;
use std::sync::Mutex;
use vozerio_protocol::*;

/// What a server's state asks of this app.
#[derive(Debug, PartialEq)]
pub enum Todo {
    Nothing,
    /// Owner of a server from before there were keys: make the first one.
    FirstKey,
    /// Member: show the owner that the current key arrived.
    Prove { epoch: u32, mac: MemberMac },
    /// Owner: these members do not have the current key yet.
    Grant { epoch: u32, grants: Vec<(UserId, Vec<u8>)> },
}

/// The current key of a server, with what it is bound to. `None`: it has not arrived here.
pub fn current(vault: &Vault, fingerprint: &str, server: &ServerInfo) -> Option<(String, Key)> {
    let access = server.access.as_ref()?;
    let scope = invite::scope(fingerprint, &access.space);
    let key = vault.get(&scope)?.current(access.epoch)?.clone();
    Some((invite::bound(&scope, access.epoch), key))
}

/// Takes in a key the owner sent and says what to answer.
pub fn keep(vault: &mut Vault, me: &SigningKey, fingerprint: &str, server: &ServerInfo) -> Result<Todo> {
    let id = me.verifying_key().to_bytes();
    let Some(access) = &server.access else {
        return Ok(if server.is_owner { Todo::FirstKey } else { Todo::Nothing });
    };
    let scope = invite::scope(fingerprint, &access.space);
    let Some(mut held) = vault.get(&scope).cloned() else { return Ok(Todo::Nothing) };
    let epoch = access.epoch;
    let bound = invite::bound(&scope, epoch);
    // Of the keys the owner sent, the one the server shows back is the one that counts.
    if let Some(at) = held.pending.iter().position(|p| p.epoch == epoch && p.envelope == access.envelope) {
        let made = held.pending.swap_remove(at);
        held.keys.insert(epoch, made.key);
        if let Some(user) = made.removing {
            held.removed.retain(|(other, _)| *other != user);
            held.removed.push((user, epoch));
        }
        held.pending.retain(|p| p.epoch > epoch);
    }
    if !server.is_owner
        && !held.keys.contains_key(&epoch)
        && let Some(grant) = &access.grant
        && let Some(bundle) = invite::open_grant(me, &held.owner, &bound, grant)
    {
        held.keys.insert(epoch, Key { secret: bundle.key, code: bundle.code });
    }
    let Some(key) = held.current(epoch).cloned() else {
        // The key changed before the proof of the previous one got through: show that one, so that
        // the owner knows to send the new one here.
        let older = held.keys.range(..epoch).next_back().filter(|_| !server.is_owner && epoch > held.seen);
        let Some((&old, key)) = older else { return Ok(Todo::Nothing) };
        let shown = server.members.iter().find(|m| m.user == id).and_then(|m| m.proof);
        if shown.is_some_and(|p| p.epoch >= old) {
            return Ok(Todo::Nothing);
        }
        return Ok(Todo::Prove { epoch: old, mac: invite::proof(&key.secret, &invite::bound(&scope, old), &id) });
    };
    held.seen = epoch;

    if !server.is_owner {
        vault.put(&scope, held)?;
        let shown = server.members.iter().find(|m| m.user == id).and_then(|m| m.proof);
        if shown.is_some_and(|p| p.epoch == epoch) {
            return Ok(Todo::Nothing);
        }
        return Ok(Todo::Prove { epoch, mac: invite::proof(&key.secret, &bound, &id) });
    }

    let bundle = Bundle { key: key.secret, code: key.code, owner: id };
    let mut grants = Vec::new();
    for member in server.members.iter().filter(|m| m.user != id) {
        let Some(proof) = member.proof else { continue };
        // The server cannot forge this, so it cannot slip anyone into the list of who gets keys.
        let Some(old) = held.keys.get(&proof.epoch) else { continue };
        if !invite::proof_is_right(&old.secret, &invite::bound(&scope, proof.epoch), &member.user, &proof.mac) {
            continue;
        }
        // Whoever was removed only counts again with a key from after the removal.
        held.removed.retain(|(user, when)| *user != member.user || proof.epoch < *when);
        let removed = held.removed.iter().any(|(user, _)| *user == member.user);
        if !removed && proof.epoch < epoch && member.granted < epoch && grants.len() < MAX_GRANTS_PER_MSG {
            grants.push((member.user, invite::grant(me, &member.user, &bound, &bundle)?));
        }
    }
    vault.put(&scope, held)?;
    Ok(if grants.is_empty() { Todo::Nothing } else { Todo::Grant { epoch, grants } })
}

/// Opens, with the code someone typed, the server it belongs to.
pub fn accept(vault: &mut Vault, keys: &CodeKeys, fingerprint: &str, server: &ServerInfo) -> Result<bool> {
    let Some(access) = &server.access else { return Ok(false) };
    let scope = invite::scope(fingerprint, &access.space);
    let Some(bundle) = keys.open(&invite::bound(&scope, access.epoch), &access.envelope) else {
        return Ok(false);
    };
    let mut held = vault.get(&scope).cloned().unwrap_or_else(|| Held::new(bundle.owner));
    anyhow::ensure!(held.owner == bundle.owner, "the invite is from someone other than the server's owner");
    held.keys.insert(access.epoch, Key { secret: bundle.key, code: bundle.code });
    vault.put(&scope, held)?;
    Ok(true)
}

/// Makes a new key and code for `epoch`, to be sent to the server. `keep` takes it in once the server
/// shows it, along with the removal of `removing`.
///
/// Takes a noticeable fraction of a second: not for the screen's thread.
pub fn new_key(
    vault: &Mutex<Vault>,
    me: &SigningKey,
    fingerprint: &str,
    space: SpaceId,
    epoch: u32,
    removing: Option<UserId>,
) -> Result<Rekey> {
    let owner = me.verifying_key().to_bytes();
    let scope = invite::scope(fingerprint, &space);
    let key = Key { secret: invite::random()?, code: invite::new_code()? };
    let bundle = Bundle { key: key.secret, code: key.code.clone(), owner };
    let keys = CodeKeys::derive(&bundle.code, fingerprint)?;
    let invitation = keys.invitation(&invite::bound(&scope, epoch), &bundle)?;

    let mut vault = vault.lock().unwrap();
    let mut held = vault.get(&scope).cloned().unwrap_or_else(|| Held::new(owner));
    // A person who takes over a server's key, with no vault, starts from here.
    held.owner = owner;
    if held.pending.len() >= MAX_PENDING {
        held.pending.remove(0);
    }
    held.pending.push(Pending { epoch, key, envelope: invitation.envelope.clone(), removing });
    vault.put(&scope, held)?;
    Ok(Rekey { space, epoch, invitation })
}

/// Unanswered changes of key kept per server.
const MAX_PENDING: usize = 64;

#[cfg(test)]
mod tests {
    use super::*;

    const PRINT: &str = "certificate";

    struct Person {
        key: SigningKey,
        vault: Mutex<Vault>,
        dir: std::path::PathBuf,
    }

    impl Drop for Person {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn person(test: &str, n: u8) -> Person {
        let dir = std::env::temp_dir().join(format!("vozerio-{test}-{n}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let vault = Mutex::new(Vault::open(&dir).unwrap());
        Person { key: SigningKey::from_bytes(&[n; 32]), vault, dir }
    }

    fn id(p: &Person) -> UserId {
        p.key.verifying_key().to_bytes()
    }

    fn member(p: &Person) -> Member {
        Member { user: id(p), name: "x".into(), online: true, proof: None, granted: 0 }
    }

    /// The server's state as `viewer` receives it.
    fn info(key: &Rekey, members: Vec<Member>, owner: bool, grant: Option<Vec<u8>>) -> ServerInfo {
        let envelope = key.invitation.envelope.clone();
        let access = Access { space: key.space, epoch: key.epoch, envelope, grant };
        let (name, color, groups) = ("Home".into(), ServerColor::Ipe, Vec::new());
        ServerInfo { id: 1, name, color, access: Some(access), is_owner: owner, groups, members }
    }

    fn step(p: &Person, server: &ServerInfo) -> Todo {
        keep(&mut p.vault.lock().unwrap(), &p.key, PRINT, server).unwrap()
    }

    fn held_key(p: &Person, server: &ServerInfo) -> Option<Secret> {
        current(&p.vault.lock().unwrap(), PRINT, server).map(|(_, k)| k.secret)
    }

    use crate::invite::Secret;

    /// The server took the change: the owner sees it in the state.
    fn accepted(owner: &Person, key: &Rekey) {
        step(owner, &info(key, vec![member(owner)], true, None));
    }

    /// Joins with the code and uploads the proof.
    fn join(owner: &Person, who: &Person, key: &Rekey) -> Member {
        let scope = invite::scope(PRINT, &key.space);
        let code = owner.vault.lock().unwrap().get(&scope).unwrap().keys[&key.epoch].code.clone();
        let keys = CodeKeys::derive(&code, PRINT).unwrap();
        assert_eq!(keys.lookup, key.invitation.lookup);
        let server = info(key, vec![member(who)], false, None);
        assert!(accept(&mut who.vault.lock().unwrap(), &keys, PRINT, &server).unwrap());
        let Todo::Prove { epoch, mac } = step(who, &server) else { panic!("no proof") };
        Member { proof: Some(Proof { epoch, mac }), ..member(who) }
    }

    #[test]
    fn keys_reach_who_stays_and_nobody_else() {
        let [ana, bia, caio] = [1, 2, 3].map(|n| person("membership", n));
        let first = new_key(&ana.vault, &ana.key, PRINT, [4; 16], 1, None).unwrap();
        accepted(&ana, &first);
        let bia_row = join(&ana, &bia, &first);
        let caio_row = join(&ana, &caio, &first);
        let everyone = vec![member(&ana), bia_row.clone(), caio_row.clone()];
        assert_eq!(step(&ana, &info(&first, everyone, true, None)), Todo::Nothing, "they have the key already");

        let second = new_key(&ana.vault, &ana.key, PRINT, [4; 16], 2, Some(id(&caio))).unwrap();
        assert_eq!(held_key(&bia, &info(&second, vec![], false, None)), None);
        // Caio is put back into the list by the server, with the proof from before. The first state with
        // the new envelope is what makes the removal count.
        let listed = vec![member(&ana), bia_row, caio_row.clone()];
        let Todo::Grant { epoch: 2, grants } = step(&ana, &info(&second, listed, true, None)) else {
            panic!("no grant")
        };
        assert_eq!(grants.iter().map(|g| g.0).collect::<Vec<_>>(), [id(&bia)]);

        let sealed = grants[0].1.clone();
        let for_bia = info(&second, vec![member(&bia)], false, Some(sealed.clone()));
        assert!(matches!(step(&bia, &for_bia), Todo::Prove { epoch: 2, .. }));
        assert_eq!(held_key(&bia, &for_bia), held_key(&ana, &for_bia));
        assert!(held_key(&bia, &for_bia).is_some());
        // The same grant is of no use to Caio.
        let for_caio = info(&second, vec![caio_row], false, Some(sealed));
        assert_eq!((step(&caio, &for_caio), held_key(&caio, &for_caio)), (Todo::Nothing, None));
        // A server that goes back to the old key is not followed.
        assert_eq!(held_key(&bia, &info(&first, vec![], false, None)), None);
    }

    #[test]
    fn a_change_that_the_server_did_not_take_leaves_no_trace() {
        let [ana, bia, caio] = [1, 2, 3].map(|n| person("lost", n));
        let change = |epoch, removing| new_key(&ana.vault, &ana.key, PRINT, [4; 16], epoch, removing).unwrap();
        let first = change(1, None);
        accepted(&ana, &first);
        let bia_row = join(&ana, &bia, &first);
        let caio_row = join(&ana, &caio, &first);
        // Removing Bia never reaches the server; removing Caio, asked for right after, does.
        let _lost = change(2, Some(id(&bia)));
        let taken = change(2, Some(id(&caio)));
        let listed = vec![member(&ana), bia_row, caio_row];
        let Todo::Grant { grants, .. } = step(&ana, &info(&taken, listed, true, None)) else { panic!("no grant") };
        assert_eq!(grants.iter().map(|g| g.0).collect::<Vec<_>>(), [id(&bia)]);
    }

    #[test]
    fn a_proof_that_never_arrived_is_made_up_for() {
        let [ana, bia] = [1, 2].map(|n| person("late-proof", n));
        let first = new_key(&ana.vault, &ana.key, PRINT, [4; 16], 1, None).unwrap();
        accepted(&ana, &first);
        // Bia opens the invite, but the connection drops before the server gets the proof.
        join(&ana, &bia, &first);
        let second = new_key(&ana.vault, &ana.key, PRINT, [4; 16], 2, None).unwrap();
        accepted(&ana, &second);
        let Todo::Prove { epoch: 1, mac } = step(&bia, &info(&second, vec![member(&bia)], false, None)) else {
            panic!("no proof of the older key")
        };
        let row = Member { proof: Some(Proof { epoch: 1, mac }), ..member(&bia) };
        assert_eq!(step(&bia, &info(&second, vec![row.clone()], false, None)), Todo::Nothing, "said once");
        let listed = vec![member(&ana), row];
        assert!(matches!(step(&ana, &info(&second, listed, true, None)), Todo::Grant { epoch: 2, .. }));
    }

    #[test]
    fn a_proof_made_up_by_the_server_gets_nothing() {
        let [ana, eva] = [1, 5].map(|n| person("made-up", n));
        let first = new_key(&ana.vault, &ana.key, PRINT, [4; 16], 1, None).unwrap();
        accepted(&ana, &first);
        let fake = Member { proof: Some(Proof { epoch: 1, mac: [0; 32] }), ..member(&eva) };
        let second = new_key(&ana.vault, &ana.key, PRINT, [4; 16], 2, None).unwrap();
        assert_eq!(step(&ana, &info(&second, vec![member(&ana), fake], true, None)), Todo::Nothing);
        assert_ne!(first.invitation, second.invitation);
    }

    #[test]
    fn only_the_owner_makes_the_first_key() {
        let ana = person("first", 1);
        let made = new_key(&ana.vault, &ana.key, PRINT, [4; 16], 1, None).unwrap();
        let mut server = info(&made, vec![], true, None);
        server.access = None;
        assert_eq!(step(&ana, &server), Todo::FirstKey);
        server.is_owner = false;
        assert_eq!(step(&ana, &server), Todo::Nothing);
    }
}
