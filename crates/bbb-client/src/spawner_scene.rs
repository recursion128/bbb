//! World -> renderer projection for ordinary and Trial Spawner display entities.
//!
//! Vanilla `SpawnerRenderer` reuses the entity renderer for the cached
//! display entity, then wraps that submission in a spawner-local transform.
//! Trial Spawners additionally carry a tiny world containing the bounded
//! persistent entity projection, so the same entity/equipment/item paths can
//! consume custom `spawn_data.entity` state.

use bbb_client_render::{EntityModelInstance, EntityModelKind, SpawnerDisplayRenderState};
use bbb_client_world::{ChunkPos, SpawnerDisplayEntitySourceState, WorldStore};

use crate::terrain_upload::TerrainUploadState;
use crate::{
    entity_scene::{
        entity_model_instance_from_world_entity_at_partial_tick,
        entity_model_instance_from_world_entity_with_variant_textures_at_partial_tick,
        entity_model_kind_for_world_entity_type_at_partial_tick,
    },
    entity_variant_textures::NativeEntityVariantTextureRuntime,
};
use bbb_client_render::item_model::NativeItemRuntime;

use crate::block_entity_visibility::BlockEntityVisibility;

/// Block-entity model sentinel id; no vanilla network entity id is negative.
const SPAWNER_BLOCK_MODEL_ENTITY_ID: i32 = -1;

pub(crate) struct SpawnerDisplayEntitySubmission {
    pub instance: EntityModelInstance,
    /// Present only for Trial Spawners whose persistent equipment must be
    /// resolved by the shared held-item extraction path.
    pub entity_world: Option<WorldStore>,
}

#[cfg(test)]
pub(crate) fn spawner_display_entity_instances_from_world_at_partial_tick(
    world: &WorldStore,
    partial_tick: f32,
) -> Vec<EntityModelInstance> {
    spawner_display_entity_submissions_from_world_at_partial_tick(
        world,
        &world.block_entity_render_presence(None).spawner_columns,
        None,
        None,
        partial_tick,
        BlockEntityVisibility::new(None, [1, 1], 70.0, 8),
        &TerrainUploadState::default(),
    )
    .into_iter()
    .map(|submission| submission.instance)
    .collect()
}

pub(crate) fn spawner_display_entity_submissions_from_world_at_partial_tick(
    world: &WorldStore,
    columns: &[ChunkPos],
    item_runtime: Option<&NativeItemRuntime>,
    variant_textures: Option<&NativeEntityVariantTextureRuntime>,
    partial_tick: f32,
    visibility: BlockEntityVisibility,
    terrain_upload: &TerrainUploadState,
) -> Vec<SpawnerDisplayEntitySubmission> {
    let mut submissions: Vec<_> = world
        .spawner_display_entity_source_states_in_columns(
            columns.iter().copied(),
            partial_tick,
            |origin| visibility.section_may_be_visible(origin, world, terrain_upload),
        )
        .into_iter()
        .filter(|source| {
            visibility.default_block_position_is_visible(source.pos, world, terrain_upload)
        })
        .filter_map(|source| {
            if let Some(entity_world) = source.entity_world {
                spawner_entity_world_submission(
                    world,
                    entity_world,
                    source.pos,
                    source.display_entity_id,
                    source.spin_degrees,
                    source.scale,
                    item_runtime,
                    variant_textures,
                    partial_tick,
                )
            } else {
                spawner_display_entity_instance(source, world, partial_tick).map(|instance| {
                    SpawnerDisplayEntitySubmission {
                        instance,
                        entity_world: None,
                    }
                })
            }
        })
        .collect();
    submissions.extend(
        world
            .trial_spawner_display_entity_source_states_for_positions(partial_tick, |pos| {
                visibility.default_block_position_is_visible(pos, world, terrain_upload)
            })
            .into_iter()
            .filter_map(|source| {
                spawner_entity_world_submission(
                    world,
                    source.entity_world,
                    source.pos,
                    source.entity_id,
                    source.spin_degrees,
                    source.scale,
                    item_runtime,
                    variant_textures,
                    partial_tick,
                )
            }),
    );
    submissions
}

