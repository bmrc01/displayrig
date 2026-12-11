use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fmt;

use anyhow::{Context, Result, ensure};
use async_channel::Sender;
use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyNameTextW, HOT_KEY_MODIFIERS, MAPVK_VK_TO_VSC_EX, MOD_ALT, MOD_CONTROL,
    MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, MapVirtualKeyW, RegisterHotKey, UnregisterHotKey, VK_CONTROL,
    VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, GetForegroundWindow, HHOOK,
    HWND_MESSAGE, KBDLLHOOKSTRUCT, RegisterClassW, SetWindowsHookExW, UnhookWindowsHookEx,
    UnregisterClassW, WH_KEYBOARD_LL, WM_HOTKEY, WM_KEYUP, WM_SYSKEYUP, WNDCLASSW,
};
use windows::core::{Error, PCWSTR, w};

use crate::tray::Command;

const DEFAULT_MODIFIERS: u32 = MOD_CONTROL.0 | MOD_ALT.0 | MOD_SHIFT.0;
const WINDOW_CLASS: PCWSTR = w!("DisplayRig.Shortcuts");
pub(crate) const MIN_STEP: i32 = 1;
pub(crate) const MAX_STEP: i32 = 20;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub(crate) struct Chord {
    modifiers: u32,
    key: u32,
}

impl Chord {
    const fn default_key(key: u32) -> Self {
        Self {
            modifiers: DEFAULT_MODIFIERS,
            key,
        }
    }

    pub(crate) const fn space() -> Self {
        Self {
            modifiers: 0,
            key: 0x20,
        }
    }

    pub(crate) fn is_modifier_only(self) -> bool {
        self.key == 0
    }

    pub(crate) fn has_altgr_conflict(self) -> bool {
        self.key != 0
            && self.modifiers & (MOD_CONTROL.0 | MOD_ALT.0 | MOD_WIN.0) == MOD_CONTROL.0 | MOD_ALT.0
    }

    fn validate(self) -> Result<()> {
        ensure!(
            self.modifiers != 0 && self.modifiers & !(DEFAULT_MODIFIERS | MOD_WIN.0) == 0,
            "Hold Windows, Ctrl, Alt, or Shift and press another key."
        );
        ensure!(
            matches!(self.key,
                0x08 | 0x09 | 0x0d | 0x1b | 0x20..=0x28 | 0x2d..=0x2e |
                0x30..=0x39 | 0x41..=0x5a | 0x60..=0x6f | 0x70..=0x7a |
                0x7c..=0x87 | 0xba..=0xc0 | 0xdb..=0xdf | 0xe2),
            "This key is unavailable for shortcuts. Choose another key."
        );
        Ok(())
    }

    pub fn modifiers_held(self) -> bool {
        modifier_state() & self.modifiers == self.modifiers
    }

    pub(crate) fn key_labels(self) -> impl Iterator<Item = String> {
        let key = (self.key != 0).then(|| self.key_label());
        [
            (MOD_WIN, "Win"),
            (MOD_CONTROL, "Ctrl"),
            (MOD_ALT, "Alt"),
            (MOD_SHIFT, "Shift"),
        ]
        .into_iter()
        .filter(move |(modifier, _)| self.modifiers & modifier.0 != 0)
        .map(|(_, label)| label.to_owned())
        .chain(key)
    }

    fn key_label(self) -> String {
        match self.key {
            0x25 => "←",
            0x26 => "↑",
            0x27 => "→",
            0x28 => "↓",
            0x30..=0x39 | 0x41..=0x5a => return (self.key as u8 as char).to_string(),
            0x60..=0x69 => return format!("Numpad {}", self.key - 0x60),
            0x70..=0x87 => return format!("F{}", self.key - 0x6f),
            key => {
                let mut name = [0; 64];
                // SAFETY: The key is a value and the output buffer is valid for the call.
                let length = unsafe {
                    let scan = MapVirtualKeyW(key, MAPVK_VK_TO_VSC_EX);
                    let extended = i32::from(scan & 0xff00 != 0) << 24;
                    GetKeyNameTextW(extended | ((scan & 0xff) as i32) << 16, &mut name)
                };
                if length > 0 {
                    return String::from_utf16_lossy(&name[..length as usize]);
                }
                return format!("Key {key:#x}");
            }
        }
        .to_owned()
    }
}

impl fmt::Display for Chord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.key_labels().collect::<Vec<_>>().join("+"))
    }
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum Action {
    Decrease,
    Increase,
    Picker,
    Profile(String),
}

