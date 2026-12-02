//! Client-side shulker box lid state and the shulker box block-model render
//! source.
//!
//! Vanilla drives the shulker box lid with a per-block-entity state machine
//! (`ShulkerBoxBlockEntity.java`): the server's opener counter fires
//! `Level.blockEvent(pos, block, 1, openCount)` on every open/close
//! (`ShulkerBoxBlockEntity.startOpen`/`stopOpen`, java:174/187), the client's
//! `Level.blockEvent` dispatches the event to the block state at that
//! position, and `ShulkerBoxBlockEntity.triggerEvent(1, count)` (java:140-155)
//! sets `animationStatus = OPENING` when the count is exactly `1` and
//! `CLOSING` when it is `0` (any other count only updates the opener count).
//! Each client tick `ShulkerBoxBlockEntity.updateAnimation` (java:66-101)
//! copies `progressOld = progress` and steps `progress` by `0.1` toward the
//! status target, latching `OPENED`/`CLOSED` at the clamps. bbb has no
//! per-position block-entity objects, so the same state machine lives here as
//! a flat `Vec<ShulkerBoxLidState>` on the `WorldStore`, keyed by block
//! position and fed by `apply_block_event`.
//!
//! The render projection (`shulker_box_model_source_states`) enumerates
//! shulker box blocks straight from the chunk block states — mirroring how
//! the vanilla client materialises a `ShulkerBoxBlockEntity` per shulker box
//! block state — with `ShulkerBoxRenderer.extractRenderState` fields: the
//! six-way `FACING`, the block-id dye color (`ShulkerBoxBlock.getColor`), and
//! `getProgress(partialTicks) = lerp(partial, progressOld, progress)`.

use crate::chunks::BlockFamily;
use serde::{Deserialize, Serialize};

use crate::{BlockPos, ChunkColumn, WorldStore};

/// Vanilla `ShulkerBoxBlockEntity.updateAnimation` per-tick progress step
/// (`0.1F`, `OPENING_TICK_LENGTH = 10`).
const VANILLA_SHULKER_BOX_PROGRESS_STEP: f32 = 0.1;
/// `updateAnimation` saturates within 10 steps and `progressOld` catches up
/// one tick later, so batching more than 11 ticks is indistinguishable from 11.
const SHULKER_BOX_SATURATION_TICKS: u32 = 11;

/// Vanilla `DyeColor` in id order: the sixteen `minecraft:<color>_shulker_box`
/// blocks. The undyed `minecraft:shulker_box` carries no color (vanilla
/// `ShulkerBoxBlockEntity.color == null` selects the default
/// `entity/shulker/shulker` sprite).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ShulkerBoxColorKind {
    White,
    Orange,
    Magenta,
    LightBlue,
    Yellow,
    Lime,
    Pink,
    Gray,
    LightGray,
    Cyan,
    Purple,
    Blue,
    Brown,
    Green,
    Red,
    Black,
}

/// The shulker box block state's six-way `facing` property
/// (`ShulkerBoxBlock.FACING = DirectionalBlock.FACING`, default `UP` —
/// `ShulkerBoxBlock.java:48/60`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ShulkerBoxFacing {
    Down,
    Up,
    North,
    South,
    West,
    East,
}

impl ShulkerBoxFacing {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "down" => Some(Self::Down),
            "up" => Some(Self::Up),
            "north" => Some(Self::North),
            "south" => Some(Self::South),
            "west" => Some(Self::West),
            "east" => Some(Self::East),
            _ => None,
        }
    }

    pub(crate) fn step(self) -> [i32; 3] {
        match self {
            Self::Down => [0, -1, 0],
            Self::Up => [0, 1, 0],
            Self::North => [0, 0, -1],
            Self::South => [0, 0, 1],
            Self::West => [-1, 0, 0],
            Self::East => [1, 0, 0],
        }
    }
}

/// Vanilla `ShulkerBoxBlockEntity.AnimationStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ShulkerBoxAnimationStatus {
    Closed,
    Opening,
    Opened,
    Closing,
}

