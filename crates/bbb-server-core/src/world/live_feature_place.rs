//! Live `/place`, end platform and gateway placement through the level's
//! `WorldGenLevel`.

mod structures;
pub(in crate::world) use structures::{
    place_live_materialized_template, template_world_chunks, LiveTemplateSettings,
};

use std::sync::Arc;

use crate::random::GameRandom;
use bbb_protocol::block_state_types::VanillaBlockStateMirror;
use bbb_protocol::content_registry::ContentRegistry;
use bbb_protocol::packets::{BlockPos, Direction};
use bbb_protocol::{NbtSummaryEntry, NbtSummaryValue};
use bbb_registry_codec::random_source::RandomSource;
use bbb_server_datapack::structure_template::StructureTemplate;
use bbb_server_datapack::worldgen::{
    ConfiguredFeature, EndGatewayConfig, PlacedFeature, ProcessorList,
};
use bbb_server_worldgen::noise::mineshaft::MineshaftPlacementLevel;
use bbb_server_worldgen::tree::voxel_shape::BitSetDiscreteVoxelShape;
use bbb_server_worldgen::{place_configured_feature, WorldGenLevel};

use crate::world::simulation_level::LevelCtx;
use crate::world::{LevelId, ServerWorld};

/// Live-placement `WorldGenLevel` wrapper over `LevelCtx` that supplies biome
/// freeze/snow queries, end-crystal spawning, and O(1) tag lookups for `/place`
/// and runtime feature generation.
pub(super) struct LiveFeatureLevel<'a, 'b, 'c>(pub(super) &'c mut LevelCtx<'a, 'b>);

