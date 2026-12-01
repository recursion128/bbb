//! Far-terrain horizon LOD mesh storage and rendering pipeline.

use std::mem;

use bytemuck::Zeroable;
use hashbrown::HashMap;

use crate::frame_buffers::{create_initialized_buffer, retire_gpu_buffer};
use crate::gpu::DEPTH_FORMAT;
use crate::pipeline_builder::{depth_stencil_state, RenderPipelineBuilder};

/// Maximum coarse quads emitted by one 4x4-cell LOD chunk (16 cells * 5 faces).
pub const MAX_LOD_QUADS_PER_CHUNK: usize = 80;
/// Maximum vertices stored in one fixed-size resident LOD chunk slot.
pub const MAX_LOD_VERTICES_PER_CHUNK: usize = MAX_LOD_QUADS_PER_CHUNK * 4;
const MAX_LOD_INDICES_PER_CHUNK: usize = MAX_LOD_QUADS_PER_CHUNK * 6;
const INITIAL_SLOT_CAPACITY: u32 = 64;

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct LodTerrainVertex {
    pub position: [f32; 3],
    pub color: [u8; 4],
    pub uv: [f32; 2],
    pub light: [u8; 2],
    pub _pad: [u8; 2],
}

const _: () = assert!(mem::size_of::<LodTerrainVertex>() == 28);
const LOD_CHUNK_SLOT_BYTES: usize = MAX_LOD_VERTICES_PER_CHUNK * mem::size_of::<LodTerrainVertex>();
const _: () = assert!(LOD_CHUNK_SLOT_BYTES.is_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT as usize));

const LOD_TERRAIN_VERTEX_ATTRIBUTES: [wgpu::VertexAttribute; 4] =
    wgpu::vertex_attr_array![0 => Float32x3, 1 => Unorm8x4, 2 => Float32x2, 3 => Uint8x4];

const LOD_TERRAIN_SHADER: &str = concat!(
    crate::wgsl::camera_full!(),
    crate::wgsl::linear_fog_value!(),
    crate::wgsl::evaluate_dynamic_lights!(),
    r#"
@group(0) @binding(0)
var<uniform> camera: Camera;

@group(0) @binding(1)
var terrain_atlas: texture_2d<f32>;

@group(0) @binding(2)
var terrain_sampler: sampler;

@group(1) @binding(0)
var lightmap_texture: texture_2d<f32>;

@group(1) @binding(1)
var lightmap_sampler: sampler;

struct VertexIn {
    @location(0) position: vec3<f32>,
    @location(1) color: vec4<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) light_pad: vec4<u32>,
};

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) vertex_color: vec4<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) fog_pos: vec3<f32>,
};

fn sample_lod_lightmap(light: vec2<u32>) -> vec3<f32> {
    let uv = clamp(
        vec2<f32>(light) / 256.0 + vec2<f32>(0.5 / 16.0),
        vec2<f32>(0.5 / 16.0),
        vec2<f32>(15.5 / 16.0),
    );
    return textureSampleLevel(lightmap_texture, lightmap_sampler, uv, 0.0).rgb;
}

@vertex
fn vs_main(input: VertexIn) -> VertexOut {
    var out: VertexOut;
    let fog_pos = input.position - camera.camera_position.xyz;
    out.position = camera.projection * (camera.sky_model_view * vec4<f32>(fog_pos, 1.0));
    var light_rgb = sample_lod_lightmap(input.light_pad.xy);
    if (u32(camera.dynamic_light_params.x) > 0u) {
        light_rgb = max(light_rgb, evaluate_dynamic_lights(fog_pos));
    }
    out.vertex_color = vec4<f32>(input.color.rgb * light_rgb, input.color.a);
    out.uv = input.uv;
    out.fog_pos = fog_pos;
    return out;
}

@fragment
fn fs_main(input: VertexOut) -> @location(0) vec4<f32> {
    let texel = textureSample(terrain_atlas, terrain_sampler, input.uv);
    let color = vec4<f32>(texel.rgb * input.vertex_color.rgb, 1.0);
    let lod_end = max(camera.fog_visibility_ends.z, camera.fog_distances.w);
    let lod_start = lod_end * 0.65;
    let spherical = length(input.fog_pos);
    let cylindrical = max(length(input.fog_pos.xz), abs(input.fog_pos.y));
    let environmental_fog = linear_fog_value(spherical, camera.fog_distances.x, camera.fog_distances.y);
    let horizon_fog = linear_fog_value(max(spherical, cylindrical), lod_start, lod_end);
    let fog_value = max(environmental_fog, horizon_fog);
    return vec4<f32>(mix(color.rgb, camera.fog_color.rgb, fog_value * camera.fog_color.a), 1.0);
}
"#
);

