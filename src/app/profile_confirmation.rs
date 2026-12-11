use gpui::{
    App, Context, Entity, FocusHandle, FontWeight, KeyDownEvent, Role, Window, WindowHandle,
    WindowId, div, prelude::*, px, size,
};

use super::theme::{BODY_FONT, ButtonStyle, Theme};
use super::{NextControl, Panel, PreviousControl, activate_profile_popup, profile_popup_options};

pub(super) enum PopupStatus {
    Working(&'static str),
    Failed(String),
}

pub(super) struct Confirmation {
    panel: Entity<Panel>,
    name: String,
    focus: FocusHandle,
    id: WindowId,
}

pub(super) fn open(
    name: String,
    panel: Entity<Panel>,
    cx: &mut App,
) -> anyhow::Result<WindowHandle<Confirmation>> {
    let handle = cx.open_window(
        profile_popup_options(size(px(380.), px(186.)), cx),
        |window, cx| {
            let id = window.window_handle().window_id();
            window.set_window_title("DisplayRig profile confirmation");
            panel.update(cx, |panel, cx| {
                panel.profile_popup = Some((id, PopupStatus::Working("Applying profile…")));
                cx.notify();
            });
            let on_close = panel.downgrade();
            window.on_window_should_close(cx, move |_, cx| {
                let _ = on_close.update(cx, |panel, cx| panel.cancel_popup(id, cx));
                true
            });
            cx.new(|cx| {
                let focus = cx.focus_handle();
                focus.focus(window, cx);
                cx.observe(&panel, |_, _, cx| cx.notify()).detach();
                cx.observe_window_appearance(window, |_, _, cx| cx.notify())
                    .detach();
                Confirmation {
                    panel,
                    name,
                    focus,
                    id,
                }
            })
        },
    )?;
    handle.update(cx, |popup, window, cx| {
        if let Err(error) = activate_profile_popup(window) {
            popup.dismiss(window, cx);
            return Err(error);
        }
        Ok(())
    })??;
    Ok(handle)
}

impl Confirmation {
    fn resolve(&self, keep: bool, cx: &mut Context<Self>) {
        self.panel.update(cx, |panel, cx| {
            if panel
                .pending
                .as_ref()
                .is_some_and(|pending| pending.popup == Some(self.id))
            {
                panel.finish_preview(keep, cx);
            }
        });
    }

    fn dismiss(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.panel
            .update(cx, |panel, cx| panel.cancel_popup(self.id, cx));
        window.remove_window();
    }
}

impl Render for Confirmation {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = self.panel.read(cx);
        let Some((_, status)) = panel
            .profile_popup
            .as_ref()
            .filter(|(id, _)| *id == self.id)
        else {
            window.remove_window();
            return div().into_any_element();
        };
        let theme = Theme::for_window(window, panel.theme_choice);
        let seconds = panel
            .pending
            .as_ref()
            .filter(|pending| pending.popup == Some(self.id))
            .map(|pending| pending.seconds_remaining());
        let (description, failed) = match status {
            PopupStatus::Working(progress) => (
                seconds.map_or_else(
                    || (*progress).to_owned(),
                    |seconds| format!("Reverting in {seconds}s."),
                ),
                false,
            ),
            PopupStatus::Failed(error) => (error.clone(), true),
        };
        let ready = seconds.is_some();
        div()
            .id("tray-profile-confirmation")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_4()
            .rounded(px(8.))
            .border_1()
            .border_color(theme.stroke)
            .bg(theme.backdrop)
            .font_family(BODY_FONT)
            .text_size(px(14.))
            .line_height(px(20.))
            .text_color(theme.text)
            .on_action(|_: &NextControl, window, cx| window.focus_next(cx))
            .on_action(|_: &PreviousControl, window, cx| window.focus_prev(cx))
            .on_key_down(cx.listener(move |popup, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" if ready => popup.resolve(false, cx),
                    "escape" => popup.dismiss(window, cx),
                    "enter" if ready && !event.is_held && popup.focus.is_focused(window) => {
                        popup.resolve(true, cx);
                    }
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(18.))
                    .child(if ready {
                        "Keep changes?"
                    } else if failed {
                        "Could not switch profile"
                    } else {
                        "Switch profile"
                    }),
            )
            .child(div().truncate().child(self.name.clone()))
            .child(
                theme
                    .muted()
                    .id("profile-popup-status")
                    .role(Role::Status)
                    .aria_label(description.clone())
                    .overflow_y_scroll()
                    .flex_1()
                    .when(failed, |el| el.text_color(theme.error))
                    .child(description),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .when(ready, |el| {
                        el.child(theme.button(
                            "revert",
                            "Revert",
                            true,
                            cx.listener(|popup, _, _, cx| popup.resolve(false, cx)),
                        ))
                        .child(
                            theme
                                .styled_button(
                                    "keep",
                                    ButtonStyle::Accent,
                                    true,
                                    cx.listener(|popup, _, _, cx| popup.resolve(true, cx)),
                                )
                                .child("Keep changes"),
                        )
                    })
                    .when(failed, |el| {
                        el.child(theme.button(
                            "close",
                            "Close",
                            true,
                            cx.listener(|popup, _, window, cx| popup.dismiss(window, cx)),
                        ))
                    }),
            )
            .into_any_element()
    }
}
