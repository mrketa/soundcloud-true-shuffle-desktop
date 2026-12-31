#[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
use std::collections::HashSet;
#[cfg(target_os = "macos")]
use std::collections::HashMap;

use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::GlobalHotKeyManager;
use sc_model::{GlobalHotkeyBindings, HotkeyAction};

use crate::PlatformEvent;

pub fn action_to_event(action: HotkeyAction) -> PlatformEvent {
    match action {
        HotkeyAction::PlayPause => PlatformEvent::PlayPause,
        HotkeyAction::NextTrack => PlatformEvent::NextTrack,
        HotkeyAction::PrevTrack => PlatformEvent::PrevTrack,
        HotkeyAction::VolumeUp => PlatformEvent::VolumeUp,
        HotkeyAction::VolumeDown => PlatformEvent::VolumeDown,
        HotkeyAction::ToggleMute => PlatformEvent::ToggleMute,
        HotkeyAction::OpenLikeAction => PlatformEvent::OpenLikeAction,
    }
}

pub fn format_hotkey_display(canonical: &str) -> String {
    if cfg!(target_os = "macos") {
        canonical
            .split('+')
            .map(|tok| match tok.trim() {
                "Alt" | "Option" | "Opt" => "Opt",
                "Super" | "Meta" | "Win" | "Cmd" => "Cmd",
                other => other,
            })
            .collect::<Vec<_>>()
            .join("+")
    } else {
        canonical.to_string()
    }
}

fn is_standalone_allowed(code: Code) -> bool {
    matches!(
        code,
        Code::F1
            | Code::F2
            | Code::F3
            | Code::F4
            | Code::F5
            | Code::F6
            | Code::F7
            | Code::F8
            | Code::F9
            | Code::F10
            | Code::F11
            | Code::F12
            | Code::MediaPlayPause
            | Code::MediaTrackNext
            | Code::MediaTrackPrevious
            | Code::AudioVolumeUp
            | Code::AudioVolumeDown
            | Code::AudioVolumeMute
    )
}

fn parse_code(token: &str) -> Option<Code> {
    let lower = token.to_ascii_lowercase();
    let code = match lower.as_str() {
        "a" => Code::KeyA,
        "b" => Code::KeyB,
        "c" => Code::KeyC,
        "d" => Code::KeyD,
        "e" => Code::KeyE,
        "f" => Code::KeyF,
        "g" => Code::KeyG,
        "h" => Code::KeyH,
        "i" => Code::KeyI,
        "j" => Code::KeyJ,
        "k" => Code::KeyK,
        "l" => Code::KeyL,
        "m" => Code::KeyM,
        "n" => Code::KeyN,
        "o" => Code::KeyO,
        "p" => Code::KeyP,
        "q" => Code::KeyQ,
        "r" => Code::KeyR,
        "s" => Code::KeyS,
        "t" => Code::KeyT,
        "u" => Code::KeyU,
        "v" => Code::KeyV,
        "w" => Code::KeyW,
        "x" => Code::KeyX,
        "y" => Code::KeyY,
        "z" => Code::KeyZ,
        "0" => Code::Digit0,
        "1" => Code::Digit1,
        "2" => Code::Digit2,
        "3" => Code::Digit3,
        "4" => Code::Digit4,
        "5" => Code::Digit5,
        "6" => Code::Digit6,
        "7" => Code::Digit7,
        "8" => Code::Digit8,
        "9" => Code::Digit9,
        "f1" => Code::F1,
        "f2" => Code::F2,
        "f3" => Code::F3,
        "f4" => Code::F4,
        "f5" => Code::F5,
        "f6" => Code::F6,
        "f7" => Code::F7,
        "f8" => Code::F8,
        "f9" => Code::F9,
        "f10" => Code::F10,
        "f11" => Code::F11,
        "f12" => Code::F12,
        "left" | "arrowleft" => Code::ArrowLeft,
        "right" | "arrowright" => Code::ArrowRight,
        "up" | "arrowup" => Code::ArrowUp,
        "down" | "arrowdown" => Code::ArrowDown,
        "space" => Code::Space,
        "enter" | "return" => Code::Enter,
        "tab" => Code::Tab,
        "home" => Code::Home,
        "end" => Code::End,
        "pageup" => Code::PageUp,
        "pagedown" => Code::PageDown,
        "insert" => Code::Insert,
        "delete" | "del" => Code::Delete,
        "minus" | "-" => Code::Minus,
        "equal" | "=" => Code::Equal,
        "bracketleft" | "[" => Code::BracketLeft,
        "bracketright" | "]" => Code::BracketRight,
        "comma" | "," => Code::Comma,
        "period" | "." => Code::Period,
        "slash" | "/" => Code::Slash,
        "semicolon" | ";" => Code::Semicolon,
        "mediaplaypause" => Code::MediaPlayPause,
        "mediatracknext" => Code::MediaTrackNext,
        "mediatrackprevious" => Code::MediaTrackPrevious,
        "audiovolumeup" => Code::AudioVolumeUp,
        "audiovolumedown" => Code::AudioVolumeDown,
        "audiovolumemute" => Code::AudioVolumeMute,
        "numpad0" => Code::Numpad0,
        "numpad1" => Code::Numpad1,
        "numpad2" => Code::Numpad2,
        "numpad3" => Code::Numpad3,
        "numpad4" => Code::Numpad4,
        "numpad5" => Code::Numpad5,
        "numpad6" => Code::Numpad6,
        "numpad7" => Code::Numpad7,
        "numpad8" => Code::Numpad8,
        "numpad9" => Code::Numpad9,
        _ => return None,
    };
    Some(code)
}

