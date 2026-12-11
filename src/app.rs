use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use crate::displays::{self, Display, Snapshot};
use crate::popover::{self, Popover};
use crate::profiles::{Layout, Profiles, layout_matches};
use crate::shortcuts::{Action as ShortcutAction, Hotkeys};
use crate::tray::{self, Command, show_error};
use crate::updates::Updates;
use anyhow::{Context as _, Result};
use gpui::{
    AnyWindowHandle, App, Bounds, Context, DispatchPhase, DisplayId, Div, ElementId, Entity,
    FocusHandle, FontWeight, GraphicalEnvironment, Image, ImageFormat, KeyBinding, MouseButton,
    MouseMoveEvent, MouseUpEvent, Pixels, QuitMode, Role, ScrollDelta, SharedString, Size,
    Stateful, TitlebarOptions, Window, WindowBounds, WindowControlArea, WindowHandle, WindowId,
    WindowKind, WindowOptions, WindowingRequest, actions, canvas, div, img, prelude::*, px, rgb,
    size,
};
use raw_window_handle::RawWindowHandle;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, IsWindowVisible, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SWP_SHOWWINDOW, SetForegroundWindow, SetWindowPos,
};

mod brightness;
mod dropdown;
mod editor_view;
mod navigation;
mod profile_confirmation;
mod profile_picker;
pub(crate) mod scrollbar;
mod shortcuts_view;
pub(crate) mod theme;
mod update_view;
use brightness::BrightnessUpdate;
use dropdown::OpenDropdown;
use editor_view::Editor;
use navigation::{COMPACT_PANE_WIDTH, Navigation, Page};
use profile_confirmation::{Confirmation, PopupStatus};
use scrollbar::Scrollbar;
use shortcuts_view::{ShortcutCapture, ShortcutTarget};
use theme::{
    BODY_FONT, ButtonStyle, Theme, ThemeChoice, WINDOW_BACKDROP, icon, page, section_title,
};

actions!(displayrig, [NextControl, PreviousControl]);
const CONFIRMATION: Duration = Duration::from_secs(15);
const PAGE_PADDING: f32 = 24.;
const BRIGHTNESS_SESSION: Duration = Duration::from_secs(2);

static APP_ICON: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Png,
        include_bytes!("../assets/displayrig.png").to_vec(),
    ))
});

pub(crate) fn run() {
    gpui_platform::application()
        .with_windowing(WindowingRequest::Headless)
        .with_quit_mode(QuitMode::Explicit)
        .run(|cx| {
            cx.bind_keys([
                KeyBinding::new("tab", NextControl, None),
                KeyBinding::new("shift-tab", PreviousControl, None),
            ]);
            let (send, commands) = async_channel::unbounded();
            let icon = match tray::create(send.clone()) {
                Ok(icon) => icon,
                Err(error) => {
                    show_error(&format!("Could not start DisplayRig.\n\n{error:#}"));
                    cx.quit();
                    return;
                }
            };
            let ui = Rc::new(RefCell::new(TrayUi {
                updates: Updates::start(cx),
                ..TrayUi::default()
            }));
            ui.borrow_mut().controls(cx).update(cx, |panel, _| {
                match Hotkeys::new(send.clone()) {
                    Ok(hotkeys) => panel.hotkeys = Some(hotkeys),
                    Err(error) => {
                        eprintln!("Could not start DisplayRig shortcuts: {error:#}");
                        panel.shortcut_service_error = Some(format!("{error:#}"));
                    }
                }
                panel.sync_shortcuts();
            });
            let on_close = Rc::clone(&ui);
            cx.on_window_closed(move |cx, closed| {
                let on_close = Rc::clone(&on_close);
                cx.defer(move |cx| {
                    let mut ui = on_close.borrow_mut();
                    if let Some(controls) = &ui.controls {
                        controls.update(cx, |panel, _| {
                            if panel
                                .brightness_drag
                                .as_ref()
                                .is_some_and(|(window, _)| *window == closed)
                            {
                                panel.brightness_drag = None;
                            }
                        });
                    }
                    if ui
                        .main_window
                        .is_some_and(|window| AnyWindowHandle::from(window).window_id() == closed)
                    {
                        ui.main_window = None;
                        if let Some(controls) = &ui.controls {
                            controls.update(cx, |panel, _| {
                                panel.editor = None;
                                panel.close_requested = false;
                                panel.navigation = Navigation::default();
                                panel.home_scroll = Scrollbar::default();
                                panel.settings_scroll = Scrollbar::default();
                                panel.shortcuts_scroll = Scrollbar::default();
                                panel.dropdown = None;
                                panel.shortcut_capture = None;
                            });
                        }
                    }
                    if ui
                        .popover
                        .is_some_and(|window| AnyWindowHandle::from(window).window_id() == closed)
                    {
                        ui.popover = None;
                    }
                    if ui
                        .picker
                        .is_some_and(|window| AnyWindowHandle::from(window).window_id() == closed)
                    {
                        ui.picker = None;
                    }
                    if ui
                        .confirmation
                        .is_some_and(|window| AnyWindowHandle::from(window).window_id() == closed)
                    {
                        ui.confirmation = None;
                        if let Some(controls) = &ui.controls {
                            controls.update(cx, |panel, cx| panel.cancel_popup(closed, cx));
                        }
                    }
                    if cx.windows().is_empty() {
                        if ui.quitting {
                            if let Some(panel) = &ui.controls {
                                panel.update(cx, Panel::quit_when_idle);
                            }
                        } else {
                            cx.request_windowing(WindowingRequest::Headless).detach();
                        }
                    }
                });
            })
            .detach();
            cx.spawn(async move |cx| {
                let _icon = icon;
                while let Ok(command) = commands.recv().await {
                    let command = match command {
                        Command::Shortcut(id, chord) => {
                            let Some(action) = cx.update(|cx| {
                                let ui = ui.borrow();
                                let panel = ui.controls.as_ref()?.read(cx);
                                if panel.is_recording_shortcut() || ui.quitting {
                                    return None;
                                }
                                panel.hotkeys.as_ref()?.pressed(id, chord)
                            }) else {
                                continue;
                            };
                            match action {
                                ShortcutAction::Decrease => Command::AdjustBrightness(-1),
                                ShortcutAction::Increase => Command::AdjustBrightness(1),
                                ShortcutAction::Picker => Command::ProfilePicker(chord),
                                ShortcutAction::Profile(name) => Command::DirectProfile(name),
                            }
                        }
                        command => command,
                    };
                    let result = async {
                        if matches!(
                            command,
                            Command::Home
                                | Command::Popover(_)
                                | Command::Profile(_)
                                | Command::ProfilePicker(_)
                        ) && cx.update(|cx| cx.graphical_environment().is_none())
                        {
                            cx.update(|cx| {
                                cx.request_windowing(WindowingRequest::Windowed(
                                    GraphicalEnvironment::detect(),
                                ))
                            })
                            .await?;
                        }
                        cx.update(|cx| ui.borrow_mut().handle(command, &send, cx))
                    }
                    .await;
                    if let Err(error) = result {
                        show_error(&format!("Could not complete the tray action.\n\n{error:#}"));
                        cx.update(|cx| {
                            if cx.windows().is_empty() && cx.graphical_environment().is_some() {
                                cx.request_windowing(WindowingRequest::Headless).detach();
                            }
                        });
                    }
                }
            })
            .detach();
        });
}

