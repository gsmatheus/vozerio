//! Screens with the Figma data, to compare the app with the design (`--features demo`).
//!
//! `VOZERIO_DEMO` picks the screen by its number in the design (1 to 44; 45 is the mini window).
//! 51 to 67 are the frames about showing and controlling a screen (1 to 17 in that part of the design).
//! From 100 on, a call with that number minus 100 of other people; 200 is a full list of groups.
//! `VOZERIO_DARK=1` shows everything in dark mode, `VOZERIO_LANG=pt-BR` in Portuguese.

use crate::{
    i18n::{self, t},
    screens::{Dialog, Page, Step},
    sharing::{Monitor, SMOOTH, Watched},
    theme::{VOICES, set_dark},
    ui::{App, LEVEL_MAX},
};
use eframe::egui::{Color32, ColorImage, Context, TextureHandle};
use std::{
    sync::atomic::Ordering::Relaxed,
    time::{Duration, Instant},
};
use vozerio_client_core::{
    Language, Status, View,
    audio::{DeviceInfo, DeviceList, Problem},
};
use vozerio_protocol::{Access, Control, Hold, GroupId, GroupInfo, Member, Participant, ServerColor, ServerInfo, Snapshot};

pub struct Demo {
    pub view: View,
    /// Volume of the person's own microphone, from 0 to 1.
    pub level: f32,
    pub mic_problem: Option<Problem>,
    pub speaking_me: bool,
    /// The owner's computer under the strip, and whether the control is paused.
    pub desktop: Option<(TextureHandle, bool)>,
}

const NAMES: [&str; 9] = ["Rita", "Lia", "Caio", "Beto", "Nara", "Davi", "Iara", "Tomé", "Rosa"];

fn user(n: u8) -> [u8; 32] {
    let mut id = [0; 32];
    id[0] = n;
    id
}

/// Person 0 is whoever is looking.
fn person(n: u8) -> Participant {
    Participant { speaker: n.into(), user: user(n), name: NAMES[n as usize].into(), muted: n == 3, sharing: false, control: None, hold: None, watching: None, asking: None }
}

fn group(id: GroupId, name: &str, people: &[u8]) -> GroupInfo {
    let participants = people.iter().map(|n| person(*n)).collect();
    GroupInfo { id, name: name.into(), talking_for: Some(12 * 60), participants }
}

fn server(id: i64, name: &str, members: &[u8], groups: Vec<GroupInfo>) -> ServerInfo {
    let members = members
        .iter()
        .map(|&n| {
            let (user, name) = (user(n), NAMES[n as usize].into());
            Member { user, name, online: n < 4, proof: None, granted: 0 }
        })
        .collect();
    let access = Some(Access { space: [0; 16], epoch: 1, envelope: Vec::new(), grant: None });
    ServerInfo { id, name: name.into(), color: ServerColor::Guava, access, is_owner: id == 1, groups, members }
}

fn crowd(id: GroupId, people: usize) -> GroupInfo {
    let mut group = group(id, "Friday all-hands, extra long", &[]);
    group.participants = (1..=people as u32)
        .map(|n| Participant { speaker: n, user: [n as u8; 32], name: format!("Guest {n}"), muted: n % 4 == 0, sharing: false, control: None, hold: None, watching: None, asking: None })
        .collect();
    group
}

fn device(name: &str) -> DeviceInfo {
    DeviceInfo { id: name.into(), name: name.into() }
}

/// Someone's computer: a wallpaper, a window with a table and a bar at the bottom.
fn desktop(ctx: &Context, height: usize) -> TextureHandle {
    const SCALE: usize = 2;
    let size = [960 * SCALE, height * SCALE];
    let mut image = ColorImage::filled(size, Color32::from_rgb(0x31, 0x41, 0x5c));
    let mut fill = |x: usize, y: usize, w: usize, h: usize, color: Color32| {
        for row in y * SCALE..(y + h) * SCALE {
            image.pixels_mut()[row * size[0]..][x * SCALE..(x + w) * SCALE].fill(color);
        }
    };
    let end = height - 48;
    fill(118, 64, 724, end - 114, Color32::WHITE);
    fill(118, 64, 724, 52, Color32::from_rgb(0xea, 0xec, 0xef));
    for (i, color) in [VOICES[1], VOICES[2], Color32::from_rgb(0x4c, 0xc3, 0x8a)].into_iter().enumerate() {
        fill(140 + i * 22, 84, 12, 12, color);
    }
    for row in 0..(end - 190) / 42 {
        let ink = if row == 0 { 0x6b } else { 0xc9 };
        for (x, width) in [(156, 160), (382, 90), (530, 60), (668, 88)] {
            fill(x, 150 + row * 42, width - (row * 13) % 24, 12, Color32::from_gray(ink));
        }
    }
    fill(0, end, 960, 48, Color32::from_rgb(0x15, 0x18, 0x1e));
    for i in 0..6 {
        fill(332 + i * 51, end + 10, 28, 28, VOICES[i % VOICES.len()]);
    }
    ctx.load_texture("someone's desktop", image, SMOOTH)
}

