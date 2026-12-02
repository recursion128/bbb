use super::*;
use crate::chunk::noise_generator::overworld_program;
use crate::chunk::ChunkStore;
use crate::world::ServerWorldConfig;
use bbb_protocol::block_state_types::vanilla_block_state_id_by_name_and_properties;
use bbb_server_persistence::{Java26ChunkContext, Java26ChunkData};
use bbb_server_types::save::{Java26BuiltinDimension, Java26LevelKey};

#[test]
fn save_success_acknowledges_only_whole_writes_from_that_request() {
    let program = overworld_program(true, 0);
    let mut world = ServerWorld::new(ServerWorldConfig::default()).unwrap();
    let level = world.level_mut(Java26BuiltinDimension::Overworld);
    level.chunks =
        ChunkStore::new_overworld_carvers_with_structure_generation(program, false).unwrap();
    for chunk in [(-8, 8), (3, -5)] {
        level.chunks.try_load_column(chunk.0, chunk.1).unwrap();
    }
    let request = world
        .save_request(1_786_000_009_999, 300, RegionCompression::Zlib)
        .unwrap();
    assert_eq!(
        request
            .chunk_writes
            .iter()
            .map(|write| (write.chunk_x, write.chunk_z))
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([(-8, 8), (3, -5)])
    );
    assert!(world
        .level(Java26BuiltinDimension::Overworld)
        .saved_chunks
        .is_empty());

    let mut first_success = request.clone();
    first_success.chunk_writes.truncate(1);
    let acknowledged = (
        first_success.chunk_writes[0].chunk_x,
        first_success.chunk_writes[0].chunk_z,
    );
    world.acknowledge_save_success(&first_success);
    assert_eq!(
        world
            .level(Java26BuiltinDimension::Overworld)
            .chunks
            .pending_initial_persistence()
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([if acknowledged == (-8, 8) {
            (3, -5)
        } else {
            (-8, 8)
        }])
    );

    world.acknowledge_save_success(&request);
    assert_eq!(
        world
            .level(Java26BuiltinDimension::Overworld)
            .chunks
            .pending_initial_persistence()
            .count(),
        0
    );
    assert!(world
        .save_request(1_786_000_010_000, 301, RegionCompression::Zlib)
        .unwrap()
        .chunk_writes
        .is_empty());
}

#[test]
fn a_detached_save_retires_unchanged_created_chunks_and_keeps_advanced_ones() {
    let program = overworld_program(true, 0);
    let mut world = ServerWorld::new(ServerWorldConfig::default()).unwrap();
    let level = world.level_mut(Java26BuiltinDimension::Overworld);
    level.chunks =
        ChunkStore::new_overworld_carvers_with_structure_generation(program, false).unwrap();
    level.chunks.try_load_column(3, -5).unwrap();
    let request = world
        .save_request(1_786_000_009_999, 300, RegionCompression::Zlib)
        .unwrap();
    assert_eq!(request.chunk_writes.len(), 1);

    // An unchanged newly generated chunk retires its first-write intent once
    // the detached autosave finishes, so subsequent autosaves do not rewrite it.
    world.acknowledge_detached_save(&request);
    assert!(world
        .save_request(1_786_000_010_000, 301, RegionCompression::Zlib)
        .unwrap()
        .chunk_writes
        .is_empty());

    // A newly generated chunk that advances generation status while a detached
    // save is in flight stays pending for the next save.
    let level = world.level_mut(Java26BuiltinDimension::Overworld);
    level
        .chunks
        .ensure_loading_generation(&[((4, -5), bbb_server_persistence::Java26ChunkStatus::Biomes)])
        .unwrap();
    let in_flight = world
        .save_request(1_786_000_010_001, 302, RegionCompression::Zlib)
        .unwrap();
    assert!(in_flight
        .chunk_writes
        .iter()
        .any(|write| (write.chunk_x, write.chunk_z) == (4, -5)));
    world
        .level_mut(Java26BuiltinDimension::Overworld)
        .chunks
        .try_load_column(4, -5)
        .unwrap();
    world.acknowledge_detached_save(&in_flight);
    let follow_up = world
        .save_request(1_786_000_010_002, 303, RegionCompression::Zlib)
        .unwrap();
    assert!(follow_up
        .chunk_writes
        .iter()
        .any(|write| (write.chunk_x, write.chunk_z) == (4, -5)));
    world.acknowledge_detached_save(&follow_up);
    assert!(world
        .save_request(1_786_000_010_003, 304, RegionCompression::Zlib)
        .unwrap()
        .chunk_writes
        .is_empty());
}

