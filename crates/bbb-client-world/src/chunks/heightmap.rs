use crate::{
    block_name_is_air, section_block_index, terrain::block_name_is_leaves, ChunkColumn, ChunkPos,
    HeightmapData, RegistrySet, WorldDimension, WorldStore,
};

use crate::palette::packed_long_len;

pub(super) use bbb_protocol::heightmap_types::VANILLA_HEIGHTMAP_MOTION_BLOCKING_ID;
use bbb_protocol::heightmap_types::{
    vanilla_heightmap_type, HeightmapUsage, VANILLA_HEIGHTMAP_MOTION_BLOCKING_NO_LEAVES_ID,
    VANILLA_HEIGHTMAP_OCEAN_FLOOR_ID, VANILLA_HEIGHTMAP_TYPES, VANILLA_HEIGHTMAP_WORLD_SURFACE_ID,
};

const VANILLA_HEIGHTMAP_KIND_COUNT: usize = VANILLA_HEIGHTMAP_TYPES.len();
const VANILLA_HEIGHTMAP_ENTRY_COUNT: usize = 16 * 16;

/// A pre-resolved view of one loaded chunk's vanilla heightmaps.
///
/// Packet entries are indexed once when the sampler is built. Duplicate kind
/// ids use the final packet entry, matching vanilla's `Map.put` behavior.
#[derive(Debug, Clone, Copy)]
pub struct ChunkHeightmapSampler<'a> {
    heightmaps: [Option<&'a HeightmapData>; VANILLA_HEIGHTMAP_KIND_COUNT],
    dimension: WorldDimension,
}

impl<'a> ChunkHeightmapSampler<'a> {
    pub(crate) fn new(chunk: &'a ChunkColumn, dimension: WorldDimension) -> Self {
        let mut heightmaps = [None; VANILLA_HEIGHTMAP_KIND_COUNT];
        for heightmap in &chunk.heightmaps {
            let Ok(kind_index) = usize::try_from(heightmap.kind_id) else {
                continue;
            };
            let Some(entry) = heightmaps.get_mut(kind_index) else {
                continue;
            };
            *entry = Some(heightmap);
        }
        Self {
            heightmaps,
            dimension,
        }
    }

    /// Vanilla heightmap kind ids that effectively exist on this full chunk,
    /// in `Heightmap.Types` ordinal order.
    ///
    /// The four final heightmaps exist as zero-filled maps even when omitted
    /// from the packet. World-generation maps are included only when present.
    pub fn effective_kind_ids(&self) -> impl Iterator<Item = i32> + '_ {
        (0..VANILLA_HEIGHTMAP_KIND_COUNT)
            .filter(|&kind_index| {
                self.heightmaps[kind_index].is_some()
                    || is_vanilla_final_heightmap(kind_index as i32)
            })
            .map(|kind_index| kind_index as i32)
    }

    /// Samples the first available block y for a local chunk column.
    ///
    /// Missing final maps behave like vanilla's zero-filled maps. An actual
    /// malformed packet map returns `None` and is never replaced by that
    /// fallback because bbb cannot reconstruct its contents here.
    pub fn first_available(&self, kind_id: i32, local_x: u8, local_z: u8) -> Option<i32> {
        if local_x >= 16 || local_z >= 16 {
            return None;
        }
        let kind_index = usize::try_from(kind_id).ok()?;
        let heightmap = *self.heightmaps.get(kind_index)?;
        let index = heightmap_index(local_x, local_z);
        match heightmap {
            Some(heightmap) => heightmap_first_available(heightmap, self.dimension, index),
            None if is_vanilla_final_heightmap(kind_id) => {
                heightmap_bits(self.dimension)?;
                Some(self.dimension.min_y)
            }
            None => None,
        }
    }
}

impl WorldStore {
    /// Builds a borrowed heightmap sampler after locating the chunk once.
    pub fn chunk_heightmap_sampler(&self, pos: ChunkPos) -> Option<ChunkHeightmapSampler<'_>> {
        Some(ChunkHeightmapSampler::new(
            self.probe_chunk(pos)?,
            self.dimension,
        ))
    }
}

