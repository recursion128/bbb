use super::*;

use bbb_protocol::block_state_types::vanilla_block_default_state_id;
use bbb_server_types::chunk_data::ChunkColumn;
use bbb_server_worldgen::noise::biome::NoiseBiomeSource;
use bbb_server_worldgen::noise::carver::nether::NetherCarverProgram;
use bbb_server_worldgen::noise::carver::nether::NETHER_BIOMES;
use bbb_server_worldgen::noise::carver::BuiltInCarverProgram;
use bbb_server_worldgen::noise::density::NoiseDensitySource;
use bbb_server_worldgen::noise::surface::NoiseSurfaceProgram;

fn install_custom_carver(
    startup: &mut Arc<DatapackStartup>,
    id: &str,
    source_id: &str,
    probability: f32,
) {
    let mut source = configured_carver_json(startup, source_id);
    source["config"]["probability"] = serde_json::json!(probability);
    source["config"]["replaceable"] = serde_json::json!(["minecraft:netherrack"]);
    put_configured_carver(startup, id, source);
}

fn set_biome_carvers(
    startup: &mut Arc<DatapackStartup>,
    biome_id: &str,
    carvers: serde_json::Value,
) {
    let element = Arc::get_mut(startup)
        .expect("the test has not shared its startup generation")
        .registries
        .registries
        .iter_mut()
        .find(|registry| registry.registry_id == "minecraft:worldgen/biome")
        .unwrap()
        .elements
        .iter_mut()
        .find(|element| element.id == biome_id)
        .unwrap();
    let mut source: serde_json::Value = serde_json::from_slice(&element.source_json).unwrap();
    source["carvers"] = carvers;
    element.source_pack = "file/custom_nether_carvers".to_string();
    element.source_json = serde_json::to_vec(&source).unwrap().into();
    element.source = Some(
        bbb_registry_codec::decode_direct_registry_json(&serde_json::to_vec(&(source)).unwrap())
            .unwrap(),
    );
    element.codec_value = None;
}

struct CompiledNetherCarvers {
    source: NoiseDensitySource,
    biome_source: NoiseBiomeSource,
    surface: NoiseSurfaceProgram,
    carvers: BuiltInCarverProgram,
    biome_ids: BTreeMap<String, i32>,
}

impl CompiledNetherCarvers {
    fn apply_to_empty_chunk(&self, chunk_x: i32, chunk_z: i32) -> Result<Vec<i64>, String> {
        let biome = self.biome_ids["minecraft:nether_wastes"];
        let mut column = ChunkColumn::new_with_biome_registry(
            0,
            8,
            self.source.air_block_state_id(),
            biome,
            self.biome_source.registry_len(),
        );
        let mut ocean_floor_wg = [0; 256];
        let mut world_surface_wg = [0; 256];
        let mut postprocessing = Vec::new();
        self.carvers
            .apply(
                &self.source,
                &self.biome_source,
                &self.surface,
                chunk_x,
                chunk_z,
                &mut column,
                &mut ocean_floor_wg,
                &mut world_surface_wg,
                &mut postprocessing,
            )
            .map_err(|error| error.to_string())
    }

    fn apply_to_netherrack_chunk(&self, chunk_x: i32, chunk_z: i32) -> Result<Vec<i64>, String> {
        let biome = self.biome_ids["minecraft:nether_wastes"];
        let mut column = ChunkColumn::new_with_biome_registry(
            0,
            8,
            self.source.air_block_state_id(),
            biome,
            self.biome_source.registry_len(),
        );
        let netherrack = vanilla_block_type_for_resource_id("minecraft:netherrack")
            .and_then(|block| vanilla_block_default_state_id(block.id))
            .expect("Vanilla netherrack default state");
        for y in 0..128 {
            for local_x in 0..16 {
                for local_z in 0..16 {
                    let _ = column.set_block_state(local_x, y, local_z, netherrack);
                }
            }
        }
        let mut ocean_floor_wg = [128; 256];
        let mut world_surface_wg = [128; 256];
        let mut postprocessing = Vec::new();
        self.carvers
            .apply(
                &self.source,
                &self.biome_source,
                &self.surface,
                chunk_x,
                chunk_z,
                &mut column,
                &mut ocean_floor_wg,
                &mut world_surface_wg,
                &mut postprocessing,
            )
            .map_err(|error| error.to_string())
    }
}

