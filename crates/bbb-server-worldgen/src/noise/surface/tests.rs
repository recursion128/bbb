use super::*;

#[test]
fn biome_zoom_seed_matches_vanilla_reference_values() {
    assert_eq!(biome_zoom_seed(0), 8794265229978523055);
    assert_eq!(biome_zoom_seed(42), -4111196313959201555);
}

#[test]
fn empty_surface_lists_leave_the_top_material_to_the_next_rule() {
    use bbb_server_datapack::registry_data_loader::DatapackLoadLimits;
    use bbb_server_datapack::startup::{DatapackStartup, DatapackStartupOptions};
    use bbb_server_datapack::worldgen::WorldgenElement;
    use serde_json::json;

    let mut startup = DatapackStartup::load(&DatapackStartupOptions {
        datapacks_dir: None,
        saved_data_packs: None,
        safe_mode: false,
        limits: DatapackLoadLimits::default(),
    })
    .unwrap();
    let dirt = vanilla_block_default_state_id(
        vanilla_block_type_for_resource_id("minecraft:dirt")
            .unwrap()
            .id,
    )
    .unwrap();
    for (rule, expected) in [
        (json!({"type":"minecraft:sequence","sequence":[]}), None),
        (
            json!({"type":"minecraft:sequence","sequence":[
                {"type":"minecraft:condition","if_true":{"type":"minecraft:biome","biome_is":[]},"then_run":{"type":"minecraft:block","result_state":{"Name":"minecraft:gold_block"}}},
                {"type":"minecraft:block","result_state":{"Name":"minecraft:dirt"}}
            ]}),
            Some(dirt),
        ),
    ] {
        let generation = &mut *startup.registries;
        let raw = generation
            .registries
            .iter_mut()
            .find(|registry| registry.registry_id == NOISE_SETTINGS_REGISTRY)
            .unwrap()
            .elements
            .iter_mut()
            .find(|element| element.id == "minecraft:overworld")
            .unwrap();
        let mut json: serde_json::Value = serde_json::from_slice(&raw.source_json).unwrap();
        json["surface_rule"] = rule;
        raw.source_json = serde_json::to_vec(&json).unwrap().into();
        raw.source = Some(
            bbb_registry_codec::decode_direct_registry_json(&serde_json::to_vec(&(json)).unwrap())
                .unwrap(),
        );
        let input = bbb_registry_codec::parse_registry_json(&raw.source_json).unwrap();
        generation.worldgen.insert(
            raw.id.clone(),
            WorldgenElement::decode(NOISE_SETTINGS_REGISTRY, &input)
                .unwrap()
                .unwrap(),
        );
        let source =
            NoiseDensitySource::from_registry_with_climate(generation, "minecraft:overworld", 0)
                .unwrap();
        let biome_source = NoiseBiomeSource::from_registry(
            generation,
            "minecraft:overworld",
            "minecraft:overworld",
            0,
        )
        .unwrap();
        let program =
            NoiseSurfaceProgram::from_registry(generation, "minecraft:overworld", 0, &source)
                .unwrap();
        let mut search = biome_source.create_search();
        assert_eq!(
            program.top_material(
                &source,
                &biome_source,
                &mut search,
                &[64; 256],
                0,
                63,
                0,
                false
            ),
            expected
        );
    }
}

