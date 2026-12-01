use std::sync::Arc;

use bbb_protocol::content_registry::ContentRegistry;
use bbb_server_datapack::dynamic_registry::DatapackGeneration;
use bbb_server_datapack::tag_loader::TagLoadReport;
use bbb_server_types::chunk_data::ChunkColumn;

use super::super::biome::{NoiseBiomeSearch, NoiseBiomeSource};
use super::super::density::{NoiseDensityError, NoiseDensitySource};
use super::super::surface::NoiseSurfaceProgram;
use super::{error, OverworldCarverProgram};

pub const NETHER_CARVER_ID: &str = "minecraft:nether_cave";
pub const NETHER_REPLACEABLE_TAG: &str = "minecraft:nether_carver_replaceables";
pub const NETHER_BIOMES: [&str; 5] = [
    "minecraft:basalt_deltas",
    "minecraft:crimson_forest",
    "minecraft:nether_wastes",
    "minecraft:soul_sand_valley",
    "minecraft:warped_forest",
];

pub struct NetherCarverProgram {
    world_seed: i64,
    program: OverworldCarverProgram,
}

impl NetherCarverProgram {
    pub fn from_registry(
        generation: &DatapackGeneration,
        tags: &TagLoadReport,
        content_registry: Arc<ContentRegistry>,
        world_seed: i64,
        source: &NoiseDensitySource,
        biome_source: &NoiseBiomeSource,
    ) -> Result<Self, NoiseDensityError> {
        validate_source(
            source,
            biome_source,
            world_seed,
            "noise_settings.minecraft:nether.carvers",
        )?;
        let possible_biomes = biome_source
            .nether_biome_order()
            .unwrap_or(&NETHER_BIOMES);
        Ok(Self {
            world_seed,
            program: OverworldCarverProgram::from_registry(
                generation,
                tags,
                content_registry,
                world_seed,
                possible_biomes,
            )?,
        })
    }

    pub fn validate_chunk(&self, chunk_x: i32, chunk_z: i32) -> Result<(), NoiseDensityError> {
        self.program.validate_chunk(chunk_x, chunk_z)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn apply(
        &self,
        source: &NoiseDensitySource,
        biome_source: &NoiseBiomeSource,
        surface: &NoiseSurfaceProgram,
        chunk_x: i32,
        chunk_z: i32,
        column: &mut ChunkColumn,
        ocean_floor_wg: &mut [i32; 256],
        world_surface_wg: &mut [i32; 256],
        postprocessing: &mut Vec<(i32, i32, i32)>,
    ) -> Result<Vec<i64>, NoiseDensityError> {
        validate_source(
            source,
            biome_source,
            self.world_seed,
            "noise_settings.minecraft:nether.carvers.apply",
        )?;
        self.program.apply(
            source,
            biome_source,
            surface,
            chunk_x,
            chunk_z,
            column,
            ocean_floor_wg,
            world_surface_wg,
            postprocessing,
        )
    }
}

// `NoiseBasedChunkGenerator.java:51-58,314-345` decodes biome source and noise
// settings independently and dispatches carving through each biome's carvers
// over the active generation bounds.
fn validate_source(
    source: &NoiseDensitySource,
    biome_source: &NoiseBiomeSource,
    world_seed: i64,
    path: &str,
) -> Result<(), NoiseDensityError> {
    if source.world_seed() != world_seed {
        return Err(error(
            path,
            "carver runtime requires the matching world seed",
        ));
    }
    if !matches!(biome_source.create_search(), NoiseBiomeSearch::Nether(_)) {
        return Err(error(
            path,
            "carver runtime requires the built-in Nether biome source",
        ));
    }
    Ok(())
}
