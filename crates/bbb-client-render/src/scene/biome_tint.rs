use crate::terrain::TerrainTint;
use bbb_client_assets::{BiomeColorProfile, BiomeTemperatureModifier, GrassColorModifier};
use bbb_protocol::packets::BlockPos;
use bbb_protocol::packets::BlockPos as BlockRenderPosition;

const SWAMP_GRASS_DARK: [u8; 3] = [0x4c, 0x76, 0x3c];
const SWAMP_GRASS_LIGHT: [u8; 3] = [0x6a, 0x70, 0x39];

pub(crate) fn terrain_tint_from_rgb(rgb: [u8; 3]) -> TerrainTint {
    TerrainTint::from_rgb_u8(rgb[0], rgb[1], rgb[2])
}

pub(crate) fn biome_colormap_climate(profile: Option<&BiomeColorProfile>) -> (f32, f32) {
    profile
        .map(|profile| {
            (
                profile.temperature.clamp(0.0, 1.0),
                profile.downfall.clamp(0.0, 1.0),
            )
        })
        .unwrap_or((0.5, 1.0))
}

pub(crate) fn apply_grass_color_modifier(
    modifier: GrassColorModifier,
    base: [u8; 3],
    position: Option<BlockRenderPosition>,
) -> [u8; 3] {
    match modifier {
        GrassColorModifier::None => base,
        GrassColorModifier::DarkForest => {
            let base = rgb_to_u24(base);
            u24_to_rgb(((base & 0xfe_fe_fe) + 0x28_34_0a) >> 1)
        }
        GrassColorModifier::Swamp => {
            let position = position.unwrap_or(BlockRenderPosition { x: 0, y: 0, z: 0 });
            if bbb_registry_codec::biome_climate::biome_info_noise(
                position.x as f64,
                position.z as f64,
            ) < -0.1
            {
                SWAMP_GRASS_DARK
            } else {
                SWAMP_GRASS_LIGHT
            }
        }
    }
}

/// Pack-profile adapter over the shared vanilla climate stack; renderer
/// callers keep passing `bbb_client_assets::BiomeTemperatureModifier` from texture
/// state while the noise transcription lives in `bbb_registry_codec::biome_climate`.
pub fn biome_height_adjusted_temperature(
    base_temperature: f32,
    temperature_modifier: BiomeTemperatureModifier,
    pos: BlockPos,
    sea_level: i32,
) -> f32 {
    let modifier = match temperature_modifier {
        BiomeTemperatureModifier::None => {
            bbb_registry_codec::biome_climate::TemperatureModifier::None
        }
        BiomeTemperatureModifier::Frozen => {
            bbb_registry_codec::biome_climate::TemperatureModifier::Frozen
        }
    };
    bbb_registry_codec::biome_climate::height_adjusted_temperature(
        base_temperature,
        modifier,
        pos.x,
        pos.y,
        pos.z,
        sea_level,
    )
}

fn rgb_to_u24(rgb: [u8; 3]) -> u32 {
    u32::from(rgb[0]) << 16 | u32::from(rgb[1]) << 8 | u32::from(rgb[2])
}

fn u24_to_rgb(value: u32) -> [u8; 3] {
    [
        ((value >> 16) & 0xff) as u8,
        ((value >> 8) & 0xff) as u8,
        (value & 0xff) as u8,
    ]
}

pub(crate) fn is_grass_tinted_block(block_name: &str) -> bool {
    matches!(
        block_name,
        "minecraft:grass_block"
            | "minecraft:short_grass"
            | "minecraft:tall_grass"
            | "minecraft:fern"
            | "minecraft:large_fern"
            | "minecraft:potted_fern"
            | "minecraft:bush"
            | "minecraft:pink_petals"
            | "minecraft:wildflowers"
            | "minecraft:sugar_cane"
    )
}

pub fn is_foliage_tinted_block(block_name: &str) -> bool {
    matches!(
        block_name,
        "minecraft:oak_leaves"
            | "minecraft:jungle_leaves"
            | "minecraft:acacia_leaves"
            | "minecraft:dark_oak_leaves"
            | "minecraft:mangrove_leaves"
            | "minecraft:vine"
    )
}

pub(crate) fn is_dry_foliage_tinted_block(block_name: &str) -> bool {
    matches!(block_name, "minecraft:leaf_litter")
}

