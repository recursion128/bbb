//! The server thread: the one owner of `ServerWorld`, ticking on its own OS
//! thread the way `MinecraftServer.runServer` does, so no tick waits for the
//! network and no accept waits for a tick.
//!
//! Everything reaches the world through its bounded mailbox; what leaves it is
//! handed to each connection's bounded command queue on the tokio runtime,
//! and the status the listener answers with is published after every tick
//! that changed it.

use std::{
    any::Any,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{
        mpsc::{self, Receiver, RecvTimeoutError, TryRecvError},
        Arc, Mutex, PoisonError,
    },
    time::{Duration, Instant},
};

use bbb_server_core::admin::{
    AdminListRevisions, AdmissionSnapshot, PersistedSettings, ALLOWLIST_FILE, IP_BANS_FILE,
    OPERATORS_FILE, PLAYER_BANS_FILE,
};
use bbb_server_core::mailbox::{WorldCommandReceiver, WorldCommandSender};
use bbb_server_core::world::{
    ReloadedDatapacks, SaveTrigger, ServerWorld, WorldCommand, WorldEvent, WorldRuntimeHooks,
};
use bbb_server_datapack::startup::DatapackStartup;
use bbb_server_net::ServerConnectionConfig;
use tokio::{runtime::Handle, sync::watch};
use uuid::Uuid;

use super::{
    connection_config, datapack_startup_options, load_allowlist_for_reload, save_io::SaveIo,
    write_admin_files, write_persisted_settings, AsyncRouteDispatcher, ConnectionStartup, Routes,
    ServerRuntimeError, StatusView, TickRequests, OUTBOUND_ROUTE_DRAIN_TIMEOUT,
};
use crate::{management::RuntimeGateway, panic_report, ServerOptions};

/// Persistence handle and last-written per-file admin revisions shared between
/// `WorldThread` and its synchronous `WorldRuntimeHooks` on `bbb-world`.
pub(super) struct RuntimeIoState {
    persistence: Option<SaveIo>,
    initial_list_revisions: AdminListRevisions,
    written_list_revisions: AdminListRevisions,
}

impl RuntimeIoState {
    pub(super) fn shared(
        persistence: Option<SaveIo>,
        initial_list_revisions: AdminListRevisions,
    ) -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self {
            persistence,
            initial_list_revisions,
            written_list_revisions: initial_list_revisions,
        }))
    }
}

fn dirty_admin_files(
    world: &ServerWorld,
    written: &mut AdminListRevisions,
) -> Vec<(&'static str, Vec<u8>)> {
    let current = world.admin_list_revisions();
    if current == *written {
        return Vec::new();
    }
    let documents = world.admin_documents();
    let mut dirty = Vec::new();
    if current.allowlist != written.allowlist {
        written.allowlist = current.allowlist;
        dirty.push((ALLOWLIST_FILE, documents.allowlist));
    }
    if current.operators != written.operators {
        written.operators = current.operators;
        dirty.push((OPERATORS_FILE, documents.operators));
    }
    if current.player_bans != written.player_bans {
        written.player_bans = current.player_bans;
        dirty.push((PLAYER_BANS_FILE, documents.player_bans));
    }
    if current.ip_bans != written.ip_bans {
        written.ip_bans = current.ip_bans;
        dirty.push((IP_BANS_FILE, documents.ip_bans));
    }
    dirty
}

struct JoinLimiterState {
    closed: bool,
    available: usize,
    in_flight: usize,
    target_budget: usize,
}

/// Per-tick token bucket throttling `WorldCommand::Join` admission before
/// joins enter the global world mailbox sequence, so login bursts never defer
/// unrelated online players or management commands and never hold mailbox
/// reservations while waiting.
///
/// Tracks `in_flight` joins acquired after the previous tick's mailbox drain
/// so `pending_joins + in_flight + available <= JOINS_PER_TICK` holds across
/// ticks even when permits are consumed mid-tick or returning-player reads
/// finish at the start of the next tick.
pub(super) struct JoinAdmissionLimiter {
    state: Mutex<JoinLimiterState>,
    notify: tokio::sync::Notify,
}

pub(super) struct JoinAdmissionToken<'a> {
    limiter: &'a JoinAdmissionLimiter,
    committed: bool,
}

impl JoinAdmissionToken<'_> {
    pub(super) fn commit(mut self) {
        self.committed = true;
    }
}

impl Drop for JoinAdmissionToken<'_> {
    fn drop(&mut self) {
        if !self.committed {
            self.limiter.release_unsent();
        }
    }
}

impl JoinAdmissionLimiter {
    pub(super) fn new() -> Self {
        Self {
            state: Mutex::new(JoinLimiterState {
                closed: false,
                available: JOINS_PER_TICK,
                in_flight: 0,
                target_budget: JOINS_PER_TICK,
            }),
            notify: tokio::sync::Notify::new(),
        }
    }

    pub(super) async fn acquire(&self) -> Option<JoinAdmissionToken<'_>> {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            // Register before inspecting the mutex so a concurrent refill or
            // close cannot slip between the check and `.await`.
            notified.as_mut().enable();
            {
                let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                if state.closed {
                    return None;
                }
                if state.available > 0 {
                    state.available -= 1;
                    state.in_flight += 1;
                    return Some(JoinAdmissionToken {
                        limiter: self,
                        committed: false,
                    });
                }
            }
            notified.await;
        }
    }

    fn release_unsent(&self) {
        let wake = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.in_flight = state.in_flight.saturating_sub(1);
            if !state.closed && state.in_flight + state.available < state.target_budget {
                state.available += 1;
                true
            } else {
                false
            }
        };
        if wake {
            self.notify.notify_one();
        }
    }

    pub(super) fn complete_tick(&self, drained_joins: usize, next_budget: usize) {
        let wake = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if state.closed {
                return;
            }
            let target = next_budget.min(JOINS_PER_TICK);
            state.target_budget = target;
            state.in_flight = state.in_flight.saturating_sub(drained_joins);
            let next_available = target.saturating_sub(state.in_flight);
            let grew = next_available > state.available;
            state.available = next_available;
            grew
        };
        if wake {
            self.notify.notify_waiters();
        }
    }

    pub(super) fn close(&self) {
        {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.closed = true;
            state.available = 0;
        }
        self.notify.notify_waiters();
    }
}