/// One shulker box's `ShulkerBoxBlockEntity` lid state (`animationStatus` /
/// `progress` / `progressOld`), keyed by the block position.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ShulkerBoxLidState {
    pub pos: BlockPos,
    pub status: ShulkerBoxAnimationStatus,
    pub progress: f32,
    pub o_progress: f32,
}

/// One shulker box block's per-frame render source: the vanilla
/// `ShulkerBoxRenderState` fields except light (sampled on the projection
/// side, like entity light).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShulkerBoxModelSourceState {
    pub pos: BlockPos,
    /// Vanilla `ShulkerBoxRenderState.color = blockEntity.getColor()` — the
    /// block id's dye color, `None` for the undyed `minecraft:shulker_box`.
    pub color: Option<ShulkerBoxColorKind>,
    /// Vanilla `ShulkerBoxRenderState.direction`
    /// (`state.getValueOrElse(FACING, Direction.UP)`).
    pub facing: ShulkerBoxFacing,
    /// Vanilla `ShulkerBoxRenderState.progress =
    /// blockEntity.getProgress(partialTicks)` — the raw `0..=1` lid progress
    /// the renderer turns into the lid lift/twist
    /// (`ShulkerBoxModel.setupAnim`).
    pub progress: f32,
}

/// Maps a shulker-box-family block name to its dye color: `Some(None)` for
/// the undyed `minecraft:shulker_box`, `Some(Some(color))` for the sixteen
/// `minecraft:<color>_shulker_box` blocks, `None` for every other block.
pub fn shulker_box_color_for_block_name(block_name: &str) -> Option<Option<ShulkerBoxColorKind>> {
    match block_name {
        "minecraft:shulker_box" => Some(None),
        "minecraft:white_shulker_box" => Some(Some(ShulkerBoxColorKind::White)),
        "minecraft:orange_shulker_box" => Some(Some(ShulkerBoxColorKind::Orange)),
        "minecraft:magenta_shulker_box" => Some(Some(ShulkerBoxColorKind::Magenta)),
        "minecraft:light_blue_shulker_box" => Some(Some(ShulkerBoxColorKind::LightBlue)),
        "minecraft:yellow_shulker_box" => Some(Some(ShulkerBoxColorKind::Yellow)),
        "minecraft:lime_shulker_box" => Some(Some(ShulkerBoxColorKind::Lime)),
        "minecraft:pink_shulker_box" => Some(Some(ShulkerBoxColorKind::Pink)),
        "minecraft:gray_shulker_box" => Some(Some(ShulkerBoxColorKind::Gray)),
        "minecraft:light_gray_shulker_box" => Some(Some(ShulkerBoxColorKind::LightGray)),
        "minecraft:cyan_shulker_box" => Some(Some(ShulkerBoxColorKind::Cyan)),
        "minecraft:purple_shulker_box" => Some(Some(ShulkerBoxColorKind::Purple)),
        "minecraft:blue_shulker_box" => Some(Some(ShulkerBoxColorKind::Blue)),
        "minecraft:brown_shulker_box" => Some(Some(ShulkerBoxColorKind::Brown)),
        "minecraft:green_shulker_box" => Some(Some(ShulkerBoxColorKind::Green)),
        "minecraft:red_shulker_box" => Some(Some(ShulkerBoxColorKind::Red)),
        "minecraft:black_shulker_box" => Some(Some(ShulkerBoxColorKind::Black)),
        _ => None,
    }
}

