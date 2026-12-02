use super::*;

pub struct ParticleExtractionTarget<'a> {
    pub atlases: ParticleAtlasUvs<'a>,
    pub sources: &'a mut ParticleQuadSources,
    pub light: &'a mut ParticleLightSamples,
    pub frame: &'a mut ParticleFrame,
    pub aspect: f32,
    pub item_atlas_loaded: bool,
}

impl Renderer {
    pub fn upload_particle_atlas(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
        sprite_uvs: Vec<ParticleSpriteUv>,
    ) -> Result<()> {
        let atlas = create_particle_atlas_gpu(
            &self.device,
            &self.queue,
            &self.terrain_bind_group_layout,
            &self.camera_buffers.world_relative(),
            width,
            height,
            rgba,
            sprite_uvs,
        )?;
        if let Some(previous) = self.pack.particle_atlas.replace(atlas) {
            crate::frame_buffers::retire_gpu_textures(&self.queue, [previous.texture]);
        }
        self.pack.particle_sources.publication = None;
        Ok(())
    }

    pub fn update_particle_atlas_patches(
        &mut self,
        patches: &[bbb_client_assets::AtlasMipPatch],
    ) -> Result<()> {
        let Some(atlas) = self.pack.particle_atlas.as_ref() else {
            return Ok(());
        };
        update_particle_atlas_patches_gpu(&self.queue, atlas, patches)
    }

    /// Terrain-atlas sprites in terrain texture index order.
    pub fn set_terrain_particle_sprite_uvs(&mut self, sprite_uvs: Vec<ParticleSpriteUv>) {
        self.pack.terrain_particle_sprite_uvs = sprite_uvs;
        self.pack.particle_sources.publication = None;
    }

    /// Item-atlas sprites in item texture index order.
    pub fn set_item_particle_sprite_uvs(&mut self, sprite_uvs: Vec<ParticleSpriteUv>) {
        self.pack.item_particle_sprite_uvs = sprite_uvs;
        self.pack.particle_sources.publication = None;
    }

    pub fn begin_particle_extraction(
        &mut self,
        active_instances: usize,
        pending_spawns: usize,
        has_camera: bool,
    ) -> Option<ParticleExtractionTarget<'_>> {
        self.counters.active_particle_instances = active_instances;
        self.counters.pending_particle_spawns = pending_spawns;
        if !has_camera {
            self.pack.particle_sources.publication = None;
            self.particle_frame = ParticleFrame::default();
            return None;
        }
        let item_atlas_loaded = self.pack.item_entity_atlas.is_some();
        let atlases = ParticleAtlasUvs {
            particles: self
                .pack
                .particle_atlas
                .as_ref()
                .map_or(&[], |atlas| atlas.sprite_uvs.as_slice()),
            terrain: &self.pack.terrain_particle_sprite_uvs,
            items: if item_atlas_loaded {
                &self.pack.item_particle_sprite_uvs
            } else {
                &[]
            },
        };
        Some(ParticleExtractionTarget {
            atlases,
            sources: &mut self.pack.particle_sources,
            light: &mut self.pack.particle_light,
            frame: &mut self.particle_frame,
            aspect: self.config.width as f32 / self.config.height as f32,
            item_atlas_loaded,
        })
    }

    pub fn particle_frame(&self) -> &ParticleFrame {
        &self.particle_frame
    }
}

