//! Characters the owner's keyboard does not have, typed through keys that do nothing on it.
//!
//! libxdo lends an empty key to the character and takes it back right after pressing it. A program
//! that is a little late then looks up a key that means nothing, and the character is lost. Here
//! the key goes on meaning that character, and only changes long after it was last used.

use anyhow::Result;
use std::time::{Duration, Instant};
use x11rb::{
    connection::Connection,
    protocol::{
        xproto::{ConnectionExt as _, KEY_PRESS_EVENT, KEY_RELEASE_EVENT},
        xtest::ConnectionExt as _,
    },
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};

/// Some are left for whatever else on that computer does the same.
const KEYS: usize = 12;
/// By then, any program that is still answering has read what the key meant.
const SETTLED: Duration = Duration::from_millis(300);
/// How long a key stays down.
const PRESS: Duration = Duration::from_millis(6);

struct Lent {
    code: u8,
    /// 0 when it means nothing yet.
    sym: u32,
    used: Option<Instant>,
}

pub struct Rare {
    conn: RustConnection,
    /// What the keyboard already has.
    own: Vec<u32>,
    keys: Vec<Lent>,
}

/// X11 numbers: the first 256 are the characters themselves.
fn sym(c: char) -> u32 {
    let c = c as u32;
    if c < 0x100 { c } else { 0x0100_0000 | c }
}

impl Rare {
    pub fn new() -> Result<Self> {
        let (conn, _) = x11rb::connect(None)?;
        conn.xtest_get_version(2, 2)?.reply()?;
        let (min, max) = (conn.setup().min_keycode, conn.setup().max_keycode);
        let map = conn.get_keyboard_mapping(min, max - min + 1)?.reply()?;
        let per = (map.keysyms_per_keycode as usize).max(1);
        let empty = map.keysyms.chunks(per).enumerate().filter(|(_, syms)| syms.iter().all(|s| *s == 0));
        let keys = empty.map(|(i, _)| Lent { code: min + i as u8, sym: 0, used: None }).collect::<Vec<_>>();
        let keys = keys.into_iter().rev().take(KEYS).collect();
        Ok(Self { conn, own: map.keysyms, keys })
    }

    /// Whether this character has to be typed here.
    pub fn needs(&self, c: char) -> bool {
        // The euro and a few others have an older number as well.
        !c.is_control() && !self.keys.is_empty() && !self.own.contains(&sym(c)) && !self.own.contains(&(c as u32))
    }

    pub fn press(&mut self, c: char) -> Result<()> {
        let sym = sym(c);
        let at = match self.keys.iter().position(|k| k.sym == sym) {
            Some(at) => at,
            None => {
                let oldest = (0..self.keys.len()).min_by_key(|i| self.keys[*i].used);
                let at = oldest.ok_or_else(|| anyhow::anyhow!("no empty keys"))?;
                if let Some(used) = self.keys[at].used {
                    std::thread::sleep(SETTLED.saturating_sub(used.elapsed()));
                }
                // Twice: with and without shift, or capital letters would come out small.
                self.conn.change_keyboard_mapping(1, self.keys[at].code, 2, &[sym, sym])?.check()?;
                self.keys[at].sym = sym;
                at
            }
        };
        let code = self.keys[at].code;
        self.keys[at].used = Some(Instant::now());
        for kind in [KEY_PRESS_EVENT, KEY_RELEASE_EVENT] {
            self.conn.xtest_fake_input(kind, code, 0, x11rb::NONE, 0, 0, 0)?;
            // The rest of the text goes through another connection: this has to get there first.
            self.conn.sync()?;
            std::thread::sleep(PRESS);
        }
        Ok(())
    }
}

impl Drop for Rare {
    fn drop(&mut self) {
        if let Some(last) = self.keys.iter().filter_map(|k| k.used).max() {
            std::thread::sleep(SETTLED.saturating_sub(last.elapsed()));
        }
        for key in self.keys.iter().filter(|k| k.sym != 0) {
            // Unless someone gave it another meaning since.
            let now = self.conn.get_keyboard_mapping(key.code, 1).ok().and_then(|r| r.reply().ok());
            if now.is_some_and(|m| m.keysyms.first() == Some(&key.sym)) {
                let _ = self.conn.change_keyboard_mapping(1, key.code, 1, &[0]);
            }
        }
        let _ = self.conn.sync();
    }
}