impl WorldStore {
    /// Applies a `BlockEvent` to the shulker box lid tracker, transcribing
    /// the client dispatch chain `Level.blockEvent` ->
    /// `BaseEntityBlock.triggerEvent` -> `ShulkerBoxBlockEntity.triggerEvent`
    /// (java:140-155): only event id `1` (`EVENT_SET_OPEN_COUNT`) on a block
    /// position whose *current* block state is a shulker box reaches the
    /// block entity; a count of exactly `1` starts `OPENING`, a count of `0`
    /// starts `CLOSING`, and any other count only updates the opener count
    /// (no animation change).
    pub(crate) fn update_shulker_box_lid_from_block_event(
        &mut self,
        pos: BlockPos,
        b0: u8,
        b1: u8,
    ) -> bool {
        if b0 != 1 {
            return false;
        }
        let is_shulker_box = self
            .block_view(pos)
            .and_then(|probe| probe.block_name)
            .and_then(shulker_box_color_for_block_name)
            .is_some();
        if !is_shulker_box {
            return false;
        }
        let status = match b1 {
            0 => ShulkerBoxAnimationStatus::Closing,
            1 => ShulkerBoxAnimationStatus::Opening,
            // Vanilla still accepts the event and updates `openCount`; bbb
            // does not project that non-rendered counter.
            _ => return true,
        };
        self.shulker_box_lid_index
            .sync_if_stale(&self.shulker_box_lids, |lid| lid.pos);
        if let Some(index) = self
            .shulker_box_lid_index
            .get(&self.shulker_box_lids, pos, |lid| lid.pos)
        {
            self.shulker_box_lids[index].status = status;
        } else {
            let index = self.shulker_box_lids.len();
            self.shulker_box_lids.push(ShulkerBoxLidState {
                pos,
                status,
                progress: 0.0,
                o_progress: 0.0,
            });
            self.shulker_box_lid_index.0.insert(pos, index);
        }
        true
    }

    /// Advances every tracked shulker box lid by `ticks` client ticks,
    /// transcribing `ShulkerBoxBlockEntity.updateAnimation`
    /// (`ShulkerBoxBlockEntity.java:70-101`) and `moveCollidedEntities`
    /// (`ShulkerBoxBlockEntity.java:112-132`): `progressOld = progress`, then
    /// step `0.1` toward the status target — `OPENING` latches `OPENED` at
    /// `1.0` and displaces intersecting non-spectator entities in the swept
    /// volume, while `CLOSING` latches `CLOSED` at `0.0`. Entries whose block
    /// is no longer a shulker box (destroyed or unloaded — vanilla drops the
    /// block entity with the block/chunk) and entries fully at rest closed are
    /// pruned so the tracker only holds animating or open lids.
    pub fn advance_shulker_box_lid_ticks(&mut self, ticks: u32) {
        if ticks == 0 || self.shulker_box_lids.is_empty() {
            return;
        }
        let initial_len = self.shulker_box_lids.len();
        let mut lids = std::mem::take(&mut self.shulker_box_lids);
        lids.retain(|lid| self.shulker_box_facing_at(lid.pos).is_some());
        let pruned_before = lids.len() != initial_len;
        self.shulker_box_lids = lids;
        if pruned_before {
            self.shulker_box_lid_index
                .rebuild(&self.shulker_box_lids, |lid| lid.pos);
        } else {
            self.shulker_box_lid_index
                .sync_if_stale(&self.shulker_box_lids, |lid| lid.pos);
        }

        let steps = ticks.min(SHULKER_BOX_SATURATION_TICKS);
        for _ in 0..steps {
            for index in 0..self.shulker_box_lids.len() {
                let (pos, progress_old, progress, opening_tick) = {
                    let lid = &mut self.shulker_box_lids[index];
                    lid.o_progress = lid.progress;
                    let mut opening_tick = false;
                    match lid.status {
                        ShulkerBoxAnimationStatus::Closed => lid.progress = 0.0,
                        ShulkerBoxAnimationStatus::Opened => lid.progress = 1.0,
                        ShulkerBoxAnimationStatus::Opening => {
                            lid.progress += VANILLA_SHULKER_BOX_PROGRESS_STEP;
                            if lid.progress >= 1.0 {
                                lid.status = ShulkerBoxAnimationStatus::Opened;
                                lid.progress = 1.0;
                            }
                            opening_tick = true;
                        }
                        ShulkerBoxAnimationStatus::Closing => {
                            lid.progress -= VANILLA_SHULKER_BOX_PROGRESS_STEP;
                            if lid.progress <= 0.0 {
                                lid.status = ShulkerBoxAnimationStatus::Closed;
                                lid.progress = 0.0;
                            }
                        }
                    }
                    (lid.pos, lid.o_progress, lid.progress, opening_tick)
                };
                if opening_tick {
                    if let Some(facing) = self.shulker_box_facing_at(pos) {
                        self.move_entities_for_shulker_box_tick(
                            pos,
                            facing,
                            progress_old,
                            progress,
                        );
                    }
                }
            }
        }

        let len_before_close_prune = self.shulker_box_lids.len();
        self.shulker_box_lids.retain(|lid| {
            lid.status != ShulkerBoxAnimationStatus::Closed
                || lid.progress > 0.0
                || lid.o_progress > 0.0
        });
        if self.shulker_box_lids.len() != len_before_close_prune {
            self.shulker_box_lid_index
                .rebuild(&self.shulker_box_lids, |lid| lid.pos);
        }
    }

