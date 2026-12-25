use gpui::{
    Animation, AnimationExt, App, Bounds, Context, Div, FocusHandle, FontWeight, KeyBinding, Role,
    SharedString, Subscription, Task, TitlebarOptions, Window, WindowBounds, WindowOptions,
    WindowVisibility, actions, div, ease_in_out, img, prelude::*, px, size,
};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use sunrise_launcher::error::LauncherError;
use sunrise_launcher::links::{Places, point_to_sunrise};
use sunrise_launcher::setup::{Status, StatusMonitor, count_missing_features, is_installed};
use windows::Win32::UI::WindowsAndMessaging::{
    SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
};

use crate::actions::do_action;
use crate::assets::{Assets, BANNER, fonts};
use crate::components::{
    ButtonLook, avatar, button, checkbox, detail_row, error_notice, title_bar,
};
use crate::payload::core_hash;
use crate::summary::{APP_VERSION, Action, Dot, Summary, new_version, summarize};
use crate::theme;

const ACTIVE_REFRESH_EVERY: Duration = Duration::from_secs(5);
const INACTIVE_REFRESH_EVERY: Duration = Duration::from_secs(30);
const DOWNLOAD_PAGE: &str = "https://discord.com/download";

pub(crate) fn poll_interval(active: bool, visible: bool) -> Duration {
    if active && visible {
        ACTIVE_REFRESH_EVERY
    } else {
        INACTIVE_REFRESH_EVERY
    }
}

actions!(sunrise, [Tab, TabBack, Dismiss]);

pub struct SunriseWindow {
    places: Places,
    monitor: Arc<Mutex<StatusMonitor>>,
    core_hash: Option<String>,
    status: Option<Status>,
    missing_features: Option<usize>,
    busy: Option<Action>,
    error: Option<SharedString>,
    asks_uninstall: bool,
    delete_user_files: bool,
    window_active: bool,
    window_visible: bool,
    refresh_in_flight: bool,
    refresh_queued: bool,
    poll_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
    focus: FocusHandle,
}

pub fn show_window(asks_uninstall: bool) {
    gpui_platform::application()
        .with_assets(Assets)
        .run(move |cx: &mut App| {
            let _ = cx.text_system().add_fonts(fonts());
            cx.set_reduce_motion(prefers_less_motion());
            cx.bind_keys([
                KeyBinding::new("tab", Tab, None),
                KeyBinding::new("shift-tab", TabBack, None),
                KeyBinding::new("escape", Dismiss, None),
            ]);
            let window_size = size(theme::WINDOW_WIDTH, theme::WINDOW_HEIGHT);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    window_size,
                    cx,
                ))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Sunrise".into()),
                    appears_transparent: true,
                    ..Default::default()
                }),
                is_resizable: false,
                app_id: Some("Tensor.DiscordSunrise".to_owned()),
                ..Default::default()
            };
            cx.open_window(options, move |window, cx| {
                cx.new(|cx| SunriseWindow::new(asks_uninstall, window, cx))
            })
            .detach();
            cx.activate(true);
        });
}

fn prefers_less_motion() -> bool {
    let mut animates = 1i32;
    let read = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut animates).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    read.is_ok() && animates == 0
}

impl SunriseWindow {
    fn new(asks_uninstall: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let places = Places::find();
        let monitor = Arc::new(Mutex::new(StatusMonitor::new()));
        let window_active = window.is_window_active();
        let subscriptions = vec![
            cx.observe_window_activation(window, |this, window, cx| {
                this.on_window_activation(window.is_window_active(), cx);
            }),
            cx.observe_window_visibility(window, |this, visibility, window, cx| {
                this.on_window_visibility(visibility, window.is_window_active(), cx);
            }),
        ];
        Self::keep_status_fresh(places.clone(), cx);
        Self {
            places,
            monitor,
            core_hash: None,
            status: None,
            missing_features: None,
            busy: None,
            error: None,
            asks_uninstall,
            delete_user_files: false,
            window_active,
            window_visible: true,
            refresh_in_flight: false,
            refresh_queued: false,
            poll_task: None,
            _subscriptions: subscriptions,
            focus,
        }
    }

