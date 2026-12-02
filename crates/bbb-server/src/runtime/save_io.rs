//! Split save reader and writer threads and the world-thread half that feeds them.
//!
//! Reads run on a dedicated `bbb-save-read` thread so chunk loads never queue
//! behind autosaves or admin JSON writes on `bbb-save-write`. Only one save
//! write request is in flight on `bbb-save-write` at a time, preserving write
//! ordering; both `Autosave` and `ChunkUnload` run detached with epoch-tracked
//! completion acknowledgements, while explicit `Management` and `Shutdown`
//! saves settle in-flight reads and wait for completion.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{
    mpsc::{self, Receiver, Sender},
    Arc,
};
use std::thread::JoinHandle;

use bbb_server_core::admin::PersistedSettings;
use bbb_server_core::world::{
    materialize_deferred_chunks, materialize_deferred_entity_chunks, DeferredChunkWrite,
    DeferredEntityChunkWrite, DetachedUnloadBatch, SaveTrigger, ServerWorld,
};
use bbb_server_persistence::world_storage::Java26RuntimeColumn;
use bbb_server_persistence::{
    Java26LevelKey, Java26LoadedEntityChunk, Java26MapSavedData, Java26PlayerAdvancements,
    Java26PlayerData, Java26PlayerSaveRequest, Java26SaveRequest, Java26WorldCandidate,
    Java26WorldStorage, PlayerDataSource, RegionCompression,
};
use bbb_server_types::save::{SaveError, SaveResult};
use bbb_server_types::stats::ServerStatsCounter;
use uuid::Uuid;

use super::{epoch_millis, region_timestamp, write_admin_files, write_persisted_settings};

/// Maximum dirty columns serialized into a detached autosave per server tick.
const AUTOSAVE_COLUMNS_PER_TICK: usize = 16;

enum SaveJobPayload {
    World {
        request: Box<Java26SaveRequest>,
        deferred_chunks: Vec<DeferredChunkWrite>,
        deferred_entities: Vec<DeferredEntityChunkWrite>,
        unload_batch: Option<DetachedUnloadBatch>,
    },
    Players(Java26PlayerSaveRequest),
}

struct SaveJob {
    epoch: u64,
    payload: SaveJobPayload,
    departed_epochs: Vec<(Uuid, u64)>,
    trigger: SaveTrigger,
    flush: bool,
    last_played: i64,
    region_timestamp: u32,
    result: SaveResult<()>,
}

type ChunkKey = (i32, i32);

