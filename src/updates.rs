use std::sync::mpsc::{self, TryRecvError};
use std::time::Duration;

use gpui::{App, AppContext as _, Context, Entity};
use velopack::sources::GithubSource;
use velopack::{UpdateCheck, UpdateInfo, UpdateManager, VelopackAsset};

const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
const PROGRESS_INTERVAL: Duration = Duration::from_millis(120);

pub(crate) enum State {
    Checking,
    Current,
    CheckFailed,
    Available {
        update: Box<UpdateInfo>,
        failed: bool,
    },
    Downloading {
        version: String,
        percent: Option<u8>,
    },
    Ready {
        asset: VelopackAsset,
        failed: bool,
    },
    Restarting,
}

pub(crate) struct Updates {
    manager: UpdateManager,
    pub(crate) state: State,
}

impl Updates {
    pub(crate) fn start(cx: &mut App) -> Option<Entity<Self>> {
        let source = GithubSource::new(env!("CARGO_PKG_REPOSITORY"), None, false);
        let manager = UpdateManager::new(source, None, None).ok()?;
        Some(cx.new(|cx| {
            let mut updates = Self {
                manager,
                state: State::Current,
            };
            updates.check(cx);

            let timer = cx.background_executor().clone();
            cx.spawn(async move |updates, cx| {
                loop {
                    timer.timer(CHECK_INTERVAL).await;
                    if updates.update(cx, Self::check).is_err() {
                        break;
                    }
                }
            })
            .detach();
            updates
        }))
    }

    pub(crate) fn check(&mut self, cx: &mut Context<Self>) {
        if matches!(
            self.state,
            State::Checking | State::Downloading { .. } | State::Ready { .. } | State::Restarting
        ) {
            return;
        }
        self.state = State::Checking;
        cx.notify();

        let manager = self.manager.clone();
        let worker = cx.background_executor().spawn(async move {
            if let Some(asset) = manager.get_update_pending_restart() {
                return Ok::<_, velopack::Error>(State::Ready {
                    asset,
                    failed: false,
                });
            }
            match manager.check_for_updates()? {
                UpdateCheck::UpdateAvailable(update) => Ok(State::Available {
                    update,
                    failed: false,
                }),
                UpdateCheck::NoUpdateAvailable | UpdateCheck::RemoteIsEmpty => Ok(State::Current),
            }
        });
        cx.spawn(async move |updates, cx| {
            let state = match worker.await {
                Ok(state) => state,
                Err(error) => {
                    eprintln!("Could not check for a DisplayRig update: {error}");
                    State::CheckFailed
                }
            };
            let _ = updates.update(cx, |updates, cx| {
                updates.state = state;
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn download(&mut self, cx: &mut Context<Self>) {
        let State::Available { update, .. } = &self.state else {
            return;
        };
        let update = update.clone();
        self.state = State::Downloading {
            version: update.TargetFullRelease.Version.clone(),
            percent: None,
        };
        cx.notify();

        let (progress, reports) = mpsc::channel();
        let manager = self.manager.clone();
        let timer = cx.background_executor().clone();
        let worker = timer.spawn(async move {
            let result = manager.download_updates(&update, Some(progress));
            (update, result)
        });
        cx.spawn(async move |updates, cx| {
            loop {
                let mut latest = None;
                let finished = loop {
                    match reports.try_recv() {
                        Ok(percent) => latest = Some(percent.clamp(0, 100) as u8),
                        Err(TryRecvError::Empty) => break false,
                        Err(TryRecvError::Disconnected) => break true,
                    }
                };
                if finished {
                    break;
                }
                if let Some(latest) = latest {
                    let _ = updates.update(cx, |updates, cx| {
                        if let State::Downloading { percent, .. } = &mut updates.state
                            && *percent != Some(latest)
                        {
                            *percent = Some(latest);
                            cx.notify();
                        }
                    });
                }
                timer.timer(PROGRESS_INTERVAL).await;
            }
            let (update, result) = worker.await;
            let state = match result {
                Ok(()) => State::Ready {
                    asset: update.TargetFullRelease,
                    failed: false,
                },
                Err(error) => {
                    eprintln!("Could not download a DisplayRig update: {error}");
                    State::Available {
                        update,
                        failed: true,
                    }
                }
            };
            let _ = updates.update(cx, |updates, cx| {
                updates.state = state;
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn restart(&mut self, cx: &mut Context<Self>) {
        let State::Ready { asset, failed } = &mut self.state else {
            return;
        };
        match self.manager.wait_exit_then_apply_updates(
            &*asset,
            false,
            true,
            std::iter::empty::<&str>(),
        ) {
            Ok(()) => {
                self.state = State::Restarting;
                cx.notify();
                cx.quit();
            }
            Err(error) => {
                eprintln!("Could not apply a DisplayRig update: {error}");
                *failed = true;
                cx.notify();
            }
        }
    }
}
