# Third-party code

Vozerio is licensed under the GNU AGPL 3.0 (`LICENSE`). The parts below come from other projects.

| Where | From | License |
| --- | --- | --- |
| `crates/screen` (screen capture, video) | [RustDesk](https://github.com/rustdesk/rustdesk) `libs/scrap`, by Ram and RustDesk contributors | declared MIT in its `Cargo.toml` |
| `crates/screen/src/input` (mouse and keyboard) | RustDesk `libs/enigo`, originally by pythoneer | MIT, `crates/screen/LICENSE-enigo` |
| `vendor/egui-winit` | [egui](https://github.com/emilk/egui) | MIT OR Apache-2.0, used under Apache-2.0 |

Details of what was copied are in `crates/screen/ORIGIN.md` and `vendor/egui-winit/ORIGIN.md`.

The programs also include [libvpx](https://chromium.googlesource.com/webm/libvpx) and
[libyuv](https://chromium.googlesource.com/libyuv/libyuv), linked statically, both under BSD licenses.
Every release package carries these
texts in `LICENSES.txt`. The source code of each release is at
<https://github.com/gsmatheus/vozerio>, under its version tag.