pub(super) struct WorldThread {
    pub(super) world: ServerWorld,
    pub(super) receiver: WorldCommandReceiver,
    pub(super) join_limiter: Arc<JoinAdmissionLimiter>,
    pub(super) commands: WorldCommandSender,
    pub(super) routes: Arc<Routes>,
    pub(super) route_dispatcher: AsyncRouteDispatcher,
    pub(super) gateway: Arc<RuntimeGateway>,
    pub(super) runtime_io: Arc<Mutex<RuntimeIoState>>,
    pub(super) options: ServerOptions,
    pub(super) status: watch::Sender<Arc<ServerConnectionConfig>>,
    /// What `status` was last built from.
    pub(super) published: StatusView,
    /// When `status` was last refreshed, so a stable roster above 12 players
    /// rotates its sample every 5 seconds (`MinecraftServer.java:203`, `:978`).
    pub(super) last_status_publish: Instant,
    pub(super) startup: ConnectionStartup,
    /// The login check the connections read, republished when what it reads
    /// changes: the lists, the allowlist switch, the capacity or the count.
    pub(super) admission: watch::Sender<Arc<AdmissionSnapshot>>,
    pub(super) admission_key: Option<(u64, u64, bool, i32, usize)>,
    /// Admin list revisions last announced to MCP resource subscribers.
    pub(super) published_list_revisions: AdminListRevisions,
    pub(super) published_allowlist_reload_revision: u64,
    /// The runtime's stop: a value or a dropped sender both end the loop.
    pub(super) stop: Receiver<()>,
    pub(super) network: Handle,
    /// Single in-flight off-thread datapack reload so overlapping `/datapack`
    /// and `/reload` commands execute strictly in order (`MinecraftServer.java:1531-1547`).
    pub(super) in_flight_reload: Option<Receiver<ReloadedDatapacks>>,
    #[cfg(test)]
    pub(super) test_panic_hook: Option<Arc<super::TestPanicHook>>,
}

struct TickLoopState {
    loop_epoch: Instant,
    next_tick_time_nanos: i64,
    last_overload_warning_nanos: i64,
    tick_health: TickHealth,
    settings_revision: (u64, i32),
    persisted: PersistedSettings,
    settings_changed: bool,
    last_sample_end: Instant,
    tick_samples: bool,
}

enum TickOutcome {
    Continue,
    Stop(Option<String>),
}

impl WorldThread {
    fn install_runtime_hooks(&mut self) {
        let save_io = Arc::clone(&self.runtime_io);
        let reload_io = Arc::clone(&self.runtime_io);
        let admin_dir = self.options.admin_dir.clone();
        self.world.install_runtime_hooks(WorldRuntimeHooks::new(
            move |world, flush| {
                let mut guard = save_io.lock().unwrap_or_else(PoisonError::into_inner);
                match guard.persistence.as_mut() {
                    Some(io) if io.has_world_storage() => {
                        io.save(world, SaveTrigger::Management, flush).is_ok()
                    }
                    _ => {
                        tracing::warn!(
                            event = "admin.save_skipped",
                            trigger = SaveTrigger::Management.as_str(),
                            reason = "ephemeral_world",
                        );
                        false
                    }
                }
            },
            move |world| {
                let directory = admin_dir.as_deref()?;
                {
                    let mut guard = reload_io.lock().unwrap_or_else(PoisonError::into_inner);
                    let current = world.admin_list_revisions();
                    if current.allowlist != guard.written_list_revisions.allowlist {
                        guard.written_list_revisions.allowlist = current.allowlist;
                        let allowlist = world.admin_documents().allowlist;
                        if let Some(io) = guard.persistence.as_ref() {
                            io.write_admin_files_async(vec![(ALLOWLIST_FILE, allowlist)]);
                        }
                    }
                    if let Some(io) = guard.persistence.as_ref() {
                        io.flush_admin_writes();
                    }
                }
                load_allowlist_for_reload(directory)
            },
        ));
    }

