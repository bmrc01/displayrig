use std::rc::Rc;

use gpui::{
    Context, Div, ElementId, FocusHandle, KeyDownEvent, Pixels, Window, anchored, deferred, div,
    point, prelude::*, px,
};

use super::{Panel, Scrollbar, Theme};

const TRIGGER_HEIGHT: f32 = 32.;
const OPTION_HEIGHT: f32 = 33.;
const OPTION_GAP: f32 = 4.;
const POPUP_INSET: f32 = 5.; // Border and padding on each side.
const MAX_POPUP_HEIGHT: f32 = 490.;

pub(super) struct Dropdown<T> {
    pub label: &'static str,
    pub value: String,
    pub options: Vec<(String, T)>,
    pub width: f32,
    pub enabled: bool,
}

pub(super) struct OpenDropdown {
    label: &'static str,
    trigger: Option<FocusHandle>,
    options: Vec<FocusHandle>,
    scroll: Scrollbar,
}

impl Panel {
    pub(super) fn dismiss_dropdown(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(menu) = self.dropdown.take() else {
            return false;
        };
        if let Some(trigger) = menu.trigger {
            window.focus(&trigger, cx);
        }
        cx.notify();
        true
    }

    fn toggle_dropdown(
        &mut self,
        label: &'static str,
        count: usize,
        selected: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .dropdown
            .as_ref()
            .is_some_and(|menu| menu.label == label)
        {
            self.dismiss_dropdown(window, cx);
            return;
        }
        let layout = PopupLayout::new(count, selected, window.viewport_size().height);
        let options: Vec<_> = (0..count).map(|_| cx.focus_handle()).collect();
        let scroll = Scrollbar::default();
        scroll
            .handle()
            .set_offset(point(px(0.), layout.scroll_offset));
        let trigger = window.focused(cx);
        window.focus(&options[selected], cx);
        self.dropdown = Some(OpenDropdown {
            label,
            trigger,
            options,
            scroll,
        });
        cx.notify();
    }
}

impl<T: Copy + 'static> Dropdown<T> {
    pub(super) fn render(
        self,
        panel: &Panel,
        theme: Theme,
        window: &Window,
        cx: &Context<Panel>,
        on_select: impl Fn(&mut Panel, T, &mut Context<Panel>) + 'static,
    ) -> Div {
        let Self {
            label,
            value,
            options,
            width,
            enabled,
        } = self;
        let count = options.len();
        let enabled = enabled && count > 0;
        let selection = options.iter().position(|(option, _)| option == &value);
        let selected = selection.unwrap_or(0);
        let menu = panel
            .dropdown
            .as_ref()
            .filter(|menu| enabled && menu.label == label && menu.options.len() == count);
        let trigger = theme
            .combo_button(
                (ElementId::from(label), "dropdown"),
                label,
                value,
                menu.is_some(),
                enabled,
                cx.listener(move |panel, _, window, cx| {
                    panel.toggle_dropdown(label, count, selected, window, cx);
                }),
            )
            .w(px(width))
            .h(px(TRIGGER_HEIGHT))
            .when(enabled, |el| {
                el.on_key_down(cx.listener(move |panel, event: &KeyDownEvent, window, cx| {
                    if matches!(event.keystroke.key.as_str(), "up" | "down") {
                        panel.toggle_dropdown(label, count, selected, window, cx);
                        cx.stop_propagation();
                    }
                }))
            });

        div()
            .relative()
            .flex()
            .flex_shrink_0()
            .child(trigger)
            .when_some(menu, |el, menu| {
                let layout = PopupLayout::new(count, selected, window.viewport_size().height);
                let on_select = Rc::new(on_select);
                let rows =
                    div()
                        .id((ElementId::from(label), "dropdown-scroll"))
                        .flex()
                        .flex_col()
                        .gap(px(OPTION_GAP))
                        .when(layout.height < popup_height(count), |el| el.pr(px(8.)))
                        .children(options.into_iter().enumerate().map(
                            |(index, (text, option))| {
                                let on_select = Rc::clone(&on_select);
                                theme
                                    .combo_option(
                                        ("dropdown-option", index),
                                        selection == Some(index),
                                        true,
                                        cx.listener(move |panel, _, window, cx| {
                                            on_select(panel, option, cx);
                                            panel.dismiss_dropdown(window, cx);
                                        }),
                                    )
                                    .h(px(OPTION_HEIGHT))
                                    .track_focus(&menu.options[index])
                                    .tab_stop(false)
                                    .on_key_down(cx.listener(
                                        move |panel, event: &KeyDownEvent, window, cx| {
                                            let Some(menu) = panel.dropdown.as_ref() else {
                                                return;
                                            };
                                            let last = menu.options.len() - 1;
                                            let next = match event.keystroke.key.as_str() {
                                                "up" => index.saturating_sub(1),
                                                "down" => (index + 1).min(last),
                                                "home" => 0,
                                                "end" => last,
                                                _ => return,
                                            };
                                            menu.scroll.handle().scroll_to_item(next);
                                            window.focus(&menu.options[next], cx);
                                            cx.stop_propagation();
                                        },
                                    ))
                                    .child(div().min_w_0().truncate().child(text))
                            },
                        ));
                let list = theme
                    .combo_list((ElementId::from(label), "dropdown-list"), label)
                    .w(px(width))
                    .h(layout.height)
                    .shadow_md()
                    .occlude()
                    .on_mouse_down_out(cx.listener(|panel, _, window, cx| {
                        panel.dismiss_dropdown(window, cx);
                    }))
                    .child(menu.scroll.wrap(rows, theme));
                el.child(deferred(
                    anchored()
                        .offset(point(px(0.), layout.top_offset))
                        .snap_to_window_with_margin(px(8.))
                        .child(list),
                ))
            })
    }
}

fn popup_height(count: usize) -> Pixels {
    px(count as f32 * (OPTION_HEIGHT + OPTION_GAP) - OPTION_GAP + 2. * POPUP_INSET)
}

struct PopupLayout {
    height: Pixels,
    top_offset: Pixels,
    scroll_offset: Pixels,
}

impl PopupLayout {
    fn new(count: usize, selected: usize, viewport_height: Pixels) -> Self {
        let full_height = popup_height(count);
        let height = full_height.min(px(MAX_POPUP_HEIGHT).min(viewport_height - px(24.)));
        let row_center =
            px(POPUP_INSET + selected as f32 * (OPTION_HEIGHT + OPTION_GAP) + OPTION_HEIGHT / 2.);

        // Align the selected row with the trigger. For long lists, center the popup
        // over the trigger and scroll the selected row into that visible area.
        let scroll_offset = if full_height > height {
            (height / 2. - row_center).clamp(height - full_height, px(0.))
        } else {
            px(0.)
        };
        let top_offset = px(TRIGGER_HEIGHT / 2.)
            - if full_height > height {
                height / 2.
            } else {
                row_center
            };
        Self {
            height,
            top_offset,
            scroll_offset,
        }
    }
}
