use std::cell::RefCell;
use std::os::windows::io::{FromRawHandle, OwnedHandle};

use anyhow::{Context, Result};
use async_channel::Sender;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, MenuItemKind, Submenu};
use tray_icon::{
    Icon, MouseButton, MouseButtonState, Rect, TrayIcon, TrayIconBuilder, TrayIconEvent,
};
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem, GetSystemMetricsForDpi,
    SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    MB_ICONERROR, MB_OK, MessageBoxW, SM_CXSMICON, SM_CYSMICON,
};
use windows::core::{PCWSTR, w};

use crate::displays;
use crate::profiles::{Profiles, layout_matches};
use crate::shortcuts::Chord;

pub(crate) enum Command {
    Popover(Rect),
    Home,
    Profile(String),
    DirectProfile(String),
    ProfilePicker(Chord),
    AdjustBrightness(i32),
    Shortcut(i32, Chord),
    ShortcutPreview(u64, Option<Chord>),
    Quit,
}

const PROFILE_PREFIX: &str = "profile:";
const APP_ICON_RESOURCE: u16 = 1;

thread_local! {
    static PROFILE_MENU: RefCell<Option<ProfileMenu>> = const { RefCell::new(None) };
}

pub(crate) fn acquire_instance() -> Result<Option<OwnedHandle>> {
    // SAFETY: The name is NUL terminated and the mutex uses default security.
    let instance = unsafe { CreateMutexW(None, false, w!("Local\\DisplayRig-0b309a31"))? };
    // SAFETY: Read the calling thread's last-error value before any other Win32 call.
    let already_running = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    // SAFETY: CreateMutexW returned an open handle whose ownership transfers here.
    let instance = unsafe { OwnedHandle::from_raw_handle(instance.0) };
    Ok((!already_running).then_some(instance))
}

pub(crate) fn run() {
    // SAFETY: This requests physical coordinates before creating any UI windows.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    crate::app::run();
}

pub(crate) fn show_error(message: &str) {
    let wide: Vec<_> = message.encode_utf16().chain([0]).collect();
    // SAFETY: The message buffer and title are NUL terminated and stay valid for the call.
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(wide.as_ptr()),
            w!("DisplayRig"),
            MB_OK | MB_ICONERROR,
        )
    };
}

pub(crate) fn create(send: Sender<Command>) -> Result<TrayIcon> {
    let menu = Menu::new();
    let home = MenuItem::new("Open", true, None);
    let profiles = Submenu::new("Profiles", true);
    let quit = MenuItem::new("Quit", true, None);
    menu.append_items(&[&home, &profiles, &quit])?;

    // SAFETY: These queries use the system DPI and the small-icon metric indices.
    let (width, height) = unsafe {
        let dpi = GetDpiForSystem();
        (
            GetSystemMetricsForDpi(SM_CXSMICON, dpi) as u32,
            GetSystemMetricsForDpi(SM_CYSMICON, dpi) as u32,
        )
    };
    let icon = Icon::from_resource(APP_ICON_RESOURCE, Some((width, height)))
        .context("Could not load the DisplayRig icon")?;
    let tray = TrayIconBuilder::new()
        .with_tooltip("DisplayRig")
        .with_icon(icon)
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()
        .context("Could not create the system tray icon")?;

    PROFILE_MENU.with_borrow_mut(|menu| {
        *menu = Some(ProfileMenu {
            submenu: profiles,
            names: None,
        });
    });

    let home_id = home.id().clone();
    let quit_id = quit.id().clone();
    let tray_id = tray.id().clone();
    let menu_send = send.clone();
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        let command = if event.id == home_id {
            Command::Home
        } else if event.id == quit_id {
            Command::Quit
        } else if let Some(name) = event.id.0.strip_prefix(PROFILE_PREFIX) {
            Command::Profile(name.to_owned())
        } else {
            return;
        };
        let _ = menu_send.try_send(command);
    }));
    TrayIconEvent::set_event_handler(Some(move |event| {
        if let TrayIconEvent::Click {
            id,
            button,
            button_state,
            rect,
            ..
        } = event
            && id == tray_id
        {
            match (button, button_state) {
                (MouseButton::Left, MouseButtonState::Up) => {
                    let _ = send.try_send(Command::Popover(rect));
                }
                (MouseButton::Right, MouseButtonState::Down) => {
                    // tray-icon calls this on the tray window's thread before showing the menu.
                    PROFILE_MENU.with_borrow_mut(|menu| {
                        if let Some(menu) = menu {
                            let _ = menu.refresh();
                        }
                    });
                }
                _ => {}
            }
        }
    }));

    Ok(tray)
}

struct ProfileMenu {
    submenu: Submenu,
    names: Option<Vec<String>>,
}

impl ProfileMenu {
    fn refresh(&mut self) -> Result<()> {
        let profiles = Profiles::load().ok();
        let names = profiles
            .as_ref()
            .map(|profiles| profiles.entries.keys().cloned().collect::<Vec<_>>());
        if names.is_none() || self.names != names {
            self.rebuild(names)?;
        }

        if let Some(profiles) = profiles.filter(|profiles| !profiles.entries.is_empty()) {
            let active = displays::current_layout().ok();
            for (item, saved) in self
                .submenu
                .items()
                .into_iter()
                .zip(profiles.entries.values())
            {
                if let MenuItemKind::Check(item) = item {
                    let checked = active
                        .as_ref()
                        .is_some_and(|active| layout_matches(saved, active));
                    // Windows toggles check items on selection. Always restore the layout's state.
                    if item.is_checked() != checked {
                        item.set_checked(checked);
                    }
                }
            }
        }
        Ok(())
    }

    fn rebuild(&mut self, names: Option<Vec<String>>) -> Result<()> {
        self.names = None;
        for index in (0..self.submenu.items().len()).rev() {
            self.submenu.remove_at(index);
        }
        match names.as_deref() {
            Some([]) => self
                .submenu
                .append(&MenuItem::new("No saved profiles", false, None))?,
            Some(names) => {
                for name in names {
                    self.submenu.append(&CheckMenuItem::with_id(
                        format!("{PROFILE_PREFIX}{name}"),
                        name.replace('&', "&&"),
                        true,
                        false,
                        None,
                    ))?;
                }
            }
            None => self
                .submenu
                .append(&MenuItem::new("Profiles unavailable", false, None))?,
        }
        self.names = names;
        Ok(())
    }
}