    pub(super) fn run(mut self) -> Result<(), ServerRuntimeError> {
        self.install_runtime_hooks();
        if self
            .runtime_io
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .persistence
            .as_ref()
            .is_some_and(SaveIo::has_world_storage)
        {
            self.world.enable_async_runtime_reads();
        }
        // `MinecraftServer.runServer` (MinecraftServer.java:722-752) does not
        // pace on a fixed period: each iteration takes the current
        // `nanosecondsPerTick` from the tick-rate manager, so `/tick rate`
        // moves the wall clock, and a running sprint collapses the wait to
        // zero. `nextTickTimeNanos` is measured from the moment the loop
        // starts, which is the same origin `Util.getNanos` gives vanilla.
        let loop_epoch = Instant::now();
        let mut state = TickLoopState {
            loop_epoch,
            next_tick_time_nanos: 0,
            last_overload_warning_nanos: 0,
            tick_health: TickHealth::default(),
            settings_revision: self.world.admin_settings_revision(),
            persisted: self.world.persisted_settings(),
            settings_changed: false,
            last_sample_end: loop_epoch,
            tick_samples: std::env::var("BBB_SERVER_TICK_SAMPLES").as_deref() == Ok("1"),
        };
        let mut refusal = None;
        loop {
            let scheduled = loop_epoch + nanos_duration(state.next_tick_time_nanos);
            let wait_started = Instant::now();
            match self
                .stop
                .recv_timeout(scheduled.saturating_duration_since(Instant::now()))
            {
                Err(RecvTimeoutError::Timeout) => {}
                Ok(()) | Err(RecvTimeoutError::Disconnected) => break,
            }
            match catch_unwind(AssertUnwindSafe(|| {
                self.step_tick(&mut state, scheduled, wait_started)
            })) {
                Ok(Ok(TickOutcome::Continue)) => {}
                Ok(Ok(TickOutcome::Stop(reason))) => {
                    refusal = reason;
                    break;
                }
                Ok(Err(error)) => return Err(error),
                Err(payload) => {
                    return Err(self.handle_tick_panic(
                        payload,
                        &mut state.persisted,
                        &mut state.settings_changed,
                    ));
                }
            }
        }

        if let Err(error) = self
            .commands
            .try_send(WorldCommand::Shutdown)
            .map_err(|error| ServerRuntimeError::WorldCommand(error.to_string()))
        {
            self.emergency_cleanup(&mut state.persisted, &mut state.settings_changed);
            return Err(error);
        }
        match catch_unwind(AssertUnwindSafe(|| self.tick())) {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => {
                self.emergency_cleanup(&mut state.persisted, &mut state.settings_changed);
                return Err(error);
            }
            Err(payload) => {
                return Err(self.handle_tick_panic(
                    payload,
                    &mut state.persisted,
                    &mut state.settings_changed,
                ));
            }
        }
        let final_settings = self.world.persisted_settings();
        if final_settings != state.persisted {
            state.persisted = final_settings;
            state.settings_changed = true;
        }
        // Release the hook clones before draining and closing `SaveIo`.
        self.world.clear_runtime_hooks();
        // Flush the final shutdown save and admin files before waiting on slow
        // client sockets so a stalled connection cannot block or delay persistence.
        let mut shutdown_save_error = None;
        let persistence = self
            .runtime_io
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .persistence
            .take();
        if let Some(mut io) = persistence {
            if io.has_world_storage() {
                if let Err(error) = io.save(&mut self.world, SaveTrigger::Shutdown, true) {
                    shutdown_save_error = Some(error);
                }
            }
            io.close(&mut self.world);
        }
        if let Some(directory) = &self.options.admin_dir {
            let dirty = {
                let mut guard = self
                    .runtime_io
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                // Re-write every list mutated during this run so any transient
                // async write error is retried on shutdown, without touching
                // files that were never modified in-process.
                let mut baseline = guard.initial_list_revisions;
                let files = dirty_admin_files(&self.world, &mut baseline);
                guard.written_list_revisions = baseline;
                files
            };
            if !dirty.is_empty() {
                write_admin_files(directory, &dirty);
            }
            if state.settings_changed {
                write_persisted_settings(directory, &state.persisted);
            }
        }
        self.route_dispatcher.finish_shutdown(
            &self.routes,
            &self.network,
            self.options.shutdown_timeout(),
        );
        // A caller still waiting is told the answer is not coming rather than
        // being left to time out against a server that has stopped ticking.
        self.gateway.abandon_pending();
        self.join_limiter.close();
        self.receiver.close();
        // The shutdown save can read a record of its own, and that one is
        // refused just the same.
        let refusal = refusal.or_else(|| {
            let message = self.world.storage_refusal()?;
            tracing::error!(event = "world.stopping_on_unsupported_data", %message);
            Some(message)
        });
        match (refusal, shutdown_save_error) {
            (Some(message), _) => Err(ServerRuntimeError::UnsupportedData(message)),
            (None, Some(error)) => Err(ServerRuntimeError::Persistence(error)),
            (None, None) => Ok(()),
        }
    }

