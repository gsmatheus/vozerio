//! Log file and error warnings. The released Windows build has no terminal, so this is where to find
//! out why the app did not open.

use std::backtrace::Backtrace;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};

use tracing_subscriber::EnvFilter;
use vozerio_client_core::Profile;

use crate::i18n::t;

/// Past this, the file stops growing until the app is opened again.
const LIMIT: u64 = 5 * 1024 * 1024;

static FILE: Mutex<Option<(File, u64)>> = Mutex::new(None);

/// `logs`, next to the identity; without a configuration folder, the temporary one.
fn dir() -> PathBuf {
    let dir = Profile::default_dir().map(|d| d.join("logs"));
    match dir {
        Ok(dir) if fs::create_dir_all(&dir).is_ok() => dir,
        _ => std::env::temp_dir(),
    }
}

fn path() -> PathBuf {
    dir().join("vozerio.log")
}

/// Each start begins a file and keeps the previous one. `keep` goes on with the existing one.
pub fn start(keep: bool) {
    // Opened from a terminal, the app writes there too.
    #[cfg(windows)]
    windows::attach_console();

    let path = path();
    if !keep {
        let _ = fs::rename(&path, path.with_file_name("vozerio-previous.log"));
    }
    let file = File::options().create(true).append(true).open(&path).ok();
    *FILE.lock().unwrap_or_else(PoisonError::into_inner) = file.map(|f| (f, 0));

    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| "warn,vozerio=info,vozerio_client_core=info".into());
    tracing_subscriber::fmt().with_env_filter(filter).with_ansi(false).with_writer(|| Tee).init();

    std::panic::set_hook(Box::new(|info| {
        let trace = Backtrace::force_capture();
        // On a secondary thread the app stays open: logging it is enough.
        if std::thread::current().name() == Some("main") {
            tracing::error!("{info}\n{trace}");
            if crate::opened_again() {
                std::process::exit(0);
            }
            alert(&format!("{}\n\n{info}", t().app_stopped));
        } else {
            tracing::error!("thread {:?}: {info}\n{trace}", std::thread::current().name());
        }
    }));
    #[cfg(windows)]
    windows::catch_crashes();

    tracing::info!(
        "Vozerio {} on {} {}, logging to {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        path.display()
    );
}

/// What draws the window: it is what varies the most between computers.
pub fn graphics(cc: &eframe::CreationContext<'_>) {
    if let Some(gl) = &cc.gl {
        use eframe::glow::{self, HasContext as _};
        // SAFETY: the context is current while the app is created, and this only reads.
        let get = |what| unsafe { gl.get_parameter_string(what) };
        tracing::info!("OpenGL {} on {} ({})", get(glow::VERSION), get(glow::RENDERER), get(glow::VENDOR));
    }
    #[cfg(windows)]
    if let Some(state) = &cc.wgpu_render_state {
        tracing::info!("DirectX: {:?}", state.adapter.get_info());
    }
}

/// An error the app cannot go on from: it goes to the log and, on Windows, to a box on screen.
pub fn fatal(error: &str) {
    tracing::error!("{error}");
    alert(&format!("{}\n\n{error}", t().app_not_opened));
}

fn alert(text: &str) {
    #[cfg(windows)]
    windows::message_box(&format!("{text}\n\n{}\n{}", t().details_in, path().display()));
    #[cfg(not(windows))]
    let _ = text;
}

struct Tee;

impl Write for Tee {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let _ = io::stderr().write_all(buf);
        if let Some((file, written)) = FILE.lock().unwrap_or_else(PoisonError::into_inner).as_mut()
            && *written < LIMIT
        {
            *written += buf.len() as u64;
            let _ = file.write_all(buf);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(windows)]
mod windows {
    use std::ptr::null_mut;

    use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
    use windows_sys::Win32::System::Diagnostics::Debug::{EXCEPTION_POINTERS, SetUnhandledExceptionFilter};
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};

    pub fn attach_console() {
        // SAFETY: no arguments by reference; it fails harmlessly if there is no terminal.
        unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    }

    pub fn message_box(text: &str) {
        // Automated tests have nobody to close the box.
        if std::env::var_os("VOZERIO_NO_DIALOG").is_some() {
            return;
        }
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let (text, title) = (wide(text), wide("Vozerio"));
        // SAFETY: both texts end in zero and live until the function returns.
        unsafe { MessageBoxW(null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR) };
    }

    /// Crashes inside a driver are not panics: without this the app vanishes leaving nothing.
    pub fn catch_crashes() {
        // SAFETY: the function has the signature Windows expects and lasts for the whole process.
        unsafe { SetUnhandledExceptionFilter(Some(crash)) };
    }

    unsafe extern "system" fn crash(info: *const EXCEPTION_POINTERS) -> i32 {
        // SAFETY: Windows hands over pointers that are valid while the function runs.
        let record = unsafe { info.as_ref().and_then(|i| i.ExceptionRecord.as_ref()) };
        let (code, address) = record.map_or((0, null_mut()), |r| (r.ExceptionCode, r.ExceptionAddress));
        let code = format!("{code:#010x}");
        let address = format!("{address:p}");
        super::fatal(&crate::i18n::fill(
            &crate::i18n::t().windows_closed_app,
            &[("code", &code), ("address", &address)],
        ));
        // Keep searching, so the Event Viewer records the crash too.
        0
    }
}