#[allow(clippy::too_many_arguments)]
fn spawner_entity_world_submission(
    world: &WorldStore,
    entity_world: WorldStore,
    pos: bbb_client_world::BlockPos,
    display_entity_id: i32,
    spin_degrees: f32,
    scale: f32,
    item_runtime: Option<&NativeItemRuntime>,
    variant_textures: Option<&NativeEntityVariantTextureRuntime>,
    partial_tick: f32,
) -> Option<SpawnerDisplayEntitySubmission> {
    let mut instance = match variant_textures {
        Some(textures) => {
            entity_model_instance_from_world_entity_with_variant_textures_at_partial_tick(
                &entity_world,
                item_runtime,
                textures,
                display_entity_id,
                partial_tick,
            )
        }
        None => entity_model_instance_from_world_entity_at_partial_tick(
            &entity_world,
            item_runtime,
            display_entity_id,
            partial_tick,
        ),
    }?;
    if matches!(instance.kind, EntityModelKind::NoRender) {
        return None;
    }
    instance = instance
        .with_precise_position([f64::from(pos.x), f64::from(pos.y), f64::from(pos.z)])
        .with_block_entity(|s| {
            s.spawner_display = Some(SpawnerDisplayRenderState {
                spin_degrees,
                scale,
            })
        });
    if let Some(light) = world.sample_render_light(pos) {
        instance = instance.with(|s| s.light_coords = light.packed());
    }
    Some(SpawnerDisplayEntitySubmission {
        instance,
        entity_world: Some(entity_world),
    })
}

