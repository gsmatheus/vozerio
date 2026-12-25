//! Which call the person is in and which keys count now.
//!
//! Only the person's own request creates a call here; the server merely confirms or refuses it. The
//! requested call keeps its own keys until confirmed, so it never mixes with the current one.

use crate::e2ee::{Call, Media};
use anyhow::Result;
use std::sync::{Arc, Mutex};
use vozerio_protocol::GroupId;

#[derive(Default)]
pub struct Keys {
    /// Confirmed by the server.
    active: Option<Call>,
    /// Frame keys of `active`: the only ones that encrypt and open sound.
    media: Arc<Mutex<Media>>,
    /// Requested and not confirmed yet.
    pending: Option<(Call, Media)>,
    /// A request made while another waited for an answer: one at a time.
    next: Option<GroupId>,
    /// How many requests were made on this connection.
    attempts: u32,
}

impl Keys {
    pub fn media(&self) -> Arc<Mutex<Media>> {
        self.media.clone()
    }

    pub fn active(&self) -> Option<&Call> {
        self.active.as_ref()
    }

    /// The last group the person asked for: where to go back after a drop.
    pub fn wanted(&self) -> Option<GroupId> {
        let pending = self.pending.as_ref().map(|(call, _)| call.group);
        self.next.or(pending).or(self.active.as_ref().map(|c| c.group))
    }

    /// The group still waiting for confirmation or keys.
    pub fn unready(&self) -> Option<GroupId> {
        let pending = self.pending.as_ref().map(|(call, _)| call.group);
        pending.or_else(|| self.active.as_ref().filter(|c| !c.is_ready()).map(|c| c.group))
    }

    /// Is any call using an invite its server has since replaced? `scope` says what each group's
    /// server uses now.
    pub fn outdated(&self, scope: impl Fn(GroupId) -> Option<String>) -> bool {
        let pending = self.pending.as_ref().map(|(call, _)| call);
        self.active.iter().chain(pending).any(|call| scope(call.group).is_some_and(|s| s != call.scope))
    }

    /// The person asked for this group. `true`: prepare the call and ask to join now.
    pub fn want(&mut self, group: GroupId) -> bool {
        if let Some((call, _)) = &self.pending {
            self.next = (call.group != group).then_some(group);
            return false;
        }
        self.next = None;
        self.active.as_ref().is_none_or(|c| c.group != group)
    }

    /// Keeps the requested call and returns the request's number.
    pub fn begin(&mut self, mut call: Call) -> u32 {
        self.attempts += 1;
        call.attempt = self.attempts;
        self.pending = Some((call, Media::default()));
        self.attempts
    }

    /// The request waiting its turn, once the previous one was answered.
    pub fn take_next(&mut self) -> Option<GroupId> {
        if self.pending.is_some() {
            return None;
        }
        self.next.take()
    }

    /// The server said which group the person is in.
    pub fn confirm(&mut self, current: Option<GroupId>) {
        if let Some((call, media)) = self.pending.take_if(|(call, _)| Some(call.group) == current) {
            self.active = Some(call);
            *self.media.lock().unwrap() = media;
        } else if let Some(call) = self.active.take_if(|c| Some(c.group) != current) {
            self.media.lock().unwrap().clear();
            // No keys yet, so this may just be a late state: the confirmation can still come.
            if !call.is_ready() && self.pending.is_none() {
                self.pending = Some((call, Media::default()));
            }
        }
    }

    pub fn refused(&mut self, group: GroupId) {
        if self.pending.take_if(|(call, _)| call.group == group).is_none()
            && self.active.take_if(|c| c.group == group).is_some()
        {
            self.media.lock().unwrap().clear();
        }
    }

    /// Applies a key message to that group's call, if it still matters.
    pub fn step<T>(&mut self, group: GroupId, f: impl FnOnce(&mut Call) -> Result<T>) -> Option<Result<T>> {
        if let Some((call, media)) = self.pending.as_mut().filter(|(call, _)| call.group == group) {
            return Some(f(call).and_then(|value| media.rotate(call).map(|()| value)));
        }
        let call = self.active.as_mut().filter(|c| c.group == group)?;
        Some(f(call).and_then(|value| self.media.lock().unwrap().rotate(call).map(|()| value)))
    }

