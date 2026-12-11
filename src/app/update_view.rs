use gpui::{Context, Div, Role, SharedString, div, img, prelude::*, px, relative};

use crate::updates::State;

use super::theme::{ButtonStyle, Theme, icon};
use super::{APP_ICON, Panel};

#[derive(Clone, Copy)]
enum Action {
    Check,
    Download,
    Restart,
}

impl Panel {
    pub(super) fn version_card(&self, theme: Theme, cx: &Context<Self>) -> Div {
        let state = self.updates.as_ref().map(|updates| &updates.read(cx).state);
        let can_restart = self.can_restart_for_update();
        let (title, detail, button): (&str, Option<SharedString>, _) = match state {
            None => (
                "App updates",
                Some("Install DisplayRig from Setup to receive updates.".into()),
                None,
            ),
            Some(State::Checking) => ("Checking for updates…", None, None),
            Some(State::Current) => (
                "You're up to date",
                None,
                Some((Action::Check, "Check for updates")),
            ),
            Some(State::CheckFailed) => (
                "Couldn't check for updates",
                Some("Try again when you're connected.".into()),
                Some((Action::Check, "Retry")),
            ),
            Some(State::Available { update, failed }) => {
                let version = &update.TargetFullRelease.Version;
                if *failed {
                    (
                        "Couldn't download the update",
                        Some(format!("DisplayRig {version} is available.").into()),
                        Some((Action::Download, "Retry download")),
                    )
                } else {
                    (
                        "Update available",
                        Some(format!("DisplayRig {version} is available.").into()),
                        Some((Action::Download, "Download")),
                    )
                }
            }
            Some(State::Downloading { version, percent }) => {
                let detail = match percent {
                    Some(100) => format!("Verifying DisplayRig {version}…"),
                    Some(percent) => format!("DisplayRig {version} · {percent}% downloaded"),
                    None => format!("Starting download of DisplayRig {version}…"),
                };
                ("Downloading update", Some(detail.into()), None)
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
                    "Ready to install",
                    Some(detail.into()),
                    Some((Action::Restart, "Restart to update")),
                )
            }
            Some(State::Restarting) => (
                "Restarting to update…",
                Some("DisplayRig will reopen after the update is installed.".into()),
                None,
            ),
        };
        let version = theme
            .control_row(
                img(APP_ICON.clone()).size(px(20.)).flex_shrink_0(),
                "DisplayRig",
                None,
            )
            .child(
                div()
                    .text_color(theme.secondary)
                    .child(concat!("Version ", env!("CARGO_PKG_VERSION"))),
            );
        let updates = theme
            .control_row(icon("\u{e895}", 20.), title, detail)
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
            });
        theme.control_card(version).gap_0().child(
            div()
                .border_t_1()
                .border_color(theme.stroke)
                .child(updates)
                .when_some(
                    match state {
                        Some(State::Downloading { percent, .. }) => *percent,
                        _ => None,
                    },
                    |el, percent| {
                        el.child(
                            div()
                                .id("update-progress")
                                .role(Role::ProgressIndicator)
                                .aria_label("Update download")
                                .aria_min_numeric_value(0.)
                                .aria_max_numeric_value(100.)
                                .aria_numeric_value(f64::from(percent))
                                .ml(px(56.))
                                .mr_4()
                                .mb_3()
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
                ),
        )
    }

    fn can_restart_for_update(&self) -> bool {
        !self.switching && !self.busy && !self.brightness_in_flight() && !self.close_requested
    }
}