#[test]
fn surface_program_succeeds_when_special_case_overworld_biomes_are_omitted() {
    use bbb_protocol::{NbtSummaryEntry, NbtSummaryValue};
    use bbb_server_datapack::registry_data_loader::DatapackLoadLimits;
    use bbb_server_datapack::startup::{DatapackStartup, DatapackStartupOptions};

    let mut startup = DatapackStartup::load(&DatapackStartupOptions {
        datapacks_dir: None,
        saved_data_packs: None,
        safe_mode: false,
        limits: DatapackLoadLimits::default(),
    })
    .unwrap();
    let omitted = [
        "minecraft:eroded_badlands",
        "minecraft:frozen_ocean",
        "minecraft:deep_frozen_ocean",
    ];
    let generation = &mut *startup.registries;
    let registry = generation
        .registries
        .iter_mut()
        .find(|registry| registry.registry_id == BIOME_REGISTRY)
        .unwrap();
    let mut kept_elements = Vec::with_capacity(registry.elements.len());
    let mut kept_climates = Vec::with_capacity(generation.worldgen.biome_climates.len());
    for (element, climate) in registry
        .elements
        .drain(..)
        .zip(generation.worldgen.biome_climates.drain(..))
    {
        if !omitted.contains(&element.id.as_str()) {
            kept_elements.push(element);
            kept_climates.push(climate);
        }
    }
    registry.elements = kept_elements;
    generation.worldgen.biome_climates = kept_climates;

    let fixed_plains = NbtSummaryValue::Compound(vec![
        NbtSummaryEntry {
            name: "type".into(),
            value: NbtSummaryValue::string("minecraft:fixed"),
        },
        NbtSummaryEntry {
            name: "biome".into(),
            value: NbtSummaryValue::string("minecraft:plains"),
        },
    ]);
    let biome_source =
        NoiseBiomeSource::registry_backed_from_nbt(generation, &startup.tags, &fixed_plains, "bs")
            .unwrap();
    let source =
        NoiseDensitySource::from_registry_with_climate(generation, "minecraft:overworld", 0)
            .unwrap();
    let program =
        NoiseSurfaceProgram::from_registry(generation, "minecraft:overworld", 0, &source).unwrap();
    assert_eq!(program.eroded_badlands, None);
    assert_eq!(program.frozen_ocean, None);
    assert_eq!(program.deep_frozen_ocean, None);

    let mut column = ChunkColumn::new_with_biome_registry(
        source.min_y(),
        (source.height() / 16) as usize,
        source.air_block_state_id(),
        0,
        biome_source.registry_len(),
    );
    for z in 0..16 {
        for x in 0..16 {
            for y in source.min_y()..=64 {
                column.set_block_state(x, y, z, source.default_block_state_id());
            }
        }
    }
    let mut ocean_floor_wg = [65; 256];
    let mut world_surface_wg = [65; 256];
    let mut postprocessing = Vec::new();
    program.apply(
        &source,
        &biome_source,
        0,
        0,
        &mut column,
        &mut ocean_floor_wg,
        &mut world_surface_wg,
        &mut postprocessing,
    );
    let grass = vanilla_block_default_state_id(
        vanilla_block_type_for_resource_id("minecraft:grass_block")
            .unwrap()
            .id,
    )
    .unwrap();
    assert_eq!(column.get_block_state(0, 64, 0), Some(grass));
}

#[test]
fn biome_set_covers_low_high_and_custom_ids() {
    let set = BiomeSet::from_ids([0, 63, 64, 127, 128, 300, 128]);
    for present in [0, 63, 64, 127, 128, 300] {
        assert!(set.contains(present), "missing biome {present}");
    }
    for absent in [-1, 1, 62, 65, 126, 129, 299, 301] {
        assert!(!set.contains(absent), "unexpected biome {absent}");
    }
}

