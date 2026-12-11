//! About / Updates update flow, the restart-into-update handoff, and the
//! scripted update smoke run.

use eframe::egui;
use std::time::Duration;
use std::time::Instant;

use crate::ui::sidebar::{AboutView, AppUpdateStatus};
use crate::updater::{UpdateConfig, UpdateService, UpdateState};

use super::{AppConfig, SnappyRefApp};

/// Minimum wall time between About / Updates update-check clicks. Discovery is
/// opportunistic; the manual button is a convenience, not a way to hammer the
/// manifest endpoint.
pub(super) const MANUAL_UPDATE_CHECK_THROTTLE: Duration = Duration::from_secs(60);

/// Locate the macOS `snappyref-updater` helper next to the running executable.
/// The helper ships inside the same `MacOS/` directory as the main `snappyref`
/// binary, so the stable lookup is by sibling path from `current_exe`.
#[cfg(not(target_os = "windows"))]
pub(super) fn snappyref_updater_path() -> Result<std::path::PathBuf, String> {
    let current_exe = std::env::current_exe().map_err(|error| format!("current_exe: {error}"))?;
    let parent = current_exe
        .parent()
        .ok_or_else(|| "current_exe has no parent directory".to_owned())?;
    Ok(parent.join("snappyref-updater"))
}

pub(super) fn restart_launch_args() -> Vec<String> {
    std::env::args()
        .skip(1)
        .filter(|argument| argument != "--update-smoke-install")
        .collect()
}

#[derive(Clone, Copy, Debug)]
pub(super) enum UpdateSmokePhase {
    WaitingForIdle,
    WaitingForAvailable,
    WaitingForReady,
    TriggeredRestart,
}

#[derive(Clone, Debug)]
pub(super) struct UpdateSmokeState {
    pub(super) phase: UpdateSmokePhase,
    pub(super) started_at: Instant,
    pub(super) timeout: Duration,
    pub(super) status_path: Option<std::path::PathBuf>,
}

impl UpdateSmokeState {
    pub(super) fn from_config(config: &AppConfig) -> Option<Self> {
        if !config.update_smoke_install {
            return None;
        }
        let timeout = std::env::var("SNAPPYREF_UPDATE_SMOKE_TIMEOUT_SECS")
            .ok()
            .and_then(|value| value.parse().ok())
            .map(Duration::from_secs)
            .unwrap_or_else(|| Duration::from_secs(300));
        Some(Self {
            phase: UpdateSmokePhase::WaitingForIdle,
            started_at: Instant::now(),
            timeout,
            status_path: config.update_smoke_status_path.clone(),
        })
    }

    fn phase_label(&self) -> &'static str {
        match self.phase {
            UpdateSmokePhase::WaitingForIdle => "waiting_for_idle",
            UpdateSmokePhase::WaitingForAvailable => "waiting_for_available",
            UpdateSmokePhase::WaitingForReady => "waiting_for_ready",
            UpdateSmokePhase::TriggeredRestart => "triggered_restart",
        }
    }
}

pub(super) enum UpdateFlowAction {
    None,
    RestartIntoUpdate,
    Status(String),
}

pub(super) struct UpdateFlow {
    service: UpdateService,
    user_flow_active: bool,
    smoke: Option<UpdateSmokeState>,
    /// Monotonic instant of the last update-check click. Used to throttle
    /// the About / Updates button to one invocation per minute
    /// independent of wall-clock noise. `None` until the first click.
    last_manual_check: Option<Instant>,
}

impl UpdateFlow {
    pub(super) fn new(config: UpdateConfig) -> Self {
        Self {
            service: UpdateService::new(config),
            user_flow_active: false,
            smoke: None,
            last_manual_check: None,
        }
    }

    pub(super) fn configure_smoke(&mut self, config: &AppConfig) {
        self.smoke = UpdateSmokeState::from_config(config);
    }

    pub(super) fn seed_last_check_completed_at(&mut self, timestamp: Option<u64>) {
        self.service.seed_last_check_completed_at(timestamp);
    }

