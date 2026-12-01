use super::local_player::LocalPlayerPoseState;
use super::local_player_collision::{block_has_collision_shape, WorldCollisionBox};
use bbb_protocol::block_state_types::vanilla_block_state_support_facts;
use bbb_protocol::packets::{Direction as ProtocolDirection, Vec3d as ProtocolVec3d};

use crate::{BlockPos, BlockView, TerrainFluidKind, TerrainFluidState, WorldStore};

const FLUID_INTERACTION_BOX_DEFLATE: f64 = bbb_facts::fluid::FLUID_BOX_MARGIN;
const BUBBLE_COLUMN_SAMPLE_VERTICAL_INFLATE: f64 = -0.4;
const BUBBLE_COLUMN_SAMPLE_DEFLATE: f64 = 1.0e-6;
const VANILLA_FLUID_FLOWING_WATER_ID: i32 = 1;
const VANILLA_FLUID_WATER_ID: i32 = 2;
const VANILLA_FLUID_FLOWING_LAVA_ID: i32 = 3;
const VANILLA_FLUID_LAVA_ID: i32 = 4;

fn terrain_fluid_holder_id(fluid: TerrainFluidState) -> i32 {
    let is_source = fluid.amount == 8 && !fluid.falling;
    match (fluid.kind, is_source) {
        (TerrainFluidKind::Water, false) => VANILLA_FLUID_FLOWING_WATER_ID,
        (TerrainFluidKind::Water, true) => VANILLA_FLUID_WATER_ID,
        (TerrainFluidKind::Lava, false) => VANILLA_FLUID_FLOWING_LAVA_ID,
        (TerrainFluidKind::Lava, true) => VANILLA_FLUID_LAVA_ID,
    }
}

impl WorldStore {
    /// Checks synchronized `minecraft:fluid` tag membership (`FluidState.is(tag)`),
    /// falling back to the fluid's built-in family only when the server has not
    /// synchronized `tag`.
    pub fn fluid_is_in_tag(&self, fluid: TerrainFluidState, tag: &str) -> bool {
        if self
            .registries()
            .holder_ids_for_tag("minecraft:fluid", tag)
            .is_some()
        {
            return self.registries().holder_is_in_tag(
                "minecraft:fluid",
                tag,
                terrain_fluid_holder_id(fluid),
            );
        }
        match tag {
            "minecraft:water" => fluid.kind == TerrainFluidKind::Water,
            "minecraft:lava" => fluid.kind == TerrainFluidKind::Lava,
            _ => false,
        }
    }

    pub fn fluid_is_in_water_tag(&self, fluid: TerrainFluidState) -> bool {
        self.fluid_is_in_tag(fluid, "minecraft:water")
    }