/// Whether `block_tint` routes this block to a biome `ColorResolver`
/// (grass / foliage / dry-foliage / water) whose colour vanilla averages over
/// the `biomeBlendRadius` window. Spruce/birch leaves are excluded because
/// vanilla gives them a constant (`FoliageColor.FOLIAGE_EVERGREEN` /
/// `FOLIAGE_BIRCH`) that never goes through a resolver, so it is not blended.
pub(crate) fn block_wants_biome_blend(block_name: &str, has_water_fluid: bool) -> bool {
    has_water_fluid
        || matches!(block_name, "minecraft:water" | "minecraft:water_cauldron")
        || is_dry_foliage_tinted_block(block_name)
        || is_foliage_tinted_block(block_name)
        || is_grass_tinted_block(block_name)
}

/// Vanilla `Options.biomeBlendRadius` default (`Options.java`: `IntRange(0, 7)`
/// default `2`), producing a `5x5 = 25`-column blend window.
pub const BIOME_BLEND_RADIUS: i32 = 2;
pub const BIOME_BLEND_DIAMETER: i32 = BIOME_BLEND_RADIUS * 2 + 1;
pub const BIOME_BLEND_SAMPLES: usize = (BIOME_BLEND_DIAMETER * BIOME_BLEND_DIAMETER) as usize;
const MAX_BIOME_BLEND_RADIUS: i32 = 7;
const MAX_BIOME_BLEND_DIAMETER: i32 = MAX_BIOME_BLEND_RADIUS * 2 + 1;
const MAX_BIOME_BLEND_SAMPLES: usize =
    (MAX_BIOME_BLEND_DIAMETER * MAX_BIOME_BLEND_DIAMETER) as usize;

pub fn build_biome_blend(
    center: BlockRenderPosition,
    radius: u32,
    mut sample: impl FnMut(BlockRenderPosition) -> Option<i32>,
) -> BiomeBlend {
    let radius = (radius as i32).clamp(0, MAX_BIOME_BLEND_RADIUS);
    let diameter = radius * 2 + 1;
    let mut samples = [None; MAX_BIOME_BLEND_SAMPLES];
    for row in 0..diameter {
        for col in 0..diameter {
            let index = (row * diameter + col) as usize;
            samples[index] = sample(BlockRenderPosition {
                x: center.x - radius + col,
                y: center.y,
                z: center.z - radius + row,
            });
        }
    }
    BiomeBlend {
        center,
        radius,
        sample_count: (diameter * diameter) as usize,
        samples,
    }
}

/// The biome-id window used to average biome tint colours across the
/// `biomeBlendRadius` neighbourhood, mirroring vanilla
/// `ClientLevel.calculateBlockTint`. Sampling happens only in the x/z plane at
/// the cell's own y (vanilla's `Cursor3D` fixes `y` to `pos.getY()`);
/// `samples[row * D + col]` is the biome id at
/// `(center.x - r + col, center.y, center.z - r + row)`, and `None` marks a
/// column whose chunk is not loaded — an honestly-truncated window edge that is
/// dropped from the average rather than fabricated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BiomeBlend {
    center: BlockRenderPosition,
    radius: i32,
    sample_count: usize,
    samples: [Option<i32>; MAX_BIOME_BLEND_SAMPLES],
}

impl BiomeBlend {
    #[cfg(test)]
    pub(crate) fn new(
        center: BlockRenderPosition,
        samples: [Option<i32>; BIOME_BLEND_SAMPLES],
    ) -> Self {
        let mut retained = [None; MAX_BIOME_BLEND_SAMPLES];
        retained[..BIOME_BLEND_SAMPLES].copy_from_slice(&samples);
        Self {
            center,
            radius: BIOME_BLEND_RADIUS,
            sample_count: BIOME_BLEND_SAMPLES,
            samples: retained,
        }
    }

    pub fn center_biome_id(&self) -> Option<i32> {
        self.samples[self.sample_count / 2]
    }

    /// Iterates the window as `(biome_id, sample_position)` pairs. Each
    /// `sample_position` carries that column's own x/z, which the swamp grass
    /// modifier needs because vanilla applies it per sample inside
    /// `Biome::getGrassColor(x, z)` before the colours are averaged.
    pub(crate) fn samples(&self) -> impl Iterator<Item = (Option<i32>, BlockRenderPosition)> + '_ {
        let diameter = self.radius * 2 + 1;
        let base_x = self.center.x - self.radius;
        let base_z = self.center.z - self.radius;
        let y = self.center.y;
        self.samples[..self.sample_count]
            .iter()
            .enumerate()
            .map(move |(index, biome)| {
                let col = (index as i32) % diameter;
                let row = (index as i32) / diameter;
                (
                    *biome,
                    BlockRenderPosition {
                        x: base_x + col,
                        y,
                        z: base_z + row,
                    },
                )
            })
    }
}