/// The frames of the design's part about screens, by their number there.
fn showing_a_screen(ctx: &Context, app: &mut App, demo: &mut Demo, n: u32) {
    let (rita, caio) = (0, 1);
    let control = |user| Some(Control { user, grant: 1 });
    let people = &mut demo.view.snapshot.servers[0].groups[0].participants;
    // Rita shows and Caio watches: the frames take turns between the two.
    if matches!(n, 4..=6 | 9 | 11 | 13..=17) {
        (people[rita].user, people[caio].user) = (user(2), user(0));
        demo.view.speaker = people[caio].speaker;
        app.name = "Caio".into();
        app.profile.settings.name = "Caio".into();
    }
    let (owner, guest) = (people[rita].user, people[caio].user);
    people[rita].sharing = !matches!(n, 1 | 2 | 17);
    if matches!(n, 5..=16) {
        people[caio].watching = Some(owner);
    }
    match n {
        6 | 7 => people[caio].asking = Some(1),
        8..=11 | 15 => people[rita].control = control(guest),
        _ => {}
    }
    people[rita].hold = match n {
        10 | 11 => Some(Hold::OwnerActive),
        15 => Some(Hold::AdminWindow),
        _ => None,
    };
    match n {
        2 => {
            let screen = |width, height, x, primary| Monitor { width, height, origin: (x, 0), primary };
            app.screen.monitors = vec![screen(1920, 1080, 0, true), screen(2560, 1440, 1920, false)];
            let picture = desktop(ctx, 600);
            app.screen.small = [(0, picture.clone()), (1, picture)].into();
            app.open(Dialog::ShareScreen);
        }
        7 => {
            demo.view.control_asked = Some((guest, 1));
            app.open(Dialog::ControlAsked { user: guest, number: 1 });
        }
        8 | 10 => demo.desktop = Some((desktop(ctx, 640), n == 10)),
        5 | 6 | 9 | 11 | 13..=16 => {
            app.screen.watched = Some(Watched::demo(owner, "Rita", desktop(ctx, if n == 16 { 640 } else { 600 })));
            app.screen.full = n == 16;
            app.screen.stirred = Some(Instant::now() + Duration::from_secs(3600));
        }
        _ => {}
    }
    match n {
        12 => app.note(&t().control_taken_back, "Caio"),
        13 => app.note(&t().control_ended, "Rita"),
        14 => app.note(&t().control_refused, "Rita"),
        15 => app.note(&t().admin_window, "Rita"),
        17 => app.note(&t().stopped_showing, "Rita"),
        _ => {}
    }
}