#[test]
fn ordinary_neighbor_save_dirty_survives_light_publication_and_repeated_save() {
    let mut world = ServerWorld::new(ServerWorldConfig::default()).unwrap();
    let dimension = Java26BuiltinDimension::Overworld;
    let west = (0, 0);
    let east = (1, 0);
    let glowstone =
        vanilla_block_state_id_by_name_and_properties("minecraft:glowstone", &BTreeMap::new())
            .unwrap();
    let expected_light = {
        let level = world.level_mut(dimension);
        level.chunks.begin_ordinary_light_restore();
        for chunk in [west, east] {
            level.chunks.try_load_column(chunk.0, chunk.1).unwrap();
        }
        level.chunks.finish_ordinary_light_restore().unwrap();
        level.saved_chunks.extend([west, east]);
        assert!(level.chunks.take_live_light_updates().unwrap().is_empty());
        assert_eq!(level.chunks.block_light_level(16, 200, 8), 0);

        level
            .chunks
            .set_live_block_state(15, 200, 8, glowstone)
            .unwrap();
        level.chunks.flush_live_relights().unwrap();
        assert!(level.chunks.block_light_level(16, 200, 8) > 0);
        let updates = level.chunks.take_live_light_updates().unwrap();
        assert!(updates
            .iter()
            .any(|update| (update.chunk_x, update.chunk_z) == east));
        assert!(level.chunks.take_live_light_updates().unwrap().is_empty());
        level.chunks.saved_light_sections(east)
    };
    assert!(!expected_light.is_empty());

    for timestamp in [1, 2] {
        let request = world
            .save_request(timestamp, timestamp as u32, RegionCompression::Zlib)
            .unwrap();
        let east_write = request
            .chunk_writes
            .iter()
            .find(|write| {
                write.dimension == Java26LevelKey::from(dimension)
                    && (write.chunk_x, write.chunk_z) == east
            })
            .expect("the light-only neighbor requires a whole-column write");
        let parsed = Java26ChunkData::parse(
            &east_write.document,
            Java26ChunkContext {
                expected_x: east.0,
                expected_z: east.1,
                min_section_y: -4,
                section_count: 24,
            },
        )
        .unwrap();
        assert!(parsed.is_light_on());
        assert!(parsed
            .sections()
            .iter()
            .any(|section| section.block_light.is_some()));
    }
}

#[test]
fn single_path_chunk_write_preserves_legacy_fields_and_unmodeled_block_entities() {
    let mut world = ServerWorld::new(ServerWorldConfig::default()).unwrap();
    let dimension = Java26BuiltinDimension::Overworld;
    let furnace_state = vanilla_block_state_id_by_name_and_properties(
        "minecraft:furnace",
        &BTreeMap::from([
            ("facing".to_string(), "north".to_string()),
            ("lit".to_string(), "false".to_string()),
        ]),
    )
    .unwrap();
    let stone_state = world.cold.fixture.stone_state_id();
    let air_state = world.cold.fixture.air_state_id();
    let entry = |name: &str, value: NbtSummaryValue| NbtSummaryEntry {
        name: name.into(),
        value,
    };
    let unmodeled_be = vec![
        entry(
            "id",
            NbtSummaryValue::string("minecraft:custom_unmodeled_be"),
        ),
        entry("x", NbtSummaryValue::Int(2)),
        entry("y", NbtSummaryValue::Int(-64)),
        entry("z", NbtSummaryValue::Int(3)),
        entry("CustomPayload", NbtSummaryValue::Int(777)),
    ];
    {
        let level = world.level_mut(dimension);
        level.chunks.begin_ordinary_light_restore();
        level.chunks.try_load_column(0, 0).unwrap();
        level.chunks.finish_ordinary_light_restore().unwrap();
        level.saved_chunks.insert((0, 0));
        level
            .chunks
            .set_live_block_state(2, -64, 3, furnace_state)
            .unwrap();
        level.chunks.flush_live_relights().unwrap();
    }
    let initial = world.save_request(1, 1, RegionCompression::Zlib).unwrap();
    let mut raw = initial
        .chunk_writes
        .iter()
        .find(|w| (w.chunk_x, w.chunk_z) == (0, 0))
        .unwrap()
        .document
        .clone();
    bbb_server_persistence::replace_block_entities(&mut raw, vec![unmodeled_be.clone()]);
    raw.entries_mut().push(entry(
        "UpgradeData",
        NbtSummaryValue::Compound(vec![
            entry("Sides", NbtSummaryValue::Byte(0x15)),
            entry(
                "Indices",
                NbtSummaryValue::Compound(vec![entry("3", NbtSummaryValue::IntArray(vec![7, 42]))]),
            ),
        ]),
    ));
    let expected_data = Java26ChunkData::parse(
        raw.clone(),
        Java26ChunkContext {
            expected_x: 0,
            expected_z: 0,
            min_section_y: -4,
            section_count: 24,
        },
    )
    .unwrap();
    assert!(expected_data.upgrade_data().is_some());
    let loaded_chunk = bbb_server_persistence::Java26LoadedChunk {
        timestamp: 1,
        data: expected_data.clone(),
    };
    let mut saved_dim = bbb_server_persistence::Java26LoadedDimension::new(
        Java26BuiltinDimension::Overworld.into(),
    );
    saved_dim.chunks.insert((0, 0), loaded_chunk);
    let registries = world.registries.clone();
    let resolver = world.item_stack_resolver();
    {
        let level = world.level_mut(dimension);
        level.chunks = ChunkStore::new(
            crate::world_creation::default_overworld_level_source().unwrap(),
            0,
        );
        level
            .chunks
            .restore_saved_columns(Some(&saved_dim), &registries, &resolver, true)
            .unwrap();
        level.saved_chunks.insert((0, 0));
        assert_eq!(
            level
                .chunks
                .set_live_block_state(5, -64, 5, air_state)
                .unwrap(),
            Some(stone_state)
        );
        level.chunks.flush_live_relights().unwrap();
    }
    let resaved = world.save_request(2, 2, RegionCompression::Zlib).unwrap();
    let out = resaved
        .chunk_writes
        .iter()
        .find(|w| (w.chunk_x, w.chunk_z) == (0, 0))
        .expect("restored chunk should have a write");
    let reparsed = Java26ChunkData::parse(
        &out.document,
        Java26ChunkContext {
            expected_x: 0,
            expected_z: 0,
            min_section_y: -4,
            section_count: 24,
        },
    )
    .unwrap();
    assert_eq!(reparsed.upgrade_data(), expected_data.upgrade_data());
    assert_eq!(reparsed.block_entities(), &[unmodeled_be]);
}