#[test]
fn surface_program_builds_when_surface_noise_amplitudes_are_zero_or_empty() {
    use bbb_server_datapack::registry_data_loader::DatapackLoadLimits;
    use bbb_server_datapack::startup::{DatapackStartup, DatapackStartupOptions};
    use bbb_server_datapack::worldgen::noise::NOISE_REGISTRY;
    use bbb_server_datapack::worldgen::WorldgenElement;

    for raw in [
        br#"{"firstOctave":-6,"amplitudes":[0.0]}"#.as_slice(),
        br#"{"firstOctave":-6,"amplitudes":[]}"#.as_slice(),
    ] {
        let mut startup = DatapackStartup::load(&DatapackStartupOptions {
            datapacks_dir: None,
            saved_data_packs: None,
            safe_mode: false,
            limits: DatapackLoadLimits::default(),
        })
        .unwrap();
        let generation = &mut *startup.registries;
        let parsed = bbb_registry_codec::parse_registry_json(raw).unwrap();
        generation.worldgen.insert(
            "minecraft:surface".to_owned(),
            WorldgenElement::decode(NOISE_REGISTRY, &parsed)
                .unwrap()
                .unwrap(),
        );
        let source =
            NoiseDensitySource::from_registry_with_climate(generation, "minecraft:overworld", 0)
                .unwrap();
        let program =
            NoiseSurfaceProgram::from_registry(generation, "minecraft:overworld", 0, &source)
                .unwrap();
        assert_eq!(program.surface.get_value(12.0, 64.0, -7.0), 0.0);
    }
}

#[test]
fn surface_anchors_clamp_to_column_world_generation_context() {
    use bbb_server_datapack::registry_data_loader::DatapackLoadLimits;
    use bbb_server_datapack::startup::{DatapackStartup, DatapackStartupOptions};
    use bbb_server_datapack::worldgen::noise::NOISE_SETTINGS_REGISTRY;
    use bbb_server_datapack::worldgen::WorldgenElement;

    let mut startup = DatapackStartup::load(&DatapackStartupOptions {
        datapacks_dir: None,
        saved_data_packs: None,
        safe_mode: false,
        limits: DatapackLoadLimits::default(),
    })
    .unwrap();
    let generation = &mut *startup.registries;
    let raw = br#"{
        "sea_level": 0,
        "disable_mob_generation": true,
        "aquifers_enabled": false,
        "ore_veins_enabled": false,
        "legacy_random_source": false,
        "default_block": {"Name": "minecraft:stone"},
        "default_fluid": {"Name": "minecraft:air"},
        "noise": {"min_y": -16, "height": 128, "size_horizontal": 1, "size_vertical": 2},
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
        "surface_rule": {
            "type": "minecraft:condition",
            "if_true": {
                "type": "minecraft:vertical_gradient",
                "random_name": "minecraft:bedrock_floor",
                "true_at_and_below": {"above_bottom": 0},
                "false_at_and_above": {"above_bottom": 1}
            },
            "then_run": {
                "type": "minecraft:block",
                "result_state": {"Name": "minecraft:bedrock"}
            }
        }
    }"#;
    let parsed = bbb_registry_codec::parse_registry_json(raw).unwrap();
    generation.worldgen.insert(
        "test:offset_noise".to_owned(),
        WorldgenElement::decode(NOISE_SETTINGS_REGISTRY, &parsed)
            .unwrap()
            .unwrap(),
    );
    let source = NoiseDensitySource::from_registry(generation, "test:offset_noise", 0).unwrap();
    let fixed_plains = bbb_protocol::NbtSummaryValue::Compound(vec![
        bbb_protocol::NbtSummaryEntry {
            name: "type".into(),
            value: bbb_protocol::NbtSummaryValue::string("minecraft:fixed"),
        },
        bbb_protocol::NbtSummaryEntry {
            name: "biome".into(),
            value: bbb_protocol::NbtSummaryValue::string("minecraft:plains"),
        },
    ]);
    let biome_source =
        NoiseBiomeSource::registry_backed_from_nbt(generation, &startup.tags, &fixed_plains, "bs")
            .unwrap();
    let program =
        NoiseSurfaceProgram::from_registry(generation, "test:offset_noise", 0, &source).unwrap();

    let stone = source.default_block_state_id();
    let bedrock = vanilla_block_default_state_id(
        vanilla_block_type_for_resource_id("minecraft:bedrock")
            .unwrap()
            .id,
    )
    .unwrap();
    let mut column = ChunkColumn::new_with_biome_registry(
        0,
        8,
        source.air_block_state_id(),
        0,
        biome_source.registry_len(),
    );
    column.set_block_state(0, 0, 0, stone);
    column.set_block_state(0, 1, 0, stone);
    let mut ocean_floor_wg = [0; 256];
    let mut world_surface_wg = [0; 256];
    ocean_floor_wg[0] = 2;
    world_surface_wg[0] = 2;
    let mut postprocessing = Vec::new();
    program.apply(
        &source,
        &biome_source,
        0,
        0,
        &mut column,
        &mut ocean_floor_wg,
        &mut world_surface_wg,
        &mut postprocessing,
    );
    assert_eq!(column.get_block_state(0, 0, 0), Some(bedrock));
    assert_eq!(column.get_block_state(0, 1, 0), Some(stone));
}

