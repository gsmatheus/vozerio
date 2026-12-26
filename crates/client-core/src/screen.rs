//! Showing the screen, watching someone's and using their mouse and keyboard, up to the pixels.
//!
//! Capturing, showing and moving the mouse happen on threads of their own, which wait here for their
//! turn. Everything is dropped when the call ends or the connection falls: nobody comes back from a
//! drop still showing the screen or being controlled.

use crate::e2ee::Media;
use quinn::Connection;
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    sync::{Arc, Condvar, Mutex, MutexGuard},
    time::{Duration, Instant},
};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use vozerio_protocol::*;

/// Frames received and not shown yet; past this the viewer is too slow and skips ahead.
const PENDING_FRAMES: usize = 8;
/// Input received and not played yet; past this something is wrong and control ends.
const PENDING_INPUT: usize = 512;
const ASK_EVERY: Duration = Duration::from_secs(1);
/// While something is held down on the other computer, it hears from us at least this often.
const STILL_HERE: Duration = Duration::from_millis(500);
/// Nothing stays down for longer than this without news from who is holding it: their app or their
/// connection is gone, and the server takes much longer to notice.
const SILENCE: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Button {
    Left,
    Right,
    Middle,
}

/// A key by what it means, not by where it is: the two keyboards may have different layouts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Key {
    Char(char),
    Function(u8),
    Enter,
    Tab,
    Space,
    Escape,
    Backspace,
    Delete,
    Insert,
    Home,
    End,
    PageUp,
    PageDown,
    Left,
    Right,
    Up,
    Down,
    Ctrl,
    Shift,
    Alt,
    Super,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Action {
    /// From 0 to 65535 along each side of the screen, whatever its size.
    Move { x: u16, y: u16 },
    Button { button: Button, down: bool },
    /// Steps of the wheel: right and up are positive.
    Wheel { x: i16, y: i16 },
    Key { key: Key, down: bool },
    /// Text already composed, accents included.
    Text(String),
}

/// What a thread waiting here should do next.
#[derive(Debug, PartialEq)]
pub enum Turn<T> {
    Go(T),
    /// Nothing within the time given.
    Wait,
    /// It is over: the thread ends.
    Stopped,
}

/// A frame as the encoder made it.
#[derive(Debug, PartialEq)]
pub struct Frame {
    /// Can be shown without the ones before it.
    pub whole: bool,
    pub data: Vec<u8>,
}

/// What the person wants, for the network to tell the server.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Wish {
    pub sharing: bool,
    pub watching: Option<UserId>,
    pub allowed: Option<Control>,
    /// Why that permission is not answering right now.
    pub hold: Option<Hold>,
    /// Grows each time a whole frame is missing.
    asks: u32,
}

impl Wish {
    /// What to say to go from what the server knows to this.
    pub fn news(&self, told: &Self) -> Vec<ClientMsg> {
        let mut out = Vec::new();
        if self.sharing != told.sharing {
            out.push(ClientMsg::ShareScreen(self.sharing));
        }
        if self.watching != told.watching || (self.asks != told.asks && self.watching.is_some()) {
            out.push(ClientMsg::Watch(self.watching));
        }
        // Without sharing, the server has already dropped the permission.
        if self.sharing && self.allowed != told.allowed {
            out.push(ClientMsg::AllowControl(self.allowed));
        }
        // A new permission starts with nothing holding it.
        let holding = told.hold.filter(|_| self.allowed == told.allowed);
        if self.allowed.is_some() && self.hold != holding {
            out.push(ClientMsg::HoldControl(self.hold));
        }
        out
    }
}

/// Where frames go out, and what encrypts them.
type Link = (UnboundedSender<Vec<u8>>, Arc<Mutex<Media>>);

#[derive(Default)]
struct State {
    wish: Wish,
    /// Numbers of the latest share and watch: a thread left from an earlier one stops.
    share_run: u32,
    watch_run: u32,

    /// To the connection, with the keys to encrypt with.
    link: Option<Link>,
    /// Frames sent and not confirmed, and how many there may be.
    on_the_way: usize,
    room: usize,
    whole_wanted: bool,

    /// The server already showed the permission given: if it goes away, it is over.
    allowed_seen: bool,
    input: VecDeque<Action>,
    /// Number of the last batch of input; a gap may have hidden a key going up.
    last_input: Option<u64>,
    /// Keys and buttons already pressed on this computer by who controls it.
    held: Vec<Action>,
    heard_at: Option<Instant>,