/// Biome-blended color resolver channels that only vary by XZ column within a 4-block Y quart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum BiomeTintChannel {
    Grass = 0,
    Foliage = 1,
    DryFoliage = 2,
    Water = 3,
}

impl BiomeTintChannel {
    const COUNT: usize = 4;
}

pub(crate) trait BiomeTintResolver {
    fn is_quart_constant(&self, channel: BiomeTintChannel, biome_id: Option<i32>) -> bool;
    fn resolve_rgb(
        &self,
        channel: BiomeTintChannel,
        biome_id: Option<i32>,
        position: Option<BlockRenderPosition>,
    ) -> [u8; 3];
}

// Vanilla `LinearCongruentialGenerator.next` (`LinearCongruentialGenerator.java:4-10`).
#[inline]
fn lcg_next(rval: i64, salt: i64) -> i64 {
    rval.wrapping_mul(
        rval.wrapping_mul(6364136223846793005_i64)
            .wrapping_add(1442695040888963407_i64),
    )
    .wrapping_add(salt)
}

// Vanilla `BiomeManager.getFiddle` (`BiomeManager.java:103-106`).
#[inline]
fn biome_fiddle(rval: i64) -> f64 {
    let uniform = (rval >> 24).rem_euclid(1024) as f64 / 1024.0;
    (uniform - 0.5) * 0.9
}

// Vanilla `BiomeManager.getFiddledDistance` (`BiomeManager.java:85-101`).
#[inline]
fn fiddled_distance(
    seed: i64,
    qx: i32,
    qy: i32,
    qz: i32,
    dx: f64,
    dy: f64,
    dz: f64,
) -> f64 {
    let mut rval = seed;
    rval = lcg_next(rval, i64::from(qx));
    rval = lcg_next(rval, i64::from(qy));
    rval = lcg_next(rval, i64::from(qz));
    rval = lcg_next(rval, i64::from(qx));
    rval = lcg_next(rval, i64::from(qy));
    rval = lcg_next(rval, i64::from(qz));
    let fx = biome_fiddle(rval);
    rval = lcg_next(rval, seed);
    let fy = biome_fiddle(rval);
    rval = lcg_next(rval, seed);
    let fz = biome_fiddle(rval);
    let rx = dx + fx;
    let ry = dy + fy;
    let rz = dz + fz;
    rz * rz + ry * ry + rx * rx
}

/// Vanilla `BiomeManager.getBiome` (`BiomeManager.java:31-65`) Voronoi quart selection.
pub(crate) fn fuzzy_biome_quart(seed: i64, x: i32, y: i32, z: i32) -> [i32; 3] {
    let abs_x = x.wrapping_sub(2);
    let abs_y = y.wrapping_sub(2);
    let abs_z = z.wrapping_sub(2);
    let parent_x = abs_x >> 2;
    let parent_y = abs_y >> 2;
    let parent_z = abs_z >> 2;
    let fract_x = f64::from(abs_x & 3) / 4.0;
    let fract_y = f64::from(abs_y & 3) / 4.0;
    let fract_z = f64::from(abs_z & 3) / 4.0;
    let mut min_i = 0_u8;
    let mut min_dist = f64::INFINITY;
    for i in 0..8_u8 {
        let x_even = (i & 4) == 0;
        let y_even = (i & 2) == 0;
        let z_even = (i & 1) == 0;
        let corner_x = if x_even {
            parent_x
        } else {
            parent_x.wrapping_add(1)
        };
        let corner_y = if y_even {
            parent_y
        } else {
            parent_y.wrapping_add(1)
        };
        let corner_z = if z_even {
            parent_z
        } else {
            parent_z.wrapping_add(1)
        };
        let dist_x = if x_even { fract_x } else { fract_x - 1.0 };
        let dist_y = if y_even { fract_y } else { fract_y - 1.0 };
        let dist_z = if z_even { fract_z } else { fract_z - 1.0 };
        let next = fiddled_distance(seed, corner_x, corner_y, corner_z, dist_x, dist_y, dist_z);
        if min_dist > next {
            min_i = i;
            min_dist = next;
        }
    }
    [
        if (min_i & 4) == 0 {
            parent_x
        } else {
            parent_x.wrapping_add(1)
        },
        if (min_i & 2) == 0 {
            parent_y
        } else {
            parent_y.wrapping_add(1)
        },
        if (min_i & 1) == 0 {
            parent_z
        } else {
            parent_z.wrapping_add(1)
        },
    ]
}

