use std::time::{Duration, Instant};

use gpui::{
    Context, Div, ElementId, FocusHandle, KeyDownEvent, MouseButton, Role, Stateful, Window,
    deferred, div, prelude::*, px,
};

use crate::startup;

use super::theme::{ButtonStyle, Theme, ThemeChoice, icon, page, section_title};
use super::{PAGE_PADDING, Panel};

pub(super) const COMPACT_PANE_WIDTH: f32 = 48.;
const OPEN_PANE_WIDTH: f32 = 200.;
const COMPACT_THRESHOLD: f32 = 641.;
const EXPANDED_THRESHOLD: f32 = 1008.;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum PaneMode {
    Minimal,
    #[default]
    Compact,
    Expanded,
}

impl PaneMode {
    fn for_width(width: f32) -> Self {
        if width >= EXPANDED_THRESHOLD {
            Self::Expanded
        } else if width >= COMPACT_THRESHOLD {
            Self::Compact
        } else {
            Self::Minimal
        }
    }

    fn closed_width(self) -> f32 {
        if self == Self::Minimal {
            0.
        } else {
            COMPACT_PANE_WIDTH
        }
    }
}

#[derive(Default)]
pub(super) struct Navigation {
    mode: PaneMode,
    viewport_width: f32,
    open: bool,
    manually_closed: bool,
    transition: Option<PaneTransition>,
    focus: Option<[FocusHandle; 3]>,
}

struct PaneTransition {
    started: Instant,
    from: f32,
    duration: Duration,
}

#[derive(Clone, Copy)]
pub(super) struct PaneLayout {
    width: f32,
    inset: f32,
    overlay: bool,
    open: bool,
}

impl Navigation {
    pub(super) fn initialize_focus(&mut self, cx: &Context<Panel>) {
        self.focus = Some(std::array::from_fn(|_| cx.focus_handle().tab_stop(true)));
    }

    fn resize(&mut self, width: f32) {
        if self.viewport_width == width {
            return;
        }
        self.viewport_width = width;
        let mode = PaneMode::for_width(width);
        if mode != self.mode || mode == PaneMode::Minimal {
            self.mode = mode;
            self.open = mode == PaneMode::Expanded && !self.manually_closed;
            self.transition = None;
        }
    }

    fn target_width(&self) -> f32 {
        if self.open {
            OPEN_PANE_WIDTH
        } else {
            self.mode.closed_width()
        }
    }

    fn width_at(&self, now: Instant) -> f32 {
        let target = self.target_width();
        match &self.transition {
            Some(transition) => {
                let elapsed = now.duration_since(transition.started);
                let progress = (elapsed.as_secs_f32() / transition.duration.as_secs_f32()).min(1.);
                target + (transition.from - target) * (1. - progress).powi(5)
            }
            None => target,
        }
    }

    fn set_open(&mut self, open: bool, animate: bool) {
        if self.open != open {
            self.transition = animate.then(|| {
                let now = Instant::now();
                PaneTransition {
                    started: now,
                    from: self.width_at(now),
                    duration: Duration::from_millis(if open { 350 } else { 120 }),
                }
            });
            self.open = open;
        }
    }

    fn toggle(&mut self, animate: bool) {
        self.manually_closed = self.open;
        self.set_open(!self.open, animate);
    }

    fn dismiss(&mut self, animate: bool) -> bool {
        if self.open && self.mode != PaneMode::Expanded {
            self.set_open(false, animate);
            true
        } else {
            false
        }
    }

    pub(super) fn move_overlay_focus(
        &self,
        backwards: bool,
        window: &mut Window,
        cx: &mut Context<Panel>,
    ) -> bool {
        if !self.open || self.mode == PaneMode::Expanded {
            return false;
        }
        let Some(focus) = &self.focus else {
            return false;
        };
        let focused = focus.iter().position(|handle| handle.is_focused(window));
        let index = match (backwards, focused) {
            (false, Some(index)) => (index + 1) % focus.len(),
            (true, Some(index)) => (index + focus.len() - 1) % focus.len(),
            (false, None) => 0,
            (true, None) => focus.len() - 1,
        };
        window.focus(&focus[index], cx);
        true
    }

    pub(super) fn layout(&mut self, window: &Window) -> PaneLayout {
        self.resize(f32::from(window.viewport_size().width));
        let width = if let Some(transition) = &self.transition {
            let now = Instant::now();
            if now.duration_since(transition.started) >= transition.duration {
                self.transition = None;
            } else {
                window.request_animation_frame();
            }
            self.width_at(now)
        } else {
            self.target_width()
        };
        self.pane_layout(width)
    }

