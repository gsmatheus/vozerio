//! Fila que reordena os quadros de uma pessoa e absorve a variação de atraso da rede.

use bytes::Bytes;
use std::collections::BTreeMap;

/// Quadros guardados antes de começar a tocar (60 ms).
const START_DEPTH: usize = 3;
/// Acima disto, descarta os mais antigos para o atraso não crescer (200 ms).
const MAX_DEPTH: usize = 10;
/// Quadros seguidos disfarçados antes de considerar que a fala parou.
const MAX_CONCEALED: u32 = 3;
/// Um salto maior que este na sequência reinicia a fila.
const MAX_JUMP: u32 = 250;

#[derive(Debug, PartialEq)]
pub enum Playout {
    Silence,
    Frame(Bytes),
    /// Faltou um quadro. `next` é o seguinte, se já chegou, e permite recuperar via FEC.
    Lost { next: Option<Bytes> },
}

#[derive(Default)]
pub struct Jitter {
    frames: BTreeMap<u32, Bytes>,
    next: u32,
    playing: bool,
    waited: usize,
    concealed: u32,
    started: bool,
}

impl Jitter {
    pub fn push(&mut self, seq: u32, data: Bytes) {
        if self.started {
            if seq < self.next {
                if self.playing && self.next - seq <= MAX_JUMP {
                    return; // chegou tarde
                }
                // Entre falas, ou muito atrás: quem fala recomeçou a contagem (voltou à chamada).
                *self = Self::default();
            } else if seq - self.next > MAX_JUMP {
                self.frames.clear();
                self.playing = false;
                self.next = seq;
            }
        }
        self.frames.insert(seq, data);
        if self.frames.len() > MAX_DEPTH {
            while self.frames.len() > START_DEPTH {
                self.frames.pop_first();
            }
            if let Some((&first, _)) = self.frames.first_key_value() {
                self.next = first;
            }
        }
    }

    /// Chamado uma vez a cada 20 ms de áudio tocado.
    pub fn pop(&mut self) -> Playout {
        if !self.playing {
            let Some((&first, _)) = self.frames.first_key_value() else {
                self.waited = 0;
                return Playout::Silence;
            };
            // Falas curtas não chegam a START_DEPTH; por isso a espera também tem limite.
            self.waited += 1;
            if self.frames.len() < START_DEPTH && self.waited <= START_DEPTH {
                return Playout::Silence;
            }
            self.playing = true;
            self.started = true;
            self.waited = 0;
            self.concealed = 0;
            self.next = first;
        }
        if let Some(data) = self.frames.remove(&self.next) {
            self.next += 1;
            self.concealed = 0;
            if data.is_empty() {
                self.playing = false; // fim do trecho de fala
                return Playout::Silence;
            }
            return Playout::Frame(data);
        }
        self.concealed += 1;
        if self.concealed > MAX_CONCEALED {
            self.playing = false;
            return Playout::Silence;
        }
        if self.frames.is_empty() {
            // Pode ser só atraso: espera o mesmo quadro.
            return Playout::Lost { next: None };
        }
        self.next += 1;
        let next = self.frames.get(&self.next).filter(|d| !d.is_empty()).cloned();
        Playout::Lost { next }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(n: u32) -> Bytes {
        Bytes::from(vec![n as u8 + 1])
    }

    #[test]
    fn reordena() {
        let mut j = Jitter::default();
        for n in [2, 0, 1] {
            j.push(n, frame(n));
        }
        for n in 0..3 {
            assert_eq!(j.pop(), Playout::Frame(frame(n)));
        }
    }

    #[test]
    fn perda_oferece_proximo_quadro() {
        let mut j = Jitter::default();
        for n in [0, 2, 3] {
            j.push(n, frame(n));
        }
        assert_eq!(j.pop(), Playout::Frame(frame(0)));
        assert_eq!(j.pop(), Playout::Lost { next: Some(frame(2)) });
        assert_eq!(j.pop(), Playout::Frame(frame(2)));
    }

    #[test]
    fn atraso_nao_perde_quadro() {
        let mut j = Jitter::default();
        (0..3).for_each(|n| j.push(n, frame(n)));
        (0..3).for_each(|_| _ = j.pop());
        assert_eq!(j.pop(), Playout::Lost { next: None });
        j.push(3, frame(3));
        assert_eq!(j.pop(), Playout::Frame(frame(3)));
    }

    #[test]
    fn fala_curta_toca_e_fim_silencia() {
        let mut j = Jitter::default();
        j.push(0, frame(0));
        j.push(1, Bytes::new());
        let out: Vec<_> = (0..8).map(|_| j.pop()).collect();
        assert_eq!(out.iter().filter(|p| **p == Playout::Frame(frame(0))).count(), 1);
        assert!(!out.iter().any(|p| matches!(p, Playout::Lost { .. })));
    }

    #[test]
    fn limita_atraso_e_ignora_atrasados() {
        let mut j = Jitter::default();
        (0..40).for_each(|n| j.push(n, frame(n)));
        assert!(j.frames.len() <= MAX_DEPTH);
        let Playout::Frame(first) = j.pop() else { panic!() };
        assert!(first[0] > 25);
        j.push(0, frame(0));
        assert!(!j.frames.contains_key(&0));
    }

    #[test]
    fn quem_volta_a_contar_do_zero_e_ouvido() {
        for spoken in [3, 1000] {
            let mut j = Jitter::default();
            (spoken..spoken + 3).for_each(|n| j.push(n, frame(n)));
            while j.pop() != Playout::Silence {}
            (0..3).for_each(|n| j.push(n, frame(n)));
            assert_eq!(j.pop(), Playout::Frame(frame(0)), "depois de {spoken} quadros");
        }
    }

    #[test]
    fn salto_grande_reinicia() {
        let mut j = Jitter::default();
        (0..3).for_each(|n| j.push(n, frame(n)));
        j.pop();
        (5000..5003).for_each(|n| j.push(n, Bytes::from_static(b"x")));
        assert_eq!(j.pop(), Playout::Frame(Bytes::from_static(b"x")));
    }
}
