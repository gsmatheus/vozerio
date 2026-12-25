//! Queue that reorders one person's frames and absorbs network delay variation.

use bytes::Bytes;
use std::collections::BTreeMap;

/// Frames buffered before playback starts (60 ms).
const START_DEPTH: usize = 3;
/// Above this, drops the oldest ones so delay doesn't grow (200 ms).
const MAX_DEPTH: usize = 10;
/// Consecutive frames concealed before deciding the speech has stopped.
const MAX_CONCEALED: u32 = 3;
/// A jump in the sequence larger than this resets the queue.
const MAX_JUMP: u32 = 250;

#[derive(Debug, PartialEq)]
pub enum Playout {
    Silence,
    Frame(Bytes),
    /// A frame is missing. `next` is the one after it, if it has arrived, and allows FEC recovery.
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
                    return; // arrived late
                }
                // Between stretches of speech, or far behind: the speaker restarted counting (rejoined).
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

    /// Called once per 20 ms of audio played.
    pub fn pop(&mut self) -> Playout {
        if !self.playing {
            let Some((&first, _)) = self.frames.first_key_value() else {
                self.waited = 0;
                return Playout::Silence;
            };
            // Short utterances never reach START_DEPTH, so the wait is bounded too.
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
                self.playing = false; // end of the stretch of speech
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
            // May just be delay: wait for the same frame.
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
    fn reorders() {
        let mut j = Jitter::default();
        for n in [2, 0, 1] {
            j.push(n, frame(n));
        }
        for n in 0..3 {
            assert_eq!(j.pop(), Playout::Frame(frame(n)));
        }
    }

    #[test]
    fn loss_offers_the_next_frame() {
        let mut j = Jitter::default();
        for n in [0, 2, 3] {
            j.push(n, frame(n));
        }
        assert_eq!(j.pop(), Playout::Frame(frame(0)));
        assert_eq!(j.pop(), Playout::Lost { next: Some(frame(2)) });
        assert_eq!(j.pop(), Playout::Frame(frame(2)));
    }

    #[test]
    fn delay_does_not_lose_a_frame() {
        let mut j = Jitter::default();
        (0..3).for_each(|n| j.push(n, frame(n)));
        (0..3).for_each(|_| _ = j.pop());
        assert_eq!(j.pop(), Playout::Lost { next: None });
        j.push(3, frame(3));
        assert_eq!(j.pop(), Playout::Frame(frame(3)));
    }

    #[test]
    fn short_speech_plays_and_end_goes_silent() {
        let mut j = Jitter::default();
        j.push(0, frame(0));
        j.push(1, Bytes::new());
        let out: Vec<_> = (0..8).map(|_| j.pop()).collect();
        assert_eq!(out.iter().filter(|p| **p == Playout::Frame(frame(0))).count(), 1);
        assert!(!out.iter().any(|p| matches!(p, Playout::Lost { .. })));
    }

    #[test]
    fn caps_delay_and_ignores_late_frames() {
        let mut j = Jitter::default();
        (0..40).for_each(|n| j.push(n, frame(n)));
        assert!(j.frames.len() <= MAX_DEPTH);
        let Playout::Frame(first) = j.pop() else { panic!() };
        assert!(first[0] > 25);
        j.push(0, frame(0));
        assert!(!j.frames.contains_key(&0));
    }

    #[test]
    fn speaker_who_restarts_from_zero_is_heard() {
        for spoken in [3, 1000] {
            let mut j = Jitter::default();
            (spoken..spoken + 3).for_each(|n| j.push(n, frame(n)));
            while j.pop() != Playout::Silence {}
            (0..3).for_each(|n| j.push(n, frame(n)));
            assert_eq!(j.pop(), Playout::Frame(frame(0)), "after {spoken} frames");
        }
    }

    #[test]
    fn large_jump_resets() {
        let mut j = Jitter::default();
        (0..3).for_each(|n| j.push(n, frame(n)));
        j.pop();
        (5000..5003).for_each(|n| j.push(n, Bytes::from_static(b"x")));
        assert_eq!(j.pop(), Playout::Frame(Bytes::from_static(b"x")));
    }
}