    fn pane_layout(&self, width: f32) -> PaneLayout {
        let inline = self.mode == PaneMode::Expanded;
        PaneLayout {
            width,
            inset: if inline {
                width
            } else {
                self.mode.closed_width()
            },
            overlay: !inline && width > self.mode.closed_width(),
            open: self.open,
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Page {
    #[default]
    Home,
    Settings,
}

pub(super) struct ThemePickerFocus {
    trigger: FocusHandle,
    options: [FocusHandle; ThemeChoice::ALL.len()],
}

impl Panel {
    pub(super) fn navigate(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        self.theme_menu_open = false;
        self.navigation.dismiss(!cx.reduce_motion());
        if page == Page::Settings {
            self.theme_picker_focus
                .get_or_insert_with(|| ThemePickerFocus {
                    trigger: cx.focus_handle().tab_stop(true),
                    options: ThemeChoice::ALL.map(|_| cx.focus_handle().tab_stop(false)),
                });
            match startup::is_enabled() {
                Ok(enabled) => {
                    self.startup_enabled = Some(enabled);
                    self.startup_error = None;
                }
                Err(error) => {
                    self.startup_enabled = None;
                    self.startup_error =
                        Some(format!("Could not read the startup setting. {error:#}"));
                }
            }
        }
        cx.notify();
    }

    pub(super) fn dismiss_navigation(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let dismissed = self.navigation.dismiss(!cx.reduce_motion());
        if dismissed && let Some(focus) = &self.navigation.focus {
            window.focus(&focus[0], cx);
        }
        dismissed
    }

    pub(super) fn dismiss_theme_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !std::mem::take(&mut self.theme_menu_open) {
            return false;
        }
        if let Some(focus) = &self.theme_picker_focus {
            window.focus(&focus.trigger, cx);
        }
        cx.notify();
        true
    }

    fn open_theme_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(focus), Some(index)) = (
            &self.theme_picker_focus,
            ThemeChoice::ALL
                .iter()
                .position(|choice| *choice == self.theme_choice),
        ) else {
            return;
        };
        self.theme_menu_open = true;
        window.focus(&focus.options[index], cx);
        cx.notify();
    }

    pub(super) fn navigation_view(
        &self,
        layout: PaneLayout,
        theme: Theme,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let content_width = f32::from(window.viewport_size().width) - layout.inset;
        let (id, scroll, content) = match self.page {
            Page::Home => (
                "home-page",
                &self.home_scroll,
                match &self.editor {
                    Some(editor) => self.editor_page(editor, content_width, theme, cx),
                    None => self.home(theme, content_width, cx),
                },
            ),
            Page::Settings => (
                "settings-page",
                &self.settings_scroll,
                self.settings_page(theme, cx),
            ),
        };
        div()
            .relative()
            .flex()
            .flex_1()
            .min_h_0()
            .when(layout.inset > 0., |el| {
                el.child(
                    div()
                        .w(px(layout.inset))
                        .flex_shrink_0()
                        .when(!layout.overlay, |el| {
                            el.child(self.navigation_pane(layout, theme, cx))
                        }),
                )
            })
            .child(
                scroll.wrap(
                    div()
                        .id(id)
                        .border_t_1()
                        .when(layout.inset > 0., |el| el.rounded_tl(px(8.)).border_l_1())
                        .border_color(theme.stroke)
                        .bg(theme.content_layer)
                        .p(px(PAGE_PADDING))
                        .child(content),
                    theme,
                ),
            )
            .when(layout.overlay, |el| {
                let dismiss = cx.listener(|panel, _: &gpui::MouseDownEvent, window, cx| {
                    if panel.dismiss_navigation(window, cx) {
                        cx.stop_propagation();
                        cx.notify();
                    }
                });
                el.child(
                    div()
                        .id("navigation-dismiss")
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .occlude()
                        .on_mouse_down(MouseButton::Left, dismiss),
                )
                .child(
                    div()
                        .id("navigation-overlay")
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left_0()
                        .w(px(layout.width))
                        .rounded_tr(px(8.))
                        .rounded_br(px(8.))
                        .border_r_1()
                        .border_color(theme.stroke)
                        .bg(theme.flyout)
                        .shadow_md()
                        .occlude()
                        .child(self.navigation_pane(layout, theme, cx)),
                )
            })
    }