    pub fn fluid_is_in_lava_tag(&self, fluid: TerrainFluidState) -> bool {
        self.fluid_is_in_tag(fluid, "minecraft:lava")
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct EntityFluidContactState {
    pub(crate) water_height: f64,
    pub(crate) lava_height: f64,
    pub(crate) eye_in_water: bool,
    pub(crate) eye_in_lava: bool,
    pub(crate) water_current: ProtocolVec3d,
    pub(crate) water_current_count: u32,
    pub(crate) lava_current: ProtocolVec3d,
    pub(crate) lava_current_count: u32,
    pub(crate) block_fluid_kind: Option<TerrainFluidKind>,
    pub(crate) block_fluid_height: f64,
}

impl EntityFluidContactState {
    pub(crate) fn in_water(self) -> bool {
        self.water_height > 0.0
    }

    pub(crate) fn in_lava(self) -> bool {
        self.lava_height > 0.0
    }
}

pub(super) fn local_player_fluid_contact(
    world: &WorldStore,
    pose: LocalPlayerPoseState,
) -> EntityFluidContactState {
    let (bounds, eye) = local_fluid_bounds_and_eye(world, pose);
    fluid_contact_in_bounds(world, bounds, pose.position.y, eye, true)
}

/// Samples local-player fluid height and eye submersion without computing
/// per-block flow vectors (`EntityFluidInteraction.update(..., ignoreCurrent = true)`).
pub(super) fn local_player_fluid_contact_without_current(
    world: &WorldStore,
    pose: LocalPlayerPoseState,
) -> EntityFluidContactState {
    let (bounds, eye) = local_fluid_bounds_and_eye(world, pose);
    fluid_contact_in_bounds(world, bounds, pose.position.y, eye, false)
}

fn local_fluid_bounds_and_eye(
    world: &WorldStore,
    pose: LocalPlayerPoseState,
) -> (WorldCollisionBox, [f64; 3]) {
    let dimensions = world.local_player_dimensions(pose);
    let bounds = dimensions
        .bounds_at(pose.position)
        .deflated(FLUID_INTERACTION_BOX_DEFLATE);
    let eye = [
        pose.position.x,
        pose.position.y + dimensions.eye_height,
        pose.position.z,
    ];
    (bounds, eye)
}

/// Runs the same `EntityFluidInteraction.update` projection for a remote
/// entity AABB. The caller supplies the canonical feet/origin Y and eye
/// position because both differ from the deflated interaction box.
pub(crate) fn entity_fluid_contact(
    world: &WorldStore,
    aabb_min: [f64; 3],
    aabb_max: [f64; 3],
    entity_y: f64,
    eye_position: [f64; 3],
) -> EntityFluidContactState {
    let bounds = WorldCollisionBox {
        min: aabb_min,
        max: aabb_max,
    }
    .deflated(FLUID_INTERACTION_BOX_DEFLATE);
    let mut contact = fluid_contact_in_bounds(world, bounds, entity_y, eye_position, true);
    let block_pos = BlockPos {
        x: block_floor(eye_position[0]),
        y: block_floor(entity_y),
        z: block_floor(eye_position[2]),
    };
    if let Some((fluid, height)) = world.fluid_state_and_height_at(block_pos) {
        contact.block_fluid_kind = Some(fluid.kind);
        contact.block_fluid_height = height;
    }
    contact
}

pub(super) fn local_player_eye_in_water(world: &WorldStore) -> bool {
    world.local_player().pose.is_some_and(|pose| {
        let (bounds, eye) = local_fluid_bounds_and_eye(world, pose);
        eye_in_water_in_bounds(world, bounds, eye)
    })
}

/// Vanilla `Entity.isEyeInFluid(FluidTags.WATER)` for a remote entity, whose
/// canonical position lives in the entity transform rather than the local
/// player's pose.
pub(super) fn entity_eye_in_water(world: &WorldStore, id: i32) -> bool {
    let Some(transform) = world.probe_entity_transform(id) else {
        return false;
    };
    let Some(bounds) = world.entity_pick_bounds(id) else {
        return false;
    };
    let Some(eye_height) = world.entity_pose_eye_height(id) else {
        return false;
    };
    let position = transform.position;
    let aabb_min = [
        position.x + f64::from(bounds.min[0]),
        position.y + f64::from(bounds.min[1]),
        position.z + f64::from(bounds.min[2]),
    ];
    let aabb_max = [
        position.x + f64::from(bounds.max[0]),
        position.y + f64::from(bounds.max[1]),
        position.z + f64::from(bounds.max[2]),
    ];
    eye_in_water_in_bounds(
        world,
        WorldCollisionBox {
            min: aabb_min,
            max: aabb_max,
        }
        .deflated(FLUID_INTERACTION_BOX_DEFLATE),
        [position.x, position.y + f64::from(eye_height), position.z],
    )
}

fn eye_in_water_in_bounds(world: &WorldStore, bounds: WorldCollisionBox, eye: [f64; 3]) -> bool {
    let x = block_floor(eye[0]);
    let z = block_floor(eye[2]);
    if !(block_floor(bounds.min[0])..block_ceil(bounds.max[0])).contains(&x)
        || !(block_floor(bounds.min[2])..block_ceil(bounds.max[2])).contains(&z)
    {
        return false;
    }
    // A full layer can touch the eyes from below at an integer Y.
    let min_y = block_floor(bounds.min[1]).max(block_ceil(eye[1]).saturating_sub(1));
    let max_y = block_ceil(bounds.max[1])
        .saturating_sub(1)
        .min(block_floor(eye[1]));
    (min_y..=max_y).any(|y| {
        contact_fluid_at(world, BlockPos { x, y, z }, bounds.min[1])
            .is_some_and(|(fluid, top)| world.fluid_is_in_water_tag(fluid) && eye[1] <= top)
    })
}

/// Samples `BubbleColumnAmbientSoundHandler`'s contracted player AABB.
///
/// Vanilla returns an empty stream when any chunk spanning the bounds is not
/// loaded, then selects the first bubble-column state in BlockPos x/y/z order.
pub(super) fn local_player_bubble_column_drag_down(
    world: &WorldStore,
    pose: LocalPlayerPoseState,
) -> Option<bool> {
    let bounds = world.local_player_bounds(pose);
    let inflated_min_y = bounds.min[1] - BUBBLE_COLUMN_SAMPLE_VERTICAL_INFLATE;
    let inflated_max_y = bounds.max[1] + BUBBLE_COLUMN_SAMPLE_VERTICAL_INFLATE;
    let min_x = block_floor(bounds.min[0] + BUBBLE_COLUMN_SAMPLE_DEFLATE);
    let max_x = block_floor(bounds.max[0] - BUBBLE_COLUMN_SAMPLE_DEFLATE);
    let min_y = block_floor(inflated_min_y.min(inflated_max_y) + BUBBLE_COLUMN_SAMPLE_DEFLATE);
    let max_y = block_floor(inflated_min_y.max(inflated_max_y) - BUBBLE_COLUMN_SAMPLE_DEFLATE);
    let min_z = block_floor(bounds.min[2] + BUBBLE_COLUMN_SAMPLE_DEFLATE);
    let max_z = block_floor(bounds.max[2] - BUBBLE_COLUMN_SAMPLE_DEFLATE);
    let dimension = world.dimension();
    let dimension_max_y = dimension.min_y.saturating_add(dimension.height);

    let mut first_bubble_column = None;
    for z in min_z..=max_z {
        for y in min_y..=max_y {
            for x in min_x..=max_x {
                if y < dimension.min_y || y >= dimension_max_y {
                    continue;
                }
                let block = world.block_view(BlockPos { x, y, z })?;
                if first_bubble_column.is_none()
                    && block.block_name == Some("minecraft:bubble_column")
                {
                    first_bubble_column = Some(
                        block
                            .block_properties
                            .get("drag")
                            .map(String::as_str)
                            .is_none_or(|value| value == "true"),
                    );
                }
            }
        }
    }
    first_bubble_column
}

pub(super) fn local_player_bounds_contains_any_fluid(
    world: &WorldStore,
    bounds: WorldCollisionBox,
) -> bool {
    let min_x = block_floor(bounds.min[0]);
    let max_x = block_ceil(bounds.max[0]);
    let min_y = block_floor(bounds.min[1]);
    let max_y = block_ceil(bounds.max[1]);
    let min_z = block_floor(bounds.min[2]);
    let max_z = block_ceil(bounds.max[2]);

    for x in min_x..max_x {
        for y in min_y..max_y {
            for z in min_z..max_z {
                if world
                    .block_view(BlockPos { x, y, z })
                    .and_then(|block| block.fluid)
                    .is_some()
                {
                    return true;
                }
            }
        }
    }

    false
}

pub(crate) fn entity_bounds_contains_any_fluid(
    world: &WorldStore,
    aabb_min: [f64; 3],
    aabb_max: [f64; 3],
) -> bool {
    let min_x = block_floor(aabb_min[0]);
    let max_x = block_ceil(aabb_max[0]);
    let min_y = block_floor(aabb_min[1]);
    let max_y = block_ceil(aabb_max[1]);
    let min_z = block_floor(aabb_min[2]);
    let max_z = block_ceil(aabb_max[2]);
    for x in min_x..max_x {
        for y in min_y..max_y {
            for z in min_z..max_z {
                let pos = BlockPos { x, y, z };
                if world
                    .fluid_state_and_height_at(pos)
                    .is_some_and(|(_, height)| {
                        f64::from(y) < aabb_max[1] && f64::from(y) + height > aabb_min[1]
                    })
                {
                    return true;
                }
            }
        }
    }
    false
}

fn fluid_contact_in_bounds(
    world: &WorldStore,
    bounds: WorldCollisionBox,
    entity_y: f64,
    eye: [f64; 3],
    compute_currents: bool,
) -> EntityFluidContactState {
    let scan = bbb_facts::fluid::scan_fluid_contact(
        bounds,
        entity_y,
        eye,
        !compute_currents,
        |[x, y, z]| {
            let pos = BlockPos { x, y, z };
            let Some((fluid, height)) = world.fluid_state_and_height_at(pos) else {
                return Some(None);
            };
            // Vanilla `EntityFluidInteraction.getTrackerFor`
            // (`EntityFluidInteraction.java:121-130`) classifies fluids by
            // live `FluidTags.WATER` and `FluidTags.LAVA` membership.
            let tagged_kind = if world.fluid_is_in_water_tag(fluid) {
                bbb_facts::fluid::FluidKind::Water
            } else if world.fluid_is_in_lava_tag(fluid) {
                bbb_facts::fluid::FluidKind::Lava
            } else {
                return Some(None);
            };
            Some(Some((tagged_kind, height)))
        },
        |[x, y, z], _| {
            let pos = BlockPos { x, y, z };
            let Some(fluid) = world.block_view(pos).and_then(|block| block.fluid) else {
                return Some([0.0; 3]);
            };
            let flow = local_player_fluid_flow(world, pos, fluid);
            Some([flow.x, flow.y, flow.z])
        },
    )
    .unwrap_or_default();

    EntityFluidContactState {
        water_height: scan.water.height,
        lava_height: scan.lava.height,
        eye_in_water: scan.water.eyes_inside,
        eye_in_lava: scan.lava.eyes_inside,
        water_current: ProtocolVec3d {
            x: scan.water.accumulated_current[0],
            y: scan.water.accumulated_current[1],
            z: scan.water.accumulated_current[2],
        },
        water_current_count: scan.water.current_count,
        lava_current: ProtocolVec3d {
            x: scan.lava.accumulated_current[0],
            y: scan.lava.accumulated_current[1],
            z: scan.lava.accumulated_current[2],
        },
        lava_current_count: scan.lava.current_count,
        block_fluid_kind: None,
        block_fluid_height: 0.0,
    }
}

fn local_player_fluid_flow(
    world: &WorldStore,
    pos: BlockPos,
    fluid: TerrainFluidState,
) -> ProtocolVec3d {
    let [x, y, z] = bbb_facts::fluid::fluid_flow_vector(
        [pos.x, pos.y, pos.z],
        crate::fluid::to_facts_fluid_sample(fluid),
        |[cx, cy, cz]| {
            let view = world.block_view(BlockPos {
                x: cx,
                y: cy,
                z: cz,
            });
            Some(bbb_facts::fluid::FluidFlowCell {
                fluid: view
                    .as_ref()
                    .and_then(|block| block.fluid)
                    .map(crate::fluid::to_facts_fluid_sample),
                blocks_motion: block_blocks_fluid_flow(view.as_ref()),
            })
        },
        |[sx, sy, sz], face| {
            Some(block_has_solid_flow_face(
                world,
                fluid.kind,
                world
                    .block_view(BlockPos {
                        x: sx,
                        y: sy,
                        z: sz,
                    })
                    .as_ref(),
                face,
            ))
        },
    )
    .unwrap_or([0.0; 3]);
    ProtocolVec3d { x, y, z }
}

/// Mirrors `BlockBehaviour.BlockStateBase.blocksMotion` (`BlockBehaviour.java:540-543`).
fn block_blocks_fluid_flow(block: Option<&BlockView>) -> bool {
    block.is_some_and(|block| {
        if matches!(
            block.block_name,
            Some("minecraft:cobweb" | "minecraft:bamboo_sapling")
        ) {
            return false;
        }
        vanilla_block_state_support_facts(block.block_state_id).map_or_else(
            || block_has_collision_shape(block),
            |facts| facts.legacy_solid(),
        )
    })
}

/// Mirrors `FlowingFluid.isSolidFace` (`FlowingFluid.java:106-116`).
fn block_has_solid_flow_face(
    world: &WorldStore,
    fluid_kind: TerrainFluidKind,
    block: Option<&BlockView>,
    face: bbb_facts::collision::BlockFace,
) -> bool {
    let Some(block) = block else {
        return false;
    };
    if block.fluid.is_some_and(|other| other.kind == fluid_kind) {
        return false;
    }
    if matches!(face, bbb_facts::collision::BlockFace::Up) {
        return true;
    }
    if matches!(
        block.block_name,
        Some("minecraft:ice" | "minecraft:frosted_ice")
    ) {
        return false;
    }
    let direction = match face {
        bbb_facts::collision::BlockFace::Down => ProtocolDirection::Down,
        bbb_facts::collision::BlockFace::Up => ProtocolDirection::Up,
        bbb_facts::collision::BlockFace::North => ProtocolDirection::North,
        bbb_facts::collision::BlockFace::South => ProtocolDirection::South,
        bbb_facts::collision::BlockFace::West => ProtocolDirection::West,
        bbb_facts::collision::BlockFace::East => ProtocolDirection::East,
    };
    world
        .block_full_face_sturdy(block, direction)
        .unwrap_or_else(|| block_blocks_fluid_flow(Some(block)))
}

fn contact_fluid_at(
    world: &WorldStore,
    pos: BlockPos,
    min_y: f64,
) -> Option<(TerrainFluidState, f64)> {
    let (fluid, height) = world.fluid_state_and_height_at(pos)?;
    let top = f64::from(pos.y) + height;
    (top >= min_y).then_some((fluid, top))
}

fn block_floor(value: f64) -> i32 {
    value.floor() as i32
}

fn block_ceil(value: f64) -> i32 {
    value.ceil() as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    use bbb_protocol::game_types::{VANILLA_GAME_TYPE_SPECTATOR_ID, VANILLA_GAME_TYPE_SURVIVAL_ID};

    use crate::{
        ChunkColumn, ChunkSection, ChunkState, LightData, LocalPlayerBubbleColumnAudioTransition,
        LocalPlayerUnderwaterAudioTransition, PaletteDomain, PaletteKind, PalettedContainerData,
        WorldDimension,
    };

    const STONE_BLOCK_STATE_ID: i32 = 1;
    const SOURCE_WATER_BLOCK_STATE_ID: i32 = 86;
    const FLOWING_WATER_LEVEL_3_BLOCK_STATE_ID: i32 = 89;
    const FLOWING_WATER_LEVEL_7_BLOCK_STATE_ID: i32 = 93;
    const FALLING_WATER_LEVEL_8_BLOCK_STATE_ID: i32 = 94;

    #[test]
    fn probe_fluid_height_uses_own_height_without_same_fluid_above() {
        let mut world = empty_world();
        set_block(
            &mut world,
            BlockPos { x: 0, y: 0, z: 0 },
            FLOWING_WATER_LEVEL_3_BLOCK_STATE_ID,
        );
        let fluid = world
            .probe_block(BlockPos { x: 0, y: 0, z: 0 })
            .and_then(|block| block.fluid)
            .unwrap();

        assert_eq!(
            crate::fluid::fluid_height_at(&world, BlockPos { x: 0, y: 0, z: 0 }, fluid),
            5.0 / 9.0
        );
    }

    #[test]
    fn probe_fluid_height_is_full_when_same_fluid_is_above() {
        let mut world = empty_world();
        set_block(
            &mut world,
            BlockPos { x: 0, y: 0, z: 0 },
            FLOWING_WATER_LEVEL_3_BLOCK_STATE_ID,
        );
        set_block(
            &mut world,
            BlockPos { x: 0, y: 1, z: 0 },
            SOURCE_WATER_BLOCK_STATE_ID,
        );
        let fluid = world
            .probe_block(BlockPos { x: 0, y: 0, z: 0 })
            .and_then(|block| block.fluid)
            .unwrap();

        assert_eq!(
            crate::fluid::fluid_height_at(&world, BlockPos { x: 0, y: 0, z: 0 }, fluid),
            1.0
        );
    }

    #[test]
    fn local_player_fluid_contact_reports_water_height_and_eye_state() {
        let mut world = empty_world();
        set_block(
            &mut world,
            BlockPos { x: 0, y: 0, z: 0 },
            SOURCE_WATER_BLOCK_STATE_ID,
        );
        set_block(
            &mut world,
            BlockPos { x: 0, y: 1, z: 0 },
            SOURCE_WATER_BLOCK_STATE_ID,
        );

        let contact = local_player_fluid_contact(
            &world,
            LocalPlayerPoseState {
                position: vec3(0.5, 0.0, 0.5),
                ..LocalPlayerPoseState::default()
            },
        );

        assert_eq!(contact.water_height, 17.0 / 9.0);
        assert!(contact.eye_in_water);
        assert_eq!(contact.lava_height, 0.0);
        assert!(!contact.eye_in_lava);
    }

    #[test]
    fn remote_entity_fluid_contact_reports_body_eye_and_block_fluid() {
        let mut world = empty_world();
        set_block(
            &mut world,
            BlockPos { x: 0, y: 0, z: 0 },
            SOURCE_WATER_BLOCK_STATE_ID,
        );

        let contact = entity_fluid_contact(
            &world,
            [0.25, 0.0, 0.25],
            [0.75, 0.5, 0.75],
            0.0,
            [0.5, 0.25, 0.5],
        );

        assert_eq!(contact.water_height, 8.0 / 9.0);
        assert!(contact.eye_in_water);
        assert_eq!(contact.block_fluid_kind, Some(TerrainFluidKind::Water));
        assert_eq!(contact.block_fluid_height, 8.0 / 9.0);
    }

    #[test]
    fn local_player_eye_in_water_query_uses_current_world_fluid() {
        let mut world = empty_world();
        world.set_local_player_pose(LocalPlayerPoseState {
            position: vec3(0.5, 0.0, 0.5),
            ..LocalPlayerPoseState::default()
        });
        assert!(!world.local_player_eye_in_water());

        set_block(
            &mut world,
            BlockPos { x: 0, y: 1, z: 0 },
            SOURCE_WATER_BLOCK_STATE_ID,
        );
        assert!(world.local_player_eye_in_water());
        let mut pose = world.local_player().pose.unwrap();
        pose.position.y = 1.0 + 8.0 / 9.0 - world.local_player_eye_height(pose);
        world.set_local_player_pose(pose);
        assert!(world.local_player_eye_in_water());
        pose.position.y += 0.001;
        world.set_local_player_pose(pose);
        assert!(!world.local_player_eye_in_water());
    }

    #[test]
    fn local_player_ambient_audio_ticks_record_underwater_transitions_and_seed_order() {
        let mut world = empty_world();
        let position = vec3(0.5, 0.0, 0.5);
        world.set_local_player_pose(LocalPlayerPoseState {
            position,
            ..LocalPlayerPoseState::default()
        });

        assert!(world.advance_local_player_ambient_audio_tick());
        assert_eq!(
            world.take_pending_local_player_ambient_audio_ticks(),
            vec![crate::LocalPlayerAmbientAudioTickState {
                position,
                bubble_column_position: position,
                underwater: false,
                underwater_transition: None,
                bubble_column_transition: None,
            }]
        );

        set_block(
            &mut world,
            BlockPos { x: 0, y: 1, z: 0 },
            SOURCE_WATER_BLOCK_STATE_ID,
        );
        let mut expected_random = world.clone();
        let loop_seed = expected_random.next_sound_seed();
        assert!(world.advance_local_player_ambient_audio_tick());
        assert_eq!(
            world.take_pending_local_player_ambient_audio_ticks(),
            vec![crate::LocalPlayerAmbientAudioTickState {
                position,
                bubble_column_position: position,
                underwater: true,
                underwater_transition: Some(LocalPlayerUnderwaterAudioTransition::Enter {
                    loop_seed,
                }),
                bubble_column_transition: None,
            }]
        );

        assert!(world.advance_local_player_ambient_audio_tick());
        assert_eq!(
            world.take_pending_local_player_ambient_audio_ticks()[0].underwater_transition,
            None
        );

        set_block(
            &mut world,
            BlockPos { x: 0, y: 1, z: 0 },
            crate::vanilla_air_block_state_id(),
        );
        assert!(world.advance_local_player_ambient_audio_tick());
        assert_eq!(
            world.take_pending_local_player_ambient_audio_ticks()[0].underwater_transition,
            Some(LocalPlayerUnderwaterAudioTransition::Exit)
        );
        assert_eq!(
            world.next_sound_seed(),
            expected_random.next_sound_seed(),
            "only the unseeded underwater loop uses the client sound chain"
        );
    }

    #[test]
    fn local_player_ambient_audio_spectator_updates_underwater_state_without_transition_sounds() {
        let mut world = empty_world();
        world.set_local_player_pose(LocalPlayerPoseState {
            position: vec3(0.5, 0.0, 0.5),
            ..LocalPlayerPoseState::default()
        });
        set_block(
            &mut world,
            BlockPos { x: 0, y: 1, z: 0 },
            SOURCE_WATER_BLOCK_STATE_ID,
        );
        world.gameplay.game_type = VANILLA_GAME_TYPE_SPECTATOR_ID;

        world.advance_local_player_ambient_audio_tick();
        let spectator_enter = world.take_pending_local_player_ambient_audio_ticks();
        assert!(spectator_enter[0].underwater);
        assert_eq!(spectator_enter[0].underwater_transition, None);

        world.gameplay.game_type = VANILLA_GAME_TYPE_SURVIVAL_ID;
        world.advance_local_player_ambient_audio_tick();
        assert_eq!(
            world.take_pending_local_player_ambient_audio_ticks()[0].underwater_transition,
            None,
            "leaving spectator mode while still underwater is not a fresh enter edge"
        );

        set_block(
            &mut world,
            BlockPos { x: 0, y: 1, z: 0 },
            crate::vanilla_air_block_state_id(),
        );
        world.advance_local_player_ambient_audio_tick();
        assert!(matches!(
            world.take_pending_local_player_ambient_audio_ticks()[0].underwater_transition,
            Some(LocalPlayerUnderwaterAudioTransition::Exit)
        ));
    }

    #[test]
    fn bubble_column_audio_suppresses_first_tick_then_reports_entry_kind() {
        let mut world = empty_world();
        let position = vec3(0.5, 0.0, 0.5);
        world.set_local_player_pose(LocalPlayerPoseState {
            position,
            ..LocalPlayerPoseState::default()
        });
        set_block(
            &mut world,
            BlockPos { x: 0, y: 0, z: 0 },
            bubble_column_block_state_id(true),
        );

        world.advance_local_player_ambient_audio_tick();
        assert_eq!(
            world.take_pending_local_player_ambient_audio_ticks()[0].bubble_column_transition,
            None,
            "Vanilla suppresses a bubble-column entry sound on the handler's first tick"
        );

        set_block(
            &mut world,
            BlockPos { x: 0, y: 0, z: 0 },
            crate::vanilla_air_block_state_id(),
        );
        world.advance_local_player_ambient_audio_tick();
        assert_eq!(
            world.take_pending_local_player_ambient_audio_ticks()[0].bubble_column_transition,
            None
        );

        set_block(
            &mut world,
            BlockPos { x: 0, y: 0, z: 0 },
            bubble_column_block_state_id(false),
        );
        world.advance_local_player_ambient_audio_tick();
        assert_eq!(
            world.take_pending_local_player_ambient_audio_ticks()[0].bubble_column_transition,
            Some(LocalPlayerBubbleColumnAudioTransition::Upwards)
        );

        set_block(
            &mut world,
            BlockPos { x: 0, y: 0, z: 0 },
            crate::vanilla_air_block_state_id(),
        );
        world.advance_local_player_ambient_audio_tick();
        world.take_pending_local_player_ambient_audio_ticks();
        set_block(
            &mut world,
            BlockPos { x: 0, y: 0, z: 0 },
            bubble_column_block_state_id(true),
        );
        world.advance_local_player_ambient_audio_tick();
        assert_eq!(
            world.take_pending_local_player_ambient_audio_ticks()[0].bubble_column_transition,
            Some(LocalPlayerBubbleColumnAudioTransition::Whirlpool)
        );
    }

    #[test]
    fn bubble_column_audio_updates_spectator_edge_and_requires_all_spanning_chunks_loaded() {
        let mut spectator = empty_world();
        spectator.set_local_player_pose(LocalPlayerPoseState {
            position: vec3(0.5, 0.0, 0.5),
            ..LocalPlayerPoseState::default()
        });
        spectator.advance_local_player_ambient_audio_tick();
        spectator.take_pending_local_player_ambient_audio_ticks();
        spectator.gameplay.game_type = VANILLA_GAME_TYPE_SPECTATOR_ID;
        set_block(
            &mut spectator,
            BlockPos { x: 0, y: 0, z: 0 },
            bubble_column_block_state_id(false),
        );
        spectator.advance_local_player_ambient_audio_tick();
        assert_eq!(
            spectator.take_pending_local_player_ambient_audio_ticks()[0].bubble_column_transition,
            None
        );
        spectator.gameplay.game_type = VANILLA_GAME_TYPE_SURVIVAL_ID;
        spectator.advance_local_player_ambient_audio_tick();
        assert_eq!(
            spectator.take_pending_local_player_ambient_audio_ticks()[0].bubble_column_transition,
            None,
            "leaving spectator mode inside the same column is not a fresh edge"
        );

        let mut boundary = empty_world();
        let pose = LocalPlayerPoseState {
            position: vec3(15.9, 0.0, 0.5),
            ..LocalPlayerPoseState::default()
        };
        boundary.set_local_player_pose(pose);
        set_block(
            &mut boundary,
            BlockPos { x: 15, y: 0, z: 0 },
            bubble_column_block_state_id(true),
        );
        assert_eq!(
            local_player_bubble_column_drag_down(&boundary, pose),
            None,
            "getBlockStatesIfLoaded returns empty when the contracted AABB spans an unloaded chunk"
        );
    }

    #[test]
    fn bubble_column_audio_samples_after_the_local_movement_phase() {
        let mut world = empty_world();
        world.set_local_player_pose(LocalPlayerPoseState {
            position: vec3(2.5, 0.0, 0.5),
            ..LocalPlayerPoseState::default()
        });
        world.advance_local_player_ambient_audio_tick();
        world.take_pending_local_player_ambient_audio_ticks();
        set_block(
            &mut world,
            BlockPos { x: 0, y: 0, z: 0 },
            bubble_column_block_state_id(false),
        );

        assert!(world.begin_local_player_ambient_audio_tick());
        world.set_local_player_pose(LocalPlayerPoseState {
            position: vec3(0.5, 0.0, 0.5),
            ..LocalPlayerPoseState::default()
        });
        assert!(world.complete_local_player_ambient_audio_tick());

        let tick = world.take_pending_local_player_ambient_audio_ticks()[0];
        assert_eq!(tick.position, vec3(2.5, 0.0, 0.5));
        assert_eq!(tick.bubble_column_position, vec3(0.5, 0.0, 0.5));
        assert_eq!(
            tick.bubble_column_transition,
            Some(LocalPlayerBubbleColumnAudioTransition::Upwards)
        );
    }

    #[test]
    fn local_player_fluid_contact_uses_canonical_eye_height() {
        let mut world = empty_world();
        set_block(
            &mut world,
            BlockPos { x: 0, y: 1, z: 0 },
            SOURCE_WATER_BLOCK_STATE_ID,
        );

        let standing = local_player_fluid_contact(
            &world,
            LocalPlayerPoseState {
                position: vec3(0.5, 0.5, 0.5),
                ..LocalPlayerPoseState::default()
            },
        );
        let crouching = local_player_fluid_contact(
            &world,
            LocalPlayerPoseState {
                position: vec3(0.5, 0.5, 0.5),
                sneaking: true,
                ..LocalPlayerPoseState::default()
            },
        );

        assert!(!standing.eye_in_water);
        assert!(crouching.eye_in_water);
    }

    #[test]
    fn local_player_fluid_contact_uses_canonical_body_height() {
        let mut world = empty_world();
        set_block(
            &mut world,
            BlockPos { x: 0, y: 2, z: 0 },
            SOURCE_WATER_BLOCK_STATE_ID,
        );

        let standing = local_player_fluid_contact(
            &world,
            LocalPlayerPoseState {
                position: vec3(0.5, 0.5, 0.5),
                ..LocalPlayerPoseState::default()
            },
        );
        let crouching = local_player_fluid_contact(
            &world,
            LocalPlayerPoseState {
                position: vec3(0.5, 0.5, 0.5),
                sneaking: true,
                ..LocalPlayerPoseState::default()
            },
        );

        assert!(standing.in_water());
        assert!(!crouching.in_water());
    }

    #[test]
    fn local_player_fluid_contact_ignores_low_fluid_below_interaction_box() {
        let mut world = empty_world();
        set_block(
            &mut world,
            BlockPos { x: 0, y: 0, z: 0 },
            FLOWING_WATER_LEVEL_3_BLOCK_STATE_ID,
        );

        let contact = local_player_fluid_contact(
            &world,
            LocalPlayerPoseState {
                position: vec3(0.5, 0.7, 0.5),
                ..LocalPlayerPoseState::default()
            },
        );

        assert_eq!(contact.water_height, 0.0);
        assert!(!contact.eye_in_water);
    }

    #[test]
    fn local_player_fluid_contact_accumulates_vanilla_shaped_flow_current() {
        let mut world = empty_world();
        set_block(
            &mut world,
            BlockPos { x: 0, y: 0, z: 0 },
            SOURCE_WATER_BLOCK_STATE_ID,
        );
        set_block(
            &mut world,
            BlockPos { x: 0, y: 0, z: 1 },
            FLOWING_WATER_LEVEL_3_BLOCK_STATE_ID,
        );

        let contact = local_player_fluid_contact(
            &world,
            LocalPlayerPoseState {
                position: vec3(0.5, 0.0, 0.5),
                ..LocalPlayerPoseState::default()
            },
        );

        assert_eq!(contact.water_current_count, 1);
        assert_f64_near(contact.water_current.x, 0.0, 0.000001);
        assert_f64_near(contact.water_current.y, 0.0, 0.000001);
        assert_f64_near(contact.water_current.z, 1.0, 0.000001);
    }

    #[test]
    fn local_player_fluid_contact_scales_current_when_fluid_height_is_low() {
        let mut world = empty_world();
        set_block(
            &mut world,
            BlockPos { x: 0, y: 1, z: 0 },
            FLOWING_WATER_LEVEL_7_BLOCK_STATE_ID,
        );
        set_block(
            &mut world,
            BlockPos { x: 0, y: 0, z: 1 },
            SOURCE_WATER_BLOCK_STATE_ID,
        );

        let contact = local_player_fluid_contact(
            &world,
            LocalPlayerPoseState {
                position: vec3(0.5, 1.0, 0.5),
                ..LocalPlayerPoseState::default()
            },
        );

        assert_eq!(contact.water_current_count, 1);
        assert_f64_near(contact.water_height, 1.0 / 9.0, 0.000001);
        assert_f64_near(contact.water_current.y, 0.0, 0.000001);
        assert_f64_near(
            (contact.water_current.x * contact.water_current.x
                + contact.water_current.z * contact.water_current.z)
                .sqrt(),
            1.0 / 9.0,
            0.000001,
        );
    }

    #[test]
    fn falling_fluid_current_points_down_when_against_solid_face() {
        let mut world = empty_world();
        set_block(
            &mut world,
            BlockPos { x: 0, y: 0, z: 0 },
            FALLING_WATER_LEVEL_8_BLOCK_STATE_ID,
        );
        set_block(
            &mut world,
            BlockPos { x: 1, y: 0, z: 0 },
            STONE_BLOCK_STATE_ID,
        );

        let contact = local_player_fluid_contact(
            &world,
            LocalPlayerPoseState {
                position: vec3(0.5, 0.0, 0.5),
                ..LocalPlayerPoseState::default()
            },
        );

        assert_eq!(contact.water_current_count, 1);
        assert!(contact.water_current.y < -0.98);
    }

    fn empty_world() -> WorldStore {
        let mut world = WorldStore::with_dimension(WorldDimension {
            min_y: 0,
            height: 16,
        });
        world.insert_decoded_chunk(ChunkColumn {
            pos: crate::ChunkPos { x: 0, z: 0 },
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

    fn set_block(world: &mut WorldStore, pos: BlockPos, block_state_id: i32) {
        assert!(
            world.apply_block_update(bbb_protocol::packets::BlockUpdate {
                pos: bbb_protocol::packets::BlockPos {
                    x: pos.x,
                    y: pos.y,
                    z: pos.z,
                },
                block_state_id,
            })
        );
    }

    fn bubble_column_block_state_id(drag_down: bool) -> i32 {
        let properties =
            std::collections::BTreeMap::from([("drag".to_string(), drag_down.to_string())]);
        crate::registries::BlockStateRegistry::vanilla_26_1()
            .find_by_name_and_properties("minecraft:bubble_column", &properties)
            .expect("Vanilla bubble-column block state exists")
            .id
    }

    fn vec3(x: f64, y: f64, z: f64) -> ProtocolVec3d {
        ProtocolVec3d { x, y, z }
    }

    fn assert_f64_near(actual: f64, expected: f64, epsilon: f64) {
        assert!(
            (actual - expected).abs() <= epsilon,
            "expected {actual} to be within {epsilon} of {expected}"
        );
    }
}
