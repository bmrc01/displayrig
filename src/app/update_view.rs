use gpui::{Context, Div, FontWeight, div, prelude::*, px, relative};

use crate::updates::State;

use super::Panel;
use super::theme::{ButtonStyle, Theme, icon};

#[derive(Clone, Copy)]
enum Action {
    Check,
    Download,
    Restart,
}

impl Panel {
    pub(super) fn update_card(&self, theme: Theme, cx: &Context<Self>) -> Div {
        let state = self.updates.as_ref().map(|updates| &updates.read(cx).state);
        let can_restart = self.can_restart_for_update();
        let (glyph, title, detail, button) = match state {
            None => (
                "\u{e895}",
                "App updates".into(),
                "Updates are available in copies installed from setup.".into(),
                None,
            ),
            Some(State::Checking) => (
                "\u{e72c}",
                "Checking for updates".into(),
                format!("Installed version {}", env!("CARGO_PKG_VERSION")),
                None,
            ),
            Some(State::Current) => (
                "\u{e73e}",
                "You're up to date".into(),
                format!("DisplayRig {}", env!("CARGO_PKG_VERSION")),
                Some((Action::Check, "Check for updates")),
            ),
            Some(State::CheckFailed) => (
                "\u{e783}",
                "Couldn't check for updates".into(),
                "Try again when you're connected.".into(),
                Some((Action::Check, "Retry")),
            ),
            Some(State::Available { update, failed }) => {
                let version = &update.TargetFullRelease.Version;
                let (detail, label) = if *failed {
                    (
                        format!("Couldn't download DisplayRig {version}."),
                        "Retry download",
                    )
                } else {
                    (format!("DisplayRig {version} is available."), "Download")
                };
                (
                    "\u{e896}",
                    "Update available".into(),
                    detail,
                    Some((Action::Download, label)),
                )
            }
            Some(State::Downloading { version, percent }) => {
                let detail = match percent {
                    Some(100) => "Verifying the downloaded update…".into(),
                    Some(percent) => format!("{percent}% downloaded"),
                    None => "Starting the download…".into(),
                };
                (
                    "\u{e896}",
                    format!("Downloading DisplayRig {version}"),
                    detail,
                    None,
                )
            }
            Some(State::Ready { asset, failed }) => {
                let detail = if !can_restart {
                    "Finish the current display changes to restart.".into()
                } else if *failed {
                    "Couldn't restart for the update. Try again.".into()
                } else {
                    format!(
                        "DisplayRig {} will install the next time you launch the app.",
                        asset.Version
                    )
                };
                (
                    "\u{e73e}",
                    "Ready to install".into(),
                    detail,
                    Some((Action::Restart, "Restart to update")),
                )
            }
            Some(State::Restarting) => (
                "\u{e72c}",
                "Restarting to update".into(),
                "DisplayRig will reopen after the update is installed.".into(),
                None,
            ),
        };
        let highlighted = matches!(
            state,
            Some(
                State::Available { .. }
                    | State::Downloading { .. }
                    | State::Ready { .. }
                    | State::Restarting
            )
        );

        theme
            .card()
            .mb_3()
            .when(highlighted, |el| el.bg(theme.info))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .size(px(34.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(6.))
                            .when(highlighted, |el| {
                                el.bg(theme.selection).text_color(theme.accent)
                            })
                            .child(icon(glyph, 18.)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(170.))
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                            .child(theme.muted().child(detail)),
                    )
                    .when_some(button, |row, (action, label)| {
                        let (style, enabled) = match action {
                            Action::Check => (ButtonStyle::Standard, true),
                            Action::Download => (ButtonStyle::Accent, true),
                            Action::Restart => (ButtonStyle::Accent, can_restart),
                        };
                        row.child(
                            theme
                                .styled_button(
                                    "app-update-action",
                                    style,
                                    enabled,
                                    cx.listener(move |panel, _, _, cx| {
                                        if matches!(action, Action::Restart)
                                            && !panel.can_restart_for_update()
                                        {
                                            return;
                                        }
                                        if let Some(updates) = &panel.updates {
                                            updates.update(cx, |updates, cx| match action {
                                                Action::Check => updates.check(cx),
                                                Action::Download => updates.download(cx),
                                                Action::Restart => updates.restart(cx),
                                            });
                                        }
                                    }),
                                )
                                .child(label),
                        )
                    }),
            )
            .when_some(
                match state {
                    Some(State::Downloading { percent, .. }) => Some(percent.unwrap_or(0)),
                    _ => None,
                },
                |el, percent| {
                    el.child(
                        div()
                            .w_full()
                            .h(px(4.))
                            .rounded_full()
                            .bg(theme.track)
                            .child(
                                div()
                                    .w(relative(f32::from(percent) / 100.))
                                    .h_full()
                                    .rounded_full()
                                    .bg(theme.accent),
                            ),
                    )
                },
            )
    }

    fn can_restart_for_update(&self) -> bool {
        !self.switching && !self.busy && !self.brightness_in_flight() && !self.close_requested
    }
}
