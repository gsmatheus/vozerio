//! Sharing a screen and using someone's mouse and keyboard, through a real server.

mod common;

use common::*;
use std::time::{Duration, Instant};
use tokio::time::timeout;
use vozerio_client_core::{
    Client, View,
    net::Link,
    screen::{Action, Frame, Key, Turn},
};
use vozerio_protocol::*;

const SHORT: Duration = Duration::from_millis(400);
const LONG: Duration = Duration::from_secs(8);

fn id(n: u8) -> UserId {
    key(n).verifying_key().to_bytes()
}

fn person(view: &View, user: UserId) -> Option<Participant> {
    let group = view.snapshot.current_group.filter(|_| view.secured)?;
    let groups = view.snapshot.servers.iter().flat_map(|s| &s.groups);
    groups.filter(|g| g.id == group).flat_map(|g| &g.participants).find(|p| p.user == user).cloned()
}

fn talking(view: &View) -> usize {
    (1..=9).filter(|n| person(view, id(*n)).is_some()).count()
}

/// Waiting on the screen blocks, as it does in the threads of the app.
fn blocking<T>(f: impl FnOnce() -> T) -> T {
    tokio::task::block_in_place(f)
}

/// Apps in the same encrypted call, and the group.
async fn call(dir: &Dir, addr: &str, names: &[&str]) -> (Vec<Client>, GroupId) {
    let mut apps = Vec::new();
    for (n, name) in (1..).zip(names) {
        let client = app(dir, addr, n, name);
        wait(&client, "connecting", |v| v.fingerprint.is_some()).await;
        apps.push(client);
    }
    apps[0].create_server("Home", ServerColor::Ipe);
    let has_code =
        |c: &Client| c.view().snapshot.servers.first().is_some_and(|s| c.code_for(s).is_some());
    wait(&apps[0], "having the code", |_| has_code(&apps[0])).await;
    let server = apps[0].view().snapshot.servers[0].clone();
    let code = apps[0].code_for(&server).unwrap();
    for client in &apps[1..] {
        client.join(&code).unwrap();
        wait(client, "joining", |_| has_code(client)).await;
    }
    let group = server.groups[0].id;
    for client in &apps {
        client.enter_group(group);
    }
    for client in &apps {
        wait(client, "the encrypted call", |v| talking(v) == names.len()).await;
    }
    (apps, group)
}

/// Sends the next frame, whole when asked to. Says whether it was.
fn show(client: &Client, run: u32, n: u32, size: usize) -> bool {
    let Turn::Go(whole) = blocking(|| client.screen.frame_turn(run, LONG)) else { panic!("no turn to send {n}") };
    let mut data = vec![7; size];
    data[..4].copy_from_slice(&n.to_be_bytes());
    client.screen.send_frame(run, &Frame { whole: whole || n == 0, data });
    whole || n == 0
}

fn number(frame: &Frame) -> u32 {
    u32::from_be_bytes(frame.data[..4].try_into().unwrap())
}

fn see(client: &Client, run: u32) -> Frame {
    match blocking(|| client.screen.next_frame(run, LONG)) {
        Turn::Go(frame) => frame,
        other => panic!("no frame: {other:?}"),
    }
}

async fn shares(client: &Client, others: &[&Client], user: UserId) -> u32 {
    let run = client.share_screen();
    for other in others {
        wait(other, "the screen being offered", |v| person(v, user).is_some_and(|p| p.sharing)).await;
    }
    run
}

