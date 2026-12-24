//! Tudo do app que não é tela: identidade, conexão com o servidor e áudio.

pub mod audio;
pub mod client;
pub mod jitter;
pub mod net;
pub mod profile;

pub use client::{Client, Status, View};
pub use profile::Profile;
