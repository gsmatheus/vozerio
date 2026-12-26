//! What a shared screen needs away from the window: capturing it, showing someone else's, and playing
//! on this computer the mouse and keyboard of whoever was allowed to use them.

use anyhow::{Context as _, Result, anyhow};
use eframe::egui::{ColorImage, Context, TextureFilter, TextureHandle, TextureOptions, TextureWrapMode};
use std::{
    io::ErrorKind,
    sync::{Arc, Mutex, Weak, mpsc},
    time::{Duration, Instant},
};
use vozerio_client_core::{
    Client,
    screen::{Action, Button, Frame, Key, Screen, Turn},
};
use vozerio_protocol::{Hold, UserId};
use vozerio_screen::{
    Capturer, Display, Frame as Captured, GoogleImage, ImageFormat, ImageRgb, PixelBuffer, Pixfmt, STRIDE_ALIGN, TraitCapturer,
    TraitPixelBuffer, VpxDecoder, VpxDecoderConfig, VpxEncoder, VpxEncoderConfig, VpxVideoCodecId,
    cursor::{Canvas, Cursor},
    input::{self, Enigo, KeyboardControllable, MouseButton, MouseControllable},
    owner::{Aim, Owner, Sign, Target},
};

/// Time between two frames: 30 a second.
const TICK: Duration = Duration::from_micros(33_333);
/// How long a thread waits before looking around again.
const LONG: Duration = Duration::from_millis(250);
/// While the mouse is lent, the owner's hands are looked at this often.
const SHORT: Duration = Duration::from_millis(15);
/// The owner has the mouse back for this long after touching it.
const PAUSE: Duration = Duration::from_secs(1);
/// A capture that keeps failing for this long is not coming back.
const GIVE_UP: Duration = Duration::from_secs(10);
/// The pictures of the screens to choose from, in pixels: twice the size in the design.
const THUMBNAIL: (usize, usize) = (356, 222);

pub const SMOOTH: TextureOptions = TextureOptions {
    magnification: TextureFilter::Linear,
    minification: TextureFilter::Linear,
    wrap_mode: TextureWrapMode::ClampToEdge,
    mipmap_mode: Some(TextureFilter::Linear),
};

#[derive(Clone, PartialEq, Debug)]
pub struct Monitor {
    pub width: usize,
    pub height: usize,
    pub origin: (i32, i32),
    pub primary: bool,
}

impl Monitor {
    fn of(display: &Display) -> Self {
        Self {
            width: display.width(),
            height: display.height(),
            origin: display.origin(),
            primary: display.is_primary(),
        }
    }

    fn open(&self) -> Result<Capturer> {
        let mut all = Display::all().context("no screens")?;
        // The resolution may have changed; the place on the desk is what tells one from the other.
        let at = all.iter().position(|d| d.origin() == self.origin).context("this screen is gone")?;
        Ok(Capturer::new(all.swap_remove(at))?)
    }
}

pub fn monitors() -> Result<Vec<Monitor>> {
    Ok(Display::all()?.iter().filter(|d| d.width() > 0 && d.height() > 0).map(Monitor::of).collect())
}

/// Takes a small picture of each screen, away from the window.
pub fn pictures(ctx: &Context, monitors: &[Monitor]) -> mpsc::Receiver<(usize, ColorImage)> {
    let (tell, news) = mpsc::channel();
    let (ctx, monitors) = (ctx.clone(), monitors.to_vec());
    std::thread::spawn(move || {
        for (i, monitor) in monitors.iter().enumerate() {
            match monitor.open().and_then(|mut c| picture(&mut c)) {
                Ok(image) => _ = tell.send((i, image)),
                Err(e) => tracing::warn!("picture of screen {}: {e:#}", i + 1),
            }
            ctx.request_repaint();
        }
    });
    news
}