#[derive(Default)]
struct TrayUi {
    updates: Option<Entity<Updates>>,
    controls: Option<Entity<Panel>>,
    main_window: Option<WindowHandle<Panel>>,
    popover: Option<WindowHandle<Popover>>,
    picker: Option<WindowHandle<profile_picker::Picker>>,
    confirmation: Option<WindowHandle<Confirmation>>,
    quitting: bool,
}

impl TrayUi {
    fn handle(
        &mut self,
        command: Command,
        send: &async_channel::Sender<Command>,
        cx: &mut App,
    ) -> Result<()> {
        if self.quitting {
            return Ok(());
        }
        match command {
            Command::Quit => {
                self.quitting = true;
                self.close_popover(cx);
                self.close_picker(cx);
                self.close_confirmation(cx);
                self.controls(cx).update(cx, |panel, _| {
                    panel.shortcut_capture = None;
                    panel.queued_profile = None;
                    panel.queued_brightness.clear();
                });
                if let Some(window) = self.main_window {
                    window.update(cx, |panel, window, cx| {
                        if panel.request_close(cx) {
                            window.remove_window();
                        }
                    })?;
                } else {
                    self.controls(cx).update(cx, Panel::quit_when_idle);
                }
            }
            Command::Popover(anchor) => {
                if self.popover.is_some() {
                    self.close_popover(cx);
                } else {
                    let controls = self.controls(cx);
                    if cx.windows().is_empty() {
                        controls.update(cx, Panel::request_refresh);
                    }
                    self.popover = Some(popover::open(anchor, controls, send.clone(), cx)?);
                }
            }
            Command::Home => {
                self.open_main(Page::Home, cx)?;
                self.close_popover(cx);
            }
            Command::Profile(name) => {
                let controls = self.controls(cx);
                let panel = controls.read(cx);
                if panel.switching || panel.popup_in_progress() {
                    self.close_picker(cx);
                    return Ok(());
                }
                let layout = Profiles::load()?
                    .entries
                    .remove(&name)
                    .with_context(|| format!("The profile {name:?} could not be found."))?;
                self.close_confirmation(cx);
                let confirmation = profile_confirmation::open(name, controls.clone(), cx)?;
                let id = AnyWindowHandle::from(confirmation).window_id();
                self.confirmation = Some(confirmation);
                self.close_popover(cx);
                self.close_picker(cx);
                controls.update(cx, |panel, cx| {
                    panel.apply_profile(layout, ApplyMode::Confirm(Some(id)), cx);
                });
            }
            Command::DirectProfile(name) => {
                let layout = Profiles::load()?
                    .entries
                    .remove(&name)
                    .with_context(|| format!("The profile {name:?} could not be found."))?;
                self.close_picker(cx);
                let headless = self.main_window.is_none();
                self.controls(cx).update(cx, |panel, cx| {
                    panel.apply_profile(
                        layout,
                        ApplyMode::Immediate {
                            show_errors: headless,
                        },
                        cx,
                    );
                });
            }
            Command::ProfilePicker(chord) => {
                let controls = self.controls(cx);
                let panel = controls.read(cx);
                if panel.switching || panel.popup_in_progress() {
                    return Ok(());
                }
                if let Some(window) = self.picker {
                    window.update(cx, |picker, _, cx| picker.advance(cx))?;
                } else {
                    let profiles = Profiles::load()?.entries;
                    let active = displays::current_layout().ok();
                    let selected = active
                        .and_then(|active| {
                            profiles
                                .values()
                                .position(|saved| layout_matches(saved, &active))
                        })
                        .map_or(0, |index| (index + 1) % profiles.len());
                    let theme = panel.theme_choice;
                    self.close_popover(cx);
                    self.picker = Some(profile_picker::open(
                        profiles.into_keys().collect(),
                        selected,
                        chord,
                        theme,
                        send.clone(),
                        cx,
                    )?);
                }
            }
            Command::AdjustBrightness(direction) => {
                let headless = self.main_window.is_none() && self.popover.is_none();
                self.controls(cx).update(cx, |panel, cx| {
                    panel.shortcut_brightness(direction, headless, cx)
                });
            }
            Command::ShortcutPreview(token, chord) => {
                self.controls(cx)
                    .update(cx, |panel, cx| panel.preview_shortcut(token, chord, cx));
            }
            Command::Shortcut(..) => unreachable!("Shortcut commands are resolved before dispatch"),
        }
        Ok(())
    }