pub(crate) fn create_lod_terrain_pipeline(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
    terrain_layout: &wgpu::BindGroupLayout,
    lightmap_sample_layout: &wgpu::BindGroupLayout,
) -> wgpu::RenderPipeline {
    let layouts = [terrain_layout, lightmap_sample_layout];
    RenderPipelineBuilder::new(device, "bbb-lod-terrain-pipeline")
        .shader("bbb-lod-terrain-shader", LOD_TERRAIN_SHADER)
        .layout("bbb-lod-terrain-layout", &layouts)
        .vertex_buffers(&[wgpu::VertexBufferLayout {
            array_stride: mem::size_of::<LodTerrainVertex>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &LOD_TERRAIN_VERTEX_ATTRIBUTES,
        }])
        .color_target(format, Some(wgpu::BlendState::REPLACE))
        .cull_mode(Some(wgpu::Face::Back))
        .depth_stencil(depth_stencil_state(
            DEPTH_FORMAT,
            true,
            wgpu::CompareFunction::LessEqual,
        ))
        .build()
}

pub(crate) struct LodTerrainGpu {
    vertex_buffer: Option<wgpu::Buffer>,
    index_buffer: Option<wgpu::Buffer>,
    slot_capacity: u32,
    chunk_slots: HashMap<(i32, i32), u32>,
    slot_chunks: Vec<Option<(i32, i32)>>,
    free_slots: Vec<u32>,
    staging_slot: Vec<LodTerrainVertex>,
}

impl Default for LodTerrainGpu {
    fn default() -> Self {
        Self {
            vertex_buffer: None,
            index_buffer: None,
            slot_capacity: 0,
            chunk_slots: HashMap::new(),
            slot_chunks: Vec::new(),
            free_slots: Vec::new(),
            staging_slot: Vec::new(),
        }
    }
}

impl LodTerrainGpu {
    pub(crate) fn apply_chunk_updates(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        removed: &[(i32, i32)],
        upserted: &[((i32, i32), &[LodTerrainVertex])],
    ) {
        if removed.is_empty() && upserted.is_empty() {
            return;
        }

        let mut pending_clear_slots = Vec::new();
        for &key in removed {
            if let Some(slot) = self.chunk_slots.remove(&key) {
                self.slot_chunks[slot as usize] = None;
                pending_clear_slots.push(slot);
            }
        }
        for &(key, vertices) in upserted {
            if vertices.is_empty() {
                if let Some(slot) = self.chunk_slots.remove(&key) {
                    self.slot_chunks[slot as usize] = None;
                    pending_clear_slots.push(slot);
                }
            }
        }

        while self.slot_chunks.last().is_some_and(Option::is_none) {
            self.slot_chunks.pop();
        }
        for &slot in &pending_clear_slots {
            if (slot as usize) < self.slot_chunks.len() {
                self.free_slots.push(slot);
            }
        }

        let copy_slots = self.slot_chunks.len() as u32;
        let max_slots = max_lod_chunk_slots(device);
        let mut writes: Vec<(u32, &[LodTerrainVertex])> = Vec::with_capacity(upserted.len());
        for &(key, vertices) in upserted {
            if vertices.is_empty() {
                continue;
            }
            let slot = if let Some(&existing) = self.chunk_slots.get(&key) {
                existing
            } else if let Some(reused) = self.pop_reusable_slot() {
                self.slot_chunks[reused as usize] = Some(key);
                self.chunk_slots.insert(key, reused);
                reused
            } else {
                let next_slot = self.slot_chunks.len() as u32;
                if next_slot >= max_slots {
                    continue;
                }
                self.slot_chunks.push(Some(key));
                self.chunk_slots.insert(key, next_slot);
                next_slot
            };
            writes.push((slot, vertices));
        }

        if self.slot_chunks.is_empty() {
            self.free_slots.clear();
            return;
        }

        let required_slots = self.slot_chunks.len() as u32;
        if self.vertex_buffer.is_none() || self.slot_capacity < required_slots {
            self.grow_buffers(device, queue, required_slots, copy_slots, max_slots);
        }

        let Some(vbuf) = self.vertex_buffer.as_ref() else {
            return;
        };
        if self.staging_slot.len() != MAX_LOD_VERTICES_PER_CHUNK {
            self.staging_slot
                .resize(MAX_LOD_VERTICES_PER_CHUNK, LodTerrainVertex::zeroed());
        }

        for (slot, vertices) in writes {
            debug_assert!(vertices.len() <= MAX_LOD_VERTICES_PER_CHUNK);
            let count = vertices.len().min(MAX_LOD_VERTICES_PER_CHUNK);
            self.staging_slot[..count].copy_from_slice(&vertices[..count]);
            if count < MAX_LOD_VERTICES_PER_CHUNK {
                self.staging_slot[count..].fill(LodTerrainVertex::zeroed());
            }
            queue.write_buffer(
                vbuf,
                u64::from(slot) * LOD_CHUNK_SLOT_BYTES as u64,
                bytemuck::cast_slice(&self.staging_slot),
            );
        }

        let mut staging_zeroed = false;
        for slot in pending_clear_slots {
            if (slot as usize) < self.slot_chunks.len() && self.slot_chunks[slot as usize].is_none()
            {
                if !staging_zeroed {
                    self.staging_slot.fill(LodTerrainVertex::zeroed());
                    staging_zeroed = true;
                }
                queue.write_buffer(
                    vbuf,
                    u64::from(slot) * LOD_CHUNK_SLOT_BYTES as u64,
                    bytemuck::cast_slice(&self.staging_slot),
                );
            }
        }
    }

