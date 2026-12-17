//! Преобразование событий winit в события Servo.

use std::str::FromStr;

use servo::{
    Code, Cursor, Key, KeyState, KeyboardEvent, Location, Modifiers, MouseButton, NamedKey,
};
use winit::event::{ElementState, KeyEvent};
use winit::keyboard::{Key as WKey, KeyLocation, ModifiersState, PhysicalKey};
use winit::window::CursorIcon;

pub fn keyboard(event: &KeyEvent, mods: ModifiersState) -> KeyboardEvent {
    let key = match &event.logical_key {
        WKey::Character(s) => Key::Character(s.to_string()),
        WKey::Named(winit::keyboard::NamedKey::Space) => Key::Character(" ".into()),
        // Имена клавиш в winit и keyboard-types взяты из одной спецификации W3C.
        WKey::Named(named) => {
            Key::Named(NamedKey::from_str(&format!("{named:?}")).unwrap_or(NamedKey::Unidentified))
        }
        _ => Key::Named(NamedKey::Unidentified),
    };
    let code = match event.physical_key {
        PhysicalKey::Code(c) => {
            let name = format!("{c:?}").replace("Super", "Meta");
            Code::from_str(&name).unwrap_or(Code::Unidentified)
        }
        PhysicalKey::Unidentified(_) => Code::Unidentified,
    };
    let location = match event.location {
        KeyLocation::Standard => Location::Standard,
        KeyLocation::Left => Location::Left,
        KeyLocation::Right => Location::Right,
        KeyLocation::Numpad => Location::Numpad,
    };
    let modifiers = modifiers(mods);
    let state = match event.state {
        ElementState::Pressed => KeyState::Down,
        ElementState::Released => KeyState::Up,
    };
    KeyboardEvent::new_without_event(state, key, code, location, modifiers, event.repeat, false)
}

pub fn modifiers(mods: ModifiersState) -> Modifiers {
    let mut modifiers = Modifiers::empty();
    modifiers.set(Modifiers::SHIFT, mods.shift_key());
    modifiers.set(Modifiers::CONTROL, mods.control_key());
    modifiers.set(Modifiers::ALT, mods.alt_key());
    modifiers.set(Modifiers::META, mods.super_key());
    modifiers
}

pub fn mouse_button(button: winit::event::MouseButton) -> Option<MouseButton> {
    match button {
        winit::event::MouseButton::Left => Some(MouseButton::Primary),
        winit::event::MouseButton::Middle => Some(MouseButton::Auxiliary),
        winit::event::MouseButton::Right => Some(MouseButton::Secondary),
        _ => None,
    }
}

pub fn cursor(cursor: Cursor) -> Option<CursorIcon> {
    Some(match cursor {
        Cursor::None => return None,
        Cursor::Pointer => CursorIcon::Pointer,
        Cursor::ContextMenu => CursorIcon::ContextMenu,
        Cursor::Help => CursorIcon::Help,
        Cursor::Progress => CursorIcon::Progress,
        Cursor::Wait => CursorIcon::Wait,
        Cursor::Cell => CursorIcon::Cell,
        Cursor::Crosshair => CursorIcon::Crosshair,
        Cursor::Text => CursorIcon::Text,
        Cursor::VerticalText => CursorIcon::VerticalText,
        Cursor::Alias => CursorIcon::Alias,
        Cursor::Copy => CursorIcon::Copy,
        Cursor::Move => CursorIcon::Move,
        Cursor::NoDrop => CursorIcon::NoDrop,
        Cursor::NotAllowed => CursorIcon::NotAllowed,
        Cursor::Grab => CursorIcon::Grab,
        Cursor::Grabbing => CursorIcon::Grabbing,
        _ => CursorIcon::Default,
    })
}