impl Action {
    pub fn label(&self) -> &str {
        match self {
            Self::Decrease => "Decrease brightness",
            Self::Increase => "Increase brightness",
            Self::Picker => "Open profile picker",
            Self::Profile(name) => name,
        }
    }

    fn repeats(&self) -> bool {
        matches!(self, Self::Decrease | Self::Increase)
    }
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub(crate) struct ShortcutSettings {
    decrease: Option<Chord>,
    increase: Option<Chord>,
    picker: Option<Chord>,
    pub profiles: BTreeMap<String, Chord>,
    pub brightness_step: i32,
}

impl Default for ShortcutSettings {
    fn default() -> Self {
        Self {
            decrease: Some(Chord::default_key(0x28)),
            increase: Some(Chord::default_key(0x26)),
            picker: Some(Chord::default_key(u32::from(b'P'))),
            profiles: BTreeMap::new(),
            brightness_step: 5,
        }
    }
}

impl ShortcutSettings {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }

    pub fn step(&self) -> i32 {
        self.brightness_step.clamp(MIN_STEP, MAX_STEP)
    }

    pub fn chord(&self, action: &Action) -> Option<Chord> {
        match action {
            Action::Decrease => self.decrease,
            Action::Increase => self.increase,
            Action::Picker => self.picker,
            Action::Profile(name) => self.profiles.get(name).copied(),
        }
    }

    pub fn bindings(&self) -> impl Iterator<Item = (Action, Chord)> + '_ {
        [Action::Decrease, Action::Increase, Action::Picker]
            .into_iter()
            .filter_map(|action| self.chord(&action).map(|chord| (action, chord)))
            .chain(
                self.profiles
                    .iter()
                    .map(|(name, &chord)| (Action::Profile(name.clone()), chord)),
            )
    }

    pub fn validate_binding(&self, action: &Action, chord: Chord) -> Result<()> {
        chord.validate()?;
        if let Some((other, _)) = self
            .bindings()
            .find(|(other, existing)| other != action && *existing == chord)
        {
            anyhow::bail!("{chord} is already assigned to {}.", other.label());
        }
        Ok(())
    }

    pub fn set(&mut self, action: &Action, chord: Option<Chord>) -> Result<()> {
        if let Some(chord) = chord {
            self.validate_binding(action, chord)?;
        }
        match action {
            Action::Decrease => self.decrease = chord,
            Action::Increase => self.increase = chord,
            Action::Picker => self.picker = chord,
            Action::Profile(name) => match chord {
                Some(chord) => {
                    self.profiles.insert(name.clone(), chord);
                }
                None => {
                    self.profiles.remove(name);
                }
            },
        }
        Ok(())
    }
}

thread_local! {
    static EVENTS: RefCell<Option<Sender<Command>>> = const { RefCell::new(None) };
    static CAPTURE: Cell<Option<Capture>> = const { Cell::new(None) };
}

pub(crate) struct Hotkeys {
    hwnd: HWND,
    instance: HINSTANCE,
    bindings: BTreeMap<Chord, (i32, Action)>,
    next_id: i32,
}

