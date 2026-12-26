//! Holding this computer's keyboard while it drives another one, so that the system's own shortcuts
//! (the Windows key, Alt+Tab) go there instead of being answered here.

#[cfg(target_os = "linux")]
mod system {
    use anyhow::{Result, ensure};
    use std::{
        ffi::c_void,
        os::fd::AsRawFd,
        sync::{Arc, atomic::{AtomicBool, Ordering::Relaxed}},
    };
    use x11_dl::xlib::{CurrentTime, Display, GrabModeAsync, GrabSuccess, True, Xlib};
    use x11rb::{connection::Connection, protocol::{Event, xinput::*, xproto::ConnectionExt as _}};

    const SUPER: [u32; 2] = [0xffeb, 0xffec];

    /// The keyboard is held until this is dropped. If the program ends, the system takes it back.
    pub struct Grip {
        xlib: Xlib,
        display: *mut Display,
        over: Arc<AtomicBool>,
    }

    impl Grip {
        /// `news` is told when the Windows key goes down and up: the interface never hears of it.
        ///
        /// # Safety
        /// `display` is the open connection the window belongs to, and outlives this.
        pub unsafe fn hold(display: *mut c_void, window: u64, news: impl Fn(bool) + Send + 'static) -> Result<Self> {
            let xlib = Xlib::open()?;
            let display = display as *mut Display;
            // On the window's own connection, so it goes on getting its keys as always.
            let got = (xlib.XGrabKeyboard)(display, window as _, True, GrabModeAsync, GrabModeAsync, CurrentTime);
            ensure!(got == GrabSuccess, "another program has the keyboard ({got})");
            let over = Arc::new(AtomicBool::new(false));
            let ended = over.clone();
            std::thread::spawn(move || {
                if let Err(e) = watch(&ended, &news) {
                    log::error!("watching the Windows key: {e:#}");
                }
            });
            Ok(Self { xlib, display, over })
        }
    }

    impl Drop for Grip {
        fn drop(&mut self) {
            self.over.store(true, Relaxed);
            unsafe {
                (self.xlib.XUngrabKeyboard)(self.display, CurrentTime);
                (self.xlib.XFlush)(self.display);
            }
        }
    }

    fn watch(over: &AtomicBool, news: &dyn Fn(bool)) -> Result<()> {
        let (conn, n) = x11rb::connect(None)?;
        let root = conn.setup().roots[n].root;
        conn.xinput_xi_query_version(2, 2)?.reply()?;
        let mask = vec![XIEventMask::RAW_KEY_PRESS | XIEventMask::RAW_KEY_RELEASE];
        conn.xinput_xi_select_events(root, &[EventMask { deviceid: 1, mask }])?.check()?;
        let (min, max) = (conn.setup().min_keycode, conn.setup().max_keycode);
        let keys = conn.get_keyboard_mapping(min, max - min + 1)?.reply()?;
        let is = |code: u32| {
            let per = keys.keysyms_per_keycode as usize;
            let at = (code as usize).saturating_sub(min as usize) * per;
            keys.keysyms.get(at..at + per).is_some_and(|k| k.iter().any(|k| SUPER.contains(k)))
        };
        while !over.load(Relaxed) {
            while let Some(event) = conn.poll_for_event()? {
                match event {
                    Event::XinputRawKeyPress(e) if is(e.detail) => news(true),
                    Event::XinputRawKeyRelease(e) if is(e.detail) => news(false),
                    _ => {}
                }
            }
            let mut fd = libc::pollfd { fd: conn.stream().as_raw_fd(), events: libc::POLLIN, revents: 0 };
            unsafe { libc::poll(&mut fd, 1, 200) };
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
pub use system::Grip;