    fn step_tick(
        &mut self,
        state: &mut TickLoopState,
        scheduled: Instant,
        wait_started: Instant,
    ) -> Result<TickOutcome, ServerRuntimeError> {
        let started = Instant::now();
        let started_nanos = elapsed_nanos(state.loop_epoch, started);
        // `MinecraftServer.java:728-733`: a sprinting server does not wait
        // at all, and the deadline restarts from now so the ticks it
        // skipped are not owed back afterwards.
        let sprinting = self.world.check_should_sprint_this_tick(started_nanos);
        let this_tick_nanos = if sprinting {
            state.next_tick_time_nanos = started_nanos;
            state.last_overload_warning_nanos = state.next_tick_time_nanos;
            0
        } else {
            let this_tick_nanos = self.world.tick_rate().nanoseconds_per_tick();
            // `:734-743`: falling behind is caught up by running ticks
            // back to back, and only a run that is both far behind and has
            // not warned recently gives up the backlog it accumulated.
            let behind_time_nanos = started_nanos - state.next_tick_time_nanos;
            if behind_time_nanos > OVERLOADED_THRESHOLD_NANOS + 20 * this_tick_nanos
                && state.next_tick_time_nanos - state.last_overload_warning_nanos
                    >= OVERLOADED_WARNING_INTERVAL_NANOS + 100 * this_tick_nanos
            {
                let ticks = behind_time_nanos / this_tick_nanos;
                tracing::warn!(
                    event = "world.overloaded",
                    behind_ms = behind_time_nanos / NANOSECONDS_PER_MILLISECOND,
                    behind_ticks = ticks,
                );
                state.next_tick_time_nanos += ticks * this_tick_nanos;
                state.last_overload_warning_nanos = state.next_tick_time_nanos;
            }
            this_tick_nanos
        };
        state.next_tick_time_nanos += this_tick_nanos;
        {
            let mut guard = self
                .runtime_io
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(io) = guard.persistence.as_mut() {
                io.complete_reads(&mut self.world);
            }
        }
        let requests = self.tick()?;
        {
            let mut guard = self
                .runtime_io
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(io) = guard.persistence.as_mut() {
                io.pump_reads(&mut self.world);
                if io.has_world_storage() {
                    io.pump_autosave(&mut self.world);
                    io.pump_pending_player_save(&mut self.world);
                    // An unload save waits for the next tick while an autosave
                    // snapshot or earlier detached save is still active.
                    if !self.world.has_pending_autosave_snapshot()
                        && io.idle(&mut self.world)
                        && self.world.needs_runtime_unload_save()
                        && (started.elapsed() < UNLOAD_TICK_BUDGET
                            || self.world.runtime_unload_backlog() > UNLOAD_BACKLOG)
                    {
                        io.save_unload_batch(&mut self.world, UNLOAD_BATCH);
                    }
                }
            }
        }
        // `MinecraftServer.java:988-994`: the world owns the ring `/tick
        // query` reports from, and this loop owns the clock that fills it.
        let tick_time = started.elapsed();
        let tick_time_nanos = i64::try_from(tick_time.as_nanos()).unwrap_or(i64::MAX);
        self.world.record_tick_time(tick_time_nanos);
        // `TpsDebugDimensions`: full, tick method, scheduled tasks, idle.
        // Every task of this loop runs inside the tick.
        let sample_end = Instant::now();
        let nanos = |duration: Duration| i64::try_from(duration.as_nanos()).unwrap_or(i64::MAX);
        self.world.log_tick_time_sample([
            nanos(sample_end.saturating_duration_since(state.last_sample_end)),
            tick_time_nanos,
            0,
            nanos(started.saturating_duration_since(wait_started)),
        ]);
        state.last_sample_end = sample_end;
        // `:761-765`: the sprint's own accounting closes after the wait,
        // which for a sprinting tick is not a wait at all.
        if sprinting {
            self.world
                .end_tick_work(elapsed_nanos(state.loop_epoch, Instant::now()));
        }
        state.tick_health.observe(
            started.saturating_duration_since(scheduled),
            tick_time,
            requests.processed_commands,
        );
        let routes = self
            .routes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len();
        if state.tick_samples {
            tracing::info!(
                event = "world.tick_sample",
                tick = requests.tick,
                tick_micros = tick_time.as_micros() as u64,
                connections = routes,
            );
        }
        state.tick_health.report(requests.tick, routes);
        self.gateway.observe_tick(requests.tick);
        // `DedicatedServerSettings.update` (`DedicatedServerSettings.java:23-26`):
        // a runtime change of a property is saved asynchronously for the next start.
        let settings_revision = self.world.admin_settings_revision();
        if settings_revision != state.settings_revision {
            state.settings_revision = settings_revision;
            let settings = self.world.persisted_settings();
            if settings != state.persisted {
                if self.options.admin_dir.is_some() {
                    let guard = self
                        .runtime_io
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    if let Some(io) = guard.persistence.as_ref() {
                        io.write_persisted_settings_async(settings.clone());
                    }
                }
                state.persisted = settings;
                state.settings_changed = true;
            }
        }
        // Explicit management saves run synchronously via `WorldRuntimeHooks`;
        // unattended autosaves and disconnect saves run here between ticks.
        if let Some((flush, trigger)) = requests.save {
            let mut guard = self
                .runtime_io
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            match guard.persistence.as_mut() {
                Some(io) if io.has_world_storage() => {
                    if matches!(trigger, SaveTrigger::Autosave) && !flush {
                        io.start_autosave(&mut self.world);
                    } else if matches!(trigger, SaveTrigger::PlayerAutosave) && !flush {
                        io.request_player_autosave(&mut self.world);
                    } else {
                        let _ = io.save(&mut self.world, trigger, flush);
                    }
                }
                _ => tracing::warn!(
                    event = "admin.save_skipped",
                    trigger = trigger.as_str(),
                    reason = "ephemeral_world",
                ),
            }
        }
        if requests.player_disconnect_save {
            let mut guard = self
                .runtime_io
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(io) = guard.persistence.as_mut() {
                if io.has_world_storage() {
                    io.request_departed_player_save(&mut self.world);
                }
            }
        }
        self.pump_datapack_reload();
        if requests.stop {
            tracing::info!(event = "admin.stop_requested");
            return Ok(TickOutcome::Stop(None));
        }
        if let Some(message) = self.world.storage_refusal() {
            tracing::error!(event = "world.stopping_on_unsupported_data", %message);
            return Ok(TickOutcome::Stop(Some(message)));
        }
        Ok(TickOutcome::Continue)
    }

    fn handle_tick_panic(
        &mut self,
        payload: Box<dyn Any + Send>,
        persisted: &mut PersistedSettings,
        settings_changed: &mut bool,
    ) -> ServerRuntimeError {
        let message = panic_report::panic_message(payload.as_ref()).to_string();
        if !panic_report::panic_report_installed() {
            emit_panicked_log(&message);
        }
        self.emergency_cleanup(persisted, settings_changed);
        ServerRuntimeError::WorldThread(format!("the world thread panicked: {message}"))
    }