    fn shulker_box_facing_at(&self, pos: BlockPos) -> Option<ShulkerBoxFacing> {
        let probe = self.block_view(pos)?;
        let block_state = self.registries.block_state(probe.block_state_id)?;
        shulker_box_color_for_block_name(&block_state.name)?;
        // Vanilla `state.getValue(ShulkerBoxBlock.FACING)` (default `UP`).
        Some(
            block_state
                .properties
                .get("facing")
                .and_then(|value| ShulkerBoxFacing::parse(value))
                .unwrap_or(ShulkerBoxFacing::Up),
        )
    }

    /// Vanilla `ShulkerBoxBlockEntity.getProgress(partialTick)`:
    /// `Mth.lerp(a, progressOld, progress)`. `0.0` for untracked positions (a
    /// shulker box that never received an open-count event rests closed).
    pub fn shulker_box_progress_at(&self, pos: BlockPos, partial_tick: f32) -> f32 {
        self.shulker_box_lid_index
            .get(&self.shulker_box_lids, pos, |lid| lid.pos)
            .map(|index| {
                let lid = &self.shulker_box_lids[index];
                lid.o_progress + (lid.progress - lid.o_progress) * partial_tick
            })
            .unwrap_or(0.0)
    }

    pub fn shulker_box_lid_states(&self) -> &[ShulkerBoxLidState] {
        &self.shulker_box_lids
    }

    /// Enumerates every shulker box block in the loaded chunks as a render
    /// source, deriving color/facing from the block state (the vanilla client
    /// materialises a `ShulkerBoxBlockEntity` per shulker box block state;
    /// the color it carries is the block id's dye color) and the per-frame
    /// progress from the lid tracker. Sections whose block palette holds no
    /// shulker box state are skipped wholesale, mirroring the chest/sign
    /// palette pre-check. Sorted by position for a deterministic frame order.
    pub fn shulker_box_model_source_states(
        &self,
        partial_tick: f32,
    ) -> Vec<ShulkerBoxModelSourceState> {
        self.shulker_box_model_source_states_matching(partial_tick, |_| true)
    }

    pub fn shulker_box_model_source_states_matching(
        &self,
        partial_tick: f32,
        include: impl Fn(BlockPos) -> bool,
    ) -> Vec<ShulkerBoxModelSourceState> {
        let mut states = Vec::new();
        for chunk in self.chunks.with_family(BlockFamily::ShulkerBox) {
            self.collect_chunk_shulker_box_model_source_states(
                chunk,
                partial_tick,
                &include,
                &mut states,
            );
        }
        states.sort_by_key(|state| (state.pos.y, state.pos.z, state.pos.x));
        states
    }