#[test]
fn eroded_badlands_pillars_fill_down_to_column_min_y_below_noise_min_y() {
    use bbb_server_datapack::registry_data_loader::DatapackLoadLimits;
    use bbb_server_datapack::startup::{DatapackStartup, DatapackStartupOptions};
    use bbb_server_datapack::worldgen::noise::NOISE_SETTINGS_REGISTRY;
    use bbb_server_datapack::worldgen::WorldgenElement;

    let mut startup = DatapackStartup::load(&DatapackStartupOptions {
        datapacks_dir: None,
        saved_data_packs: None,
        safe_mode: false,
        limits: DatapackLoadLimits::default(),
    })
    .unwrap();
    let generation = &mut *startup.registries;
    let raw = br#"{
        "sea_level": 0,
        "disable_mob_generation": true,
        "aquifers_enabled": false,
        "ore_veins_enabled": false,
        "legacy_random_source": false,
        "default_block": {"Name": "minecraft:stone"},
        "default_fluid": {"Name": "minecraft:air"},
        "noise": {"min_y": 16, "height": 112, "size_horizontal": 1, "size_vertical": 2},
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
            "final_density": 0.0,
            "vein_toggle": 0.0,
            "vein_ridged": 0.0,
            "vein_gap": 0.0
        },
        "spawn_target": [],
        "surface_rule": {"type": "minecraft:sequence", "sequence": []}
    }"#;
    let parsed = bbb_registry_codec::parse_registry_json(raw).unwrap();
    generation.worldgen.insert(
        "test:high_noise_floor".to_owned(),
        WorldgenElement::decode(NOISE_SETTINGS_REGISTRY, &parsed)
            .unwrap()
            .unwrap(),
    );
    let source = NoiseDensitySource::from_registry(generation, "test:high_noise_floor", 0).unwrap();
    let program =
        NoiseSurfaceProgram::from_registry(generation, "test:high_noise_floor", 0, &source)
            .unwrap();
    let stone = source.default_block_state_id();

    let mut column = ChunkColumn::new_with_biome_registry(0, 8, source.air_block_state_id(), 0, 1);
    let mut ocean_floor_wg = [0; 256];
    let mut world_surface_wg = [0; 256];
    let mut postprocessing = Vec::new();
    let mut found_pillar = false;
    for x in 0..64 {
        for z in 0..64 {
            program.eroded_badlands_extension(
                &mut column,
                &mut ocean_floor_wg,
                &mut world_surface_wg,
                &mut postprocessing,
                0,
                0,
                x,
                z,
                0,
            );
            if column.get_block_state(0, 64, 0) == Some(stone) {
                found_pillar = true;
                // Pillar must fill down to `column.min_y()` (0), below `noise.min_y` (16).
                assert_eq!(column.get_block_state(0, 15, 0), Some(stone));
                assert_eq!(column.get_block_state(0, 0, 0), Some(stone));
                break;
            }
        }
        if found_pillar {
            break;
        }
    }
    assert!(
        found_pillar,
        "expected at least one eroded badlands pillar column"
    );
}