fn spawner_display_entity_instance(
    source: SpawnerDisplayEntitySourceState,
    world: &WorldStore,
    partial_tick: f32,
) -> Option<EntityModelInstance> {
    let kind = entity_model_kind_for_world_entity_type_at_partial_tick(
        world,
        source.entity_type_id,
        partial_tick,
    );
    if matches!(kind, EntityModelKind::NoRender) {
        return None;
    }
    let mut instance = EntityModelInstance::new(
        SPAWNER_BLOCK_MODEL_ENTITY_ID,
        kind,
        [
            source.pos.x as f32,
            source.pos.y as f32,
            source.pos.z as f32,
        ],
        0.0,
    )
    .with_precise_position([
        f64::from(source.pos.x),
        f64::from(source.pos.y),
        f64::from(source.pos.z),
    ])
    .with(|s| s.age_in_ticks = partial_tick)
    .with_block_entity(|s| {
        s.spawner_display = Some(SpawnerDisplayRenderState {
            spin_degrees: source.spin_degrees,
            scale: source.scale,
        })
    });
    if let Some(light) = world.sample_render_light(source.pos) {
        instance = instance.with(|s| s.light_coords = light.packed());
    }
    Some(instance)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bbb_client_world::{
        BlockPos, ChunkColumn, ChunkPos, ChunkSection, ChunkState, LightData, LocalPlayerPoseState,
        PaletteDomain, PaletteKind, PalettedContainerData, WorldDimension,
    };
    use bbb_protocol::entity_types::VANILLA_ENTITY_TYPE_ZOMBIE_ID;
    use bbb_protocol::packets::{
        BlockEntityData, BlockPos as ProtocolBlockPos, BlockUpdate, Vec3d as ProtocolVec3d,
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
                    bbb_client_world::vanilla_air_block_state_id(),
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

    fn set_spawner(world: &mut WorldStore, pos: BlockPos) {
        let state_id = world
            .registries()
            .block_state_id_by_name_and_properties("minecraft:spawner", &BTreeMap::new())
            .expect("spawner block state is registered");
        assert!(world.apply_block_update(BlockUpdate {
            pos: ProtocolBlockPos {
                x: pos.x,
                y: pos.y,
                z: pos.z,
            },
            block_state_id: state_id,
        }));
    }

    fn apply_spawner_entity_data(world: &mut WorldStore, pos: BlockPos) {
        world
            .apply_block_entity_data(BlockEntityData {
                pos: ProtocolBlockPos {
                    x: pos.x,
                    y: pos.y,
                    z: pos.z,
                },
                block_entity_type_id:
                    bbb_protocol::block_entity_types::VANILLA_BLOCK_ENTITY_TYPE_MOB_SPAWNER_ID,
                raw_nbt: spawner_nbt("minecraft:zombie"),
            })
            .expect("spawner block entity data decodes");
    }

    fn spawner_nbt(entity_id: &str) -> Vec<u8> {
        let mut out = Vec::new();
        out.push(10);
        write_tag_name(&mut out, 2, "Delay");
        out.extend_from_slice(&20_i16.to_be_bytes());
        write_tag_name(&mut out, 10, "SpawnData");
        write_tag_name(&mut out, 10, "entity");
        write_tag_name(&mut out, 8, "id");
        write_nbt_string_payload(&mut out, entity_id);
        out.push(0);
        out.push(0);
        out.push(0);
        out
    }

    fn write_tag_name(out: &mut Vec<u8>, tag: u8, name: &str) {
        out.push(tag);
        write_nbt_string_payload(out, name);
    }

    fn write_nbt_string_payload(out: &mut Vec<u8>, value: &str) {
        let bytes = value.as_bytes();
        let len = u16::try_from(bytes.len()).expect("test nbt string fits u16");
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(bytes);
    }

    #[test]
    fn projects_spawner_display_entity_as_wrapped_entity_model_instance() {
        let mut world = world_with_air_chunk();
        let pos = BlockPos { x: 2, y: 3, z: 4 };
        set_spawner(&mut world, pos);
        apply_spawner_entity_data(&mut world, pos);
        world.set_local_player_pose(LocalPlayerPoseState {
            position: ProtocolVec3d {
                x: 2.5,
                y: 3.5,
                z: 5.5,
            },
            ..LocalPlayerPoseState::default()
        });
        world.advance_spawner_block_ticks(1);

        let instances = spawner_display_entity_instances_from_world_at_partial_tick(&world, 0.5);

        assert_eq!(instances.len(), 1);
        let instance = &instances[0];
        assert_eq!(instance.entity_id, SPAWNER_BLOCK_MODEL_ENTITY_ID);
        assert_eq!(instance.position, [2.0, 3.0, 4.0]);
        assert_eq!(instance.kind, EntityModelKind::Zombie { baby: false });
        let source = &world.spawner_display_entity_source_states(0.5)[0];
        assert_eq!(source.entity_type_id, VANILLA_ENTITY_TYPE_ZOMBIE_ID);
        assert_eq!(
            instance.block_entity.spawner_display,
            Some(SpawnerDisplayRenderState {
                spin_degrees: source.spin_degrees,
                scale: source.scale,
            })
        );
    }

    #[test]
    fn projects_trial_spawner_custom_entity_through_shared_entity_world() {
        let mut world = world_with_air_chunk();
        let pos = BlockPos { x: 2, y: 3, z: 4 };
        set_trial_spawner(&mut world, pos);
        world
            .apply_block_entity_data(BlockEntityData {
                pos: ProtocolBlockPos {
                    x: pos.x,
                    y: pos.y,
                    z: pos.z,
                },
                block_entity_type_id:
                    bbb_protocol::block_entity_types::VANILLA_BLOCK_ENTITY_TYPE_TRIAL_SPAWNER_ID,
                raw_nbt: trial_spawner_nbt(),
            })
            .expect("trial spawner block entity data decodes");
        world.advance_trial_spawner_block_ticks(1);

        let submissions = spawner_display_entity_submissions_from_world_at_partial_tick(
            &world,
            &world.block_entity_render_presence(None).spawner_columns,
            None,
            None,
            1.0,
            BlockEntityVisibility::new(None, [1, 1], 70.0, 8),
            &TerrainUploadState::default(),
        );
        let submission = submissions
            .iter()
            .find(|submission| submission.entity_world.is_some())
            .expect("trial spawner submission");
        assert_eq!(
            submission.instance.kind,
            EntityModelKind::Zombie { baby: true }
        );
        assert_eq!(submission.instance.position, [2.0, 3.0, 4.0]);
        assert_eq!(
            submission.instance.block_entity.spawner_display,
            Some(SpawnerDisplayRenderState {
                spin_degrees: 50.0,
                scale: 0.53125,
            })
        );
        let entity_world = submission.entity_world.as_ref().unwrap();
        assert!(entity_world
            .equipment_item(
                submission.instance.entity_id,
                bbb_protocol::packets::EquipmentSlot::MainHand,
            )
            .is_some());
    }

    #[test]
    fn ordinary_spawner_display_projects_configured_sheep_appearance() {
        let mut world = world_with_air_chunk();
        let pos = BlockPos { x: 4, y: 5, z: 6 };
        set_spawner(&mut world, pos);
        world.set_local_player_pose(LocalPlayerPoseState {
            position: ProtocolVec3d {
                x: 4.5,
                y: 5.0,
                z: 6.5,
            },
            ..LocalPlayerPoseState::default()
        });

        let mut raw_nbt = vec![10];
        write_tag_name(&mut raw_nbt, 2, "Delay");
        raw_nbt.extend_from_slice(&20_i16.to_be_bytes());
        write_tag_name(&mut raw_nbt, 10, "SpawnData");
        write_tag_name(&mut raw_nbt, 10, "entity");
        write_tag_name(&mut raw_nbt, 8, "id");
        write_nbt_string_payload(&mut raw_nbt, "minecraft:sheep");
        write_tag_name(&mut raw_nbt, 1, "Color");
        raw_nbt.push(14);
        write_tag_name(&mut raw_nbt, 1, "Sheared");
        raw_nbt.push(1);
        raw_nbt.push(0);
        raw_nbt.push(0);
        raw_nbt.push(0);

        world
            .apply_block_entity_data(BlockEntityData {
                pos: ProtocolBlockPos {
                    x: pos.x,
                    y: pos.y,
                    z: pos.z,
                },
                block_entity_type_id:
                    bbb_protocol::block_entity_types::VANILLA_BLOCK_ENTITY_TYPE_MOB_SPAWNER_ID,
                raw_nbt,
            })
            .expect("sheep spawner block entity data decodes");

        let submissions = spawner_display_entity_submissions_from_world_at_partial_tick(
            &world,
            &world.block_entity_render_presence(None).spawner_columns,
            None,
            None,
            1.0,
            BlockEntityVisibility::new(None, [1, 1], 70.0, 8),
            &TerrainUploadState::default(),
        );
        assert_eq!(submissions.len(), 1);
        assert!(matches!(
            submissions[0].instance.kind,
            EntityModelKind::Sheep {
                sheared: true,
                wool_color: bbb_client_render::SheepWoolColor::Red,
                ..
            }
        ));
        assert!(submissions[0].entity_world.is_some());
    }

    fn set_trial_spawner(world: &mut WorldStore, pos: BlockPos) {
        let state_id = world
            .registries()
            .block_state_id_by_name_and_properties(
                "minecraft:trial_spawner",
                &BTreeMap::from([
                    ("ominous".to_string(), "false".to_string()),
                    ("trial_spawner_state".to_string(), "active".to_string()),
                ]),
            )
            .expect("active trial spawner block state is registered");
        assert!(world.apply_block_update(BlockUpdate {
            pos: ProtocolBlockPos {
                x: pos.x,
                y: pos.y,
                z: pos.z,
            },
            block_state_id: state_id,
        }));
    }

    fn trial_spawner_nbt() -> Vec<u8> {
        let mut out = vec![10];
        write_tag_name(&mut out, 10, "spawn_data");
        write_tag_name(&mut out, 10, "entity");
        write_tag_name(&mut out, 8, "id");
        write_nbt_string_payload(&mut out, "minecraft:zombie");
        write_tag_name(&mut out, 1, "IsBaby");
        out.push(1);
        write_tag_name(&mut out, 10, "equipment");
        write_tag_name(&mut out, 10, "mainhand");
        write_tag_name(&mut out, 8, "id");
        write_nbt_string_payload(&mut out, "minecraft:stone");
        write_tag_name(&mut out, 3, "count");
        out.extend_from_slice(&1_i32.to_be_bytes());
        out.push(0);
        out.push(0);
        out.push(0);
        out.push(0);
        write_tag_name(&mut out, 4, "next_mob_spawns_at");
        out.extend_from_slice(&0_i64.to_be_bytes());
        out.push(0);
        out
    }
}
