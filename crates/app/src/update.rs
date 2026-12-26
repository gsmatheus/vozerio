//! Updating from the project's GitHub releases.
//!
//! Each release carries `update.json`, which names every system's program and its hash, signed with
//! a key whose public half is compiled in here: a file swapped on the way, or in the release, is
//! refused. The new program takes the old one's place and is opened; if it does not get to show its
//! window, the old one is put back. With automatic updates off, nothing happens until it is asked for.

use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::SeqCst},
        mpsc::{Receiver, Sender, channel},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, bail, ensure};
use ed25519_dalek::{Signature, VerifyingKey};
use eframe::egui::Context;
use flate2::read::GzDecoder;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use ureq::{Agent, tls::TlsConfig};
use vozerio_protocol::PROTOCOL_VERSION;

/// Public half of the release key; the private one only exists as the `VOZERIO_SIGNING_KEY` secret of
/// the repository. Changing it leaves installed apps unable to update by themselves.
const KEY: &str = "44b5dc4de8ebad05d7b243a713514fe5d9e55419b57ae0cf1cc3b92a6338d805";
const RELEASES: &str = "https://github.com/gsmatheus/vozerio/releases";

pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
const TARGET: &str = if cfg!(windows) { "windows-x86_64" } else { "linux-x86_64" };
const LARGEST_MANIFEST: u64 = 64 * 1024;
const LARGEST_PROGRAM: u64 = 200 * 1024 * 1024;
/// How long the new program has to show its window.
const START: Duration = Duration::from_secs(60);

#[derive(Deserialize)]
struct Manifest {
    version: String,
    protocol: u32,
    assets: BTreeMap<String, Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    sha256: String,
    size: u64,
}

/// A newer version, downloaded and checked.
struct Ready {
    version: String,
    protocol: u32,
    program: Vec<u8>,
}

enum Message {
    /// There is a newer version, on its way.
    Downloading(String),
    Ready(Ready),
    Latest,
    Unreachable,
    /// The new program is open: this one can close.
    Installed,
    Failed(String),
}

/// What the app has to say or do about an update.
pub enum Update {
    /// Downloaded, waiting for a good moment.
    Waiting(String),
    Restarting(String),
    /// Open the new one and close this one: done, the window can go.
    Close,
    /// There is a newer version, but it could not put itself in place.
    Failed(String),
    /// This is the new version, just installed.
    Updated(String),
}

/// Where the search for a newer version stands, for the settings to say.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum Progress {
    #[default]
    Idle,
    Checking,
    Latest,
    Unreachable,
    Downloading(String),
    /// Downloaded; automatic updates are off, so it waits to be asked for.
    Available(String),
    AfterCall(String),
    /// It speaks a protocol the server does not speak yet.
    AfterServer(String),
    Installing(String),
    Failed(String),
}

pub struct Updater {
    ctx: Context,
    /// The program as it was opened: once replaced, the system no longer says where it is.
    exe: PathBuf,
    /// Holds the version that did not start, so it is not tried again.
    skip: PathBuf,
    sender: Sender<Message>,
    messages: Receiver<Message>,
    looking: Arc<AtomicBool>,
    looked_again: bool,
    ready: Option<Ready>,
    /// The person pressed the button: what is found gets installed, automatic or not.
    asked: bool,
    progress: Progress,
    frames: u8,
}

impl Updater {
    /// Looks for a newer version right away, if `auto`. Only released programs update themselves.
    pub fn start(ctx: &Context, dir: &Path, auto: bool) -> Option<Self> {
        if cfg!(debug_assertions) || cfg!(feature = "demo") || !cfg!(target_arch = "x86_64") {
            return None;
        }
        let exe = std::env::current_exe().inspect_err(|e| tracing::warn!("update: where is the app? {e}")).ok()?;
        let (sender, messages) = channel();
        let mut updater = Self {
            ctx: ctx.clone(),
            exe,
            skip: dir.join("update-skip"),
            sender,
            messages,
            looking: Arc::default(),
            looked_again: false,
            ready: None,
            asked: false,
            progress: Progress::Idle,
            frames: 0,
        };
        if auto {
            updater.watch();
        }
        Some(updater)
    }

    pub fn progress(&self) -> &Progress {
        &self.progress
    }

    /// Looks on its own, leaving alone a version that already failed to start.
    pub fn watch(&mut self) {
        if self.ready.is_none() {
            self.look(true);
        }
    }