#[tokio::test(flavor = "multi_thread")]
async fn a_screen_reaches_who_watches_it() {
    let dir = Dir::new("screen");
    let addr = server(&dir, Limits::default());
    let (apps, _) = call(&dir, &addr, &["Ana", "Bia", "Caio"]).await;
    let [ana, bia, caio] = &apps[..] else { panic!() };

    let shown = shares(ana, &[bia, caio], id(1)).await;
    // Frames from before anyone watched.
    for n in 0..5 {
        show(ana, shown, n, 1000);
    }
    let watched = bia.watch(Some(id(1)));
    // Bia came in the middle: a whole frame is asked for and is the first she sees.
    let mut sent = 5;
    let first = loop {
        show(ana, shown, sent, 60_000);
        sent += 1;
        if let Turn::Go(frame) = blocking(|| bia.screen.next_frame(watched, Duration::from_millis(30))) {
            break frame;
        }
        assert!(sent < 300, "no frame arrived");
    };
    assert!(first.whole);
    let start = number(&first);
    for expected in start + 1..=start + 60 {
        show(ana, shown, sent, 60_000);
        sent += 1;
        let frame = see(bia, watched);
        assert_eq!((number(&frame), frame.data.len()), (expected, 60_000), "a frame lost or out of order");
    }

    // Caio is in the call, but did not ask to watch.
    assert_eq!(caio.screen.next_frame(0, Duration::ZERO), Turn::Stopped);
    let other = caio.watch(Some(id(1)));
    while blocking(|| caio.screen.next_frame(other, Duration::from_millis(30))) == Turn::Wait {
        show(ana, shown, sent, 1000);
        sent += 1;
        assert!(sent < 600, "Caio did not get to watch");
    }

    ana.stop_sharing();
    for (who, run) in [(bia, watched), (caio, other)] {
        wait(who, "the end of the screen", |v| person(v, id(1)).is_some_and(|p| !p.sharing)).await;
        while matches!(who.screen.next_frame(run, Duration::ZERO), Turn::Go(_)) {}
        assert_eq!(who.screen.next_frame(run, Duration::ZERO), Turn::Stopped);
    }
    assert_eq!(ana.screen.frame_turn(shown, Duration::ZERO), Turn::Stopped);
}