    fn controls(&mut self, cx: &mut App) -> Entity<Panel> {
        let controls = self.controls.get_or_insert_with(|| {
            cx.new(|cx| {
                if let Some(updates) = &self.updates {
                    cx.observe(updates, |panel: &mut Panel, _, cx| {
                        if panel.page == Page::Settings {
                            cx.notify();
                        }
                    })
                    .detach();
                }
                let entity = cx.weak_entity();
                cx.observe_displays(move |_, cx| {
                    let _ = entity.update(cx, |panel: &mut Panel, cx| panel.request_refresh(cx));
                })
                .detach();
                Panel {
                    updates: self.updates.clone(),
                    theme_choice: ThemeChoice::load(),
                    profiles: Profiles::load().ok(),
                    ..Panel::default()
                }
            })
        });
        controls.clone()
    }

    fn open_main(&mut self, page: Page, cx: &mut App) -> Result<()> {
        if let Some(window) = self.main_window {
            return window.update(cx, |panel, window, cx| {
                panel.navigate(page, cx);
                show_hidden_window(native_window(window)?)?;
                window.activate_window();
                Ok(())
            })?;
        }
        let controls = self.controls(cx);
        controls.update(cx, Panel::request_refresh);
        controls.update(cx, |panel, cx| panel.navigate(page, cx));
        self.main_window = Some(open_panel(controls, cx)?);
        Ok(())
    }

    fn close_popover(&mut self, cx: &mut App) {
        if let Some(window) = self.popover.take() {
            let _ = window.update(cx, |_, window, _| window.remove_window());
        }
    }

    fn close_picker(&mut self, cx: &mut App) {
        if let Some(window) = self.picker.take() {
            let _ = window.update(cx, |_, window, _| window.remove_window());
        }
    }

    fn close_confirmation(&mut self, cx: &mut App) {
        if let Some(window) = self.confirmation.take() {
            let id = AnyWindowHandle::from(window).window_id();
            self.controls(cx)
                .update(cx, |panel, cx| panel.cancel_popup(id, cx));
            let _ = window.update(cx, |_, window, _| window.remove_window());
        }
    }
}

fn open_panel(panel: Entity<Panel>, cx: &mut App) -> Result<WindowHandle<Panel>> {
    let bounds = Bounds::centered(None, size(px(700. + COMPACT_PANE_WIDTH), px(670.)), cx);
    let window = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("DisplayRig".into()),
                appears_transparent: true,
                ..Default::default()
            }),
            window_background: WINDOW_BACKDROP,
            window_min_size: Some(size(px(480. + COMPACT_PANE_WIDTH), px(460.))),
            ..Default::default()
        },
        |window, cx| {
            let on_close = panel.downgrade();
            window.on_window_should_close(cx, move |_, cx| {
                on_close.update(cx, Panel::request_close).unwrap_or(true)
            });
            panel.update(cx, |panel, cx| {
                panel.navigation.initialize_focus(cx);
                cx.observe_window_appearance(window, |_, _, cx| cx.notify())
                    .detach();
                cx.observe_window_activation(window, |panel, window, cx| {
                    if !window.is_window_active() {
                        panel.dismiss_dropdown(window, cx);
                        panel.pause_shortcut_capture(cx);
                    }
                })
                .detach();
            });
            panel
        },
    )?;
    window.update(cx, |_, window, _| -> Result<()> {
        show_hidden_window(native_window(window)?)?;
        window.activate_window();
        Ok(())
    })??;
    Ok(window)
}

fn native_window(window: &Window) -> Result<HWND> {
    let handle = raw_window_handle::HasWindowHandle::window_handle(window)
        .map_err(|error| anyhow::anyhow!("Could not get the DisplayRig window: {error}"))?;
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        anyhow::bail!("DisplayRig requires a Windows window.");
    };
    Ok(HWND(handle.hwnd.get() as _))
}

fn show_hidden_window(hwnd: HWND) -> Result<()> {
    // SAFETY: The HWND belongs to a live window on this UI thread. Its placement is already set.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_SHOWWINDOW | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            )
            .context("Could not show the DisplayRig window")?;
        }
    }
    Ok(())
}

fn profile_popup_options(size: Size<Pixels>, cx: &App) -> WindowOptions {
    // SAFETY: These are queries for the foreground window and its nearest monitor.
    let monitor = unsafe { MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTONEAREST) };
    let display_id = (!monitor.0.is_null()).then(|| DisplayId::new(monitor.0 as u64));
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            display_id, size, cx,
        ))),
        display_id,
        kind: WindowKind::PopUp,
        titlebar: None,
        window_background: WINDOW_BACKDROP,
        is_resizable: false,
        is_minimizable: false,
        is_movable: false,
        ..Default::default()
    }
}

