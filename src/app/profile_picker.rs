use std::time::Duration;

use async_channel::Sender;
use gpui::{
    App, Context, FocusHandle, FontWeight, KeyDownEvent, Window, WindowHandle, div, prelude::*, px,
    size,
};

use crate::shortcuts::Chord;
use crate::tray::Command;

use super::scrollbar::Scrollbar;
use super::theme::{BODY_FONT, Theme, ThemeChoice};
use super::{activate_profile_popup, profile_popup_options};

const ROW_HEIGHT: f32 = 36.;
const HEADER_HEIGHT: f32 = 54.;
const FOOTER_HEIGHT: f32 = 36.;
const RELEASE_POLL_INTERVAL: Duration = Duration::from_millis(15);

pub(super) struct Picker {
    names: Vec<String>,
    selected: usize,
    finished: bool,
    focus: FocusHandle,
    scroll: Scrollbar,
    theme: ThemeChoice,
    send: Sender<Command>,
}

pub(super) fn open(
    names: Vec<String>,
    selected: usize,
    chord: Chord,
    theme: ThemeChoice,
    send: Sender<Command>,
    cx: &mut App,
) -> anyhow::Result<WindowHandle<Picker>> {
    let footer = if names.is_empty() { 0. } else { FOOTER_HEIGHT };
    let height = HEADER_HEIGHT + ROW_HEIGHT * names.len().clamp(1, 7) as f32 + 18. + footer;
    let handle = cx.open_window(
        profile_popup_options(size(px(360.), px(height)), cx),
        |window, cx| {
            window.set_window_title("DisplayRig profile picker");
            cx.new(|cx| {
                let focus = cx.focus_handle();
                focus.focus(window, cx);
                cx.observe_window_appearance(window, |_, _, cx| cx.notify())
                    .detach();
                cx.observe_window_activation(window, |picker: &mut Picker, window, _| {
                    if !window.is_window_active() {
                        picker.finished = true;
                        window.remove_window();
                    }
                })
                .detach();
                let scroll = Scrollbar::default();
                if !names.is_empty() {
                    scroll.handle().scroll_to_item(selected);
                    cx.spawn(async move |picker, cx| {
                        loop {
                            let waiting = picker.update(cx, |picker, _| {
                                if !picker.finished && !chord.modifiers_held() {
                                    picker.apply(picker.selected);
                                }
                                !picker.finished
                            });
                            if !waiting.unwrap_or(false) {
                                return;
                            }
                            cx.background_executor().timer(RELEASE_POLL_INTERVAL).await;
                        }
                    })
                    .detach();
                }
                Picker {
                    names,
                    selected,
                    finished: false,
                    focus,
                    scroll,
                    theme,
                    send,
                }
            })
        },
    )?;
    handle.update(cx, |_, window, _| activate_profile_popup(window))??;
    Ok(handle)
}

impl Picker {
    pub(super) fn advance(&mut self, cx: &mut Context<Self>) {
        if !self.finished && !self.names.is_empty() {
            self.select((self.selected + 1) % self.names.len(), cx);
        }
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected = index;
        self.scroll.handle().scroll_to_item(index);
        cx.notify();
    }

    fn apply(&mut self, index: usize) {
        if !self.finished
            && let Some(name) = self.names.get(index)
        {
            self.finished = true;
            let _ = self.send.try_send(Command::Profile(name.clone()));
        }
    }
}

impl Render for Picker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_window(window, self.theme);
        let rows = div()
            .id("profile-picker-list")
            .role(gpui::Role::ListBox)
            .aria_label("Saved profiles")
            .flex()
            .flex_col()
            .px_2()
            .pb_2()
            .when(self.names.is_empty(), |el| {
                el.child(theme.muted().px_2().py_2().child("No saved profiles"))
            })
            .children(self.names.iter().enumerate().map(|(index, name)| {
                theme
                    .combo_option(
                        ("choose-profile", index),
                        index == self.selected,
                        true,
                        cx.listener(move |picker, _, _, _| picker.apply(index)),
                    )
                    .h(px(ROW_HEIGHT))
                    .aria_label(name.clone())
                    .tab_stop(false)
                    .child(div().min_w_0().truncate().child(name.clone()))
            }));
        div()
            .id("profile-picker")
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
            .on_key_down(cx.listener(|picker, event: &KeyDownEvent, window, cx| {
                let last = picker.names.len().saturating_sub(1);
                let selected = match event.keystroke.key.as_str() {
                    "escape" => {
                        picker.finished = true;
                        window.remove_window();
                        cx.stop_propagation();
                        return;
                    }
                    "enter" if !event.is_held => {
                        picker.apply(picker.selected);
                        return;
                    }
                    "up" => picker.selected.saturating_sub(1),
                    "down" => (picker.selected + 1).min(last),
                    "home" => 0,
                    "end" => last,
                    _ => return,
                };
                picker.select(selected, cx);
                cx.stop_propagation();
            }))
            .child(
                div()
                    .h(px(HEADER_HEIGHT))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .px_4()
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Switch profile"),
            )
            .child(self.scroll.wrap(rows, theme))
            .when(!self.names.is_empty(), |el| {
                el.child(
                    theme
                        .muted()
                        .h(px(FOOTER_HEIGHT))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .px_4()
                        .border_t_1()
                        .border_color(theme.stroke)
                        .child("Press again to cycle. Release to apply. Esc cancels."),
                )
            })
    }
}
