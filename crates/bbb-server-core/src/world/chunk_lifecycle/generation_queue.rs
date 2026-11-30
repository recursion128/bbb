//! Ticket-driven generation off the world thread. Each refresh files newly
//! wanted targets as spatial tiles ordered nearest-to-player first and stages a
//! bounded prefetch window on the rayon pool. The world thread commits batches
//! in filing order while allowing spatially independent (`> BATCH_REACH`) ready
//! batches to proceed past a waiting head so terrain stays deterministic without
//! head-of-line stalls.

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

use bbb_server_persistence::Java26ChunkStatus;
use bbb_server_types::save::SaveResult;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::chunk::parallel_generation::{GenerationBatch, PendingGeneration};
use crate::chunk::ChunkStore;
use crate::chunk_sender::ChunkKey;
use crate::world::{LevelId, ServerWorld};

/// Batches whose FEATURES/LIGHT reach one another: two radius-four footprints.
const BATCH_REACH: i32 = 8;

/// The side of the chunk tile one batch covers. Size 6 gives four pairwise
/// non-overlapping (`abs_diff > 2`) targets per residue class for parallel
/// FEATURES waves while keeping single-wave tick spikes and low-core staging bounded.
const BATCH_TILE: i32 = 6;

/// Maximum batches staged concurrently on the rayon pool to prevent first-tick
/// flooding and avoid wasted work when players move past queued tiles.
const MAX_STAGED_BATCHES: usize = 6;

/// Upper bound on non-overlapping targets committed in one budgeted parallel wave.
fn parallel_wave_limit() -> usize {
    rayon::current_num_threads().clamp(1, 8)
}

fn targets_non_overlapping(a: ChunkKey, b: ChunkKey) -> bool {
    a.0.abs_diff(b.0) > 2 || a.1.abs_diff(b.1) > 2
}

fn boxes_within_reach(a: (i32, i32, i32, i32), b: (i32, i32, i32, i32)) -> bool {
    a.0 - BATCH_REACH <= b.2
        && b.0 <= a.2 + BATCH_REACH
        && a.1 - BATCH_REACH <= b.3
        && b.1 <= a.3 + BATCH_REACH
}

fn tile_distance_sq(tile: ChunkKey, centers: &[ChunkKey]) -> i64 {
    if centers.is_empty() {
        return 0;
    }
    let tile_cx = i64::from(tile.0) * i64::from(BATCH_TILE) + i64::from(BATCH_TILE) / 2;
    let tile_cz = i64::from(tile.1) * i64::from(BATCH_TILE) + i64::from(BATCH_TILE) / 2;
    centers
        .iter()
        .map(|&(px, pz)| {
            let dx = tile_cx - i64::from(px);
            let dz = tile_cz - i64::from(pz);
            dx * dx + dz * dz
        })
        .min()
        .unwrap_or(0)
}

/// Base world-thread commit budget per tick when no tick headroom is tracked.
pub(in crate::world) const COMMIT_BUDGET: Duration = Duration::from_millis(10);
/// Upper bound on adaptive world-thread commit budget when tick headroom permits.
pub(in crate::world) const COMMIT_BUDGET_MAX: Duration = Duration::from_millis(24);
/// Headroom reserved inside each tick for post-generation simulation and I/O.
pub(in crate::world) const COMMIT_TICK_HEADROOM: Duration = Duration::from_millis(14);

struct Batch {
    tile: ChunkKey,
    best_status: Option<Java26ChunkStatus>,
    requests: Vec<(ChunkKey, Java26ChunkStatus)>,
    full: VecDeque<ChunkKey>,
    loading: VecDeque<(ChunkKey, Java26ChunkStatus)>,
    stages: Option<PendingGeneration>,
    /// Whether `plan_generation` has already been invoked for this batch.
    staged: bool,
    /// The stage output is installed and the serial targets are being drained.
    installed: bool,
    dependency_stages: Option<PendingGeneration>,
    /// Dependencies already committed, so ones that do not advance are left to
    /// the FULL owner instead of being retried.
    attempted_dependencies: FxHashSet<ChunkKey>,
}

enum Step {
    /// Missing radius-1/radius-2 columns of wanted FULL targets, to INITIALIZE_LIGHT.
    Dependencies(Vec<(ChunkKey, Java26ChunkStatus)>),
    FullBatch(Vec<ChunkKey>),
    LoadingBatch(Vec<(ChunkKey, Java26ChunkStatus)>),
}