    pub(super) fn tick(&mut self, ctx: &egui::Context, settled_idle: bool) -> UpdateFlowAction {
        self.service.tick(settled_idle);
        let smoke_action = self.drive_smoke(ctx, settled_idle);
        let user_action = self.drive_user_flow(ctx);
        let action = match smoke_action {
            UpdateFlowAction::None => user_action,
            other => other,
        };
        if let Some(wait) = self.service.time_until_next_check() {
            // Make sure we wake up at the next scheduled check; clamp to
            // a reasonable lower bound so we never hot-loop.
            ctx.request_repaint_after(wait.max(Duration::from_millis(250)));
        }
        action
    }

    /// What the About section shows, read from the updater.
    pub(super) fn about_view(&self) -> AboutView {
        let check_enabled = self
            .last_manual_check
            .is_none_or(|instant| instant.elapsed() >= MANUAL_UPDATE_CHECK_THROTTLE);
        let update = if self.service.check_in_flight() {
            AppUpdateStatus::Checking
        } else {
            match self.service.state().clone() {
                UpdateState::Hidden if self.service.latest_known() => AppUpdateStatus::UpToDate,
                UpdateState::Hidden => AppUpdateStatus::Unchecked,
                UpdateState::Available { release } => AppUpdateStatus::Available {
                    version: release.version,
                },
                UpdateState::Downloading { version, percent } => {
                    AppUpdateStatus::Downloading { version, percent }
                }
                UpdateState::Ready { version } if self.user_flow_active => {
                    AppUpdateStatus::Finishing { version }
                }
                UpdateState::Ready { version } => AppUpdateStatus::Ready { version },
                UpdateState::Failed {
                    version: Some(version),
                    reason,
                } => AppUpdateStatus::InstallFailed { version, reason },
                UpdateState::Failed { version: None, .. } => AppUpdateStatus::CheckFailed,
            }
        };
        AboutView {
            version: self.service.current_version().to_owned(),
            last_checked_unix_millis: self.service.last_check_completed_at(),
            check_enabled,
            update,
        }
    }

    /// Mirror the update service's most recent check timestamp into the
    /// persisted Workspace Settings so it survives across launches.
    /// Returns true when the value changed and the caller should persist.
    pub(super) fn sync_last_check_timestamp(&self, persisted: &mut Option<u64>) -> bool {
        let current = self.service.last_check_completed_at();
        if current != *persisted {
            *persisted = current;
            true
        } else {
            false
        }
    }

    pub(super) fn handle_action_click(&mut self, ctx: &egui::Context) -> UpdateFlowAction {
        match self.service.state().clone() {
            UpdateState::Available { .. } => {
                self.user_flow_active = true;
                self.service.start_install();
                ctx.request_repaint();
                UpdateFlowAction::None
            }
            UpdateState::Ready { .. } => {
                self.user_flow_active = true;
                UpdateFlowAction::RestartIntoUpdate
            }
            UpdateState::Downloading { .. } => UpdateFlowAction::None,
            UpdateState::Hidden | UpdateState::Failed { .. } => {
                self.request_manual_check(ctx);
                UpdateFlowAction::None
            }
        }
    }

    pub(super) fn begin_restart(
        &mut self,
        launch_args: Vec<String>,
    ) -> Option<crate::updater::descriptor::PendingUpdateDescriptor> {
        self.user_flow_active = false;
        self.service.pending_restart_descriptor(launch_args)
    }

    #[cfg(target_os = "windows")]
    pub(super) fn fail_smoke_if_active(
        &mut self,
        ctx: &egui::Context,
        reason: impl Into<String>,
    ) -> Option<String> {
        self.smoke.as_ref()?;
        Some(self.fail_smoke(ctx, reason))
    }

    #[cfg(test)]
    pub(super) fn state(&self) -> &UpdateState {
        self.service.state()
    }

    #[cfg(test)]
    pub(super) fn set_checked_state_for_test(&mut self, state: UpdateState, completed_at: u64) {
        self.service.set_checked_state_for_test(state, completed_at);
    }

