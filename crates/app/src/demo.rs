//! Telas com os dados do Figma, para comparar o app com o desenho (`--features demo`).
//!
//! `VOZERIO_DEMO` escolhe a tela, de 1 a 12, na ordem do Figma. De 100 em diante, uma conversa com
//! esse número menos 100 de outras pessoas; 200 é um Início cheio.

use crate::ui::{App, LEVEL_MAX, Screen};
use std::time::{Duration, Instant};
use vozerio_client_core::{
    Status, View,
    audio::{DeviceInfo, DeviceList, Problem},
};
use vozerio_protocol::{GroupId, GroupInfo, Member, Participant, ServerColor, ServerInfo, Snapshot};

pub struct Demo {
    pub view: View,
    pub levels: Vec<f32>,
    pub mic_problem: Option<Problem>,
    pub lit_group: Option<GroupId>,
}

const NAMES: [&str; 9] = ["Rita", "Lia", "Caio", "Beto", "Nara", "Davi", "Iara", "Tomé", "Rosa"];

fn user(n: u8) -> [u8; 32] {
    let mut id = [0; 32];
    id[0] = n;
    id
}

fn person(n: u8) -> Participant {
    Participant { speaker: n.into(), user: user(n), name: NAMES[n as usize].into(), muted: n == 4 }
}

fn group(id: GroupId, name: &str, people: &[u8]) -> GroupInfo {
    let participants = people.iter().map(|n| person(*n)).collect();
    GroupInfo { id, name: name.into(), talking_for: Some(42 * 60), participants }
}

fn server(id: i64, name: &str, color: ServerColor, groups: Vec<GroupInfo>) -> ServerInfo {
    let members = [0, 1, 2, 3, 4, 5, 8, 7].map(|n: u8| Member {
        user: user(n),
        name: NAMES[n as usize].into(),
        online: n < 6,
    });
    let invite = "K7QF2MXR9T".into();
    ServerInfo { id, name: name.into(), color, invite, is_owner: true, groups, members: members.into() }
}

fn crowd(id: GroupId, people: usize) -> GroupInfo {
    let mut group = group(id, "Reunião extraordinária de sexta", &[]);
    group.participants = (1..=people as u32)
        .map(|n| Participant { speaker: n, user: [n as u8; 32], name: format!("Fulano {n}"), muted: n % 4 == 0 })
        .collect();
    group
}

/// Soma de morros (centro, largura, altura) mais uma ondulação, como no script do Figma.
fn hills(count: usize, hills: &[(f32, f32, f32)], shape: impl Fn(f32, f32) -> f32) -> Vec<f32> {
    let at = |i: usize| {
        let x = i as f32 / (count - 1) as f32;
        let g = hills.iter().map(|(c, s, k)| k * (-(x - c).powi(2) / (2.0 * s * s)).exp()).sum();
        shape(i as f32, g)
    };
    (0..count).map(at).collect()
}