impl Batch {
    /// The next batched step, dropping targets whose ticket no longer wants
    /// them: a dropped ticket stops its generation the way vanilla's
    /// ChunkHolder stops scheduling once its level falls.
    fn next_step(
        &mut self,
        chunks: &ChunkStore,
        requested: &FxHashMap<ChunkKey, u16>,
        target_limit: usize,
        wanted: impl Fn(ChunkKey, Java26ChunkStatus) -> bool,
    ) -> Option<Step> {
        self.full
            .retain(|&target| wanted(target, Java26ChunkStatus::Full));
        if !self.full.is_empty() {
            let mut deps = Vec::new();
            let mut seen = FxHashSet::default();
            for &target in &self.full {
                for dependency in chunks.collect_full_dependencies(target, |chunk| {
                    requested.get(&chunk).is_some_and(|&status| {
                        status >= status_bit(Java26ChunkStatus::InitializeLight)
                    })
                }) {
                    if !self.attempted_dependencies.contains(&dependency)
                        && seen.insert(dependency)
                        && (target_limit == usize::MAX
                            || deps
                                .iter()
                                .all(|&(chosen, _)| targets_non_overlapping(chosen, dependency)))
                    {
                        self.attempted_dependencies.insert(dependency);
                        deps.push((dependency, Java26ChunkStatus::InitializeLight));
                        if deps.len() == target_limit {
                            return Some(Step::Dependencies(deps));
                        }
                    }
                }
            }
            if !deps.is_empty() {
                return Some(Step::Dependencies(deps));
            }
            let full = if target_limit == usize::MAX {
                self.full.drain(..).collect()
            } else {
                let mut selected = Vec::with_capacity(target_limit.min(self.full.len()));
                let mut remaining = VecDeque::with_capacity(self.full.len());
                while let Some(chunk) = self.full.pop_front() {
                    if selected.len() < target_limit
                        && selected
                            .iter()
                            .all(|&chosen| targets_non_overlapping(chosen, chunk))
                    {
                        selected.push(chunk);
                    } else {
                        remaining.push_back(chunk);
                    }
                }
                self.full = remaining;
                selected
            };
            return Some(Step::FullBatch(full));
        }
        let mut loading = Vec::new();
        if target_limit == usize::MAX {
            while let Some(target) = self.loading.pop_front() {
                if wanted(target.0, target.1) {
                    loading.push(target);
                }
            }
        } else {
            let mut remaining = VecDeque::with_capacity(self.loading.len());
            while let Some(target) = self.loading.pop_front() {
                if !wanted(target.0, target.1) {
                    continue;
                }
                if loading.len() < target_limit
                    && loading
                        .iter()
                        .all(|&(chosen, _)| targets_non_overlapping(chosen, target.0))
                {
                    loading.push(target);
                } else {
                    remaining.push_back(target);
                }
            }
            self.loading = remaining;
        }
        (!loading.is_empty()).then_some(Step::LoadingBatch(loading))
    }

    /// The chunk box the batch's targets span.
    fn bounds(&self) -> Option<(i32, i32, i32, i32)> {
        self.full
            .iter()
            .chain(self.loading.iter().map(|(chunk, _)| chunk))
            .fold(None, |bounds, &(x, z)| {
                Some(match bounds {
                    None => (x, z, x, z),
                    Some((min_x, min_z, max_x, max_z)) => {
                        (min_x.min(x), min_z.min(z), max_x.max(x), max_z.max(z))
                    }
                })
            })
    }
}

/// How far one commit call goes.
#[derive(Clone, Copy)]
pub(in crate::world) enum Commit {
    /// The first `n` batches, waiting for their stages.
    Wait(usize),
    /// Whatever is ready, until the deadline passes.
    Until(Instant),
}

impl Commit {
    fn install(self, stages: Option<&PendingGeneration>, chunks: &mut ChunkStore) -> bool {
        let Some(stages) = stages else {
            return true;
        };
        let output = match self {
            Self::Wait(_) => stages.wait(),
            Self::Until(_) => match stages.try_take() {
                Some(output) => output,
                None => return false,
            },
        };
        if let Some(output) = output {
            chunks.install_generation(output);
        }
        true
    }
}

#[derive(Default)]
pub(in crate::world) struct GenerationQueue {
    batches: VecDeque<Batch>,
    /// Filing adds a status only when it exceeds every queued request for the chunk.
    requested: FxHashMap<ChunkKey, u16>,
    in_flight: FxHashSet<ChunkKey>,
    failed: FxHashSet<ChunkKey>,
    /// A running mean of one serial step, so a budgeted commit does not start
    /// a step it cannot finish in time.
    step_estimate: Duration,
}

fn status_bit(status: Java26ChunkStatus) -> u16 {
    1 << status as u32
}