fn compile_nether(
    startup: Arc<DatapackStartup>,
    seed: i64,
) -> Result<CompiledNetherCarvers, String> {
    let generation = &startup.registries;
    let source = NoiseDensitySource::from_registry(generation, "minecraft:nether", seed)
        .map_err(|error| error.to_string())?;
    let biome_source =
        NoiseBiomeSource::from_registry(generation, "minecraft:nether", "minecraft:nether", seed)
            .map_err(|error| error.to_string())?;
    let surface = NoiseSurfaceProgram::from_registry(generation, "minecraft:nether", seed, &source)
        .map_err(|error| error.to_string())?;
    let carvers = BuiltInCarverProgram::Nether(
        NetherCarverProgram::from_registry(
            generation,
            &startup.tags,
            Arc::clone(&startup.content_registry),
            seed,
            &source,
            &biome_source,
        )
        .map_err(|error| error.to_string())?,
    );
    let biome_ids = generation
        .registry("minecraft:worldgen/biome")
        .ok_or_else(|| "biome registry is absent".to_string())?
        .elements
        .iter()
        .enumerate()
        .map(|(index, element)| (element.id.clone(), index as i32))
        .collect();
    Ok(CompiledNetherCarvers {
        source,
        biome_source,
        surface,
        carvers,
        biome_ids,
    })
}

fn set_all_nether_biome_carvers(startup: &mut Arc<DatapackStartup>, carvers: serde_json::Value) {
    for biome in NETHER_BIOMES {
        set_biome_carvers(startup, biome, carvers.clone());
    }
}

#[test]
fn custom_nether_carver_types_execute() {
    let mut startup = Arc::new(fresh_vanilla_startup());
    install_custom_carver(&mut startup, "example:nether", "minecraft:nether_cave", 1.0);
    install_custom_carver(&mut startup, "example:cave", "minecraft:cave", 1.0);
    install_custom_carver(&mut startup, "example:canyon", "minecraft:canyon", 1.0);
    set_all_nether_biome_carvers(&mut startup, serde_json::json!([]));
    set_biome_carvers(
        &mut startup,
        "minecraft:nether_wastes",
        serde_json::json!(["example:nether", "example:canyon", "example:nether"]),
    );
    set_biome_carvers(
        &mut startup,
        "minecraft:soul_sand_valley",
        serde_json::json!("example:cave"),
    );

    let program = compile_nether(startup, 71).unwrap();
    assert!(!program.apply_to_empty_chunk(0, 0).unwrap().is_empty());
}

#[test]
fn source_exact_nether_carver_plan_runs_the_canonical_nether_runtime() {
    let program = compile_nether(vanilla_startup(), 0).unwrap();
    let mask = program.apply_to_netherrack_chunk(0, 0).unwrap();
    assert!(!mask.is_empty());
}

#[test]
fn nether_preset_accepts_custom_height_aquifers_and_ore_veins() {
    let startup = vanilla_startup();
    let mut stem = noise_stem(NbtSummaryValue::string("minecraft:overworld"));
    stem.dimension_type = "minecraft:overworld".to_string();

    let program = compile_noise_level_source(
        &stem,
        Arc::clone(&startup),
        42,
        "dimensions.example:tall_nether.generator",
    )
    .unwrap();
    assert_eq!((program.min_y(), program.height()), (-64, 384));
    assert!(program.source.aquifers_enabled());
    assert!(program.source.ore_veins_enabled());
    let carved = program.generate_fresh_carved_chunk(0, 0).unwrap();
    assert_eq!(carved.column().min_y(), -64);
    assert_eq!(carved.column().section_count(), 24);
}