    /// The person asked: looks again, even for a version that failed before, and installs what it finds.
    pub fn check(&mut self) {
        if matches!(self.progress, Progress::Installing(_)) {
            return;
        }
        self.asked = true;
        if self.ready.is_none() {
            self.look(false);
        }
    }

    /// Downloads in the background whatever is newer than this program.
    fn look(&mut self, skip_failed: bool) {
        if self.looking.swap(true, SeqCst) {
            return;
        }
        self.progress = Progress::Checking;
        let (ctx, sender, looking) = (self.ctx.clone(), self.sender.clone(), self.looking.clone());
        let skip = if skip_failed { fs::read_to_string(&self.skip).unwrap_or_default() } else { String::new() };
        thread::spawn(move || {
            let found = |version: &str| {
                let _ = sender.send(Message::Downloading(version.into()));
                ctx.request_repaint();
            };
            let message = match download(skip.trim(), found) {
                Ok(Some(ready)) => {
                    tracing::info!("update: {} downloaded", ready.version);
                    Message::Ready(ready)
                }
                Ok(None) => {
                    tracing::info!("update: nothing newer than {CURRENT}");
                    Message::Latest
                }
                // Offline, or no release with updates yet: the app goes on as it is.
                Err(e) => {
                    tracing::warn!("update: {e:#}");
                    Message::Unreachable
                }
            };
            looking.store(false, SeqCst);
            let _ = sender.send(message);
            ctx.request_repaint();
        });
    }

    /// Called once a frame. `free` says nothing would be lost by restarting now; `refused`, that the
    /// server already asks for another protocol; `auto`, that updates install without being asked for.
    pub fn frame(&mut self, free: bool, refused: bool, auto: bool) -> Option<Update> {
        // By the second frame the window is up: an update that was just installed worked.
        if self.frames < 2 {
            self.frames += 1;
            if self.frames == 2 && confirm(&self.exe) {
                return Some(Update::Updated(CURRENT.into()));
            }
        }
        // Left open while the server moved on, there may be a version that did not exist at launch.
        if auto && refused && !self.looked_again && self.ready.is_none() && !self.looking.load(SeqCst) {
            self.looked_again = true;
            self.look(true);
        }
        let mut arrived = false;
        while let Ok(message) = self.messages.try_recv() {
            match message {
                Message::Downloading(version) => self.progress = Progress::Downloading(version),
                Message::Ready(ready) => {
                    self.ready = Some(ready);
                    arrived = true;
                }
                Message::Latest => (self.progress, self.asked) = (Progress::Latest, false),
                Message::Unreachable => (self.progress, self.asked) = (Progress::Unreachable, false),
                Message::Installed => return Some(Update::Close),
                Message::Failed(version) => {
                    self.progress = Progress::Failed(version.clone());
                    return Some(Update::Failed(version));
                }
            }
        }
        let ready = self.ready.as_ref()?;
        let version = ready.version.clone();
        if !(auto || self.asked) {
            self.progress = Progress::Available(version);
            return None;
        }
        // A version that speaks another protocol waits for the server to speak it too.
        if ready.protocol != PROTOCOL_VERSION && !refused {
            self.progress = Progress::AfterServer(version);
            return None;
        }
        if !free {
            self.progress = Progress::AfterCall(version.clone());
            return arrived.then_some(Update::Waiting(version));
        }
        let ready = self.ready.take()?;
        self.asked = false;
        self.progress = Progress::Installing(version.clone());
        let (ctx, sender, exe, skip) = (self.ctx.clone(), self.sender.clone(), self.exe.clone(), self.skip.clone());
        thread::spawn(move || {
            let message = match install(&exe, &ready.program).and_then(|()| open(&exe)) {
                Ok(()) => Message::Installed,
                Err(e) => {
                    tracing::error!("update: {} was not installed: {e:#}", ready.version);
                    // Installed but did not start: not worth another try.
                    if marker(&exe).exists() {
                        restore(&exe);
                        let _ = fs::write(skip, &ready.version);
                    }
                    Message::Failed(ready.version)
                }
            };
            let _ = sender.send(message);
            ctx.request_repaint();
        });
        Some(Update::Restarting(version))
    }
}