#[test]
fn detached_unload_batch_unloads_clean_columns_and_skips_mutated_or_in_flight() {
    let overworld = Java26BuiltinDimension::Overworld;
    let dim_key: Java26LevelKey = overworld.into();
    let root = std::env::temp_dir().join(format!(
        "bbb-detached-unload-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let storage = bbb_server_persistence::Java26WorldStorage::open(
        bbb_server_types::save::WorldSavePaths::new(&root).unwrap(),
        bbb_server_types::save::WorldSaveLimits::default(),
    )
    .unwrap();
    let fixture = bbb_server_types::fixture::FlatFixture::new().unwrap();
    let source = crate::world_creation::default_overworld_level_source().unwrap();
    let c0 = source
        .generate_chunk(0, 0, fixture.biome_id())
        .into_column();
    let c1 = source
        .generate_chunk(1, 0, fixture.biome_id())
        .into_column();
    let created = crate::world_creation::created_save(
        &bbb_server_persistence::Java26WorldCreation {
            level_name: "detached-unload".into(),
            game_type: 0,
            difficulty: "normal".into(),
            spawn_position: [0, -60, 0],
            last_played: 1,
        },
        &fixture,
        &[(0, 0, &c0), (1, 0, &c1)],
    )
    .unwrap();
    storage
        .create_world(&created, RegionCompression::Zlib, 1)
        .unwrap();
    let candidate = storage.load_candidate().unwrap();
    let mut world = crate::tests::restore_stored(ServerWorldConfig::default(), &candidate);
    let empty_props = BTreeMap::new();
    let stone_state =
        vanilla_block_state_id_by_name_and_properties("minecraft:stone", &empty_props).unwrap();
    let dirt_state =
        vanilla_block_state_id_by_name_and_properties("minecraft:dirt", &empty_props).unwrap();
    {
        let level = world.level_mut(overworld);
        level
            .chunks
            .set_live_block_state(1, -60, 1, stone_state)
            .unwrap();
        level
            .chunks
            .set_live_block_state(17, -60, 1, stone_state)
            .unwrap();
        level.chunks.flush_live_relights().unwrap();
        level.chunk_lifecycle.column_unloads.insert((0, 0));
        level.chunk_lifecycle.column_unloads.insert((1, 0));
    }

    // (0, 0) has an in-flight read so only (1, 0) is frozen for batch 1.
    let in_flight = BTreeSet::from([(dim_key.clone(), (0, 0))]);
    let (request_1, batch_1) = world
        .runtime_unload_save_request_batch(2, RegionCompression::Zlib, 4, &in_flight)
        .unwrap()
        .expect("eligible unload column");
    assert_eq!(
        batch_1.columns.iter().map(|c| c.chunk).collect::<Vec<_>>(),
        vec![(1, 0)]
    );
    assert!(world
        .level(overworld)
        .chunk_lifecycle
        .column_unloads
        .contains(&(0, 0)));

    // Mutate (1, 0) while its unload write runs off-thread.
    {
        let level = world.level_mut(overworld);
        level
            .chunks
            .set_live_block_state(18, -60, 2, dirt_state)
            .unwrap();
        level.chunks.flush_live_relights().unwrap();
    }
    world.acknowledge_detached_unload(&request_1, &batch_1, &BTreeSet::new());
    assert!(world.level(overworld).chunks.is_loaded(1, 0));
    assert!(world
        .level(overworld)
        .chunks
        .save_dirty_epoch((1, 0))
        .is_some());
    assert!(world
        .level(overworld)
        .chunk_lifecycle
        .column_unloads
        .contains(&(1, 0)));

    // If a read for (0, 0) begins mid-flight, ack still refuses to unload (0, 0).
    let (request_2, batch_2) = world
        .runtime_unload_save_request_batch(3, RegionCompression::Zlib, 1, &BTreeSet::new())
        .unwrap()
        .expect("batch limited to 1");
    assert_eq!(batch_2.columns.len(), 1);
    assert_eq!(batch_2.columns[0].chunk, (0, 0));
    assert!(world
        .level(overworld)
        .chunk_lifecycle
        .column_unloads
        .contains(&(1, 0)));

    world.acknowledge_detached_unload(
        &request_2,
        &batch_2,
        &BTreeSet::from([(dim_key.clone(), (0, 0))]),
    );
    assert!(world.level(overworld).chunks.is_loaded(0, 0));
    assert!(world
        .level(overworld)
        .chunk_lifecycle
        .column_unloads
        .contains(&(0, 0)));

    // With no read in flight and no further edits, (0, 0) unloads cleanly.
    world.acknowledge_detached_unload(&request_2, &batch_2, &BTreeSet::new());
    assert!(!world.level(overworld).chunks.is_loaded(0, 0));
    assert!(!world
        .level(overworld)
        .chunk_lifecycle
        .column_unloads
        .contains(&(0, 0)));
    assert!(world.level(overworld).chunks.is_loaded(1, 0));
    let _ = storage.close();
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn amortized_autosave_snapshots_bounded_columns_per_tick_and_produces_full_request() {
    let overworld = Java26BuiltinDimension::Overworld;
    let mut world = ServerWorld::new(ServerWorldConfig::default()).unwrap();
    let diamond_state =
        vanilla_block_state_id_by_name_and_properties("minecraft:diamond_block", &BTreeMap::new())
            .unwrap();
    let dirty_chunks = [(0, 0), (1, 0), (2, 0), (3, 0), (4, 0)];
    {
        let level = world.level_mut(overworld);
        level.chunks.begin_ordinary_light_restore();
        for &(cx, cz) in &dirty_chunks {
            level.chunks.try_load_column(cx, cz).unwrap();
        }
        level.chunks.finish_ordinary_light_restore().unwrap();
        for &(cx, cz) in &dirty_chunks {
            level.saved_chunks.insert((cx, cz));
            assert_ne!(
                level
                    .chunks
                    .set_live_block_state(cx * 16 + 1, 200, cz * 16 + 1, diamond_state)
                    .unwrap(),
                Some(diamond_state)
            );
        }
    }

    world.begin_autosave_snapshot().unwrap();
    assert!(world.has_pending_autosave_snapshot());

    // Step 1: budget 2 snapshots 2 columns, leaving 3 pending.
    assert!(world
        .step_autosave_snapshot(100, 10, RegionCompression::Zlib, 2, true)
        .unwrap()
        .is_none());
    assert!(world.has_pending_autosave_snapshot());

    // Step 2: budget 2 snapshots 2 more columns, leaving 1 pending.
    assert!(world
        .step_autosave_snapshot(101, 11, RegionCompression::Zlib, 2, true)
        .unwrap()
        .is_none());
    assert!(world.has_pending_autosave_snapshot());

    // Step 3: finalize = false snaps the last column without retiring staging yet.
    assert!(world
        .step_autosave_snapshot(102, 12, RegionCompression::Zlib, 2, false)
        .unwrap()
        .is_none());
    assert!(world.has_pending_autosave_snapshot());

    // Step 4: finalize = true returns the complete request covering all 5 chunks.
    let request = world
        .step_autosave_snapshot(103, 13, RegionCompression::Zlib, 2, true)
        .unwrap()
        .expect("final autosave step produces complete request");
    assert!(!world.has_pending_autosave_snapshot());
    let written: BTreeSet<_> = request
        .chunk_writes
        .iter()
        .map(|w| (w.chunk_x, w.chunk_z))
        .collect();
    assert_eq!(written, BTreeSet::from(dirty_chunks));

    world.acknowledge_detached_save(&request);
    for &(cx, cz) in &dirty_chunks {
        assert!(world
            .level(overworld)
            .chunks
            .save_dirty_epoch((cx, cz))
            .is_none());
    }
}

#[test]
fn detached_entity_unload_uses_dirty_epoch_to_unload_unchanged_and_keep_mutated_chunks() {
    use bbb_protocol::entity_types::VANILLA_ENTITY_TYPE_MARKER_ID;
    use bbb_protocol::packets::Vec3d;

    let overworld = Java26BuiltinDimension::Overworld;
    let root = std::env::temp_dir().join(format!(
        "bbb-detached-entity-epoch-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let storage = bbb_server_persistence::Java26WorldStorage::open(
        bbb_server_types::save::WorldSavePaths::new(&root).unwrap(),
        bbb_server_types::save::WorldSaveLimits::default(),
    )
    .unwrap();
    let fixture = bbb_server_types::fixture::FlatFixture::new().unwrap();
    let source = crate::world_creation::default_overworld_level_source().unwrap();
    let c0 = source
        .generate_chunk(0, 0, fixture.biome_id())
        .into_column();
    let c1 = source
        .generate_chunk(1, 0, fixture.biome_id())
        .into_column();
    let created = crate::world_creation::created_save(
        &bbb_server_persistence::Java26WorldCreation {
            level_name: "detached-entity-epoch".into(),
            game_type: 0,
            difficulty: "normal".into(),
            spawn_position: [0, -60, 0],
            last_played: 1,
        },
        &fixture,
        &[(0, 0, &c0), (1, 0, &c1)],
    )
    .unwrap();
    storage
        .create_world(&created, RegionCompression::Zlib, 1)
        .unwrap();
    let candidate = storage.load_candidate().unwrap();
    let mut world = crate::tests::restore_stored(ServerWorldConfig::default(), &candidate);

    let (e0, e1, epoch_0, epoch_1) = {
        let level = world.level_mut(overworld);
        let e0 = level.entities.spawn(
            VANILLA_ENTITY_TYPE_MARKER_ID,
            Vec3d {
                x: 4.5,
                y: -60.0,
                z: 4.5,
            },
            crate::entity::EntityData::Marker(crate::entity::marker::MarkerData::default()),
        );
        let e1 = level.entities.spawn(
            VANILLA_ENTITY_TYPE_MARKER_ID,
            Vec3d {
                x: 20.5,
                y: -60.0,
                z: 4.5,
            },
            crate::entity::EntityData::Marker(crate::entity::marker::MarkerData::default()),
        );
        level
            .chunk_lifecycle
            .entity_loads
            .insert((0, 0), EntityChunkLoadStatus::Loaded);
        level
            .chunk_lifecycle
            .entity_loads
            .insert((1, 0), EntityChunkLoadStatus::Loaded);
        level.chunk_lifecycle.entity_unloads.insert((0, 0));
        level.chunk_lifecycle.entity_unloads.insert((1, 0));
        (
            e0,
            e1,
            level.entities.chunk_dirty_epoch((0, 0)),
            level.entities.chunk_dirty_epoch((1, 0)),
        )
    };
    assert!(epoch_0 > 0);
    assert!(epoch_1 > 0);

    let (request, batch) = world
        .runtime_unload_save_request_batch(2, RegionCompression::Zlib, 4, &BTreeSet::new())
        .unwrap()
        .expect("both entity chunks are eligible for unload");
    assert_eq!(batch.entities.len(), 2);

    // Mutate only the entity in (1, 0) while the detached save is in flight.
    {
        let level = world.level_mut(overworld);
        let entity = level.entities.get_mut(e1).expect("e1 is still loaded");
        entity.set_custom_name(Some(bbb_protocol::RichTextComponent::plain("mutated")));
        assert_eq!(level.entities.chunk_dirty_epoch((0, 0)), epoch_0);
        assert!(level.entities.chunk_dirty_epoch((1, 0)) > epoch_1);
    }

    world.acknowledge_detached_unload(&request, &batch, &BTreeSet::new());
    {
        let level = world.level(overworld);
        assert!(level.entities.get(e0).is_none());
        assert!(!level.entities.is_chunk_occupied((0, 0)));
        assert!(!level.chunk_lifecycle.entity_unloads.contains(&(0, 0)));
        assert!(level.chunk_lifecycle.stored_entities.contains(&(0, 0)));

        assert!(level.entities.get(e1).is_some());
        assert!(level.entities.is_chunk_occupied((1, 0)));
        assert!(level.chunk_lifecycle.entity_unloads.contains(&(1, 0)));
    }

    // Without further mutation, the follow-up unload retires (1, 0) cleanly.
    let (request_2, batch_2) = world
        .runtime_unload_save_request_batch(3, RegionCompression::Zlib, 4, &BTreeSet::new())
        .unwrap()
        .expect("mutated chunk retries unload");
    world.acknowledge_detached_unload(&request_2, &batch_2, &BTreeSet::new());
    assert!(world.level(overworld).entities.get(e1).is_none());
    assert!(!world
        .level(overworld)
        .chunk_lifecycle
        .entity_unloads
        .contains(&(1, 0)));

    let _ = storage.close();
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn deferred_chunk_save_preserves_registered_custom_mod_block() {
    let mut builder = crate::plugin::ServerPluginRegistryBuilder::new();
    builder.register_block(bbb_protocol::content_registry::ModBlockRegistration {
        resource_id: "modded:crystal_block".to_string(),
        state_count: 1,
        light_emission: 12,
        destroy_speed: 1.5,
        full_cube_collision: true,
        dynamic_light_rgb: None,
    });
    let plugins = Arc::new(builder.freeze().unwrap());
    let content_registry = Arc::clone(plugins.content_registry());
    let custom_state = content_registry
        .block_by_resource_id("modded:crystal_block")
        .unwrap()
        .first_state_id;

    let mut world = ServerWorld::new(ServerWorldConfig {
        plugins,
        ..ServerWorldConfig::default()
    })
    .unwrap();
    let overworld = Java26BuiltinDimension::Overworld;
    {
        let level = world.level_mut(overworld);
        level.chunks.try_load_column(0, 0).unwrap();
        level.saved_chunks.insert((0, 0));
        level
            .chunks
            .set_live_block_state(2, 200, 3, custom_state)
            .unwrap();
    }

    let (_, deferred, _) = world
        .save_request_deferred(1, 1, RegionCompression::Zlib)
        .unwrap();
    assert_eq!(
        world.level(overworld).chunks.block_light_level(2, 200, 3),
        12
    );
    assert_eq!(
        world.level(overworld).chunks.block_light_level(3, 200, 3),
        11
    );
    assert_eq!(world.level(overworld).chunks.sky_light_level(2, 200, 3), 0);
    let chunks = materialize_deferred_chunks(deferred).unwrap();
    let write = chunks
        .iter()
        .find(|w| (w.chunk_x, w.chunk_z) == (0, 0))
        .expect("custom block chunk writes cleanly");
    let ctx = Java26ChunkContext {
        expected_x: 0,
        expected_z: 0,
        min_section_y: -4,
        section_count: 24,
    };
    let parsed =
        Java26ChunkData::parse_with_content_registry(&write.document, ctx, &content_registry)
            .unwrap();
    let section_y = (200_i32 >> 4) as i8;
    let section = parsed
        .sections()
        .iter()
        .find(|s| s.y == section_y)
        .expect("section containing custom block exists");
    let block_states = section.block_states.as_ref().expect("section block states");
    let entry_index = (((200_i32 & 15) as usize) << 8) | (3_usize << 4) | 2_usize;
    let palette_index = block_states
        .palette_index(entry_index)
        .expect("custom block palette index");
    assert_eq!(
        block_states.palette[palette_index].name,
        "modded:crystal_block"
    );
}

#[test]
fn restoring_dummy_block_entities_promotes_live_objects_and_drops_stale_markers() {
    use bbb_protocol::packets::BlockPos;
    use bbb_protocol::{NbtSummaryEntry, NbtSummaryValue};
    use bbb_server_types::save::NamedCompound;

    let overworld = Java26BuiltinDimension::Overworld;
    let chest_pos = BlockPos { x: 2, y: 65, z: 3 };
    let furnace_pos = BlockPos { x: 4, y: 65, z: 3 };
    let stone_pos = BlockPos { x: 6, y: 65, z: 3 };
    let chest_state = vanilla_block_state_id_by_name_and_properties(
        "minecraft:chest",
        &[
            ("facing".to_string(), "north".to_string()),
            ("type".to_string(), "single".to_string()),
            ("waterlogged".to_string(), "false".to_string()),
        ]
        .into_iter()
        .collect(),
    )
    .unwrap();
    let furnace_state = vanilla_block_state_id_by_name_and_properties(
        "minecraft:furnace",
        &[
            ("facing".to_string(), "north".to_string()),
            ("lit".to_string(), "false".to_string()),
        ]
        .into_iter()
        .collect(),
    )
    .unwrap();
    let stone_state = vanilla_block_state_id_by_name_and_properties(
        "minecraft:stone",
        &std::collections::BTreeMap::new(),
    )
    .unwrap();

    let mut world = ServerWorld::new(ServerWorldConfig::default()).unwrap();
    {
        let level = world.level_mut(overworld);
        level.chunks.try_load_column(0, 0).unwrap();
        level.saved_chunks.insert((0, 0));
    }
    assert!(world.set_block(
        overworld,
        chest_pos,
        chest_state,
        crate::fluid::SET_BLOCK_UPDATE_ALL
    ));
    assert!(world.set_block(
        overworld,
        furnace_pos,
        furnace_state,
        crate::fluid::SET_BLOCK_UPDATE_ALL
    ));
    assert!(world.set_block(
        overworld,
        stone_pos,
        stone_state,
        crate::fluid::SET_BLOCK_UPDATE_ALL
    ));

    let request = world
        .save_request(1_786_000_000_100, 10, RegionCompression::Zlib)
        .unwrap();
    let write = request
        .chunk_writes
        .iter()
        .find(|write| write.chunk_x == 0 && write.chunk_z == 0)
        .expect("saved chunk (0, 0)");

    let dummy = |p: BlockPos| {
        NbtSummaryValue::Compound(vec![
            NbtSummaryEntry {
                name: "x".into(),
                value: NbtSummaryValue::Int(p.x),
            },
            NbtSummaryEntry {
                name: "y".into(),
                value: NbtSummaryValue::Int(p.y),
            },
            NbtSummaryEntry {
                name: "z".into(),
                value: NbtSummaryValue::Int(p.z),
            },
            NbtSummaryEntry {
                name: "id".into(),
                value: NbtSummaryValue::string("DUMMY"),
            },
        ])
    };
    let mut entries = write.document.entries().to_vec();
    entries.retain(|entry| entry.name != "block_entities");
    entries.push(NbtSummaryEntry {
        name: "block_entities".into(),
        value: NbtSummaryValue::List(vec![dummy(chest_pos), dummy(furnace_pos), dummy(stone_pos)]),
    });
    let doc = NamedCompound::new("", entries);
    let ctx = Java26ChunkContext {
        expected_x: 0,
        expected_z: 0,
        min_section_y: -4,
        section_count: 24,
    };
    let parsed = Java26ChunkData::parse(doc, ctx).unwrap();
    let candidate = crate::tests::restore_candidate(world.game_time(), Some(parsed), Vec::new());

    let mut restored = ServerWorld::restore(ServerWorldConfig::default(), &candidate).unwrap();
    assert!(
        restored
            .get_block_entity(overworld, chest_pos)
            .and_then(crate::block_entity::BlockEntity::chest)
            .is_some(),
        "DUMMY chest marker promoted to live ChestBlockEntity"
    );
    assert!(
        restored
            .get_block_entity(overworld, furnace_pos)
            .and_then(crate::block_entity::BlockEntity::furnace)
            .is_some(),
        "DUMMY furnace marker promoted to live FurnaceBlockEntity"
    );
    assert!(
        restored.get_block_entity(overworld, stone_pos).is_none(),
        "stale DUMMY marker over stone creates no block entity"
    );
    assert!(
        restored
            .level(overworld)
            .chunks
            .packed_block_entities((0, 0))
            .is_none_or(std::collections::BTreeMap::is_empty),
        "neither promoted nor stale DUMMY records remain in packed_block_entities"
    );

    restored.level_mut(overworld).saved_chunks.insert((0, 0));
    let resaved = restored
        .save_request(1_786_000_000_200, 20, RegionCompression::Zlib)
        .unwrap();
    let resaved_write = resaved
        .chunk_writes
        .iter()
        .find(|write| write.chunk_x == 0 && write.chunk_z == 0)
        .expect("re-saved chunk (0, 0)");
    let reparsed = Java26ChunkData::parse(&resaved_write.document, ctx).unwrap();
    let saved_ids = reparsed
        .block_entities()
        .iter()
        .filter_map(|record| {
            record
                .iter()
                .find_map(|entry| match (&entry.name, &entry.value) {
                    (name, NbtSummaryValue::String(id)) if name == "id" => id.try_to_string().ok(),
                    _ => None,
                })
        })
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        saved_ids,
        std::collections::BTreeSet::from([
            "minecraft:chest".to_string(),
            "minecraft:furnace".to_string(),
        ]),
        "re-saved chunk emits real block entity ids and no DUMMY entries"
    );
}

#[test]
fn amortized_autosave_budgets_and_skips_unchanged_entity_chunks() {
    use bbb_protocol::entity_types::VANILLA_ENTITY_TYPE_MARKER_ID;
    use bbb_protocol::packets::Vec3d;

    let overworld = Java26BuiltinDimension::Overworld;
    let mut world = ServerWorld::new(ServerWorldConfig::default()).unwrap();
    let entity_chunks = [(0, 0), (1, 0), (2, 0), (3, 0)];
    let mut ids = Vec::new();
    {
        let level = world.level_mut(overworld);
        for &(cx, cz) in &entity_chunks {
            let id = level.entities.spawn(
                VANILLA_ENTITY_TYPE_MARKER_ID,
                Vec3d {
                    x: f64::from(cx * 16) + 4.5,
                    y: 64.0,
                    z: f64::from(cz * 16) + 4.5,
                },
                crate::entity::EntityData::Marker(crate::entity::marker::MarkerData::default()),
            );
            ids.push(id);
        }
    }

    world.begin_autosave_snapshot().unwrap();
    // Budget 2 snapshots the first 2 entity chunks without finalizing yet.
    assert!(world
        .step_autosave_snapshot_deferred(100, 10, RegionCompression::Zlib, 2, true)
        .unwrap()
        .is_none());
    let (mut request, deferred_chunks, deferred_entities) = world
        .step_autosave_snapshot_deferred(101, 11, RegionCompression::Zlib, 2, true)
        .unwrap()
        .expect("second step completes all 4 entity chunks");
    assert!(request.entity_writes.is_empty());
    assert_eq!(deferred_entities.len(), 4);
    request.chunk_writes = materialize_deferred_chunks(deferred_chunks).unwrap();
    request.entity_writes = materialize_deferred_entity_chunks(deferred_entities).unwrap();
    let written: BTreeSet<_> = request
        .entity_writes
        .iter()
        .map(|w| (w.chunk_x, w.chunk_z))
        .collect();
    assert_eq!(written, BTreeSet::from(entity_chunks));
    world.acknowledge_detached_save(&request);

    // Mutate only chunk (1, 0); the next autosave skips the 3 unchanged chunks.
    world
        .level_mut(overworld)
        .entities
        .get_mut(ids[1])
        .unwrap()
        .set_custom_name(Some(bbb_protocol::RichTextComponent::plain("mutated")));
    world.begin_autosave_snapshot().unwrap();
    let (mut next_req, _, next_deferred_entities) = world
        .step_autosave_snapshot_deferred(102, 12, RegionCompression::Zlib, 2, true)
        .unwrap()
        .expect("only 1 dirty entity chunk fits in a single step");
    next_req.entity_writes = materialize_deferred_entity_chunks(next_deferred_entities).unwrap();
    let next_written: BTreeSet<_> = next_req
        .entity_writes
        .iter()
        .map(|w| (w.chunk_x, w.chunk_z))
        .collect();
    assert_eq!(next_written, BTreeSet::from([(1, 0)]));
}

#[test]
fn amortized_autosave_reconciles_cross_chunk_move_and_rider_dismount_before_finalizing() {
    use crate::entity::ExternalPlayerCanRide;
    use crate::mailbox::{world_command_mailbox, WorldMailboxLimits};
    use crate::world::ConnectionId;
    use bbb_protocol::entity_types::{
        VANILLA_ENTITY_TYPE_MARKER_ID, VANILLA_ENTITY_TYPE_OAK_BOAT_ID,
    };
    use bbb_protocol::packets::movement::PlayerPositionState;
    use bbb_protocol::packets::Vec3d;
    use bbb_server_persistence::Java26EntityChunkData;

    let overworld = Java26BuiltinDimension::Overworld;
    let mut world = ServerWorld::new(ServerWorldConfig::default()).unwrap();
    let (sender, receiver) = world_command_mailbox(WorldMailboxLimits::default()).unwrap();
    crate::tests::join_loaded(&sender, &receiver, &mut world, 1, "alice", 1);
    let alice_entity_id = world.levels[ConnectionId(1)].entity_id();

    // Flush initial spawn chunk dirtiness so the autosave cycle under test has
    // only our 4 entity chunks queued.
    world.begin_autosave_snapshot().unwrap();
    let initial = world
        .step_autosave_snapshot(100, 10, RegionCompression::Zlib, usize::MAX, true)
        .unwrap()
        .expect("initial autosave finishes");
    world.acknowledge_detached_save(&initial);

    let (marker_a, marker_a_uuid, marker_b, marker_b_uuid, boat_uuid, marker_c_uuid) = {
        let level = world.level_mut(overworld);
        let marker_a = level.entities.spawn(
            VANILLA_ENTITY_TYPE_MARKER_ID,
            Vec3d {
                x: 4.5,
                y: 64.0,
                z: 4.5,
            },
            crate::entity::EntityData::Marker(crate::entity::marker::MarkerData::default()),
        );
        let marker_b = level.entities.spawn(
            VANILLA_ENTITY_TYPE_MARKER_ID,
            Vec3d {
                x: 20.5,
                y: 64.0,
                z: 4.5,
            },
            crate::entity::EntityData::Marker(crate::entity::marker::MarkerData::default()),
        );
        let boat = crate::entity::spawn_boat(
            &mut level.entities,
            VANILLA_ENTITY_TYPE_OAK_BOAT_ID,
            Vec3d {
                x: 36.5,
                y: 64.0,
                z: 4.5,
            },
            0.0,
        )
        .unwrap();
        assert!(level.entities.attach_test_player(
            alice_entity_id,
            boat,
            ExternalPlayerCanRide::Allowed,
        ));
        let marker_c = level.entities.spawn(
            VANILLA_ENTITY_TYPE_MARKER_ID,
            Vec3d {
                x: 52.5,
                y: 64.0,
                z: 4.5,
            },
            crate::entity::EntityData::Marker(crate::entity::marker::MarkerData::default()),
        );
        (
            marker_a,
            level.entities.get(marker_a).unwrap().uuid(),
            marker_b,
            level.entities.get(marker_b).unwrap().uuid(),
            level.entities.get(boat).unwrap().uuid(),
            level.entities.get(marker_c).unwrap().uuid(),
        )
    };

    // Stage chunks (0, 0), (1, 0), and (2, 0) while leaving (3, 0) pending.
    world.begin_autosave_snapshot().unwrap();
    assert!(world
        .step_autosave_snapshot_deferred(101, 11, RegionCompression::Zlib, 3, true)
        .unwrap()
        .is_none());

    // Between entity staging and final player capture:
    // 1. Move marker_a from staged (0, 0) to unqueued (4, 0).
    // 2. Move marker_b from staged never-saved (1, 0) into staged (0, 0).
    // 3. Dismount alice from boat in staged (2, 0) (which was staged empty while mounted).
    {
        let level = world.level_mut(overworld);
        assert!(level.entities.teleport_stored_entity(
            marker_a,
            PlayerPositionState {
                position: Vec3d {
                    x: 68.5,
                    y: 64.0,
                    z: 4.5,
                },
                delta_movement: Vec3d::default(),
                y_rot: 0.0,
                x_rot: 0.0,
            },
            0,
        ));
        assert!(level.entities.teleport_stored_entity(
            marker_b,
            PlayerPositionState {
                position: Vec3d {
                    x: 6.5,
                    y: 64.0,
                    z: 4.5,
                },
                delta_movement: Vec3d::default(),
                y_rot: 0.0,
                x_rot: 0.0,
            },
            0,
        ));
        assert!(level
            .entities
            .detach_external_player(alice_entity_id)
            .is_some());
    }

    let (mut request, _, deferred_entities) = world
        .step_autosave_snapshot_deferred(102, 12, RegionCompression::Zlib, 3, true)
        .unwrap()
        .expect("second step reconciles and finalizes autosave");
    request.entity_writes = materialize_deferred_entity_chunks(deferred_entities).unwrap();

    let uuids_by_chunk: BTreeMap<(i32, i32), Vec<uuid::Uuid>> = request
        .entity_writes
        .iter()
        .map(|write| {
            let parsed =
                Java26EntityChunkData::parse(write.document.clone(), write.chunk_x, write.chunk_z)
                    .unwrap();
            let mut uuids: Vec<_> = parsed.entities().map(|entity| entity.uuid()).collect();
            uuids.sort();
            ((write.chunk_x, write.chunk_z), uuids)
        })
        .collect();

    assert_eq!(
        uuids_by_chunk,
        BTreeMap::from([
            ((0, 0), vec![marker_b_uuid]),
            ((2, 0), vec![boat_uuid]),
            ((3, 0), vec![marker_c_uuid]),
            ((4, 0), vec![marker_a_uuid]),
        ]),
        "finalized entity chunks must match live state with no loss or duplication"
    );
    let alice_patch = request
        .player_patches
        .iter()
        .find(|patch| patch.uuid == world.levels[ConnectionId(1)].profile.uuid)
        .expect("alice patch present");
    assert!(
        alice_patch.root_vehicle.is_none(),
        "dismounted player patch must not also retain RootVehicle"
    );
}

#[test]
fn failed_first_time_entity_save_still_rewrites_chunk_after_emptying() {
    use bbb_protocol::entity_types::VANILLA_ENTITY_TYPE_MARKER_ID;
    use bbb_protocol::packets::Vec3d;
    use bbb_server_persistence::Java26EntityChunkData;

    let overworld = Java26BuiltinDimension::Overworld;
    let mut world = ServerWorld::new(ServerWorldConfig::default()).unwrap();
    let marker = world.level_mut(overworld).entities.spawn(
        VANILLA_ENTITY_TYPE_MARKER_ID,
        Vec3d {
            x: 4.5,
            y: 64.0,
            z: 4.5,
        },
        crate::entity::EntityData::Marker(crate::entity::marker::MarkerData::default()),
    );

    world.begin_autosave_snapshot().unwrap();
    let (request, _, deferred_entities) = world
        .step_autosave_snapshot_deferred(100, 10, RegionCompression::Zlib, 8, true)
        .unwrap()
        .expect("first-time entity chunk is staged");
    assert_eq!(deferred_entities.len(), 1);
    // Simulate SaveIo submitting the write and failing after writing
    // `entities/r.0.0.mca` (so `acknowledge_detached_save` is never called).
    world.mark_entity_save_attempted(&request, &deferred_entities);

    // Empty the chunk after the failed write.
    world
        .level_mut(overworld)
        .entities
        .remove(marker, crate::entity::RemovalReason::Discarded);
    assert!(!world.level(overworld).entities.is_chunk_occupied((0, 0)));

    // Both a subsequent autosave and a final shutdown save must still emit an
    // empty entity record for (0, 0) so the stale on-disk entity cannot survive.
    world.begin_autosave_snapshot().unwrap();
    let autosave = world
        .step_autosave_snapshot(101, 11, RegionCompression::Zlib, 8, true)
        .unwrap()
        .expect("follow-up autosave cleans up emptied chunk");
    let autosave_write = autosave
        .entity_writes
        .iter()
        .find(|w| (w.chunk_x, w.chunk_z) == (0, 0))
        .expect("autosave rewrites emptied first-time chunk");
    let parsed_autosave =
        Java26EntityChunkData::parse(autosave_write.document.clone(), 0, 0).unwrap();
    assert_eq!(parsed_autosave.entities().count(), 0);

    let shutdown = world
        .save_request(102, 12, RegionCompression::Zlib)
        .unwrap();
    let shutdown_write = shutdown
        .entity_writes
        .iter()
        .find(|w| (w.chunk_x, w.chunk_z) == (0, 0))
        .expect("shutdown save rewrites emptied first-time chunk");
    let parsed_shutdown =
        Java26EntityChunkData::parse(shutdown_write.document.clone(), 0, 0).unwrap();
    assert_eq!(parsed_shutdown.entities().count(), 0);
}