impl GenerationQueue {
    pub(in crate::world) fn is_empty(&self) -> bool {
        self.batches.is_empty()
    }

    pub(in crate::world) fn queued(&self, chunk: ChunkKey, status: Java26ChunkStatus) -> bool {
        self.requested
            .get(&chunk)
            .is_some_and(|&queued| queued >= status_bit(status))
    }

    fn push(&mut self, batch: Batch) {
        for &(chunk, status) in &batch.requests {
            *self.requested.entry(chunk).or_default() |= status_bit(status);
        }
        if let Some(stages) = &batch.stages {
            self.in_flight.extend(stages.columns());
        }
        self.batches.push_back(batch);
    }

    fn remove_at(&mut self, index: usize) {
        let batch = self.batches.remove(index).unwrap();
        for (chunk, status) in batch.requests {
            let bits = self.requested.get_mut(&chunk).unwrap();
            *bits &= !status_bit(status);
            if *bits == 0 {
                self.requested.remove(&chunk);
            }
        }
        if let Some(stages) = batch.stages {
            for chunk in stages.columns() {
                self.in_flight.remove(chunk);
            }
        }
    }

    fn staged_count(&self) -> usize {
        self.batches.iter().filter(|batch| batch.staged).count()
    }

    /// Moves the batches work on `chunks` could interleave with to the
    /// front, with every earlier batch those reach in turn, and returns how
    /// many there are. A batch it jumps reaches none of them, so committing
    /// out of filing order leaves the terrain as filing order would.
    fn front_reaching(&mut self, chunks: &[ChunkKey]) -> usize {
        let mut reach = chunks
            .iter()
            .map(|&(x, z)| (x, z, x, z))
            .collect::<Vec<_>>();
        let mut reaching = vec![false; self.batches.len()];
        for (index, batch) in self.batches.iter().enumerate().rev() {
            let Some(bounds) = batch.bounds() else {
                continue;
            };
            if reach.iter().any(|other| boxes_within_reach(bounds, *other)) {
                reaching[index] = true;
                reach.push(bounds);
            }
        }
        let count = reaching.iter().filter(|&&reaching| reaching).count();
        let mut flags = reaching.into_iter();
        let (front, rest): (VecDeque<_>, VecDeque<_>) = std::mem::take(&mut self.batches)
            .into_iter()
            .partition(|_| flags.next().unwrap());
        self.batches = front;
        self.batches.extend(rest);
        count
    }
}

/// Drops stage results nothing consumed once no batch is queued: a later
/// batch skipped the columns an earlier one computed and adopts them from here.
pub(in crate::world) fn clear_unclaimed_prefetch(chunks: &mut ChunkStore, queue: &GenerationQueue) {
    if queue.batches.is_empty() {
        chunks.clear_prefetched();
    }
}

fn generation_met(chunks: &ChunkStore, (x, z): ChunkKey, status: Java26ChunkStatus) -> bool {
    if status == Java26ChunkStatus::Full {
        chunks.validate_served_full_column(x, z).is_ok()
            && chunks.published_worldgen_entity_records(x, z).is_empty()
    } else {
        chunks
            .generation_status(x, z)
            .is_some_and(|current| current >= status)
    }
}

fn record_step_chunks(step: &Step, out: &mut Vec<ChunkKey>) {
    match step {
        Step::Dependencies(targets) | Step::LoadingBatch(targets) => {
            out.extend(targets.iter().map(|&(chunk, _)| chunk));
        }
        Step::FullBatch(chunks) => {
            out.extend(chunks.iter().copied());
        }
    }
}

