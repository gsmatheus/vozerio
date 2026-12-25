//! Quem está nas chaves de cada chamada. O servidor não as conhece: só diz a quem já está nelas
//! quem entrou e quem saiu, e repassa o resultado na mesma ordem para todos.

use std::time::{Duration, Instant};
use vozerio_protocol::{GroupId, Joiner, ServerMsg, SpeakerId, UserId};

/// Mensagens a entregar, cada uma ao seu destino.
pub type Outbox = Vec<(SpeakerId, ServerMsg)>;

pub struct Call {
    pub since: Instant,
    /// Quem está nas chaves, na ordem em que entrou; a primeira pessoa faz as trocas.
    keyed: Vec<(SpeakerId, UserId)>,
    waiting: Vec<Waiting>,
    /// Quem saiu e ainda está nas chaves.
    gone: Vec<UserId>,
    epoch: u64,
    asked: Option<Asked>,
    tickets: u64,
}

struct Waiting {
    speaker: SpeakerId,
    user: UserId,
    join: Vec<u8>,
    /// Distingue um pedido novo de um antigo da mesma pessoa.
    ticket: u64,
    /// O número que a pessoa deu ao pedido.
    attempt: u32,
}

/// Troca de chaves pedida e ainda sem resposta.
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

    /// Tira quem não está mais no grupo; `inside` diz quem está.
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

    /// Sem ninguém nas chaves, a primeira pessoa da fila as cria. Depois, pede a ela a troca que
    /// estiver faltando, uma de cada vez.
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

    /// Resposta de quem ficou de fazer a troca. Devolve quem não foi aceito. `commit` vazio quer
    /// dizer que não havia o que mudar.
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
                    // Saiu antes de a troca chegar: entrou nas chaves e precisa sair delas.
                    None => self.gone.push(user),
                }
            } else if let Some(i) = place {
                self.waiting.remove(i);
                rejected.push(to);
            }
        }
        rejected
    }

    /// Quem devia ter respondido há mais tempo que isto.
    pub fn stalled(&self, timeout: Duration) -> Option<SpeakerId> {
        self.asked.as_ref().filter(|a| a.at.elapsed() > timeout).map(|a| a.committer)
    }
}