    fn collect_chunk_shulker_box_model_source_states(
        &self,
        chunk: &ChunkColumn,
        partial_tick: f32,
        include: &impl Fn(BlockPos) -> bool,
        states: &mut Vec<ShulkerBoxModelSourceState>,
    ) {
        for (pos, state_id) in self.chunks.family_blocks(
            chunk.pos,
            BlockFamily::ShulkerBox,
            self.dimension.min_section_y(),
        ) {
            if !include(pos) {
                continue;
            }
            let block_state = self.registries.block_state(state_id).unwrap();
            let color = shulker_box_color_for_block_name(&block_state.name).unwrap();
            // Vanilla `getValueOrElse(ShulkerBoxBlock.FACING, Direction.UP)`.
            let facing = block_state
                .properties
                .get("facing")
                .and_then(|value| ShulkerBoxFacing::parse(value))
                .unwrap_or(ShulkerBoxFacing::Up);
            states.push(ShulkerBoxModelSourceState {
                pos,
                color,
                facing,
                progress: self.shulker_box_progress_at(pos, partial_tick),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PaletteKind;
    use crate::{
        ChunkPos, ChunkSection, ChunkState, LightData, PaletteDomain, PalettedContainerData,
        WorldDimension,
    };
    use bbb_protocol::packets::{
        BlockEvent as ProtocolBlockEvent, BlockPos as ProtocolBlockPos, BlockUpdate,
    };
    use std::collections::BTreeMap;

    fn world_with_air_chunk() -> WorldStore {
        let mut world = WorldStore::with_dimension(WorldDimension {
            min_y: 0,
            height: 16,
        });
        world.insert_decoded_chunk(ChunkColumn {
            pos: ChunkPos { x: 0, z: 0 },
            state: ChunkState::Decoded,
            heightmaps: Vec::new(),
            sections: vec![std::sync::Arc::new(ChunkSection {
                non_empty_block_count: 0,
                fluid_count: 0,
                block_states: single_value_container(
                    PaletteDomain::BlockStates,
                    4096,
                    crate::vanilla_air_block_state_id(),
                ),
                biomes: single_value_container(PaletteDomain::Biomes, 64, 0),
            })],
            block_entities: std::sync::Arc::default(),
            light: LightData::default(),
        });
        world
    }

    fn single_value_container(
        domain: PaletteDomain,
        entry_count: usize,
        global_id: i32,
    ) -> PalettedContainerData {
        PalettedContainerData {
            domain,
            bits_per_entry: 0,
            palette_kind: PaletteKind::SingleValue,
            palette_global_ids: vec![global_id],
            packed_data: Vec::new(),
            entry_count,
        }
    }

    fn set_block(world: &mut WorldStore, pos: BlockPos, name: &str, properties: &[(&str, &str)]) {
        let properties: BTreeMap<String, String> = properties
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        let state_id = world
            .registries
            .block_state_id_by_name_and_properties(name, &properties)
            .unwrap_or_else(|| panic!("no registered state for {name} {properties:?}"));
        assert!(world.apply_block_update(BlockUpdate {
            pos: ProtocolBlockPos {
                x: pos.x,
                y: pos.y,
                z: pos.z,
            },
            block_state_id: state_id,
        }));
    }

    fn set_shulker_box(world: &mut WorldStore, pos: BlockPos, name: &str, facing: &str) {
        set_block(world, pos, name, &[("facing", facing)]);
    }

    fn send_block_event(world: &mut WorldStore, pos: BlockPos, b0: u8, b1: u8) {
        world.apply_block_event(ProtocolBlockEvent {
            pos: ProtocolBlockPos {
                x: pos.x,
                y: pos.y,
                z: pos.z,
            },
            b0,
            b1,
            block_id: 0,
        });
    }

    #[test]
    fn maps_shulker_box_block_names_to_colors() {
        assert_eq!(
            shulker_box_color_for_block_name("minecraft:shulker_box"),
            Some(None)
        );
        assert_eq!(
            shulker_box_color_for_block_name("minecraft:light_blue_shulker_box"),
            Some(Some(ShulkerBoxColorKind::LightBlue))
        );
        assert_eq!(
            shulker_box_color_for_block_name("minecraft:black_shulker_box"),
            Some(Some(ShulkerBoxColorKind::Black))
        );
        // Non-shulker blocks (including the shulker mob's spawn egg items and
        // chests) stay out.
        assert_eq!(shulker_box_color_for_block_name("minecraft:chest"), None);
        assert_eq!(
            shulker_box_color_for_block_name("minecraft:stone_shulker_box"),
            None
        );
    }

    #[test]
    fn block_event_opens_and_ticks_the_lid_like_vanilla() {
        let mut world = world_with_air_chunk();
        let pos = BlockPos { x: 3, y: 4, z: 5 };
        set_shulker_box(&mut world, pos, "minecraft:shulker_box", "up");
        // ShulkerBoxBlockEntity.triggerEvent(1, 1): animationStatus = OPENING.
        send_block_event(&mut world, pos, 1, 1);
        assert_eq!(
            world.shulker_box_lid_states(),
            &[ShulkerBoxLidState {
                pos,
                status: ShulkerBoxAnimationStatus::Opening,
                progress: 0.0,
                o_progress: 0.0,
            }]
        );
        // updateAnimation: progressOld trails, progress steps 0.1.
        world.advance_shulker_box_lid_ticks(1);
        let lid = world.shulker_box_lid_states()[0];
        assert!((lid.progress - 0.1).abs() < 1e-6);
        assert_eq!(lid.o_progress, 0.0);
        // getProgress(0.5) = lerp(0.5, 0.0, 0.1).
        assert!((world.shulker_box_progress_at(pos, 0.5) - 0.05).abs() < 1e-6);
        // Saturates at 1.0 and latches OPENED regardless of extra batched ticks.
        world.advance_shulker_box_lid_ticks(100);
        let lid = world.shulker_box_lid_states()[0];
        assert_eq!(lid.status, ShulkerBoxAnimationStatus::Opened);
        assert_eq!(lid.progress, 1.0);
        assert_eq!(lid.o_progress, 1.0);
        // Close: count 0 -> CLOSING steps back down and the resting-closed
        // entry prunes.
        send_block_event(&mut world, pos, 1, 0);
        world.advance_shulker_box_lid_ticks(1);
        let lid = world.shulker_box_lid_states()[0];
        assert_eq!(lid.status, ShulkerBoxAnimationStatus::Closing);
        assert!((lid.progress - 0.9).abs() < 1e-6);
        assert_eq!(lid.o_progress, 1.0);
        world.advance_shulker_box_lid_ticks(100);
        assert!(world.shulker_box_lid_states().is_empty());
        assert_eq!(world.shulker_box_progress_at(pos, 0.5), 0.0);
    }

    #[test]
    fn open_count_above_one_changes_no_animation_status() {
        let mut world = world_with_air_chunk();
        let pos = BlockPos { x: 3, y: 4, z: 5 };
        set_shulker_box(&mut world, pos, "minecraft:red_shulker_box", "up");
        // triggerEvent(1, 2) on a closed box only records the opener count
        // (vanilla `if (b1 == 0) … if (b1 == 1) …` matches neither).
        send_block_event(&mut world, pos, 1, 2);
        assert!(world.shulker_box_lid_states().is_empty());
        // A second opener while OPENING keeps the animation running.
        send_block_event(&mut world, pos, 1, 1);
        world.advance_shulker_box_lid_ticks(3);
        send_block_event(&mut world, pos, 1, 2);
        let lid = world.shulker_box_lid_states()[0];
        assert_eq!(lid.status, ShulkerBoxAnimationStatus::Opening);
        assert!((lid.progress - 0.3).abs() < 1e-6);
    }

    #[test]
    fn block_event_ignores_non_shulker_boxes_and_other_event_ids() {
        let mut world = world_with_air_chunk();
        let box_pos = BlockPos { x: 3, y: 4, z: 5 };
        set_shulker_box(&mut world, box_pos, "minecraft:shulker_box", "up");
        // Wrong event id on a shulker box (only EVENT_SET_OPEN_COUNT = 1
        // reaches the block entity).
        send_block_event(&mut world, box_pos, 2, 1);
        // Event id 1 on a non-shulker position (Level.blockEvent dispatches on
        // the current block state, which is air here).
        send_block_event(&mut world, BlockPos { x: 1, y: 1, z: 1 }, 1, 1);
        assert!(world.shulker_box_lid_states().is_empty());
    }

    #[test]
    fn destroyed_shulker_box_lid_state_prunes_on_tick() {
        let mut world = world_with_air_chunk();
        let pos = BlockPos { x: 3, y: 4, z: 5 };
        set_shulker_box(&mut world, pos, "minecraft:shulker_box", "up");
        send_block_event(&mut world, pos, 1, 1);
        world.advance_shulker_box_lid_ticks(2);
        assert_eq!(world.shulker_box_lid_states().len(), 1);
        set_block(&mut world, pos, "minecraft:air", &[]);
        world.advance_shulker_box_lid_ticks(1);
        assert!(world.shulker_box_lid_states().is_empty());
    }

    #[test]
    fn enumerates_shulker_box_sources_with_color_facing_and_progress() {
        let mut world = world_with_air_chunk();
        let opening_pos = BlockPos { x: 3, y: 4, z: 5 };
        let resting_pos = BlockPos { x: 6, y: 4, z: 5 };
        set_shulker_box(&mut world, opening_pos, "minecraft:shulker_box", "north");
        set_shulker_box(
            &mut world,
            resting_pos,
            "minecraft:lime_shulker_box",
            "down",
        );
        send_block_event(&mut world, opening_pos, 1, 1);
        world.advance_shulker_box_lid_ticks(2);

        let sources = world.shulker_box_model_source_states(0.5);
        assert_eq!(sources.len(), 2);
        // getProgress(0.5) = lerp(0.5, 0.1, 0.2).
        assert_eq!(
            sources[0],
            ShulkerBoxModelSourceState {
                pos: opening_pos,
                color: None,
                facing: ShulkerBoxFacing::North,
                progress: 0.1 + (0.2 - 0.1) * 0.5,
            }
        );
        assert_eq!(
            sources[1],
            ShulkerBoxModelSourceState {
                pos: resting_pos,
                color: Some(ShulkerBoxColorKind::Lime),
                facing: ShulkerBoxFacing::Down,
                progress: 0.0,
            }
        );
    }

    #[test]
    fn login_clears_shulker_box_lid_states() {
        let mut world = world_with_air_chunk();
        let pos = BlockPos { x: 3, y: 4, z: 5 };
        set_shulker_box(&mut world, pos, "minecraft:shulker_box", "up");
        send_block_event(&mut world, pos, 1, 1);
        assert_eq!(world.shulker_box_lid_states().len(), 1);
        world.apply_login(&login_packet());
        assert!(world.shulker_box_lid_states().is_empty());
    }

    #[test]
    fn opening_shulker_box_lifts_local_player_and_clips_against_ceiling() {
        let mut world = world_with_air_chunk();
        let pos = BlockPos { x: 3, y: 4, z: 5 };
        set_shulker_box(&mut world, pos, "minecraft:shulker_box", "up");
        // Solid stone ceiling at y = 7 leaves 0.2 blocks headroom above a standing player at y = 5.0 (top 6.8).
        set_block(
            &mut world,
            BlockPos { x: 3, y: 7, z: 5 },
            "minecraft:stone",
            &[],
        );
        world.local_player.pose = Some(crate::LocalPlayerPoseState {
            position: bbb_protocol::packets::Vec3d {
                x: 3.5,
                y: 5.0,
                z: 5.5,
            },
            on_ground: true,
            ..Default::default()
        });

        send_block_event(&mut world, pos, 1, 1);
        world.advance_shulker_box_lid_ticks(1);
        let after_one = world.local_player_pose().unwrap();
        assert!(
            (after_one.position.y - 5.11).abs() < 1e-5,
            "y={}",
            after_one.position.y
        );

        // Second opening tick lifts up to the stone ceiling at y = 7.0 (player feet at 5.20).
        world.advance_shulker_box_lid_ticks(1);
        let after_two = world.local_player_pose().unwrap();
        assert!(
            (after_two.position.y - 5.20).abs() < 1e-5,
            "y={}",
            after_two.position.y
        );

        // Closing never displaces entities.
        send_block_event(&mut world, pos, 1, 0);
        world.advance_shulker_box_lid_ticks(1);
        let after_close = world.local_player_pose().unwrap();
        assert!((after_close.position.y - after_two.position.y).abs() < 1e-9);
    }

    #[test]
    fn opening_shulker_box_skips_spectator_and_push_reaction_ignore_entities() {
        let mut world = world_with_air_chunk();
        world.apply_game_event(bbb_protocol::packets::GameEvent {
            event_id: 3, // CHANGE_GAME_MODE
            param: 3.0,  // Spectator
        });
        let pos = BlockPos { x: 3, y: 4, z: 5 };
        set_shulker_box(&mut world, pos, "minecraft:shulker_box", "up");
        world.local_player.pose = Some(crate::LocalPlayerPoseState {
            position: bbb_protocol::packets::Vec3d {
                x: 3.5,
                y: 5.0,
                z: 5.5,
            },
            on_ground: false,
            ..Default::default()
        });

        // Pushable pig and PushReaction.IGNORE text display both sit in the swept volume above the box.
        world.apply_add_entity(bbb_protocol::packets::AddEntity {
            id: 100,
            uuid: uuid::Uuid::from_u128(100),
            entity_type_id: bbb_protocol::entity_types::VANILLA_ENTITY_TYPE_PIG_ID,
            position: bbb_protocol::packets::Vec3d {
                x: 3.5,
                y: 5.0,
                z: 5.5,
            },
            delta_movement: bbb_protocol::packets::Vec3d::default(),
            x_rot: 0.0,
            y_rot: 0.0,
            y_head_rot: 0.0,
            data: 0,
        });
        world.apply_add_entity(bbb_protocol::packets::AddEntity {
            id: 101,
            uuid: uuid::Uuid::from_u128(101),
            entity_type_id: bbb_protocol::entity_types::VANILLA_ENTITY_TYPE_TEXT_DISPLAY_ID,
            position: bbb_protocol::packets::Vec3d {
                x: 3.5,
                y: 5.05,
                z: 5.5,
            },
            delta_movement: bbb_protocol::packets::Vec3d::default(),
            x_rot: 0.0,
            y_rot: 0.0,
            y_head_rot: 0.0,
            data: 0,
        });

        send_block_event(&mut world, pos, 1, 1);
        world.advance_shulker_box_lid_ticks(1);

        // Spectator local player is excluded by Level.getEntities(null, aabb) (NO_SPECTATORS).
        assert!((world.local_player_pose().unwrap().position.y - 5.0).abs() < 1e-9);
        // Pushable pig moves up by 0.1 + 0.01 = 0.11.
        let pig_y = world.probe_entity(100).unwrap().position.y;
        assert!((pig_y - 5.11).abs() < 1e-5, "pig_y={pig_y}");
        // TextDisplay has PushReaction.IGNORE and does not move.
        let display_y = world.probe_entity(101).unwrap().position.y;
        assert!((display_y - 5.05).abs() < 1e-9, "display_y={display_y}");
    }

    fn login_packet() -> bbb_protocol::packets::PlayLogin {
        bbb_protocol::packets::PlayLogin {
            player_id: 42,
            hardcore: false,
            levels: vec!["minecraft:overworld".to_string()],
            max_players: 20,
            chunk_radius: 8,
            simulation_distance: 6,
            reduced_debug_info: false,
            show_death_screen: true,
            do_limited_crafting: false,
            common_spawn_info: bbb_protocol::packets::CommonPlayerSpawnInfo {
                dimension_type_id: 0,
                dimension: "minecraft:overworld".to_string(),
                seed: 1,
                game_type: 1,
                previous_game_type: -1,
                is_debug: false,
                is_flat: false,
                last_death_location: None,
                portal_cooldown: 0,
                sea_level: 63,
            },
            enforces_secure_chat: false,
        }
    }
}