    fn emergency_cleanup(
        &mut self,
        persisted: &mut PersistedSettings,
        settings_changed: &mut bool,
    ) {
        if let Err(secondary) = catch_unwind(AssertUnwindSafe(|| {
            self.gateway.abandon_pending();
        })) {
            tracing::error!(
                event = "world.emergency_cleanup_panicked",
                step = "abandon_gateway",
                message = panic_report::panic_message(secondary.as_ref()),
            );
        }
        if let Err(secondary) = catch_unwind(AssertUnwindSafe(|| {
            self.route_dispatcher.finish_shutdown(
                &self.routes,
                &self.network,
                self.options.shutdown_timeout(),
            );
        })) {
            tracing::error!(
                event = "world.emergency_cleanup_panicked",
                step = "finish_routes",
                message = panic_report::panic_message(secondary.as_ref()),
            );
        }
        self.world.clear_runtime_hooks();
        let persistence = self
            .runtime_io
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .persistence
            .take();
        if let Some(mut io) = persistence {
            if let Err(secondary) = catch_unwind(AssertUnwindSafe(|| {
                #[cfg(test)]
                if let Some(hook) = self.test_panic_hook.as_ref() {
                    if hook
                        .panic_on_emergency_save
                        .swap(false, std::sync::atomic::Ordering::AcqRel)
                    {
                        panic!("simulated emergency save panic");
                    }
                }
                if io.has_world_storage() {
                    tracing::warn!(event = "world.emergency_save_started");
                    let _ = io.save(&mut self.world, SaveTrigger::Shutdown, true);
                }
                io.close(&mut self.world);
            })) {
                tracing::error!(
                    event = "world.emergency_save_panicked",
                    message = panic_report::panic_message(secondary.as_ref()),
                );
            }
        }
        if let Err(secondary) = catch_unwind(AssertUnwindSafe(|| {
            let final_settings = self.world.persisted_settings();
            if final_settings != *persisted {
                *persisted = final_settings;
                *settings_changed = true;
            }
            if let Some(directory) = &self.options.admin_dir {
                let dirty = {
                    let mut guard = self
                        .runtime_io
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    let mut baseline = guard.initial_list_revisions;
                    let files = dirty_admin_files(&self.world, &mut baseline);
                    guard.written_list_revisions = baseline;
                    files
                };
                if !dirty.is_empty() {
                    write_admin_files(directory, &dirty);
                }
                if *settings_changed {
                    write_persisted_settings(directory, persisted);
                }
            }
        })) {
            tracing::error!(
                event = "world.emergency_cleanup_panicked",
                step = "admin_flush",
                message = panic_report::panic_message(secondary.as_ref()),
            );
        }
        self.join_limiter.close();
        self.receiver.close();
    }

    fn tick(&mut self) -> Result<TickRequests, ServerRuntimeError> {
        let mut events = self.poll_datapack_reload();
        let commands = self.receiver.drain();
        let mut drained_joins = 0usize;
        for envelope in &commands {
            match *envelope.command() {
                WorldCommand::Join { .. } => drained_joins += 1,
                WorldCommand::Disconnect { connection_id } => {
                    self.world.cancel_pending_join(connection_id);
                }
                _ => {}
            }
        }
        let result = self.world.tick(commands);
        let next_join_budget = JOINS_PER_TICK.saturating_sub(self.world.pending_join_count());
        self.join_limiter
            .complete_tick(drained_joins, next_join_budget);
        #[cfg(test)]
        if let Some(hook) = self.test_panic_hook.as_ref() {
            if hook
                .panic_on_tick
                .swap(false, std::sync::atomic::Ordering::AcqRel)
            {
                panic!("simulated world tick panic");
            }
        }
        let processed_commands = result.processed_commands;
        events.extend(result.events);
        let outgoing_events = events.len();
        let online_players = result.online_player_count;
        let mut requests = TickRequests {
            tick: result.tick,
            processed_commands,
            ..TickRequests::default()
        };
        // Queue modified admin list files onto `bbb-save-write` before
        // publishing command/MCP outcomes so the write is ordered ahead of any
        // subsequent external follow-up without stalling the world thread.
        if self.options.admin_dir.is_some() {
            let mut guard = self
                .runtime_io
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let dirty = dirty_admin_files(&self.world, &mut guard.written_list_revisions);
            if !dirty.is_empty() {
                if let Some(io) = guard.persistence.as_ref() {
                    io.write_admin_files_async(dirty);
                }
            }
        }
        self.publish_admin_list_changes(&events);
        self.publish_status(result.online_players, online_players, Instant::now());
        self.route_dispatcher.dispatch(
            events,
            super::RouteDispatchEnv {
                routes: &self.routes,
                compression_threshold: self.options.compression_threshold(),
                content_registry: self.startup.plugins.content_registry(),
                gateway: &self.gateway,
                network: &self.network,
                drain_timeout: OUTBOUND_ROUTE_DRAIN_TIMEOUT,
            },
            &mut requests,
        );
        tracing::trace!(
            event = "world.tick",
            tick = result.tick,
            processed_commands,
            outgoing_events,
            online_players,
        );
        Ok(requests)
    }

    /// Notifies MCP subscribers when an in-game command or disk reload changed
    /// an admin list without producing a management tool outcome for that URI.
    fn publish_admin_list_changes(&mut self, events: &[WorldEvent]) {
        let current = self.world.admin_list_revisions();
        let current_allowlist_reload = self.world.allowlist_reload_revision();
        let mut changed = Vec::new();
        if current.allowlist != self.published_list_revisions.allowlist
            || current_allowlist_reload != self.published_allowlist_reload_revision
        {
            changed.push("bbb://server/allowlist");
        }
        if current.player_bans != self.published_list_revisions.player_bans {
            changed.push("bbb://server/bans");
        }
        if current.ip_bans != self.published_list_revisions.ip_bans {
            changed.push("bbb://server/ip_bans");
        }
        if current.operators != self.published_list_revisions.operators {
            changed.push("bbb://server/operators");
        }
        self.published_list_revisions = current;
        self.published_allowlist_reload_revision = current_allowlist_reload;
        if changed.is_empty() {
            return;
        }
        let mut mcp_notified = Vec::new();
        for event in events {
            if let WorldEvent::Admin(outcome) = event {
                if outcome.result.is_ok() && crate::management::is_mutation(outcome.action) {
                    mcp_notified.extend(bbb_server_admin::resources_changed_by(outcome.action));
                }
            }
        }
        changed.retain(|uri| !mcp_notified.contains(uri));
        if !changed.is_empty() {
            if !mcp_notified.contains(&"bbb://server/diagnostics") {
                changed.push("bbb://server/diagnostics");
            }
            self.gateway.publish_resource_changes(&changed);
        }
    }

