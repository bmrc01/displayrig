use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use crate::displays::{self, Display, Snapshot};
use crate::popover::{self, Popover};
use crate::profiles::{Layout, Profiles, layout_matches};
use crate::tray::{self, Command, show_error};
use crate::updates::Updates;
use anyhow::{Context as _, Result};
use gpui::{
    AnyWindowHandle, App, Bounds, Context, DispatchPhase, Div, ElementId, Entity, FontWeight,
    GraphicalEnvironment, Image, ImageFormat, KeyBinding, MouseButton, MouseMoveEvent,
    MouseUpEvent, Pixels, QuitMode, Role, ScrollDelta, SharedString, Stateful, TitlebarOptions,
    Window, WindowBounds, WindowControlArea, WindowHandle, WindowId, WindowOptions,
    WindowingRequest, actions, canvas, div, img, prelude::*, px, rgb, size,
};

mod brightness;
mod dropdown;
mod editor_view;
mod navigation;
pub(crate) mod scrollbar;
pub(crate) mod theme;
mod update_view;
use brightness::BrightnessUpdate;
use dropdown::OpenDropdown;
use editor_view::Editor;
use navigation::{COMPACT_PANE_WIDTH, Navigation, Page};
use scrollbar::Scrollbar;
use theme::{
    BODY_FONT, ButtonStyle, Theme, ThemeChoice, WINDOW_BACKDROP, icon, page, section_title,
};

actions!(displayrig, [NextControl, PreviousControl]);
const CONFIRMATION: Duration = Duration::from_secs(15);
const PAGE_PADDING: f32 = 24.;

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
                                panel.dropdown = None;
                            });
                        }
                    }
                    if ui
                        .popover
                        .is_some_and(|window| AnyWindowHandle::from(window).window_id() == closed)
                    {
                        ui.popover = None;
                    }
                    if cx.windows().is_empty() {
                        if ui.quitting {
                            cx.quit();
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
                    let result = async {
                        if !matches!(command, Command::Quit)
                            && cx.update(|cx| cx.graphical_environment().is_none())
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
                if let Some(window) = self.main_window {
                    window.update(cx, |panel, window, cx| {
                        if panel.request_close(cx) {
                            window.remove_window();
                        }
                    })?;
                } else if cx.windows().is_empty() {
                    cx.quit();
                }
            }
            Command::Popover(anchor) => {
                if self.popover.is_some() {
                    self.close_popover(cx);
                } else {
                    let controls = self.controls(cx);
                    self.popover = Some(popover::open(anchor, controls, send.clone(), cx)?);
                }
            }
            Command::Home => {
                self.open_main(Page::Home, cx)?;
                self.close_popover(cx);
            }
            Command::Profile(name) => {
                let layout = Profiles::load()?
                    .entries
                    .remove(&name)
                    .with_context(|| format!("The profile {name:?} could not be found."))?;
                self.open_main(Page::Home, cx)?;
                self.close_popover(cx);
                self.controls(cx)
                    .update(cx, |panel, cx| panel.apply(layout, cx));
            }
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
                    if !cx.windows().is_empty() {
                        let _ =
                            entity.update(cx, |panel: &mut Panel, cx| panel.request_refresh(cx));
                    }
                })
                .detach();
                Panel {
                    updates: self.updates.clone(),
                    theme_choice: ThemeChoice::load(),
                    ..Panel::default()
                }
            })
        });
        if cx.windows().is_empty() {
            controls.update(cx, Panel::request_refresh);
        }
        controls.clone()
    }

    fn open_main(&mut self, page: Page, cx: &mut App) -> Result<()> {
        if let Some(window) = self.main_window {
            return window.update(cx, |panel, window, cx| {
                panel.navigate(page, cx);
                window.activate_window();
            });
        }
        let controls = self.controls(cx);
        controls.update(cx, |panel, cx| panel.navigate(page, cx));
        self.main_window = Some(open_panel(controls, cx)?);
        Ok(())
    }

    fn close_popover(&mut self, cx: &mut App) {
        if let Some(window) = self.popover.take() {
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
                    }
                })
                .detach();
            });
            panel
        },
    )?;
    window.update(cx, |_, window, _| window.activate_window())?;
    Ok(window)
}

