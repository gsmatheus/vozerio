//! What the person does over someone else's screen, as actions for that computer.
//!
//! Letters travel as text, so each side keeps its own keyboard layout. Shortcuts and keys with a name
//! travel as keys. Modifiers are only pressed there when something needs them.

use eframe::egui::{Event, Key as Pressed, Modifiers, MouseWheelUnit, PointerButton, Pos2, Rect, Vec2, vec2};
use vozerio_client_core::screen::{Action, Button, Key};

/// Points of a touchpad that make one step of the wheel.
const STEP: f32 = 40.0;

#[derive(Default)]
pub struct Hands {
    modifiers: Modifiers,
    /// The Windows key is pressed there.
    windows: bool,
    down: Vec<(Pressed, Key)>,
    buttons: Vec<PointerButton>,
    /// Where the pointer is, and whether the other side knows.
    at: Option<((u16, u16), bool)>,
    wheel: Vec2,
    /// The shortcut the last copy, cut or paste already stood for.
    tapped: Option<Pressed>,
}

/// What reaches the other computer right now.
#[derive(Clone, Copy)]
pub struct Reach {
    pub area: Rect,
    /// The pointer is over the picture, with nothing on top.
    pub mouse: bool,
    pub keys: bool,
}

impl Hands {
    pub fn take(&mut self, events: &[Event], held: Modifiers, reach: Reach) -> Vec<Action> {
        let mut out = vec![];
        let mut skip = false;
        for (i, event) in events.iter().enumerate() {
            if std::mem::take(&mut skip) {
                continue;
            }
            match event {
                Event::PointerMoved(pos) if reach.mouse || !self.buttons.is_empty() => self.move_to(*pos, reach.area),
                Event::PointerButton { pos, button, pressed, modifiers } => {
                    let Some(name) = mouse_button(*button) else { continue };
                    if *pressed && reach.mouse && reach.area.contains(*pos) {
                        self.move_to(*pos, reach.area);
                        self.flush(&mut out);
                        self.hold(*modifiers, &mut out);
                        self.buttons.push(*button);
                        out.push(Action::Button { button: name, down: true });
                    } else if !*pressed && self.buttons.contains(button) {
                        self.move_to(*pos, reach.area);
                        self.flush(&mut out);
                        self.buttons.retain(|b| b != button);
                        out.push(Action::Button { button: name, down: false });
                    }
                }
                Event::MouseWheel { unit, delta, modifiers, .. } if reach.mouse => {
                    self.wheel += match unit {
                        MouseWheelUnit::Point => *delta / STEP,
                        MouseWheelUnit::Line => *delta,
                        MouseWheelUnit::Page => *delta * 10.0,
                    };
                    let whole = vec2(self.wheel.x.trunc(), self.wheel.y.trunc());
                    self.wheel -= whole;
                    if whole != Vec2::ZERO {
                        self.flush(&mut out);
                        self.hold(*modifiers, &mut out);
                        // egui says where the page goes; the wheel, where the eyes go.
                        out.push(Action::Wheel { x: -whole.x as i16, y: whole.y as i16 });
                    }
                }
                Event::Key { key, pressed: true, modifiers, .. } if reach.keys => {
                    let shortcut = modifiers.ctrl || modifiers.alt || self.windows;
                    let text = match events.get(i + 1) {
                        Some(Event::Text(text)) => Some(text.as_str()),
                        _ => None,
                    };
                    let name = match named(*key) {
                        // An accent followed by a space writes the accent alone.
                        Some(Key::Space) if text.is_some_and(|t| t != " ") => None,
                        Some(name) => Some(name),
                        None if shortcut => letter(*key),
                        None => None,
                    };
                    let Some(name) = name else { continue };
                    skip = (name == Key::Space || self.windows) && text.is_some();
                    self.hold(*modifiers, &mut out);
                    if !self.down.iter().any(|(k, _)| k == key) {
                        self.down.push((*key, name));
                    }
                    out.push(Action::Key { key: name, down: true });
                }
                Event::Key { key, pressed: false, modifiers, .. } => {
                    if let Some(at) = self.down.iter().position(|(k, _)| k == key) {
                        let (_, name) = self.down.swap_remove(at);
                        out.push(Action::Key { key: name, down: false });
                    } else if self.tapped == Some(*key) {
                        self.tapped = None;
                    } else if reach.keys && *key == Pressed::V && modifiers.ctrl {
                        // With nothing to paste here, only the release is heard of.
                        self.tap(*key, *modifiers, &mut out);
                        self.tapped = None;
                    }
                }
                Event::Copy if reach.keys => self.tap(Pressed::C, held, &mut out),
                Event::Cut if reach.keys => self.tap(Pressed::X, held, &mut out),
                Event::Paste(_) | Event::PasteImage(_) if reach.keys => self.tap(Pressed::V, held, &mut out),
                Event::Text(text) if reach.keys && !text.is_empty() => {
                    self.hold(Modifiers::NONE, &mut out);
                    out.push(Action::Text(text.clone()));
                }
                Event::WindowFocused(false) => self.let_go(&mut out),
                _ => {}
            }
        }
        self.flush(&mut out);
        let kept = Modifiers {
            ctrl: self.modifiers.ctrl && held.ctrl,
            shift: self.modifiers.shift && held.shift,
            alt: self.modifiers.alt && held.alt,
            ..Modifiers::NONE
        };
        self.hold(kept, &mut out);
        out
    }