    /// Publishes the status the listener answers with before any of the
    /// tick's events leave, so a caller told its settings change applied
    /// already connects to the changed status.
    fn publish_status(
        &mut self,
        online_players: Option<Vec<(Uuid, String)>>,
        online_count: usize,
        now: Instant,
    ) {
        let settings = self.world.admin_settings();
        let admission_key = Some((
            self.world.admin_list_revision(),
            self.world.allowlist_reload_revision(),
            settings.use_allowlist,
            settings.max_players,
            online_count,
        ));
        if admission_key != self.admission_key {
            self.admission_key = admission_key;
            self.admission
                .send_replace(Arc::new(self.world.admission_snapshot()));
        }
        let settings_changed = !self.published.matches_settings(settings);
        let players_changed = if let Some(players) = online_players {
            let formatted: Vec<(String, String)> = players
                .into_iter()
                .map(|(uuid, name)| (uuid.to_string(), name))
                .collect();
            if formatted != self.published.players {
                self.published.players = formatted;
                self.gateway.publish_player_list_change();
                true
            } else {
                false
            }
        } else {
            false
        };
        if settings_changed {
            self.published.apply_settings(settings);
        }
        let registries = self.world.synchronized_registries();
        let current_status_changed = {
            let current = self.status.borrow();
            !Arc::ptr_eq(&current.registries, &registries.published_shared())
                || !Arc::ptr_eq(&current.tags, &registries.published_tags_shared())
        };
        let sample_expired = self.published.players.len() > StatusView::MAX_SAMPLE
            && !self.published.hide_online_players
            && now.saturating_duration_since(self.last_status_publish)
                >= STATUS_SAMPLE_REFRESH_INTERVAL;
        if settings_changed || players_changed || current_status_changed || sample_expired {
            self.last_status_publish = now;
            self.status.send_replace(connection_config(
                &self.published,
                self.options.compression_threshold(),
                Some(registries),
                &self.startup,
            ));
        }
    }

    fn poll_datapack_reload(&mut self) -> Vec<WorldEvent> {
        let Some(rx) = self.in_flight_reload.take() else {
            return Vec::new();
        };
        let startup = match rx.try_recv() {
            Ok(startup) => startup,
            Err(TryRecvError::Empty) => {
                self.in_flight_reload = Some(rx);
                return Vec::new();
            }
            Err(TryRecvError::Disconnected) => {
                tracing::error!(
                    event = "world.datapack_reload_failed",
                    error = "datapack reload worker terminated unexpectedly",
                );
                ReloadedDatapacks::Failed(
                    "datapack reload worker terminated unexpectedly".to_string(),
                )
            }
        };
        let mut events = Vec::new();
        let _ = self.world.apply_reloaded_datapacks(startup, &mut events);
        events
    }

    /// `MinecraftServer.reloadResources` builds the new generation off the
    /// server thread and installs it on it. Reloads run strictly one at a time
    /// in command order, computing each `/datapack enable|disable` selection
    /// against the latest committed generation (`MinecraftServer.java:1531-1547`).
    fn pump_datapack_reload(&mut self) {
        if self.in_flight_reload.is_some() {
            return;
        }
        let Some(selected) = self.world.take_next_datapack_reload_target() else {
            return;
        };
        tracing::info!(event = "world.datapack_reload_requested");
        let startup_options = {
            let guard = self
                .runtime_io
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            datapack_startup_options(
                &self.options,
                guard
                    .persistence
                    .as_ref()
                    .and_then(SaveIo::candidate)
                    .map(|candidate| &candidate.level),
            )
        };
        let previous = self
            .world
            .datapacks_shared()
            .expect("runtime worlds always own the startup datapack generation");
        let (done_tx, done_rx) = mpsc::sync_channel(1);
        self.network.spawn_blocking(move || {
            // `MinecraftServer.reloadResources` opens exactly the ids it was
            // handed (`MinecraftServer.java:1505-1508`); only `/reload` builds
            // its list by re-discovering.
            let built = match &selected {
                Some(ids) => {
                    DatapackStartup::reload_with_selected_ids(&startup_options, ids, &previous)
                }
                None => DatapackStartup::reload_with_data_packs(
                    &startup_options,
                    previous.selection.data_packs(),
                    &previous,
                ),
            };
            let startup = match built {
                Ok(startup) => {
                    for warning in startup.warnings() {
                        tracing::warn!(event = "world.datapack_warning", message = %warning);
                    }
                    tracing::info!(
                        event = "world.datapacks_reloaded",
                        packs = ?startup.selection.ordered_ids,
                    );
                    ReloadedDatapacks::Built(Arc::new(startup))
                }
                Err(error) => {
                    tracing::error!(event = "world.datapack_reload_failed", %error);
                    ReloadedDatapacks::Failed(error.to_string())
                }
            };
            let _ = done_tx.send(startup);
        });
        self.in_flight_reload = Some(done_rx);
    }
}

/// `MinecraftServer.STATUS_EXPIRE_TIME_NANOS` (`MinecraftServer.java:203`,
/// `:978`): rebuild the status player sample every five seconds.
const STATUS_SAMPLE_REFRESH_INTERVAL: Duration = Duration::from_secs(5);

/// The joins one tick admits; a login burst spreads over the following
/// ticks instead of stalling one.
const JOINS_PER_TICK: usize = 3;

/// The columns one tick's unload save writes; a mass logout unloads its
/// area over the following ticks instead of in one.
const UNLOAD_BATCH: usize = 8;

/// How much of the tick may be gone before an unload save starts; vanilla
/// drains its unload queue only while the tick has time
/// (`ChunkMap.processUnloads`, `ChunkMap.java:485-491`).
const UNLOAD_TICK_BUDGET: Duration = Duration::from_millis(20);

/// The backlog past which unloads proceed without spare time, so a server
/// that never has any still drains them (`ChunkMap.java:485`).
const UNLOAD_BACKLOG: usize = 2000;

/// How many ticks the rolling window keeps, which is vanilla's
/// (`MinecraftServer.tickTimesNanos` :249). The window is what makes a sample
/// mean something: one slow tick is a scheduler, a hundred of them is a server.
const TICK_TIME_SAMPLES: usize = 100;