    /// Process an About / Updates update check click. Throttled to one
    /// invocation per [`MANUAL_UPDATE_CHECK_THROTTLE`].
    fn request_manual_check(&mut self, ctx: &egui::Context) {
        if !self.service.check_in_flight() {
            let now = Instant::now();
            if let Some(last) = self.last_manual_check
                && now.duration_since(last) < MANUAL_UPDATE_CHECK_THROTTLE
            {
                return;
            }
            self.last_manual_check = Some(now);
            self.service.request_check_now();
        }
        ctx.request_repaint();
    }

    fn drive_user_flow(&mut self, ctx: &egui::Context) -> UpdateFlowAction {
        if !self.user_flow_active {
            return UpdateFlowAction::None;
        }
        match self.service.state().clone() {
            UpdateState::Ready { .. } => UpdateFlowAction::RestartIntoUpdate,
            UpdateState::Failed { .. } => {
                self.user_flow_active = false;
                UpdateFlowAction::None
            }
            UpdateState::Downloading { .. } => {
                ctx.request_repaint_after(Duration::from_millis(250));
                UpdateFlowAction::None
            }
            _ => UpdateFlowAction::None,
        }
    }

    fn write_smoke_status(&self, status: &str) {
        let Some(path) = self
            .smoke
            .as_ref()
            .and_then(|smoke| smoke.status_path.as_ref())
        else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(path, status);
    }

    fn fail_smoke(&mut self, ctx: &egui::Context, reason: impl Into<String>) -> String {
        let reason = reason.into();
        let status = format!("Update smoke failed: {reason}");
        self.write_smoke_status(&format!("failed:{reason}"));
        self.smoke = None;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        status
    }

    fn drive_smoke(&mut self, ctx: &egui::Context, settled_idle: bool) -> UpdateFlowAction {
        let Some(smoke) = self.smoke.as_ref() else {
            return UpdateFlowAction::None;
        };
        if smoke.started_at.elapsed() > smoke.timeout {
            let phase = smoke.phase_label();
            return UpdateFlowAction::Status(self.fail_smoke(ctx, format!("timeout in {phase}")));
        }

        match smoke.phase {
            UpdateSmokePhase::WaitingForIdle => {
                if !settled_idle {
                    ctx.request_repaint_after(Duration::from_millis(250));
                    return UpdateFlowAction::None;
                }
                self.write_smoke_status("checking");
                self.service.request_check_now();
                if let Some(smoke) = &mut self.smoke {
                    smoke.phase = UpdateSmokePhase::WaitingForAvailable;
                }
                ctx.request_repaint_after(Duration::from_millis(250));
                UpdateFlowAction::None
            }
            UpdateSmokePhase::WaitingForAvailable => match self.service.state().clone() {
                UpdateState::Available {
                    release: crate::updater::manifest::Manifest { version, .. },
                } => {
                    self.write_smoke_status(&format!("available:{version}"));
                    self.service.start_install();
                    if let Some(smoke) = &mut self.smoke {
                        smoke.phase = UpdateSmokePhase::WaitingForReady;
                    }
                    ctx.request_repaint_after(Duration::from_millis(250));
                    UpdateFlowAction::None
                }
                UpdateState::Ready { version } => {
                    self.write_smoke_status(&format!("triggered:{version}"));
                    if let Some(smoke) = &mut self.smoke {
                        smoke.phase = UpdateSmokePhase::TriggeredRestart;
                    }
                    UpdateFlowAction::RestartIntoUpdate
                }
                UpdateState::Failed { .. } => {
                    UpdateFlowAction::Status(self.fail_smoke(ctx, "update service failed"))
                }
                _ => {
                    ctx.request_repaint_after(Duration::from_millis(250));
                    UpdateFlowAction::None
                }
            },
            UpdateSmokePhase::WaitingForReady => match self.service.state().clone() {
                UpdateState::Ready { version } => {
                    self.write_smoke_status(&format!("triggered:{version}"));
                    if let Some(smoke) = &mut self.smoke {
                        smoke.phase = UpdateSmokePhase::TriggeredRestart;
                    }
                    UpdateFlowAction::RestartIntoUpdate
                }
                UpdateState::Failed { .. } => {
                    UpdateFlowAction::Status(self.fail_smoke(ctx, "update service failed"))
                }
                _ => {
                    ctx.request_repaint_after(Duration::from_millis(250));
                    UpdateFlowAction::None
                }
            },
            UpdateSmokePhase::TriggeredRestart => {
                ctx.request_repaint_after(Duration::from_millis(250));
                UpdateFlowAction::None
            }
        }
    }
}