enum WriteJob {
    Save(Box<SaveJob>),
    AdminFiles(Vec<(&'static str, Vec<u8>)>),
    AdminSettings(PersistedSettings),
    Sync(Sender<()>),
    #[cfg(test)]
    PauseForTest(Receiver<()>),
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum RecordRead {
    Column(Java26LevelKey, ChunkKey),
    Entities(Java26LevelKey, ChunkKey),
    PlayerData(Uuid),
    PlayerStats(Uuid),
    PlayerAdvancements(Uuid),
    Map(i32),
}

enum RecordReadResult {
    Column(
        Java26LevelKey,
        ChunkKey,
        SaveResult<Box<Java26RuntimeColumn>>,
    ),
    Entities(
        Java26LevelKey,
        ChunkKey,
        SaveResult<Option<Java26LoadedEntityChunk>>,
    ),
    PlayerData(
        Uuid,
        SaveResult<Option<(PlayerDataSource, Box<Java26PlayerData>)>>,
    ),
    PlayerStats(Uuid, SaveResult<Option<Box<ServerStatsCounter>>>),
    PlayerAdvancements(Uuid, SaveResult<Option<Java26PlayerAdvancements>>),
    Map(i32, SaveResult<Option<Box<Java26MapSavedData>>>),
}

pub(super) struct SaveIo {
    candidate: Option<Arc<Java26WorldCandidate>>,
    write_jobs: Option<Sender<WriteJob>>,
    read_jobs: Option<Sender<Vec<RecordRead>>>,
    written: Receiver<SaveJob>,
    read: Receiver<RecordReadResult>,
    /// Reads sent and not answered yet.
    reading: BTreeSet<RecordRead>,
    /// Epoch of an in-flight detached save (`Autosave`, `PlayerAutosave`,
    /// `PlayerDisconnect`, or `ChunkUnload`).
    detached_epoch: Option<u64>,
    /// Deferred player-only disconnect save waiting for an active write to finish.
    pending_departed_player_save: bool,
    /// Deferred `/save-off` player+global-metadata autosave waiting for the writer.
    pending_player_autosave: bool,
    next_save_epoch: u64,
    reader: Option<JoinHandle<()>>,
    writer: Option<JoinHandle<()>>,
}

impl SaveIo {
    pub(super) fn start(
        world: Option<(Java26WorldStorage, Java26WorldCandidate)>,
        admin_dir: Option<PathBuf>,
    ) -> std::io::Result<Self> {
        let (storage, candidate) = match world {
            Some((storage, candidate)) => (Some(Arc::new(storage)), Some(Arc::new(candidate))),
            None => (None, None),
        };
        let (write_jobs, write_queued) = mpsc::channel::<WriteJob>();
        let (done, written) = mpsc::sync_channel(1);
        let (read_done, read) = mpsc::channel();

        let (read_jobs, reader) = if let (Some(read_storage), Some(read_candidate)) =
            (storage.clone(), candidate.clone())
        {
            let (read_tx, read_queued) = mpsc::channel::<Vec<RecordRead>>();
            let handle = std::thread::Builder::new()
                .name("bbb-save-read".to_string())
                .stack_size(crate::SERVER_THREAD_STACK_BYTES)
                .spawn(move || {
                    for reads in read_queued {
                        if !read_records(&read_storage, &read_candidate, reads, &read_done) {
                            break;
                        }
                    }
                })?;
            (Some(read_tx), Some(handle))
        } else {
            (None, None)
        };

        let writer = {
            let candidate = candidate.clone();
            std::thread::Builder::new()
                .name("bbb-save-write".to_string())
                .stack_size(crate::SERVER_THREAD_STACK_BYTES)
                .spawn(move || {
                    for job in write_queued {
                        let mut job = match job {
                            WriteJob::Save(job) => *job,
                            WriteJob::AdminFiles(files) => {
                                if let Some(directory) = admin_dir.as_deref() {
                                    write_admin_files(directory, &files);
                                }
                                continue;
                            }
                            WriteJob::AdminSettings(settings) => {
                                if let Some(directory) = admin_dir.as_deref() {
                                    write_persisted_settings(directory, &settings);
                                }
                                continue;
                            }
                            WriteJob::Sync(done) => {
                                let _ = done.send(());
                                continue;
                            }
                            #[cfg(test)]
                            WriteJob::PauseForTest(gate) => {
                                let _ = gate.recv();
                                continue;
                            }
                        };
                        let (Some(storage), Some(candidate)) =
                            (storage.as_ref(), candidate.as_ref())
                        else {
                            continue;
                        };
                        job.result = match &mut job.payload {
                            SaveJobPayload::Players(request) => {
                                storage.save_players(candidate, request)
                            }
                            SaveJobPayload::World {
                                request,
                                deferred_chunks,
                                deferred_entities,
                                ..
                            } => {
                                let deferred = std::mem::take(deferred_chunks);
                                let deferred_entities = std::mem::take(deferred_entities);
                                let materialized = if deferred.is_empty() {
                                    Ok(())
                                } else {
                                    materialize_deferred_chunks(deferred).map(|chunks| {
                                        request.chunk_writes = chunks;
                                    })
                                }
                                .and_then(|()| {
                                    if deferred_entities.is_empty() {
                                        Ok(())
                                    } else {
                                        materialize_deferred_entity_chunks(deferred_entities).map(
                                            |entities| {
                                                request.entity_writes = entities;
                                            },
                                        )
                                    }
                                });
                                materialized.and_then(|()| match job.trigger {
                                    SaveTrigger::ChunkUnload => {
                                        storage.save_runtime_unloads(candidate, request)
                                    }
                                    SaveTrigger::Autosave | SaveTrigger::PlayerAutosave => {
                                        storage.save_autosave(candidate, request)
                                    }
                                    SaveTrigger::Management
                                    | SaveTrigger::Shutdown
                                    | SaveTrigger::PlayerDisconnect => {
                                        storage.save_snapshot(candidate, request)
                                    }
                                })
                            }
                        }
                        .and_then(|()| {
                            if job.flush {
                                storage.flush()
                            } else {
                                Ok(())
                            }
                        });
                        if done.send(job).is_err() {
                            break;
                        }
                    }
                })?
        };
        Ok(Self {
            candidate,
            write_jobs: Some(write_jobs),
            read_jobs,
            written,
            read,
            reading: BTreeSet::new(),
            detached_epoch: None,
            pending_departed_player_save: false,
            pending_player_autosave: false,
            next_save_epoch: 1,
            reader,
            writer: Some(writer),
        })
    }

    pub(super) const fn has_world_storage(&self) -> bool {
        self.candidate.is_some()
    }

    pub(super) fn candidate(&self) -> Option<&Java26WorldCandidate> {
        self.candidate.as_deref()
    }

    /// Offloads modified admin list writes (`whitelist.json`, `ops.json`,
    /// `banned-*.json`) to `bbb-save-write` so `bbb-world` never blocks on
    /// filesystem sync and untouched files are never rewritten.
    pub(super) fn write_admin_files_async(&self, files: Vec<(&'static str, Vec<u8>)>) {
        if files.is_empty() {
            return;
        }
        if !self
            .write_jobs
            .as_ref()
            .is_some_and(|jobs| jobs.send(WriteJob::AdminFiles(files)).is_ok())
        {
            tracing::error!(
                event = "admin.lists_write_failed",
                error = "the save writer thread is gone",
            );
        }
    }

    /// Offloads `server-settings.json` writes to `bbb-save-write`.
    pub(super) fn write_persisted_settings_async(&self, settings: PersistedSettings) {
        if !self
            .write_jobs
            .as_ref()
            .is_some_and(|jobs| jobs.send(WriteJob::AdminSettings(settings)).is_ok())
        {
            tracing::error!(
                event = "admin.settings_write_failed",
                error = "the save writer thread is gone",
            );
        }
    }

    /// Waits for any previously queued admin list/settings writes on
    /// `bbb-save-write` to hit disk before reading `whitelist.json` back.
    pub(super) fn flush_admin_writes(&self) {
        let Some(jobs) = self.write_jobs.as_ref() else {
            return;
        };
        let (tx, rx) = mpsc::channel();
        if jobs.send(WriteJob::Sync(tx)).is_ok() {
            let _ = rx.recv();
        }
    }

    /// Hands every record that came back to the world, then asks the dedicated
    /// reader thread for the ones its tickets now need.
    pub(super) fn pump_reads(&mut self, world: &mut ServerWorld) {
        if !self.has_world_storage() {
            return;
        }
        self.complete_reads(world);
        let mut reads = world
            .pending_runtime_columns()
            .into_iter()
            .map(|(dimension, chunk)| RecordRead::Column(dimension, chunk))
            .chain(
                world
                    .pending_runtime_entity_chunks()
                    .into_iter()
                    .map(|(dimension, chunk)| RecordRead::Entities(dimension, chunk)),
            )
            .chain(
                world
                    .pending_runtime_player_data()
                    .into_iter()
                    .map(RecordRead::PlayerData),
            )
            .chain(
                world
                    .pending_runtime_player_stats()
                    .into_iter()
                    .map(RecordRead::PlayerStats),
            )
            .chain(
                world
                    .pending_runtime_player_advancements()
                    .into_iter()
                    .map(RecordRead::PlayerAdvancements),
            )
            .chain(
                world
                    .pending_runtime_maps()
                    .into_iter()
                    .map(RecordRead::Map),
            )
            .filter(|read| !self.reading.contains(read))
            .collect::<Vec<_>>();
        reads.sort();
        reads.dedup();
        if reads.is_empty() {
            return;
        }
        self.reading.extend(reads.iter().cloned());
        let failed = match self.read_jobs.as_ref() {
            Some(jobs) => jobs.send(reads).is_err(),
            None => true,
        };
        if failed {
            self.read_jobs = None;
            tracing::error!(
                event = "world.chunk_read_failed",
                error = "the save reader thread is gone",
            );
            let stranded = std::mem::take(&mut self.reading);
            self.fail_stranded_reads(world, stranded);
        }
    }

    /// Hands every record that came back to the world.
    pub(super) fn complete_reads(&mut self, world: &mut ServerWorld) {
        loop {
            match self.read.try_recv() {
                Ok(result) => self.complete_read(world, result),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.read_jobs = None;
                    let stranded = std::mem::take(&mut self.reading);
                    if !stranded.is_empty() {
                        tracing::error!(
                            event = "world.chunk_read_failed",
                            error = "the save reader thread disconnected",
                        );
                        self.fail_stranded_reads(world, stranded);
                    }
                    break;
                }
            }
        }
    }

    fn fail_stranded_reads(&mut self, world: &mut ServerWorld, stranded: BTreeSet<RecordRead>) {
        for read in stranded {
            // Never push a synthetic I/O error into `complete_runtime_columns`:
            // that discards the unread stored-column marker and lets a later save
            // regenerate and overwrite valid terrain on disk.
            if let Some(result) = reader_gone_result(read) {
                self.complete_read(world, result);
            }
        }
    }

    fn in_flight_read_chunks(&self) -> BTreeSet<(Java26LevelKey, ChunkKey)> {
        self.reading
            .iter()
            .filter_map(|read| match read {
                RecordRead::Column(dimension, chunk) | RecordRead::Entities(dimension, chunk) => {
                    Some((dimension.clone(), *chunk))
                }
                RecordRead::PlayerData(_)
                | RecordRead::PlayerStats(_)
                | RecordRead::PlayerAdvancements(_)
                | RecordRead::Map(_) => None,
            })
            .collect()
    }

    /// Every read the world waits on lands before an explicit save freezes, so
    /// an entity that moved into a chunk still being read is saved with it.
    fn settle_reads(&mut self, world: &mut ServerWorld) {
        loop {
            self.pump_reads(world);
            if self.reading.is_empty() {
                break;
            }
            match self.read.recv() {
                Ok(result) => self.complete_read(world, result),
                Err(_) => {
                    self.read_jobs = None;
                    let stranded = std::mem::take(&mut self.reading);
                    self.fail_stranded_reads(world, stranded);
                    break;
                }
            }
        }
    }

    fn complete_read(&mut self, world: &mut ServerWorld, result: RecordReadResult) {
        match result {
            RecordReadResult::Column(dimension, chunk, record) => {
                self.reading
                    .remove(&RecordRead::Column(dimension.clone(), chunk));
                world.complete_runtime_columns(
                    &dimension,
                    vec![(chunk, record.map(|column| *column))],
                );
            }
            RecordReadResult::Entities(dimension, chunk, record) => {
                self.reading
                    .remove(&RecordRead::Entities(dimension.clone(), chunk));
                match record {
                    Ok(record) => {
                        if let Err(error) =
                            world.complete_runtime_entity_chunk(&dimension, chunk, record)
                        {
                            tracing::error!(
                                event = "world.runtime_entity_publication_failed",
                                dimension = %dimension.resource_id(),
                                x = chunk.0,
                                z = chunk.1,
                                %error
                            );
                        }
                    }
                    Err(error) => world.fail_runtime_entity_chunk(&dimension, chunk, &error),
                }
            }
            RecordReadResult::PlayerData(uuid, record) => {
                self.reading.remove(&RecordRead::PlayerData(uuid));
                world.complete_runtime_player_data(
                    uuid,
                    record.map(|loaded| loaded.map(|(source, player)| (source, *player))),
                );
            }
            RecordReadResult::PlayerStats(uuid, record) => {
                self.reading.remove(&RecordRead::PlayerStats(uuid));
                world.complete_runtime_player_stats(
                    uuid,
                    record.map(|loaded| loaded.map(|stats| *stats)),
                );
            }
            RecordReadResult::PlayerAdvancements(uuid, record) => {
                self.reading.remove(&RecordRead::PlayerAdvancements(uuid));
                world.complete_runtime_player_advancements(uuid, record);
            }
            RecordReadResult::Map(map_id, record) => {
                self.reading.remove(&RecordRead::Map(map_id));
                world.complete_runtime_map(map_id, record.map(|loaded| loaded.map(|map| *map)));
            }
        }
    }

    /// Acknowledges a detached save (`Autosave` or `ChunkUnload`) that finished
    /// and reports whether the writer is free.
    pub(super) fn idle(&mut self, world: &mut ServerWorld) -> bool {
        if let Some(expected_epoch) = self.detached_epoch {
            match self.written.try_recv() {
                Ok(job) => {
                    if job.epoch == expected_epoch {
                        self.detached_epoch = None;
                    }
                    let _ = self.finish(world, job, true);
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.detached_epoch = None;
                }
            }
        }
        self.detached_epoch.is_none()
    }

    fn wait(&mut self, world: &mut ServerWorld) {
        while let Some(expected_epoch) = self.detached_epoch {
            let Ok(job) = self.written.recv() else {
                self.detached_epoch = None;
                break;
            };
            if job.epoch == expected_epoch {
                self.detached_epoch = None;
            }
            let _ = self.finish(world, job, true);
        }
    }

    /// Starts an asynchronous detached unload batch up to `batch_limit` columns
    /// and entity sections, skipping any column with an in-flight read instead
    /// of blocking on `settle_reads`.
    pub(super) fn save_unload_batch(&mut self, world: &mut ServerWorld, batch_limit: usize) {
        self.save_unload_scoped(world, batch_limit, false);
    }

    /// Starts an amortized unattended autosave cycle, stepping up to
    /// [`AUTOSAVE_COLUMNS_PER_TICK`] dirty columns on this tick and continuing
    /// on subsequent ticks via [`Self::pump_autosave`].
    pub(super) fn start_autosave(&mut self, world: &mut ServerWorld) {
        if !self.has_world_storage() {
            return;
        }
        if let Err(error) = world.begin_autosave_snapshot() {
            tracing::error!(
                event = "world.save_request_failed",
                trigger = SaveTrigger::Autosave.as_str(),
                %error,
            );
            return;
        }
        self.pump_autosave(world);
    }

    pub(super) fn pump_autosave(&mut self, world: &mut ServerWorld) {
        self.pump_autosave_with_budget(world, AUTOSAVE_COLUMNS_PER_TICK);
    }

    fn pump_autosave_with_budget(&mut self, world: &mut ServerWorld, column_budget: usize) {
        if !self.has_world_storage() || !world.has_pending_autosave_snapshot() {
            return;
        }
        let can_submit = self.idle(world);
        let last_played = if can_submit { epoch_millis() } else { 0 };
        let region_ts = if can_submit { region_timestamp() } else { 0 };
        match world.step_autosave_snapshot_deferred(
            last_played,
            region_ts,
            RegionCompression::Zlib,
            column_budget,
            can_submit,
        ) {
            Ok(Some((request, deferred_chunks, deferred_entities))) => {
                let departed_epochs = world.unpersisted_departed_player_epochs();
                let _ = self.submit_save_job(
                    world,
                    SaveJobPayload::World {
                        request: Box::new(request),
                        deferred_chunks,
                        deferred_entities,
                        unload_batch: None,
                    },
                    departed_epochs,
                    SaveTrigger::Autosave,
                    false,
                    last_played,
                    region_ts,
                );
            }
            Ok(None) => {}
            Err(error) => {
                tracing::error!(
                    event = "world.save_request_failed",
                    trigger = SaveTrigger::Autosave.as_str(),
                    %error,
                );
            }
        }
    }

    /// Requests immediate detached persistence for disconnected players
    /// (`PlayerList.remove`, `PlayerList.java:299-302`). If a write is active,
    /// it flushes as soon as the writer goes idle without waiting for an
    /// amortized autosave snapshot.
    pub(super) fn request_departed_player_save(&mut self, world: &mut ServerWorld) {
        if !self.has_world_storage() {
            return;
        }
        self.pending_departed_player_save = true;
        self.pump_pending_player_save(world);
    }

    /// Requests a detached `/save-off` autosave (online/departed players,
    /// `level.dat`, and global `SavedData`, with no chunk/dimension writes).
    pub(super) fn request_player_autosave(&mut self, world: &mut ServerWorld) {
        if !self.has_world_storage() {
            return;
        }
        self.pending_player_autosave = true;
        self.pump_pending_player_save(world);
    }

    pub(super) fn pump_pending_player_save(&mut self, world: &mut ServerWorld) {
        if !self.has_world_storage() || !self.idle(world) {
            return;
        }
        if self.pending_departed_player_save {
            self.pending_departed_player_save = false;
            if let Some((request, departed_epochs)) = world.departed_player_save_request() {
                let last_played = epoch_millis();
                let region_ts = region_timestamp();
                let _ = self.submit_save_job(
                    world,
                    SaveJobPayload::Players(request),
                    departed_epochs,
                    SaveTrigger::PlayerDisconnect,
                    false,
                    last_played,
                    region_ts,
                );
                return;
            }
        }
        if !self.pending_player_autosave || world.has_pending_autosave_snapshot() {
            return;
        }
        self.pending_player_autosave = false;
        let last_played = epoch_millis();
        let region_ts = region_timestamp();
        let departed_epochs = world.unpersisted_departed_player_epochs();
        match world.player_autosave_request(last_played, region_ts, RegionCompression::Zlib) {
            Ok(request) => {
                let _ = self.submit_save_job(
                    world,
                    SaveJobPayload::World {
                        request: Box::new(request),
                        deferred_chunks: Vec::new(),
                        deferred_entities: Vec::new(),
                        unload_batch: None,
                    },
                    departed_epochs,
                    SaveTrigger::PlayerAutosave,
                    false,
                    last_played,
                    region_ts,
                );
            }
            Err(error) => {
                tracing::error!(
                    event = "world.save_request_failed",
                    trigger = SaveTrigger::PlayerAutosave.as_str(),
                    %error,
                );
            }
        }
    }

    pub(super) fn save(
        &mut self,
        world: &mut ServerWorld,
        trigger: SaveTrigger,
        flush: bool,
    ) -> SaveResult<()> {
        if matches!(trigger, SaveTrigger::ChunkUnload) {
            self.save_unload_scoped(world, usize::MAX, flush);
            return Ok(());
        }
        if !self.has_world_storage() {
            return Ok(());
        }
        self.wait(world);
        if matches!(trigger, SaveTrigger::Management | SaveTrigger::Shutdown) {
            self.settle_reads(world);
        } else {
            self.complete_reads(world);
        }
        let last_played = epoch_millis();
        let region_timestamp = region_timestamp();
        if matches!(trigger, SaveTrigger::PlayerDisconnect) {
            if let Some((request, departed_epochs)) = world.departed_player_save_request() {
                return self.submit_save_job(
                    world,
                    SaveJobPayload::Players(request),
                    departed_epochs,
                    trigger,
                    flush,
                    last_played,
                    region_timestamp,
                );
            }
            return Ok(());
        }
        let departed_epochs = world.unpersisted_departed_player_epochs();
        let (request, deferred_chunks, deferred_entities) =
            if matches!(trigger, SaveTrigger::PlayerAutosave) {
                match world.player_autosave_request(
                    last_played,
                    region_timestamp,
                    RegionCompression::Zlib,
                ) {
                    Ok(request) => (request, Vec::new(), Vec::new()),
                    Err(error) => {
                        tracing::error!(
                            event = "world.save_request_failed",
                            trigger = trigger.as_str(),
                            %error,
                        );
                        return Err(error);
                    }
                }
            } else {
                match world.save_request_deferred(
                    last_played,
                    region_timestamp,
                    RegionCompression::Zlib,
                ) {
                    Ok(triple) => triple,
                    Err(error) => {
                        tracing::error!(
                            event = "world.save_request_failed",
                            trigger = trigger.as_str(),
                            %error,
                        );
                        return Err(error);
                    }
                }
            };
        self.submit_save_job(
            world,
            SaveJobPayload::World {
                request: Box::new(request),
                deferred_chunks,
                deferred_entities,
                unload_batch: None,
            },
            departed_epochs,
            trigger,
            flush,
            last_played,
            region_timestamp,
        )
    }

    fn save_unload_scoped(&mut self, world: &mut ServerWorld, batch_limit: usize, flush: bool) {
        if !self.has_world_storage() {
            return;
        }
        self.wait(world);
        self.complete_reads(world);
        let in_flight = self.in_flight_read_chunks();
        let region_timestamp = region_timestamp();
        let (request, deferred_chunks, deferred_entities, batch) = match world
            .runtime_unload_save_request_batch_deferred(
                region_timestamp,
                RegionCompression::Zlib,
                batch_limit,
                &in_flight,
            ) {
            Ok(Some(quad)) => quad,
            Ok(None) => return,
            Err(error) => {
                tracing::error!(
                    event = "world.save_request_failed",
                    trigger = SaveTrigger::ChunkUnload.as_str(),
                    %error,
                );
                return;
            }
        };
        let _ = self.submit_save_job(
            world,
            SaveJobPayload::World {
                request: Box::new(request),
                deferred_chunks,
                deferred_entities,
                unload_batch: Some(batch),
            },
            Vec::new(),
            SaveTrigger::ChunkUnload,
            flush,
            0,
            region_timestamp,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn submit_save_job(
        &mut self,
        world: &mut ServerWorld,
        payload: SaveJobPayload,
        departed_epochs: Vec<(Uuid, u64)>,
        trigger: SaveTrigger,
        flush: bool,
        last_played: i64,
        region_timestamp: u32,
    ) -> SaveResult<()> {
        if let SaveJobPayload::World {
            request,
            deferred_entities,
            ..
        } = &payload
        {
            world.mark_entity_save_attempted(request, deferred_entities);
        }
        let epoch = self.next_save_epoch;
        self.next_save_epoch = self.next_save_epoch.wrapping_add(1).max(1);
        let job = SaveJob {
            epoch,
            payload,
            departed_epochs,
            trigger,
            flush,
            last_played,
            region_timestamp,
            result: Ok(()),
        };
        if !self
            .write_jobs
            .as_ref()
            .is_some_and(|jobs| jobs.send(WriteJob::Save(Box::new(job))).is_ok())
        {
            let error = save_writer_gone();
            tracing::error!(
                event = "world.save_failed",
                trigger = trigger.as_str(),
                %error,
            );
            return Err(error);
        }
        let detach = !flush
            && matches!(
                trigger,
                SaveTrigger::Autosave
                    | SaveTrigger::PlayerAutosave
                    | SaveTrigger::PlayerDisconnect
                    | SaveTrigger::ChunkUnload
            );
        if detach {
            self.detached_epoch = Some(epoch);
            return Ok(());
        }
        match self.written.recv() {
            Ok(job) => self.finish(world, job, false),
            Err(_) => {
                let error = save_writer_gone();
                tracing::error!(
                    event = "world.save_failed",
                    trigger = trigger.as_str(),
                    %error,
                );
                Err(error)
            }
        }
    }

    fn finish(&mut self, world: &mut ServerWorld, job: SaveJob, detached: bool) -> SaveResult<()> {
        self.complete_reads(world);
        let SaveJob {
            epoch: _,
            payload,
            departed_epochs,
            trigger,
            last_played,
            region_timestamp,
            result,
            ..
        } = job;
        if let Err(error) = result {
            tracing::error!(
                event = "world.save_failed",
                trigger = trigger.as_str(),
                %error,
            );
            return Err(error);
        }
        if !departed_epochs.is_empty() {
            world.acknowledge_departed_players_saved(&departed_epochs);
            if !world.has_unpersisted_departed_players() {
                self.pending_departed_player_save = false;
            }
        }
        if let SaveJobPayload::World {
            request,
            unload_batch,
            ..
        } = payload
        {
            if detached {
                if matches!(trigger, SaveTrigger::ChunkUnload) {
                    if let Some(batch) = unload_batch.as_ref() {
                        let in_flight = self.in_flight_read_chunks();
                        world.acknowledge_detached_unload(&request, batch, &in_flight);
                    }
                } else {
                    world.acknowledge_detached_save(&request);
                }
            } else if let Some(batch) = unload_batch.as_ref() {
                let in_flight = self.in_flight_read_chunks();
                world.acknowledge_detached_unload(&request, batch, &in_flight);
            } else {
                world.acknowledge_save_success(&request);
            }
        }
        // The receipt names what asked for the save, so an unattended one is
        // distinguishable from an operator's and from the shutdown flush.
        tracing::info!(
            event = "world.saved",
            trigger = trigger.as_str(),
            last_played,
            region_timestamp,
        );
        Ok(())
    }

    /// Acknowledges what the writer still owes, drains queued admin JSON jobs,
    /// and joins both the reader and writer threads.
    pub(super) fn close(mut self, world: &mut ServerWorld) {
        self.wait(world);
        self.read_jobs = None;
        self.write_jobs = None;
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
    }
}

fn save_writer_gone() -> SaveError {
    SaveError::Io {
        operation: "communicating with save writer",
        path: PathBuf::new(),
        source: std::io::Error::new(
            std::io::ErrorKind::BrokenPipe,
            "the save writer thread is gone",
        ),
    }
}

fn save_reader_gone() -> SaveError {
    SaveError::Io {
        operation: "communicating with save reader",
        path: PathBuf::new(),
        source: std::io::Error::new(
            std::io::ErrorKind::BrokenPipe,
            "the save reader thread is gone",
        ),
    }
}

fn reader_gone_result(read: RecordRead) -> Option<RecordReadResult> {
    let error = save_reader_gone();
    match read {
        RecordRead::Column(_, _) => None,
        RecordRead::Entities(dimension, chunk) => {
            Some(RecordReadResult::Entities(dimension, chunk, Err(error)))
        }
        RecordRead::PlayerData(uuid) => Some(RecordReadResult::PlayerData(uuid, Err(error))),
        RecordRead::PlayerStats(uuid) => Some(RecordReadResult::PlayerStats(uuid, Err(error))),
        RecordRead::PlayerAdvancements(uuid) => {
            Some(RecordReadResult::PlayerAdvancements(uuid, Err(error)))
        }
        RecordRead::Map(map_id) => Some(RecordReadResult::Map(map_id, Err(error))),
    }
}

/// Returns `false` when the world thread's read receiver has disconnected.
fn read_records(
    storage: &Java26WorldStorage,
    candidate: &Java26WorldCandidate,
    reads: Vec<RecordRead>,
    done: &Sender<RecordReadResult>,
) -> bool {
    let reader = storage.runtime_reader(candidate);
    let unavailable = |error: &SaveError| SaveError::InvalidNbt {
        path: None,
        detail: error.to_string(),
    };
    for read in reads {
        let sent = done.send(match read {
            RecordRead::Column(dimension, (x, z)) => {
                let record = match &reader {
                    Ok(reader) => reader.read_column(&dimension, x, z),
                    Err(error) => Err(unavailable(error)),
                };
                RecordReadResult::Column(dimension, (x, z), record.map(Box::new))
            }
            RecordRead::Entities(dimension, (x, z)) => {
                let record = match &reader {
                    Ok(reader) => reader.read_entity_chunk(&dimension, x, z),
                    Err(error) => Err(unavailable(error)),
                };
                RecordReadResult::Entities(dimension, (x, z), record)
            }
            RecordRead::PlayerData(uuid) => {
                let record = match &reader {
                    Ok(reader) => reader.read_player(uuid),
                    Err(error) => Err(unavailable(error)),
                };
                RecordReadResult::PlayerData(
                    uuid,
                    record.map(|loaded| loaded.map(|(source, player)| (source, Box::new(player)))),
                )
            }
            RecordRead::PlayerStats(uuid) => {
                let record = match &reader {
                    Ok(reader) => reader.read_player_stats(uuid),
                    Err(error) => Err(unavailable(error)),
                };
                RecordReadResult::PlayerStats(uuid, record.map(|loaded| loaded.map(Box::new)))
            }
            RecordRead::PlayerAdvancements(uuid) => {
                let record = match &reader {
                    Ok(reader) => reader.read_player_advancements(uuid),
                    Err(error) => Err(unavailable(error)),
                };
                RecordReadResult::PlayerAdvancements(uuid, record)
            }
            RecordRead::Map(map_id) => {
                let record = match &reader {
                    Ok(reader) => reader.read_map(map_id),
                    Err(error) => Err(unavailable(error)),
                };
                RecordReadResult::Map(map_id, record.map(|loaded| loaded.map(Box::new)))
            }
        });
        if sent.is_err() {
            return false;
        }
    }
    true
}

impl Drop for SaveIo {
    /// Even a world thread that failed lets a write in progress finish, so
    /// the process never exits halfway through a region file.
    fn drop(&mut self) {
        self.read_jobs = None;
        self.write_jobs = None;
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use bbb_server_core::world::{ServerWorld, ServerWorldConfig};
    use bbb_server_persistence::{Java26WorldCreation, Java26WorldStorage, RegionCompression};
    use bbb_server_types::save::{WorldSaveLimits, WorldSavePaths};

    use super::*;

    fn test_world_setup(name: &str) -> (PathBuf, SaveIo, ServerWorld) {
        let root = std::env::temp_dir().join(format!(
            "bbb-save-io-{name}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let fixture = bbb_server_types::fixture::FlatFixture::new().unwrap();
        let source = bbb_server_core::world_creation::default_overworld_level_source().unwrap();
        let c0 = source
            .generate_chunk(0, 0, fixture.biome_id())
            .into_column();
        let c40 = source
            .generate_chunk(40, 0, fixture.biome_id())
            .into_column();
        let created = bbb_server_core::world_creation::created_save(
            &Java26WorldCreation {
                level_name: name.into(),
                game_type: 0,
                difficulty: "normal".into(),
                spawn_position: [0, -60, 0],
                last_played: 1,
            },
            &fixture,
            &[(0, 0, &c0), (40, 0, &c40)],
        )
        .unwrap();
        let storage = Java26WorldStorage::open(
            WorldSavePaths::new(&root).unwrap(),
            WorldSaveLimits::default(),
        )
        .unwrap();
        storage
            .create_world(&created, RegionCompression::Zlib, 1)
            .unwrap();
        let candidate = storage.load_candidate().unwrap();
        let config = ServerWorldConfig {
            background_generation: true,
            ..ServerWorldConfig::default()
        };
        let world = ServerWorld::restore(config, &candidate).unwrap();
        let io = SaveIo::start(Some((storage, candidate)), None).unwrap();
        (root, io, world)
    }

    fn run_admin_command(
        sender: &bbb_server_core::mailbox::WorldCommandSender,
        receiver: &bbb_server_core::mailbox::WorldCommandReceiver,
        world: &mut ServerWorld,
        op_id: u64,
        command: &str,
    ) -> Vec<bbb_server_core::world::WorldEvent> {
        sender
            .try_send(bbb_server_core::world::WorldCommand::Admin {
                envelope: bbb_server_core::admin::AdminEnvelope {
                    operation_id: op_id,
                    request_id: format!("req-{op_id}"),
                    principal: "test".into(),
                    scope: bbb_server_core::admin::AdminScope::Command,
                    deadline_tick: u64::MAX,
                    now: 1,
                },
                request: bbb_server_core::admin::AdminRequest::ExecuteCommand {
                    command: command.into(),
                },
            })
            .unwrap();
        world.tick(receiver.drain()).events
    }

    #[test]
    fn chunk_reads_complete_while_writer_is_blocked() {
        let (root, mut io, mut world) = test_world_setup("reads-while-writer-paused");
        let (sender, receiver) = bbb_server_core::mailbox::world_command_mailbox(
            bbb_server_core::mailbox::WorldMailboxLimits::default(),
        )
        .unwrap();
        let (tx, rx) = mpsc::channel();
        io.write_jobs
            .as_ref()
            .unwrap()
            .send(WriteJob::PauseForTest(rx))
            .unwrap();

        let events = run_admin_command(&sender, &receiver, &mut world, 1, "forceload add 640 0");
        for _ in 0..4 {
            if !world.pending_runtime_columns().is_empty() {
                break;
            }
            world.tick(Vec::new());
        }
        assert!(
            !world.pending_runtime_columns().is_empty(),
            "forceload add should queue a runtime column read; events={events:?}"
        );
        io.pump_reads(&mut world);

        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            io.complete_reads(&mut world);
            if io.reading.is_empty() && world.pending_runtime_columns().is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(io.reading.is_empty());
        assert!(world.pending_runtime_columns().is_empty());

        let _ = tx.send(());
        io.close(&mut world);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn save_unload_batch_is_detached_and_waits_for_writer() {
        let (root, mut io, mut world) = test_world_setup("detached-unload");
        let (sender, receiver) = bbb_server_core::mailbox::world_command_mailbox(
            bbb_server_core::mailbox::WorldMailboxLimits::default(),
        )
        .unwrap();
        run_admin_command(&sender, &receiver, &mut world, 1, "forceload add 640 0");
        for _ in 0..8 {
            world.tick(Vec::new());
            io.pump_reads(&mut world);
            io.settle_reads(&mut world);
        }
        run_admin_command(&sender, &receiver, &mut world, 2, "forceload remove 640 0");
        for _ in 0..20 {
            world.tick(Vec::new());
            if world.needs_runtime_unload_save() {
                break;
            }
        }
        assert!(world.needs_runtime_unload_save());

        let (tx, rx) = mpsc::channel();
        io.write_jobs
            .as_ref()
            .unwrap()
            .send(WriteJob::PauseForTest(rx))
            .unwrap();

        // Returns immediately without blocking the world thread on written.recv().
        io.save_unload_batch(&mut world, 8);
        assert!(io.detached_epoch.is_some());
        assert!(!io.idle(&mut world));

        let _ = tx.send(());
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if io.idle(&mut world) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(io.idle(&mut world));

        io.close(&mut world);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn amortized_autosave_spreads_columns_across_ticks_and_persists_all() {
        let (root, mut io, mut world) = test_world_setup("amortized-autosave");
        let (sender, receiver) = bbb_server_core::mailbox::world_command_mailbox(
            bbb_server_core::mailbox::WorldMailboxLimits::default(),
        )
        .unwrap();
        run_admin_command(&sender, &receiver, &mut world, 1, "forceload add 0 0");
        run_admin_command(&sender, &receiver, &mut world, 2, "forceload add 16 0");
        run_admin_command(&sender, &receiver, &mut world, 3, "forceload add 640 0");
        for _ in 0..8 {
            world.tick(Vec::new());
            io.pump_reads(&mut world);
            io.settle_reads(&mut world);
        }
        run_admin_command(
            &sender,
            &receiver,
            &mut world,
            4,
            "setblock 1 -60 1 minecraft:diamond_block",
        );
        run_admin_command(
            &sender,
            &receiver,
            &mut world,
            5,
            "setblock 17 -60 1 minecraft:emerald_block",
        );
        run_admin_command(
            &sender,
            &receiver,
            &mut world,
            6,
            "setblock 641 -60 1 minecraft:gold_block",
        );

        world.begin_autosave_snapshot().unwrap();
        assert!(world.has_pending_autosave_snapshot());
        io.pump_autosave_with_budget(&mut world, 16);
        assert!(world.has_pending_autosave_snapshot());
        assert!(io.detached_epoch.is_none());

        let mut steps = 1usize;
        while world.has_pending_autosave_snapshot() && steps < 2048 {
            io.pump_autosave_with_budget(&mut world, 16);
            steps += 1;
        }
        assert!(steps > 1);
        assert!(!world.has_pending_autosave_snapshot());
        assert!(io.detached_epoch.is_some());

        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if io.idle(&mut world) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(io.idle(&mut world));

        io.close(&mut world);
        let reopen = Java26WorldStorage::open(
            WorldSavePaths::new(&root).unwrap(),
            WorldSaveLimits::default(),
        )
        .unwrap();
        let candidate = reopen.load_candidate().unwrap();
        let overworld = bbb_server_types::save::Java26BuiltinDimension::Overworld.into();
        let c40 = reopen
            .read_runtime_column(&candidate, &overworld, 40, 0)
            .unwrap();
        assert!(c40.chunk.is_some());
        reopen.close().unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn disconnect_save_writes_only_departed_player_without_touching_online_player_or_level_dat() {
        let (root, mut io, mut world) = test_world_setup("disconnect-player-only");
        let (sender, receiver) = bbb_server_core::mailbox::world_command_mailbox(
            bbb_server_core::mailbox::WorldMailboxLimits::default(),
        )
        .unwrap();
        let alice = Uuid::from_u128(11);
        let bob = Uuid::from_u128(12);
        for (conn_id, name, uuid) in [(1, "alice", alice), (2, "bob", bob)] {
            sender
                .try_send(bbb_server_core::world::WorldCommand::Join {
                    connection_id: bbb_server_core::connection::ConnectionId(conn_id),
                    profile: bbb_protocol::packets::GameProfile {
                        uuid,
                        name: name.to_string(),
                        properties: Vec::new(),
                    },
                    client_information: Default::default(),
                    context: bbb_server_core::world::JoinContext::default(),
                })
                .unwrap();
        }
        world.tick(receiver.drain());
        let level_before = std::fs::read(root.join("level.dat")).unwrap();

        // Start an amortized autosave snapshot so we also verify disconnect
        // persistence does not wait behind autosave staging.
        world.begin_autosave_snapshot().unwrap();
        sender
            .try_send(bbb_server_core::world::WorldCommand::Disconnect {
                connection_id: bbb_server_core::connection::ConnectionId(1),
            })
            .unwrap();
        world.tick(receiver.drain());
        io.request_departed_player_save(&mut world);

        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if io.idle(&mut world) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(io.idle(&mut world));

        let paths = WorldSavePaths::new(&root).unwrap();
        assert!(paths
            .player_data_dir()
            .join(format!("{}.dat", alice.hyphenated()))
            .is_file());
        assert!(paths.player_stats_file(alice).is_file());
        assert!(!paths
            .player_data_dir()
            .join(format!("{}.dat", bob.hyphenated()))
            .exists());
        assert_eq!(std::fs::read(root.join("level.dat")).unwrap(), level_before);
        assert!(!world.has_unpersisted_departed_players());

        io.close(&mut world);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn returning_player_and_map_reads_run_off_world_thread() {
        let (root, mut io, mut world) = test_world_setup("async-player-and-map-reads");
        let (sender, receiver) = bbb_server_core::mailbox::world_command_mailbox(
            bbb_server_core::mailbox::WorldMailboxLimits::default(),
        )
        .unwrap();
        let alice = Uuid::from_u128(0xA11C_E001);
        sender
            .try_send(bbb_server_core::world::WorldCommand::Join {
                connection_id: bbb_server_core::connection::ConnectionId(1),
                profile: bbb_protocol::packets::GameProfile {
                    uuid: alice,
                    name: "alice".to_string(),
                    properties: Vec::new(),
                },
                client_information: Default::default(),
                context: bbb_server_core::world::JoinContext::default(),
            })
            .unwrap();
        let join_tick = world.tick(receiver.drain());
        let teleport_id = join_tick
            .events
            .iter()
            .find_map(|event| match event {
                bbb_server_core::world::WorldEvent::Send {
                    connection_id: bbb_server_core::connection::ConnectionId(1),
                    packet:
                        bbb_server_core::connection::ClientboundPlayPacket::PlayerPosition(update),
                } => Some(update.id),
                _ => None,
            })
            .expect("join teleport id");
        let (accept_id, accept_payload) =
            bbb_protocol::packets::encode_play_accept_teleportation(teleport_id);
        let (loaded_id, loaded_payload) = bbb_protocol::packets::encode_play_player_loaded();
        sender
            .try_send(bbb_server_core::world::WorldCommand::PlayPacket {
                connection_id: bbb_server_core::connection::ConnectionId(1),
                packet_id: accept_id,
                payload: accept_payload,
            })
            .unwrap();
        sender
            .try_send(bbb_server_core::world::WorldCommand::PlayPacket {
                connection_id: bbb_server_core::connection::ConnectionId(1),
                packet_id: loaded_id,
                payload: loaded_payload,
            })
            .unwrap();
        world.tick(receiver.drain());
        run_admin_command(
            &sender,
            &receiver,
            &mut world,
            1,
            "give alice minecraft:map",
        );
        let (use_id, use_payload) =
            bbb_protocol::packets::encode_play_use_item(bbb_protocol::packets::UseItem {
                hand: bbb_protocol::packets::InteractionHand::MainHand,
                sequence: 1,
                y_rot: 0.0,
                x_rot: 0.0,
            });
        sender
            .try_send(bbb_server_core::world::WorldCommand::PlayPacket {
                connection_id: bbb_server_core::connection::ConnectionId(1),
                packet_id: use_id,
                payload: use_payload,
            })
            .unwrap();
        world.tick(receiver.drain());
        io.save(&mut world, SaveTrigger::Shutdown, true).unwrap();
        io.close(&mut world);

        // Reopen from disk with async runtime reads enabled (as WorldThread::run does).
        let storage = Java26WorldStorage::open(
            WorldSavePaths::new(&root).unwrap(),
            WorldSaveLimits::default(),
        )
        .unwrap();
        let candidate = storage.load_candidate().unwrap();
        assert!(candidate.stored_players.contains(&alice));
        assert!(candidate.stored_maps.contains(&0));
        let mut world = ServerWorld::restore(ServerWorldConfig::default(), &candidate).unwrap();
        world.enable_async_runtime_reads();
        let mut io = SaveIo::start(Some((storage, candidate)), None).unwrap();

        let (sender, receiver) = bbb_server_core::mailbox::world_command_mailbox(
            bbb_server_core::mailbox::WorldMailboxLimits::default(),
        )
        .unwrap();
        let (tick_end_id, tick_end_payload) = bbb_protocol::packets::encode_play_client_tick_end();
        sender
            .try_send(bbb_server_core::world::WorldCommand::Join {
                connection_id: bbb_server_core::connection::ConnectionId(7),
                profile: bbb_protocol::packets::GameProfile {
                    uuid: alice,
                    name: "alice".to_string(),
                    properties: Vec::new(),
                },
                client_information: Default::default(),
                context: bbb_server_core::world::JoinContext::default(),
            })
            .unwrap();
        sender
            .try_send(bbb_server_core::world::WorldCommand::PlayPacket {
                connection_id: bbb_server_core::connection::ConnectionId(7),
                packet_id: tick_end_id,
                payload: tick_end_payload,
            })
            .unwrap();

        // Tick 1 stages the join without synchronous playerdata/stats reads and
        // buffers pipelined play packets instead of closing UnknownConnection.
        let tick1 = world.tick(receiver.drain());
        assert_eq!(tick1.online_player_count, 0);
        assert!(
            !tick1
                .events
                .iter()
                .any(|event| matches!(event, bbb_server_core::world::WorldEvent::Close { .. })),
            "staged join must not close on pipelined play packets"
        );
        assert_eq!(world.pending_runtime_player_data(), vec![alice]);
        assert_eq!(world.pending_runtime_player_stats(), vec![alice]);

        io.pump_reads(&mut world);
        io.settle_reads(&mut world);
        assert!(world.pending_runtime_player_data().is_empty());
        assert!(world.pending_runtime_player_stats().is_empty());

        // Tick 2 publishes Alice from memory and queues map 0 off-thread.
        let tick2 = world.tick(Vec::new());
        assert_eq!(tick2.online_player_count, 1);
        assert!(tick2.events.iter().any(|event| matches!(
            event,
            bbb_server_core::world::WorldEvent::Send {
                connection_id: bbb_server_core::connection::ConnectionId(7),
                packet: bbb_server_core::connection::ClientboundPlayPacket::Login(_),
            }
        )));
        assert_eq!(world.pending_runtime_maps(), vec![0]);

        io.pump_reads(&mut world);
        io.settle_reads(&mut world);
        assert!(world.pending_runtime_maps().is_empty());

        // Tick 3 delivers MapItemData for the asynchronously loaded map.
        let tick3 = world.tick(Vec::new());
        assert!(tick3.events.iter().any(|event| matches!(
            event,
            bbb_server_core::world::WorldEvent::Send {
                connection_id: bbb_server_core::connection::ConnectionId(7),
                packet: bbb_server_core::connection::ClientboundPlayPacket::MapItemData(update),
            } if update.map_id == 0
        )));

        io.close(&mut world);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn corrupt_returning_player_data_closes_staged_join_off_world_thread() {
        let (root, mut io, mut world) = test_world_setup("async-corrupt-player");
        let (sender, receiver) = bbb_server_core::mailbox::world_command_mailbox(
            bbb_server_core::mailbox::WorldMailboxLimits::default(),
        )
        .unwrap();
        let alice = Uuid::from_u128(0xA11C_E002);
        sender
            .try_send(bbb_server_core::world::WorldCommand::Join {
                connection_id: bbb_server_core::connection::ConnectionId(1),
                profile: bbb_protocol::packets::GameProfile {
                    uuid: alice,
                    name: "alice".to_string(),
                    properties: Vec::new(),
                },
                client_information: Default::default(),
                context: bbb_server_core::world::JoinContext::default(),
            })
            .unwrap();
        world.tick(receiver.drain());
        io.save(&mut world, SaveTrigger::Shutdown, true).unwrap();
        io.close(&mut world);

        let paths = WorldSavePaths::new(&root).unwrap();
        std::fs::write(
            paths
                .player_data_dir()
                .join(format!("{}.dat", alice.hyphenated())),
            b"not-valid-gzip-nbt",
        )
        .unwrap();

        let storage = Java26WorldStorage::open(paths, WorldSaveLimits::default()).unwrap();
        let candidate = storage.load_candidate().unwrap();
        let mut world = ServerWorld::restore(ServerWorldConfig::default(), &candidate).unwrap();
        world.enable_async_runtime_reads();
        let mut io = SaveIo::start(Some((storage, candidate)), None).unwrap();

        let (sender, receiver) = bbb_server_core::mailbox::world_command_mailbox(
            bbb_server_core::mailbox::WorldMailboxLimits::default(),
        )
        .unwrap();
        sender
            .try_send(bbb_server_core::world::WorldCommand::Join {
                connection_id: bbb_server_core::connection::ConnectionId(9),
                profile: bbb_protocol::packets::GameProfile {
                    uuid: alice,
                    name: "alice".to_string(),
                    properties: Vec::new(),
                },
                client_information: Default::default(),
                context: bbb_server_core::world::JoinContext::default(),
            })
            .unwrap();
        let tick1 = world.tick(receiver.drain());
        assert_eq!(tick1.online_player_count, 0);
        assert_eq!(world.pending_runtime_player_data(), vec![alice]);

        io.pump_reads(&mut world);
        io.settle_reads(&mut world);

        let tick2 = world.tick(Vec::new());
        assert_eq!(tick2.online_player_count, 0);
        assert!(tick2.events.iter().any(|event| matches!(
            event,
            bbb_server_core::world::WorldEvent::Close {
                connection_id: bbb_server_core::connection::ConnectionId(9),
                reason: bbb_server_core::world::WorldCloseReason::Administrative(msg),
            } if msg.text().contains("Failed to load player data")
        )));

        io.close(&mut world);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn staged_join_reserves_capacity_and_honors_same_tick_disconnect() {
        let (root, mut io, mut world) = test_world_setup("async-staged-join-edges");
        let (sender, receiver) = bbb_server_core::mailbox::world_command_mailbox(
            bbb_server_core::mailbox::WorldMailboxLimits::default(),
        )
        .unwrap();
        let alice = Uuid::from_u128(0xA11C_E003);
        let bob = Uuid::from_u128(0xB0B0_0003);
        sender
            .try_send(bbb_server_core::world::WorldCommand::Join {
                connection_id: bbb_server_core::connection::ConnectionId(1),
                profile: bbb_protocol::packets::GameProfile {
                    uuid: alice,
                    name: "alice".to_string(),
                    properties: Vec::new(),
                },
                client_information: Default::default(),
                context: bbb_server_core::world::JoinContext::default(),
            })
            .unwrap();
        world.tick(receiver.drain());
        io.save(&mut world, SaveTrigger::Shutdown, true).unwrap();
        io.close(&mut world);

        let storage = Java26WorldStorage::open(
            WorldSavePaths::new(&root).unwrap(),
            WorldSaveLimits::default(),
        )
        .unwrap();
        let candidate = storage.load_candidate().unwrap();
        let mut world = ServerWorld::restore(
            ServerWorldConfig {
                max_players: 1,
                ..ServerWorldConfig::default()
            },
            &candidate,
        )
        .unwrap();
        world.enable_async_runtime_reads();
        let mut io = SaveIo::start(Some((storage, candidate)), None).unwrap();

        let (sender, receiver) = bbb_server_core::mailbox::world_command_mailbox(
            bbb_server_core::mailbox::WorldMailboxLimits::default(),
        )
        .unwrap();
        sender
            .try_send(bbb_server_core::world::WorldCommand::Join {
                connection_id: bbb_server_core::connection::ConnectionId(10),
                profile: bbb_protocol::packets::GameProfile {
                    uuid: alice,
                    name: "alice".to_string(),
                    properties: Vec::new(),
                },
                client_information: Default::default(),
                context: bbb_server_core::world::JoinContext::default(),
            })
            .unwrap();
        // Bob needs no disk reads, but Alice's staged join reserves the single slot.
        sender
            .try_send(bbb_server_core::world::WorldCommand::Join {
                connection_id: bbb_server_core::connection::ConnectionId(11),
                profile: bbb_protocol::packets::GameProfile {
                    uuid: bob,
                    name: "bob".to_string(),
                    properties: Vec::new(),
                },
                client_information: Default::default(),
                context: bbb_server_core::world::JoinContext::default(),
            })
            .unwrap();
        let tick1 = world.tick(receiver.drain());
        assert_eq!(tick1.online_player_count, 0);
        assert!(tick1.events.iter().any(|event| matches!(
            event,
            bbb_server_core::world::WorldEvent::Close {
                connection_id: bbb_server_core::connection::ConnectionId(11),
                reason: bbb_server_core::world::WorldCloseReason::PlayerCapacity,
            }
        )));

        // Alice's async reads complete, but she disconnects in the same tick;
        // she must not publish Login or create a departed disconnect save.
        io.pump_reads(&mut world);
        io.settle_reads(&mut world);
        sender
            .try_send(bbb_server_core::world::WorldCommand::Disconnect {
                connection_id: bbb_server_core::connection::ConnectionId(10),
            })
            .unwrap();
        let tick2 = world.tick(receiver.drain());
        assert_eq!(tick2.online_player_count, 0);
        assert!(!tick2.events.iter().any(|event| matches!(
            event,
            bbb_server_core::world::WorldEvent::Send {
                connection_id: bbb_server_core::connection::ConnectionId(10),
                packet: bbb_server_core::connection::ClientboundPlayPacket::Login(_),
            }
        )));
        assert!(!world.has_unpersisted_departed_players());

        io.close(&mut world);
        let _ = std::fs::remove_dir_all(root);
    }
}