pub fn parse_global_hotkey(raw: &str) -> Result<(Option<Modifiers>, Code), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("empty hotkey".to_string());
    }
    let mut mods = Modifiers::empty();
    let mut key_code: Option<Code> = None;
    for part in trimmed.split('+') {
        let tok = part.trim();
        if tok.is_empty() {
            return Err(format!("malformed hotkey '{trimmed}'"));
        }
        match tok.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => mods |= Modifiers::CONTROL,
            "alt" | "opt" | "option" => mods |= Modifiers::ALT,
            "shift" => mods |= Modifiers::SHIFT,
            "super" | "meta" | "cmd" | "win" => mods |= Modifiers::META,
            _ => {
                if key_code.is_some() {
                    return Err(format!("multiple keys in hotkey '{trimmed}'"));
                }
                let code = parse_code(tok).ok_or_else(|| format!("unknown key '{tok}'"))?;
                key_code = Some(code);
            }
        }
    }
    let code = key_code.ok_or_else(|| format!("missing key in hotkey '{trimmed}'"))?;
    if mods.is_empty() && !is_standalone_allowed(code) {
        return Err(format!(
            "hotkey '{trimmed}' requires at least one modifier (Ctrl, Alt, Shift, or Super)"
        ));
    }
    Ok(((!mods.is_empty()).then_some(mods), code))
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
pub(crate) struct RegisteredHotkeys {
    manager: GlobalHotKeyManager,
    bindings: Vec<(HotKey, HotkeyAction, PlatformEvent)>,
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
impl RegisteredHotkeys {
    pub(crate) fn new(
        enabled: bool,
        bindings: &GlobalHotkeyBindings,
    ) -> (Option<Self>, Vec<(HotkeyAction, String)>) {
        let Ok(manager) = GlobalHotKeyManager::new() else {
            return (None, Vec::new());
        };
        let mut reg = Self {
            manager,
            bindings: Vec::new(),
        };
        let errors = reg.apply(enabled, bindings);
        (Some(reg), errors)
    }

    pub(crate) fn unregister_all(&mut self) {
        for (hk, _, _) in self.bindings.drain(..) {
            let _ = self.manager.unregister(hk);
        }
    }

    pub(crate) fn apply(
        &mut self,
        enabled: bool,
        bindings: &GlobalHotkeyBindings,
    ) -> Vec<(HotkeyAction, String)> {
        self.unregister_all();
        if !enabled {
            return Vec::new();
        }
        let mut seen: HashSet<(Option<Modifiers>, Code)> = HashSet::new();
        let mut errors = Vec::new();
        for &action in HotkeyAction::all() {
            let Some(raw) = bindings.get(action) else {
                continue;
            };
            let (mods, code) = match parse_global_hotkey(raw) {
                Ok(parsed) => parsed,
                Err(err) => {
                    errors.push((action, err));
                    continue;
                }
            };
            if !seen.insert((mods, code)) {
                errors.push((action, format!("duplicate shortcut '{raw}'")));
                continue;
            }
            let hk = HotKey::new(mods, code);
            match self.manager.register(hk) {
                Ok(()) => self.bindings.push((hk, action, action_to_event(action))),
                Err(err) => errors.push((action, err.to_string())),
            }
        }
        errors
    }

    #[cfg(not(target_os = "macos"))]
    pub(crate) fn lookup(&self, id: u32) -> Option<PlatformEvent> {
        self.bindings
            .iter()
            .find(|(hk, _, _)| hk.id() == id)
            .map(|(_, _, ev)| ev.clone())
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn hotkey_map(&self) -> HashMap<u32, PlatformEvent> {
        self.bindings
            .iter()
            .map(|(hk, _, ev)| (hk.id(), ev.clone()))
            .collect()
    }
}