impl WorldGenLevel for LiveFeatureLevel<'_, '_, '_> {
    fn destroy_block_for_end_platform(&mut self, pos: BlockPos) {
        self.0.destroy_block_for_end_platform(pos)
    }

    fn ensure_can_write(&self, origin: BlockPos) -> bool {
        self.0.ensure_can_write(origin)
    }

    fn is_unobstructed(&self, origin: BlockPos) -> bool {
        self.0.is_unobstructed(origin)
    }

    fn get_block(&self, pos: BlockPos) -> i32 {
        self.0.get_block(pos)
    }

    fn update_shape_at_edge(
        &mut self,
        update_mode: i32,
        shape: &BitSetDiscreteVoxelShape,
        start_x: i32,
        start_y: i32,
        start_z: i32,
    ) {
        self.0
            .update_shape_at_edge(update_mode, shape, start_x, start_y, start_z)
    }

    fn update_template_shape_at_edge(
        &mut self,
        update_mode: i32,
        shape: &BitSetDiscreteVoxelShape,
        start_x: i32,
        start_y: i32,
        start_z: i32,
    ) {
        self.0
            .update_template_shape_at_edge(update_mode, shape, start_x, start_y, start_z)
    }

    fn update_from_neighbour_shapes(&mut self, state: i32, pos: BlockPos) -> i32 {
        self.0.update_from_neighbour_shapes(state, pos)
    }

    fn can_survive_at(&self, state: i32, pos: BlockPos) -> bool {
        self.0.can_survive_at(state, pos)
    }

    fn collision_shape_full_block_at(&self, state: i32, pos: BlockPos) -> bool {
        self.0.collision_shape_full_block_at(state, pos)
    }

    fn fire_state_for_placement(&self, pos: BlockPos) -> Option<i32> {
        self.0.fire_state_for_placement(pos)
    }

    fn push_entities_up(&mut self, old_state: i32, new_state: i32, pos: BlockPos) {
        self.0.push_entities_up(old_state, new_state, pos)
    }

    fn registry_tag_contains(&self, registry_id: &str, tag_id: &str, element_id: &str) -> bool {
        self.0
            .registry_tag_contains(registry_id, tag_id, element_id)
    }

    fn content_registry(&self) -> &ContentRegistry {
        self.0.content_registry()
    }

    fn block_state_in_tag(&self, state_id: i32, tag_id: &str) -> bool {
        LevelCtx::block_state_in_tag(self.0, state_id, tag_id)
    }

    fn registry_tag_members(&self, registry_id: &str, tag_id: &str) -> Vec<&str> {
        self.0.registry_tag_members(registry_id, tag_id)
    }

    fn block_entity_present(&self, pos: BlockPos) -> bool {
        self.0.block_entity_present(pos)
    }

    fn set_block(&mut self, pos: BlockPos, state: i32, update_flags: i32) -> bool {
        WorldGenLevel::set_block(self.0, pos, state, update_flags)
    }

    fn set_section_block(&mut self, pos: BlockPos, state: i32) -> bool {
        self.0.set_section_block(pos, state)
    }

    fn update_structure_neighbors(&mut self, pos: BlockPos, state: i32) {
        self.0.update_structure_neighbors(pos, state)
    }

    fn structure_block_entity_changed(&mut self, pos: BlockPos) {
        self.0.structure_block_entity_changed(pos)
    }

    fn add_template_entity_with_finalize(
        &mut self,
        nbt: &NbtSummaryValue,
        position: [f64; 3],
        rotation: [f32; 2],
        finalize: bool,
        transform: (u8, VanillaBlockStateMirror),
    ) {
        self.0
            .add_template_entity_with_finalize(nbt, position, rotation, finalize, transform)
    }

    fn prepare_structure_block(&mut self, pos: BlockPos) {
        self.0.prepare_structure_block(pos)
    }

    fn load_structure_block_entity(
        &mut self,
        pos: BlockPos,
        state: i32,
        record: &[NbtSummaryEntry],
    ) {
        self.0.load_structure_block_entity(pos, state, record)
    }

    fn get_min_y(&self) -> i32 {
        self.0.get_min_y()
    }

    fn get_max_y(&self) -> i32 {
        self.0.get_max_y()
    }

    fn get_min_gen_y(&self) -> i32 {
        self.0.get_min_gen_y()
    }

    fn get_gen_depth(&self) -> i32 {
        self.0.get_gen_depth()
    }

    fn get_sea_level(&self) -> i32 {
        self.0.get_sea_level()
    }

    fn get_raw_brightness(&self, pos: BlockPos, sky_darkening: i32) -> i32 {
        self.0.get_raw_brightness(pos, sky_darkening)
    }

    fn schedule_fluid_tick(&mut self, pos: BlockPos, delay: i32) {
        WorldGenLevel::schedule_fluid_tick(self.0, pos, delay)
    }

    fn schedule_block_tick(&mut self, pos: BlockPos, delay: i32) {
        WorldGenLevel::schedule_block_tick(self.0, pos, delay)
    }

    fn mark_pos_for_postprocessing(&mut self, pos: BlockPos) {
        self.0.mark_pos_for_postprocessing(pos)
    }

    fn get_world_surface_wg_height(&self, x: i32, z: i32) -> i32 {
        self.0.get_world_surface_wg_height(x, z)
    }

    fn get_ocean_floor_wg_height(&self, x: i32, z: i32) -> i32 {
        self.0.get_ocean_floor_wg_height(x, z)
    }

    fn set_brushable_block_loot_table(
        &mut self,
        pos: BlockPos,
        loot_table: &'static str,
        loot_table_seed: i64,
    ) {
        self.0
            .set_brushable_block_loot_table(pos, loot_table, loot_table_seed)
    }

    fn get_motion_blocking_no_leaves_height(&self, x: i32, z: i32) -> i32 {
        self.0.get_motion_blocking_no_leaves_height(x, z)
    }

    fn store_bee_nest_occupant(&mut self, pos: BlockPos, ticks_in_hive: i32) {
        self.0.store_bee_nest_occupant(pos, ticks_in_hive)
    }

    fn get_motion_blocking_height(&self, x: i32, z: i32) -> i32 {
        self.0.get_motion_blocking_height(x, z)
    }

    fn biome_at_should_freeze(&self, biome_pos: BlockPos, pos: BlockPos) -> bool {
        self.0.biome_at_should_freeze_for_feature(biome_pos, pos)
    }

    fn biome_should_snow(&self, pos: BlockPos) -> bool {
        self.0.biome_should_snow_for_feature(pos)
    }

    fn configured_feature(&self, resource_id: &str) -> Option<Arc<ConfiguredFeature>> {
        self.0.configured_feature(resource_id)
    }

    fn placed_feature(&self, resource_id: &str) -> Option<Arc<PlacedFeature>> {
        self.0.placed_feature(resource_id)
    }

    fn processor_list(&self, resource_id: &str) -> Option<Arc<ProcessorList>> {
        self.0.processor_list(resource_id)
    }

    fn set_block_entity_loot_table(&mut self, pos: BlockPos, loot_table: &'static str, seed: i64) {
        self.0.set_block_entity_loot_table(pos, loot_table, seed)
    }

    fn set_spawner_entity_id(&mut self, pos: BlockPos, entity_type: &'static str) {
        self.0.set_spawner_entity_id(pos, entity_type)
    }

    fn set_end_gateway_exit_position(&mut self, pos: BlockPos, exit: BlockPos, exact: bool) {
        self.0.set_end_gateway_exit_position(pos, exit, exact)
    }

    fn get_seed(&self) -> i64 {
        self.0.get_seed()
    }

    fn add_end_crystal(
        &mut self,
        position: [f64; 3],
        y_rot: f32,
        beam_target: Option<BlockPos>,
        invulnerable: bool,
    ) {
        self.0
            .spawn_feature_end_crystal(position, y_rot, beam_target, invulnerable)
    }

    fn structure_template(&self, resource_id: &str) -> Option<StructureTemplate> {
        self.0.structure_template(resource_id)
    }

    fn fast_lava_dimension_value(&self) -> bool {
        self.0.fast_lava_dimension_value()
    }

    fn get_world_surface_height(&self, x: i32, z: i32) -> i32 {
        self.0.get_world_surface_height(x, z)
    }

    fn get_ocean_floor_height(&self, x: i32, z: i32) -> i32 {
        self.0.get_ocean_floor_height(x, z)
    }

    fn is_server_level(&self) -> bool {
        self.0.is_server_level()
    }

    fn biome_filter_should_place(&self, origin: BlockPos, top_feature: &str) -> bool {
        self.0.biome_filter_should_place(origin, top_feature)
    }

    fn next_level_random_boolean(&mut self) -> bool {
        self.0.next_level_random_boolean()
    }

    fn next_level_random_int(&mut self, bound: i32) -> i32 {
        self.0.next_level_random_int(bound)
    }

    fn add_structure_mob(&mut self, resource_id: &str, position: [f64; 3]) {
        self.0.add_structure_mob(resource_id, position)
    }

    fn add_structure_item_frame(&mut self, position: BlockPos, facing: Direction, item: &str) {
        self.0.add_structure_item_frame(position, facing, item)
    }

    fn add_template_entity(
        &mut self,
        nbt: &NbtSummaryValue,
        position: [f64; 3],
        rotation: [f32; 2],
    ) {
        self.0.add_template_entity(nbt, position, rotation)
    }
}