    frames: VecDeque<Frame>,
    /// Number of the last frame taken in; `None` while waiting for a whole one.
    last_frame: Option<u64>,
    asked_at: Option<Instant>,
    /// Permission to control the screen being watched.
    grant: Option<u64>,
    /// What this side is holding down over there.
    holding: Vec<Action>,
}

impl State {
    /// Takes back the mouse and keyboard and lets go of whatever was being held.
    fn end_control(&mut self) {
        self.wish.allowed = None;
        self.wish.hold = None;
        self.allowed_seen = false;
        self.last_input = None;
        self.input = self.held.drain(..).collect();
    }

    fn take_input(&mut self, number: u64, actions: Vec<Action>) {
        self.heard_at = Some(Instant::now());
        // What was held has already been let go of; nothing from before the pause comes back.
        if self.wish.hold == Some(Hold::OwnerActive) {
            self.last_input = Some(number);
            return;
        }
        if self.input.len() + actions.len() > PENDING_INPUT {
            tracing::warn!("too much input waiting: control ended");
            return self.end_control();
        }
        if self.last_input.is_some_and(|last| number != last + 1) {
            let mut down = self.held.clone();
            self.input.iter().for_each(|a| hold(&mut down, a));
            self.input.extend(down);
        }
        self.last_input = Some(number);
        self.input.extend(actions);
    }

    fn stop_sharing(&mut self) {
        self.end_control();
        self.wish.sharing = false;
        self.whole_wanted = false;
    }

    fn stop_watching(&mut self) {
        self.wish.watching = None;
        self.grant = None;
        self.frames.clear();
        self.last_frame = None;
        self.asked_at = None;
    }

    fn lost_frames(&mut self) {
        self.frames.clear();
        self.last_frame = None;
        if self.asked_at.is_none_or(|t| t.elapsed() > ASK_EVERY) {
            self.asked_at = Some(Instant::now());
            self.wish.asks += 1;
        }
    }

    /// Encrypts and queues in one go: the order of the numbers is the order of the streams.
    fn send(&self, kind: u8, target: Option<&UserId>, body: &[u8], max: usize) -> bool {
        let Some((link, media)) = &self.link else { return false };
        let sealed = media.lock().unwrap().seal_packet(kind, target, body);
        sealed.is_some_and(|p| p.len() <= max && link.send(p).is_ok())
    }
}

#[derive(Default)]
pub struct Screen {
    state: Mutex<State>,
    changed: Condvar,
}