#[derive(Default)]
pub(crate) struct Panel {
    updates: Option<Entity<Updates>>,
    pub(crate) theme_choice: ThemeChoice,
    page: Page,
    navigation: Navigation,
    home_scroll: Scrollbar,
    settings_scroll: Scrollbar,
    dropdown: Option<OpenDropdown>,
    startup_enabled: Option<bool>,
    startup_error: Option<String>,
    displays: Vec<Display>,
    profiles: Option<Profiles>,
    active: Option<Layout>,
    editor: Option<Editor>,
    pending: Option<PendingPreview>,
    switching: bool,
    close_requested: bool,
    brightness_drag: Option<(WindowId, String)>,
    brightness_updates: BTreeMap<String, BrightnessUpdate>,
    refresh_pending: bool,
    queued_profile: Option<Layout>,
    status: String,
    busy: bool,
    error: bool,
}

struct PendingPreview {
    preview: displays::Preview,
    deadline: Instant,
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
        if self.switching {
            self.close_requested = true;
            self.finish_preview(false, cx);
            false
        } else {
            true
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
        if self.busy || self.switching || self.brightness_in_flight() {
            return;
        }
        if let Some(layout) = self.queued_profile.take() {
            self.apply(layout, cx);
        } else if std::mem::take(&mut self.refresh_pending) {
            self.refresh(cx);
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
                    Ok(profiles) => panel.profiles = Some(profiles),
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
        if self.switching {
            return;
        }
        if self.busy || self.brightness_in_flight() {
            self.queued_profile = Some(layout);
            return;
        }
        self.switching = true;
        self.work(
            "Applying profile…",
            move || Ok(displays::preview(&layout)),
            |panel, result, cx| match result {
                Ok(Some(preview)) => panel.start_confirmation(preview, cx),
                Ok(None) => {
                    panel.switching = false;
                    panel.status = "This profile is already active.".into();
                }
                Err(error) => {
                    panel.report_error(error);
                    panel.refresh_after_switch(cx);
                }
            },
            cx,
        );
    }

    fn start_confirmation(&mut self, preview: displays::Preview, cx: &mut Context<Self>) {
        self.active = Some(preview.layout.clone());
        self.pending = Some(PendingPreview {
            preview,
            deadline: Instant::now() + CONFIRMATION,
        });
        if self.close_requested {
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
        let Some(PendingPreview { preview, deadline }) = self.pending.take() else {
            return;
        };
        let keep = keep && Instant::now() < deadline;
        self.work(
            if keep { "Keeping changes…" } else { "Restoring previous layout…" },
            move || {
                let result = if keep {
                    preview.current.apply(true).or_else(|error| {
                        preview.previous.apply(false).map_err(|restore| {
                            anyhow::anyhow!("Could not keep changes. {error:#}. Could not restore the prior layout. {restore:#}")
                        })?;
                        Err(error.context("Could not keep changes. The previous layout was restored."))
                    })
                } else {
                    preview.previous.apply(false).map_err(|error| error.context("Could not restore the previous layout"))
                };
                Ok((result, displays::scan()))
            },
            move |panel, (result, snapshot), _| {
                panel.switching = false;
                panel.update_displays(snapshot);
                if let Err(error) = result {
                    panel.report_error(error);
                } else if !panel.error {
                    panel.status = if keep { "Changes kept." } else { "Previous layout restored." }.into();
                }
            },
            cx,
        );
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
                    .flat_map(|profiles| &profiles.entries)
                    .map(|(name, saved)| {
                        let active = self
                            .active
                            .as_ref()
                            .is_some_and(|current| layout_matches(saved, current));
                        let id = ElementId::from(SharedString::from(name.clone()));
                        let edit_name = name.clone();
                        let apply_layout = saved.clone();
                        theme.control_card(
                            theme
                                .control_row(
                                    icon("\u{e8a5}", 20.),
                                    name.clone(),
                                    active.then(|| "In use".into()),
                                )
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
                panel.dismiss_dropdown(window, cx);
                if !panel.navigation.move_overlay_focus(false, window, cx) {
                    window.focus_next(cx);
                }
            }))
            .on_action(cx.listener(|panel, _: &PreviousControl, window, cx| {
                panel.dismiss_dropdown(window, cx);
                if !panel.navigation.move_overlay_focus(true, window, cx) {
                    window.focus_prev(cx);
                }
            }))
            .on_key_down(
                cx.listener(|panel, event: &gpui::KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape"
                        && (panel.dismiss_dropdown(window, cx)
                            || panel.dismiss_navigation(window, cx))
                    {
                        cx.stop_propagation();
                        cx.notify();
                    }
                }),
            )
            .child(titlebar(theme, window, self.navigation_toggle(theme, cx)))
            .child(self.navigation_view(navigation, theme, window, cx))
            .when_some(self.pending.as_ref(), |el, pending| {
                let seconds = pending
                    .deadline
                    .saturating_duration_since(Instant::now())
                    .as_secs_f32()
                    .ceil() as u32;
                el.child(
                    div()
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