const QUART_XZ_OFFSET: i32 = 3;
const QUART_XZ_SIZE: usize = 10;
const QUART_Y_OFFSET: i32 = 1;
const QUART_Y_SIZE: usize = 6;
const SECTION_PLANE_COUNT: usize = 16 * BiomeTintChannel::COUNT;

/// Reusable per-section 2D prefix-sum cache for biome-blended terrain tints.
///
/// Each Y-layer (`local_y in 0..16`) and tint channel lazily builds a
/// `(16 + 2r + 1)^2` summed-area table of `[r, g, b, valid_count]` on first use,
/// using Vanilla `BiomeManager.getBiome` Voronoi selection over a cached
/// `10 x 6 x 10` noise-biome quart neighborhood.
pub(crate) struct SectionBiomeTintCache {
    base_x: i32,
    base_y: i32,
    base_z: i32,
    base_qx: i32,
    base_qy: i32,
    base_qz: i32,
    biome_zoom_seed: i64,
    radius: usize,
    quart_mask: u8,
    built_mask: u64,
    quart_biomes: [[Option<i32>; QUART_XZ_SIZE * QUART_XZ_SIZE]; QUART_Y_SIZE],
    planes: Box<[Vec<[u32; 4]>; SECTION_PLANE_COUNT]>,
}

impl Default for SectionBiomeTintCache {
    fn default() -> Self {
        Self {
            base_x: 0,
            base_y: 0,
            base_z: 0,
            base_qx: 0,
            base_qy: 0,
            base_qz: 0,
            biome_zoom_seed: 0,
            radius: 0,
            quart_mask: 0,
            built_mask: 0,
            quart_biomes: [[None; QUART_XZ_SIZE * QUART_XZ_SIZE]; QUART_Y_SIZE],
            planes: Box::new(std::array::from_fn(|_| Vec::new())),
        }
    }
}

impl SectionBiomeTintCache {
    pub(crate) fn begin_section(
        &mut self,
        chunk_x: i32,
        section_y: i32,
        chunk_z: i32,
        biome_zoom_seed: i64,
        blend_radius: u32,
    ) {
        self.base_x = chunk_x.wrapping_mul(16);
        self.base_y = section_y.wrapping_mul(16);
        self.base_z = chunk_z.wrapping_mul(16);
        self.base_qx = chunk_x.wrapping_mul(4);
        self.base_qy = section_y.wrapping_mul(4);
        self.base_qz = chunk_z.wrapping_mul(4);
        self.biome_zoom_seed = biome_zoom_seed;
        self.radius = (blend_radius as usize).min(MAX_BIOME_BLEND_RADIUS as usize);
        self.quart_mask = 0;
        self.built_mask = 0;
    }

    pub(crate) fn resolve_biome(
        &mut self,
        local_x: usize,
        local_y: usize,
        local_z: usize,
        sample_noise_biome: &dyn Fn(i32, i32, i32) -> Option<i32>,
    ) -> Option<i32> {
        debug_assert!(local_x < 16 && local_y < 16 && local_z < 16);
        let qy0 = (((local_y as i32 - 2) >> 2) + QUART_Y_OFFSET) as usize;
        self.ensure_quart_slice(qy0, sample_noise_biome);
        self.ensure_quart_slice(qy0 + 1, sample_noise_biome);
        let px = (((local_x as i32 - 2) >> 2) + QUART_XZ_OFFSET) as usize;
        let pz = (((local_z as i32 - 2) >> 2) + QUART_XZ_OFFSET) as usize;
        let world_x = self.base_x.wrapping_add(local_x as i32);
        let world_y = self.base_y.wrapping_add(local_y as i32);
        let world_z = self.base_z.wrapping_add(local_z as i32);
        self.biome_from_cached_quarts(world_x, world_y, world_z, px, qy0, pz)
    }

