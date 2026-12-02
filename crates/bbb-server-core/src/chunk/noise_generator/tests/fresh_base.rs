use super::*;

#[test]
fn saved_end_stem_compiles_density_and_biomes_through_fresh_base() {
    let startup = vanilla_startup();
    let program = compile_noise_final_density(
        &end_noise_stem(),
        Arc::clone(&startup),
        0,
        "dimensions.minecraft:the_end.generator",
    )
    .unwrap();
    assert_eq!(program.dimension_type_id(), "minecraft:the_end");
    assert_eq!(program.settings_id(), "minecraft:end");
    assert_eq!((program.min_y(), program.height()), (0, 128));
    assert_eq!((program.cell_width(), program.cell_height()), (8, 4));
    for (x, y, z) in [(0, 0, 0), (16, 32, -16), (-73, 64, 91)] {
        assert!(program.compute_single_point(x, y, z).is_finite());
        assert!(program.compute_interpolated_point(x, y, z).is_finite());
    }

    let generated = program.generate_fresh_base_chunk(0, 0).unwrap();
    let end_biome = startup
        .registries
        .registry("minecraft:worldgen/biome")
        .unwrap()
        .elements
        .iter()
        .position(|element| element.id == "minecraft:the_end")
        .unwrap() as i32;
    for quart_y in 0..64 {
        assert_eq!(
            generated.column().get_noise_biome(0, quart_y, 0),
            Some(end_biome)
        );
    }
}