fn activate_profile_popup(window: &Window) -> Result<()> {
    let hwnd = native_window(window)?;
    show_hidden_window(hwnd)?;
    // GPUI activation synthesizes an Alt press and release on Windows. Preserve the
    // user's held modifiers, which control when the switcher applies a profile.
    // SAFETY: This is a live, top-level window on the UI thread.
    let _ = unsafe { SetForegroundWindow(hwnd) };
    Ok(())
}

#[derive(Default)]
pub(crate) struct Panel {
    updates: Option<Entity<Updates>>,
    pub(crate) theme_choice: ThemeChoice,
    page: Page,
    navigation: Navigation,
    home_scroll: Scrollbar,
    settings_scroll: Scrollbar,
    shortcuts_scroll: Scrollbar,
    hotkeys: Option<Hotkeys>,
    shortcut_capture: Option<ShortcutCapture>,
    shortcut_capture_token: u64,
    shortcut_service_error: Option<String>,
    shortcut_edit_error: Option<(ShortcutTarget, String)>,
    shortcut_registration_errors: BTreeMap<ShortcutAction, String>,
    dropdown: Option<OpenDropdown>,
    startup_enabled: Option<bool>,
    startup_error: Option<String>,
    displays: Vec<Display>,
    profiles: Option<Profiles>,
    active: Option<Layout>,
    editor: Option<Editor>,
    pending: Option<PendingPreview>,
    profile_popup: Option<(WindowId, PopupStatus)>,
    switching: bool,
    close_requested: bool,
    brightness_drag: Option<(WindowId, String)>,
    brightness_updates: BTreeMap<String, BrightnessUpdate>,
    refresh_pending: bool,
    queued_profile: Option<(Layout, ApplyMode)>,
    queued_brightness: Vec<i32>,
    last_brightness_shortcut: Option<Instant>,
    quit_requested: bool,
    status: String,
    busy: bool,
    error: bool,
}

struct PendingPreview {
    preview: displays::Preview,
    deadline: Instant,
    focus: FocusHandle,
    focus_on_render: bool,
    popup: Option<WindowId>,
}

#[derive(Clone, Copy)]
enum ApplyMode {
    Confirm(Option<WindowId>),
    Immediate { show_errors: bool },
}

impl ApplyMode {
    fn popup(self) -> Option<WindowId> {
        match self {
            Self::Confirm(popup) => popup,
            Self::Immediate { .. } => None,
        }
    }
}

impl PendingPreview {
    fn seconds_remaining(&self) -> u32 {
        self.deadline
            .saturating_duration_since(Instant::now())
            .as_secs_f32()
            .ceil() as u32
    }
}

fn slider_level(area: Bounds<Pixels>, x: Pixels) -> u32 {
    let ratio = (x - area.origin.x) / area.size.width.max(px(1.));
    (ratio.clamp(0., 1.) * 100.).round() as u32
}

impl Panel {
    pub(crate) fn active_displays(&self) -> impl Iterator<Item = &Display> {
        self.displays.iter().filter(|display| display.active)
    }

    pub(crate) fn popover_message(&self) -> Option<&str> {
        if self.error {
            Some(&self.status)
        } else if self.active_displays().next().is_none() {
            Some(if self.busy {
                &self.status
            } else {
                "No active displays"
            })
        } else {
            None
        }
    }

    fn request_close(&mut self, cx: &mut Context<Self>) -> bool {
        self.shortcut_capture = None;
        if self.switching && !self.popup_in_progress() {
            self.close_requested = true;
            self.finish_preview(false, cx);
            false
        } else {
            true
        }
    }

    fn quit_when_idle(&mut self, cx: &mut Context<Self>) {
        self.quit_requested = true;
        if self.switching {
            self.finish_preview(false, cx);
        } else {
            cx.quit();
        }
    }

    fn request_refresh(&mut self, cx: &mut Context<Self>) {
        if self.switching {
            return;
        }
        self.active = None;
        if self.busy || self.brightness_in_flight() {
            self.refresh_pending = true;
            cx.notify();
        } else {
            self.refresh(cx);
        }
    }