/// The tick loop's own health, sampled the way vanilla samples it and written
/// to the log once per window.
///
/// There is no management method for this and there must not be: the projection
/// is one-to-one with vanilla's RPC surface, which has none. It is a diagnostic
/// the process publishes about itself, and the release soak run is what reads
/// it back.
#[derive(Debug)]
struct TickHealth {
    /// How long each of the last `TICK_TIME_SAMPLES` ticks took to run.
    times_nanos: [u64; TICK_TIME_SAMPLES],
    /// How late each of them was against the deadline it was scheduled for.
    /// This is vanilla's `behindTimeNanos` (`MinecraftServer` :734): the loop
    /// falling behind shows up here before it shows up in a tick's own cost.
    behind_nanos: [u64; TICK_TIME_SAMPLES],
    /// What each of them drained from the world mailbox.
    processed: [usize; TICK_TIME_SAMPLES],
    observed: usize,
}

impl Default for TickHealth {
    fn default() -> Self {
        Self {
            times_nanos: [0; TICK_TIME_SAMPLES],
            behind_nanos: [0; TICK_TIME_SAMPLES],
            processed: [0; TICK_TIME_SAMPLES],
            observed: 0,
        }
    }
}

impl TickHealth {
    fn observe(&mut self, behind: Duration, elapsed: Duration, processed: usize) {
        let index = self.observed % TICK_TIME_SAMPLES;
        self.times_nanos[index] = u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX);
        self.behind_nanos[index] = u64::try_from(behind.as_nanos()).unwrap_or(u64::MAX);
        self.processed[index] = processed;
        self.observed += 1;
    }

    /// Writes one sample per full window, so a soak run reads a series rather
    /// than a number and a log stays readable at twenty ticks a second.
    fn report(&self, tick: u64, connections: usize) {
        if self.observed == 0 || !self.observed.is_multiple_of(TICK_TIME_SAMPLES) {
            return;
        }
        let mut window = self.times_nanos;
        window.sort_unstable();
        let total: u128 = window.iter().map(|nanos| u128::from(*nanos)).sum();
        let mut histogram = [0_u32; TICK_HISTOGRAM_MILLIS.len() + 1];
        for &nanos in &window {
            let bucket = TICK_HISTOGRAM_MILLIS.partition_point(|&edge| nanos >= edge * 1_000_000);
            histogram[bucket] += 1;
        }
        let histogram = histogram
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        tracing::info!(
            event = "world.tick_health",
            tick,
            samples = TICK_TIME_SAMPLES,
            mean_tick_micros = (total / TICK_TIME_SAMPLES as u128) as u64 / 1_000,
            max_tick_micros = window[TICK_TIME_SAMPLES - 1] / 1_000,
            p99_tick_micros = window[TICK_TIME_SAMPLES * 99 / 100 - 1] / 1_000,
            tick_histogram_millis = %histogram,
            max_behind_micros = self.behind_nanos.iter().copied().max().unwrap_or_default() / 1_000,
            max_queue_depth = self.processed.iter().copied().max().unwrap_or_default(),
            connections,
        );
    }
}

/// Lower bucket edges of `tick_histogram_millis`: bucket `i` counts ticks in
/// `[edge[i-1], edge[i])`, the last one everything from 1000 ms up, so a reader
/// can add windows and take a percentile over any span of them.
const TICK_HISTOGRAM_MILLIS: [u64; 10] = [5, 10, 20, 30, 40, 50, 100, 250, 500, 1000];

/// `TimeUtil.NANOSECONDS_PER_MILLISECOND`.
const NANOSECONDS_PER_MILLISECOND: i64 = 1_000_000;

/// `MinecraftServer.OVERLOADED_THRESHOLD_NANOS` (MinecraftServer.java:199):
/// one second of arrears at the default rate.
const OVERLOADED_THRESHOLD_NANOS: i64 = 20 * 1_000_000_000 / 20;

/// `MinecraftServer.OVERLOADED_WARNING_INTERVAL_NANOS`
/// (MinecraftServer.java:201).
const OVERLOADED_WARNING_INTERVAL_NANOS: i64 = 10 * 1_000_000_000;

/// The loop's own reading of `Util.getNanos`, taken against the instant the
/// loop started so the difference is what vanilla's absolute nanoseconds mean.
fn elapsed_nanos(epoch: Instant, at: Instant) -> i64 {
    i64::try_from(at.saturating_duration_since(epoch).as_nanos()).unwrap_or(i64::MAX)
}

fn emit_panicked_log(message: &str) {
    tracing::error!(
        event = "server.panicked",
        message = %message,
        thread = std::thread::current().name(),
    );
}

