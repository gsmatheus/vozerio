//! The person whose computer is being controlled: when they touch their own mouse, the shortcut that
//! takes control back, and which windows the other person may not touch.
use std::sync::{Arc, atomic::{AtomicBool, Ordering::Relaxed}, mpsc::{Receiver, channel}};

/// Something the owner did with their own hands. What the other person does never counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sign {
    Mouse,
    /// Ctrl+Alt+Esc.
    Stop,
}

/// What a click or a key is about to reach.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Other,
    /// A window of this app: the other person must not answer for the owner.
    Own,
    /// A window with more rights than this app: the system ignores what is not typed by hand.
    Admin,
}

/// Movements smaller than this, in total, are a table being bumped.
const NUDGE: f64 = 4.0;
const NUDGE_FOR: std::time::Duration = std::time::Duration::from_millis(500);

/// Adds up small movements until they are clearly someone moving the mouse.
#[derive(Default)]
struct Nudges(Option<(std::time::Instant, f64)>);

impl Nudges {
    fn moved(&mut self, by: f64) -> bool {
        let now = std::time::Instant::now();
        let (since, sum) = self.0.filter(|(since, _)| now - *since < NUDGE_FOR).unwrap_or((now, 0.0));
        let sum = sum + by;
        self.0 = Some((since, sum)).filter(|_| sum < NUDGE);
        self.0.is_none()
    }
}

/// Watches the owner's hands until dropped.
pub struct Owner {
    pub signs: Receiver<Sign>,
    over: Arc<AtomicBool>,
}

impl Owner {
    pub fn watch() -> Self {
        let (tell, signs) = channel();
        let over = Arc::new(AtomicBool::new(false));
        let ended = over.clone();
        std::thread::spawn(move || {
            if let Err(e) = system::watch(&ended, &mut |sign| _ = tell.send(sign)) {
                log::error!("watching the owner's mouse and keyboard: {e:#}");
            }
        });
        Self { signs, over }
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        self.over.store(true, Relaxed);
    }
}

pub use system::Aim;

#[cfg(target_os = "linux")]
mod system {
    use super::*;
    use anyhow::Result;
    use std::os::fd::AsRawFd;
    use x11rb::{
        connection::Connection,
        protocol::{Event, xinput::*, xproto::{AtomEnum, ConnectionExt as _, Window}},
        rust_connection::RustConnection,
    };

    const ESCAPE: u32 = 0xff1b;
    const CONTROL: [u32; 2] = [0xffe3, 0xffe4];
    const ALT: [u32; 2] = [0xffe9, 0xffea];

    pub fn watch(over: &AtomicBool, tell: &mut dyn FnMut(Sign)) -> Result<()> {
        let (conn, n) = x11rb::connect(None)?;
        let root = conn.setup().roots[n].root;
        conn.xinput_xi_query_version(2, 2)?.reply()?;
        let mask = XIEventMask::RAW_MOTION
            | XIEventMask::RAW_BUTTON_PRESS
            | XIEventMask::RAW_KEY_PRESS
            | XIEventMask::RAW_KEY_RELEASE
            | XIEventMask::HIERARCHY;
        // The hierarchy is only told to who asks about every device; the rest, once per pointer.
        let everyone = EventMask { deviceid: 0, mask: vec![XIEventMask::HIERARCHY] };
        let masters = EventMask { deviceid: 1, mask: vec![mask & !u32::from(XIEventMask::HIERARCHY)] };
        conn.xinput_xi_select_events(root, &[everyone, masters])?.check()?;
        let (min, max) = (conn.setup().min_keycode, conn.setup().max_keycode);
        let keys = conn.get_keyboard_mapping(min, max - min + 1)?.reply()?;
        let is = |code: u32, names: &[u32]| {
            let per = keys.keysyms_per_keycode as usize;
            let at = (code as usize).saturating_sub(min as usize) * per;
            keys.keysyms.get(at..at + per).is_some_and(|k| k.iter().any(|k| names.contains(k)))
        };
        // Not the server's own idea of what is pressed: that includes the other person's keys.
        let mut held: Vec<u32> = vec![];
        let mut nudges = Nudges::default();
        let mut fake = injected(&conn)?;
        while !over.load(Relaxed) {
            while let Some(event) = conn.poll_for_event()? {
                match event {
                    Event::XinputHierarchy(_) => fake = injected(&conn)?,
                    Event::XinputRawMotion(e) if !fake.contains(&e.sourceid) => {
                        let far = |v: &Fp3232| (v.integral as f64 + v.frac as f64 / 4294967296.0).abs();
                        if nudges.moved(e.axisvalues_raw.iter().map(far).sum()) {
                            tell(Sign::Mouse);
                        }
                    }
                    Event::XinputRawButtonPress(e) if !fake.contains(&e.sourceid) => tell(Sign::Mouse),
                    Event::XinputRawKeyPress(e) if !fake.contains(&e.sourceid) => {
                        let down = |names: &[u32]| held.iter().any(|k| is(*k, names));
                        if is(e.detail, &[ESCAPE]) && down(&CONTROL) && down(&ALT) {
                            tell(Sign::Stop);
                        }
                        held.retain(|k| *k != e.detail);
                        held.push(e.detail);
                    }
                    Event::XinputRawKeyRelease(e) => held.retain(|k| *k != e.detail),
                    _ => {}
                }
            }
            let mut fd = libc::pollfd { fd: conn.stream().as_raw_fd(), events: libc::POLLIN, revents: 0 };
            unsafe { libc::poll(&mut fd, 1, 200) };
        }
        Ok(())
    }

