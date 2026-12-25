//! Em qual chamada a pessoa está e quais chaves valem agora.
//!
//! Só um pedido da própria pessoa cria uma chamada aqui; o servidor apenas confirma ou recusa. A
//! chamada pedida tem chaves à parte até ser confirmada, então nunca se mistura com a atual.

use crate::e2ee::{Call, Media};
use anyhow::Result;
use std::sync::{Arc, Mutex};
use vozerio_protocol::GroupId;

#[derive(Default)]
pub struct Keys {
    /// Confirmada pelo servidor.
    active: Option<Call>,
    /// As chaves de quadro de `active`: as únicas que cifram e abrem som.
    media: Arc<Mutex<Media>>,
    /// Pedida e ainda sem confirmação.
    pending: Option<(Call, Media)>,
    /// Pedido feito enquanto outro esperava resposta: um de cada vez.
    next: Option<GroupId>,
    /// Quantos pedidos já foram feitos nesta conexão.
    attempts: u32,
}

impl Keys {
    pub fn media(&self) -> Arc<Mutex<Media>> {
        self.media.clone()
    }

    pub fn active(&self) -> Option<&Call> {
        self.active.as_ref()
    }

    /// O último grupo que a pessoa pediu: é para onde voltar depois de uma queda.
    pub fn wanted(&self) -> Option<GroupId> {
        let pending = self.pending.as_ref().map(|(call, _)| call.group);
        self.next.or(pending).or(self.active.as_ref().map(|c| c.group))
    }

    /// O grupo que ainda espera confirmação ou chaves.
    pub fn unready(&self) -> Option<GroupId> {
        let pending = self.pending.as_ref().map(|(call, _)| call.group);
        pending.or_else(|| self.active.as_ref().filter(|c| !c.is_ready()).map(|c| c.group))
    }

    /// A pessoa pediu este grupo. `true`: é para preparar a chamada e pedir a entrada agora.
    pub fn want(&mut self, group: GroupId) -> bool {
        if let Some((call, _)) = &self.pending {
            self.next = (call.group != group).then_some(group);
            return false;
        }
        self.next = None;
        self.active.as_ref().is_none_or(|c| c.group != group)
    }

    /// Guarda a chamada pedida e devolve o número do pedido.
    pub fn begin(&mut self, mut call: Call) -> u32 {
        self.attempts += 1;
        call.attempt = self.attempts;
        self.pending = Some((call, Media::default()));
        self.attempts
    }

    /// O pedido que esperava a vez, quando o anterior já foi respondido.
    pub fn take_next(&mut self) -> Option<GroupId> {
        if self.pending.is_some() {
            return None;
        }
        self.next.take()
    }

    /// O servidor disse em qual grupo a pessoa está.
    pub fn confirm(&mut self, current: Option<GroupId>) {
        if let Some((call, media)) = self.pending.take_if(|(call, _)| Some(call.group) == current) {
            self.active = Some(call);
            *self.media.lock().unwrap() = media;
        } else if let Some(call) = self.active.take_if(|c| Some(c.group) != current) {
            self.media.lock().unwrap().clear();
            // Sem chaves ainda, pode ser só um estado atrasado: a confirmação pode vir depois.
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

    /// Aplica uma mensagem de chaves à chamada daquele grupo, se ainda for do interesse.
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
        Call::new(&SigningKey::from_bytes(&[n; 32]), "Ana", group, "servidor/CODIGO", &[1; 16]).unwrap()
    }

    /// Pede o grupo como o cliente faz.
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
    fn o_servidor_nao_cria_chamada() {
        let mut keys = Keys::default();
        keys.confirm(Some(7));
        keys.refused(7);
        assert!(keys.step(7, |c| c.start()).is_none());
        assert_eq!((active(&keys), keys.wanted()), (None, None));
    }

    #[test]
    fn trocas_rapidas_sao_feitas_uma_de_cada_vez() {
        let mut keys = Keys::default();
        assert!(enter(&mut keys, 1));
        keys.confirm(Some(1));
        assert!(enter(&mut keys, 2));
        assert!(!enter(&mut keys, 3), "espera a resposta do 2");
        assert_eq!((active(&keys), keys.wanted(), keys.take_next()), (Some(1), Some(3), None));
        keys.confirm(Some(2));
        assert_eq!((active(&keys), keys.take_next()), (Some(2), Some(3)));
        assert!(enter(&mut keys, 3));
        keys.refused(3);
        assert_eq!((active(&keys), keys.wanted()), (Some(2), Some(2)));
    }

    #[test]
    fn cada_pedido_tem_um_numero() {
        let mut keys = Keys::default();
        let first = keys.begin(call(1, 1).0);
        keys.clear();
        let second = keys.begin(call(1, 1).0);
        assert!(first != second, "um CallStart do pedido antigo não serve para o novo");
        // Voltar a esperar pelo mesmo pedido não troca o número.
        keys.confirm(Some(1));
        keys.confirm(None);
        assert_eq!(keys.pending.map(|(c, _)| c.attempt), Some(second));
    }

    #[test]
    fn estado_atrasado_nao_perde_o_pedido() {
        let mut keys = Keys::default();
        enter(&mut keys, 1);
        // Chegam fora de hora o estado de antes de sair e o de depois.
        keys.confirm(Some(1));
        keys.confirm(None);
        assert_eq!((active(&keys), keys.wanted()), (None, Some(1)));
        keys.confirm(Some(1));
        assert_eq!(active(&keys), Some(1));
    }

    #[test]
    fn a_chamada_pedida_nao_mexe_no_som_da_atual() {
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
            let sealed = media.lock().unwrap().seal(&[&seq.to_be_bytes()[..], b"voz"].concat())?;
            Some([&[0; 4][..], &sealed].concat())
        };
        enter(&mut keys, 2);
        keys.step(2, |c| c.start()).unwrap().unwrap();
        assert!(heard.open(&frame(&keys, 1).unwrap()).is_some(), "continua com as chaves do 1");
        keys.confirm(Some(2));
        assert!(heard.open(&frame(&keys, 2).unwrap()).is_none(), "agora são as do 2");
        keys.confirm(None);
        assert!(frame(&keys, 3).is_none());
    }
}