#[test]
fn mod_default_block_updates_ocean_floor_heightmaps_and_compiles_carver_replaceables() {
    let mut builder = bbb_protocol::content_registry::ContentRegistryBuilder::new();
    builder.register_block(bbb_protocol::content_registry::ModBlockRegistration {
        resource_id: "testmod:solid_rock".into(),
        state_count: 1,
        light_emission: 0,
        destroy_speed: 1.5,
        full_cube_collision: true,
        dynamic_light_rgb: None,
    });
    let content_registry = Arc::new(builder.freeze_for_session().unwrap());
    let mod_state = content_registry
        .block_by_resource_id("testmod:solid_rock")
        .unwrap()
        .first_state_id;

    let mut startup = fresh_vanilla_startup();
    startup.content_registry = Arc::clone(&content_registry);

    let settings_json = br#"{
        "sea_level": 0,
        "disable_mob_generation": true,
        "aquifers_enabled": false,
        "ore_veins_enabled": false,
        "legacy_random_source": false,
        "default_block": {"Name": "testmod:solid_rock"},
        "default_fluid": {"Name": "minecraft:air"},
        "noise": {"min_y": 0, "height": 64, "size_horizontal": 1, "size_vertical": 2},
        "noise_router": {
            "barrier": 0.0,
            "fluid_level_floodedness": 0.0,
            "fluid_level_spread": 0.0,
            "lava": 0.0,
            "temperature": 0.0,
            "vegetation": 0.0,
            "continents": 0.0,
            "erosion": 0.0,
            "depth": 0.0,
            "ridges": 0.0,
            "preliminary_surface_level": 0.0,
            "final_density": 1.0,
            "vein_toggle": 0.0,
            "vein_ridged": 0.0,
            "vein_gap": 0.0
        },
        "spawn_target": [],
        "surface_rule": {"type": "minecraft:sequence", "sequence": []}
    }"#;
    let parsed_settings = bbb_registry_codec::parse_registry_json(settings_json).unwrap();
    let decoded_settings =
        bbb_server_datapack::worldgen::noise::NoiseGeneratorSettings::decode_with_content_registry(
            &parsed_settings,
            &content_registry,
        )
        .unwrap();
    let mut settings_element = startup
        .registries
        .registry("minecraft:worldgen/noise_settings")
        .unwrap()
        .elements[0]
        .clone();
    settings_element.id = "test:mod_terrain".to_owned();
    settings_element.source = None;
    settings_element.source_json = settings_json.as_slice().into();
    startup
        .registries
        .worldgen
        .noise_settings
        .insert("test:mod_terrain".to_owned(), Arc::new(decoded_settings));
    startup
        .registries
        .registries
        .iter_mut()
        .find(|registry| registry.registry_id == "minecraft:worldgen/noise_settings")
        .unwrap()
        .elements
        .push(settings_element);

    let carver_json = br#"{
        "type": "minecraft:cave",
        "config": {
            "probability": 0.15,
            "y": {"type": "minecraft:uniform", "min_inclusive": {"above_bottom": 8}, "max_inclusive": {"below_top": 8}},
            "yScale": 0.5,
            "lava_level": {"above_bottom": 8},
            "replaceable": ["minecraft:stone", "testmod:solid_rock"],
            "horizontal_radius_multiplier": 1.0,
            "vertical_radius_multiplier": 1.0,
            "floor_level": -0.7
        }
    }"#;
    let parsed_carver = bbb_registry_codec::parse_registry_json(carver_json).unwrap();
    let decoded_carver =
        bbb_server_datapack::worldgen::ConfiguredCarver::decode_with_content_registry(
            &parsed_carver,
            &content_registry,
        )
        .unwrap();
    startup
        .registries
        .worldgen
        .configured_carvers
        .insert("minecraft:cave".to_owned(), Arc::new(decoded_carver));

    let mut stem = overworld_noise_stem();
    stem.raw_generator = compound(vec![
        ("type", NbtSummaryValue::string("minecraft:noise")),
        ("settings", NbtSummaryValue::string("test:mod_terrain")),
        (
            "biome_source",
            compound(vec![
                ("type", NbtSummaryValue::string("minecraft:fixed")),
                ("biome", NbtSummaryValue::string("minecraft:plains")),
            ]),
        ),
    ]);
    let program = compile_noise_level_source(
        &stem,
        Arc::new(startup),
        0,
        "dimensions.minecraft:overworld.generator",
    )
    .unwrap();

    let generated = program.generate_fresh_base_chunk(0, 0).unwrap();
    assert_eq!(generated.column().get_block_state(0, 0, 0), Some(mod_state));
    assert_eq!(generated.ocean_floor_wg[0], 64);
    assert_eq!(generated.world_surface_wg[0], 64);
    assert_eq!(
        program.fresh_base_height(
            0,
            0,
            bbb_protocol::heightmap_types::VANILLA_HEIGHTMAP_OCEAN_FLOOR_WG_ID,
        ),
        Some(64)
    );
    for kind in [
        bbb_protocol::heightmap_types::VANILLA_HEIGHTMAP_WORLD_SURFACE_ID,
        bbb_protocol::heightmap_types::VANILLA_HEIGHTMAP_OCEAN_FLOOR_ID,
        bbb_protocol::heightmap_types::VANILLA_HEIGHTMAP_MOTION_BLOCKING_ID,
        bbb_protocol::heightmap_types::VANILLA_HEIGHTMAP_MOTION_BLOCKING_NO_LEAVES_ID,
    ] {
        assert_eq!(program.fresh_base_height(0, 0, kind), Some(64));
    }
    let (primed_ocean_floor_wg, primed_world_surface_wg) =
        super::super::prime_worldgen_heightmaps(generated.column(), &content_registry);
    assert_eq!(primed_ocean_floor_wg[0], 64);
    assert_eq!(primed_world_surface_wg[0], 64);

    let program = Arc::new(program);
    let store =
        super::super::features::tests::with_feature_region(&program, [0, 0], |region, _| {
            use bbb_server_worldgen::WorldGenLevel;
            // Untouched custom-block columns must already report `64` across every
            // heightmap kind before any write runs during FEATURES.
            assert_eq!(region.get_ocean_floor_wg_height(0, 0), 64);
            assert_eq!(region.get_world_surface_wg_height(0, 0), 64);
            assert_eq!(region.get_ocean_floor_height(0, 0), 64);
            assert_eq!(region.get_world_surface_height(0, 0), 64);
            assert_eq!(region.get_motion_blocking_height(0, 0), 64);
            assert_eq!(region.get_motion_blocking_no_leaves_height(0, 0), 64);
            assert!(region.set_block(BlockPos { x: 0, y: 70, z: 0 }, mod_state, 2));
            assert_eq!(region.get_ocean_floor_height(0, 0), 71);
            assert_eq!(region.get_world_surface_height(0, 0), 71);
            assert_eq!(region.get_motion_blocking_height(0, 0), 71);
            assert_eq!(region.get_motion_blocking_no_leaves_height(0, 0), 71);
            Ok(())
        });
    // Cached chunk heightmaps (used for clientbound packets) stay consistent
    // for both untouched and written custom-block columns.
    let cached = store
        .chunk((0, 0))
        .unwrap()
        .heightmaps_with_registry(store.content_registry());
    for kind in [
        bbb_protocol::heightmap_types::VANILLA_HEIGHTMAP_WORLD_SURFACE_ID,
        bbb_protocol::heightmap_types::VANILLA_HEIGHTMAP_OCEAN_FLOOR_ID,
        bbb_protocol::heightmap_types::VANILLA_HEIGHTMAP_MOTION_BLOCKING_ID,
        bbb_protocol::heightmap_types::VANILLA_HEIGHTMAP_MOTION_BLOCKING_NO_LEAVES_ID,
    ] {
        assert_eq!(cached.first_available(kind, 1, 0), Some(64));
        assert_eq!(cached.first_available(kind, 0, 0), Some(71));
    }
}

