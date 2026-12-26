//! The mouse pointer, which the capture leaves out: the system draws it on top of everything.

#[cfg(target_os = "linux")]
pub use linux::Cursor;
#[cfg(windows)]
pub use windows::Cursor;

/// An image to draw on, as it comes from the capture: BGRA, with the place of the screen it shows.
pub struct Canvas<'a> {
    pub data: &'a mut [u8],
    pub width: usize,
    pub height: usize,
    pub origin: (i32, i32),
}

#[cfg(target_os = "linux")]
mod linux {
    use super::Canvas;
    use x11rb::{connection::Connection, protocol::xfixes::{ConnectionExt as _, GetCursorImageReply}, rust_connection::RustConnection};

    pub struct Cursor {
        conn: Option<RustConnection>,
        image: Option<GetCursorImageReply>,
    }

    impl Cursor {
        pub fn new() -> Self {
            let conn = x11rb::connect(None).ok().map(|(conn, _)| conn);
            let ready = |c: &RustConnection| c.xfixes_query_version(4, 0).ok()?.reply().ok();
            Self { conn: conn.filter(|c| ready(c).is_some()), image: None }
        }

        /// Looks again. Returns whether it moved or changed since the last time.
        pub fn look(&mut self) -> bool {
            let Some(conn) = &self.conn else { return false };
            let _ = conn.flush();
            let new = conn.xfixes_get_cursor_image().ok().and_then(|c| c.reply().ok());
            let key = |i: &GetCursorImageReply| (i.x, i.y, i.cursor_serial);
            let changed = new.as_ref().map(key) != self.image.as_ref().map(key);
            self.image = new;
            changed
        }

        pub fn draw(&self, canvas: Canvas) {
            let Some(image) = &self.image else { return };
            let stride = canvas.data.len() / canvas.height;
            let left = image.x as i32 - image.xhot as i32 - canvas.origin.0;
            let top = image.y as i32 - image.yhot as i32 - canvas.origin.1;
            for (i, pixel) in image.cursor_image.iter().enumerate() {
                let (x, y) = (left + (i % image.width as usize) as i32, top + (i / image.width as usize) as i32);
                if x < 0 || y < 0 || x >= canvas.width as i32 || y >= canvas.height as i32 {
                    continue;
                }
                let at = y as usize * stride + x as usize * 4;
                // The colours come already multiplied by the alpha.
                let [b, g, r, a] = pixel.to_le_bytes();
                for (under, over) in canvas.data[at..at + 3].iter_mut().zip([b, g, r]) {
                    *under = over.saturating_add((*under as u32 * (255 - a as u32) / 255) as u8);
                }
            }
        }
    }
}

#[cfg(windows)]
mod windows {
    use super::Canvas;
    use std::{mem::{size_of, zeroed}, ptr::{copy_nonoverlapping, null_mut}};
    use winapi::um::{wingdi::*, winuser::*};

    /// The most a pointer takes, with the accessibility sizes.
    const SIDE: i32 = 256;
    /// `DI_NORMAL`, missing from winapi: the shape and its mask.
    const NORMAL: u32 = 3;

    pub struct Cursor {
        /// Which pointer and where, when it is showing.
        now: Option<(usize, i32, i32)>,
    }

    impl Cursor {
        pub fn new() -> Self {
            Self { now: None }
        }

        /// Looks again. Returns whether it moved or changed since the last time.
        pub fn look(&mut self) -> bool {
            let new = unsafe {
                let mut info: CURSORINFO = zeroed();
                info.cbSize = size_of::<CURSORINFO>() as _;
                let ok = GetCursorInfo(&mut info) != 0 && info.flags & CURSOR_SHOWING != 0;
                ok.then_some((info.hCursor as usize, info.ptScreenPos.x, info.ptScreenPos.y))
            };
            std::mem::replace(&mut self.now, new) != new
        }

        /// The system draws the pointer over a copy of what is under it, whatever its kind.
        pub fn draw(&self, canvas: Canvas) {
            let Some((cursor, x, y)) = self.now else { return };
            unsafe {
                let mut icon: ICONINFO = zeroed();
                if GetIconInfo(cursor as _, &mut icon) == 0 {
                    return;
                }
                let left = x - icon.xHotspot as i32 - canvas.origin.0;
                let top = y - icon.yHotspot as i32 - canvas.origin.1;
                DeleteObject(icon.hbmMask as _);
                DeleteObject(icon.hbmColor as _);

                let mut info: BITMAPINFO = zeroed();
                info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as _;
                info.bmiHeader.biWidth = SIDE;
                info.bmiHeader.biHeight = -SIDE;
                info.bmiHeader.biPlanes = 1;
                info.bmiHeader.biBitCount = 32;
                let dc = CreateCompatibleDC(null_mut());
                let mut bits = null_mut();
                let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
                if !bitmap.is_null() {
                    let before = SelectObject(dc, bitmap as _);
                    let stride = canvas.data.len() / canvas.height;
                    // The part of the square that falls inside the image, row by row.
                    let (from, to) = (left.max(0), (left + SIDE).min(canvas.width as i32));
                    let rows = top.max(0)..(top + SIDE).min(canvas.height as i32);
                    let row = |y: i32| {
                        let image = y as usize * stride + from as usize * 4;
                        let square = ((y - top) * SIDE + from - left) as usize * 4;
                        (image, square, (to - from) as usize * 4)
                    };
                    if from < to {
                        for y in rows.clone() {
                            let (image, square, size) = row(y);
                            copy_nonoverlapping(canvas.data[image..image + size].as_ptr(), (bits as *mut u8).add(square), size);
                        }
                        DrawIconEx(dc, 0, 0, cursor as _, 0, 0, 0, null_mut(), NORMAL);
                        GdiFlush();
                        for y in rows {
                            let (image, square, size) = row(y);
                            copy_nonoverlapping((bits as *const u8).add(square), canvas.data[image..image + size].as_mut_ptr(), size);
                        }
                    }
                    SelectObject(dc, before);
                    DeleteObject(bitmap as _);
                }
                DeleteDC(dc);
            }
        }
    }
}