    /// The Windows key, which arrives by its own way.
    pub fn windows_key(&mut self, down: bool, out: &mut Vec<Action>) {
        if self.windows != down {
            self.windows = down;
            out.push(Action::Key { key: Key::Super, down });
        }
    }

    /// Lets go of everything that is pressed on the other computer.
    pub fn let_go(&mut self, out: &mut Vec<Action>) {
        out.extend(self.down.drain(..).map(|(_, key)| Action::Key { key, down: false }));
        let buttons = std::mem::take(&mut self.buttons);
        out.extend(buttons.into_iter().filter_map(mouse_button).map(|button| Action::Button { button, down: false }));
        self.hold(Modifiers::NONE, out);
        self.windows_key(false, out);
        self.wheel = Vec2::ZERO;
    }

    fn move_to(&mut self, pos: Pos2, area: Rect) {
        let part = |v: f32, from: f32, side: f32| (((v - from) / side).clamp(0.0, 1.0) * 65535.0).round() as u16;
        let at = (part(pos.x, area.left(), area.width()), part(pos.y, area.top(), area.height()));
        if self.at.is_none_or(|(old, _)| old != at) {
            self.at = Some((at, false));
        }
    }

    fn flush(&mut self, out: &mut Vec<Action>) {
        if let Some(((x, y), told)) = &mut self.at
            && !*told
        {
            *told = true;
            out.push(Action::Move { x: *x, y: *y });
        }
    }

    fn tap(&mut self, key: Pressed, mut modifiers: Modifiers, out: &mut Vec<Action>) {
        let Some(name) = letter(key) else { return };
        modifiers.ctrl = true;
        self.hold(modifiers, out);
        out.extend([true, false].map(|down| Action::Key { key: name, down }));
        self.tapped = Some(key);
    }

    /// Presses or lets go of Ctrl, Shift and Alt until they are as asked.
    fn hold(&mut self, want: Modifiers, out: &mut Vec<Action>) {
        for (have, want, key) in [
            (&mut self.modifiers.ctrl, want.ctrl, Key::Ctrl),
            (&mut self.modifiers.shift, want.shift, Key::Shift),
            (&mut self.modifiers.alt, want.alt, Key::Alt),
        ] {
            if *have != want {
                *have = want;
                out.push(Action::Key { key, down: want });
            }
        }
    }
}

fn mouse_button(button: PointerButton) -> Option<Button> {
    match button {
        PointerButton::Primary => Some(Button::Left),
        PointerButton::Secondary => Some(Button::Right),
        PointerButton::Middle => Some(Button::Middle),
        _ => None,
    }
}

fn named(key: Pressed) -> Option<Key> {
    Some(match key {
        Pressed::Enter => Key::Enter,
        Pressed::Tab => Key::Tab,
        Pressed::Space => Key::Space,
        Pressed::Escape => Key::Escape,
        Pressed::Backspace => Key::Backspace,
        Pressed::Delete => Key::Delete,
        Pressed::Insert => Key::Insert,
        Pressed::Home => Key::Home,
        Pressed::End => Key::End,
        Pressed::PageUp => Key::PageUp,
        Pressed::PageDown => Key::PageDown,
        Pressed::ArrowLeft => Key::Left,
        Pressed::ArrowRight => Key::Right,
        Pressed::ArrowUp => Key::Up,
        Pressed::ArrowDown => Key::Down,
        _ => {
            let number = key.name().strip_prefix('F')?.parse().ok()?;
            return (1..=12).contains(&number).then_some(Key::Function(number));
        }
    })
}