impl Hotkeys {
    pub fn new(send: Sender<Command>) -> Result<Self> {
        let instance = module()?;
        // SAFETY: The window class uses the current module and a static callback and name.
        let hwnd = unsafe {
            let registered = RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(hotkey_proc),
                hInstance: instance,
                lpszClassName: WINDOW_CLASS,
                ..Default::default()
            });
            ensure!(
                registered != 0,
                "Could not register the shortcut window: {}",
                Error::from_win32()
            );
            let window = CreateWindowExW(
                Default::default(),
                WINDOW_CLASS,
                w!(""),
                Default::default(),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(instance),
                None,
            );
            if window.is_err() {
                let _ = UnregisterClassW(WINDOW_CLASS, Some(instance));
            }
            window
        }
        .context("Could not create the shortcut window")?;
        EVENTS.with_borrow_mut(|events| *events = Some(send));
        Ok(Self {
            hwnd,
            instance,
            bindings: BTreeMap::new(),
            next_id: 1,
        })
    }

    pub fn action(&self, chord: Chord) -> Option<Action> {
        self.bindings.get(&chord).map(|(_, action)| action.clone())
    }

    pub fn pressed(&self, id: i32, chord: Chord) -> Option<Action> {
        let (registered, action) = self.bindings.get(&chord)?;
        (*registered == id).then(|| action.clone())
    }

    pub fn register(&mut self, action: &Action, chord: Chord) -> Result<()> {
        if let Some((_, existing)) = self.bindings.get(&chord) {
            ensure!(
                existing == action,
                "{chord} is already assigned to {}.",
                existing.label()
            );
            return Ok(());
        }
        chord.validate()?;
        let id = (self.next_id..=0xBFFF)
            .chain(1..self.next_id)
            .find(|id| self.bindings.values().all(|(used, _)| id != used))
            .context("Too many shortcuts are registered.")?;
        let flags = HOT_KEY_MODIFIERS(chord.modifiers)
            | if action.repeats() {
                HOT_KEY_MODIFIERS(0)
            } else {
                MOD_NOREPEAT
            };
        // SAFETY: The message-only window was created on this thread.
        unsafe { RegisterHotKey(Some(self.hwnd), id, flags, chord.key) }
            .with_context(|| format!("{chord} is unavailable. Choose a different shortcut."))?;
        self.next_id = id % 0xBFFF + 1;
        self.bindings.insert(chord, (id, action.clone()));
        Ok(())
    }

    pub fn remove(&mut self, chord: Chord) {
        if let Some((id, _)) = self.bindings.remove(&chord) {
            // SAFETY: This registration belongs to our message-only window on this thread.
            let _ = unsafe { UnregisterHotKey(Some(self.hwnd), id) };
        }
    }

    pub fn sync(&mut self, settings: &ShortcutSettings) -> BTreeMap<Action, String> {
        let mut desired = BTreeMap::new();
        let mut errors = BTreeMap::new();
        for (action, chord) in settings.bindings() {
            if let Some(other) = desired.get(&chord) {
                let other: &Action = other;
                errors.insert(
                    action,
                    format!("{chord} is already assigned to {}.", other.label()),
                );
            } else {
                desired.insert(chord, action);
            }
        }
        let removed: Vec<_> = self
            .bindings
            .iter()
            .filter_map(|(&chord, (_, action))| {
                desired
                    .get(&chord)
                    .filter(|new| new.repeats() == action.repeats())
                    .is_none()
                    .then_some(chord)
            })
            .collect();
        for chord in removed {
            self.remove(chord);
        }
        for (chord, action) in desired {
            if let Some((_, old)) = self.bindings.get_mut(&chord) {
                *old = action;
            } else if let Err(error) = self.register(&action, chord) {
                errors.insert(action, error.to_string());
            }
        }
        errors
    }
}

impl Drop for Hotkeys {
    fn drop(&mut self) {
        for chord in self.bindings.keys().copied().collect::<Vec<_>>() {
            self.remove(chord);
        }
        // SAFETY: The owning thread destroys the window after removing its registrations.
        unsafe {
            let _ = DestroyWindow(self.hwnd);
            let _ = UnregisterClassW(WINDOW_CLASS, Some(self.instance));
        }
        EVENTS.with_borrow_mut(|events| *events = None);
    }
}

fn module() -> Result<HINSTANCE> {
    // SAFETY: No name requests the current executable's module handle.
    Ok(HINSTANCE(unsafe { GetModuleHandleW(None)? }.0))
}

fn modifier_state() -> u32 {
    [
        (VK_CONTROL, MOD_CONTROL),
        (VK_MENU, MOD_ALT),
        (VK_SHIFT, MOD_SHIFT),
        (VK_LWIN, MOD_WIN),
        (VK_RWIN, MOD_WIN),
    ]
    .into_iter()
    .fold(0, |state, (key, flag)| {
        // SAFETY: This queries only the state of a valid modifier key.
        if unsafe { GetAsyncKeyState(i32::from(key.0)) } < 0 {
            state | flag.0
        } else {
            state
        }
    })
}

fn send(command: Command) {
    EVENTS.with_borrow(|events| {
        if let Some(events) = events {
            let _ = events.try_send(command);
        }
    });
}

unsafe extern "system" fn hotkey_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_HOTKEY {
        send(Command::Shortcut(
            wp.0 as i32,
            Chord {
                modifiers: (lp.0 as u32 & 0xffff) & (DEFAULT_MODIFIERS | MOD_WIN.0),
                key: (lp.0 as u32) >> 16,
            },
        ));
        return LRESULT(0);
    }
    // SAFETY: Pass the window message through with its original parameters.
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

#[derive(Clone, Copy)]
struct Capture {
    hwnd: HWND,
    token: u64,
    modifier_preview: bool,
    pressed: [bool; 256],
    win_keys: [bool; 2],
}

pub(crate) struct Recorder(HHOOK);