    pub fn clear(&mut self) {
        self.active = None;
        self.pending = None;
        self.next = None;
        self.media.lock().unwrap().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;
    use vozerio_protocol::Joiner;

    fn call(n: u8, group: GroupId) -> (Call, Vec<u8>) {
        Call::new(&SigningKey::from_bytes(&[n; 32]), "Ana", group, "server/CODE", &[1; 16]).unwrap()
    }

    /// Asks for the group as the client does.
    fn enter(keys: &mut Keys, group: GroupId) -> bool {
        let send = keys.want(group);
        if send {
            keys.begin(call(1, group).0);
        }
        send
    }

    fn active(keys: &Keys) -> Option<GroupId> {
        keys.active().map(|c| c.group)
    }

    #[test]
    fn the_server_cannot_create_a_call() {
        let mut keys = Keys::default();
        keys.confirm(Some(7));
        keys.refused(7);
        assert!(keys.step(7, |c| c.start()).is_none());
        assert_eq!((active(&keys), keys.wanted()), (None, None));
    }

    #[test]
    fn a_replaced_invite_makes_calls_outdated() {
        let mut keys = Keys::default();
        let now = |scope: &str| {
            let scope = scope.to_owned();
            move |_| Some(scope.clone())
        };
        assert!(!keys.outdated(now("server/NEW")));
        enter(&mut keys, 1);
        assert!(!keys.outdated(now("server/CODE")));
        assert!(keys.outdated(now("server/NEW")), "the request still waiting");
        keys.confirm(Some(1));
        assert!(keys.outdated(now("server/NEW")), "the current call");
        assert!(!keys.outdated(|_| None), "a group that is gone is handled by the state");
    }

    #[test]
    fn quick_switches_happen_one_at_a_time() {
        let mut keys = Keys::default();
        assert!(enter(&mut keys, 1));
        keys.confirm(Some(1));
        assert!(enter(&mut keys, 2));
        assert!(!enter(&mut keys, 3), "waits for the answer about 2");
        assert_eq!((active(&keys), keys.wanted(), keys.take_next()), (Some(1), Some(3), None));
        keys.confirm(Some(2));
        assert_eq!((active(&keys), keys.take_next()), (Some(2), Some(3)));
        assert!(enter(&mut keys, 3));
        keys.refused(3);
        assert_eq!((active(&keys), keys.wanted()), (Some(2), Some(2)));
    }

    #[test]
    fn every_request_has_a_number() {
        let mut keys = Keys::default();
        let first = keys.begin(call(1, 1).0);
        keys.clear();
        let second = keys.begin(call(1, 1).0);
        assert!(first != second, "a CallStart for the old request does not serve the new one");
        // Going back to waiting for the same request keeps the number.
        keys.confirm(Some(1));
        keys.confirm(None);
        assert_eq!(keys.pending.map(|(c, _)| c.attempt), Some(second));
    }

    #[test]
    fn a_late_state_does_not_lose_the_request() {
        let mut keys = Keys::default();
        enter(&mut keys, 1);
        // The states from before and after leaving arrive out of turn.
        keys.confirm(Some(1));
        keys.confirm(None);
        assert_eq!((active(&keys), keys.wanted()), (None, Some(1)));
        keys.confirm(Some(1));
        assert_eq!(active(&keys), Some(1));
    }

    #[test]
    fn the_requested_call_leaves_current_sound_alone() {
        let mut keys = Keys::default();
        enter(&mut keys, 1);
        keys.confirm(Some(1));
        keys.step(1, |c| c.start()).unwrap().unwrap();

        let (mut bia, join) = call(2, 1);
        let user = SigningKey::from_bytes(&[2; 32]).verifying_key().to_bytes();
        let commit = keys.step(1, |c| c.commit(&[Joiner { user, join }], &[])).unwrap().unwrap();
        keys.step(1, |c| c.apply(&commit.commit, true)).unwrap().unwrap();
        assert!(bia.join(&commit.welcome).unwrap());
        let mut heard = Media::default();
        heard.rotate(&bia).unwrap();

        let frame = |keys: &Keys, seq: u32| {
            let media = keys.media();
            let sealed = media.lock().unwrap().seal(&[&seq.to_be_bytes()[..], b"voice"].concat())?;
            Some([&[0; 4][..], &sealed].concat())
        };
        enter(&mut keys, 2);
        keys.step(2, |c| c.start()).unwrap().unwrap();
        assert!(heard.open(&frame(&keys, 1).unwrap()).is_some(), "still on the keys of 1");
        keys.confirm(Some(2));
        assert!(heard.open(&frame(&keys, 2).unwrap()).is_none(), "now on the keys of 2");
        keys.confirm(None);
        assert!(frame(&keys, 3).is_none());
    }
}