/// The key of a shortcut, by what is written on it.
fn letter(key: Pressed) -> Option<Key> {
    let mut symbol = key.symbol_or_name().chars();
    match (symbol.next(), symbol.next()) {
        (Some('−'), None) => Some(Key::Char('-')),
        (Some(c), None) if c.is_ascii() => Some(Key::Char(c.to_ascii_lowercase())),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::pos2;

    const REACH: Reach =
        Reach { area: Rect { min: pos2(100.0, 100.0), max: pos2(300.0, 200.0) }, mouse: true, keys: true };

    fn key(key: Pressed, pressed: bool, modifiers: Modifiers) -> Event {
        Event::Key { key, physical_key: None, pressed, repeat: false, modifiers }
    }

    fn press(key: Key) -> Action {
        Action::Key { key, down: true }
    }

    fn release(key: Key) -> Action {
        Action::Key { key, down: false }
    }

    #[test]
    fn text_goes_as_text_and_without_shift() {
        let mut hands = Hands::default();
        let shift = Modifiers::SHIFT;
        let events = [key(Pressed::A, true, shift), Event::Text("Ã".into()), key(Pressed::A, false, shift)];
        assert_eq!(hands.take(&events, shift, REACH), [Action::Text("Ã".into())]);
        // Selecting with the arrows needs it there.
        let events = [key(Pressed::ArrowLeft, true, shift), key(Pressed::ArrowLeft, false, shift)];
        assert_eq!(hands.take(&events, shift, REACH), [press(Key::Shift), press(Key::Left), release(Key::Left)]);
        assert_eq!(hands.take(&[Event::Text("b".into())], Modifiers::NONE, REACH), [
            release(Key::Shift),
            Action::Text("b".into())
        ]);
    }

    #[test]
    fn a_space_is_a_key_unless_it_ends_an_accent() {
        let mut hands = Hands::default();
        let none = Modifiers::NONE;
        let events = [key(Pressed::Space, true, none), Event::Text(" ".into())];
        assert_eq!(hands.take(&events, none, REACH), [press(Key::Space)]);
        assert_eq!(hands.take(&[key(Pressed::Space, false, none)], none, REACH), [release(Key::Space)]);
        let events = [key(Pressed::Space, true, none), Event::Text("~".into())];
        assert_eq!(hands.take(&events, none, REACH), [Action::Text("~".into())]);
    }

    #[test]
    fn shortcuts_hold_ctrl_only_while_it_is_held() {
        let mut hands = Hands::default();
        let ctrl = Modifiers::CTRL;
        let copy = [press(Key::Ctrl), press(Key::Char('c')), release(Key::Char('c'))];
        assert_eq!(hands.take(&[Event::Copy, key(Pressed::C, false, ctrl)], ctrl, REACH), copy);
        assert_eq!(hands.take(&[], Modifiers::NONE, REACH), [release(Key::Ctrl)]);
        // Nothing to paste on this side: the other one may have something.
        let paste = [press(Key::Ctrl), press(Key::Char('v')), release(Key::Char('v'))];
        assert_eq!(hands.take(&[key(Pressed::V, false, ctrl)], ctrl, REACH), paste);
        assert_eq!(hands.take(&[key(Pressed::Z, true, ctrl)], ctrl, REACH), [press(Key::Char('z'))]);
    }

    #[test]
    fn letters_with_the_windows_key_are_shortcuts() {
        let mut hands = Hands::default();
        let none = Modifiers::NONE;
        let mut out = vec![];
        hands.windows_key(true, &mut out);
        out.extend(hands.take(&[key(Pressed::E, true, none), Event::Text("e".into())], none, REACH));
        assert_eq!(out, [press(Key::Super), press(Key::Char('e'))]);
        out.clear();
        hands.let_go(&mut out);
        assert_eq!(out, [release(Key::Char('e')), release(Key::Super)]);
    }

    #[test]
    fn the_mouse_only_counts_over_the_picture() {
        let mut hands = Hands::default();
        let none = Modifiers::NONE;
        let click = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: none };
        assert_eq!(hands.take(&[click(pos2(50.0, 50.0), true)], none, REACH), []);
        let events = [Event::PointerMoved(pos2(120.0, 120.0)), Event::PointerMoved(pos2(300.0, 100.0))];
        assert_eq!(hands.take(&events, none, REACH), [Action::Move { x: 65535, y: 0 }]);
        let down = Action::Button { button: Button::Left, down: true };
        assert_eq!(hands.take(&[click(pos2(300.0, 100.0), true)], none, REACH), [down]);
        // Dragging outside goes on, held to the edge.
        let outside = Reach { mouse: false, ..REACH };
        let events = [Event::PointerMoved(pos2(0.0, 500.0)), click(pos2(0.0, 500.0), false)];
        let up = Action::Button { button: Button::Left, down: false };
        assert_eq!(hands.take(&events, none, outside), [Action::Move { x: 0, y: 65535 }, up]);
    }

    #[test]
    fn everything_is_let_go_when_the_window_loses_the_focus() {
        let mut hands = Hands::default();
        let alt = Modifiers::ALT;
        hands.take(&[key(Pressed::F4, true, alt)], alt, REACH);
        let out = hands.take(&[Event::WindowFocused(false)], alt, REACH);
        assert_eq!(out, [release(Key::Function(4)), release(Key::Alt)]);
    }
}