/// The inverse, for turning a deadline back into something to sleep until. A
/// deadline can only be non-negative here: it starts at zero and every arm
/// that moves it adds either a positive period or the current elapsed time.
fn nanos_duration(nanos: i64) -> Duration {
    Duration::from_nanos(u64::try_from(nanos).unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use tracing::Subscriber;

    #[derive(Default)]
    struct CapturePanicked(Arc<Mutex<Vec<(String, String)>>>);

    struct FieldVisitor(Option<String>, Option<String>);

    impl tracing::field::Visit for FieldVisitor {
        fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
            match field.name() {
                "event" => self.0 = Some(value.to_string()),
                "message" => self.1 = Some(value.to_string()),
                _ => {}
            }
        }

        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            if field.name() == "message" && self.1.is_none() {
                self.1 = Some(format!("{value:?}"));
            }
        }
    }

    impl Subscriber for CapturePanicked {
        fn enabled(&self, _metadata: &tracing::Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }
        fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}
        fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}
        fn event(&self, event: &tracing::Event<'_>) {
            let mut visitor = FieldVisitor(None, None);
            event.record(&mut visitor);
            if let (Some(ev), Some(msg)) = (visitor.0, visitor.1) {
                self.0.lock().unwrap().push((ev, msg));
            }
        }
        fn enter(&self, _span: &tracing::span::Id) {}
        fn exit(&self, _span: &tracing::span::Id) {}
    }

    #[test]
    fn emits_structured_server_panicked_event() {
        let captured = Arc::new(Mutex::new(Vec::new()));
        let subscriber = CapturePanicked(Arc::clone(&captured));
        tracing::subscriber::with_default(subscriber, || {
            super::emit_panicked_log("boom in tick");
        });
        let events = captured.lock().unwrap();
        assert_eq!(
            events.as_slice(),
            &[("server.panicked".to_string(), "boom in tick".to_string())]
        );
    }

    #[tokio::test]
    async fn join_limiter_throttles_bursts_without_delaying_online_or_admin_commands() {
        use std::sync::Arc;
        use std::time::Duration;
        use bbb_protocol::packets::{ClientInformation, GameProfile};
        use bbb_server_core::admin::{AdminEnvelope, AdminRequest, AdminScope};
        use bbb_server_core::connection::ConnectionId;
        use bbb_server_core::mailbox::{world_command_mailbox, WorldMailboxLimits};
        use bbb_server_core::world::{JoinContext, ServerWorld, ServerWorldConfig, WorldCommand};

        let limiter = Arc::new(super::JoinAdmissionLimiter::new());
        let (sender, receiver) = world_command_mailbox(WorldMailboxLimits::default()).unwrap();
        let mut world = ServerWorld::new(ServerWorldConfig::default()).unwrap();

        let mut join_tasks = Vec::new();
        for id in 1..=6_u64 {
            let limiter = Arc::clone(&limiter);
            let sender = sender.clone();
            join_tasks.push(tokio::spawn(async move {
                let token = limiter.acquire().await.expect("limiter stays open");
                sender
                    .send(WorldCommand::Join {
                        connection_id: ConnectionId(id),
                        profile: GameProfile {
                            uuid: uuid::Uuid::from_u128(id as u128),
                            name: format!("p{id}"),
                            properties: Vec::new(),
                        },
                        client_information: ClientInformation::default(),
                        context: JoinContext::default(),
                    })
                    .await
                    .unwrap();
                token.commit();
                sender
                    .send(WorldCommand::PlayPacket {
                        connection_id: ConnectionId(id),
                        packet_id: 1,
                        payload: vec![id as u8],
                    })
                    .await
                    .unwrap();
            }));
        }

        // Simulate tick 1 draining 0 joins while 3 joins acquire permits mid-tick
        // (joins #4..#6 remain throttled).
        tokio::time::timeout(Duration::from_secs(2), async {
            while join_tasks.iter().filter(|task| task.is_finished()).count() < 3 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        tokio::task::yield_now().await;
        assert_eq!(
            join_tasks.iter().filter(|task| task.is_finished()).count(),
            3
        );

        // End of tick 1 drained 0 joins: refill must account for the 3 in-flight
        // joins already in the mailbox and MUST NOT admit joins #4..#6.
        limiter.complete_tick(0, super::JOINS_PER_TICK);
        tokio::task::yield_now().await;
        assert_eq!(
            join_tasks.iter().filter(|task| task.is_finished()).count(),
            3
        );

        // Unrelated online player packet and admin request enter and execute on tick 2
        // alongside the 3 admitted joins without being delayed.
        sender
            .try_send(WorldCommand::PlayPacket {
                connection_id: ConnectionId(99),
                packet_id: 2,
                payload: vec![2],
            })
            .unwrap();
        sender
            .try_send(WorldCommand::Admin {
                envelope: AdminEnvelope {
                    operation_id: 7,
                    request_id: "r7".to_string(),
                    principal: "op".to_string(),
                    scope: AdminScope::Read,
                    deadline_tick: 100,
                    now: 0,
                },
                request: AdminRequest::Diagnostics,
            })
            .unwrap();

        let tick2_commands = receiver.drain();
        let tick2_joins = tick2_commands
            .iter()
            .filter(|env| matches!(env.command(), WorldCommand::Join { .. }))
            .count();
        assert_eq!(tick2_joins, 3);
        assert_eq!(tick2_commands.len(), 8); // 3*(Join + PlayPacket) + online PlayPacket + Admin
        let tick2 = world.tick(tick2_commands);
        assert_eq!(tick2.online_player_count, 3);
        assert!(tick2
            .events
            .iter()
            .any(|event| matches!(event, bbb_server_core::world::WorldEvent::Admin(_))));

        // Reserve 2 slots for staged returning-player joins: only 1 of the remaining 3
        // joins is admitted for tick 3.
        limiter.complete_tick(tick2_joins, super::JOINS_PER_TICK - 2);
        tokio::time::timeout(Duration::from_secs(2), async {
            while join_tasks.iter().filter(|task| task.is_finished()).count() < 4 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        tokio::task::yield_now().await;
        assert_eq!(
            join_tasks.iter().filter(|task| task.is_finished()).count(),
            4
        );

        let tick3_commands = receiver.drain();
        let tick3_joins = tick3_commands
            .iter()
            .filter(|env| matches!(env.command(), WorldCommand::Join { .. }))
            .count();
        assert_eq!(tick3_joins, 1);
        let tick3 = world.tick(tick3_commands);
        assert_eq!(tick3.online_player_count, 4);

        // Once returning-player joins finish, full budget admits the remaining 2 joins.
        limiter.complete_tick(tick3_joins, super::JOINS_PER_TICK);
        for task in join_tasks {
            tokio::time::timeout(Duration::from_secs(2), task)
                .await
                .unwrap()
                .unwrap();
        }
        let tick4_commands = receiver.drain();
        let tick4_joins = tick4_commands
            .iter()
            .filter(|env| matches!(env.command(), WorldCommand::Join { .. }))
            .count();
        assert_eq!(tick4_joins, 2);
        let tick4 = world.tick(tick4_commands);
        assert_eq!(tick4.online_player_count, 6);
    }
}
