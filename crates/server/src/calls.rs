//! Who holds the keys of each call. The server doesn't know them: it only tells those who already
//! do who joined and who left, and relays the result to everyone in the same order.

use std::time::{Duration, Instant};
use vozerio_protocol::{GroupId, Joiner, ServerMsg, SpeakerId, UserId};

/// Messages to deliver, each to its destination.
pub type Outbox = Vec<(SpeakerId, ServerMsg)>;

pub struct Call {
    pub since: Instant,
    /// Who holds the keys, in joining order; the first person makes the changes.
    keyed: Vec<(SpeakerId, UserId)>,
    waiting: Vec<Waiting>,
    /// Who left and still holds the keys.
    gone: Vec<UserId>,
    epoch: u64,
    asked: Option<Asked>,
    tickets: u64,
}

struct Waiting {
    speaker: SpeakerId,
    user: UserId,
    join: Vec<u8>,
    /// Tells a new request from an old one by the same person.
    ticket: u64,
    /// The number the person gave the request.
    attempt: u32,
}

/// Key change requested and not yet answered.
struct Asked {
    at: Instant,
    committer: SpeakerId,
    add: Vec<(SpeakerId, UserId, u64)>,
    remove: Vec<UserId>,
}

impl Call {
    pub fn new() -> Self {
        Self {
            since: Instant::now(),
            keyed: Vec::new(),
            waiting: Vec::new(),
            gone: Vec::new(),
            epoch: 0,
            asked: None,
            tickets: 0,
        }
    }

    pub fn wait(&mut self, speaker: SpeakerId, user: UserId, join: Vec<u8>, attempt: u32) {
        self.tickets += 1;
        self.waiting.push(Waiting { speaker, user, join, ticket: self.tickets, attempt });
    }

    pub fn is_empty(&self) -> bool {
        self.keyed.is_empty() && self.waiting.is_empty()
    }

    /// Removes those no longer in the group; `inside` says who is.
    pub fn retain(&mut self, inside: impl Fn(SpeakerId) -> bool) {
        let gone = &mut self.gone;
        self.keyed.retain(|(speaker, user)| {
            let keep = inside(*speaker);
            if !keep && !gone.contains(user) {
                gone.push(*user);
            }
            keep
        });
        self.waiting.retain(|w| inside(w.speaker));
        let first = self.keyed.first().map(|(speaker, _)| *speaker);
        if self.asked.as_ref().is_some_and(|a| Some(a.committer) != first) {
            self.asked = None;
        }
    }

    /// With nobody holding keys, the first person in line creates them. Then asks that person for
    /// whatever change is pending, one at a time.
    pub fn advance(&mut self, group: GroupId, out: &mut Outbox) {
        if self.keyed.is_empty() && !self.waiting.is_empty() {
            let first = self.waiting.remove(0);
            self.keyed.push((first.speaker, first.user));
            self.gone.clear();
            self.asked = None;
            self.epoch = 0;
            out.push((first.speaker, ServerMsg::CallStart { group, attempt: first.attempt }));
        }
        let Some(&(committer, _)) = self.keyed.first() else { return };
        if self.asked.is_some() || (self.waiting.is_empty() && self.gone.is_empty()) {
            return;
        }
        let add = self.waiting.iter().map(|w| Joiner { user: w.user, join: w.join.clone() }).collect();
        let remove = self.gone.clone();
        out.push((committer, ServerMsg::CallChange { group, epoch: self.epoch, add, remove: remove.clone() }));
        let add = self.waiting.iter().map(|w| (w.speaker, w.user, w.ticket)).collect();
        self.asked = Some(Asked { at: Instant::now(), committer, add, remove });
    }

    /// Answer from whoever was to make the change. Returns who was not accepted. An empty `commit`
    /// means there was nothing to change.
    #[allow(clippy::too_many_arguments)]
    pub fn answer(
        &mut self,
        speaker: SpeakerId,
        group: GroupId,
        epoch: u64,
        commit: Vec<u8>,
        welcome: Vec<u8>,
        refused: &[UserId],
        out: &mut Outbox,
    ) -> Vec<SpeakerId> {
        if epoch != self.epoch || self.asked.as_ref().is_none_or(|a| a.committer != speaker) {
            return Vec::new();
        }
        let Some(asked) = self.asked.take() else { return Vec::new() };
        self.gone.retain(|user| !asked.remove.contains(user));
        let changed = !commit.is_empty();
        if changed {
            self.epoch += 1;
            for &(to, _) in &self.keyed {
                out.push((to, ServerMsg::CallCommit { group, commit: commit.clone(), mine: to == speaker }));
            }
        }
        let mut rejected = Vec::new();
        for (to, user, ticket) in asked.add {
            let place = self.waiting.iter().position(|w| w.ticket == ticket);
            if changed && !refused.contains(&user) {
                match place {
                    Some(i) => {
                        self.waiting.remove(i);
                        self.keyed.push((to, user));
                        out.push((to, ServerMsg::CallWelcome { group, welcome: welcome.clone() }));
                    }
                    // Left before the change arrived: got into the keys and must be taken out.
                    None => self.gone.push(user),
                }
            } else if let Some(i) = place {
                self.waiting.remove(i);
                rejected.push(to);
            }
        }
        rejected
    }

    /// Who should have answered longer ago than this.
    pub fn stalled(&self, timeout: Duration) -> Option<SpeakerId> {
        self.asked.as_ref().filter(|a| a.at.elapsed() > timeout).map(|a| a.committer)
    }
}