/// The newer version in the latest release, if there is one, with its signature and hash checked.
// `ring`, the same as the connection to the server; the warning is only about post-quantum.
#[allow(deprecated)]
fn download(skip: &str, found: impl Fn(&str)) -> Result<Option<Ready>> {
    let tls = TlsConfig::builder()
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build();
    let agent: Agent = Agent::config_builder()
        .tls_config(tls)
        .https_only(true)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_global(Some(Duration::from_secs(600)))
        .user_agent(concat!("vozerio/", env!("CARGO_PKG_VERSION")))
        .build()
        .into();
    let get = |url: String, limit: u64| -> Result<Vec<u8>> {
        let mut answer = agent.get(&url).call().with_context(|| format!("getting {url}"))?;
        answer.body_mut().with_config().limit(limit).read_to_vec().with_context(|| format!("reading {url}"))
    };
    let manifest = get(format!("{RELEASES}/latest/download/update.json"), LARGEST_MANIFEST)?;
    let signature = get(format!("{RELEASES}/latest/download/update.json.sig"), LARGEST_MANIFEST)?;
    let manifest = check(&manifest, &signature, KEY)?;
    if !newer(&manifest.version)? || manifest.version == skip {
        return Ok(None);
    }
    let asset = manifest.assets.get(TARGET).context("the release has nothing for this system")?;
    found(&manifest.version);
    let url = format!("{RELEASES}/download/v{}/{}", manifest.version, asset.name);
    let packed = get(url, asset.size.min(LARGEST_PROGRAM))?;
    Ok(Some(Ready { program: unpack(&packed, asset)?, version: manifest.version, protocol: manifest.protocol }))
}

/// The manifest, only if it was signed by whoever holds the release key.
fn check(manifest: &[u8], signature: &[u8], key: &str) -> Result<Manifest> {
    let key: Vec<u8> = (0..key.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(key.get(i..i + 2).unwrap_or_default(), 16))
        .collect::<Result<_, _>>()
        .context("the built-in key is not hexadecimal")?;
    let key = VerifyingKey::from_bytes(key.as_slice().try_into().context("the built-in key has the wrong size")?)?;
    let signature = Signature::from_slice(signature).context("the signature has the wrong size")?;
    key.verify_strict(manifest, &signature).context("the release was not signed with the right key")?;
    Ok(serde_json::from_slice(manifest)?)
}

/// Never goes back, even if an old signed release is offered again.
fn newer(version: &str) -> Result<bool> {
    Ok(semver::Version::parse(version)? > semver::Version::parse(CURRENT)?)
}

/// The program inside the downloaded file, if the file is the one the manifest names.
fn unpack(packed: &[u8], asset: &Asset) -> Result<Vec<u8>> {
    let hash: String = Sha256::digest(packed).iter().map(|b| format!("{b:02x}")).collect();
    ensure!(packed.len() as u64 == asset.size && hash == asset.sha256, "the download does not match the release");
    let mut program = Vec::new();
    GzDecoder::new(packed).take(LARGEST_PROGRAM + 1).read_to_end(&mut program)?;
    ensure!(program.len() as u64 <= LARGEST_PROGRAM, "the program is too large");
    Ok(program)
}

fn marker(exe: &Path) -> PathBuf {
    exe.with_extension("updating")
}

/// Puts the new program where this one is. The running one is only renamed, which both systems allow.
fn install(exe: &Path, program: &[u8]) -> Result<()> {
    let (new, old) = (exe.with_extension("new"), exe.with_extension("old"));
    fs::write(&new, program).context("writing next to the app")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&new, fs::Permissions::from_mode(0o755))?;
    }
    fs::rename(exe, &old).context("moving the current program aside")?;
    fs::rename(&new, exe)
        .inspect_err(|_| {
            let _ = fs::rename(&old, exe);
        })
        .context("putting the new program in place")
}