impl ServerWorld {
    /// Files the targets no earlier batch covers, one batch per tile, ordered
    /// nearest-to-player first, and stages a bounded prefetch window.
    pub(super) fn queue_generation(
        &mut self,
        dimension: &LevelId,
        targets: Vec<(ChunkKey, Java26ChunkStatus)>,
        player_centers: &[ChunkKey],
    ) {
        let level = self.level_mut_by_id(dimension);
        let queue = &level.chunk_lifecycle.generation;
        let mut tiles = BTreeMap::<ChunkKey, Vec<(ChunkKey, Java26ChunkStatus)>>::new();
        for (chunk, status) in targets {
            if !queue.queued(chunk, status)
                && !queue.failed.contains(&chunk)
                && !generation_met(&level.chunks, chunk, status)
            {
                let tile = (
                    chunk.0.div_euclid(BATCH_TILE),
                    chunk.1.div_euclid(BATCH_TILE),
                );
                tiles.entry(tile).or_default().push((chunk, status));
            }
        }
        let pushed_any = !tiles.is_empty();
        if pushed_any {
            let mut tiles = tiles.into_iter().collect::<Vec<_>>();
            tiles.sort_by_key(|(tile, targets)| {
                let best = targets.iter().map(|&(_, status)| status).max();
                (
                    std::cmp::Reverse(best),
                    tile_distance_sq(*tile, player_centers),
                    *tile,
                )
            });
            for (tile, mut targets) in tiles {
                targets.sort_unstable();
                let best_status = targets.iter().map(|&(_, status)| status).max();
                let (full, loading): (Vec<_>, Vec<_>) = targets
                    .iter()
                    .copied()
                    .partition(|&(_, status)| status == Java26ChunkStatus::Full);
                let full = full.into_iter().map(|(chunk, _)| chunk).collect::<Vec<_>>();
                level.chunk_lifecycle.generation.push(Batch {
                    tile,
                    best_status,
                    requests: targets,
                    full: full.into(),
                    loading: loading.into(),
                    stages: None,
                    staged: false,
                    installed: false,
                    dependency_stages: None,
                    attempted_dependencies: FxHashSet::default(),
                });
            }
            self.reprioritize_unstaged_generation(dimension, player_centers);
        }
        self.pump_generation_prefetch(dimension, MAX_STAGED_BATCHES);
    }

    /// Re-sorts unstaged tiles nearest-to-player first and drops unstaged tiles
    /// whose targets are no longer covered by any ticket.
    pub(super) fn reprioritize_unstaged_generation(
        &mut self,
        dimension: &LevelId,
        player_centers: &[ChunkKey],
    ) {
        let level = self.level_mut_by_id(dimension);
        let levels = &level.chunk_lifecycle.loading_levels;
        let queue = &mut level.chunk_lifecycle.generation;
        if queue.batches.is_empty() {
            return;
        }
        if !levels.is_empty() {
            let mut idx = 0;
            while idx < queue.batches.len() {
                let drop_unstaged = {
                    let batch = &queue.batches[idx];
                    if batch.staged {
                        false
                    } else {
                        let any_full = batch.full.iter().any(|chunk| {
                            levels
                                .get(chunk)
                                .and_then(|&lvl| super::ChunkLifecycle::generation_status(lvl))
                                .is_some_and(|wanted| wanted >= Java26ChunkStatus::Full)
                        });
                        let any_loading = batch.loading.iter().any(|&(chunk, status)| {
                            levels
                                .get(&chunk)
                                .and_then(|&lvl| super::ChunkLifecycle::generation_status(lvl))
                                .is_some_and(|wanted| wanted >= status)
                        });
                        !any_full && !any_loading
                    }
                };
                if drop_unstaged {
                    queue.remove_at(idx);
                } else {
                    idx += 1;
                }
            }
        }
        let mut staged = VecDeque::with_capacity(queue.batches.len());
        let mut unstaged = Vec::new();
        for batch in std::mem::take(&mut queue.batches) {
            if batch.staged {
                staged.push_back(batch);
            } else {
                unstaged.push(batch);
            }
        }
        unstaged.sort_by_key(|batch| {
            (
                std::cmp::Reverse(batch.best_status),
                tile_distance_sq(batch.tile, player_centers),
                batch.tile,
            )
        });
        staged.extend(unstaged);
        queue.batches = staged;
    }

    fn stage_batch_at(&mut self, dimension: &LevelId, index: usize, prune_unwanted: bool) -> bool {
        let level = self.level_mut_by_id(dimension);
        let levels = &level.chunk_lifecycle.loading_levels;
        let queue = &mut level.chunk_lifecycle.generation;
        let Some(batch) = queue.batches.get(index) else {
            return false;
        };
        if batch.staged {
            return false;
        }
        let (full, loading) = if prune_unwanted && !levels.is_empty() {
            let full = batch
                .full
                .iter()
                .copied()
                .filter(|chunk| {
                    levels
                        .get(chunk)
                        .and_then(|&lvl| super::ChunkLifecycle::generation_status(lvl))
                        .is_some_and(|wanted| wanted >= Java26ChunkStatus::Full)
                })
                .collect::<Vec<_>>();
            let loading = batch
                .loading
                .iter()
                .copied()
                .filter(|&(chunk, status)| {
                    levels
                        .get(&chunk)
                        .and_then(|&lvl| super::ChunkLifecycle::generation_status(lvl))
                        .is_some_and(|wanted| wanted >= status)
                })
                .collect::<Vec<_>>();
            if full.is_empty() && loading.is_empty() {
                queue.remove_at(index);
                return false;
            }
            (full, loading)
        } else {
            (
                batch.full.iter().copied().collect::<Vec<_>>(),
                batch.loading.iter().copied().collect::<Vec<_>>(),
            )
        };
        // A planning failure leaves every stage to the commit, which reports it.
        let stages = level
            .chunks
            .plan_generation(&full, &loading, &queue.in_flight)
            .ok()
            .flatten()
            .map(GenerationBatch::spawn);
        if let Some(pending) = &stages {
            queue.in_flight.extend(pending.columns());
        }
        let batch = &mut queue.batches[index];
        batch.stages = stages;
        batch.staged = true;
        true
    }

