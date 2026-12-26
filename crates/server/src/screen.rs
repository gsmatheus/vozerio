//! Relays shared screens and remote input, without being able to read them.
//!
//! Each frame and each batch of input is a stream of its own, and streams are read in the order they
//! were opened. A frame only makes sense after the ones before it, so whoever falls behind is skipped
//! until the next whole frame instead of piling up delay.

use crate::{Session, limits::RateLimit};
use anyhow::Result;
use bytes::Bytes;
use quinn::{Connection, VarInt};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};
use tokio::{
    sync::mpsc,
    task::JoinSet,
    time::{sleep, timeout},
};
use vozerio_protocol::*;

/// Streams a person who shares or controls may have open at once.
pub const STREAMS: VarInt = VarInt::from_u32(32);
/// Frames waiting for one viewer: a quarter of a second.
const PENDING_FRAMES: usize = 8;
const PENDING_INPUT: usize = 256;
/// 30 Mbit/s over time; a whole frame may go over it for a moment.
const FRAME_BYTES_PER_SEC: f64 = 30e6 / 8.0;
const INPUT_PER_SEC: f64 = 250.0;
/// Whole frames are big: nobody makes the owner send them more often than this.
const KEYFRAME_EVERY: Duration = Duration::from_secs(1);
/// Input that does not leave in this time means the owner's connection is gone.
const INPUT_TIMEOUT: Duration = Duration::from_secs(1);

/// What is on its way to one person.
pub struct Lane {
    frames: mpsc::Sender<Bytes>,
    input: mpsc::Sender<Bytes>,
    /// Missed a frame: nothing makes sense until a whole one.
    behind: AtomicBool,
    /// When this person was last asked for a whole frame of their screen.
    asked: Mutex<Option<Instant>>,
}

pub struct Packets {
    frames: mpsc::Receiver<Bytes>,
    input: mpsc::Receiver<Bytes>,
}

impl Lane {
    pub fn new() -> (Arc<Self>, Packets) {
        let (frames, frames_rx) = mpsc::channel(PENDING_FRAMES);
        let (input, input_rx) = mpsc::channel(PENDING_INPUT);
        let lane = Self { frames, input, behind: AtomicBool::new(true), asked: Mutex::default() };
        (Arc::new(lane), Packets { frames: frames_rx, input: input_rx })
    }

    pub fn needs_keyframe(&self) {
        self.behind.store(true, Relaxed);
    }

    fn frame(&self, packet: &Bytes) {
        if packet[0] != PACKET_KEYFRAME && self.behind.load(Relaxed) {
            return;
        }
        self.behind.store(self.frames.try_send(packet.clone()).is_err(), Relaxed);
    }

    /// Behind, and with nothing left of what caused it.
    fn ready_to_catch_up(&self) -> bool {
        self.behind.load(Relaxed) && self.frames.capacity() == PENDING_FRAMES
    }
}

struct Shown {
    owner: Arc<Lane>,
    events: mpsc::Sender<ServerMsg>,
    viewers: Vec<Arc<Lane>>,
}

/// Kept outside the hub's main lock, like the voice routes.
#[derive(Default)]
pub struct Screens(RwLock<Routes>);

#[derive(Default)]
struct Routes {
    shown: HashMap<SpeakerId, Shown>,
    /// From who controls to the owner of the screen.
    controls: HashMap<SpeakerId, Arc<Lane>>,
}

/// The connection of someone showing their screen to this group.
pub fn owner(sessions: &BTreeMap<SpeakerId, Session>, group: GroupId, user: &UserId) -> Option<SpeakerId> {
    let shown = |s: &Session| s.user == *user && s.sharing == Some(group) && s.group == Some(group);
    sessions.iter().find(|(_, s)| shown(s)).map(|(id, _)| *id)
}

/// Ends whatever no longer holds: a screen outside its call, watching a screen that is gone and
/// permission for someone who is not watching.
pub fn settle(sessions: &mut BTreeMap<SpeakerId, Session>) {
    for s in sessions.values_mut().filter(|s| s.sharing.is_some() && s.sharing != s.group) {
        s.sharing = None;
    }
    let shown: HashMap<UserId, GroupId> = sessions.values().filter_map(|s| Some((s.user, s.sharing?))).collect();
    let mut watching = HashMap::new();
    for s in sessions.values_mut() {
        s.watching = s.watching.filter(|t| *t != s.user && s.group.is_some() && shown.get(t) == s.group.as_ref());
        s.asking = s.asking.filter(|_| s.watching.is_some());
        watching.insert(s.user, s.watching);
    }
    for s in sessions.values_mut() {
        s.control = s.control.filter(|c| s.sharing.is_some() && watching.get(&c.user) == Some(&Some(s.user)));
        s.hold = s.hold.filter(|_| s.control.is_some());
    }
}