    /// The devices behind what programs type and click.
    fn injected(conn: &RustConnection) -> Result<Vec<u16>> {
        let all = conn.xinput_xi_query_device(0u16)?.reply()?.infos;
        Ok(all.iter().filter(|d| String::from_utf8_lossy(&d.name).contains("XTEST")).map(|d| d.deviceid).collect())
    }

    /// Finds out what is under the mouse and what has the keyboard.
    pub struct Aim(Option<(RustConnection, Window, u32)>);

    impl Aim {
        pub fn new() -> Self {
            let open = || -> Result<_> {
                let (conn, n) = x11rb::connect(None)?;
                let root = conn.setup().roots[n].root;
                let pid = conn.intern_atom(false, b"_NET_WM_PID")?.reply()?.atom;
                Ok((conn, root, pid))
            };
            Self(open().inspect_err(|e| log::error!("looking at windows: {e:#}")).ok())
        }

        /// Not knowing counts as this app's own: better to miss a click than to let one through.
        pub fn mouse(&self) -> Target {
            self.find(|conn, root, ours| {
                let mut at = root;
                for _ in 0..16 {
                    at = conn.query_pointer(at)?.reply()?.child;
                    if at == 0 {
                        return Ok(false);
                    }
                    if ours(at)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            })
        }

        pub fn keyboard(&self) -> Target {
            self.find(|conn, root, ours| {
                let mut at = conn.get_input_focus()?.reply()?.focus;
                for _ in 0..16 {
                    // 0 and 1 are "none" and "wherever the pointer is".
                    if at <= 1 || at == root {
                        return Ok(false);
                    }
                    if ours(at)? {
                        return Ok(true);
                    }
                    at = conn.query_tree(at)?.reply()?.parent;
                }
                Ok(false)
            })
        }

        fn find(&self, look: impl Fn(&RustConnection, Window, &dyn Fn(Window) -> Result<bool>) -> Result<bool>) -> Target {
            let Some((conn, root, pid)) = &self.0 else { return Target::Own };
            let ours = |w: Window| -> Result<bool> {
                let owner = conn.get_property(false, w, *pid, AtomEnum::CARDINAL, 0, 1)?.reply()?;
                Ok(owner.value32().and_then(|mut v| v.next()) == Some(std::process::id()))
            };
            match look(conn, *root, &ours) {
                Ok(false) => Target::Other,
                Ok(true) => Target::Own,
                // A window that closed in the meantime; only a lost connection is a reason to stop.
                Err(e) if e.downcast_ref::<x11rb::errors::ReplyError>().is_some_and(|e| matches!(e, x11rb::errors::ReplyError::X11Error(_))) => Target::Other,
                Err(_) => Target::Own,
            }
        }
    }
}

#[cfg(windows)]
mod system {
    use super::*;
    use anyhow::{Result, bail};
    use std::{cell::RefCell, mem::{size_of, zeroed}, ptr::null_mut};
    use winapi::{
        shared::{minwindef::*, windef::*},
        um::{
            handleapi::CloseHandle,
            libloaderapi::GetModuleHandleW,
            processthreadsapi::{GetCurrentProcess, GetCurrentProcessId, OpenProcess, OpenProcessToken},
            securitybaseapi::GetTokenInformation,
            winnt::{HANDLE, PROCESS_QUERY_LIMITED_INFORMATION, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation},
            winuser::*,
        },
    };

    #[derive(Default)]
    struct Hands {
        news: Vec<Sign>,
        nudges: Nudges,
        ctrl: bool,
        alt: bool,
    }

    thread_local!(static HANDS: RefCell<Hands> = RefCell::default());