impl Screen {
    fn change<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        let result = f(&mut self.state.lock().unwrap());
        self.changed.notify_all();
        result
    }

    /// Asks `f` again on every change, until it has an answer or the time is up.
    fn wait<T>(&self, limit: Duration, mut f: impl FnMut(&mut State) -> Turn<T>) -> Turn<T> {
        let until = Instant::now() + limit;
        let mut state: MutexGuard<State> = self.state.lock().unwrap();
        loop {
            let turn = f(&mut state);
            let left = until.saturating_duration_since(Instant::now());
            if !matches!(turn, Turn::Wait) || left.is_zero() {
                return turn;
            }
            state = self.changed.wait_timeout(state, left).unwrap().0;
        }
    }

    pub(crate) fn wish(&self) -> Wish {
        self.state.lock().unwrap().wish
    }

    // Who shows the screen.

    /// Returns the number to wait for turns with.
    pub(crate) fn share(&self) -> u32 {
        self.change(|s| {
            s.stop_sharing();
            s.wish.sharing = true;
            s.share_run += 1;
            s.share_run
        })
    }

    pub(crate) fn stop_sharing(&self) {
        self.change(State::stop_sharing);
    }

    /// Only one person at a time, and only until `None`, the end of the share or their leaving.
    pub(crate) fn allow(&self, user: Option<UserId>) -> anyhow::Result<()> {
        let mut grant = [0; 8];
        getrandom::fill(&mut grant).map_err(|e| anyhow::anyhow!("random generator: {e}"))?;
        self.change(|s| {
            s.end_control();
            let control = user.map(|user| Control { user, grant: u64::from_be_bytes(grant) });
            s.wish.allowed = control.filter(|_| s.wish.sharing);
        });
        Ok(())
    }

    /// It ends by itself when the call does.
    pub fn sharing(&self) -> bool {
        self.wish().sharing
    }

    pub fn watching(&self) -> bool {
        self.wish().watching.is_some()
    }

    /// Who may use this computer's mouse and keyboard, and why they do not answer right now.
    pub fn lent(&self) -> Option<(UserId, Option<Hold>)> {
        let wish = self.wish();
        wish.allowed.map(|a| (a.user, wish.hold))
    }

    /// While the owner uses the mouse, what the other person does is thrown away.
    pub(crate) fn hold(&self, why: Option<Hold>) -> bool {
        self.change(|s| {
            let why = why.filter(|_| s.wish.allowed.is_some());
            let news = s.wish.hold != why;
            if news && why == Some(Hold::OwnerActive) {
                s.input = s.held.drain(..).collect();
            }
            s.wish.hold = why;
            news
        })
    }

    /// Waits until there is room for one more frame. `Go(true)`: it has to be a whole one.
    /// Capture only after this, so that what is sent is what the screen shows now.
    pub fn frame_turn(&self, run: u32, limit: Duration) -> Turn<bool> {
        self.wait(limit, |s| {
            if !s.wish.sharing || s.share_run != run {
                Turn::Stopped
            } else if s.link.is_some() && s.on_the_way < s.room {
                Turn::Go(s.whole_wanted)
            } else {
                Turn::Wait
            }
        })
    }

    pub fn send_frame(&self, run: u32, frame: &Frame) {
        self.change(|s| {
            if !s.wish.sharing || s.share_run != run {
                return;
            }
            let kind = if frame.whole { PACKET_KEYFRAME } else { PACKET_FRAME };
            if s.send(kind, None, &frame.data, MAX_FRAME_BYTES) {
                s.on_the_way += 1;
                s.whole_wanted &= !frame.whole;
            } else {
                // The next ones would be of no use without this one.
                s.whole_wanted = true;
            }
        });
    }

    /// The next thing to do with this computer's mouse and keyboard. After the end it still hands
    /// over the keys to let go of, so call it until `Stopped`.
    pub fn next_action(&self, run: u32, limit: Duration) -> Turn<Action> {
        self.wait(limit, |s| {
            if s.input.is_empty() && s.heard_at.is_some_and(|t| t.elapsed() > SILENCE) {
                s.input = s.held.drain(..).collect();
            }
            match s.input.pop_front() {
                Some(action) => {
                    hold(&mut s.held, &action);
                    Turn::Go(action)
                }
                None if !s.wish.sharing || s.share_run != run => Turn::Stopped,
                None => Turn::Wait,
            }
        })
    }

    // Who watches.

    /// Returns the number to wait for frames with.
    pub(crate) fn watch(&self, user: Option<UserId>) -> u32 {
        self.change(|s| {
            s.stop_watching();
            s.wish.watching = user;
            s.watch_run += 1;
            s.watch_run
        })
    }

    pub fn next_frame(&self, run: u32, limit: Duration) -> Turn<Frame> {
        self.wait(limit, |s| {
            if s.wish.watching.is_none() || s.watch_run != run {
                return Turn::Stopped;
            }
            s.frames.pop_front().map_or(Turn::Wait, Turn::Go)
        })
    }

    /// The decoder could not use a frame.
    pub fn frame_failed(&self, run: u32) {
        self.change(|s| {
            if s.watch_run == run {
                s.lost_frames();
            }
        });
    }

    pub fn can_control(&self) -> bool {
        self.state.lock().unwrap().grant.is_some()
    }

    /// `false`: there is no permission, or it did not fit in one packet.
    pub fn control(&self, actions: &[Action]) -> bool {
        let mut state = self.state.lock().unwrap();
        let (Some(owner), Some(grant)) = (state.wish.watching, state.grant) else {
            state.holding.clear();
            return false;
        };
        let Ok(body) = postcard::to_stdvec(&(grant, actions)) else { return false };
        actions.iter().for_each(|a| hold(&mut state.holding, a));
        state.send(PACKET_INPUT, Some(&owner), &body, MAX_INPUT_BYTES)
    }

    /// An empty batch, for as long as something is down, tells the owner we are still there.
    async fn keep_holding(&self) {
        loop {
            tokio::time::sleep(STILL_HERE).await;
            let holding = !self.state.lock().unwrap().holding.is_empty();
            if holding {
                self.control(&[]);
            }
        }
    }

    // The network.

    /// Out of the call: nothing goes on.
    pub(crate) fn leave(&self) {
        let idle = {
            let s = self.state.lock().unwrap();
            !s.wish.sharing && s.wish.watching.is_none()
        };
        if !idle {
            self.change(|s| {
                s.stop_sharing();
                s.stop_watching();
            });
        }
    }

    pub(crate) fn whole_wanted(&self) {
        self.change(|s| s.whole_wanted = true);
    }

    /// The server found nobody to give the permission to.
    pub(crate) fn permission_refused(&self) {
        self.change(State::end_control);
    }

    /// Follows who is in the call and what each one is showing.
    pub(crate) fn follow(&self, me: &UserId, people: &[Participant]) {
        let person = |user: &UserId| people.iter().find(|p| p.user == *user);
        self.change(|s| {
            if let Some(allowed) = s.wish.allowed {
                let confirmed = person(me).and_then(|p| p.control) == Some(allowed);
                if person(&allowed.user).is_none() || (s.allowed_seen && !confirmed) {
                    s.end_control();
                }
                s.allowed_seen |= confirmed;
            }
            if let Some(owner) = s.wish.watching {
                match person(&owner).filter(|p| p.sharing) {
                    Some(p) => s.grant = p.control.filter(|c| c.user == *me).map(|c| c.grant),
                    None => s.stop_watching(),
                }
            }
        });
    }

    fn receive(&self, packet: &[u8], me: &UserId, media: &Mutex<Media>) {
        let Some(opened) = media.lock().unwrap().open_packet(packet, me) else { return };
        self.change(|s| match packet[0] {
            PACKET_INPUT => {
                // The server also checks this, but it is not who decides.
                let Some(allowed) = s.wish.allowed.filter(|c| c.user == opened.user) else { return };
                let Ok((grant, actions)) = postcard::from_bytes::<(u64, Vec<Action>)>(&opened.body) else { return };
                if grant == allowed.grant {
                    s.take_input(opened.number, actions);
                }
            }
            kind if s.wish.watching == Some(opened.user) => {
                let whole = kind == PACKET_KEYFRAME;
                if whole {
                    s.frames.clear();
                } else if s.last_frame != Some(opened.number.wrapping_sub(1)) || s.frames.len() >= PENDING_FRAMES {
                    return s.lost_frames();
                }
                s.last_frame = Some(opened.number);
                s.frames.push_back(Frame { whole, data: opened.body });
            }
            _ => {}
        });
    }

    /// Carries packets both ways for as long as the connection lives.
    pub(crate) async fn carry(self: Arc<Self>, conn: Connection, me: UserId, media: Arc<Mutex<Media>>) {
        let (link, packets) = unbounded_channel();
        self.change(|s| {
            s.link = Some((link, media.clone()));
            s.on_the_way = 0;
            s.room = frames_on_the_way(conn.rtt());
        });
        let incoming = async {
            while let Ok(mut stream) = conn.accept_uni().await {
                // A stream that failed is a frame less, which the next one gives away.
                if let Ok(packet) = stream.read_to_end(MAX_FRAME_BYTES).await
                    && !packet.is_empty()
                {
                    self.receive(&packet, &me, &media);
                }
            }
        };
        let carried = async { tokio::join!(incoming, self.clone().send_packets(&conn, packets)) };
        tokio::select! {
            _ = carried => {}
            _ = self.keep_holding() => {}
        }
    }

    async fn send_packets(self: Arc<Self>, conn: &Connection, mut packets: UnboundedReceiver<Vec<u8>>) {
        while let Some(packet) = packets.recv().await {
            // Opened here, so the order is kept.
            let Ok(mut stream) = conn.open_uni().await else { return };
            let is_frame = packet[0] != PACKET_INPUT;
            let _ = stream.set_priority(if is_frame { -1 } else { 1 });
            let (screen, conn) = (self.clone(), conn.clone());
            tokio::spawn(async move {
                if stream.write_all(&packet).await.is_ok() && stream.finish().is_ok() && is_frame {
                    let _ = stream.stopped().await;
                }
                if is_frame {
                    screen.change(|s| {
                        s.on_the_way = s.on_the_way.saturating_sub(1);
                        s.room = frames_on_the_way(conn.rtt());
                    });
                }
            });
        }
    }

    pub(crate) fn unlink(&self) {
        self.change(|s| {
            s.link = None;
            s.stop_sharing();
            s.stop_watching();
        });
    }
}

