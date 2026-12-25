//! Screens with the Figma data, to compare the app with the design (`--features demo`).
//!
//! `VOZERIO_DEMO` picks the screen: 1 to 7 in the Figma order, then the states it does not show.
//! From 100 on, a call with that number minus 100 of other people; 200 is a full home.
//! `VOZERIO_DARK=1` shows everything in dark mode, `VOZERIO_LANG=pt-BR` in Portuguese.

use crate::{
    i18n,
    theme::set_dark,
    ui::{App, Confirm, LEVEL_MAX, Screen},
};
use eframe::egui::Context;
use std::time::{Duration, Instant};
use vozerio_client_core::{
    Language, Status, View,
    audio::{DeviceInfo, DeviceList, Problem},
};
use vozerio_protocol::{Access, GroupId, GroupInfo, Member, Participant, ServerColor, ServerInfo, Snapshot};

pub struct Demo {
    pub view: View,
    /// Volume of the person's own microphone, from 0 to 1.
    pub level: f32,
    pub mic_problem: Option<Problem>,
    pub speaking_me: bool,
}

const NAMES: [&str; 9] = ["Rita", "Lia", "Caio", "Beto", "Nara", "Davi", "Iara", "Tomé", "Rosa"];

fn user(n: u8) -> [u8; 32] {
    let mut id = [0; 32];
    id[0] = n;
    id
}

fn person(n: u8) -> Participant {
    Participant { speaker: n.into(), user: user(n), name: NAMES[n as usize].into(), muted: matches!(n, 3 | 4) }
}

fn group(id: GroupId, name: &str, people: &[u8]) -> GroupInfo {
    let participants = people.iter().map(|n| person(*n)).collect();
    GroupInfo { id, name: name.into(), talking_for: Some(42 * 60), participants }
}

fn server(id: i64, name: &str, members: &[u8], groups: Vec<GroupInfo>) -> ServerInfo {
    let members = members
        .iter()
        .map(|&n| {
            let (user, name) = (user(n), NAMES[n as usize].into());
            Member { user, name, online: n < 6, proof: None, granted: 0 }
        })
        .collect();
    let access = Some(Access { space: [0; 16], epoch: 1, envelope: Vec::new(), grant: None });
    ServerInfo { id, name: name.into(), color: ServerColor::Guava, access, is_owner: true, groups, members }
}

fn crowd(id: GroupId, people: usize) -> GroupInfo {
    let mut group = group(id, "Friday all-hands, extra long", &[]);
    group.participants = (1..=people as u32)
        .map(|n| Participant { speaker: n, user: [n as u8; 32], name: format!("Guest {n}"), muted: n % 4 == 0 })
        .collect();
    group
}

fn headset(name: &str) -> DeviceInfo {
    DeviceInfo { id: name.into(), name: name.into() }
}

pub fn load(ctx: &Context, app: &mut App) -> bool {
    let Some(n) = std::env::var("VOZERIO_DEMO").ok().and_then(|n| n.parse::<u32>().ok()) else { return false };
    let dark = std::env::var_os("VOZERIO_DARK").is_some();
    app.profile.settings.dark = Some(dark);
    set_dark(ctx, Some(dark));
    app.profile.settings.language = Language::from(std::env::var("VOZERIO_LANG").unwrap_or_default());
    i18n::set(app.profile.settings.language);

    let friends = vec![
        group(1, "Small talk", &[2, 1, 3]),
        group(2, "Working together", &[4, 5]),
        group(3, "Just music", &[]),
    ];
    let quest = vec![group(4, "Main table", &[6, 7]), group(5, "Secret plan", &[])];
    let mut view = View { status: Status::Online, speaking: vec![1], ..Default::default() };
    view.snapshot_at = Some(Instant::now());
    view.snapshot = Snapshot {
        servers: vec![
            server(1, "The Usual Crew", &[0, 1, 2, 3, 4, 5, 8], friends),
            server(2, "Thursday RPG", &[0, 6, 7], quest),
        ],
        current_group: None,
    };
    let mut demo = Demo { view, level: 0.0, mic_problem: None, speaking_me: false };
    app.name = "Rita".into();
    app.address = "voice.example.com".into();
    app.profile.settings.name = if n == 1 { "" } else { "Rita" }.into();
    app.profile.settings.gate = 0.0;
    app.client.set_muted(false);

    // Where the person is and has been, so the arrows look as designed.
    let in_call = matches!(n, 3 | 4 | 10 | 11 | 12) || n >= 100;
    if in_call {
        demo.view.snapshot.servers[0].groups[0].participants.push(person(0));
        demo.view.snapshot.current_group = Some(1);
    }
    let home = [Screen::Home];
    let (screen, back, forward): (Screen, &[Screen], &[Screen]) = match n {
        3 | 11 | 12 => (Screen::Call, &home, &[]),
        4 => (Screen::Home, &[], &[Screen::Call]),
        5 => (Screen::Server(1), &home, &[]),
        6 => (Screen::CreateOrJoin, &home, &[]),
        7 => (Screen::Settings, &home, &[]),
        13 => (Screen::NewGroup(1), &home, &[]),
        14 => (Screen::Confirm(Confirm::DeleteServer(1)), &home, &[]),
        16 => (Screen::Confirm(Confirm::RemoveMember(1, user(2))), &home, &[]),
        17 => (Screen::Confirm(Confirm::NewCode(1)), &home, &[]),
        100..200 => (Screen::Call, &home, &[]),
        _ => (Screen::Home, &[], &[]),
    };
    match n {
        1 => app.name = "Rita".into(),
        6 => app.server_name = "The Usual Crew".into(),
        7 => {
            demo.level = 0.64;
            demo.speaking_me = true;
            app.profile.settings.gate = 0.34 * 0.34 * LEVEL_MAX;
            app.devices = DeviceList {
                microphones: vec![headset("USB headset"), headset("Webcam C920")],
                outputs: vec![headset("Headphones")],
                default_microphone: Some("USB headset".into()),
                default_output: Some("Headphones".into()),
            };
        }
        8 => {
            demo.view.status = Status::Offline;
            app.address.clear();
        }
        9 => demo.view.status = Status::ServerChanged { known: "7".into(), seen: "8".into() },
        10 => {
            // Time for the window to open and be captured showing "3 seconds".
            let retry_at = Some(Instant::now() + Duration::from_millis(5300));
            demo.view.status = Status::Reconnecting { retry_at };
            demo.view.speaking.clear();
        }
        11 => {
            demo.mic_problem = Some(Problem::Missing);
            app.client.set_muted(true);
        }
        15 => demo.view.snapshot.servers.clear(),
        _ => {}
    }
    if n >= 200 {
        demo.view.snapshot.servers = (0..6)
            .map(|i| {
                let groups = (0..i).map(|g| crowd(100 + (i * 10 + g) as i64, g * 4)).collect();
                server(i as i64, "A server name that is far too long", &[0, 1, 2], groups)
            })
            .collect();
    } else if n >= 100 {
        let mut group = crowd(1, n as usize - 100);
        group.participants.push(person(0));
        demo.view.snapshot.servers[0].groups = vec![group];
    }
    app.demo = Some(demo);
    // `jump` reads the demo call, so it comes after.
    app.jump(screen, back, forward);
    // 12 is the mini window.
    if n == 12 {
        app.enter_mini(ctx);
    }
    true
}