    pub(super) fn navigation_toggle(&self, theme: Theme, cx: &Context<Self>) -> Stateful<Div> {
        let open = self.navigation.open;
        let label = if open {
            "Close navigation"
        } else {
            "Open navigation"
        };
        theme
            .styled_button(
                "navigation-toggle",
                ButtonStyle::Subtle,
                true,
                cx.listener(|panel, _, _, cx| {
                    panel.theme_menu_open = false;
                    panel.navigation.toggle(!cx.reduce_motion());
                    cx.notify();
                }),
            )
            .w(px(40.))
            .h(px(36.))
            .p_0()
            .aria_label(label)
            .aria_expanded(open)
            .when_some(self.navigation.focus.as_ref(), |el, focus| {
                el.track_focus(&focus[0])
            })
            .tooltip(move |_, cx| cx.new(|_| NavigationTooltip(theme, label)).into())
            .child(icon("\u{e700}", 16.))
    }

    fn navigation_pane(
        &self,
        layout: PaneLayout,
        theme: Theme,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let show_labels = layout.open || layout.width > COMPACT_PANE_WIDTH;
        div()
            .id("navigation")
            .role(Role::Navigation)
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .gap_1()
            .px_1()
            .pt_1()
            .pb_2()
            .child(self.navigation_item(Page::Home, "Home", "\u{e80f}", show_labels, theme, cx))
            .child(div().flex_1())
            .child(self.navigation_item(
                Page::Settings,
                "Settings",
                "\u{e713}",
                show_labels,
                theme,
                cx,
            ))
    }

    fn navigation_item(
        &self,
        page: Page,
        label: &'static str,
        glyph: &'static str,
        show_label: bool,
        theme: Theme,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let selected = self.page == page;
        theme
            .styled_button(
                (ElementId::from("navigation-item"), label),
                ButtonStyle::Subtle,
                true,
                cx.listener(move |panel, _, window, cx| {
                    panel.dismiss_navigation(window, cx);
                    panel.navigate(page, cx);
                }),
            )
            .relative()
            .h(px(36.))
            .px_0()
            .gap_0()
            .justify_start()
            .role(Role::Tab)
            .aria_label(label)
            .aria_selected(selected)
            .when_some(self.navigation.focus.as_ref(), |el, focus| {
                el.track_focus(&focus[if page == Page::Home { 1 } else { 2 }])
            })
            .when(selected, |el| {
                el.bg(theme.nav_selected).child(theme.selection_marker())
            })
            .when(!show_label, |el| {
                el.tooltip(move |_, cx| cx.new(|_| NavigationTooltip(theme, label)).into())
            })
            .child(
                div()
                    .w(px(38.))
                    .flex_shrink_0()
                    .flex()
                    .justify_center()
                    .child(icon(glyph, 16.)),
            )
            .when(show_label, |el| {
                el.child(div().whitespace_nowrap().child(label))
            })
    }

    fn settings_page(&self, theme: Theme, cx: &Context<Self>) -> Div {
        page("Settings")
            .child(section_title("Appearance & behavior").mb_2())
            .child(
                theme.control_card(
                    theme
                        .control_row(icon("\u{e790}", 20.), "App theme", None)
                        .child(self.theme_picker(theme, cx)),
                ),
            )
            .child(
                theme.control_card(
                    theme
                        .control_row(icon("\u{e7e8}", 20.), "Start with Windows", None)
                        .child(self.startup_switch(theme, cx)),
                ),
            )
            .when_some(self.startup_error.as_ref(), |el, error| {
                el.child(theme.muted().text_color(theme.error).child(error.clone()))
            })
            .child(section_title("About").mt_6().mb_2())
            .child(self.version_card(theme, cx))
    }