#[test]
fn non_divisible_noise_height_uses_floor_division_and_leaves_top_remainder_untouched() {
    let mut startup = fresh_vanilla_startup();
    let generation = &mut *startup.registries;
    let element = generation
        .registry("minecraft:worldgen/noise_settings")
        .unwrap()
        .elements
        .iter()
        .find(|element| element.id == "minecraft:floating_islands")
        .unwrap()
        .clone();
    let mut settings: serde_json::Value = serde_json::from_slice(&element.source_json).unwrap();
    settings["noise"] = serde_json::json!({
        "min_y": 0,
        "height": 256,
        "size_horizontal": 1,
        "size_vertical": 3
    });
    settings["aquifers_enabled"] = serde_json::json!(false);
    settings["ore_veins_enabled"] = serde_json::json!(false);
    settings["noise_router"]["final_density"] = serde_json::json!(1.0);
    let mut custom = element.clone();
    custom.id = "example:cell_height_12".to_string();
    custom.source_json = serde_json::to_vec(&settings).unwrap().into();
    publish_worldgen_element(generation, "minecraft:worldgen/noise_settings", custom);

    // Non-multiple `min_y = 16, height = 32, size_vertical = 3` (`cell_height = 12`):
    // Vanilla samples Y=12..35 and writes those 24 samples at column indices 0..24
    // (`NoiseBasedChunkGenerator.java:239-252`).
    let mut offset_settings = settings;
    offset_settings["noise"] = serde_json::json!({
        "min_y": 16,
        "height": 32,
        "size_horizontal": 1,
        "size_vertical": 3
    });
    offset_settings["noise_router"]["final_density"] = serde_json::json!({
        "type": "minecraft:y_clamped_gradient",
        "from_y": 12,
        "to_y": 20,
        "from_value": -1.0,
        "to_value": 1.0
    });
    let mut offset_custom = element;
    offset_custom.id = "example:offset_cell_height_12".to_string();
    offset_custom.source_json = serde_json::to_vec(&offset_settings).unwrap().into();
    publish_worldgen_element(
        generation,
        "minecraft:worldgen/noise_settings",
        offset_custom,
    );

    let startup = Arc::new(startup);
    let mut stem = overworld_noise_stem();
    stem.dimension_type = "minecraft:the_nether".to_string();
    let NbtSummaryValue::Compound(entries) = &mut stem.raw_generator else {
        unreachable!()
    };
    entries
        .iter_mut()
        .find(|entry| entry.name == "settings")
        .unwrap()
        .value = NbtSummaryValue::string("example:cell_height_12");

    let program = compile_noise_level_source(
        &stem,
        Arc::clone(&startup),
        0,
        "dimensions.example:cell_height_12.generator",
    )
    .unwrap();
    assert_eq!((program.min_y(), program.height()), (0, 256));
    assert_eq!(program.cell_height(), 12);

    let stone = program.source.default_block_state_id();
    let air = program.source.air_block_state_id();
    let generated = program.generate_fresh_base_chunk(0, 0).unwrap();
    assert_eq!(generated.column().get_block_state(0, 0, 0), Some(stone));
    assert_eq!(generated.column().get_block_state(0, 251, 0), Some(stone));
    for y in 252..256 {
        assert_eq!(generated.column().get_block_state(0, y, 0), Some(air));
    }
    assert_eq!(
        program.fresh_base_height(
            0,
            0,
            bbb_protocol::heightmap_types::VANILLA_HEIGHTMAP_WORLD_SURFACE_WG_ID
        ),
        Some(252)
    );
    let (col_min_y, col) = program.fresh_base_column(0, 0).unwrap();
    assert_eq!(col_min_y, 0);
    assert_eq!(col.len(), 256);
    assert_eq!(col[251], stone);
    assert_eq!(col[252], air);
    assert_eq!(program.fresh_column_state(0, 251, 0), Some(stone));
    assert_eq!(program.fresh_column_state(0, 252, 0), Some(air));

    let NbtSummaryValue::Compound(entries) = &mut stem.raw_generator else {
        unreachable!()
    };
    entries
        .iter_mut()
        .find(|entry| entry.name == "settings")
        .unwrap()
        .value = NbtSummaryValue::string("example:offset_cell_height_12");
    let offset_program = compile_noise_level_source(
        &stem,
        startup,
        0,
        "dimensions.example:offset_cell_height_12.generator",
    )
    .unwrap();
    let (offset_min_y, offset_col) = offset_program.fresh_base_column(0, 0).unwrap();
    assert_eq!(offset_min_y, 16);
    assert_eq!(offset_col.len(), 32);
    // Samples at Y=12..15 (density <= 0) occupy indices 0..4; Y=17..35 occupy 5..24;
    // indices 24..32 remain unfilled air.
    assert!(offset_col[..4].iter().all(|&state| state == air));
    assert!(offset_col[5..24].iter().all(|&state| state == stone));
    assert!(offset_col[24..32].iter().all(|&state| state == air));
    assert_eq!(offset_program.fresh_column_state(0, 16, 0), Some(air));
    assert_eq!(offset_program.fresh_column_state(0, 21, 0), Some(stone));
    assert_eq!(offset_program.fresh_column_state(0, 39, 0), Some(stone));
    assert_eq!(offset_program.fresh_column_state(0, 40, 0), Some(air));
}