    pub(crate) fn resolve_blended_tint(
        &mut self,
        local_cell: [usize; 3],
        channel: BiomeTintChannel,
        center_position: BlockRenderPosition,
        sample_noise_biome: &dyn Fn(i32, i32, i32) -> Option<i32>,
        resolver: &impl BiomeTintResolver,
    ) -> TerrainTint {
        let [local_x, local_y, local_z] = local_cell;
        debug_assert!(local_x < 16 && local_y < 16 && local_z < 16);
        let bit = local_y * BiomeTintChannel::COUNT + channel as usize;
        let r = self.radius;
        let stride = 16 + 2 * r + 1;
        if (self.built_mask & (1u64 << bit)) == 0 {
            let qy0 = (((local_y as i32 - 2) >> 2) + QUART_Y_OFFSET) as usize;
            self.ensure_quart_slice(qy0, sample_noise_biome);
            self.ensure_quart_slice(qy0 + 1, sample_noise_biome);
            self.build_plane(local_y, qy0, bit, channel, resolver);
        }
        let plane = &self.planes[bit];
        let diameter = 2 * r + 1;
        let x1 = local_x;
        let z1 = local_z;
        let x2 = local_x + diameter;
        let z2 = local_z + diameter;
        let p00 = plane[z1 * stride + x1];
        let p01 = plane[z1 * stride + x2];
        let p10 = plane[z2 * stride + x1];
        let p11 = plane[z2 * stride + x2];
        let count = (p11[3] + p00[3]) - (p10[3] + p01[3]);
        if count == 0 {
            return terrain_tint_from_rgb(resolver.resolve_rgb(
                channel,
                None,
                Some(center_position),
            ));
        }
        let red = ((p11[0] + p00[0]) - (p10[0] + p01[0])) / count;
        let green = ((p11[1] + p00[1]) - (p10[1] + p01[1])) / count;
        let blue = ((p11[2] + p00[2]) - (p10[2] + p01[2])) / count;
        TerrainTint::from_rgb_u8(red as u8, green as u8, blue as u8)
    }

    #[inline(never)]
    fn ensure_quart_slice(
        &mut self,
        qy_idx: usize,
        sample_noise_biome: &dyn Fn(i32, i32, i32) -> Option<i32>,
    ) {
        if (self.quart_mask & (1 << qy_idx)) != 0 {
            return;
        }
        let r = self.radius as i32;
        let min_q = (((-r - 2) >> 2) + QUART_XZ_OFFSET) as usize;
        let max_q = (((13 + r) >> 2) + 1 + QUART_XZ_OFFSET) as usize;
        let quart_y = self.base_qy.wrapping_add(qy_idx as i32 - QUART_Y_OFFSET);
        let quarts = &mut self.quart_biomes[qy_idx];
        for qz_idx in min_q..=max_q {
            let quart_z = self.base_qz.wrapping_add(qz_idx as i32 - QUART_XZ_OFFSET);
            let row_base = qz_idx * QUART_XZ_SIZE;
            for qx_idx in min_q..=max_q {
                let quart_x = self.base_qx.wrapping_add(qx_idx as i32 - QUART_XZ_OFFSET);
                quarts[row_base + qx_idx] = sample_noise_biome(quart_x, quart_y, quart_z);
            }
        }
        self.quart_mask |= 1 << qy_idx;
    }

    #[inline]
    fn uniform_cube_biome(&self, px: usize, qy0: usize, pz: usize) -> Option<Option<i32>> {
        let s0 = &self.quart_biomes[qy0];
        let s1 = &self.quart_biomes[qy0 + 1];
        let r0 = pz * QUART_XZ_SIZE + px;
        let r1 = r0 + QUART_XZ_SIZE;
        let b = s0[r0];
        if s0[r0 + 1] == b
            && s0[r1] == b
            && s0[r1 + 1] == b
            && s1[r0] == b
            && s1[r0 + 1] == b
            && s1[r1] == b
            && s1[r1 + 1] == b
        {
            Some(b)
        } else {
            None
        }
    }

    #[inline]
    fn biome_from_cached_quarts(
        &self,
        world_x: i32,
        world_y: i32,
        world_z: i32,
        px: usize,
        qy0: usize,
        pz: usize,
    ) -> Option<i32> {
        if let Some(uniform) = self.uniform_cube_biome(px, qy0, pz) {
            return uniform;
        }
        let [cx, cy, cz] = fuzzy_biome_quart(self.biome_zoom_seed, world_x, world_y, world_z);
        let qx_idx = (cx.wrapping_sub(self.base_qx) + QUART_XZ_OFFSET) as usize;
        let qy_idx = (cy.wrapping_sub(self.base_qy) + QUART_Y_OFFSET) as usize;
        let qz_idx = (cz.wrapping_sub(self.base_qz) + QUART_XZ_OFFSET) as usize;
        self.quart_biomes[qy_idx][qz_idx * QUART_XZ_SIZE + qx_idx]
    }