/// Keeps, for each key or button down, what lets go of it.
fn hold(held: &mut Vec<Action>, action: &Action) {
    let (release, down) = match *action {
        Action::Button { button, down } => (Action::Button { button, down: false }, down),
        Action::Key { key, down } => (Action::Key { key, down: false }, down),
        _ => return,
    };
    held.retain(|h| *h != release);
    if down {
        held.push(release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(down: bool) -> Action {
        Action::Key { key: Key::Shift, down }
    }

    fn played(screen: &Screen, run: u32) -> Vec<Action> {
        std::iter::from_fn(|| match screen.next_action(run, Duration::ZERO) {
            Turn::Go(action) => Some(action),
            _ => None,
        })
        .collect()
    }

    #[test]
    fn keys_do_not_stay_down() {
        let screen = Screen::default();
        let run = screen.share();
        screen.allow(Some([2; 32])).unwrap();
        screen.change(|s| s.take_input(1, vec![key(true)]));
        assert_eq!(played(&screen, run), [key(true)]);

        // The batch with the key going up got lost.
        let press = |down| Action::Button { button: Button::Left, down };
        screen.change(|s| s.take_input(3, vec![press(true)]));
        assert_eq!(played(&screen, run), [key(false), press(true)]);

        // Taking control back lets go of what is held and drops what had not been played.
        screen.change(|s| s.take_input(4, vec![key(true)]));
        screen.allow(None).unwrap();
        assert_eq!(played(&screen, run), [press(false)]);

        // The same when the connection falls, and only then does the thread end.
        screen.allow(Some([2; 32])).unwrap();
        screen.change(|s| s.take_input(1, vec![key(true)]));
        assert_eq!(played(&screen, run), [key(true)]);
        screen.unlink();
        assert_eq!(screen.next_action(run, Duration::ZERO), Turn::Go(key(false)));
        assert_eq!(screen.next_action(run, Duration::ZERO), Turn::Stopped);
    }

    #[test]
    fn nothing_stays_down_when_who_holds_it_goes_silent() {
        let screen = Screen::default();
        let run = screen.share();
        screen.allow(Some([2; 32])).unwrap();
        screen.change(|s| s.take_input(1, vec![key(true)]));
        assert_eq!(played(&screen, run), [key(true)]);
        let long_ago = Instant::now().checked_sub(SILENCE * 2);
        screen.change(|s| s.heard_at = long_ago);
        // Still there, only without anything new to do.
        screen.change(|s| s.take_input(2, vec![]));
        assert!(played(&screen, run).is_empty());
        screen.change(|s| s.heard_at = long_ago);
        assert_eq!(played(&screen, run), [key(false)]);
        assert!(screen.lent().is_some(), "only what was down is let go of");
    }

    #[test]
    fn a_flood_of_input_ends_control() {
        let screen = Screen::default();
        let run = screen.share();
        screen.allow(Some([2; 32])).unwrap();
        for n in 0..=PENDING_INPUT as u64 {
            screen.change(|s| s.take_input(n, vec![Action::Move { x: 1, y: 1 }]));
        }
        assert_eq!(screen.wish().allowed, None);
        assert!(played(&screen, run).is_empty());
        assert!(screen.wish().sharing);
    }

    #[test]
    fn threads_of_an_earlier_share_stop() {
        let screen = Screen::default();
        let first = screen.share();
        assert_eq!(screen.frame_turn(first, Duration::ZERO), Turn::Wait, "there is no connection");
        let second = screen.share();
        assert_eq!(screen.frame_turn(first, Duration::ZERO), Turn::Stopped);
        assert_eq!(screen.frame_turn(second, Duration::ZERO), Turn::Wait);
        let watching = screen.watch(Some([1; 32]));
        assert_eq!(screen.next_frame(watching, Duration::ZERO), Turn::Wait);
        screen.leave();
        assert_eq!(screen.frame_turn(second, Duration::ZERO), Turn::Stopped);
        assert_eq!(screen.next_frame(watching, Duration::ZERO), Turn::Stopped);
    }
}