    fn keep_status_fresh(places: Places, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let links = places.clone();
            let hash = cx
                .background_spawn(async move {
                    if is_installed(&links) {
                        let _ = point_to_sunrise(&links);
                    }
                    core_hash()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.core_hash = hash;
                this.refresh_status_now(cx);
            });
        })
        .detach();
    }

    fn schedule_next_poll(&mut self, cx: &mut Context<Self>) {
        let delay = poll_interval(self.window_active, self.window_visible);
        self.poll_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |this, cx| this.refresh_status_now(cx));
        }));
    }

    fn refresh_status_now(&mut self, cx: &mut Context<Self>) {
        self.poll_task = None;
        if self.refresh_in_flight {
            self.refresh_queued = true;
            return;
        }
        self.refresh_in_flight = true;
        let places = self.places.clone();
        let monitor = self.monitor.clone();
        cx.spawn(async move |this, cx| {
            let status = cx
                .background_spawn(async move {
                    monitor
                        .lock()
                        .unwrap_or_else(|err| err.into_inner())
                        .poll(&places)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.refresh_in_flight = false;
                this.set_status(status, cx);
                if std::mem::take(&mut this.refresh_queued) {
                    this.refresh_status_now(cx);
                } else {
                    this.schedule_next_poll(cx);
                }
            });
        })
        .detach();
    }

    fn on_window_activation(&mut self, active: bool, cx: &mut Context<Self>) {
        let became_active = active && !self.window_active;
        self.window_active = active;
        if became_active {
            self.monitor
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .invalidate_negative_processes();
            self.refresh_status_now(cx);
        } else if !self.refresh_in_flight {
            self.schedule_next_poll(cx);
        }
    }

    fn on_window_visibility(
        &mut self,
        visibility: WindowVisibility,
        active: bool,
        cx: &mut Context<Self>,
    ) {
        let visible = matches!(visibility, WindowVisibility::Visible);
        let became_visible = visible && !self.window_visible;
        self.window_visible = visible;
        self.window_active = active;
        if became_visible && active {
            self.monitor
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .invalidate_negative_processes();
            self.refresh_status_now(cx);
        } else if !self.refresh_in_flight {
            self.schedule_next_poll(cx);
        }
    }

    fn set_status(&mut self, status: Status, cx: &mut Context<Self>) {
        if self.busy.is_some() || self.status.as_ref() == Some(&status) {
            return;
        }
        let build = |status: &Status| (status.discord_version.clone(), status.installed.clone());
        if self.status.as_ref().map(build) != Some(build(&status)) {
            self.check_features(cx);
        }
        self.status = Some(status);
        cx.notify();
    }

    fn check_features(&mut self, cx: &mut Context<Self>) {
        self.missing_features = None;
        let places = self.places.clone();
        cx.spawn(async move |this, cx| {
            let missing = cx
                .background_spawn(async move { count_missing_features(&places) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.missing_features = missing;
                cx.notify();
            });
        })
        .detach();
    }

    fn start(&mut self, action: Action, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        if action == Action::GetDiscord {
            cx.open_url(DOWNLOAD_PAGE);
            return;
        }
        self.busy = Some(action);
        self.error = None;
        self.asks_uninstall = false;
        cx.notify();

        let places = self.places.clone();
        let monitor = self.monitor.clone();
        let delete_user_files = self.delete_user_files;
        cx.spawn(async move |this, cx| {
            let (result, status) = cx
                .background_spawn(async move {
                    let result = do_action(action, &places, delete_user_files);
                    let mut monitor = monitor.lock().unwrap_or_else(|err| err.into_inner());
                    monitor.invalidate_processes();
                    let status = monitor.poll(&places);
                    (result, status)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.busy = None;
                this.delete_user_files = false;
                this.error = result.err().map(|err| {
                    let reason = match err {
                        LauncherError::Io(err) => err.to_string(),
                        err => err.to_string(),
                    };
                    format!("{} failed: {reason}", action.label()).into()
                });
                this.set_status(status, cx);
                if !this.refresh_in_flight {
                    this.schedule_next_poll(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn close_dialog(&mut self, cx: &mut Context<Self>) {
        self.asks_uninstall = false;
        self.delete_user_files = false;
        cx.notify();
    }

    fn header(&self, summary: Option<Summary>) -> Div {
        div()
            .flex()
            .flex_col()
            .px(theme::EDGE)
            .mt(-(theme::AVATAR_SIZE / 2. + theme::AVATAR_RING))
            .child(
                div()
                    .ml(-theme::AVATAR_RING)
                    .child(avatar(summary.map_or(Dot::Offline, |summary| summary.dot))),
            )
            .child(
                div()
                    .id("name")
                    .role(Role::Heading)
                    .aria_level(1)
                    .aria_label("Sunrise")
                    .mt_1()
                    .text_size(px(22.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme::text_strong())
                    .child("Sunrise"),
            )
            .child(
                div()
                    .id("status")
                    .role(Role::Status)
                    .aria_label(summary.map_or("", |summary| summary.text))
                    .h(px(22.))
                    .text_color(theme::text_subtle())
                    .children(summary.map(|summary| summary.text)),
            )
    }

    fn sunrise_version(&self, status: &Status) -> String {
        let Some(installed) = &status.installed else {
            return APP_VERSION.to_owned();
        };
        match new_version(status, self.core_hash.as_deref()) {
            Some(new) if new != installed.version => format!("{} → {new}", installed.version),
            _ => installed.version.clone(),
        }
    }

    fn details(&self, status: &Status) -> Div {
        let mut rows = Vec::new();
        if let Some(version) = &status.discord_version {
            rows.push(detail_row("Discord version", version.clone()));
        }
        rows.push(detail_row("Sunrise version", self.sunrise_version(status)));
        if status.discord_version.is_some() {
            let features: SharedString = match self.missing_features {
                None => "Checking".into(),
                Some(0) => "All available".into(),
                Some(missing) => format!("{missing} turned off").into(),
            };
            rows.push(detail_row("Features", features));
        }
        let mut panel = div()
            .flex()
            .flex_col()
            .mx(theme::EDGE)
            .rounded(theme::CORNER)
            .border_1()
            .border_color(theme::panel_border())
            .bg(theme::panel());
        for (index, row) in rows.into_iter().enumerate() {
            if index > 0 {
                panel = panel.child(div().h(px(1.)).mx_4().bg(theme::panel_border()));
            }
            panel = panel.child(row);
        }
        panel
    }

    fn buttons(&self, status: &Status, summary: Summary, cx: &mut Context<Self>) -> Div {
        let mut row = div().flex().gap_2().px(theme::EDGE).pb(theme::EDGE);
        if let Some(action) = self.busy.or(summary.action) {
            row = row.child(
                button(
                    "main-action",
                    action.label(),
                    ButtonLook::Primary,
                    self.busy.is_some(),
                )
                .flex_1()
                .on_click(cx.listener(move |this, _, _, cx| this.start(action, cx))),
            );
        }
        if status.installed.is_some() && self.busy.is_none() {
            row = row.child(
                button("uninstall", "Uninstall", ButtonLook::CriticalText, false).on_click(
                    cx.listener(|this, _, window, cx| {
                        this.asks_uninstall = true;
                        window.focus(&this.focus, cx);
                        cx.notify();
                    }),
                ),
            );
        }
        row
    }

    fn uninstall_dialog(&self, status: &Status, cx: &mut Context<Self>) -> impl IntoElement {
        let restarts = status.running.iter().any(|discord| discord.has_sunrise);
        let card = div()
            .id("uninstall-dialog")
            .role(Role::Dialog)
            .aria_label("Uninstall Sunrise?")
            .occlude()
            .flex()
            .flex_col()
            .gap_4()
            .w(px(376.))
            .p(theme::EDGE)
            .rounded(px(12.))
            .border_1()
            .border_color(theme::panel_border())
            .bg(theme::dialog())
            .child(
                div()
                    .text_size(px(20.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme::text_strong())
                    .child("Uninstall Sunrise?"),
            )
            .children(restarts.then(|| {
                div()
                    .text_color(theme::text_subtle())
                    .child("Discord will restart.")
            }))
            .child(
                checkbox(
                    "delete-user-files",
                    "Delete plugins, themes and settings",
                    self.delete_user_files,
                )
                .ml(px(-4.))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.delete_user_files = !this.delete_user_files;
                    cx.notify();
                })),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .mt_1()
                    .child(
                        button("cancel-uninstall", "Cancel", ButtonLook::Secondary, false)
                            .flex_1()
                            .on_click(cx.listener(|this, _, _, cx| this.close_dialog(cx))),
                    )
                    .child(
                        button(
                            "confirm-uninstall",
                            "Uninstall",
                            ButtonLook::Critical,
                            false,
                        )
                        .flex_1()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.start(Action::Uninstall, cx);
                        })),
                    ),
            );
        div()
            .id("dialog-scrim")
            .occlude()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme::scrim())
            .on_click(cx.listener(|this, _, _, cx| this.close_dialog(cx)))
            .child(card.on_click(|_, _, cx| cx.stop_propagation()))
            .with_animation(
                "dialog-in",
                Animation::new(Duration::from_millis(150)).with_easing(ease_in_out),
                |scrim, progress| scrim.opacity(progress),
            )
    }
}

impl Render for SunriseWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let status = self.status.clone();
        let summary = status
            .as_ref()
            .map(|status| summarize(status, self.core_hash.as_deref()));
        let dialog = status
            .as_ref()
            .filter(|status| self.asks_uninstall && status.installed.is_some())
            .map(|status| self.uninstall_dialog(status, cx).into_any_element());

        let mut page = div()
            .flex()
            .flex_col()
            .size_full()
            .child(img(BANNER).w_full().h(theme::BANNER_HEIGHT).flex_none())
            .child(self.header(summary));
        if let (Some(status), Some(summary)) = (&status, summary) {
            page = match self.error.clone() {
                Some(error) => page.child(error_notice(error).mt_4()),
                None => page.child(self.details(status).mt_4()),
            };
            page = page.child(div().flex_1());
            if dialog.is_none() {
                page = page.child(self.buttons(status, summary, cx));
            }
        }

        div()
            .id("sunrise")
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &Tab, window, cx| window.focus_next(cx)))
            .on_action(cx.listener(|_, _: &TabBack, window, cx| window.focus_prev(cx)))
            .on_action(cx.listener(|this, _: &Dismiss, _, cx| this.close_dialog(cx)))
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(theme::background())
            .font_family(theme::FONT)
            .text_size(px(15.))
            .text_color(theme::text())
            .child(page)
            .children(dialog)
            .child(title_bar())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poll_interval_adapts_to_window_focus_and_visibility() {
        assert_eq!(poll_interval(true, true), ACTIVE_REFRESH_EVERY);
        assert_eq!(poll_interval(false, true), INACTIVE_REFRESH_EVERY);
        assert_eq!(poll_interval(true, false), INACTIVE_REFRESH_EVERY);
        assert_eq!(poll_interval(false, false), INACTIVE_REFRESH_EVERY);

        let window_secs = 60;
        let baseline_wakeups = window_secs / 2;
        let unfocused_wakeups = window_secs / poll_interval(false, true).as_secs();
        assert!(
            unfocused_wakeups * 5 <= baseline_wakeups,
            "unfocused wakeups ({unfocused_wakeups}) must be at least 80% lower than baseline ({baseline_wakeups})"
        );
    }
}