impl MineshaftPlacementLevel for LiveFeatureLevel<'_, '_, '_> {
    fn add_mineshaft_chest_minecart(&mut self, position: [f64; 3], loot_seed: i64) {
        self.0.add_mineshaft_chest_minecart(position, loot_seed)
    }

    fn mineshaft_blocking_biome(&self, pos: BlockPos) -> bool {
        self.0.mineshaft_blocking_biome(pos)
    }
}

impl ServerWorld {
    pub(super) fn create_end_spawn_platform(&mut self, dimension: LevelId, origin: BlockPos) {
        self.with_level(dimension, |level| {
            bbb_server_worldgen::create_end_platform(&mut LiveFeatureLevel(level), origin, true)
        })
    }

    pub(super) fn place_gateway_island(&mut self, dimension: LevelId, origin: BlockPos) {
        let Some(feature) = self.configured_feature("minecraft:end_island") else {
            return;
        };
        let packed = ((i64::from(origin.x) & 0x3ffffff) << 38)
            | ((i64::from(origin.z) & 0x3ffffff) << 12)
            | (i64::from(origin.y) & 0xfff);
        let random = GameRandom::with_seed(packed);
        self.with_level(dimension, |level| {
            place_configured_feature(&feature, &mut LiveFeatureLevel(level), origin, &mut &random)
        });
    }

    pub(super) fn create_gateway_return(
        &mut self,
        dimension: LevelId,
        origin: BlockPos,
        exit: BlockPos,
    ) {
        let feature = ConfiguredFeature::EndGateway(EndGatewayConfig {
            exit: Some(exit),
            exact: false,
        });
        self.with_live_placement(dimension, |level, random| {
            place_configured_feature(&feature, level, origin, random)
        });
    }

    pub(crate) fn place_live_configured_feature(
        &mut self,
        dimension: LevelId,
        feature_id: &str,
        origin: BlockPos,
    ) -> bool {
        let Some(feature) = self.configured_feature(feature_id) else {
            return false;
        };
        self.with_live_placement(dimension, |level, random| {
            place_configured_feature(&feature, level, origin, random)
        })
    }

    fn configured_feature(&self, id: &str) -> Option<std::sync::Arc<ConfiguredFeature>> {
        let worldgen = &self.datapacks()?.registries.worldgen;
        worldgen.configured_features.get(id).cloned()
    }