    fn pop_reusable_slot(&mut self) -> Option<u32> {
        while let Some(slot) = self.free_slots.pop() {
            if (slot as usize) < self.slot_chunks.len() && self.slot_chunks[slot as usize].is_none()
            {
                return Some(slot);
            }
        }
        None
    }

    fn grow_buffers(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        required_slots: u32,
        copy_slots: u32,
        max_slots: u32,
    ) {
        let mut new_capacity = self.slot_capacity.max(INITIAL_SLOT_CAPACITY);
        while new_capacity < required_slots {
            new_capacity = new_capacity.saturating_mul(2);
        }
        new_capacity = new_capacity.min(max_slots).max(required_slots);

        let new_vertex_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("bbb-lod-terrain-vertices"),
            size: u64::from(new_capacity) * LOD_CHUNK_SLOT_BYTES as u64,
            usage: wgpu::BufferUsages::VERTEX
                | wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let quad_count = new_capacity as usize * MAX_LOD_QUADS_PER_CHUNK;
        let mut indices = Vec::with_capacity(quad_count * 6);
        for quad in 0..quad_count as u32 {
            let base = quad * 4;
            indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
        let new_index_buffer = create_initialized_buffer(
            device,
            Some("bbb-lod-terrain-indices"),
            bytemuck::cast_slice(&indices),
            wgpu::BufferUsages::INDEX,
        );

        let old_index_buffer = self.index_buffer.take();
        if let Some(old_vertex_buffer) = self.vertex_buffer.take() {
            if copy_slots > 0 {
                let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("bbb-lod-terrain-slab-grow"),
                });
                encoder.copy_buffer_to_buffer(
                    &old_vertex_buffer,
                    0,
                    &new_vertex_buffer,
                    0,
                    u64::from(copy_slots) * LOD_CHUNK_SLOT_BYTES as u64,
                );
                queue.submit(std::iter::once(encoder.finish()));
            }
            retire_gpu_buffer(queue, old_vertex_buffer);
        }
        if let Some(old_index_buffer) = old_index_buffer {
            retire_gpu_buffer(queue, old_index_buffer);
        }

        self.vertex_buffer = Some(new_vertex_buffer);
        self.index_buffer = Some(new_index_buffer);
        self.slot_capacity = new_capacity;
    }

    pub(crate) fn clear(&mut self) {
        self.chunk_slots.clear();
        self.slot_chunks.clear();
        self.free_slots.clear();
    }

    pub(crate) fn has_draws(&self) -> bool {
        !self.slot_chunks.is_empty()
            && self.vertex_buffer.is_some()
            && self.index_buffer.is_some()
    }

    #[cfg(test)]
    pub(crate) fn resident_chunk_count(&self) -> usize {
        self.chunk_slots.len()
    }

    #[cfg(test)]
    pub(crate) fn high_water_slots(&self) -> u32 {
        self.slot_chunks.len() as u32
    }

    pub(crate) fn draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        pipeline: &wgpu::RenderPipeline,
        terrain_bind_group: &wgpu::BindGroup,
        lightmap_bind_group: &wgpu::BindGroup,
    ) -> bool {
        if !self.has_draws() {
            return false;
        }
        let Some(vbuf) = self.vertex_buffer.as_ref() else {
            return false;
        };
        let Some(ibuf) = self.index_buffer.as_ref() else {
            return false;
        };
        let index_count = (self.slot_chunks.len() * MAX_LOD_INDICES_PER_CHUNK) as u32;
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, terrain_bind_group, &[]);
        pass.set_bind_group(1, lightmap_bind_group, &[]);
        pass.set_vertex_buffer(0, vbuf.slice(..));
        pass.set_index_buffer(ibuf.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..index_count, 0, 0..1);
        true
    }
}

