use async_channel::Sender;
use gpui::{
    App, Bounds, Context, DisplayId, Entity, FocusHandle, FontWeight, KeyDownEvent, Pixels, Window,
    WindowBounds, WindowHandle, WindowKind, WindowOptions, div, point, prelude::*, px, size,
};
use tray_icon::Rect;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect,
};

use crate::app::Panel;
use crate::app::theme::{BODY_FONT, ButtonStyle, Theme, WINDOW_BACKDROP, icon};
use crate::displays;
use crate::tray::Command;

const WIDTH: f32 = 356.;
const ROW_HEIGHT: f32 = 62.;
const ROW_GAP: f32 = 4.;
const BODY_PADDING: f32 = 8.;
const HEADER_HEIGHT: f32 = 46.;
const FOOTER_HEIGHT: f32 = 48.;
const MARGIN: f32 = 8.;

pub(crate) struct Popover {
    controls: Entity<Panel>,
    focus: FocusHandle,
    send: Sender<Command>,
}

pub(crate) fn open(
    anchor: Rect,
    controls: Entity<Panel>,
    send: Sender<Command>,
    cx: &mut App,
) -> anyhow::Result<WindowHandle<Popover>> {
    // Reading the active topology is quick. Brightness queries run on the panel's worker.
    let rows = displays::current_layout().map_or(1, |layout| layout.len().max(1));
    let fallback = Bounds::centered(None, size(px(WIDTH), height(rows)), cx);
    let (display_id, bounds) =
        placement(anchor, rows, cx).map_or((None, fallback), |(id, bounds)| (Some(id), bounds));

    let handle = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: None,
            kind: WindowKind::PopUp,
            show: false,
            display_id,
            window_background: WINDOW_BACKDROP,
            is_resizable: false,
            is_minimizable: false,
            is_movable: false,
            ..Default::default()
        },
        |window, cx| {
            window.set_window_title("DisplayRig brightness");
            cx.new(|cx| {
                let focus = cx.focus_handle();
                focus.focus(window, cx);
                cx.observe(&controls, |_, _, cx| cx.notify()).detach();
                cx.observe_window_appearance(window, |_, _, cx| cx.notify())
                    .detach();
                cx.observe_window_activation(window, |_, window, _| {
                    if !window.is_window_active() {
                        window.remove_window();
                    }
                })
                .detach();
                Popover {
                    controls,
                    focus,
                    send,
                }
            })
        },
    )?;
    handle.update(cx, |_, window, _| window.activate_window())?;
    Ok(handle)
}

fn height(rows: usize) -> Pixels {
    px(HEADER_HEIGHT
        + FOOTER_HEIGHT
        + 2. * BODY_PADDING
        + 2.
        + rows as f32 * ROW_HEIGHT
        + rows.saturating_sub(1) as f32 * ROW_GAP)
}

fn placement(anchor: Rect, rows: usize, cx: &App) -> Option<(DisplayId, Bounds<Pixels>)> {
    let left = anchor.position.x as i32;
    let top = anchor.position.y as i32;
    let rect = RECT {
        left,
        top,
        right: left + anchor.size.width as i32,
        bottom: top + anchor.size.height as i32,
    };
    let mut monitor_info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: The rectangle and monitor info are initialized and valid for the calls.
    let monitor = unsafe { MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST) };
    if !unsafe { GetMonitorInfoW(monitor, &mut monitor_info) }.as_bool() {
        return None;
    }
    let id = DisplayId::new(monitor.0 as u64);
    let display = cx
        .displays()
        .into_iter()
        .find(|display| display.id() == id)?;
    let physical_width = (monitor_info.rcMonitor.right - monitor_info.rcMonitor.left) as f32;
    let scale = display.bounds().size.width.as_f32() / physical_width;
    let work = display.visible_bounds();
    let margin = px(MARGIN);
    let width = px(WIDTH).min(work.size.width - 2. * margin);
    let height = height(rows).min(work.size.height - 2. * margin);
    let anchor_left = px(rect.left as f32 * scale);
    let anchor_right = px(rect.right as f32 * scale);
    let anchor_top = px(rect.top as f32 * scale);
    let anchor_bottom = px(rect.bottom as f32 * scale);

    let x = if anchor_right <= work.left() {
        anchor_right + margin
    } else if anchor_left >= work.right() {
        anchor_left - width - margin
    } else {
        anchor_right - width
    };
    let y = if anchor_bottom <= work.top() {
        anchor_bottom + margin
    } else if anchor_top - height - margin >= work.top() {
        anchor_top - height - margin
    } else {
        anchor_bottom + margin
    };
    Some((
        id,
        Bounds::new(
            point(
                x.clamp(work.left() + margin, work.right() - width - margin),
                y.clamp(work.top() + margin, work.bottom() - height - margin),
            ),
            size(width, height),
        ),
    ))
}

impl Render for Popover {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_window(window, self.controls.read(cx).theme_choice);
        let send = self.send.clone();
        let rows = self.controls.update(cx, |panel, cx| {
            div()
                .id("active-displays")
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .py(px(BODY_PADDING))
                .px_4()
                .gap(px(ROW_GAP))
                .children(panel.active_displays().map(|display| {
                    let row = div()
                        .flex()
                        .flex_col()
                        .flex_shrink_0()
                        .h(px(ROW_HEIGHT))
                        .justify_center()
                        .gap_1()
                        .child(div().truncate().child(display.name.clone()));
                    if let Some(level) = display.brightness {
                        let (slider, shown) = panel.brightness_slider(display, level, theme, cx);
                        row.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .child(icon("\u{e706}", 16.))
                                .child(slider)
                                .child(
                                    theme
                                        .muted()
                                        .w(px(36.))
                                        .text_right()
                                        .child(format!("{shown}%")),
                                ),
                        )
                    } else {
                        row.child(theme.muted().child("Brightness unavailable"))
                    }
                }))
                .when_some(panel.popover_message(), |el, message| {
                    el.child(theme.muted().child(message.to_owned()))
                })
        });

        div()
            .id("brightness-popover")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(8.))
            .border_1()
            .border_color(theme.stroke)
            .bg(theme.backdrop)
            .font_family(BODY_FONT)
            .text_size(px(14.))
            .line_height(px(20.))
            .text_color(theme.text)
            .on_key_down(|event: &KeyDownEvent, window, _| {
                if event.keystroke.key == "escape" {
                    window.remove_window();
                }
            })
            .on_action(|_: &crate::app::NextControl, window, cx| window.focus_next(cx))
            .on_action(|_: &crate::app::PreviousControl, window, cx| window.focus_prev(cx))
            .child(
                div()
                    .h(px(HEADER_HEIGHT))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .px_4()
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Brightness"),
            )
            .child(rows)
            .child(
                div()
                    .h(px(FOOTER_HEIGHT))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_end()
                    .px_2()
                    .border_t_1()
                    .border_color(theme.stroke)
                    .bg(theme.surface)
                    .child(
                        theme
                            .styled_button("settings", ButtonStyle::Subtle, true, move |_, _, _| {
                                let _ = send.try_send(Command::Settings);
                            })
                            .child(icon("\u{e713}", 16.))
                            .child("Display settings")
                            .child(icon("\u{e76c}", 12.)),
                    ),
            )
    }
}