    fn work<T: Send + 'static>(
        &mut self,
        message: &str,
        job: impl FnOnce() -> Result<T> + Send + 'static,
        complete: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.busy {
            return;
        }
        self.busy = true;
        if self.page == Page::Home {
            self.dropdown = None;
        }
        self.error = false;
        self.status = message.into();
        cx.notify();
        let worker = cx.background_executor().spawn(async move { job() });
        cx.spawn(async move |panel, cx| {
            let result = worker.await;
            let _ = panel.update(cx, |panel, cx| {
                panel.busy = false;
                match result {
                    Ok(value) => {
                        panel.status.clear();
                        complete(panel, value, cx);
                    }
                    Err(error) => panel.report_error(error),
                }
                cx.notify();
                panel.start_pending_work(cx);
            });
        })
        .detach();
    }

    fn start_pending_work(&mut self, cx: &mut Context<Self>) {
        if self.quit_requested && !self.switching {
            cx.quit();
            return;
        }
        if self.busy || self.switching || self.brightness_in_flight() {
            return;
        }
        if let Some((layout, mode)) = self.queued_profile.take() {
            self.apply_profile(layout, mode, cx);
        } else if std::mem::take(&mut self.refresh_pending) {
            self.refresh(cx);
        } else {
            for delta in std::mem::take(&mut self.queued_brightness) {
                self.step_all_brightness(delta, cx);
            }
        }
    }

    fn report_error(&mut self, error: anyhow::Error) {
        self.error = true;
        self.status = format!("{error:#}");
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.work(
            "Reading displays…",
            || Ok((displays::scan(), Profiles::load())),
            |panel, (snapshot, profiles), _| {
                match profiles {
                    Ok(profiles) => {
                        panel.profiles = Some(profiles);
                        panel.sync_shortcuts();
                    }
                    Err(error) => {
                        panel.profiles = None;
                        panel.report_error(error);
                    }
                }
                panel.update_displays(snapshot);
            },
            cx,
        );
    }

    fn update_displays(&mut self, snapshot: Result<Snapshot>) {
        self.brightness_updates.clear();
        match snapshot {
            Ok(Snapshot {
                mut displays,
                active,
            }) => {
                displays.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
                self.displays = displays;
                self.active = active;
            }
            Err(error) => {
                self.displays.clear();
                self.active = None;
                self.report_error(error);
            }
        }
    }

    fn apply(&mut self, layout: Layout, cx: &mut Context<Self>) {
        self.apply_profile(layout, ApplyMode::Confirm(None), cx);
    }

    fn apply_profile(&mut self, layout: Layout, mode: ApplyMode, cx: &mut Context<Self>) {
        let popup = mode.popup();
        if self.switching
            || (self.popup_in_progress() && self.popup_id() != popup)
            || popup.is_some_and(|id| self.popup_id() != Some(id))
        {
            return;
        }
        if self.busy || self.brightness_in_flight() {
            self.queued_profile = Some((layout, mode));
            return;
        }
        self.switching = true;
        self.work(
            "Applying profile…",
            move || {
                let result = (|| {
                    let preview = displays::preview(&layout)?;
                    match (mode, preview) {
                        (ApplyMode::Immediate { .. }, Some(preview)) => {
                            preview.commit()?;
                            Ok((None, Some(displays::scan())))
                        }
                        (_, preview) => Ok((preview, None)),
                    }
                })();
                Ok(result)
            },
            move |panel, result, cx| match result {
                Ok((Some(preview), _)) => panel.start_confirmation(preview, popup, cx),
                Ok((None, Some(snapshot))) => {
                    panel.switching = false;
                    panel.update_displays(snapshot);
                    if !panel.error {
                        panel.status = "Profile applied.".into();
                    }
                }
                Ok((None, None)) => {
                    panel.switching = false;
                    panel.status = "This profile is already active.".into();
                    panel.finish_popup(popup, None);
                }
                Err(error) => {
                    panel.report_error(error);
                    panel.finish_popup(popup, Some(panel.status.clone()));
                    if matches!(mode, ApplyMode::Immediate { show_errors: true })
                        && !panel.quit_requested
                    {
                        let message = panel.status.clone();
                        cx.spawn(async move |_, _| show_error(&message)).detach();
                    }
                    panel.refresh_after_switch(cx);
                }
            },
            cx,
        );
    }

    fn start_confirmation(
        &mut self,
        preview: displays::Preview,
        popup: Option<WindowId>,
        cx: &mut Context<Self>,
    ) {
        self.active = Some(preview.layout.clone());
        self.pending = Some(PendingPreview {
            preview,
            deadline: Instant::now() + CONFIRMATION,
            focus: cx.focus_handle(),
            focus_on_render: true,
            popup,
        });
        if self.close_requested
            || self.quit_requested
            || popup.is_some_and(|id| self.popup_id() != Some(id))
        {
            self.finish_preview(false, cx);
            return;
        }
        cx.spawn(async move |panel, cx| {
            loop {
                let Ok(Some((remaining, deadline))) = panel.update(cx, |panel, _| {
                    panel.pending.as_ref().map(|pending| {
                        (
                            pending.deadline.saturating_duration_since(Instant::now()),
                            pending.deadline,
                        )
                    })
                }) else {
                    return;
                };
                cx.background_executor()
                    .timer(remaining.min(Duration::from_secs(1)))
                    .await;
                let Ok(active) = panel.update(cx, |panel, cx| {
                    if !panel
                        .pending
                        .as_ref()
                        .is_some_and(|pending| pending.deadline == deadline)
                    {
                        return false;
                    }
                    if Instant::now() >= deadline {
                        panel.finish_preview(false, cx);
                        return false;
                    }
                    cx.notify();
                    true
                }) else {
                    return;
                };
                if !active {
                    return;
                }
            }
        })
        .detach();
    }

    fn finish_preview(&mut self, keep: bool, cx: &mut Context<Self>) {
        let Some(PendingPreview {
            preview,
            deadline,
            popup,
            ..
        }) = self.pending.take()
        else {
            return;
        };
        let keep = keep && Instant::now() < deadline;
        let progress = if keep {
            "Keeping changes…"
        } else {
            "Restoring previous layout…"
        };
        if let Some((id, status)) = &mut self.profile_popup
            && Some(*id) == popup
        {
            *status = PopupStatus::Working(progress);
        }
        self.work(
            progress,
            move || {
                let result = if keep {
                    preview.commit()
                } else {
                    preview.restore().map_err(|error| {
                        error.context("Could not restore the previous display settings")
                    })
                };
                Ok((result, displays::scan()))
            },
            move |panel, (result, snapshot), _| {
                panel.switching = false;
                panel.update_displays(snapshot);
                if let Err(error) = result {
                    panel.report_error(error);
                    panel.finish_popup(popup, Some(panel.status.clone()));
                } else {
                    panel.finish_popup(popup, None);
                    if !panel.error {
                        panel.status = if keep {
                            "Changes kept."
                        } else {
                            "Previous layout restored."
                        }
                        .into();
                    }
                }
            },
            cx,
        );
    }

    fn popup_id(&self) -> Option<WindowId> {
        self.profile_popup.as_ref().map(|(id, _)| *id)
    }

    fn popup_in_progress(&self) -> bool {
        matches!(self.profile_popup, Some((_, PopupStatus::Working(_))))
    }

    fn finish_popup(&mut self, popup: Option<WindowId>, error: Option<String>) {
        if let Some(id) = popup
            && self.popup_id() == Some(id)
        {
            self.profile_popup = error.map(|error| (id, PopupStatus::Failed(error)));
        }
    }

    fn cancel_popup(&mut self, id: WindowId, cx: &mut Context<Self>) {
        if self.popup_id() != Some(id) {
            return;
        }
        self.profile_popup = None;
        if self
            .queued_profile
            .as_ref()
            .is_some_and(|(_, mode)| mode.popup() == Some(id))
        {
            self.queued_profile = None;
        }
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.popup == Some(id))
        {
            self.finish_preview(false, cx);
        }
        cx.notify();
    }

    fn main_preview(&self) -> Option<&PendingPreview> {
        self.pending
            .as_ref()
            .filter(|pending| pending.popup.is_none())
    }

    fn refresh_after_switch(&mut self, cx: &mut Context<Self>) {
        let message = std::mem::take(&mut self.status);
        self.work(
            "Reading displays…",
            || Ok(displays::scan()),
            move |panel, snapshot, _| {
                panel.switching = false;
                panel.update_displays(snapshot);
                if panel.error {
                    panel.status = format!("{message} {}", panel.status);
                } else {
                    panel.error = true;
                    panel.status = message;
                }
            },
            cx,
        );
    }

    pub(crate) fn brightness_control(
        &self,
        display: &Display,
        level: u32,
        theme: Theme,
        cx: &Context<Self>,
    ) -> Div {
        let (slider, shown) = self.brightness_slider(display, level, theme, cx);
        div()
            .flex()
            .flex_1()
            .items_center()
            .gap_3()
            .child(slider)
            .child(
                theme
                    .muted()
                    .w(px(36.))
                    .text_right()
                    .child(format!("{shown}%")),
            )
    }

    fn brightness_slider(
        &self,
        display: &Display,
        level: u32,
        theme: Theme,
        cx: &Context<Self>,
    ) -> (Stateful<Div>, u32) {
        let bounds = Rc::new(Cell::new(Bounds::<Pixels>::default()));
        let track_bounds = Rc::clone(&bounds);
        let id = SharedString::from(display.id.clone());
        let down_slider = display.id.clone();
        let wheel_slider = display.id.clone();
        let move_slider = display.id.clone();
        let up_slider = display.id.clone();
        let key_slider = display.id.clone();
        let shown = self.brightness_level(&display.id).unwrap_or(level);
        let enabled = !self.busy && !self.switching;
        let move_slider = cx.listener(
            move |panel, (event, area): &(MouseMoveEvent, Bounds<Pixels>), window, cx| {
                if panel.is_dragging_brightness(window, &move_slider) {
                    if event.pressed_button == Some(MouseButton::Left) {
                        panel.brightness(&move_slider, slider_level(*area, event.position.x), cx);
                    } else {
                        panel.brightness_drag = None;
                    }
                }
            },
        );
        let up_slider = cx.listener(
            move |panel, (event, area): &(MouseUpEvent, Bounds<Pixels>), window, cx| {
                if event.button == MouseButton::Left
                    && panel.is_dragging_brightness(window, &up_slider)
                {
                    panel.brightness_drag = None;
                    panel.brightness(&up_slider, slider_level(*area, event.position.x), cx);
                }
            },
        );
        let track = div()
            .id((ElementId::from(id), "slider"))
            .role(Role::Slider)
            .aria_label(format!("{} brightness", display.name))
            .aria_min_numeric_value(0.)
            .aria_max_numeric_value(100.)
            .aria_numeric_value(f64::from(shown))
            .aria_numeric_value_step(5.)
            .group("slider")
            .relative()
            .flex_1()
            .h(px(26.))
            .flex()
            .items_center()
            .rounded(px(4.))
            .border_1()
            .border_color(gpui::transparent_black())
            .when(!enabled, |el| el.opacity(0.45))
            .child(
                canvas(
                    move |area, _, _| track_bounds.set(area),
                    move |area, (), window, _| {
                        // Win32 captures the pointer on mouse-down. Listen on the whole window
                        // so release and motion still work beyond the track's bounds.
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                            if phase == DispatchPhase::Capture {
                                move_slider(&(event.clone(), area), window, cx);
                            }
                        });
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                            if phase == DispatchPhase::Capture {
                                up_slider(&(event.clone(), area), window, cx);
                            }
                        });
                    },
                )
                .absolute()
                .size_full(),
            )
            .child(
                theme.slider_track(
                    shown,
                    self.brightness_drag
                        .as_ref()
                        .is_some_and(|(_, id)| id == &display.id),
                ),
            )
            .when(enabled, |el| {
                el.tab_index(0)
                    .focus_visible(move |el| el.border_color(theme.text))
                    .on_key_down(
                        cx.listener(move |panel, event: &gpui::KeyDownEvent, _, cx| {
                            match event.keystroke.key.as_str() {
                                "left" | "down" => panel.step_brightness(&key_slider, -5, cx),
                                "right" | "up" => panel.step_brightness(&key_slider, 5, cx),
                                "home" => panel.brightness(&key_slider, 0, cx),
                                "end" => panel.brightness(&key_slider, 100, cx),
                                _ => return,
                            }
                            cx.stop_propagation();
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |panel, event: &gpui::MouseDownEvent, window, cx| {
                            panel.brightness_drag =
                                Some((window.window_handle().window_id(), down_slider.clone()));
                            panel.brightness(
                                &down_slider,
                                slider_level(bounds.get(), event.position.x),
                                cx,
                            );
                        }),
                    )
                    .on_scroll(cx.listener(move |panel, event: &gpui::ScrollEvent, _, cx| {
                        let steps = match event.delta {
                            ScrollDelta::Lines(delta) if delta.y != 0. => {
                                delta.y.signum() as i32 * 5
                            }
                            ScrollDelta::Pixels(delta) if delta.y != px(0.) => {
                                let pixels = delta.y.as_f32();
                                pixels.signum() as i32 * (pixels.abs() / 8.).round().max(1.) as i32
                            }
                            _ => return,
                        };
                        cx.stop_propagation();
                        panel.step_brightness(&wheel_slider, steps, cx);
                    }))
            });
        (track, shown)
    }

    fn is_dragging_brightness(&self, window: &Window, id: &str) -> bool {
        self.brightness_drag
            .as_ref()
            .is_some_and(|(drag_window, display)| {
                *drag_window == window.window_handle().window_id() && display == id
            })
    }

    fn display_row(&self, display: &Display, theme: Theme, wide: bool, cx: &Context<Self>) -> Div {
        let row = theme.control_row(
            icon("\u{e7f4}", 20.),
            display.name.clone(),
            display
                .brightness
                .is_none()
                .then(|| "Brightness unavailable".into()),
        );
        let Some(level) = display.brightness else {
            return theme.control_card(row);
        };
        let control = self.brightness_control(display, level, theme, cx);
        if wide {
            theme.control_card(row.child(div().flex().w(px(300.)).flex_shrink_0().child(control)))
        } else {
            theme
                .control_card(row.min_h(px(38.)))
                .gap_0()
                .child(div().flex().pl(px(56.)).pr_4().pb_2().child(control))
        }
    }

    fn home(&self, theme: Theme, content_width: f32, cx: &Context<Self>) -> Div {
        let enabled = !self.busy && !self.switching;
        let wide = content_width >= 610.;
        let custom = self
            .active
            .as_ref()
            .zip(self.profiles.as_ref())
            .is_some_and(|(current, profiles)| {
                !profiles
                    .entries
                    .values()
                    .any(|saved| layout_matches(saved, current))
            });
        page("Display settings")
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(section_title("Brightness"))
                    .child(
                        theme
                            .styled_button(
                                "refresh",
                                ButtonStyle::Subtle,
                                enabled,
                                cx.listener(|panel, _, _, cx| panel.request_refresh(cx)),
                            )
                            .child(icon("\u{e72c}", 14.))
                            .child("Refresh"),
                    ),
            )
            .when(
                !self.busy && !self.displays.iter().any(|display| display.active),
                |el| {
                    el.child(theme.control_card(theme.control_row(
                        icon("\u{e7f4}", 20.),
                        "No active displays found",
                        None,
                    )))
                },
            )
            .children(
                self.displays
                    .iter()
                    .filter(|display| display.active)
                    .map(|display| self.display_row(display, theme, wide, cx)),
            )
            .child(
                div()
                    .mt_6()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(div().child(section_title("Profiles")).when(custom, |el| {
                        el.child(theme.muted().child("Custom layout in use"))
                    }))
                    .child(
                        theme
                            .styled_button(
                                "new-profile",
                                ButtonStyle::Accent,
                                enabled && self.active.is_some() && self.profiles.is_some(),
                                cx.listener(|panel, _, _, cx| panel.open_editor(None, cx)),
                            )
                            .child(icon("\u{e710}", 14.))
                            .child("New profile"),
                    ),
            )
            .when(
                self.profiles
                    .as_ref()
                    .is_some_and(|profiles| profiles.entries.is_empty()),
                |el| {
                    el.child(theme.control_card(theme.control_row(
                        icon("\u{e8a5}", 20.),
                        "No saved profiles",
                        Some("Create a profile to save a display layout.".into()),
                    )))
                },
            )
            .children(
                self.profiles
                    .iter()
                    .flat_map(|profiles| {
                        profiles.entries.iter().map(|(name, saved)| {
                            (name, saved, profiles.shortcuts.profiles.get(name))
                        })
                    })
                    .map(|(name, saved, chord)| {
                        let active = self
                            .active
                            .as_ref()
                            .is_some_and(|current| layout_matches(saved, current));
                        let id = ElementId::from(SharedString::from(name.clone()));
                        let edit_name = name.clone();
                        let apply_layout = saved.clone();
                        let subtitle = match (active, chord) {
                            (true, Some(chord)) => Some(format!("In use · {chord}").into()),
                            (true, None) => Some("In use".into()),
                            (false, Some(chord)) => Some(chord.to_string().into()),
                            (false, None) => None,
                        };
                        theme.control_card(
                            theme
                                .control_row(icon("\u{e8a5}", 20.), name.clone(), subtitle)
                                .child(
                                    div()
                                        .flex()
                                        .gap_2()
                                        .child(theme.button(
                                            (id.clone(), "edit"),
                                            "Edit",
                                            enabled,
                                            cx.listener(move |panel, _, _, cx| {
                                                panel.open_editor(Some(edit_name.clone()), cx)
                                            }),
                                        ))
                                        .child(theme.button(
                                            (id, "apply"),
                                            "Apply",
                                            enabled && !saved.is_empty() && !active,
                                            cx.listener(move |panel, _, _, cx| {
                                                panel.apply(apply_layout.clone(), cx)
                                            }),
                                        )),
                                ),
                        )
                    }),
            )
    }
}

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.close_requested && !self.switching {
            window.remove_window();
        }
        if let Some(pending) = self.pending.as_mut()
            && pending.popup.is_none()
            && std::mem::take(&mut pending.focus_on_render)
        {
            pending.focus.focus(window, cx);
        }
        let theme = Theme::for_window(window, self.theme_choice);
        let navigation = self.navigation.layout(window);
        div()
            .id("panel")
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.backdrop)
            .font_family(BODY_FONT)
            .text_size(px(14.))
            .line_height(px(20.))
            .text_color(theme.text)
            .on_action(cx.listener(|panel, _: &NextControl, window, cx| {
                if panel.move_shortcut_focus(false, window, cx) {
                    return;
                }
                panel.dismiss_dropdown(window, cx);
                if !panel.navigation.move_overlay_focus(false, window, cx) {
                    window.focus_next(cx);
                }
            }))
            .on_action(cx.listener(|panel, _: &PreviousControl, window, cx| {
                if panel.move_shortcut_focus(true, window, cx) {
                    return;
                }
                panel.dismiss_dropdown(window, cx);
                if !panel.navigation.move_overlay_focus(true, window, cx) {
                    window.focus_prev(cx);
                }
            }))
            .on_key_down(
                cx.listener(|panel, event: &gpui::KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        if panel.cancel_shortcut_capture(window, cx)
                            || panel.dismiss_dropdown(window, cx)
                            || panel.dismiss_navigation(window, cx)
                        {
                            cx.stop_propagation();
                            cx.notify();
                        } else if panel.main_preview().is_some() {
                            panel.finish_preview(false, cx);
                            cx.stop_propagation();
                        }
                    }
                }),
            )
            .child(titlebar(theme, window, self.navigation_toggle(theme, cx)))
            .child(self.navigation_view(navigation, theme, window, cx))
            .when_some(self.main_preview(), |el, pending| {
                let seconds = pending.seconds_remaining();
                el.child(
                    div()
                        .id("profile-confirmation")
                        .track_focus(&pending.focus)
                        .role(Role::Group)
                        .aria_label("Keep display changes")
                        .on_key_down(cx.listener(
                            |panel, event: &gpui::KeyDownEvent, window, cx| {
                                if event.keystroke.key == "enter"
                                    && !event.is_held
                                    && panel
                                        .main_preview()
                                        .is_some_and(|pending| pending.focus.is_focused(window))
                                {
                                    panel.finish_preview(true, cx);
                                    cx.stop_propagation();
                                }
                            },
                        ))
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .px_5()
                        .py_3()
                        .bg(theme.info)
                        .border_t_1()
                        .border_color(theme.stroke)
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("Keep changes? Reverting in {seconds}s")),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(theme.button(
                                    "revert",
                                    "Revert",
                                    true,
                                    cx.listener(|panel, _, _, cx| panel.finish_preview(false, cx)),
                                ))
                                .child(
                                    theme
                                        .styled_button(
                                            "keep",
                                            ButtonStyle::Accent,
                                            true,
                                            cx.listener(|panel, _, _, cx| {
                                                panel.finish_preview(true, cx)
                                            }),
                                        )
                                        .child("Keep changes"),
                                ),
                        ),
                )
            })
            .when(!self.status.is_empty(), |el| {
                el.child(
                    div()
                        .px_5()
                        .py_3()
                        .border_t_1()
                        .border_color(theme.stroke)
                        .text_size(px(12.))
                        .text_color(if self.error {
                            theme.error
                        } else {
                            theme.secondary
                        })
                        .child(self.status.clone()),
                )
            })
            .when_some(self.shortcut_dialog(theme, cx), |el, dialog| {
                el.child(dialog)
            })
    }
}