fn max_lod_chunk_slots(device: &wgpu::Device) -> u32 {
    let max_bytes = device.limits().max_buffer_size;
    let by_vertex = max_bytes / LOD_CHUNK_SLOT_BYTES as u64;
    let by_index = max_bytes / (MAX_LOD_INDICES_PER_CHUNK * mem::size_of::<u32>()) as u64;
    let by_u32_vertex = u64::from(u32::MAX) / MAX_LOD_VERTICES_PER_CHUNK as u64;
    by_vertex.min(by_index).min(by_u32_vertex) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lod_terrain_shader_declares_expected_groups_and_fog() {
        assert!(LOD_TERRAIN_SHADER.contains("@group(0) @binding(1)"));
        assert!(LOD_TERRAIN_SHADER.contains("@group(1) @binding(0)"));
        assert!(LOD_TERRAIN_SHADER.contains("camera.fog_visibility_ends.z"));
        assert!(LOD_TERRAIN_SHADER.contains(
            "linear_fog_value(spherical, camera.fog_distances.x, camera.fog_distances.y)"
        ));
        assert!(LOD_TERRAIN_SHADER.contains("max(environmental_fog, horizon_fog)"));
        assert!(LOD_TERRAIN_SHADER.contains("evaluate_dynamic_lights"));
        assert!(
            LOD_TERRAIN_SHADER.contains("textureSample(terrain_atlas, terrain_sampler, input.uv)")
        );
        assert!(!LOD_TERRAIN_SHADER.contains("textureSampleLevel(terrain_atlas"));
    }

    #[test]
    fn lod_terrain_pipeline_compiles_on_offscreen_device() {
        let Some(mut renderer) = crate::Renderer::new_offscreen(64, 64) else {
            return;
        };
        let quad = [
            LodTerrainVertex {
                position: [200.0, 64.0, 200.0],
                color: [120, 180, 90, 255],
                uv: [0.5, 0.5],
                light: [0, 240],
                _pad: [0, 0],
            },
            LodTerrainVertex {
                position: [200.0, 64.0, 204.0],
                color: [120, 180, 90, 255],
                uv: [0.5, 0.5],
                light: [0, 240],
                _pad: [0, 0],
            },
            LodTerrainVertex {
                position: [204.0, 64.0, 204.0],
                color: [120, 180, 90, 255],
                uv: [0.5, 0.5],
                light: [0, 240],
                _pad: [0, 0],
            },
            LodTerrainVertex {
                position: [204.0, 64.0, 200.0],
                color: [120, 180, 90, 255],
                uv: [0.5, 0.5],
                light: [0, 240],
                _pad: [0, 0],
            },
        ];
        renderer.update_lod_terrain_chunks(
            &[],
            &[((10, 0), &quad[..]), ((11, 0), &quad[..])],
            1024.0,
        );
        assert!(renderer.lod_terrain.has_draws());
        assert_eq!(renderer.lod_terrain.resident_chunk_count(), 2);
        assert_eq!(renderer.lod_terrain.high_water_slots(), 2);

        // Removing an interior chunk and inserting a new chunk reuses the freed slot.
        renderer.update_lod_terrain_chunks(&[(10, 0)], &[((12, 0), &quad[..])], 1024.0);
        assert_eq!(renderer.lod_terrain.resident_chunk_count(), 2);
        assert_eq!(renderer.lod_terrain.high_water_slots(), 2);

        // Removing the tail chunk shrinks high_water_slots; removing all disables draws.
        renderer.update_lod_terrain_chunks(&[(11, 0)], &[], 1024.0);
        assert_eq!(renderer.lod_terrain.resident_chunk_count(), 1);
        assert_eq!(renderer.lod_terrain.high_water_slots(), 1);

        renderer.clear_lod_terrain_mesh();
        assert!(!renderer.lod_terrain.has_draws());
        assert_eq!(renderer.lod_terrain.resident_chunk_count(), 0);
        assert_eq!(renderer.lod_terrain.high_water_slots(), 0);
    }
}