pub fn load(ctx: &Context, app: &mut App) -> bool {
    let Some(n) = std::env::var("VOZERIO_DEMO").ok().and_then(|n| n.parse::<u32>().ok()) else { return false };
    let dark = std::env::var_os("VOZERIO_DARK").is_some() || n == 24;
    app.profile.settings.dark = Some(dark);
    set_dark(ctx, Some(dark));
    app.profile.settings.language = Language::from(std::env::var("VOZERIO_LANG").unwrap_or_default());
    i18n::set(app.profile.settings.language);

    let friends = vec![group(1, "General", &[2, 1, 3]), group(2, "Gaming", &[])];
    let quest = vec![group(3, "Main table", &[5, 4])];
    let mut view = View { status: Status::Online, speaking: vec![2], ..Default::default() };
    view.snapshot_at = Some(Instant::now());
    view.snapshot = Snapshot {
        servers: vec![
            server(1, "The Usual Crew", &[0, 2, 1, 3], friends),
            server(2, "Thursday RPG", &[0, 5, 4], quest),
        ],
        current_group: None,
    };
    let mut demo = Demo { view, level: 0.0, mic_problem: None, speaking_me: false, desktop: None };
    app.name = "Rita".into();
    app.address = "voice.example.com".into();
    app.profile.settings.name = if n == 1 { "" } else { "Rita" }.into();
    app.address = "voice.example.com".into();
    app.client.set_muted(false);
    app.selected = Some((1, Some(1)));
    app.in_room = !matches!(n, 25 | 29);

    // In the call: the frames of a conversation and what opens over it.
    if matches!(n, 10..=16 | 19..=21 | 23 | 24 | 26 | 29 | 31 | 35 | 36 | 40 | 42 | 43 | 45 | 51..=67) || n >= 100 {
        demo.view.snapshot.servers[0].groups[0].participants.insert(0, person(0));
        demo.view.snapshot.current_group = Some(1);
    }
    let alone = |demo: &mut Demo, room: usize| {
        let group = &mut demo.view.snapshot.servers[0].groups[room];
        group.participants.retain(|p| p.speaker == 0);
    };
    let only_me = |demo: &mut Demo| {
        demo.view.snapshot.servers.truncate(1);
        let server = &mut demo.view.snapshot.servers[0];
        server.members.truncate(1);
        server.groups.truncate(1);
        server.groups[0].participants.clear();
    };
    match n {
        2..=5 => {
            demo.view.snapshot.servers.clear();
            app.selected = None;
            app.step = match n {
                3 | 4 => Step::Join,
                5 => Step::Create,
                _ => Step::Choose,
            };
            if n == 4 {
                app.invite = "K7QF-2MXR-9TD".into();
                app.invite_error = Some(t().invite_incomplete.clone());
            }
        }
        6 | 7 => {
            only_me(&mut demo);
            app.open(Dialog::Invite { server: 1, first: true });
        }
        8 => only_me(&mut demo),
        11 => alone(&mut demo, 0),
        12 => app.client.set_muted(true),
        13 | 38 => app.selected = Some((2, Some(3))),
        16 => {
            demo.view.snapshot.servers[0] = server(1, "The Usual Crew", &[0, 2, 1, 3, 4], {
                demo.view.snapshot.servers[0].groups.clone()
            });
            app.open(Dialog::Options(1));
        }
        40 => {
            only_me(&mut demo);
            demo.view.snapshot.servers[0].groups[0].participants = vec![person(0)];
            app.client.set_muted(true);
        }
        42 => {
            app.selected = Some((2, Some(3)));
            app.client.set_muted(true);
        }
        14 | 15 => app.open(Dialog::Invite { server: 1, first: false }),
        17 => app.open(Dialog::Remove(1, user(3))),
        18 => app.open(Dialog::Options(1)),
        19 => {
            app.open(Dialog::NewRoom(1));
            app.room_name = "Gaming".into();
        }
        20 => app.open(Dialog::OtherGroup),
        21 => {
            app.open_page(Page::Settings);
            demo.level = 0.64;
            demo.speaking_me = true;
            app.client.audio.hear_myself.store(true, Relaxed);
        }
        22 => {
            // Time for the window to open and be captured with seconds left.
            let retry_at = Some(Instant::now() + Duration::from_millis(5300));
            demo.view.status = Status::Reconnecting { retry_at };
            demo.view.speaking.clear();
        }
        23 => demo.mic_problem = Some(Problem::Missing),
        25 => app.selected = Some((1, None)),
        27 => app.open(Dialog::DeleteGroup(1)),
        28 => app.open(Dialog::LeaveGroup(1)),
        30 => {
            demo.view.snapshot.servers[1].groups[0].participants.insert(0, person(0));
            demo.view.snapshot.current_group = Some(3);
            app.selected = Some((2, Some(3)));
        }
        32 => app.open_page(Page::Menu),
        33 => app.open(Dialog::Join),
        34 => app.open(Dialog::Create),
        35 => app.open(Dialog::NewCode(1)),
        36 => app.open(Dialog::CodeChanged { server: 1, old: Some("P3NB-8XKD-4QWE".into()) }),
        37 | 39 => {
            demo.view.snapshot.servers[0].groups[1].participants = vec![person(0)];
            demo.view.snapshot.current_group = Some(2);
            app.selected = Some((1, Some(2)));
        }
        41 => {
            demo.view.snapshot.servers.remove(0);
            app.selected = Some((2, Some(3)));
        }
        43 => {
            app.open(Dialog::Options(1));
            demo.view.snapshot.servers[0].members.pop();
            app.left = Some((1, "Beto".into()));
            app.toast(t().invite_replaced.clone());
        }
        44 => app.open(Dialog::Name),
        51..=67 => showing_a_screen(ctx, app, &mut demo, n - 50),
        _ => {}
    }
    match n {
        5 => app.group_name = "The Usual Crew".into(),
        7 | 15 => app.copied_at = Some(1e6),
        18 => demo.view.snapshot.servers[0].is_owner = false,
        21 => {
            app.devices = DeviceList {
                microphones: vec![device("Headset USB"), device("Webcam C920")],
                outputs: vec![device("Headphones")],
                default_microphone: Some("Headset USB".into()),
                default_output: Some("Headphones".into()),
            };
            app.profile.settings.gate = 0.008;
        }
        31 => demo.view.snapshot.servers[0].groups.push(group(4, "Movies", &[])),
        45 => demo.view.snapshot.servers[0].groups[0].participants[1].muted = false,
        _ => {}
    }
    if n >= 200 {
        demo.view.snapshot.servers = (1..=6)
            .map(|i| {
                let groups = (0..i).map(|g| crowd(100 + (i * 10 + g) as i64, g * 4)).collect();
                server(i as i64, "A group name that is far too long", &[0, 1, 2], groups)
            })
            .collect();
        app.selected = Some((6, None));
        app.in_room = false;
    } else if n >= 100 {
        let mut group = crowd(1, n as usize - 100);
        group.participants.push(person(0));
        demo.view.snapshot.servers[0].groups = vec![group];
    }
    // The dialog opened before the server's data was in place.
    app.profile.settings.gate = app.profile.settings.gate.min(LEVEL_MAX);
    // Already in the call: nothing to jump to.
    app.last_group = demo.view.snapshot.current_group;
    app.demo = Some(demo);
    if n == 45 {
        app.enter_mini(ctx);
    }
    true
}