impl Screens {
    pub fn rebuild(&self, sessions: &BTreeMap<SpeakerId, Session>) {
        let mut routes = Routes::default();
        for (id, s) in sessions.iter().filter(|(_, s)| s.sharing.is_some()) {
            let viewers = sessions.iter().filter(|(_, v)| v.watching == Some(s.user));
            if let Some(control) = s.control
                && let Some((controller, _)) = viewers.clone().find(|(_, v)| v.user == control.user)
            {
                routes.controls.insert(*controller, s.lane.clone());
            }
            let viewers = viewers.map(|(_, v)| v.lane.clone()).collect();
            routes.shown.insert(*id, Shown { owner: s.lane.clone(), events: s.events.clone(), viewers });
        }
        *self.0.write().unwrap() = routes;
    }

    /// Asks the owners for a whole frame when someone watching needs one.
    pub fn ask_keyframes(&self) {
        for shown in self.0.read().unwrap().shown.values() {
            let mut asked = shown.owner.asked.lock().unwrap();
            if asked.is_none_or(|t| t.elapsed() > KEYFRAME_EVERY)
                && shown.viewers.iter().any(|v| v.ready_to_catch_up())
                && shown.events.try_send(ServerMsg::KeyframeWanted).is_ok()
            {
                *asked = Some(Instant::now());
            }
        }
    }

    fn may_send(&self, speaker: SpeakerId) -> bool {
        let routes = self.0.read().unwrap();
        routes.shown.contains_key(&speaker) || routes.controls.contains_key(&speaker)
    }

    fn show(&self, speaker: SpeakerId, packet: &Bytes) {
        if let Some(shown) = self.0.read().unwrap().shown.get(&speaker) {
            shown.viewers.iter().for_each(|v| v.frame(packet));
        }
    }

    fn controlled_by(&self, speaker: SpeakerId) -> Option<Arc<Lane>> {
        self.0.read().unwrap().controls.get(&speaker).cloned()
    }
}

/// Reads what one person sends. Errors on a stream lose that packet, not the connection.
pub async fn receive(screens: &Screens, speaker: SpeakerId, conn: &Connection) -> Result<()> {
    let mut bytes = RateLimit::new(FRAME_BYTES_PER_SEC, MAX_FRAME_BYTES as f64);
    let mut inputs = RateLimit::new(INPUT_PER_SEC, INPUT_PER_SEC);
    loop {
        let mut stream = conn.accept_uni().await?;
        if !screens.may_send(speaker) {
            let _ = stream.stop(0u8.into());
            continue;
        }
        let Ok(packet) = stream.read_to_end(MAX_FRAME_BYTES).await else { continue };
        let packet = Bytes::from(packet);
        // Going too fast makes the sender wait, by leaving their next stream unread.
        let wait = match packet.first() {
            Some(&(PACKET_FRAME | PACKET_KEYFRAME)) => {
                screens.show(speaker, &packet);
                bytes.spend(packet.len() as f64)
            }
            Some(&PACKET_INPUT) if packet.len() <= MAX_INPUT_BYTES => {
                // Input is never skipped, or a key could stay down.
                if let Some(owner) = screens.controlled_by(speaker) {
                    let _ = timeout(INPUT_TIMEOUT, owner.input.send(packet)).await;
                }
                inputs.spend(1.0)
            }
            _ => inputs.spend(1.0),
        };
        if !wait.is_zero() {
            sleep(wait).await;
        }
    }
}

/// Sends one person what is waiting for them: input first, and only a few frames on the way.
pub async fn send(conn: &Connection, mut packets: Packets) -> Result<()> {
    let mut on_the_way = JoinSet::new();
    loop {
        let room = on_the_way.len() < frames_on_the_way(conn.rtt());
        tokio::select! {
            biased;
            Some(packet) = packets.input.recv() => {
                let mut stream = conn.open_uni().await?;
                stream.set_priority(1)?;
                stream.write_all(&packet).await?;
                stream.finish()?;
            }
            Some(_) = on_the_way.join_next() => {}
            Some(packet) = packets.frames.recv(), if room => {
                // Opened here, so the order is kept; written apart, so input does not wait for it.
                let mut stream = conn.open_uni().await?;
                on_the_way.spawn(async move {
                    stream.set_priority(-1)?;
                    stream.write_all(&packet).await?;
                    stream.finish()?;
                    stream.stopped().await?;
                    anyhow::Ok(())
                });
            }
            else => return Ok(()),
        }
    }
}
