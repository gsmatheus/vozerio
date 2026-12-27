<div align="center">

# Vozerio

**Voice calls and screen sharing between friends. Simple and light.**

[![CI](https://github.com/gsmatheus/vozerio/actions/workflows/ci.yml/badge.svg)](https://github.com/gsmatheus/vozerio/actions/workflows/ci.yml)
[![Release](https://github.com/gsmatheus/vozerio/actions/workflows/release.yml/badge.svg)](https://github.com/gsmatheus/vozerio/actions/workflows/release.yml)

<img src="docs/screenshots/call.png" width="49%" alt="A voice call, light theme"> <img src="docs/screenshots/control-dark.png" width="49%" alt="Controlling a friend's screen, dark theme">

</div>

## About

Vozerio was made for friends to use among friends. You talk by voice, and when someone needs a hand, you
show your screen and, if you want, lend your mouse and keyboard. A small server of your own sits in the middle.

That is all it does, on purpose. There is no text chat, camera, feed, bot or account, and none of the rest
that most call apps carry, so it stays small and easy to use.

## What it does

- **Voice rooms** in private groups, joined with a short code like `K7QF-2MXR-9TDW`.
- **Screen sharing**, with **remote control** only when you allow it. Moving your mouse takes over, and
  `Ctrl+Alt+Esc` ends it.
- **No sign-up.** Your computer creates its own ID on first launch.
- **End-to-end encrypted.** The server passes the voice and the screen along but cannot hear or see them.
- Mini window, `M` to mute, light and dark themes, English and Brazilian Portuguese, and it updates itself.

## Sharing your screen

<table>
  <tr>
    <td width="50%"><img src="docs/screenshots/share.png" alt="Choosing which screen to show"></td>
    <td width="50%"><img src="docs/screenshots/watch.png" alt="Watching a friend's screen, with a button to ask for control"></td>
  </tr>
  <tr>
    <td align="center">Choose a screen</td>
    <td align="center">Watch, and ask for control</td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/screenshots/request.png" alt="Question asking whether to allow control"></td>
    <td width="50%"><img src="docs/screenshots/controlled.png" alt="Strip on top of the screen while a friend is in control"></td>
  </tr>
  <tr>
    <td align="center">You decide</td>
    <td align="center">A strip stays on top, with a stop button</td>
  </tr>
</table>

<p align="center">
  <img src="docs/screenshots/invite.png" width="49%" alt="Ready-made invite message with its code">
  <img src="docs/screenshots/mini.png" width="36%" alt="Mini window">
</p>

## Using it

1. Download it for Linux or Windows from the [latest release](https://github.com/gsmatheus/vozerio/releases/latest),
   extract and open `vozerio`. On Windows, if a warning appears, click **More info** and **Run anyway**.
2. Type your name and the address of your group's server.
3. Create a group and send the invite, or paste the one you received.

Use headphones: there is no echo cancellation. Screens cannot be shared from a Linux Wayland session, a
Windows computer cannot send the Windows key or Alt+Tab to the other side, and there is no macOS build.

## Your own server

The image `ghcr.io/gsmatheus/vozerio-server` has everything in it. Give it a volume at `/data` and open
**UDP port 4720**.

## More

[How it works](docs/how-it-works.md): architecture, encryption, known limits, building from source, hosting
and releasing.

## License

[GNU AGPL 3.0](LICENSE). Code taken from other projects keeps its own license, listed in
[THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
