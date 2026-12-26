//! Only for the test: measures the capture and keeps everything in the binary.
use crate::*;
use std::time::{Duration, Instant};

/// Captures and encodes a few frames in memory, and reports how long it took. Nothing is saved.
pub fn probe() -> String {
    let mut out = String::new();
    for d in Display::all().unwrap() {
        out += &format!("{} {}x{} at {:?} primary={}\n", d.name(), d.width(), d.height(), d.origin(), d.is_primary());
        let mut cap = Capturer::new(d).unwrap();
        let cfg = (VpxEncoderConfig {
            width: cap.width() as _, height: cap.height() as _, quality: 0.67,
            codec: VpxVideoCodecId::VP9, keyframe_interval: None,
        });
        let mut enc = VpxEncoder::new(cfg, false).unwrap();
        let (mut yuv, mut mid, start) = (vec![], vec![], Instant::now());
        let (mut capture, mut encode, mut bytes) = (vec![], vec![], 0);
        while start.elapsed() < Duration::from_secs(5) {
            let t = Instant::now();
            if let Ok(f) = cap.frame(Duration::from_millis(30)) {
                capture.push(t.elapsed().as_secs_f64() * 1e3);
                let t = Instant::now();
                let input = f.to(enc.yuvfmt(), &mut yuv, &mut mid).unwrap();
                bytes += enc.encode(start.elapsed().as_millis() as _, input.yuv().unwrap(), STRIDE_ALIGN)
                    .unwrap().map(|f| f.data.len()).sum::<usize>();
                bytes += enc.flush().unwrap().map(|f| f.data.len()).sum::<usize>();
                encode.push(t.elapsed().as_secs_f64() * 1e3);
            }
            std::thread::sleep(Duration::from_millis(33).saturating_sub(t.elapsed()));
        }
        capture.sort_by(f64::total_cmp);
        encode.sort_by(f64::total_cmp);
        let at = |v: &[f64], p: usize| v.get(v.len() * p / 100).copied().unwrap_or(f64::NAN);
        out += &format!("  {} changed frames; capture {:.1}/{:.1} ms, encode {:.1}/{:.1} ms, {} KB\n",
            capture.len(), at(&capture, 50), at(&capture, 95), at(&encode, 50), at(&encode, 95), bytes / 1024);
    }
    out
}

/// Keeps the decoder and the input code in the binary, so its size can be compared.
pub fn weigh() {
    use crate::input::{Enigo, Key, KeyboardControllable, MouseButton, MouseControllable};
    let mut dec = VpxDecoder::new(VpxDecoderConfig { codec: VpxVideoCodecId::VP9 }).unwrap();
    let mut rgb = ImageRgb::new(ImageFormat::ARGB, 1);
    for img in dec.decode(&std::fs::read("frame").unwrap()).unwrap() { img.to(&mut rgb); }
    let mut e = Enigo::new();
    e.mouse_move_to(1, 1);
    e.mouse_down(MouseButton::Left).unwrap();
    e.mouse_up(MouseButton::Left);
    e.key_click(Key::Return);
    e.key_sequence("a");
}