fn titlebar(theme: Theme, window: &Window, navigation_toggle: impl IntoElement) -> Div {
    let maximize = if window.is_maximized() {
        "\u{e923}"
    } else {
        "\u{e922}"
    };
    let caption_button = |id, area, glyph| {
        div()
            .id(id)
            .window_control_area(area)
            .flex()
            .items_center()
            .justify_center()
            .w(px(48.))
            .h_full()
            .hover(move |el| {
                if area == WindowControlArea::Close {
                    el.bg(rgb(0xe81123)).text_color(rgb(0xffffff))
                } else {
                    el.bg(theme.hover)
                }
            })
            .active(move |el| {
                if area == WindowControlArea::Close {
                    el.bg(rgb(0xa1261a)).text_color(rgb(0xffffff))
                } else {
                    el.bg(theme.pressed)
                }
            })
            .child(icon(glyph, 10.))
    };
    div()
        .flex()
        .flex_shrink_0()
        .w_full()
        .h(px(48.))
        .when(!window.is_window_active(), |el| {
            el.text_color(theme.secondary)
        })
        .child(
            div()
                .w(px(COMPACT_PANE_WIDTH))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .child(navigation_toggle),
        )
        .child(
            div()
                .id("titlebar-drag")
                .window_control_area(WindowControlArea::Drag)
                .flex()
                .flex_1()
                .items_center()
                .pl_4()
                .gap_3()
                .text_size(px(12.))
                .child(img(APP_ICON.clone()).size(px(20.)))
                .child("DisplayRig"),
        )
        .child(caption_button(
            "minimize",
            WindowControlArea::Min,
            "\u{e921}",
        ))
        .child(caption_button("maximize", WindowControlArea::Max, maximize))
        .child(caption_button(
            "close",
            WindowControlArea::Close,
            "\u{e8bb}",
        ))
}

fn heading(title: &str) -> Div {
    div()
        .text_size(px(18.))
        .line_height(px(24.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(title.to_owned())
}