pub fn load(app: &mut App) -> bool {
    let Some(n) = std::env::var("VOZERIO_DEMO").ok().and_then(|n| n.parse::<u32>().ok()) else { return false };
    let mut talk = vec![
        group(1, "Conversa fiada", &[1, 2, 3]),
        group(2, "Trabalhando junto", &[4, 5]),
        group(3, "Só música", &[]),
    ];
    if matches!(n, 5 | 6 | 10) {
        talk[0].participants.push(person(0));
    }
    let mut quest = vec![group(4, "Mesa principal", &[6, 7]), group(5, "Plano secreto", &[])];
    if n == 11 {
        quest[0].participants.push(person(0));
    }
    let mut view = View { status: Status::Online, speaking: vec![1, 6], ..Default::default() };
    view.snapshot_at = Some(Instant::now());
    view.snapshot = Snapshot {
        servers: vec![
            server(1, "Os de Sempre", ServerColor::Goiaba, talk),
            server(2, "RPG de Quinta", ServerColor::Maracuja, quest),
            server(3, "Estúdio Norte", ServerColor::Ceu, vec![group(6, "Geral", &[])]),
        ],
        current_group: match n {
            5 | 6 | 10 => Some(1),
            11 => Some(4),
            _ => None,
        },
    };
    let mut demo = Demo { view, levels: Vec::new(), mic_problem: None, lit_group: Some(2) };
    app.name = "Rita".into();
    app.address = "voz.exemplo.com".into();
    app.profile.settings.name = if n == 1 { "" } else { "Rita" }.into();
    app.profile.settings.gate = 0.0;
    match n {
        2 => {
            demo.view.snapshot.servers.clear();
            app.server_name = "Os de Sempre".into();
            app.invite = "K7QF2MXR9T".into();
        }
        4 => {
            app.go(Screen::NewServer);
            app.server_name = "Os de Sempre".into();
        }
        5 => {
            let peaks = [
                (0.12, 0.05, 0.35),
                (0.24, 0.03, 0.22),
                (0.44, 0.055, 1.0),
                (0.55, 0.03, 0.45),
                (0.7, 0.045, 0.75),
                (0.8, 0.025, 0.4),
                (0.91, 0.03, 0.28),
            ];
            demo.levels = hills(91, &peaks, |i, g| g * (0.68 + 0.32 * (i * 1.15).sin()));
        }
        6 => {
            demo.view.speaking = vec![2];
            app.client.set_muted(true);
        }
        7 => app.go(Screen::Server(1)),
        8 => {
            app.go(Screen::Sound);
            let peaks = [
                (0.15, 0.03, 185.0),
                (0.21, 0.016, 110.0),
                (0.27, 0.016, 95.0),
                (0.41, 0.03, 170.0),
                (0.46, 0.018, 150.0),
                (0.55, 0.02, 120.0),
                (0.71, 0.024, 190.0),
                (0.76, 0.016, 120.0),
                (0.83, 0.018, 105.0),
            ];
            demo.levels = hills(131, &peaks, |i, g| {
                (34.0 + 10.0 * (i * 1.9).sin() + g * (0.84 + 0.16 * (i * 1.3).sin())) / 290.0
            });
            app.profile.settings.gate = (79.0_f32 / 290.0).powi(2) * LEVEL_MAX;
            app.devices = DeviceList {
                microphones: ["Headset USB", "Webcam C920"].map(|n| DeviceInfo { id: n.into(), name: n.into() }).into(),
                default_microphone: Some("Headset USB".into()),
                default_output: Some("Fones de ouvido".into()),
                ..Default::default()
            };
        }
        9 => demo.view.status = Status::Offline,
        10 => {
            // Tempo para a janela abrir e ser capturada com "3 segundos".
            let retry_at = Some(Instant::now() + Duration::from_millis(6300));
            demo.view.status = Status::Reconnecting { retry_at };
            demo.view.speaking.clear();
        }
        11 => {
            demo.mic_problem = Some(Problem::Missing);
            app.client.set_muted(true);
        }
        12 => demo.view.status = Status::ServerChanged { known: "7".into(), seen: "8".into() },
        _ => {}
    }
    if n >= 200 {
        let color = |i: usize| ServerColor::ALL[i % 5];
        let mut servers = Vec::new();
        for i in 0..6 {
            let groups = (0..i).map(|g| crowd(100 + (i * 10 + g) as i64, g * 4)).collect();
            servers.push(server(i as i64, "Nome de servidor comprido demais", color(i), groups));
        }
        demo.view.snapshot.servers = servers;
    } else if n >= 100 {
        let mut group = crowd(1, n as usize - 100);
        group.participants.push(person(0));
        demo.view.snapshot.servers[0].groups = vec![group];
        demo.view.snapshot.current_group = Some(1);
        demo.levels = vec![0.1; 91];
    }
    app.demo = Some(demo);
    true
}
