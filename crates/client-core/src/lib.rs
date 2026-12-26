//! Everything in the app that is not the screen: identity, server connection and sound.

pub mod audio;
pub mod client;
pub mod e2ee;
pub mod invite;
pub mod jitter;
mod keys;
mod membership;
pub mod net;
pub mod profile;
pub mod screen;
mod vault;

pub use client::{Client, JoinError, Notice, Status, View};
pub use net::Failure;
pub use profile::{Language, Profile};
