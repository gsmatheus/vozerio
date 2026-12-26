# Where these files come from

RustDesk 1.5.5, commit c8fcee54fa301850cbe22190e0c2dc38ba4f67bf, https://github.com/rustdesk/rustdesk

- `src/x11`, `src/dxgi`, `src/capture_*.rs`, `src/convert.rs`, `src/vpx*.rs`, `src/bindings` and most of `src/lib.rs`:
  `libs/scrap`, declared MIT in its Cargo.toml (author: Ram <quadrupleslap@gmail.com>). It has no license file.
- `src/input` except `xdo.rs`: `libs/enigo`, MIT (`LICENSE-enigo`).
- `src/input/xdo.rs`, `src/probe.rs`, `build.rs` and `codec_thread_num`: written for Vozerio.

Both folders live in a repository that is AGPL-3.0 as a whole.