pub(super) fn chunk_heightmap_first_available(
    chunk: &ChunkColumn,
    kind_id: i32,
    dimension: WorldDimension,
    index: usize,
) -> Option<i32> {
    let heightmap = chunk
        .heightmaps
        .iter()
        .rfind(|map| map.kind_id == kind_id)?;
    heightmap_first_available(heightmap, dimension, index)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HeightmapPredicate {
    /// `Heightmap.NOT_AIR` (`Heightmap.java:30`, `:146`).
    WorldSurface,
    /// `Heightmap.MATERIAL_MOTION_BLOCKING` (`Heightmap.java:31`, `:148`).
    OceanFloor,
    /// `Heightmap.Types.MOTION_BLOCKING` (`Heightmap.java:149`).
    MotionBlocking,
    /// `Heightmap.Types.MOTION_BLOCKING_NO_LEAVES` (`Heightmap.java:150-155`).
    MotionBlockingNoLeaves,
}

/// Updates all four live heightmaps on a block change (`LevelChunk.java:285-288`).
pub(super) fn update_motion_blocking_heightmaps_for_block(
    chunk: &mut ChunkColumn,
    dimension: WorldDimension,
    registries: &RegistrySet,
    local_x: u8,
    y: i32,
    local_z: u8,
    block_state_id: i32,
) {
    let column = (local_x, y, local_z);
    for (kind_id, predicate) in [
        (
            VANILLA_HEIGHTMAP_MOTION_BLOCKING_ID,
            HeightmapPredicate::MotionBlocking,
        ),
        (
            VANILLA_HEIGHTMAP_MOTION_BLOCKING_NO_LEAVES_ID,
            HeightmapPredicate::MotionBlockingNoLeaves,
        ),
        (
            VANILLA_HEIGHTMAP_OCEAN_FLOOR_ID,
            HeightmapPredicate::OceanFloor,
        ),
        (
            VANILLA_HEIGHTMAP_WORLD_SURFACE_ID,
            HeightmapPredicate::WorldSurface,
        ),
    ] {
        update_heightmap_for_kind(
            chunk,
            dimension,
            registries,
            column,
            block_state_id,
            kind_id,
            predicate,
        );
    }
}

fn update_heightmap_for_kind(
    chunk: &mut ChunkColumn,
    dimension: WorldDimension,
    registries: &RegistrySet,
    column: (u8, i32, u8),
    block_state_id: i32,
    kind_id: i32,
    predicate: HeightmapPredicate,
) {
    let (local_x, y, local_z) = column;
    let index = heightmap_index(local_x, local_z);
    let Some(bits) = heightmap_bits(dimension) else {
        return;
    };
    let heightmap_index = chunk
        .heightmaps
        .iter()
        .rposition(|map| map.kind_id == kind_id)
        .unwrap_or_else(|| {
            // `LevelChunk` constructs every FULL-stage heightmap before packet data is applied.
            // Materialize the same zero-filled final map on the first local block update when a
            // noncanonical packet omitted it; malformed maps above remain present and are rejected.
            let packed_len = packed_long_len(VANILLA_HEIGHTMAP_ENTRY_COUNT, usize::from(bits));
            chunk.heightmaps.push(HeightmapData {
                kind_id,
                data: vec![0; packed_len],
            });
            chunk.heightmaps.len() - 1
        });
    if !valid_heightmap_data_len(&chunk.heightmaps[heightmap_index], bits) {
        return;
    }

    let Some(first_available) = chunk_heightmap_first_available(chunk, kind_id, dimension, index)
    else {
        return;
    };
    if y <= first_available - 2 {
        return;
    }

    if block_state_matches_heightmap(registries, block_state_id, predicate) {
        if y >= first_available {
            set_heightmap_first_available(
                &mut chunk.heightmaps[heightmap_index],
                dimension,
                bits,
                index,
                y + 1,
            );
        }
    } else if first_available - 1 == y {
        let next_height = ((dimension.min_y)..y)
            .rev()
            .find(|candidate_y| {
                chunk_block_at_matches_heightmap(
                    chunk,
                    dimension,
                    registries,
                    local_x,
                    *candidate_y,
                    local_z,
                    predicate,
                )
            })
            .map(|candidate_y| candidate_y + 1)
            .unwrap_or(dimension.min_y);
        set_heightmap_first_available(
            &mut chunk.heightmaps[heightmap_index],
            dimension,
            bits,
            index,
            next_height,
        );
    }
}

fn heightmap_first_available(
    heightmap: &HeightmapData,
    dimension: WorldDimension,
    index: usize,
) -> Option<i32> {
    let bits = heightmap_bits(dimension)?;
    if !valid_heightmap_data_len(heightmap, bits) {
        return None;
    }
    let raw = read_heightmap_value(&heightmap.data, bits, index)?;
    let raw = i32::try_from(raw).ok()?;
    dimension.min_y.checked_add(raw)
}

fn chunk_block_at_matches_heightmap(
    chunk: &ChunkColumn,
    dimension: WorldDimension,
    registries: &RegistrySet,
    local_x: u8,
    y: i32,
    local_z: u8,
    predicate: HeightmapPredicate,
) -> bool {
    if !dimension.contains_y(y) {
        return false;
    }
    let section_y = y.div_euclid(16);
    let Ok(section_index) = usize::try_from(section_y - dimension.min_section_y()) else {
        return false;
    };
    let Some(section) = chunk.sections.get(section_index) else {
        return false;
    };
    let local_y = y.rem_euclid(16) as u8;
    let block_index = section_block_index(local_x, local_y, local_z);
    let Some(block_value) = section.block_states.value_at(block_index) else {
        return false;
    };
    block_state_matches_heightmap(registries, block_value.global_id, predicate)
}

fn block_state_matches_heightmap(
    registries: &RegistrySet,
    block_state_id: i32,
    predicate: HeightmapPredicate,
) -> bool {
    if let Some((spec, _)) = registries
        .content_registry
        .0
        .block_by_state_id(block_state_id)
    {
        return match predicate {
            HeightmapPredicate::WorldSurface => true,
            HeightmapPredicate::OceanFloor
            | HeightmapPredicate::MotionBlocking
            | HeightmapPredicate::MotionBlockingNoLeaves => spec.full_cube_collision,
        };
    }
    let Some(block_name) =
        bbb_protocol::block_state_types::vanilla_block_state_name(block_state_id)
    else {
        return true;
    };
    match predicate {
        HeightmapPredicate::WorldSurface => !block_name_is_air(block_name),
        HeightmapPredicate::OceanFloor => {
            vanilla_block_state_blocks_motion(block_state_id, block_name)
        }
        HeightmapPredicate::MotionBlocking => {
            vanilla_block_state_blocks_motion(block_state_id, block_name)
                || vanilla_block_state_has_fluid(block_state_id)
        }
        HeightmapPredicate::MotionBlockingNoLeaves => {
            !block_name_is_leaves(block_name)
                && (vanilla_block_state_blocks_motion(block_state_id, block_name)
                    || vanilla_block_state_has_fluid(block_state_id))
        }
    }
}

/// Vanilla `BlockBehaviour.BlockStateBase.blocksMotion` (`BlockBehaviour.java:540-543`).
fn vanilla_block_state_blocks_motion(block_state_id: i32, block_name: &str) -> bool {
    block_name != "minecraft:cobweb"
        && block_name != "minecraft:bamboo_sapling"
        && bbb_protocol::block_state_types::vanilla_block_state_support_facts(block_state_id)
            .is_some_and(|facts| facts.legacy_solid())
}

fn vanilla_block_state_has_fluid(block_state_id: i32) -> bool {
    crate::BlockView::of_state(crate::BlockPos { x: 0, y: 0, z: 0 }, block_state_id)
        .fluid
        .is_some()
}

fn set_heightmap_first_available(
    heightmap: &mut HeightmapData,
    dimension: WorldDimension,
    bits: u8,
    index: usize,
    first_available: i32,
) -> bool {
    let raw = first_available - dimension.min_y;
    let Ok(raw) = u64::try_from(raw) else {
        return false;
    };
    set_heightmap_value(&mut heightmap.data, bits, index, raw)
}

fn valid_heightmap_data_len(heightmap: &HeightmapData, bits: u8) -> bool {
    heightmap.data.len() == packed_long_len(VANILLA_HEIGHTMAP_ENTRY_COUNT, usize::from(bits))
}

pub(super) fn heightmap_index(local_x: u8, local_z: u8) -> usize {
    usize::from(local_x) + usize::from(local_z) * 16
}

fn heightmap_bits(dimension: WorldDimension) -> Option<u8> {
    if dimension.height <= 0 {
        return None;
    }
    let value = u64::try_from(dimension.height).ok()?.checked_add(1)?;
    Some(ceil_log2(value).max(1))
}

fn ceil_log2(value: u64) -> u8 {
    if value <= 1 {
        0
    } else {
        u8::try_from(u64::BITS - (value - 1).leading_zeros()).unwrap_or(u8::MAX)
    }
}

fn read_heightmap_value(packed_data: &[i64], bits_per_entry: u8, index: usize) -> Option<u64> {
    if bits_per_entry == 0 || bits_per_entry > 64 {
        return None;
    }
    let bits = usize::from(bits_per_entry);
    let values_per_long = 64 / bits;
    if values_per_long == 0 {
        return None;
    }
    let cell_index = index / values_per_long;
    let bit_index = (index - cell_index * values_per_long) * bits;
    let cell = *packed_data.get(cell_index)? as u64;
    let mask = if bits == 64 {
        u64::MAX
    } else {
        (1u64 << bits) - 1
    };
    Some((cell >> bit_index) & mask)
}

fn set_heightmap_value(
    packed_data: &mut [i64],
    bits_per_entry: u8,
    index: usize,
    value: u64,
) -> bool {
    if bits_per_entry == 0 || bits_per_entry > 64 {
        return false;
    }
    let bits = usize::from(bits_per_entry);
    let values_per_long = 64 / bits;
    if values_per_long == 0 {
        return false;
    }
    let cell_index = index / values_per_long;
    let bit_index = (index - cell_index * values_per_long) * bits;
    let Some(cell) = packed_data.get_mut(cell_index) else {
        return false;
    };
    let mask = if bits == 64 {
        u64::MAX
    } else {
        (1u64 << bits) - 1
    };
    if value & !mask != 0 {
        return false;
    }
    let raw = *cell as u64;
    *cell = ((raw & !(mask << bit_index)) | (value << bit_index)) as i64;
    true
}

fn is_vanilla_final_heightmap(kind_id: i32) -> bool {
    vanilla_heightmap_type(kind_id).is_some_and(|entry| entry.usage != HeightmapUsage::Worldgen)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ChunkSection, ChunkState, PaletteDomain, PaletteKind, PalettedContainerData};
    use std::collections::BTreeMap;

    fn single_section_chunk() -> ChunkColumn {
        let air = crate::vanilla_air_block_state_id();
        ChunkColumn {
            pos: ChunkPos { x: 0, z: 0 },
            state: ChunkState::Decoded,
            sections: vec![std::sync::Arc::new(ChunkSection {
                non_empty_block_count: 0,
                fluid_count: 0,
                block_states: PalettedContainerData {
                    domain: PaletteDomain::BlockStates,
                    bits_per_entry: 0,
                    palette_kind: PaletteKind::SingleValue,
                    palette_global_ids: vec![air],
                    packed_data: Vec::new(),
                    entry_count: 4096,
                },
                biomes: PalettedContainerData {
                    domain: PaletteDomain::Biomes,
                    bits_per_entry: 0,
                    palette_kind: PaletteKind::SingleValue,
                    palette_global_ids: vec![0],
                    packed_data: Vec::new(),
                    entry_count: 64,
                },
            })],
            heightmaps: Vec::new(),
            block_entities: std::sync::Arc::default(),
            light: crate::LightData::default(),
        }
    }

    #[test]
    fn world_surface_updates_on_place_and_break_and_cobweb_excludes_motion_blocking() {
        let mut world = WorldStore::new();
        world.dimension = WorldDimension {
            min_y: 0,
            height: 16,
        };
        world.insert_decoded_chunk(single_section_chunk());

        let empty = BTreeMap::new();
        let air = crate::vanilla_air_block_state_id();
        let stone = crate::vanilla_block_state_id("minecraft:stone", &empty).unwrap();
        let glass = crate::vanilla_block_state_id("minecraft:red_stained_glass", &empty).unwrap();
        let cobweb = crate::vanilla_block_state_id("minecraft:cobweb", &empty).unwrap();
        let update = |y: i32, block_state_id: i32| bbb_protocol::packets::BlockUpdate {
            pos: bbb_protocol::packets::BlockPos { x: 1, y, z: 3 },
            block_state_id,
        };

        assert!(world.apply_block_update(update(2, stone)));
        let sampler = world
            .chunk_heightmap_sampler(ChunkPos { x: 0, z: 0 })
            .unwrap();
        assert_eq!(
            sampler.first_available(VANILLA_HEIGHTMAP_WORLD_SURFACE_ID, 1, 3),
            Some(3)
        );
        assert_eq!(
            sampler.first_available(VANILLA_HEIGHTMAP_MOTION_BLOCKING_ID, 1, 3),
            Some(3)
        );

        // Placing stained glass above original surface raises WORLD_SURFACE (F-317).
        assert!(world.apply_block_update(update(10, glass)));
        let sampler = world
            .chunk_heightmap_sampler(ChunkPos { x: 0, z: 0 })
            .unwrap();
        assert_eq!(
            sampler.first_available(VANILLA_HEIGHTMAP_WORLD_SURFACE_ID, 1, 3),
            Some(11)
        );

        // Breaking stained glass rescans WORLD_SURFACE downward to stone.
        assert!(world.apply_block_update(update(10, air)));
        let sampler = world
            .chunk_heightmap_sampler(ChunkPos { x: 0, z: 0 })
            .unwrap();
        assert_eq!(
            sampler.first_available(VANILLA_HEIGHTMAP_WORLD_SURFACE_ID, 1, 3),
            Some(3)
        );

        // Placing cobweb above stone raises WORLD_SURFACE but NOT MOTION_BLOCKING (F-355).
        assert!(world.apply_block_update(update(12, cobweb)));
        let sampler = world
            .chunk_heightmap_sampler(ChunkPos { x: 0, z: 0 })
            .unwrap();
        assert_eq!(
            sampler.first_available(VANILLA_HEIGHTMAP_WORLD_SURFACE_ID, 1, 3),
            Some(13)
        );
        assert_eq!(
            sampler.first_available(VANILLA_HEIGHTMAP_MOTION_BLOCKING_ID, 1, 3),
            Some(3)
        );
    }
}