impl Recorder {
    pub fn new(hwnd: HWND, token: u64) -> Result<Self> {
        // SAFETY: The callback runs on the installing thread and only while recording.
        let hook =
            unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(record_key), Some(module()?), 0) }
                .context("Could not record a shortcut")?;
        CAPTURE.set(Some(Capture {
            hwnd,
            token,
            modifier_preview: false,
            pressed: [false; 256],
            win_keys: [false; 2],
        }));
        Ok(Self(hook))
    }

    pub fn reset_pressed(&self) {
        if let Some(mut capture) = CAPTURE.get() {
            capture.pressed = [false; 256];
            capture.win_keys = [false; 2];
            capture.modifier_preview = false;
            CAPTURE.set(Some(capture));
        }
    }

    pub fn is_foreground(&self) -> bool {
        // SAFETY: Only the identity of the foreground window is needed.
        CAPTURE
            .get()
            .is_some_and(|capture| unsafe { GetForegroundWindow() } == capture.hwnd)
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        CAPTURE.set(None);
        // SAFETY: The hook was installed by this recorder.
        let _ = unsafe { UnhookWindowsHookEx(self.0) };
    }
}

unsafe extern "system" fn record_key(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == 0
        && let Some(mut capture) = CAPTURE.get()
        // SAFETY: Compare foreground identity without accessing the window.
        && unsafe { GetForegroundWindow() } == capture.hwnd
    {
        // SAFETY: Windows supplies this structure for an HC_ACTION keyboard message.
        let event = unsafe { &*(lp.0 as *const KBDLLHOOKSTRUCT) };
        let key = event.vkCode;
        let released = matches!(wp.0 as u32, WM_KEYUP | WM_SYSKEYUP);
        let modifier = match key {
            0x10 | 0xa0..=0xa1 => MOD_SHIFT.0,
            0x11 | 0xa2..=0xa3 => MOD_CONTROL.0,
            0x12 | 0xa4..=0xa5 => MOD_ALT.0,
            0x5b..=0x5c => {
                capture.win_keys[(key - 0x5b) as usize] = !released;
                MOD_WIN.0
            }
            _ => 0,
        };
        let modifiers = modifier_state()
            | if capture.win_keys.contains(&true) {
                MOD_WIN.0
            } else {
                0
            };
        let mut swallowed = modifier == MOD_WIN.0;
        if modifier != 0 {
            if !released {
                capture.preview(Some(Chord {
                    modifiers: modifiers | modifier,
                    key: 0,
                }));
            }
        } else if let Some(pressed) = capture.pressed.get_mut(key as usize) {
            if released {
                swallowed = std::mem::take(pressed);
            } else if *pressed {
                swallowed = true;
            } else if key == 0x09 && modifiers & !MOD_SHIFT.0 == 0 {
                if capture.modifier_preview {
                    capture.preview(None);
                }
            } else if !(matches!(key, 0x0d | 0x1b | 0x20) && modifiers == 0) {
                *pressed = true;
                swallowed = true;
                capture.preview(Some(Chord { modifiers, key }));
            }
        }
        CAPTURE.set(Some(capture));
        if swallowed {
            return LRESULT(1);
        }
    }
    // SAFETY: Pass unhandled events to the other hooks with their original parameters.
    unsafe { CallNextHookEx(None, code, wp, lp) }
}

impl Capture {
    fn preview(&mut self, chord: Option<Chord>) {
        self.modifier_preview = chord.is_some_and(Chord::is_modifier_only);
        send(Command::ShortcutPreview(self.token, chord));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_defaults_and_custom_brightness_step_survive_reload() -> Result<()> {
        let mut settings = ShortcutSettings::default();
        settings.set(&Action::Increase, None)?;
        settings.brightness_step = 12;
        let restored: ShortcutSettings = serde_json::from_str(&serde_json::to_string(&settings)?)?;
        assert_eq!(restored.chord(&Action::Increase), None);
        assert_eq!(
            restored.chord(&Action::Decrease),
            settings.chord(&Action::Decrease)
        );
        assert_eq!(restored.step(), 12);
        Ok(())
    }

    #[test]
    fn duplicate_and_invalid_chords_leave_the_previous_binding_intact() -> Result<()> {
        let mut settings = ShortcutSettings::default();
        let action = Action::Profile("Desk".into());
        let custom = Chord {
            modifiers: MOD_CONTROL.0,
            key: u32::from(b'D'),
        };
        settings.set(&action, Some(custom))?;
        assert!(
            settings
                .set(&action, settings.chord(&Action::Picker))
                .is_err()
        );
        assert!(
            settings
                .set(
                    &action,
                    Some(Chord {
                        modifiers: 0,
                        ..custom
                    })
                )
                .is_err()
        );
        assert_eq!(settings.chord(&action), Some(custom));
        Ok(())
    }
}