    fn pump_generation_prefetch(&mut self, dimension: &LevelId, max_staged: usize) {
        let mut any_staged = false;
        loop {
            let next_unstaged = {
                let queue = &self.level_by_id(dimension).chunk_lifecycle.generation;
                if queue.staged_count() >= max_staged {
                    break;
                }
                queue.batches.iter().position(|batch| !batch.staged)
            };
            let Some(index) = next_unstaged else {
                break;
            };
            if self.stage_batch_at(dimension, index, true) {
                any_staged = true;
            }
        }
        if any_staged {
            // Planning restores the saved columns the batches read.
            self.reconcile_saved_column_accesses(dimension);
        }
    }

    /// Commits filed batches in order (skipping blocked heads for spatially
    /// independent ready batches in budgeted mode) and records advanced chunks
    /// for incremental promotion.
    pub(in crate::world) fn commit_generation(
        &mut self,
        dimension: &LevelId,
        commit: Commit,
    ) -> SaveResult<()> {
        let mut batches = match commit {
            Commit::Wait(batches) => batches,
            Commit::Until(_) => usize::MAX,
        };
        let mut stepped = false;
        self.pump_generation_prefetch(dimension, MAX_STAGED_BATCHES);
        while batches > 0 {
            if let Commit::Until(deadline) = commit {
                let queue = &self.level_by_id(dimension).chunk_lifecycle.generation;
                let estimate = if stepped {
                    queue.step_estimate
                } else {
                    Duration::ZERO
                };
                if Instant::now() + estimate >= deadline {
                    return Ok(());
                }
            }
            let (idx, resumed_dependencies) = match commit {
                Commit::Wait(_) => {
                    let mut staged_head = false;
                    loop {
                        let head_state = self
                            .level_by_id(dimension)
                            .chunk_lifecycle
                            .generation
                            .batches
                            .front()
                            .map(|batch| batch.staged);
                        match head_state {
                            None => return Ok(()),
                            Some(true) => break,
                            Some(false) => {
                                staged_head |= self.stage_batch_at(dimension, 0, false);
                            }
                        }
                    }
                    if staged_head {
                        self.reconcile_saved_column_accesses(dimension);
                    }
                    let level = self.level_mut_by_id(dimension);
                    let front = level
                        .chunk_lifecycle
                        .generation
                        .batches
                        .front_mut()
                        .unwrap();
                    if !front.installed {
                        commit.install(front.stages.as_ref(), &mut level.chunks);
                        front.installed = true;
                    }
                    let resumed = front.dependency_stages.is_some();
                    if resumed {
                        commit.install(front.dependency_stages.as_ref(), &mut level.chunks);
                        front.dependency_stages = None;
                    }
                    (0, resumed)
                }
                Commit::Until(_) => {
                    // Never starve batch 0 even if `front_reaching` moved an unstaged batch there.
                    let mut staged_head = false;
                    while self
                        .level_by_id(dimension)
                        .chunk_lifecycle
                        .generation
                        .batches
                        .front()
                        .is_some_and(|batch| !batch.staged)
                    {
                        staged_head |= self.stage_batch_at(dimension, 0, true);
                    }
                    if staged_head {
                        self.reconcile_saved_column_accesses(dimension);
                    }
                    let level = self.level_mut_by_id(dimension);
                    let queue = &mut level.chunk_lifecycle.generation;
                    if queue.batches.is_empty() {
                        return Ok(());
                    }
                    let mut blocked_bounds = Vec::new();
                    let mut selected = None;
                    for index in 0..queue.batches.len() {
                        let batch = &mut queue.batches[index];
                        if !batch.staged {
                            break;
                        }
                        let bounds = batch.bounds();
                        if bounds.is_some_and(|b| {
                            blocked_bounds
                                .iter()
                                .any(|other| boxes_within_reach(b, *other))
                        }) {
                            if let Some(b) = bounds {
                                blocked_bounds.push(b);
                            }
                            continue;
                        }
                        if !batch.installed {
                            if !commit.install(batch.stages.as_ref(), &mut level.chunks) {
                                if let Some(b) = bounds {
                                    blocked_bounds.push(b);
                                }
                                continue;
                            }
                            batch.installed = true;
                        }
                        let resumed = batch.dependency_stages.is_some();
                        if resumed {
                            if !commit.install(batch.dependency_stages.as_ref(), &mut level.chunks)
                            {
                                if let Some(b) = bounds {
                                    blocked_bounds.push(b);
                                }
                                continue;
                            }
                            batch.dependency_stages = None;
                        }
                        selected = Some((index, resumed));
                        break;
                    }
                    match selected {
                        Some(choice) => choice,
                        None => return Ok(()),
                    }
                }
            };
            let step = {
                let level = self.level_mut_by_id(dimension);
                let levels = &level.chunk_lifecycle.loading_levels;
                let wanted = |chunk, status| {
                    levels
                        .get(&chunk)
                        .and_then(|&level| super::ChunkLifecycle::generation_status(level))
                        .is_some_and(|wanted| wanted >= status)
                };
                let target_limit = match commit {
                    Commit::Until(_) => parallel_wave_limit(),
                    Commit::Wait(_) => usize::MAX,
                };
                let queue = &mut level.chunk_lifecycle.generation;
                let batch = &mut queue.batches[idx];
                batch.next_step(&level.chunks, &queue.requested, target_limit, wanted)
            };
            let Some(step) = step else {
                let level = self.level_mut_by_id(dimension);
                let queue = &mut level.chunk_lifecycle.generation;
                queue.remove_at(idx);
                clear_unclaimed_prefetch(&mut level.chunks, queue);
                batches -= 1;
                self.pump_generation_prefetch(dimension, MAX_STAGED_BATCHES);
                continue;
            };
            if matches!(commit, Commit::Until(_)) && !resumed_dependencies {
                if let Step::Dependencies(targets) = &step {
                    // Earlier commits may have advanced these columns since filing.
                    // Stage the current inputs before running their serial FEATURES.
                    let spawned = {
                        let level = self.level_mut_by_id(dimension);
                        level
                            .chunks
                            .plan_generation(&[], targets, &FxHashSet::default())
                            .ok()
                            .flatten()
                            .map(GenerationBatch::spawn)
                    };
                    if let Some(pending) = spawned {
                        let batch = &mut self
                            .level_mut_by_id(dimension)
                            .chunk_lifecycle
                            .generation
                            .batches[idx];
                        batch.dependency_stages = Some(pending);
                        for (chunk, _) in targets {
                            batch.attempted_dependencies.remove(chunk);
                        }
                        self.reconcile_saved_column_accesses(dimension);
                        continue;
                    }
                }
            }
            let started = Instant::now();
            // Live writes since filing leave lit columns uncorrected; relighting
            // them first lets the batch demote and relight its neighbours.
            let committed = self
                .level_mut_by_id(dimension)
                .chunks
                .flush_live_relights()
                .and_then(|()| match &step {
                    // A refused dependency is the FULL owner's to report.
                    Step::Dependencies(targets) => {
                        if self
                            .level_mut_by_id(dimension)
                            .chunks
                            .ensure_loading_generation(targets)
                            .is_err()
                            && targets.len() > 1
                        {
                            for target in targets {
                                let _ = self
                                    .level_mut_by_id(dimension)
                                    .chunks
                                    .ensure_loading_generation(std::slice::from_ref(target));
                            }
                        }
                        Ok(())
                    }
                    Step::FullBatch(chunks) => self.prepare_full_chunk_columns(dimension, chunks),
                    Step::LoadingBatch(targets) => self
                        .level_mut_by_id(dimension)
                        .chunks
                        .ensure_loading_generation(targets),
                });
            let elapsed = started.elapsed();
            stepped = true;
            let lifecycle = &mut self.level_mut_by_id(dimension).chunk_lifecycle;
            record_step_chunks(&step, &mut lifecycle.committed_since_promotion);
            lifecycle.settled = None;
            lifecycle.generation.step_estimate =
                (lifecycle.generation.step_estimate * 7 + elapsed) / 8;
            // A column the pipeline refuses is not filed again; a budgeted
            // commit leaves it unloaded instead of stopping the level's tick.
            if let Err(error) = committed {
                match step {
                    Step::Dependencies(_) => {}
                    Step::FullBatch(chunks) => {
                        if chunks.len() <= 1 {
                            self.fail_generation_target(dimension, commit, idx, chunks[0], error)?;
                        } else {
                            let mut any_failed = false;
                            for &chunk in &chunks {
                                if let Err(single_err) =
                                    self.prepare_full_chunk_columns(dimension, &[chunk])
                                {
                                    any_failed = true;
                                    self.fail_generation_target(
                                        dimension, commit, idx, chunk, single_err,
                                    )?;
                                }
                            }
                            if !any_failed {
                                self.fail_generation_target(
                                    dimension, commit, idx, chunks[0], error,
                                )?;
                            }
                        }
                    }
                    Step::LoadingBatch(targets) => {
                        if targets.len() <= 1 {
                            self.fail_generation_target(
                                dimension,
                                commit,
                                idx,
                                targets[0].0,
                                error,
                            )?;
                        } else {
                            let mut any_failed = false;
                            for &target in &targets {
                                if let Err(single_err) = self
                                    .level_mut_by_id(dimension)
                                    .chunks
                                    .ensure_loading_generation(&[target])
                                {
                                    any_failed = true;
                                    self.fail_generation_target(
                                        dimension, commit, idx, target.0, single_err,
                                    )?;
                                }
                            }
                            if !any_failed {
                                self.fail_generation_target(
                                    dimension,
                                    commit,
                                    idx,
                                    targets[0].0,
                                    error,
                                )?;
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn fail_generation_target(
        &mut self,
        dimension: &LevelId,
        commit: Commit,
        batch_index: usize,
        target: ChunkKey,
        error: bbb_server_types::save::SaveError,
    ) -> SaveResult<()> {
        let level = self.level_mut_by_id(dimension);
        level.chunk_lifecycle.generation.failed.insert(target);
        if let Commit::Wait(_) = commit {
            level.chunk_lifecycle.generation.remove_at(batch_index);
            clear_unclaimed_prefetch(&mut level.chunks, &level.chunk_lifecycle.generation);
            return Err(error);
        }
        tracing::warn!(event = "world.chunk_generation_failed", ?target, %error);
        Ok(())
    }

    /// Generation outside the queue commits the batches it could interleave
    /// with first, so it never overtakes them; batches out of its reach wait.
    pub(in crate::world) fn commit_generation_near(
        &mut self,
        dimension: &LevelId,
        chunks: &[ChunkKey],
    ) -> SaveResult<()> {
        let reaching = self
            .level_mut_by_id(dimension)
            .chunk_lifecycle
            .generation
            .front_reaching(chunks);
        self.commit_generation(dimension, Commit::Wait(reaching))
    }

    #[cfg(test)]
    pub(crate) fn queue_full_generation_for_test(
        &mut self,
        dimension: bbb_server_types::save::Java26BuiltinDimension,
        chunk: ChunkKey,
    ) {
        self.queue_generation(
            &dimension.into(),
            vec![(chunk, Java26ChunkStatus::Full)],
            &[],
        );
    }

    #[cfg(test)]
    pub(crate) fn finish_generation_for_test(&mut self) {
        for dimension in self.levels.keys().collect::<Vec<_>>() {
            self.commit_generation(&dimension, Commit::Wait(usize::MAX))
                .unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn promoted_requests_remain_queued_when_an_earlier_batch_retires() {
        let mut queue = GenerationQueue::default();
        for (chunk, status) in [
            ((-100_i32, -100_i32), Java26ChunkStatus::Full),
            ((2_i32, 2_i32), Java26ChunkStatus::Biomes),
            ((2_i32, 2_i32), Java26ChunkStatus::Full),
        ] {
            let tile = (
                chunk.0.div_euclid(BATCH_TILE),
                chunk.1.div_euclid(BATCH_TILE),
            );
            queue.push(Batch {
                tile,
                best_status: Some(status),
                requests: vec![(chunk, status)],
                full: if status == Java26ChunkStatus::Full {
                    [chunk].into()
                } else {
                    VecDeque::new()
                },
                loading: if status == Java26ChunkStatus::Full {
                    VecDeque::new()
                } else {
                    [(chunk, status)].into()
                },
                stages: None,
                staged: true,
                installed: false,
                dependency_stages: None,
                attempted_dependencies: FxHashSet::default(),
            });
        }
        assert_eq!(queue.front_reaching(&[(2, 2)]), 2);
        queue.remove_at(0);
        assert!(queue.queued((2, 2), Java26ChunkStatus::Full));
        queue.remove_at(0);
        assert!(!queue.queued((2, 2), Java26ChunkStatus::Biomes));
        assert!(queue.queued((-100, -100), Java26ChunkStatus::Full));
    }

    #[test]
    fn queue_orders_tiles_nearest_to_player_and_caps_staged_window() {
        let mut world = ServerWorld::new(crate::world::ServerWorldConfig::default()).unwrap();
        let dim = LevelId::from(bbb_server_types::save::Java26BuiltinDimension::Overworld);
        let mut targets = Vec::new();
        for tx in -3_i32..=3 {
            for tz in -3_i32..=3 {
                targets.push((
                    (tx * BATCH_TILE + 4, tz * BATCH_TILE + 4),
                    Java26ChunkStatus::Full,
                ));
            }
        }
        let player_center = (2 * BATCH_TILE + 4, 2 * BATCH_TILE + 4);
        world.queue_generation(&dim, targets, &[player_center]);
        let queue = &world.level_by_id(&dim).chunk_lifecycle.generation;
        assert_eq!(queue.batches.len(), 49);
        assert_eq!(queue.staged_count(), MAX_STAGED_BATCHES);
        assert_eq!(queue.batches[0].tile, (2, 2));

        // Moving the player to the opposite corner reprioritizes unstaged tiles.
        let new_center = (-3 * BATCH_TILE + 4, -3 * BATCH_TILE + 4);
        world.reprioritize_unstaged_generation(&dim, &[new_center]);
        let queue = &world.level_by_id(&dim).chunk_lifecycle.generation;
        let first_unstaged = queue
            .batches
            .iter()
            .find(|batch| !batch.staged)
            .expect("unstaged tiles remain");
        assert_eq!(first_unstaged.tile, (-3, -3));
    }

    #[test]
    fn partial_ticket_drop_does_not_lose_chunk_from_unstaged_batch() {
        let mut world = ServerWorld::new(crate::world::ServerWorldConfig::default()).unwrap();
        let dim = LevelId::from(bbb_server_types::save::Java26BuiltinDimension::Overworld);
        // Fill the staged window with near tiles so the far tile stays unstaged.
        let mut targets = Vec::new();
        for tx in 0..MAX_STAGED_BATCHES as i32 {
            targets.push(((tx * BATCH_TILE, 0), Java26ChunkStatus::Full));
        }
        let chunk_a = (10 * BATCH_TILE, 0);
        let chunk_b = (10 * BATCH_TILE + 1, 0);
        targets.push((chunk_a, Java26ChunkStatus::Full));
        targets.push((chunk_b, Java26ChunkStatus::Full));
        world.queue_generation(&dim, targets, &[(0, 0)]);

        // Level 33 requests FULL only for chunk_a (distance-1 chunk_b drops to level 34 / InitializeLight).
        world
            .level_mut_by_id(&dim)
            .chunk_lifecycle
            .rebuild([(chunk_a, chunk_a, 33)]);
        world.reprioritize_unstaged_generation(&dim, &[(0, 0)]);

        let far_batch = world
            .level_by_id(&dim)
            .chunk_lifecycle
            .generation
            .batches
            .iter()
            .find(|batch| batch.tile == (10, 0))
            .expect("partially wanted unstaged batch remains queued");
        assert!(far_batch.full.contains(&chunk_a));
        assert!(
            far_batch.full.contains(&chunk_b),
            "chunk_b must remain in batch.full while still marked in queue.requested"
        );
    }

    #[test]
    fn budgeted_next_step_batches_pairwise_non_overlapping_targets() {
        let world = ServerWorld::new(crate::world::ServerWorldConfig::default()).unwrap();
        let store =
            world.chunk_store_for_test(bbb_server_types::save::Java26BuiltinDimension::Overworld);
        let requested = FxHashMap::default();
        let mut batch = Batch {
            tile: (0, 0),
            best_status: Some(Java26ChunkStatus::Full),
            requests: Vec::new(),
            full: [(0, 0), (1, 0), (3, 0), (0, 3), (3, 3), (4, 0)].into(),
            loading: VecDeque::new(),
            stages: None,
            staged: true,
            installed: true,
            dependency_stages: None,
            attempted_dependencies: FxHashSet::default(),
        };
        let Some(Step::FullBatch(wave_one)) = batch.next_step(store, &requested, 4, |_, _| true)
        else {
            panic!("expected FullBatch");
        };
        assert_eq!(wave_one, vec![(0, 0), (3, 0), (0, 3), (3, 3)]);
        let Some(Step::FullBatch(wave_two)) = batch.next_step(store, &requested, 4, |_, _| true)
        else {
            panic!("expected second FullBatch");
        };
        assert_eq!(wave_two, vec![(1, 0), (4, 0)]);
        assert!(batch.next_step(store, &requested, 4, |_, _| true).is_none());
    }
}