#[test]
fn carver_and_surface_use_world_generation_context_and_allow_zero_height() {
    let mut startup = fresh_vanilla_startup();
    let generation = &mut *startup.registries;
    let element = generation
        .registry("minecraft:worldgen/noise_settings")
        .unwrap()
        .elements
        .iter()
        .find(|element| element.id == "minecraft:nether")
        .unwrap()
        .clone();

    // Noise [-16, 112) in a [0, 128) dimension -> WorldGenerationContext is [0, 128),
    // so surface `above_bottom: 0` places bedrock at Y=0 and carver `below_top: 1`
    // resolves to Y=126 rather than Y=110 (`WorldGenerationContext.java:10-13`).
    let mut offset_settings: serde_json::Value =
        serde_json::from_slice(&element.source_json).unwrap();
    offset_settings["noise"] = serde_json::json!({
        "min_y": -16,
        "height": 128,
        "size_horizontal": 1,
        "size_vertical": 2
    });
    offset_settings["noise_router"]["final_density"] = serde_json::json!(1.0);
    offset_settings["surface_rule"] = serde_json::json!({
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
    });
    let mut offset_element = element.clone();
    offset_element.id = "example:offset_nether".to_owned();
    offset_element.source_json = serde_json::to_vec(&offset_settings).unwrap().into();
    publish_worldgen_element(
        generation,
        "minecraft:worldgen/noise_settings",
        offset_element,
    );

    // Zero-height noise settings (`NoiseSettings.java:15`) — including when
    // `min_y < dimension_min_y` (`min_y = -16, height = 0` inside `[0, 128)`) —
    // must succeed through NOISE, SURFACE, and CARVERS.
    let mut zero_settings = offset_settings;
    zero_settings["noise"] = serde_json::json!({
        "min_y": -16,
        "height": 0,
        "size_horizontal": 1,
        "size_vertical": 2
    });
    let mut zero_element = element;
    zero_element.id = "example:zero_height_nether".to_owned();
    zero_element.source_json = serde_json::to_vec(&zero_settings).unwrap().into();
    publish_worldgen_element(
        generation,
        "minecraft:worldgen/noise_settings",
        zero_element,
    );

    // High cave carver whose lava_level is `below_top: 1` (Y=126 under [0, 128), vs Y=110
    // under [0, 112)) and starts at Y=111 so it carves blocks at Y=111..115 with lava only
    // when `below_top: 1` resolves above 111.
    let high_carver_json = serde_json::json!({
        "type": "minecraft:cave",
        "config": {
            "probability": 1.0,
            "y": {"type": "minecraft:constant", "value": {"absolute": 111}},
            "yScale": 1.0,
            "lava_level": {"below_top": 1},
            "replaceable": ["minecraft:netherrack"],
            "horizontal_radius_multiplier": 2.0,
            "vertical_radius_multiplier": 2.0,
            "floor_level": -1.0
        }
    });
    let mut carver_element = generation
        .registry("minecraft:worldgen/configured_carver")
        .unwrap()
        .elements[0]
        .clone();
    carver_element.id = "minecraft:nether_cave".to_owned();
    carver_element.source_json = serde_json::to_vec(&high_carver_json).unwrap().into();
    publish_worldgen_element(
        generation,
        "minecraft:worldgen/configured_carver",
        carver_element,
    );

    let startup = Arc::new(startup);
    let mut offset_stem = noise_stem(NbtSummaryValue::string("example:offset_nether"));
    offset_stem.dimension_type = "minecraft:the_nether".to_owned();
    let offset_program = compile_noise_level_source(
        &offset_stem,
        Arc::clone(&startup),
        7,
        "dimensions.example:offset_nether.generator",
    )
    .unwrap();
    let carved = offset_program.generate_fresh_carved_chunk(0, 0).unwrap();
    let bedrock = vanilla_block_default_state_id(
        vanilla_block_type_for_resource_id("minecraft:bedrock")
            .unwrap()
            .id,
    )
    .unwrap();
    assert_eq!(carved.column().get_block_state(0, 0, 0), Some(bedrock));

    // Verify `below_top: 1` resolved to 126 (above 110): at least one carved cell at Y=111
    // (above the old clamped ceiling 110) must be carved/filled with lava rather than skipped.
    let lava = offset_program.source.lava_block_state_id();
    let mut saw_lava_above_110 = false;
    for lx in 0..16 {
        for lz in 0..16 {
            if carved.column().get_block_state(lx, 111, lz) == Some(lava) {
                saw_lava_above_110 = true;
            }
        }
    }
    assert!(
        saw_lava_above_110,
        "expected carver to fill lava above Y=110 when below_top: 1 resolves to 126"
    );

    let mut zero_stem = noise_stem(NbtSummaryValue::string("example:zero_height_nether"));
    zero_stem.dimension_type = "minecraft:the_nether".to_owned();
    let zero_program = compile_noise_level_source(
        &zero_stem,
        startup,
        7,
        "dimensions.example:zero_height_nether.generator",
    )
    .unwrap();
    let zero_carved = zero_program.generate_fresh_carved_chunk(0, 0).unwrap();
    assert!(zero_carved.carving_mask().is_some_and(<[i64]>::is_empty));
}