#[tokio::test(flavor = "multi_thread")]
async fn control_needs_permission_and_ends_with_it() {
    let dir = Dir::new("control");
    let addr = server(&dir, Limits::default());
    let (apps, _) = call(&dir, &addr, &["Ana", "Bia", "Caio"]).await;
    let [ana, bia, caio] = &apps[..] else { panic!() };
    let shown = shares(ana, &[bia, caio], id(1)).await;
    let press = |down| Action::Key { key: Key::Char('ç'), down };

    bia.watch(Some(id(1)));
    caio.watch(Some(id(1)));
    assert!(!bia.screen.control(&[press(true)]), "there is no permission yet");
    bia.ask_control(id(1));
    wait(ana, "the request", |v| v.control_asked.is_some_and(|a| a.0 == id(2))).await;
    assert_eq!(ana.screen.next_action(shown, Duration::ZERO), Turn::Wait);

    ana.allow_control(Some(id(2))).unwrap();
    assert_eq!(ana.view().control_asked, None);
    wait(bia, "the permission", |_| bia.screen.can_control()).await;
    wait(caio, "seeing who controls", |v| person(v, id(1)).unwrap().control.is_some_and(|c| c.user == id(2))).await;
    assert!(!caio.screen.can_control() && !caio.screen.control(&[press(true)]));

    let actions = [Action::Move { x: 65535, y: 0 }, press(true), Action::Text("ação €".into())];
    assert!(bia.screen.control(&actions));
    for action in &actions {
        assert_eq!(blocking(|| ana.screen.next_action(shown, LONG)), Turn::Go(action.clone()));
    }

    // A key held for long stays down: the app of who holds it keeps saying it is there.
    let long = Duration::from_millis(2600);
    assert_eq!(blocking(|| ana.screen.next_action(shown, long)), Turn::Wait);

    // Taken back: the key held is let go of, and nothing else gets in.
    ana.allow_control(None).unwrap();
    assert_eq!(ana.screen.next_action(shown, Duration::ZERO), Turn::Go(press(false)));
    bia.screen.control(&[press(true)]);
    wait(bia, "losing the permission", |_| !bia.screen.can_control()).await;
    assert!(!bia.screen.control(&[press(true)]));
    assert_eq!(blocking(|| ana.screen.next_action(shown, SHORT)), Turn::Wait);

    // It passes to someone else, and ends when they stop watching.
    caio.ask_control(id(1));
    wait(ana, "the request", |v| v.control_asked.is_some_and(|a| a.0 == id(3))).await;
    ana.allow_control(Some(id(3))).unwrap();
    wait(caio, "the permission", |_| caio.screen.can_control()).await;
    assert!(!bia.screen.can_control());
    assert!(caio.screen.control(&[press(true)]));
    assert_eq!(blocking(|| ana.screen.next_action(shown, LONG)), Turn::Go(press(true)));
    caio.watch(None);
    assert_eq!(blocking(|| ana.screen.next_action(shown, LONG)), Turn::Go(press(false)));
    wait(ana, "the end of control", |v| person(v, id(1)).unwrap().control.is_none()).await;

    // Asking, giving up and being told no: the owner sees each request once, with its number.
    let asking = |v: &View| person(v, id(1)).is_some() && person(v, id(2)).unwrap().asking.is_some();
    bia.ask_control(id(1));
    wait(bia, "seeing the request", asking).await;
    wait(ana, "the request", |v| v.control_asked.is_some_and(|a| a.0 == id(2))).await;
    let first = ana.view().control_asked.unwrap().1;
    assert_eq!(person(&ana.view(), id(2)).unwrap().watching, Some(id(1)), "who is watching shows up");
    bia.leave_control();
    wait(ana, "the request going away", |v| v.control_asked.is_none()).await;
    bia.ask_control(id(1));
    wait(ana, "the second request", |v| v.control_asked.is_some_and(|a| a.0 == id(2) && a.1 != first)).await;
    wait(bia, "seeing the request", asking).await;
    ana.refuse_control(id(2));
    wait(bia, "the refusal", |v| !asking(v)).await;
    assert!(!bia.screen.can_control() && ana.view().control_asked.is_none());

    // While the owner uses the mouse, what was held is let go of and nothing else gets in.
    ana.allow_control(Some(id(2))).unwrap();
    wait(bia, "the permission", |_| bia.screen.can_control()).await;
    assert!(bia.screen.control(&[press(true)]));
    assert_eq!(blocking(|| ana.screen.next_action(shown, LONG)), Turn::Go(press(true)));
    let held = |why| move |v: &View| person(v, id(1)).unwrap().hold == why;
    ana.hold_control(Some(Hold::OwnerActive));
    assert_eq!(ana.screen.next_action(shown, Duration::ZERO), Turn::Go(press(false)));
    wait(bia, "the pause", held(Some(Hold::OwnerActive))).await;
    assert!(bia.screen.control(&[press(true)]));
    assert_eq!(blocking(|| ana.screen.next_action(shown, SHORT)), Turn::Wait);
    ana.hold_control(None);
    wait(bia, "the end of the pause", held(None)).await;
    assert!(bia.screen.control(&[press(true), press(false)]));
    assert_eq!(blocking(|| ana.screen.next_action(shown, LONG)), Turn::Go(press(true)));
    assert_eq!(blocking(|| ana.screen.next_action(shown, LONG)), Turn::Go(press(false)));

    // Who controls may give it back.
    bia.leave_control();
    wait(ana, "the end of control", |v| person(v, id(1)).unwrap().control.is_none()).await;
    assert!(!bia.screen.can_control());

    // The same when who controls drops, and leaving the call ends the share.
    ana.allow_control(Some(id(2))).unwrap();
    wait(bia, "the permission", |_| bia.screen.can_control()).await;
    assert!(bia.screen.control(&[press(true)]));
    assert_eq!(blocking(|| ana.screen.next_action(shown, LONG)), Turn::Go(press(true)));
    bia.disconnect();
    assert_eq!(blocking(|| ana.screen.next_action(shown, LONG)), Turn::Go(press(false)));
    ana.send(ClientMsg::LeaveGroup);
    assert_eq!(blocking(|| ana.screen.next_action(shown, LONG)), Turn::Stopped);
    assert_eq!(ana.screen.frame_turn(shown, Duration::ZERO), Turn::Stopped);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slow_viewer_skips_ahead_without_holding_the_others() {
    let dir = Dir::new("slow");
    let addr = server(&dir, Limits::default());
    let (apps, _) = call(&dir, &addr, &["Ana", "Bia", "Caio"]).await;
    let [ana, bia, caio] = &apps[..] else { panic!() };
    let shown = shares(ana, &[bia, caio], id(1)).await;
    let fast = bia.watch(Some(id(1)));
    let slow = caio.watch(Some(id(1)));

    // Caio's decoder is stuck. Bia goes on: only whole frames, asked for by Caio, may jump ahead.
    let (mut n, mut seen) = (0, 0);
    let begin = Instant::now();
    while begin.elapsed() < Duration::from_secs(3) {
        show(ana, shown, n, 20_000);
        n += 1;
        while let Turn::Go(_) = blocking(|| bia.screen.next_frame(fast, Duration::from_millis(5))) {
            seen += 1;
        }
    }
    assert!(seen > n * 8 / 10, "Bia saw {seen} of {n}");

    // Back, Caio starts from a recent whole frame, not from the old ones.
    let frame = loop {
        match blocking(|| caio.screen.next_frame(slow, Duration::from_millis(20))) {
            Turn::Go(frame) => break frame,
            _ => _ = show(ana, shown, n, 20_000),
        }
        n += 1;
    };
    assert!(frame.whole);
    let mut waiting = 1;
    while let Turn::Go(_) = caio.screen.next_frame(slow, Duration::ZERO) {
        waiting += 1;
    }
    assert!(waiting <= 8, "{waiting} frames were waiting");
}

#[tokio::test(flavor = "multi_thread")]
async fn someone_joining_does_not_end_the_screen_or_the_control() {
    let dir = Dir::new("joining");
    let addr = server(&dir, Limits::default());
    let (apps, group) = call(&dir, &addr, &["Ana", "Bia"]).await;
    let [ana, bia] = &apps[..] else { panic!() };
    let caio = app(&dir, &addr, 3, "Caio");
    let server = ana.view().snapshot.servers[0].clone();
    wait(&caio, "connecting", |v| v.fingerprint.is_some()).await;
    caio.join(&ana.code_for(&server).unwrap()).unwrap();
    wait(&caio, "joining", |v| v.snapshot.servers.first().is_some_and(|s| caio.code_for(s).is_some())).await;

    let shown = shares(ana, &[bia], id(1)).await;
    let watched = bia.watch(Some(id(1)));
    bia.ask_control(id(1));
    wait(ana, "the request", |v| v.control_asked.is_some_and(|a| a.0 == id(2))).await;
    ana.allow_control(Some(id(2))).unwrap();
    wait(bia, "the permission", |_| bia.screen.can_control()).await;

    caio.enter_group(group);
    let (mut n, mut after) = (0, 0);
    while after < 30 {
        show(ana, shown, n, 5_000);
        n += 1;
        let got = matches!(blocking(|| bia.screen.next_frame(watched, Duration::from_millis(20))), Turn::Go(_));
        if got && talking(&bia.view()) == 3 && talking(&ana.view()) == 3 {
            after += 1;
        }
        assert!(n < 1000, "the screen stopped after {after} frames");
    }
    assert!(bia.screen.can_control());
    assert!(bia.screen.control(&[Action::Wheel { x: 0, y: -1 }]));
    assert_eq!(blocking(|| ana.screen.next_action(shown, LONG)), Turn::Go(Action::Wheel { x: 0, y: -1 }));
    // And whoever just came can watch.
    let other = caio.watch(Some(id(1)));
    while blocking(|| caio.screen.next_frame(other, Duration::from_millis(20))) == Turn::Wait {
        show(ana, shown, n, 5_000);
        n += 1;
        assert!(n < 1500, "Caio did not get to watch");
    }
}

// Against a server that has to hold on its own, whatever the apps do.

async fn raw_call(addr: &str, count: u8) -> (Vec<Link>, GroupId) {
    let mut links = Vec::new();
    for n in 1..=count {
        links.push(join(addr, n, &format!("Person {n}")).await);
    }
    let (create, lookup) = new_server();
    send(&mut links[0], create).await;
    let group = state_where(&mut links[0], |s| !s.servers.is_empty()).await.servers[0].groups[0].id;
    for link in &mut links[1..] {
        send(link, ClientMsg::JoinServer { lookup }).await;
        state_where(link, |s| !s.servers.is_empty()).await;
    }
    for link in &mut links {
        send(link, enter(group)).await;
        state_where(link, |s| s.current_group == Some(group)).await;
    }
    (links, group)
}

async fn put(link: &Link, packet: &[u8]) -> bool {
    let Ok(Ok(mut stream)) = timeout(SHORT, link.conn.open_uni()).await else { return false };
    stream.write_all(packet).await.is_ok() && stream.finish().is_ok()
}

async fn gets(link: &Link) -> Option<Vec<u8>> {
    let mut stream = timeout(SHORT, link.conn.accept_uni()).await.ok()?.unwrap();
    Some(stream.read_to_end(MAX_FRAME_BYTES).await.unwrap())
}

async fn error(link: &mut Link) -> Refusal {
    next(link, |m| match m {
        ServerMsg::Error(reason) => Some(reason),
        _ => None,
    })
    .await
}

fn participant(s: &Snapshot, user: UserId) -> Option<&Participant> {
    s.servers.iter().flat_map(|s| &s.groups).flat_map(|g| &g.participants).find(|p| p.user == user)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_server_only_passes_what_was_allowed() {
    let dir = Dir::new("allowed");
    let addr = server(&dir, Limits::default());
    let (mut links, _) = raw_call(&addr, 3).await;
    let [ana, bia, caio] = &mut links[..] else { panic!() };
    let (whole, part, input) = ([PACKET_KEYFRAME, 1], [PACKET_FRAME, 2], [PACKET_INPUT, 3]);

    // Whoever neither shares nor controls cannot even open a stream.
    assert!(!put(caio, &whole).await);
    send(bia, ClientMsg::Watch(Some(id(1)))).await;
    assert_eq!(error(bia).await, Refusal::NotSharing);
    send(ana, ClientMsg::AllowControl(Some(Control { user: id(2), grant: 1 }))).await;
    assert_eq!(error(ana).await, Refusal::NotSharing);

    send(ana, ClientMsg::ShareScreen(true)).await;
    state_where(bia, |s| participant(s, id(1)).is_some_and(|p| p.sharing)).await;
    send(ana, ClientMsg::Watch(Some(id(1)))).await;
    assert_eq!(error(ana).await, Refusal::NotSharing, "nobody watches themselves");
    send(bia, ClientMsg::AskControl(id(1))).await;
    assert_eq!(error(bia).await, Refusal::NotWatching);
    send(ana, ClientMsg::AllowControl(Some(Control { user: id(2), grant: 1 }))).await;
    assert_eq!(error(ana).await, Refusal::NotWatching);

    // A frame goes only to who watches, starting from a whole one, which the server asks for.
    send(bia, ClientMsg::Watch(Some(id(1)))).await;
    next(ana, |m| matches!(m, ServerMsg::KeyframeWanted).then_some(())).await;
    assert!(put(ana, &part).await && put(ana, &whole).await && put(ana, &part).await);
    assert_eq!(gets(bia).await.unwrap(), whole);
    assert_eq!(gets(bia).await.unwrap(), part);
    assert!(gets(caio).await.is_none());
    // Unknown, empty and oversized packets go nowhere and do no harm.
    assert!(put(ana, &[9, 9]).await && put(ana, &[]).await);
    put(ana, &vec![PACKET_KEYFRAME; MAX_FRAME_BYTES + 1]).await;
    assert!(put(ana, &part).await);
    assert_eq!(gets(bia).await.unwrap(), part);

    send(ana, ClientMsg::AllowControl(Some(Control { user: id(2), grant: 1 }))).await;
    state_where(bia, |s| participant(s, id(1)).is_some_and(|p| p.control.is_some())).await;
    assert!(put(bia, &input).await);
    assert_eq!(gets(ana).await.unwrap(), input);
    let mut large = vec![0; MAX_INPUT_BYTES + 1];
    large[0] = PACKET_INPUT;
    put(bia, &large).await;
    // Who controls does not show a screen, and who watches does not control.
    assert!(put(bia, &whole).await);
    put(caio, &input).await;
    assert!(gets(ana).await.is_none());
    assert!(gets(caio).await.is_none());

    // Taken back, what was still on the way is thrown away.
    send(ana, ClientMsg::AllowControl(None)).await;
    state_where(bia, |s| participant(s, id(1)).is_some_and(|p| p.control.is_none())).await;
    put(bia, &input).await;
    assert!(gets(ana).await.is_none());

    // Out of the call, the screen is over, and it does not come back by itself.
    send(ana, ClientMsg::LeaveGroup).await;
    state_where(bia, |s| participant(s, id(1)).is_none()).await;
    put(ana, &whole).await;
    assert!(gets(bia).await.is_none());
    send(ana, ClientMsg::ShareScreen(true)).await;
    assert_eq!(error(ana).await, Refusal::NotInCall);
}

#[tokio::test(flavor = "multi_thread")]
async fn voice_gets_through_with_a_screen_beside_it() {
    let dir = Dir::new("beside");
    let addr = server(&dir, Limits::default());
    let (mut links, _) = raw_call(&addr, 2).await;
    let mut bia = links.pop().unwrap();
    let mut ana = links.pop().unwrap();
    send(&mut ana, ClientMsg::ShareScreen(true)).await;
    state_where(&mut bia, |s| participant(s, id(1)).is_some_and(|p| p.sharing)).await;
    send(&mut bia, ClientMsg::Watch(Some(id(1)))).await;
    next(&mut ana, |m| matches!(m, ServerMsg::KeyframeWanted).then_some(())).await;

    let conn = ana.conn.clone();
    let frames = tokio::spawn(async move {
        // 100 kB at 30 frames per second: 24 Mbit/s, much more than a screen normally takes.
        let mut packet = vec![0; 100_000];
        packet[0] = PACKET_KEYFRAME;
        let mut tick = tokio::time::interval(Duration::from_millis(33));
        loop {
            tick.tick().await;
            let mut stream = conn.open_uni().await.unwrap();
            stream.set_priority(-1).unwrap();
            stream.write_all(&packet).await.unwrap();
            stream.finish().unwrap();
        }
    });
    let conn = bia.conn.clone();
    let watching = tokio::spawn(async move {
        let mut count = 0;
        while let Ok(Ok(mut stream)) = timeout(SHORT, conn.accept_uni()).await {
            assert_eq!(stream.read_to_end(MAX_FRAME_BYTES).await.unwrap().len(), 100_000);
            count += 1;
        }
        count
    });
    let begin = Instant::now();
    let conn = bia.conn.clone();
    let hearing = tokio::spawn(async move {
        let mut delays = Vec::new();
        while let Ok(Ok(packet)) = timeout(SHORT, conn.read_datagram()).await {
            let sent = Duration::from_micros(u64::from_be_bytes(packet[5..13].try_into().unwrap()));
            delays.push(begin.elapsed() - sent);
        }
        delays
    });
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    for _ in 0..250 {
        tick.tick().await;
        let mut voice = vec![0; 90];
        voice[1..9].copy_from_slice(&(begin.elapsed().as_micros() as u64).to_be_bytes());
        ana.conn.send_datagram(voice.into()).unwrap();
    }
    frames.abort();
    let (count, mut delays) = (watching.await.unwrap(), hearing.await.unwrap());
    delays.sort();
    let late = delays[delays.len() * 95 / 100];
    println!("{} of 250 voice packets, 95% within {late:?}, {count} frames", delays.len());
    assert!(delays.len() >= 245, "voice lost: {} of 250", delays.len());
    assert!(late < Duration::from_millis(40), "voice late: {late:?}");
    assert!(count > 130, "only {count} frames");
}