impl ParticleLightSamples {
    pub fn for_revision<'a>(
        &'a mut self,
        revision: u64,
        mut sample: impl FnMut([f64; 3]) -> [f32; 2] + 'a,
    ) -> impl FnMut(usize, [f64; 3]) -> [f32; 2] + 'a {
        if self.world_revision != revision {
            self.samples.clear();
            self.world_revision = revision;
        }
        move |index, position| {
            if self.samples.len() <= index {
                self.samples.resize(index + 1, None);
            }
            *self.samples[index].get_or_insert_with(|| sample(position))
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub struct ParticleSourceKey {
    pub world_revision: u64,
    pub terrain_sections_revision: u64,
    pub pose: crate::CameraPose,
    pub eye: [f64; 3],
    pub aspect: f32,
    pub culling_fov: f32,
    pub depth_far: f32,
    pub item_atlas_loaded: bool,
}

#[derive(Default)]
pub struct ParticleQuadSources {
    pub publication: Option<ParticleSourceKey>,
    pub layers: [Vec<(usize, ParticleUvRect)>; 6],
}

#[derive(Clone, Copy)]
pub struct ParticleAtlasUvs<'a> {
    pub particles: &'a [ParticleUvRect],
    pub terrain: &'a [ParticleSpriteUv],
    pub items: &'a [ParticleSpriteUv],
}

impl ParticleAtlasUvs<'_> {
    /// The sprite rect and whether that sprite has translucent texels.
    pub fn sprite(
        self,
        texture_atlas: ParticleTextureAtlasKind,
        sprite: Option<u32>,
    ) -> Option<(ParticleUvRect, bool)> {
        let index = usize::try_from(sprite?).ok()?;
        match texture_atlas {
            ParticleTextureAtlasKind::Particles => self.particles.get(index).map(|uv| (*uv, false)),
            ParticleTextureAtlasKind::Terrain => self
                .terrain
                .get(index)
                .map(|sprite| (sprite.uv, sprite.has_translucent)),
            ParticleTextureAtlasKind::Items => self
                .items
                .get(index)
                .map(|sprite| (sprite.uv, sprite.has_translucent)),
        }
    }
}

/// Vanilla `ArrowRenderer.submit` / `ThrownTridentRenderer.submit`: translate to
/// the extracted (quadratic-interpolated) pickup position, then
/// `Axis.YP.rotationDegrees(yRot - 90)` and `Axis.ZP.rotationDegrees(xRot)`
/// (`xRot + 90` for the trident's upright pole). `ArrowModel.createBodyLayer`
/// bakes `mesh.transformed(pose -> pose.scaled(0.9))`, carried as the trailing
/// scale exactly like `arrow_model_root_transform`.
pub fn projectile_pickup_particle_model_transform(
    kind: ParticleItemPickupProjectileKind,
    y_rot: f32,
    x_rot: f32,
    position: [f32; 3],
) -> Mat4 {
    let base = Mat4::from_translation(Vec3::from_array(position))
        * Mat4::from_rotation_y((y_rot - 90.0).to_radians());
    match kind {
        ParticleItemPickupProjectileKind::Trident { .. } => {
            base * Mat4::from_rotation_z((x_rot + 90.0).to_radians())
        }
        ParticleItemPickupProjectileKind::Arrow
        | ParticleItemPickupProjectileKind::TippedArrow
        | ParticleItemPickupProjectileKind::SpectralArrow => {
            base * Mat4::from_rotation_z(x_rot.to_radians()) * Mat4::from_scale(Vec3::splat(0.9))
        }
    }
}

pub fn elder_guardian_particle_model_transform(pose: crate::CameraPose, age_scale: f32) -> Mat4 {
    camera_to_world_transform(pose)
        * Mat4::from_rotation_x((60.0 - 150.0 * age_scale).to_radians())
        * Mat4::from_scale(Vec3::new(
            ELDER_GUARDIAN_PARTICLE_MODEL_SCALE,
            -ELDER_GUARDIAN_PARTICLE_MODEL_SCALE,
            -ELDER_GUARDIAN_PARTICLE_MODEL_SCALE,
        ))
        * Mat4::from_translation(Vec3::new(0.0, -0.56, 3.5))
}

