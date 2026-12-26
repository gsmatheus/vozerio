<div align="center">

# Vozerio

**Group voice calls with no sign-up.**

Open the app, pick a name, create a group or paste a friend's invite, and join the conversation.
A small Rust server of your own sits in the middle.

[![CI](https://github.com/gsmatheus/vozerio/actions/workflows/ci.yml/badge.svg)](https://github.com/gsmatheus/vozerio/actions/workflows/ci.yml)
[![Release](https://github.com/gsmatheus/vozerio/actions/workflows/release.yml/badge.svg)](https://github.com/gsmatheus/vozerio/actions/workflows/release.yml)

[Download](#download) · [Features](#features) · [Run from source](#run-from-source) · [Host a server](#host-your-own-server)

<img src="docs/screenshots/wide.png" width="49%" alt="A call in a wide window, light theme"> <img src="docs/screenshots/wide-dark.png" width="49%" alt="A call in a wide window, dark theme">

</div>

Vozerio is for talking, and for showing your screen while you do: no camera and no text chat.
The interface comes in English (default) and Brazilian Portuguese.

## Features

- **No account.** Your computer creates a unique ID on first launch. There is no e-mail, phone number or password.
- **Groups and voice rooms.** Create a group, send your friends the ready-made invite message with its short
  code like `K7QF-2MXR-9TDW`, and add more rooms when you want to split up. You see who is in each room
  before joining.
- **End-to-end encrypted calls.** The server relays the voice and the screen but cannot hear or see them.
- **Screen sharing and remote control.** Show one of your screens to the call. Someone watching can ask to use
  your mouse and keyboard; nothing happens unless you allow it, a strip stays on top while they do,
  moving your own mouse pauses theirs, and `Ctrl+Alt+Esc` takes it back.
- **See who is talking.** Everyone gets a shape drawn from their ID, the same on every computer.
  Filled means the microphone is open, ripples mean they are speaking, and an outline means muted.
- **One key to mute.** Press `M` during a call.
- **Mini window.** Shrink the call to a small floating bar that asks to stay on top of other windows.
- **Settings.** Your name, microphone and output with a microphone test, sensitivity, language, dark mode and
  the server address.
- **Remove people.** The owner of a group can take someone out, which also changes the invite code. Everyone
  else carries on without doing anything.
- **Light and dark themes**, with a layout that adapts from a narrow strip to a wide window.
- **Reconnects by itself** when the server restarts or the network drops.
- **Updates itself** from these releases when you open it, never in the middle of a call. You can turn that off
  in the settings and update with a button.

## Screenshots

### First use

<table>
  <tr>
    <td width="33%"><img src="docs/screenshots/welcome.png" alt="Welcome screen asking for your name"></td>
    <td width="33%"><img src="docs/screenshots/start.png" alt="Choice between joining with an invite and creating a group"></td>
    <td width="33%"><img src="docs/screenshots/join.png" alt="Screen to paste the invite code"></td>
  </tr>
  <tr>
    <td align="center">Pick a name</td>
    <td align="center">Join or create</td>
    <td align="center">Paste the invite</td>
  </tr>
</table>

### In a group

<table>
  <tr>
    <td width="33%"><img src="docs/screenshots/room.png" alt="A room seen from outside, with who is talking"></td>
    <td width="33%"><img src="docs/screenshots/call.png" alt="A call, light theme"></td>
    <td width="33%"><img src="docs/screenshots/call-dark.png" alt="A call, dark theme"></td>
  </tr>
  <tr>
    <td align="center">See who is in before joining</td>
    <td align="center">In the conversation</td>
    <td align="center">Dark</td>
  </tr>
</table>

<table>
  <tr>
    <td width="33%"><img src="docs/screenshots/browsing.png" alt="Looking at another group without leaving the call"></td>
    <td width="33%"><img src="docs/screenshots/invite.png" alt="Ready-made invite message with its code"></td>
    <td width="33%"><img src="docs/screenshots/members.png" alt="Group options with the list of members"></td>
  </tr>
  <tr>
    <td align="center">Look around without leaving</td>
    <td align="center">Invite friends</td>
    <td align="center">Group options</td>
  </tr>
</table>

### Settings and full rooms

<table>
  <tr>
    <td width="33%"><img src="docs/screenshots/settings.png" alt="Settings screen, light theme"></td>
    <td width="33%"><img src="docs/screenshots/settings-dark.png" alt="Settings screen, dark theme"></td>
    <td width="33%"><img src="docs/screenshots/crowd.png" alt="A call with many people"></td>
  </tr>
  <tr>
    <td align="center">Settings</td>
    <td align="center">Settings, dark</td>
    <td align="center">A full room</td>
  </tr>
</table>

### Mini window

<p align="center">
  <img src="docs/screenshots/mini.png" width="360" alt="Mini window, light theme">
  <img src="docs/screenshots/mini-dark.png" width="360" alt="Mini window, dark theme">
</p>

### Narrow window

<p align="center">
  <img src="docs/screenshots/narrow-rooms.png" width="220" alt="Voice rooms in a narrow window">
  <img src="docs/screenshots/narrow-call.png" width="220" alt="Call in a narrow window">
  <img src="docs/screenshots/narrow-menu.png" width="220" alt="Menu in a narrow window">
</p>

## Download

Ready-to-run builds for Linux and Windows (x86_64) are on the
[releases](https://github.com/gsmatheus/vozerio/releases) page. Extract the archive and open `vozerio`.

From then on the app keeps itself up to date: on launch it downloads a newer release, checks that it is
signed with the project's key, replaces itself and reopens. If the new one does not open, the previous one
is put back. This needs a folder the app can write to.

Windows may warn that it does not know the program, because it is not signed yet:
click **More info** and then **Run anyway**.

To talk to someone, you both connect to the same server: after your name, the app asks for its address.
The invite message the app writes already says which address to type.

## When the app does not open

Every launch writes a log, and the previous one is kept next to it as `vozerio-previous.log`:

| System | Log file |
| --- | --- |
| Windows | `%APPDATA%\vozerio\logs\vozerio.log` (paste the path into Explorer) |
| Linux | `~/.config/vozerio/logs/vozerio.log` |

On Windows, an error that stops the app from opening is also shown in a message box. If the file is
not even created, the program never ran: check the antivirus, SmartScreen and the Event Viewer.

If OpenGL does not start on Windows (virtual machines, remote desktop), the app reopens itself using
DirectX. Set `VOZERIO_DIRECTX=1` to force that path. If the transparent window does not open there
either, it reopens once more with square corners (`VOZERIO_DIRECTX=opaque`).

## Run from source

You need Rust 1.95 or newer, `cmake` and a C compiler. On Ubuntu, Zorin or Debian:

```bash
sudo apt install build-essential cmake pkg-config libasound2-dev nasm libclang-dev \
  libxcb1-dev libxcb-shm0-dev libxcb-randr0-dev
```

The app also needs libvpx and libyuv, linked statically from [vcpkg](https://github.com/microsoft/vcpkg)
(the server does not). Install them once and point `VCPKG_ROOT` at vcpkg. On Windows the triplet is
`x64-windows-static`, and `libclang` comes with [LLVM](https://llvm.org).

```bash
git clone https://github.com/microsoft/vcpkg ~/vcpkg && ~/vcpkg/bootstrap-vcpkg.sh
```

```bash
~/vcpkg/vcpkg install libvpx:x64-linux libyuv:x64-linux && export VCPKG_ROOT=~/vcpkg
```

Server (UDP port 4720, data in `./data`):

```bash
cargo run --release -p vozerio-server
```

App, in another terminal:

```bash
cargo run --release -p vozerio
```

To open a second app on the same computer, with another ID:

```bash
VOZERIO_HOME=/tmp/vozerio-2 cargo run --release -p vozerio
```

## Host your own server

To talk to people outside your network, the server needs a machine with **UDP port 4720** open.

The `ghcr.io/gsmatheus/vozerio-server` image has everything in it, including the SQLite database.

<details>
<summary><b>Deploying on EasyPanel</b></summary>

1. Create an **App** service and, under **Source > Docker Image**, use
   `ghcr.io/gsmatheus/vozerio-server:latest`.
2. Under **Storage**, add a **Volume** mounted at `/data`. It holds the database and the certificate;
   without it, every update erases the servers and the apps start refusing the connection.
3. Under **Advanced > Ports**, publish port **4720** to target **4720**, protocol **UDP**, and open the
   same port in the machine's firewall. Do not use the Domains tab, which is for websites only.
4. Click **Deploy**. In the app, type the machine's IP or a domain pointing to it. On Cloudflare, set
   the record to "DNS only".
5. To update automatically on each release, copy the **Deployment Trigger** from the **Deployments**
   tab and save it as the `EASYPANEL_DEPLOY_URL` secret under
   **Settings > Secrets and variables > Actions** on GitHub.

Run a single copy of the service: the database and the calls live inside it.

</details>

Apps and server must speak the same protocol; 0.0.4 to 0.0.7 do, and screen sharing changed it
after that, so update the server and the apps together. Coming from 0.0.3 or older, update both
together and restart the server: old data is converted automatically. Invites from before stop working: the
owner of each group connects first, which creates its new code, and every member pastes that code once
under "Create or join another group".

## How it works

```mermaid
flowchart LR
    A[App] -- "control + voice (QUIC / UDP 4720)" --> S[(Server + SQLite)]
    B[App] <--> S
    C[App] <--> S
```

| Part | Folder | What it does |
| --- | --- | --- |
| Protocol | `crates/protocol` | Messages exchanged between app and server |
| Server | `crates/server` | Checks the ID, stores groups and rooms (SQLite) and relays encrypted voice |
| Screen | `crates/screen` | Screen capture, video and remote mouse and keyboard |
| App core | `crates/client-core` | Identity, connection, encryption, microphone, codec and playback |
| App | `crates/app` | Screens (egui) |

- **Unique ID:** on first launch the app creates an Ed25519 key pair. The public key is your ID; the
  private key stays in `~/.config/vozerio/identity.key` (Linux) or
  `%APPDATA%\vozerio\identity.key` (Windows) and never leaves the computer. Lose the file and you lose
  the ID, so keep a copy. Anyone who copies it can pose as you.
- **Voice:** Opus at a constant 32 kbps over QUIC datagrams. The server copies each frame to the rest
  of the group and cannot decode it.
- **Screen:** VP9 video, one QUIC stream per frame, sent only to who asked to watch. Frames and remote
  input are encrypted like the voice, and the server accepts input only from the person you allowed.
- **End-to-end encryption:** each call is an [MLS](https://www.rfc-editor.org/rfc/rfc9420) group, and
  every frame is encrypted with [SFrame](https://www.rfc-editor.org/rfc/rfc9605). Keys change whenever
  someone joins or leaves. The list of people in a call comes from the key group, not from the server.
- **Invite code:** 12 characters, used only to get in. With Argon2id the app turns it into a lookup the
  server can match and a key that opens an envelope holding the server's key. The server never receives
  the code. Send it only to people you want to hear you.
- **Server key:** a random 128-bit key that the owner's app makes and nobody types. Without it nobody
  joins a call, not even whoever runs the server. When the owner removes someone or asks for a new code,
  their app makes a new key and sends it to each remaining member, encrypted to their ID.
- **Connection:** app and server talk over TLS 1.3. The app remembers the certificate on first
  connection and refuses it if it changes.
- **Abuse limits:** the server limits connections, new IDs and new groups per address and in total.
  Some panels hide the visitor's address behind one of their own, so the per-address limits are
  generous.

## Known limits

- No echo cancellation: use headphones.
- The server still knows who is in each group, their IP addresses, when they speak, and the names of
  groups and rooms. It can drop or delay a call, but not listen to it.
- There is no ban list: someone who was removed can come back if they are given the new code.
- Removing someone goes through the server, so a dishonest server could pretend to have done it. The
  removed person still gets none of the new keys.
- A new key reaches the others only while the owner's app is connected.
- Whoever runs the server can try to guess a code from the envelope it stores. There are about 8×10¹⁷
  codes and each try costs 64 MiB of memory, but change the code if you think it leaked.
- A member who has the current code, working with a dishonest server, could hand newcomers a false key.
- Networks that block UDP cannot connect.
- The mini window cannot stay on top on Wayland.
- Screens cannot be shared from a Linux Wayland session.
- When the controlling side is Windows, the Windows key and Alt+Tab act on their own computer.
- There is no macOS build.

## Development

```bash
cargo test --workspace
```

```bash
cargo clippy --workspace --all-targets --features vozerio/demo -- -D warnings
```

To open a screen with sample data and no server, use `demo` mode. Numbers 1 to 45 are screens,
`100 + N` is a call with N more people and `200` is a list of many groups. Add `VOZERIO_DARK=1` for the
dark theme or `VOZERIO_LANG=pt-BR` for Portuguese:

```bash
VOZERIO_DEMO=4 cargo run -p vozerio --features demo
```

### Translations

Every text of the interface is in `crates/app/lang/`, one JSON file per language, all with the same
keys (a test checks it). To add a language, create its file, add a variant to `Language` in
`crates/client-core/src/profile.rs` and list the file in `crates/app/src/i18n.rs`.

### Releasing a version

Commits on `main` only run the tests. To release, with everything committed:

```bash
./release.sh 0.0.5
```

It bumps the version, creates the `v0.0.5` tag and pushes it. GitHub then runs the tests, builds the
Linux and Windows programs, publishes the server image, creates the release and notifies EasyPanel. The release includes a signed
`update.json` that installed apps update themselves from, signed with the `VOZERIO_SIGNING_KEY` secret;
its public half is in `crates/app/src/update.rs`.

To ship an app that connects to a server without asking, set the repository variable
`VOZERIO_DEFAULT_SERVER` to its address. The address then travels inside the public download.

## License

Vozerio is licensed under the [GNU AGPL 3.0](LICENSE). Code taken from other projects keeps its own
license, listed in [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