impl SnappyRefApp {
    pub(super) fn handle_update_action_click(&mut self, ctx: &egui::Context) {
        let action = self.updates.handle_action_click(ctx);
        self.handle_update_flow_action(ctx, action);
    }

    pub(super) fn handle_update_flow_action(
        &mut self,
        ctx: &egui::Context,
        action: UpdateFlowAction,
    ) {
        match action {
            UpdateFlowAction::None => {}
            UpdateFlowAction::RestartIntoUpdate => self.trigger_restart_into_update(ctx),
            UpdateFlowAction::Status(status) => self.status = status,
        }
    }

    /// Drive the swap-and-relaunch flow when the user clicks Restart in
    /// Settings:
    ///
    /// 1. close any open update affordance.
    /// 2. save the User Session — the new app's first launch reads it back.
    /// 3. drop worker child processes (embedding helper, import worker)
    ///    so the swap is not racing live filesystem writers.
    /// 4. apply the staged update using the platform's swap path:
    ///    Windows launches a temporary self-replace runner; macOS writes
    ///    a pending-update descriptor and launches `snappyref-updater`.
    pub(super) fn trigger_restart_into_update(&mut self, ctx: &egui::Context) {
        let launch_args = restart_launch_args();
        let descriptor = self.updates.begin_restart(launch_args);

        // 2. Save the User Session so the new app can restore it.
        self.save_active_board_before_transition();

        // 3. Stop worker child processes. ImagePrepWorker's queue + thread
        // shutdown runs in its Drop impl; the embedding helper's stdin
        // child process is killed by EmbeddingHelperClient::drop, which
        // fires when the SearchController is dropped or rebuilt.
        self.import_worker = None;
        self.search.shutdown_helper_processes();

        // 4. Build + write the descriptor.
        let Some(descriptor) = descriptor else {
            self.status = "No staged update is ready to restart into".to_owned();
            return;
        };
        #[cfg(target_os = "windows")]
        {
            let descriptor_path =
                crate::updater::descriptor::default_path(&descriptor.install_root);
            if let Err(error) = crate::updater::windows_self_replace::apply_and_relaunch(
                &descriptor,
                &descriptor_path,
            ) {
                if let Some(status) = self
                    .updates
                    .fail_smoke_if_active(ctx, format!("apply failed: {error}"))
                {
                    self.status = status;
                    return;
                }
                self.status = format!("Failed to apply Windows update: {error}");
                return;
            }
            std::process::exit(0);
        }
        #[cfg(not(target_os = "windows"))]
        {
            let descriptor_path =
                crate::updater::descriptor::default_path(&descriptor.install_root);
            if let Err(error) = crate::updater::descriptor::write(&descriptor_path, &descriptor) {
                self.status = format!("Failed to write update descriptor: {error}");
                return;
            }

            // 5. Spawn the helper detached. argv[1] is the descriptor path.
            let helper_path = match snappyref_updater_path() {
                Ok(path) => path,
                Err(error) => {
                    self.status = format!("Failed to locate updater helper: {error}");
                    return;
                }
            };
            if let Err(error) = std::process::Command::new(&helper_path)
                .arg(&descriptor_path)
                .spawn()
            {
                self.status = format!("Failed to launch updater helper: {error}");
                return;
            }

            // 6. Tell egui to close — the helper polls our PID and starts the
            // swap as soon as we exit.
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}