    unsafe extern "system" fn mouse(code: i32, message: WPARAM, info: LPARAM) -> LRESULT {
        let e = &*(info as *const MSLLHOOKSTRUCT);
        if code == HC_ACTION && e.flags & LLMHF_INJECTED == 0 {
            let mut was: POINT = zeroed();
            GetCursorPos(&mut was);
            let far = (e.pt.x - was.x).abs() + (e.pt.y - was.y).abs();
            HANDS.with_borrow_mut(|h| {
                if message as u32 != WM_MOUSEMOVE || h.nudges.moved(far as f64) {
                    h.news.push(Sign::Mouse);
                }
            });
        }
        CallNextHookEx(null_mut(), code, message, info)
    }

    unsafe extern "system" fn keyboard(code: i32, message: WPARAM, info: LPARAM) -> LRESULT {
        let e = &*(info as *const KBDLLHOOKSTRUCT);
        if code == HC_ACTION && e.flags & LLKHF_INJECTED == 0 {
            let down = e.flags & LLKHF_UP == 0;
            let stop = HANDS.with_borrow_mut(|h| {
                match e.vkCode as i32 {
                    VK_LCONTROL | VK_RCONTROL | VK_CONTROL => h.ctrl = down,
                    VK_LMENU | VK_RMENU | VK_MENU => h.alt = down,
                    VK_ESCAPE if down && h.ctrl && h.alt => {
                        h.news.push(Sign::Stop);
                        return true;
                    }
                    _ => {}
                }
                false
            });
            if stop {
                return 1;
            }
        }
        CallNextHookEx(null_mut(), code, message, info)
    }

    pub fn watch(over: &AtomicBool, tell: &mut dyn FnMut(Sign)) -> Result<()> {
        unsafe {
            let module = GetModuleHandleW(null_mut());
            let hooks = [
                SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), module, 0),
                SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard), module, 0),
            ];
            let working = hooks.iter().all(|h| !h.is_null());
            while working && !over.load(Relaxed) {
                // The hooks run inside this wait, on this thread.
                MsgWaitForMultipleObjects(0, null_mut(), FALSE, 50, QS_ALLINPUT);
                let mut message: MSG = zeroed();
                while PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) != 0 {}
                HANDS.with_borrow_mut(|h| std::mem::take(&mut h.news)).into_iter().for_each(&mut *tell);
            }
            hooks.iter().filter(|h| !h.is_null()).for_each(|h| _ = UnhookWindowsHookEx(*h));
            if !working {
                bail!("the system refused: {}", std::io::Error::last_os_error());
            }
        }
        Ok(())
    }

    /// `None`: the system does not say.
    unsafe fn elevated(process: HANDLE) -> Option<bool> {
        let mut token: HANDLE = null_mut();
        if OpenProcessToken(process, TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        let (mut info, mut size): (TOKEN_ELEVATION, DWORD) = (zeroed(), 0);
        let room = size_of::<TOKEN_ELEVATION>() as DWORD;
        let ok = GetTokenInformation(token, TokenElevation, &mut info as *mut _ as *mut _, room, &mut size);
        CloseHandle(token);
        (ok != 0).then_some(info.TokenIsElevated != 0)
    }

    pub struct Aim {
        /// This app runs as administrator, so nothing is out of its reach.
        admin: bool,
    }

    impl Aim {
        pub fn new() -> Self {
            Self { admin: unsafe { elevated(GetCurrentProcess()) } == Some(true) }
        }

        pub fn mouse(&self) -> Target {
            unsafe {
                let mut at: POINT = zeroed();
                GetCursorPos(&mut at);
                self.of(WindowFromPoint(at))
            }
        }

        pub fn keyboard(&self) -> Target {
            unsafe { self.of(GetForegroundWindow()) }
        }

        unsafe fn of(&self, window: HWND) -> Target {
            let mut id = 0;
            GetWindowThreadProcessId(window, &mut id);
            if id == GetCurrentProcessId() {
                return Target::Own;
            }
            if self.admin || id == 0 {
                return Target::Other;
            }
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, id);
            if process.is_null() {
                return Target::Other;
            }
            // The token of a program with more rights than this one cannot even be opened.
            let above = elevated(process).unwrap_or(true);
            CloseHandle(process);
            if above { Target::Admin } else { Target::Other }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bump_is_not_a_movement() {
        let mut n = Nudges::default();
        assert!(!n.moved(1.0) && !n.moved(2.0));
        assert!(n.moved(1.5));
        assert!(!n.moved(1.0), "starts over");
        assert!(n.moved(30.0));
    }
}