fn camera_to_world_transform(pose: crate::CameraPose) -> Mat4 {
    let eye = Vec3::from_array(pose.position) + Vec3::Y * pose.eye_height;
    Mat4::from_rotation_translation(pose.rotation(), eye)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camera_to_world_transform_is_right_handed_inverse_of_view_matrix_including_zenith() {
        for (y_rot, x_rot) in [
            (0.0, 0.0),
            (90.0, 0.0),
            (-135.0, 35.0),
            (45.0, 90.0),
            (45.0, -90.0),
        ] {
            let pose = crate::CameraPose {
                position: [12.5, 64.0, -8.25],
                y_rot,
                x_rot,
                eye_height: crate::CameraPose::STANDING_EYE_HEIGHT,
            };
            let cam_to_world = camera_to_world_transform(pose);
            assert!(
                (cam_to_world.determinant() - 1.0).abs() < 1e-4,
                "camera_to_world_transform must be right-handed (det=+1) at yaw={y_rot}, pitch={x_rot}: det={}",
                cam_to_world.determinant()
            );
            let product = cam_to_world * pose.view_matrix();
            for col in 0..4 {
                for row in 0..4 {
                    let expected = if col == row { 1.0 } else { 0.0 };
                    let actual = product.col(col)[row];
                    assert!(
                        (actual - expected).abs() < 1e-4,
                        "expected identity at ({row},{col}) for yaw={y_rot}, pitch={x_rot}, got {actual}"
                    );
                }
            }
            let guardian = elder_guardian_particle_model_transform(pose, 0.5);
            assert!(
                guardian.to_cols_array().iter().all(|v| v.is_finite()),
                "elder guardian transform must remain finite at pitch={x_rot}"
            );
        }
    }

    #[test]
    fn instanced_particle_billboard_faces_rotated_camera_in_wgsl() {
        assert_eq!(std::mem::size_of::<ParticleGpuInstance>(), 52);
        let Some(mut renderer) = Renderer::new_offscreen(64, 64) else {
            return;
        };
        let colors = [
            [255, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 0, 255, 255],
            [255, 255, 0, 255],
        ];
        renderer
            .upload_particle_atlas(2, 2, &colors.concat(), vec![])
            .unwrap();
        let pose = crate::CameraPose {
            position: [10.0, 4.0, 10.0],
            y_rot: 90.0,
            x_rot: 0.0,
            eye_height: 0.0,
        };
        let axes = pose.billboard_axes();
        let center = Vec3::from_array(pose.position) + axes.forward * 2.0;
        renderer.set_camera_pose(Some(pose));
        let batch = &mut renderer.particle_frame.quads.opaque;
        batch.quads.set_camera_axes(axes.right, axes.up);
        batch.quads.push_instance(ParticleGpuInstance::billboard(
            center,
            0.8,
            [0.0, 0.0, 1.0, 1.0],
            ParticleFacingCameraMode::LookAtXyz,
            1.0,
            0.0,
            [1.0, 1.0, 1.0, 1.0],
            [1.0, 1.0],
        ));
        batch.draws.push(ParticleAtlasDrawRange {
            texture_atlas: ParticleTextureAtlasKind::Particles,
            instances: 0..1,
        });
        let frame = renderer.render_offscreen_frame().unwrap();
        let tl = frame.pixel(24, 24);
        let tr = frame.pixel(40, 24);
        let bl = frame.pixel(24, 40);
        assert!(
            tl[0] > 180 && tl[1] < 40,
            "expected red top-left, got {tl:?}"
        );
        assert!(
            tr[1] > 180 && tr[0] < 40,
            "expected green top-right, got {tr:?}"
        );
        assert!(
            bl[2] > 180 && bl[0] < 40,
            "expected blue bottom-left, got {tr:?}"
        );
    }

    #[test]
    fn world_border_small_particle_quad_renders_without_collapsing() {
        let Some(mut renderer) = Renderer::new_offscreen(64, 64) else {
            return;
        };
        renderer
            .upload_particle_atlas(1, 1, &[255, 0, 0, 255], vec![])
            .unwrap();
        let eye = [29_999_990.35_f64, 64.25, -29_999_990.75];
        let origin = crate::snapped_world_render_origin(Some(eye));
        let pose = crate::CameraPose {
            position: eye.map(|v| v as f32),
            y_rot: 0.0,
            x_rot: 0.0,
            eye_height: 0.0,
        };
        renderer.camera_pose = Some(pose);
        renderer.camera_eye = Some(eye);
        renderer.entity_render_origin = origin;
        renderer.update_camera();

        let axes = pose.billboard_axes();
        // Place just beyond `z_near = 0.05` so a tiny `half_size = 0.003`
        // (`scale = 0.02` dust) quad covers multiple center pixels if and only
        // if its vertices are not collapsed by world-border `f32` rounding.
        let particle_world = [
            eye[0] + f64::from(axes.forward.x) * 0.06,
            eye[1] + f64::from(axes.forward.y) * 0.06,
            eye[2] + f64::from(axes.forward.z) * 0.06,
        ];
        let relative_center = Vec3::new(
            (particle_world[0] - origin[0]) as f32,
            (particle_world[1] - origin[1]) as f32,
            (particle_world[2] - origin[2]) as f32,
        );
        let batch = &mut renderer.particle_frame.quads.opaque;
        batch.quads.set_camera_axes(axes.right, axes.up);
        batch.quads.push_instance(ParticleGpuInstance::billboard(
            relative_center,
            0.003,
            [0.0, 0.0, 1.0, 1.0],
            ParticleFacingCameraMode::LookAtXyz,
            1.0,
            0.0,
            [1.0, 1.0, 1.0, 1.0],
            [1.0, 1.0],
        ));
        batch.draws.push(ParticleAtlasDrawRange {
            texture_atlas: ParticleTextureAtlasKind::Particles,
            instances: 0..1,
        });
        let frame = renderer.render_offscreen_frame().unwrap();
        let center_pixel = frame.pixel(32, 32);
        assert!(
            center_pixel[0] > 180 && center_pixel[1] < 40 && center_pixel[2] < 40,
            "expected red center pixel from tiny particle near world border, got {center_pixel:?}"
        );
    }

    #[test]
    fn world_border_particle_in_front_of_packed_terrain_wall_passes_shared_depth_test() {
        let Some(mut renderer) = Renderer::new_offscreen(64, 64) else {
            return;
        };
        renderer
            .upload_terrain_texture_atlas(1, 1, &[0, 0, 255, 255])
            .unwrap();
        renderer
            .upload_particle_atlas(1, 1, &[255, 0, 0, 255], vec![])
            .unwrap();

        // Exact world-border depth-alignment case: looking along +Z from z = 29_999_981.1,
        // where f32 rounds the eye to 29_999_982.0 (+0.9 blocks). A solid terrain wall at
        // z = 29_999_988.0 must use the same f64 eye so a particle 0.25 blocks in front of
        // it (z = 29_999_987.75) passes the shared depth test instead of hiding behind it.
        let eye = [8.0_f64, 68.0, 29_999_981.1];
        let origin = crate::snapped_world_render_origin(Some(eye));
        let pose = crate::CameraPose {
            position: eye.map(|v| v as f32),
            y_rot: 0.0,
            x_rot: 0.0,
            eye_height: 0.0,
        };
        renderer.camera_pose = Some(pose);
        renderer.camera_eye = Some(eye);
        renderer.entity_render_origin = origin;

        // Section (0, 4, 1_874_999) has section_origin = [0, 64, 29_999_984].
        // Place two walls whose world Zs round to the same f32 (29_999_988.0):
        // - Back wall at local z = 4.0 (world z = 29_999_988.0) across the full view
        // - Front wall at local z = 3.0 (world z = 29_999_987.0) on the left half (world x >= 8.0)
        // With the particle centered at x = 8.0, z = 29_999_987.75, the right side of the
        // particle (world x < 8.0, screen x > 32) is in front of the back wall and MUST be
        // visible red, while the left side (world x > 8.0, screen x < 32) is behind the front
        // wall and MUST be occluded blue — on BOTH embedded WGSL and resource-pack GLSL terrain.
        let chunk = crate::TerrainChunkMeshOwner {
            level_generation: 0,
            chunk_x: 0,
            chunk_z: 1_874_999,
        };
        let owner = crate::TerrainSectionMeshOwner {
            chunk,
            section_y: 4,
        };
        let wall_vertex = |pos| {
            crate::gpu::TerrainGpuVertex::pack(
                pos,
                [0.5, 0.5],
                0x00F0_00F0,
                crate::terrain::TerrainTint::WHITE,
                1.0,
                1.0,
            )
        };
        let wall_mesh = crate::terrain::TerrainMesh {
            vertices: vec![
                // Back wall at world z = 29_999_988.0 (behind particle at 29_999_987.75)
                wall_vertex([0.0, 0.0, 4.0]),
                wall_vertex([0.0, 12.0, 4.0]),
                wall_vertex([16.0, 12.0, 4.0]),
                wall_vertex([16.0, 0.0, 4.0]),
                // Front wall at world z = 29_999_987.0 covering world x = 8..16 (left half of screen)
                wall_vertex([8.0, 0.0, 3.0]),
                wall_vertex([8.0, 12.0, 3.0]),
                wall_vertex([16.0, 12.0, 3.0]),
                wall_vertex([16.0, 0.0, 3.0]),
            ],
            indices: vec![0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7],
            source_sections: 1,
            opaque_faces: 2,
            ..crate::terrain::TerrainMesh::default()
        };
        let layers = crate::terrain::TerrainSectionMeshLayers {
            opaque: vec![crate::terrain::TerrainSectionMesh {
                section_y: 4,
                mesh: wall_mesh,
            }],
            ..crate::terrain::TerrainSectionMeshLayers::default()
        };
        let revisions = [(4_i32, 1_u64)];
        renderer.synchronize_terrain_section_mesh_layer_refs(
            1,
            std::iter::once((chunk, revisions.as_slice(), &layers, [0.0; 3])),
        );
        renderer.set_terrain_section_states(
            1,
            &[crate::TerrainSectionRenderState {
                owner,
                visibility: 1.0,
                nearby: true,
            }],
        );

        let axes = pose.billboard_axes();
        let particle_world = [8.0_f64, 68.0, 29_999_987.75];
        let relative_center = Vec3::new(
            (particle_world[0] - origin[0]) as f32,
            (particle_world[1] - origin[1]) as f32,
            (particle_world[2] - origin[2]) as f32,
        );
        let push_particle = |renderer: &mut Renderer| {
            let batch = &mut renderer.particle_frame.quads.opaque;
            batch.quads.set_camera_axes(axes.right, axes.up);
            batch.quads.push_instance(ParticleGpuInstance::billboard(
                relative_center,
                0.75,
                [0.0, 0.0, 1.0, 1.0],
                ParticleFacingCameraMode::LookAtXyz,
                1.0,
                0.0,
                [1.0, 1.0, 1.0, 1.0],
                [1.0, 1.0],
            ));
            batch.draws.push(ParticleAtlasDrawRange {
                texture_atlas: ParticleTextureAtlasKind::Particles,
                instances: 0..1,
            });
        };

        let assert_depth_split = |label: &str, frame: &crate::ScreenshotPixels| {
            // Left of center (world x > 8.0) is behind the z = 29_999_987.0 wall -> blue.
            let occluded_pixel = frame.pixel(29, 32);
            // Right of center (world x < 8.0) is in front of the z = 29_999_988.0 wall -> red.
            let visible_pixel = frame.pixel(35, 32);
            // Far right is bare back wall -> blue.
            let wall_pixel = frame.pixel(58, 32);
            assert!(
                wall_pixel[2] > 180 && wall_pixel[0] < 40,
                "{label}: expected blue back wall outside particle, got {wall_pixel:?}"
            );
            assert!(
                occluded_pixel[2] > 180 && occluded_pixel[0] < 40,
                "{label}: expected particle behind z=29_999_987 wall to be occluded blue, got {occluded_pixel:?}"
            );
            assert!(
                visible_pixel[0] > 180 && visible_pixel[2] < 40,
                "{label}: expected particle in front of z=29_999_988 wall to be visible red, got {visible_pixel:?}"
            );
        };

        // 1. Embedded WGSL packed terrain pipeline.
        push_particle(&mut renderer);
        let embedded_frame = renderer.render_offscreen_frame().unwrap();
        assert_depth_split("embedded WGSL terrain", &embedded_frame);

        // 2. Resource-pack Vanilla-style GLSL terrain pipeline.
        let terrain_vsh = r#"#version 330
in vec3 Position;
in vec4 Color;
in vec2 UV0;
in ivec2 UV2;
uniform sampler2D Sampler2;
out float sphericalVertexDistance;
out float cylindricalVertexDistance;
out vec4 vertexColor;
out vec2 texCoord0;
void main() {
    vec3 pos = Position + (ChunkPosition - CameraBlockPos) + CameraOffset;
    gl_Position = ProjMat * ModelViewMat * vec4(pos, 1.0);
    sphericalVertexDistance = length(pos);
    cylindricalVertexDistance = max(length(pos.xz), abs(pos.y));
    vertexColor = Color;
    texCoord0 = UV0;
}
"#;
        let terrain_fsh = r#"#version 330
uniform sampler2D Sampler0;
in float sphericalVertexDistance;
in float cylindricalVertexDistance;
in vec4 vertexColor;
in vec2 texCoord0;
out vec4 fragColor;
void main() {
    fragColor = texture(Sampler0, texCoord0) * vertexColor;
}
"#;
        let mut sources = std::collections::BTreeMap::new();
        let v_key = bbb_render_types::ShaderSourceKey {
            id: "minecraft:core/terrain".to_string(),
            stage: bbb_render_types::ShaderStage::Vertex,
        };
        let f_key = bbb_render_types::ShaderSourceKey {
            id: "minecraft:core/terrain".to_string(),
            stage: bbb_render_types::ShaderStage::Fragment,
        };
        sources.insert(
            v_key.clone(),
            bbb_render_types::ShaderSource {
                key: v_key,
                resource_id: "minecraft:shaders/core/terrain.vsh".to_string(),
                pack_id: "test-pack".to_string(),
                source: terrain_vsh.to_string(),
                imports: Vec::new(),
            },
        );
        sources.insert(
            f_key.clone(),
            bbb_render_types::ShaderSource {
                key: f_key,
                resource_id: "minecraft:shaders/core/terrain.fsh".to_string(),
                pack_id: "test-pack".to_string(),
                source: terrain_fsh.to_string(),
                imports: Vec::new(),
            },
        );
        let projection =
            bbb_render_types::CoreShaderSourceProjection::new(1, std::sync::Arc::new(sources));
        let adapted =
            crate::render_core::core_shaders::adapt_selected_terrain_shaders(&projection, false)
                .unwrap()
                .expect("custom terrain shader adapted");
        renderer.pipelines.terrain = crate::gpu::create_terrain_core_pipelines(
            &renderer.device,
            renderer.config.format,
            &renderer.terrain_bind_group_layout,
            &renderer.lightmap_sample_bind_group_layout,
            Some(&adapted),
            crate::TerrainTextureFiltering::None,
            bbb_render_types::DynamicLightsMode::Off,
        )
        .unwrap();

        push_particle(&mut renderer);
        let pack_frame = renderer.render_offscreen_frame().unwrap();
        assert_depth_split("resource-pack GLSL terrain", &pack_frame);
    }
}