fn picture(capturer: &mut Capturer) -> Result<ColorImage> {
    let begin = Instant::now();
    loop {
        match capturer.frame(Duration::from_millis(100)) {
            Ok(Captured::PixelBuffer(b)) if !b.data().is_empty() => return Ok(shrink(&b)),
            Err(e) if e.kind() != ErrorKind::WouldBlock => return Err(e.into()),
            _ if begin.elapsed() > Duration::from_secs(1) => return Err(anyhow!("nothing captured")),
            _ => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

/// The average of the pixels each small one stands for.
fn shrink(b: &PixelBuffer) -> ColorImage {
    let (width, height, stride, data) = (b.width(), b.height(), b.stride()[0], b.data());
    let scale = (THUMBNAIL.0 as f64 / width as f64).min(THUMBNAIL.1 as f64 / height as f64).min(1.0);
    let size = [(width as f64 * scale).round().max(1.0) as usize, (height as f64 * scale).round().max(1.0) as usize];
    let swap = !matches!(b.pixfmt(), Pixfmt::RGBA);
    let mut out = Vec::with_capacity(size[0] * size[1] * 4);
    for y in 0..size[1] {
        for x in 0..size[0] {
            let (mut sum, mut count) = ([0usize; 3], 0);
            for v in y * height / size[1]..((y + 1) * height / size[1]).min(height) {
                for u in x * width / size[0]..((x + 1) * width / size[0]).min(width) {
                    let at = v * stride + u * 4;
                    sum.iter_mut().zip(&data[at..at + 3]).for_each(|(s, c)| *s += *c as usize);
                    count += 1;
                }
            }
            let [a, g, c] = sum.map(|s| (s / count.max(1)) as u8);
            out.extend(if swap { [c, g, a, 255] } else { [a, g, c, 255] });
        }
    }
    ColorImage::from_rgba_unmultiplied(size, &out)
}

/// This computer's screen, on its way to the call.
pub struct Shown {
    pub number: usize,
    pub monitor: Monitor,
    failed: Arc<Mutex<Option<String>>>,
}

impl Shown {
    pub fn start(client: &Arc<Client>, ctx: &Context, number: usize, monitor: Monitor) -> Self {
        let run = client.share_screen();
        let failed = Arc::new(Mutex::new(None));
        let (screen, from, ctx, error) = (client.screen.clone(), monitor.clone(), ctx.clone(), failed.clone());
        std::thread::spawn(move || {
            if let Err(e) = send(&screen, run, &from) {
                tracing::warn!("showing the screen: {e:#}");
                *error.lock().unwrap() = Some(format!("{e:#}"));
                ctx.request_repaint();
            }
        });
        let (client, of) = (Arc::downgrade(client), monitor.clone());
        std::thread::spawn(move || obey(&client, run, &of));
        Self { number, monitor, failed }
    }

    pub fn failure(&self) -> Option<String> {
        self.failed.lock().unwrap().take()
    }
}

/// What is on the screen now, without the mouse pointer.
struct Still {
    data: Vec<u8>,
    format: Pixfmt,
    width: usize,
    height: usize,
}

fn send(screen: &Screen, run: u32, monitor: &Monitor) -> Result<()> {
    let start = Instant::now();
    let mut capturer = Some(monitor.open()?);
    let mut encoder: Option<(VpxEncoder, (usize, usize))> = None;
    let mut still: Option<Still> = None;
    let mut working = Instant::now();
    let mut cursor = Cursor::new();
    let (mut drawn, mut yuv, mut mid) = (vec![], vec![], vec![]);
    // The encoder has made nothing yet, so its first frame is a whole one.
    let mut fresh = false;
    loop {
        let tick = Instant::now();
        let whole = match screen.frame_turn(run, LONG) {
            Turn::Go(whole) => whole,
            Turn::Wait => continue,
            Turn::Stopped => return Ok(()),
        };
        let mut news = false;
        let captured = match &mut capturer {
            Some(c) => c.frame(Duration::from_millis(30)),
            None => Err(ErrorKind::NotConnected.into()),
        };
        match captured {
            Ok(Captured::PixelBuffer(b)) if !b.data().is_empty() => {
                let s = still.get_or_insert(Still { data: vec![], format: b.pixfmt(), width: 0, height: 0 });
                s.data.clear();
                s.data.extend_from_slice(b.data());
                (s.format, s.width, s.height) = (b.pixfmt(), b.width(), b.height());
                (news, working) = (true, Instant::now());
            }
            Err(e) if e.kind() != ErrorKind::WouldBlock => {
                // The resolution changed, or Windows is asking for a password: it comes back.
                if working.elapsed() > GIVE_UP {
                    return Err(e.into());
                }
                drop(capturer.take());
                std::thread::sleep(Duration::from_millis(200));
                capturer = monitor.open().ok();
            }
            _ => {
                #[cfg(windows)]
                if still.is_none()
                    && working.elapsed() > Duration::from_millis(1500)
                    && let Some(c) = &mut capturer
                    && !c.is_gdi()
                {
                    c.set_gdi();
                }
                if still.is_some() {
                    working = Instant::now();
                }
            }
        }
        news |= cursor.look();
        if (news || whole)
            && let Some(s) = &still
        {
            let size = (s.width, s.height);
            if encoder.as_ref().is_none_or(|(_, of)| *of != size) || (whole && !fresh) {
                let config = VpxEncoderConfig {
                    width: s.width as _,
                    height: s.height as _,
                    quality: 0.67,
                    codec: VpxVideoCodecId::VP9,
                    keyframe_interval: None,
                };
                encoder = Some((VpxEncoder::new(config, false)?, size));
            }
            let Some((encoder, _)) = &mut encoder else { continue };
            drawn.clear();
            drawn.extend_from_slice(&s.data);
            // Whoever is in control already sees their own pointer there.
            if screen.lent().is_none_or(|(_, hold)| hold == Some(Hold::OwnerActive)) {
                cursor.draw(Canvas { data: &mut drawn, width: s.width, height: s.height, origin: monitor.origin });
            }
            let frame = Captured::PixelBuffer(PixelBuffer::new(&drawn, s.format, s.width, s.height));
            let input = frame.to(encoder.yuvfmt(), &mut yuv, &mut mid)?;
            let mut out: Vec<Frame> = vec![];
            let at = start.elapsed().as_millis() as i64;
            out.extend(encoder.encode(at, input.yuv()?, STRIDE_ALIGN)?.map(|f| Frame { whole: f.key, data: f.data.to_vec() }));
            out.extend(encoder.flush()?.map(|f| Frame { whole: f.key, data: f.data.to_vec() }));
            // A fresh encoder that made nothing still owes the whole frame.
            fresh = out.is_empty() && (whole || fresh);
            out.iter().for_each(|frame| screen.send_frame(run, frame));
        }
        std::thread::sleep(TICK.saturating_sub(tick.elapsed()));
    }
}

/// Plays what the person in control does, for as long as the owner lets them.
fn obey(client: &Weak<Client>, run: u32, monitor: &Monitor) {
    let Some(screen) = client.upgrade().map(|c| c.screen.clone()) else { return };
    let mut hands: Option<(Owner, Aim, Enigo)> = None;
    let mut paused: Option<Instant> = None;
    let mut admin = false;
    loop {
        let lent = screen.lent().is_some();
        if lent && hands.is_none() {
            (hands, paused, admin) = (Some((Owner::watch(), Aim::new(), Enigo::new())), None, false);
        }
        if let Some((owner, ..)) = &hands
            && lent
        {
            loop {
                match owner.signs.try_recv() {
                    Ok(Sign::Mouse) => paused = Some(Instant::now() + PAUSE),
                    Err(mpsc::TryRecvError::Empty) => break,
                    // Without a way to take the mouse back, it is not lent.
                    Ok(Sign::Stop) | Err(mpsc::TryRecvError::Disconnected) => {
                        if let Some(client) = client.upgrade() {
                            let _ = client.allow_control(None);
                        }
                        break;
                    }
                }
            }
            paused = paused.filter(|until| Instant::now() < *until);
            let hold = if paused.is_some() { Some(Hold::OwnerActive) } else { admin.then_some(Hold::AdminWindow) };
            if let Some(client) = client.upgrade() {
                client.hold_control(hold);
            }
        }
        match screen.next_action(run, if lent { SHORT } else { LONG }) {
            // What is left after the end are the keys to let go of.
            Turn::Go(action) => {
                if let Some((_, aim, enigo)) = &mut hands {
                    match reach(aim, &action) {
                        Some(Target::Own) => {}
                        Some(Target::Admin) => admin = true,
                        reached => {
                            admin &= reached.is_none();
                            play(enigo, action, monitor);
                        }
                    }
                }
            }
            Turn::Wait if !lent => hands = None,
            Turn::Wait => {}
            Turn::Stopped => return,
        }
    }
}

/// What an action would touch; nothing for those that only move or let go.
fn reach(aim: &Aim, action: &Action) -> Option<Target> {
    match action {
        Action::Button { down: true, .. } | Action::Wheel { .. } => Some(aim.mouse()),
        Action::Key { down: true, .. } | Action::Text(_) => Some(aim.keyboard()),
        _ => None,
    }
}

fn play(enigo: &mut Enigo, action: Action, monitor: &Monitor) {
    let at = |v: u16, side: usize| (v as f64 / 65535.0 * (side - 1) as f64).round() as i32;
    let button = |b| match b {
        Button::Left => MouseButton::Left,
        Button::Right => MouseButton::Right,
        Button::Middle => MouseButton::Middle,
    };
    // Windows counts in fractions of a step; on Linux up is negative.
    let (step_x, step_y) = if cfg!(windows) { (120, 120) } else { (1, -1) };
    match action {
        Action::Move { x, y } => {
            let (left, top) = monitor.origin;
            enigo.mouse_move_to(left + at(x, monitor.width), top + at(y, monitor.height));
        }
        Action::Button { button: b, down: true } => _ = enigo.mouse_down(button(b)),
        Action::Button { button: b, down: false } => enigo.mouse_up(button(b)),
        Action::Wheel { x, y } => {
            // More than this in one go is a mistake.
            let few = |v: i16| v.clamp(-20, 20) as i32;
            if x != 0 {
                enigo.mouse_scroll_x(few(x) * step_x);
            }
            if y != 0 {
                enigo.mouse_scroll_y(few(y) * step_y);
            }
        }
        Action::Key { key, down } => {
            let Some(key) = named(key) else { return };
            if down { _ = enigo.key_down(key) } else { enigo.key_up(key) }
        }
        Action::Text(text) => enigo.key_sequence(&text),
    }
}

fn named(key: Key) -> Option<input::Key> {
    use input::Key as To;
    Some(match key {
        Key::Char(c) => To::Layout(c),
        Key::Function(n) => {
            let keys = [
                To::F1, To::F2, To::F3, To::F4, To::F5, To::F6, To::F7, To::F8, To::F9, To::F10, To::F11, To::F12,
            ];
            *keys.get((n as usize).checked_sub(1)?)?
        }
        Key::Enter => To::Return,
        Key::Tab => To::Tab,
        Key::Space => To::Space,
        Key::Escape => To::Escape,
        Key::Backspace => To::Backspace,
        Key::Delete => To::Delete,
        Key::Insert => To::Insert,
        Key::Home => To::Home,
        Key::End => To::End,
        Key::PageUp => To::PageUp,
        Key::PageDown => To::PageDown,
        Key::Left => To::LeftArrow,
        Key::Right => To::RightArrow,
        Key::Up => To::UpArrow,
        Key::Down => To::DownArrow,
        Key::Ctrl => To::Control,
        Key::Shift => To::Shift,
        Key::Alt => To::Alt,
        Key::Super => To::Meta,
    })
}

/// Someone else's screen, open here.
pub struct Watched {
    pub user: UserId,
    pub name: String,
    picture: Arc<Mutex<Option<TextureHandle>>>,
}

impl Watched {
    pub fn start(client: &Arc<Client>, ctx: &Context, user: UserId, name: &str) -> Self {
        let run = client.watch(Some(user));
        let picture = Arc::new(Mutex::new(None));
        let (screen, ctx, to) = (client.screen.clone(), ctx.clone(), picture.clone());
        std::thread::spawn(move || {
            if let Err(e) = receive(&screen, run, &ctx, &to) {
                tracing::error!("showing someone's screen: {e:#}");
            }
        });
        Self { user, name: name.into(), picture }
    }

    #[cfg(feature = "demo")]
    pub fn demo(user: UserId, name: &str, picture: TextureHandle) -> Self {
        Self { user, name: name.into(), picture: Arc::new(Mutex::new(Some(picture))) }
    }

    pub fn picture(&self) -> Option<TextureHandle> {
        self.picture.lock().unwrap().clone()
    }
}

fn receive(screen: &Screen, run: u32, ctx: &Context, picture: &Mutex<Option<TextureHandle>>) -> Result<()> {
    let mut decoder = VpxDecoder::new(VpxDecoderConfig { codec: VpxVideoCodecId::VP9 })?;
    let mut rgb = ImageRgb::new(ImageFormat::ABGR, 1);
    loop {
        let frame = match screen.next_frame(run, LONG) {
            Turn::Go(frame) => frame,
            Turn::Wait => continue,
            Turn::Stopped => return Ok(()),
        };
        let mut shown = false;
        match decoder.decode(&frame.data) {
            Ok(images) => {
                for image in images {
                    image.to(&mut rgb);
                    shown = true;
                }
            }
            Err(e) => {
                tracing::warn!("a frame of the screen: {e:?}");
                screen.frame_failed(run);
            }
        }
        if !shown || rgb.w == 0 || rgb.raw.len() != rgb.w * rgb.h * 4 {
            continue;
        }
        // Every pixel is opaque, so there is nothing to multiply.
        let image = ColorImage::from_rgba_premultiplied([rgb.w, rgb.h], &rgb.raw);
        match &mut *picture.lock().unwrap() {
            Some(texture) => texture.set(image, SMOOTH),
            empty => *empty = Some(ctx.load_texture("someone's screen", image, SMOOTH)),
        }
        ctx.request_repaint();
    }
}
