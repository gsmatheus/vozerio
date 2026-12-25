//! Tudo do app que não é tela: identidade, conexão com o servidor e áudio.

pub mod audio;
pub mod client;
pub mod e2ee;
pub mod invite;
mod keys;
pub mod jitter;
pub mod net;
pub mod profile;

pub use client::{Client, Status, View};
pub use invite::Invite;
pub use profile::Profile;