    #[inline(never)]
    fn build_plane(
        &mut self,
        local_y: usize,
        qy0: usize,
        plane_index: usize,
        channel: BiomeTintChannel,
        resolver: &impl BiomeTintResolver,
    ) {
        let r = self.radius;
        let r_i32 = r as i32;
        let grid = 16 + 2 * r;
        let stride = grid + 1;
        let min_p = (((-r_i32 - 2) >> 2) + QUART_XZ_OFFSET) as usize;
        let max_p = (((13 + r_i32) >> 2) + QUART_XZ_OFFSET) as usize;

        // When all 8 surrounding noise-biome quarts agree (true for almost every interior block),
        // skip `fuzzy_biome_quart`, and for non-swamp biomes resolve RGB once per parent cube.
        let mut cube_values = [None; 9 * 9];
        for pz in min_p..=max_p {
            for px in min_p..=max_p {
                let Some(uniform_biome) = self.uniform_cube_biome(px, qy0, pz) else {
                    continue;
                };
                let ci = pz * 9 + px;
                let Some(biome) = uniform_biome else {
                    cube_values[ci] = Some([0u32; 4]);
                    continue;
                };
                if resolver.is_quart_constant(channel, Some(biome)) {
                    let rgb = resolver.resolve_rgb(channel, Some(biome), None);
                    cube_values[ci] =
                        Some([u32::from(rgb[0]), u32::from(rgb[1]), u32::from(rgb[2]), 1]);
                }
            }
        }

        let world_x0 = self.base_x.wrapping_sub(r_i32);
        let world_y = self.base_y.wrapping_add(local_y as i32);
        let world_z0 = self.base_z.wrapping_sub(r_i32);
        let base_qx = self.base_qx;
        let base_qy = self.base_qy;
        let base_qz = self.base_qz;
        let seed = self.biome_zoom_seed;
        let quart_biomes = &self.quart_biomes;

        let plane = &mut self.planes[plane_index];
        plane.resize(stride * stride, [0; 4]);
        plane[..stride].fill([0; 4]);

        for gz in 0..grid {
            let pz = (((gz as i32 - r_i32 - 2) >> 2) + QUART_XZ_OFFSET) as usize;
            let world_z = world_z0.wrapping_add(gz as i32);
            let row_base = (gz + 1) * stride;
            let prev_row_base = gz * stride;
            plane[row_base] = [0; 4];
            let mut row_acc = [0u32; 4];
            for gx in 0..grid {
                let px = (((gx as i32 - r_i32 - 2) >> 2) + QUART_XZ_OFFSET) as usize;
                let ci = pz * 9 + px;
                let cell_val = match cube_values[ci] {
                    Some(val) => val,
                    None => {
                        let world_x = world_x0.wrapping_add(gx as i32);
                        let biome = {
                            let s0 = &quart_biomes[qy0];
                            let s1 = &quart_biomes[qy0 + 1];
                            let r0 = pz * QUART_XZ_SIZE + px;
                            let r1 = r0 + QUART_XZ_SIZE;
                            let b = s0[r0];
                            if s0[r0 + 1] == b
                                && s0[r1] == b
                                && s0[r1 + 1] == b
                                && s1[r0] == b
                                && s1[r0 + 1] == b
                                && s1[r1] == b
                                && s1[r1 + 1] == b
                            {
                                b
                            } else {
                                let [cx, cy, cz] =
                                    fuzzy_biome_quart(seed, world_x, world_y, world_z);
                                let qx_idx =
                                    (cx.wrapping_sub(base_qx) + QUART_XZ_OFFSET) as usize;
                                let qy_idx =
                                    (cy.wrapping_sub(base_qy) + QUART_Y_OFFSET) as usize;
                                let qz_idx =
                                    (cz.wrapping_sub(base_qz) + QUART_XZ_OFFSET) as usize;
                                quart_biomes[qy_idx][qz_idx * QUART_XZ_SIZE + qx_idx]
                            }
                        };
                        match biome {
                            Some(b) => {
                                let rgb = resolver.resolve_rgb(
                                    channel,
                                    Some(b),
                                    Some(BlockRenderPosition {
                                        x: world_x,
                                        y: world_y,
                                        z: world_z,
                                    }),
                                );
                                [u32::from(rgb[0]), u32::from(rgb[1]), u32::from(rgb[2]), 1]
                            }
                            None => [0u32; 4],
                        }
                    }
                };
                row_acc[0] += cell_val[0];
                row_acc[1] += cell_val[1];
                row_acc[2] += cell_val[2];
                row_acc[3] += cell_val[3];
                let above = plane[prev_row_base + gx + 1];
                plane[row_base + gx + 1] = [
                    above[0] + row_acc[0],
                    above[1] + row_acc[1],
                    above[2] + row_acc[2],
                    above[3] + row_acc[3],
                ];
            }
        }
        self.built_mask |= 1u64 << plane_index;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured_biome_blend_radius_controls_window_geometry() {
        let center = BlockRenderPosition {
            x: 10,
            y: 64,
            z: 20,
        };
        let radius_zero = build_biome_blend(center, 0, |pos| Some(pos.x + pos.z));
        assert_eq!(radius_zero.center_biome_id(), Some(30));
        assert_eq!(radius_zero.samples().count(), 1);

        let radius_one = build_biome_blend(center, 1, |pos| Some(pos.x + pos.z));
        let samples = radius_one.samples().collect::<Vec<_>>();
        assert_eq!(samples.len(), 9);
        assert_eq!(
            samples.first().unwrap().1,
            BlockRenderPosition { x: 9, y: 64, z: 19 }
        );
        assert_eq!(
            samples.last().unwrap().1,
            BlockRenderPosition {
                x: 11,
                y: 64,
                z: 21
            }
        );
        assert_eq!(radius_one.center_biome_id(), Some(30));

        let radius_seven = build_biome_blend(center, 7, |_| None);
        assert_eq!(radius_seven.samples().count(), 225);
    }

    #[test]
    fn pack_modifier_adapter_matches_world_climate_frozen_branch() {
        assert_eq!(
            biome_height_adjusted_temperature(
                0.0,
                BiomeTemperatureModifier::Frozen,
                BlockPos { x: 0, y: 64, z: 0 },
                63,
            ),
            0.2
        );
    }

    #[test]
    fn swamp_grass_modifier_uses_biome_info_noise() {
        assert_eq!(
            apply_grass_color_modifier(
                GrassColorModifier::Swamp,
                [1, 2, 3],
                Some(BlockRenderPosition { x: 0, y: 0, z: 0 })
            ),
            SWAMP_GRASS_LIGHT
        );
        assert_eq!(
            apply_grass_color_modifier(
                GrassColorModifier::Swamp,
                [1, 2, 3],
                Some(BlockRenderPosition {
                    x: -496,
                    y: 0,
                    z: -512,
                })
            ),
            SWAMP_GRASS_DARK
        );
    }

    #[test]
    fn block_color_memberships_follow_vanilla_registrations() {
        for block_name in [
            "minecraft:grass_block",
            "minecraft:pink_petals",
            "minecraft:wildflowers",
            "minecraft:sugar_cane",
        ] {
            assert!(is_grass_tinted_block(block_name), "{block_name}");
        }
        assert!(is_foliage_tinted_block("minecraft:vine"));
        assert!(!is_grass_tinted_block("minecraft:vine"));
        for block_name in [
            "minecraft:cave_vines",
            "minecraft:weeping_vines",
            "minecraft:twisting_vines",
            "minecraft:divine_block",
            "example:vine",
        ] {
            assert!(!is_grass_tinted_block(block_name), "{block_name}");
            assert!(!is_foliage_tinted_block(block_name), "{block_name}");
        }
    }

    struct MockTintResolver;

    impl BiomeTintResolver for MockTintResolver {
        fn is_quart_constant(&self, channel: BiomeTintChannel, biome_id: Option<i32>) -> bool {
            !(matches!(channel, BiomeTintChannel::Grass) && biome_id == Some(9))
        }

        fn resolve_rgb(
            &self,
            channel: BiomeTintChannel,
            biome_id: Option<i32>,
            position: Option<BlockRenderPosition>,
        ) -> [u8; 3] {
            match (channel, biome_id) {
                (BiomeTintChannel::Grass, Some(9)) => {
                    apply_grass_color_modifier(GrassColorModifier::Swamp, [0, 0, 0], position)
                }
                (BiomeTintChannel::Grass, Some(id)) => [
                    ((id * 37) & 0xff) as u8,
                    ((id * 73 + 19) & 0xff) as u8,
                    ((id * 113 + 7) & 0xff) as u8,
                ],
                (BiomeTintChannel::Foliage, Some(id)) => [
                    ((id * 19 + 40) & 0xff) as u8,
                    ((id * 59 + 80) & 0xff) as u8,
                    ((id * 97 + 12) & 0xff) as u8,
                ],
                (BiomeTintChannel::DryFoliage, Some(id)) => [((id * 13) & 0xff) as u8, 80, 45],
                (BiomeTintChannel::Water, Some(id)) => [30, 100, ((id * 29 + 140) & 0xff) as u8],
                (_, None) => [0x91, 0xbd, 0x59],
            }
        }
    }

    #[test]
    fn section_prefix_cache_matches_build_biome_blend_across_radii_and_swamp_edges() {
        let resolver = MockTintResolver;
        let sample_noise_biome = |qx: i32, qy: i32, qz: i32| -> Option<i32> {
            // Leave far east/south edges unloaded (`None`) and place Swamp (`9`) near the middle.
            if qx >= 6 || qz < -5 {
                return None;
            }
            Some(match (qx + qz * 3 + qy).rem_euclid(5) {
                0 => 9,
                v => v + 1,
            })
        };
        let seed = 0x517cc1b727220a95_i64;
        let sample_pos_biome = |p: BlockRenderPosition| {
            let [qx, qy, qz] = fuzzy_biome_quart(seed, p.x, p.y, p.z);
            sample_noise_biome(qx, qy, qz)
        };

        for radius in [0_u32, 2, 7] {
            for (chunk_x, chunk_z) in [(1, -1), (0, 0)] {
                let mut cache = SectionBiomeTintCache::default();
                cache.begin_section(chunk_x, 4, chunk_z, seed, radius);
                for local_y in [0_usize, 1, 2, 7, 14, 15] {
                    for channel in [
                        BiomeTintChannel::Grass,
                        BiomeTintChannel::Foliage,
                        BiomeTintChannel::DryFoliage,
                        BiomeTintChannel::Water,
                    ] {
                        for local_z in 0..16 {
                            for local_x in 0..16 {
                                let pos = BlockRenderPosition {
                                    x: chunk_x * 16 + local_x as i32,
                                    y: 64 + local_y as i32,
                                    z: chunk_z * 16 + local_z as i32,
                                };
                                assert_eq!(
                                    cache.resolve_biome(
                                        local_x,
                                        local_y,
                                        local_z,
                                        &sample_noise_biome
                                    ),
                                    sample_pos_biome(pos)
                                );
                                let actual = cache.resolve_blended_tint(
                                    [local_x, local_y, local_z],
                                    channel,
                                    pos,
                                    &sample_noise_biome,
                                    &resolver,
                                );
                                let blend = build_biome_blend(pos, radius, sample_pos_biome);
                                let mut sum = [0u32; 3];
                                let mut count = 0u32;
                                for (b, sample_pos) in blend.samples() {
                                    if let Some(b) = b {
                                        let rgb = resolver.resolve_rgb(
                                            channel,
                                            Some(b),
                                            Some(sample_pos),
                                        );
                                        sum[0] += u32::from(rgb[0]);
                                        sum[1] += u32::from(rgb[1]);
                                        sum[2] += u32::from(rgb[2]);
                                        count += 1;
                                    }
                                }
                                let expected = match std::num::NonZeroU32::new(count) {
                                    None => terrain_tint_from_rgb(resolver.resolve_rgb(
                                        channel,
                                        None,
                                        Some(pos),
                                    )),
                                    Some(count) => {
                                        let count = count.get();
                                        TerrainTint::from_rgb_u8(
                                            (sum[0] / count) as u8,
                                            (sum[1] / count) as u8,
                                            (sum[2] / count) as u8,
                                        )
                                    }
                                };
                                assert_eq!(
                                    actual, expected,
                                    "mismatch at radius={radius} chunk=({chunk_x},{chunk_z}) y={local_y} {channel:?} ({local_x},{local_z})"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn section_prefix_cache_falls_back_when_all_samples_are_unloaded() {
        let mut cache = SectionBiomeTintCache::default();
        cache.begin_section(0, 4, 0, 0, 2);
        let pos = BlockRenderPosition { x: 4, y: 64, z: 4 };
        let tint = cache.resolve_blended_tint(
            [4, 0, 4],
            BiomeTintChannel::Water,
            pos,
            &|_, _, _| None,
            &MockTintResolver,
        );
        assert_eq!(
            tint,
            terrain_tint_from_rgb(MockTintResolver.resolve_rgb(
                BiomeTintChannel::Water,
                None,
                Some(pos)
            ))
        );
    }

    #[test]
    fn seeded_biome_lookup_shifts_border_block_selection_with_biome_zoom_seed() {
        // Two adjacent biome quarts at qx=0 (biome 1) and qx=1 (biome 2); block x=3 lies on
        // the Voronoi boundary between them so different seeds pick different biomes.
        let sample_noise = |qx: i32, _qy: i32, _qz: i32| Some(if qx <= 0 { 1 } else { 2 });
        let mut saw_1 = false;
        let mut saw_2 = false;
        for seed in 0..32_i64 {
            let [qx, qy, qz] = fuzzy_biome_quart(seed, 3, 64, 3);
            match sample_noise(qx, qy, qz) {
                Some(1) => saw_1 = true,
                Some(2) => saw_2 = true,
                other => panic!("unexpected biome {other:?}"),
            }
        }
        assert!(
            saw_1 && saw_2,
            "seeded Voronoi lookup should shift border blocks across biome quarts"
        );
    }
}