    fn theme_picker(&self, theme: Theme, cx: &Context<Self>) -> Div {
        let Some(focus) = &self.theme_picker_focus else {
            return div();
        };
        let choice = self.theme_choice;
        div()
            .relative()
            .child(
                theme
                    .combo_button(
                        "theme",
                        "App theme",
                        choice.label(),
                        self.theme_menu_open,
                        true,
                        cx.listener(|panel, _, window, cx| panel.open_theme_menu(window, cx)),
                    )
                    .w(px(166.))
                    .track_focus(&focus.trigger)
                    .on_key_down(cx.listener(|panel, event: &KeyDownEvent, window, cx| {
                        if matches!(event.keystroke.key.as_str(), "up" | "down") {
                            panel.open_theme_menu(window, cx);
                            cx.stop_propagation();
                        }
                    })),
            )
            .when(self.theme_menu_open, |el| {
                el.child(deferred(
                    theme
                        .combo_list("theme-options", "App theme")
                        .absolute()
                        .right_0()
                        .top_0()
                        .w(px(166.))
                        .shadow_md()
                        .occlude()
                        .on_mouse_down_out(cx.listener(|panel, _, _, cx| {
                            panel.theme_menu_open = false;
                            cx.notify();
                        }))
                        .children(ThemeChoice::ALL.into_iter().enumerate().map(
                            |(index, option)| {
                                theme
                                    .combo_option(
                                        (ElementId::from("theme-option"), option.label()),
                                        option == choice,
                                        true,
                                        cx.listener(move |panel, _, window, cx| {
                                            if panel.theme_choice != option {
                                                match option.save() {
                                                    Ok(()) => panel.theme_choice = option,
                                                    Err(error) => panel.report_error(error),
                                                }
                                            }
                                            panel.dismiss_theme_menu(window, cx);
                                        }),
                                    )
                                    .track_focus(&focus.options[index])
                                    .tab_stop(false)
                                    .on_key_down(cx.listener(
                                        move |panel, event: &KeyDownEvent, window, cx| {
                                            let Some(focus) = &panel.theme_picker_focus else {
                                                return;
                                            };
                                            let last = focus.options.len() - 1;
                                            let next = match event.keystroke.key.as_str() {
                                                "up" => index.saturating_sub(1),
                                                "down" => (index + 1).min(last),
                                                "home" => 0,
                                                "end" => last,
                                                _ => return,
                                            };
                                            window.focus(&focus.options[next], cx);
                                            cx.stop_propagation();
                                        },
                                    ))
                                    .child(option.label())
                            },
                        )),
                ))
            })
    }

    fn startup_switch(&self, theme: Theme, cx: &Context<Self>) -> Stateful<Div> {
        theme.toggle_switch(
            "start-with-windows",
            "Start with Windows",
            self.startup_enabled,
            cx.listener(|panel, _, _, cx| {
                let Some(enabled) = panel.startup_enabled else {
                    return;
                };
                panel.startup_error = match startup::set_enabled(!enabled) {
                    Ok(()) => {
                        panel.startup_enabled = Some(!enabled);
                        None
                    }
                    Err(error) => Some(format!("Could not change the startup setting. {error:#}")),
                };
                cx.notify();
            }),
        )
    }
}

struct NavigationTooltip(Theme, &'static str);

impl Render for NavigationTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded(px(4.))
            .border_1()
            .border_color(self.0.stroke)
            .bg(self.0.flyout)
            .text_color(self.0.text)
            .text_size(px(12.))
            .child(self.1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pane_switches_between_minimal_compact_and_expanded() {
        let mut pane = Navigation::default();
        pane.resize(640.);
        assert_eq!(pane.target_width(), 0.);
        pane.toggle(false);
        assert_eq!(pane.target_width(), OPEN_PANE_WIDTH);
        let layout = pane.pane_layout(pane.target_width());
        assert!(layout.overlay);
        assert_eq!(layout.inset, 0.);
        pane.resize(630.);
        assert_eq!(pane.target_width(), 0.);

        pane.resize(641.);
        assert_eq!(pane.target_width(), 48.);
        pane.toggle(false);
        let layout = pane.pane_layout(pane.target_width());
        assert!(layout.overlay);
        assert_eq!(layout.inset, 48.);
        assert!(pane.dismiss(false));
        assert_eq!(pane.target_width(), 48.);
        pane.resize(1007.);
        assert_eq!(pane.target_width(), 48.);

        pane.resize(1008.);
        assert_eq!(pane.target_width(), OPEN_PANE_WIDTH);
        let layout = pane.pane_layout(pane.target_width());
        assert!(!layout.overlay);
        assert_eq!(layout.inset, OPEN_PANE_WIDTH);
        assert!(!pane.dismiss(false));
        pane.resize(1007.);
        assert_eq!(pane.target_width(), 48.);
    }

    #[test]
    fn wide_pane_stays_closed_after_manual_collapse_until_reopened() {
        let mut pane = Navigation::default();
        pane.resize(1100.);
        pane.toggle(false);
        pane.resize(700.);
        pane.resize(1100.);
        assert_eq!(pane.target_width(), 48.);
        pane.toggle(false);
        assert_eq!(pane.target_width(), OPEN_PANE_WIDTH);
    }

    #[test]
    fn animation_starts_at_visible_width_and_finishes_at_target_width() {
        let mut pane = Navigation::default();
        pane.resize(748.);
        pane.toggle(true);
        let transition = pane.transition.as_ref().unwrap();
        assert_eq!(pane.width_at(transition.started), 48.);
        let end = transition.started + transition.duration;
        assert_eq!(pane.width_at(end), OPEN_PANE_WIDTH);
        pane.toggle(false);
        assert_eq!(pane.width_at(end), 48.);
        assert!(pane.transition.is_none());
    }
}