/// Opens the new program and waits for it to show its window.
fn open(exe: &Path) -> Result<()> {
    let marker = marker(exe);
    fs::write(&marker, CURRENT)?;
    let mut child = Command::new(exe).spawn().context("opening the new program")?;
    let since = Instant::now();
    while marker.exists() {
        if let Some(status) = child.try_wait()? {
            // Ending well without a window is what happens on the way to DirectX.
            if status.success() {
                let _ = fs::remove_file(&marker);
                break;
            }
            bail!("the new program closed with {status}");
        }
        if since.elapsed() > START {
            let _ = child.kill();
            let _ = child.wait();
            bail!("the new program did not show its window");
        }
        thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

fn restore(exe: &Path) {
    if let Err(e) = fs::rename(exe.with_extension("old"), exe) {
        tracing::error!("update: the previous program is at {}: {e}", exe.with_extension("old").display());
    }
    let _ = fs::remove_file(marker(exe));
}

/// Run by the program once its window is up. Says whether it had just been installed.
fn confirm(exe: &Path) -> bool {
    let updated = fs::remove_file(marker(exe)).is_ok();
    // On Windows the previous program is still closing: it goes at the next launch.
    match fs::remove_file(exe.with_extension("old")) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => tracing::info!("update: previous program kept for now: {e}"),
        _ => {}
    }
    updated
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn only_the_release_key_is_accepted() {
        let ours = SigningKey::from_bytes(&[7; 32]);
        let key = hex(ours.verifying_key().as_bytes());
        let manifest = br#"{"version":"9.0.0","protocol":4,"assets":{}}"#;
        let signature = ours.sign(manifest).to_bytes();
        assert_eq!(check(manifest, &signature, &key).unwrap().version, "9.0.0");
        let tampered = br#"{"version":"9.0.1","protocol":4,"assets":{}}"#;
        assert!(check(tampered, &signature, &key).is_err());
        let other = SigningKey::from_bytes(&[8; 32]).sign(manifest).to_bytes();
        assert!(check(manifest, &other, &key).is_err());
    }

    #[test]
    fn built_in_key_is_valid() {
        assert_eq!(KEY.len(), 64);
        let bytes: Vec<u8> = (0..64).step_by(2).map(|i| u8::from_str_radix(&KEY[i..i + 2], 16).unwrap()).collect();
        VerifyingKey::from_bytes(bytes.as_slice().try_into().unwrap()).unwrap();
    }

    #[test]
    fn waits_for_the_button_the_call_and_the_server() {
        let (sender, messages) = channel();
        let mut updater = Updater {
            ctx: Context::default(),
            exe: std::env::temp_dir().join("vozerio-never-written"),
            skip: std::env::temp_dir().join("vozerio-never-written-skip"),
            sender: sender.clone(),
            messages,
            looking: Arc::default(),
            looked_again: false,
            ready: None,
            asked: false,
            progress: Progress::Idle,
            frames: 2,
        };
        let ready = |protocol| Message::Ready(Ready { version: "9.0.0".into(), protocol, program: Vec::new() });
        let version = || "9.0.0".to_owned();

        sender.send(ready(PROTOCOL_VERSION + 1)).unwrap();
        assert!(updater.frame(true, false, false).is_none());
        assert_eq!(*updater.progress(), Progress::Available(version()));
        updater.check();
        assert!(updater.frame(true, false, false).is_none());
        assert_eq!(*updater.progress(), Progress::AfterServer(version()));

        sender.send(ready(PROTOCOL_VERSION)).unwrap();
        assert!(matches!(updater.frame(false, false, true), Some(Update::Waiting(_))));
        assert_eq!(*updater.progress(), Progress::AfterCall(version()));
    }

    #[test]
    fn never_goes_back() {
        assert!(!newer(CURRENT).unwrap());
        assert!(!newer("0.0.1").unwrap());
        assert!(newer("999.0.0").unwrap());
        assert!(newer("latest").is_err());
    }

    #[test]
    fn download_must_match_the_manifest() {
        let mut packed = Vec::new();
        let mut gz = flate2::write::GzEncoder::new(&mut packed, flate2::Compression::default());
        std::io::Write::write_all(&mut gz, b"program").unwrap();
        gz.finish().unwrap();
        let mut asset = Asset { name: "a".into(), sha256: hex(&Sha256::digest(&packed)), size: packed.len() as u64 };
        assert_eq!(unpack(&packed, &asset).unwrap(), b"program");
        asset.sha256 = hex(&[0; 32]);
        assert!(unpack(&packed, &asset).is_err());
    }

    #[test]
    fn replaces_and_restores_the_program() {
        let dir = std::env::temp_dir().join(format!("vozerio-update-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("vozerio");
        fs::write(&exe, "old").unwrap();
        install(&exe, b"new").unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"new");
        restore(&exe);
        assert_eq!(fs::read(&exe).unwrap(), b"old");
        fs::remove_dir_all(dir).unwrap();
    }
}