    /// One level frame placing with the level's own random.
    fn with_live_placement<T>(
        &mut self,
        dimension: LevelId,
        place: impl FnOnce(&mut LiveFeatureLevel<'_, '_, '_>, &mut dyn RandomSource) -> T,
    ) -> T {
        self.with_level(dimension, |level| {
            let mut random = level.level_random();
            let mut live_level = LiveFeatureLevel(level);
            place(&mut live_level, &mut random)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::admin::{AdminEnvelope, AdminRequest, AdminResult, AdminScope, CommandReport};
    use crate::world::level_blocks::stored_block_state;
    use crate::world::WorldEvent;
    use bbb_protocol::block_state_types::vanilla_block_state_identity;
    use bbb_protocol::packets::Vec3d;
    use bbb_server_types::save::Java26BuiltinDimension;
    use std::sync::Arc;

    use crate::world::{ServerWorld, ServerWorldConfig};

    fn startup() -> Arc<bbb_server_datapack::startup::DatapackStartup> {
        Arc::new(
            bbb_server_datapack::startup::DatapackStartup::load(
                &bbb_server_datapack::startup::DatapackStartupOptions {
                    datapacks_dir: None,
                    saved_data_packs: None,
                    safe_mode: false,
                    limits: bbb_server_datapack::registry_data_loader::DatapackLoadLimits::default(
                    ),
                },
            )
            .expect("the embedded vanilla snapshot loads"),
        )
    }

    fn world() -> ServerWorld {
        ServerWorld::new(ServerWorldConfig {
            datapacks: Some(startup()),
            ..ServerWorldConfig::default()
        })
        .unwrap()
    }

    fn load_place_neighborhood(world: &mut ServerWorld, center_chunk_x: i32) {
        for chunk_x in (center_chunk_x - 1)..=(center_chunk_x + 1) {
            for chunk_z in -1..=1 {
                let _ = world.block_state(
                    Java26BuiltinDimension::Overworld,
                    BlockPos {
                        x: chunk_x * 16,
                        y: 80,
                        z: chunk_z * 16,
                    },
                );
            }
        }
    }

    #[test]
    fn place_commands_publish_blocks_loot_and_saved_entities() {
        let mut world = world();
        load_place_neighborhood(&mut world, 0);
        let dimension = LevelId::from(Java26BuiltinDimension::Overworld);
        let template = world
            .cold
            .structure_templates
            .get(
                "minecraft:igloo/bottom",
                Some(&world.datapacks().unwrap().structures),
            )
            .unwrap();
        let chest = template.materialized().palettes[0]
            .blocks
            .iter()
            .find(|block| {
                vanilla_block_state_identity(block.state)
                    .is_some_and(|state| state.name == "minecraft:chest")
            })
            .unwrap();
        let chest_pos = BlockPos {
            x: chest.position.x,
            y: 80 + chest.position.y,
            z: chest.position.z,
        };
        let completions = crate::commands::completion_suggestions_in_world(
            "place template minecraft:igloo/",
            &crate::commands::CommandSource::server(
                "test",
                crate::commands::CommandPermission::Owner,
            ),
            &world,
            &ServerWorld::console_origin(),
        );
        assert!(completions
            .suggestions
            .iter()
            .any(|suggestion| suggestion.text == "minecraft:igloo/bottom"));
        let before = world.level_by_id(&dimension).entities.len();
        let mut events = Vec::new();
        world.apply_admin(
            admin_envelope("place-template"),
            AdminRequest::ExecuteCommand {
                command: "place template minecraft:igloo/bottom 0 80 0 none none 1 42 strict"
                    .into(),
            },
            &mut events,
        );
        let (report, _) = command_report(&events);
        assert_eq!(report.result, Some(1), "{:?}", report.messages);
        let level = world.level_by_id(&dimension);
        assert_eq!(stored_block_state(&level.chunks, chest_pos), chest.state);
        let chest = level
            .chunks
            .block_entities()
            .get(chest_pos)
            .unwrap()
            .command_data()
            .expect("fixture chest data");
        let bbb_protocol::NbtSummaryValue::Compound(entries) = chest else {
            panic!("chest compound");
        };
        assert!(entries.iter().any(|entry| entry.name == "Items"));
        assert_eq!(
            level.entities.len() - before,
            template.materialized().entities.len()
        );
        let snapshot = world.entity_nbt_read_snapshot();
        let saved = crate::entity::save::write_entity_chunk(&level.entities, (0, 0)).unwrap();
        assert_eq!(
            saved.entities().len(),
            template.materialized().entities.len()
        );
        let mut restored =
            crate::entity::EntityStore::new(0, crate::entity::EntityIdCounter::new());
        let ids = crate::entity::save::read_entity_chunk_with_context(
            &mut restored,
            &saved,
            snapshot.context(),
        )
        .unwrap();
        assert_eq!(ids.len(), template.materialized().entities.len());

        for x in 0..=4 {
            for z in -2..=2 {
                let _ = world.block_state(
                    Java26BuiltinDimension::Overworld,
                    BlockPos {
                        x: x * 16,
                        y: 80,
                        z: z * 16,
                    },
                );
            }
        }
        events.clear();
        world.apply_admin(
            admin_envelope("place-structure"),
            AdminRequest::ExecuteCommand {
                command: "place structure minecraft:desert_pyramid 32 80 0".into(),
            },
            &mut events,
        );
        let (report, _) = command_report(&events);
        assert_eq!(report.result, Some(1), "{:?}", report.messages);
        let chests = (0..=4)
            .flat_map(|x| (-2..=2).map(move |z| (x, z)))
            .flat_map(|chunk| {
                world
                    .level_by_id(&dimension)
                    .chunks
                    .block_entities()
                    .chunk(chunk)
            })
            .filter(|entity| {
                let bbb_protocol::NbtSummaryValue::Compound(entries) = entity
                    .command_data_with_resolver(
                        crate::world::registry_runtime::item_stack_resolver_for_test(),
                    )
                    .expect("fixture block entity data")
                else {
                    return false;
                };
                entries.iter().any(|entry| {
                    entry.name == "LootTable"
                        && entry.value
                            == bbb_protocol::NbtSummaryValue::String(
                                "minecraft:chests/desert_pyramid".into(),
                            )
                })
            })
            .count();
        assert_eq!(chests, 4);

        let base = world
            .cold
            .structure_templates
            .get(
                "minecraft:pillager_outpost/base_plate",
                Some(&world.datapacks().unwrap().structures),
            )
            .unwrap();
        let target = &base.materialized().palettes[0].jigsaws[0].name;
        events.clear();
        world.apply_admin(
            admin_envelope("place-jigsaw"),
            AdminRequest::ExecuteCommand {
                command: format!(
                    "place jigsaw minecraft:pillager_outpost/base_plates {target} 1 48 80 0"
                ),
            },
            &mut events,
        );
        let (report, _) = command_report(&events);
        assert_eq!(report.result, Some(1), "{:?}", report.messages);
        assert!((32..=64).any(|x| (-16..=16).any(|z| (72..=88).any(|y| {
            vanilla_block_state_identity(stored_block_state(
                &world.level_by_id(&dimension).chunks,
                BlockPos { x, y, z },
            ))
            .is_some_and(|state| {
                state.name == "minecraft:cobblestone" || state.name == "minecraft:mossy_cobblestone"
            })
        }))));

        world.with_live_placement(dimension, |level, _| {
            bbb_server_worldgen::noise::mineshaft::MineshaftPlacementLevel::add_mineshaft_chest_minecart(level, [0.5, 80.0, 0.5], 42);
            true
        });
        let snapshot = world.entity_nbt_read_snapshot();
        let saved = crate::entity::save::write_entity_chunk(
            &world.level_by_id(&dimension).entities,
            (0, 0),
        )
        .unwrap();
        let mut restored =
            crate::entity::EntityStore::new(0, crate::entity::EntityIdCounter::new());
        crate::entity::save::read_entity_chunk_with_context(
            &mut restored,
            &saved,
            snapshot.context(),
        )
        .unwrap();
        let pending = restored
            .ids()
            .into_iter()
            .filter_map(|id| {
                crate::entity::minecart_container::minecart_container(restored.get(id)?.data())
            })
            .find(|container| container.loot_table_id().is_some())
            .unwrap();
        assert_eq!(
            pending.loot_table_id().as_deref(),
            Some("minecraft:chests/abandoned_mineshaft")
        );
        assert_eq!(pending.loot_table_seed(), 42);

        let template = bbb_server_datapack::structure_template::StructureTemplate::from_materialized(
            bbb_server_datapack::structure_template::MaterializedStructureTemplate {
                size: [1, 1, 1],
                palettes: vec![bbb_server_datapack::structure_template::StructureTemplatePalette {
                    blocks: vec![bbb_server_datapack::structure_template::StructureTemplateBlock {
                        position: BlockPos { x: 0, y: 0, z: 0 },
                        state: bbb_protocol::block_state_types::vanilla_block_state_id_by_name_and_properties(
                            "minecraft:stone", &Default::default(),
                        ).unwrap(),
                        nbt: None,
                    }],
                    jigsaws: Vec::new(),
                }],
                entities: vec![bbb_server_datapack::structure_template::StructureTemplateEntity {
                    position_bits: [0.5_f64.to_bits(), 1.0_f64.to_bits(), 0.5_f64.to_bits()],
                    block_position: BlockPos { x: 0, y: 1, z: 0 },
                    nbt: bbb_protocol::nbt_summary::parse_snbt_compound(
                        "{id:'minecraft:cow',NoAI:1b,NoGravity:1b,Team:'template_team',Tags:['template_team_probe']}",
                    ).unwrap(),
                }],
            },
        ).unwrap();
        assert!(world
            .cold
            .structure_templates
            .put("test:team_probe", template));
        let (sender, receiver) = crate::tests::mailbox();
        crate::tests::join_loaded(&sender, &receiver, &mut world, 81, "template_watcher", 8001);
        events.clear();
        for command in [
            "team add template_team",
            "place template test:team_probe 8 100 8",
        ] {
            let sequence = world.last_command_sequence + 1;
            let tick = world.tick(vec![crate::mailbox::CommandEnvelope::for_test(
                sequence,
                crate::mailbox::WorldProducerClass::Admin,
                crate::world::WorldCommand::Admin {
                    envelope: AdminEnvelope {
                        operation_id: sequence,
                        request_id: format!("template-team-{sequence}"),
                        ..admin_envelope("template-team")
                    },
                    request: AdminRequest::ExecuteCommand {
                        command: command.into(),
                    },
                },
            )]);
            assert_eq!(command_report(&tick.events).0.result, Some(1));
            events.extend(tick.events);
        }
        let cow = world
            .level_by_id(&dimension)
            .entities
            .ids()
            .into_iter()
            .find(|id| {
                let body = world.level_by_id(&dimension).entities.get(*id).unwrap();
                body.entity_type_id() == bbb_protocol::entity_types::VANILLA_ENTITY_TYPE_COW_ID
                    && body
                        .entity_tags()
                        .iter()
                        .any(|tag| tag == "template_team_probe")
            })
            .unwrap();
        let uuid = world
            .level_by_id(&dimension)
            .entities
            .get(cow)
            .unwrap()
            .uuid();
        let bbb_protocol::NbtSummaryValue::Compound(record) = world
            .level_by_id(&dimension)
            .entities
            .command_data(cow)
            .unwrap()
        else {
            panic!("template cow record");
        };
        assert!(record.iter().any(|field| field.name == "UUID"
            && field.value == crate::entity::save::uuid_int_array(uuid)));
        assert!(!record.iter().any(|field| field.name == "Team"));
        for flag in ["NoAI", "NoGravity"] {
            assert!(record
                .iter()
                .any(|field| field.name == flag
                    && field.value == bbb_protocol::NbtSummaryValue::Byte(1)));
        }
        assert!(record.iter().any(|field| field.name == "Tags"
            && matches!(&field.value, bbb_protocol::NbtSummaryValue::List(tags)
                if tags.contains(&bbb_protocol::NbtSummaryValue::String("template_team_probe".into())))));
        for command in [
            "execute if entity @e[type=minecraft:cow,tag=template_team_probe,team=template_team]",
            "execute unless entity @e[type=minecraft:cow,tag=template_team_probe,team=!template_team]",
        ] {
            let sequence = world.last_command_sequence + 1;
            let tick = world.tick(vec![crate::mailbox::CommandEnvelope::for_test(
                sequence,
                crate::mailbox::WorldProducerClass::Admin,
                crate::world::WorldCommand::Admin {
                    envelope: AdminEnvelope {
                        operation_id: sequence,
                        request_id: format!("template-team-{sequence}"),
                        ..admin_envelope("template-team")
                    },
                    request: AdminRequest::ExecuteCommand { command: command.into() },
                },
            )]);
            assert_eq!(command_report(&tick.events).0.result, Some(1));
            events.extend(tick.events);
        }
        let member = uuid.to_string();
        assert!(events.iter().any(|event| matches!(event,
            WorldEvent::Send { connection_id: crate::connection::ConnectionId(81),
                packet: crate::connection::ClientboundPlayPacket::SetPlayerTeam(team) }
                if team.name == "template_team" && team.players.iter().any(|player| player == &member)
        )));
        assert!(world
            .scoreboard
            .pack()
            .teams
            .iter()
            .any(|team| team.name == "template_team"
                && team.players.iter().any(|player| player == &member)));
    }

    #[test]
    fn place_end_island_writes_end_stone_on_a_live_level() {
        let mut world = world();
        let origin = BlockPos { x: 0, y: 80, z: 0 };
        let _ = world.block_state(Java26BuiltinDimension::Overworld, origin);
        assert!(
            world.place_live_configured_feature(
                Java26BuiltinDimension::Overworld.into(),
                "minecraft:end_island",
                origin,
            ),
            "end_island places"
        );
        let state = world
            .block_state(Java26BuiltinDimension::Overworld, origin)
            .expect("the origin is in the world");
        assert_eq!(
            vanilla_block_state_identity(state)
                .expect("end stone is a catalog state")
                .name,
            "minecraft:end_stone"
        );
    }

    #[test]
    fn retained_feature_that_returns_false_fails() {
        let mut world = world();
        let origin = BlockPos { x: 0, y: 80, z: 0 };
        let _ = world.block_state(Java26BuiltinDimension::Overworld, origin);
        assert!(
            !world.place_live_configured_feature(
                Java26BuiltinDimension::Overworld.into(),
                "minecraft:blue_ice",
                origin,
            ),
            "blue ice refuses an origin above sea level"
        );
    }

    #[test]
    fn place_unknown_feature_fails() {
        let mut world = world();
        let origin = BlockPos { x: 0, y: 80, z: 0 };
        assert!(
            !world.place_live_configured_feature(
                Java26BuiltinDimension::Overworld.into(),
                "minecraft:not_a_configured_feature",
                origin,
            ),
            "an unknown retained element fails"
        );
    }

    #[test]
    fn command_minecart_commits_the_settled_place_result() {
        let mut world = world();
        load_place_neighborhood(&mut world, 0);
        load_place_neighborhood(&mut world, 4);
        let failure = world.spawn_command_minecart_for_test(
            Java26BuiltinDimension::Overworld,
            Vec3d {
                x: 0.5,
                y: 80.0,
                z: 0.5,
            },
        );
        let success = world.spawn_command_minecart_for_test(
            Java26BuiltinDimension::Overworld,
            Vec3d {
                x: 0.5,
                y: 80.0,
                z: 0.5,
            },
        );
        world.edit_command_minecart_for_test(
            Java26BuiltinDimension::Overworld,
            failure,
            "place feature minecraft:blue_ice 64 80 0",
            true,
        );
        world.edit_command_minecart_for_test(
            Java26BuiltinDimension::Overworld,
            success,
            "place feature minecraft:end_island 0 80 0",
            true,
        );
        world.queue_command_minecart_execution_for_test(Java26BuiltinDimension::Overworld, failure);
        world.queue_command_minecart_execution_for_test(Java26BuiltinDimension::Overworld, success);
        world.run_pending_command_minecart_executions_for_test(
            Java26BuiltinDimension::Overworld,
            &mut Vec::new(),
        );

        let data = |id| {
            let entity = world
                .stored_entity_for_test(Java26BuiltinDimension::Overworld, id)
                .expect("command minecart remains live");
            let crate::entity::EntityData::CommandBlockMinecart(data) = entity.data() else {
                panic!("command minecart data")
            };
            data
        };
        assert_eq!(data(failure).success_count(), 0);
        assert!(data(failure)
            .last_output()
            .is_some_and(|output| output.text().contains("commands.place.feature.failed")));
        assert_eq!(data(success).success_count(), 1);
        assert!(data(success)
            .last_output()
            .is_some_and(|output| output.text().contains("commands.place.feature.success")));
    }

    fn admin_envelope(request_id: &str) -> AdminEnvelope {
        AdminEnvelope {
            operation_id: 1,
            request_id: request_id.to_string(),
            principal: "agent".to_string(),
            scope: AdminScope::Command,
            deadline_tick: u64::MAX,
            now: 1_755_000_000_000,
        }
    }

    fn command_report(events: &[WorldEvent]) -> (&CommandReport, bool) {
        events
            .iter()
            .find_map(|event| {
                let WorldEvent::Admin(outcome) = event else {
                    return None;
                };
                let Ok(AdminResult::Command(report)) = &outcome.result else {
                    return None;
                };
                Some((report, outcome.replayed))
            })
            .expect("command.execute produces one command report")
    }

    #[test]
    fn admin_command_and_replay_report_the_settled_place_result() {
        for (feature, chunk_x, expected) in [
            ("minecraft:end_island", 0, Some(1)),
            ("minecraft:blue_ice", 4, None),
        ] {
            let mut world = world();
            load_place_neighborhood(&mut world, chunk_x);
            let envelope = admin_envelope(feature);
            let request = AdminRequest::ExecuteCommand {
                command: format!("place feature {feature} {} 80 0", chunk_x * 16),
            };
            let mut first = Vec::new();
            world.apply_admin(envelope.clone(), request.clone(), &mut first);
            let (report, replayed) = command_report(&first);
            assert!(!replayed);
            assert_eq!(report.result, expected);
            assert_eq!(report.messages.len(), 1);

            let mut replay = Vec::new();
            world.apply_admin(envelope, request, &mut replay);
            let (replay_report, replayed) = command_report(&replay);
            assert!(replayed);
            assert_eq!(replay_report, report);
        }
    }

    #[test]
    fn live_feature_placement_freezes_snows_spawns_end_crystals_and_checks_custom_block_tags() {
        let mut builder = crate::plugin::ServerPluginRegistryBuilder::new();
        builder.register_block(bbb_protocol::content_registry::ModBlockRegistration {
            resource_id: "testmod:custom_rock".into(),
            state_count: 1,
            light_emission: 0,
            destroy_speed: 1.5,
            full_cube_collision: true,
            dynamic_light_rgb: None,
        });
        let plugins = Arc::new(builder.freeze().unwrap());
        let content_registry = Arc::clone(plugins.content_registry());
        let custom_rock_state = content_registry
            .block_by_resource_id("testmod:custom_rock")
            .unwrap()
            .first_state_id;
        let mut custom_startup = (*startup()).clone();
        custom_startup.content_registry = content_registry;
        custom_startup
            .tags
            .registries
            .iter_mut()
            .find(|registry| registry.registry_id == "minecraft:block")
            .unwrap()
            .tags
            .entry("minecraft:base_stone_overworld".into())
            .or_default()
            .push("testmod:custom_rock".into());

        let mut world = ServerWorld::new(ServerWorldConfig {
            datapacks: Some(Arc::new(custom_startup)),
            plugins,
            ..ServerWorldConfig::default()
        })
        .unwrap();
        load_place_neighborhood(&mut world, 0);
        let dimension = LevelId::from(Java26BuiltinDimension::Overworld);

        let mut events = Vec::new();
        world.apply_admin(
            admin_envelope("fill-snowy"),
            AdminRequest::ExecuteCommand {
                command: "fillbiome 0 56 0 15 95 15 minecraft:snowy_plains".into(),
            },
            &mut events,
        );
        assert!(command_report(&events).0.result.is_some_and(|n| n > 0));

        let stone = bbb_protocol::block_state_types::vanilla_block_default_state_id(
            bbb_protocol::block_types::VANILLA_BLOCK_STONE_ID,
        )
        .unwrap();
        let water = bbb_protocol::block_state_types::vanilla_block_default_state_id(
            bbb_protocol::block_types::VANILLA_BLOCK_WATER_ID,
        )
        .unwrap();
        let ice = bbb_protocol::block_state_types::vanilla_block_default_state_id(
            bbb_protocol::block_types::VANILLA_BLOCK_ICE_ID,
        )
        .unwrap();
        let snow = bbb_protocol::block_state_types::vanilla_block_default_state_id(
            bbb_protocol::block_types::VANILLA_BLOCK_SNOW_ID,
        )
        .unwrap();

        // F-190: live `minecraft:freeze_top_layer` freezes water (even when
        // surrounded by water) and lays snow over solid ground in a snowy biome.
        world.with_level(dimension, |level| {
            for dx in -1..=1 {
                for dz in -1..=1 {
                    let _ = WorldGenLevel::set_block(
                        level,
                        BlockPos {
                            x: 4 + dx,
                            y: 80,
                            z: 4 + dz,
                        },
                        water,
                        2,
                    );
                }
            }
            let _ = WorldGenLevel::set_block(
                level,
                BlockPos {
                    x: 10,
                    y: 80,
                    z: 10,
                },
                stone,
                2,
            );
        });
        assert!(world.place_live_configured_feature(
            dimension,
            "minecraft:freeze_top_layer",
            BlockPos { x: 0, y: 80, z: 0 },
        ));
        assert_eq!(
            stored_block_state(
                &world.level_by_id(&dimension).chunks,
                BlockPos { x: 4, y: 80, z: 4 },
            ),
            ice
        );
        assert_eq!(
            stored_block_state(
                &world.level_by_id(&dimension).chunks,
                BlockPos {
                    x: 10,
                    y: 81,
                    z: 10
                },
            ),
            snow
        );

        // F-209: live water `Lake` invokes `biome_at_should_freeze` at `origin.y + 4`
        // (`origin` shifted by `(-8, -4, -8)`), freezing a water cell at `(0, 64, 0)`
        // outside the lake shell.
        world.with_level(dimension, |level| {
            for x in 0..16 {
                for z in 0..16 {
                    for y in 59..68 {
                        let _ = WorldGenLevel::set_block(level, BlockPos { x, y, z }, stone, 2);
                    }
                }
            }
            let _ = WorldGenLevel::set_block(level, BlockPos { x: 0, y: 64, z: 0 }, water, 2);
        });
        let lake = ConfiguredFeature::Lake {
            fluid: bbb_server_datapack::worldgen::BlockStateProvider::Simple(water),
            barrier: bbb_server_datapack::worldgen::BlockStateProvider::Simple(stone),
        };
        assert!(world.with_live_placement(dimension, |level, random| {
            place_configured_feature(&lake, level, BlockPos { x: 8, y: 64, z: 8 }, random)
        }));
        assert_eq!(
            stored_block_state(
                &world.level_by_id(&dimension).chunks,
                BlockPos { x: 0, y: 64, z: 0 },
            ),
            ice
        );

        // F-239: live `EndSpike` spawns its `EndCrystal` entity with beam target
        // and invulnerability intact.
        let beam_target = BlockPos { x: 0, y: 128, z: 0 };
        let spike = ConfiguredFeature::EndSpike(bbb_server_datapack::worldgen::EndSpikeConfig {
            crystal_invulnerable: true,
            spikes: vec![bbb_server_datapack::worldgen::EndSpike {
                center_x: 8,
                center_z: 8,
                radius: 2,
                height: 75,
                guarded: false,
            }],
            crystal_beam_target: Some(beam_target),
        });
        assert!(world.with_live_placement(dimension, |level, random| {
            place_configured_feature(&spike, level, BlockPos { x: 8, y: 64, z: 8 }, random)
        }));
        let entities = &world.level_by_id(&dimension).entities;
        let crystal = entities
            .ids()
            .into_iter()
            .filter_map(|id| entities.get(id))
            .find(|entity| matches!(entity.data(), crate::entity::EntityData::EndCrystal(_)))
            .expect("live end_spike must spawn an EndCrystal entity");
        assert!(crystal.invulnerable());
        let crate::entity::EntityData::EndCrystal(crystal_data) = crystal.data() else {
            unreachable!()
        };
        assert_eq!(crystal_data.beam_target(), Some(beam_target));
        assert_eq!(
            crystal.position(),
            Vec3d {
                x: 8.5,
                y: 76.0,
                z: 8.5,
            }
        );

        // F-240: live `WorldGenLevel::block_state_in_tag` resolves registered
        // custom blocks inside block tags.
        let matched = world.with_live_placement(dimension, |level, _| {
            level.block_state_in_tag(custom_rock_state, "minecraft:base_stone_overworld")
        });
        assert!(matched);
    }
}
