use super::*;
use bbb_client_assets::{AtlasAnimationMipCache, AtlasMipPatch};

#[derive(Debug, Clone)]
pub(super) struct NativeParticleAtlas {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) rgba: Vec<u8>,
    pub(super) sprite_uvs: Vec<ParticleSpriteUv>,
    animation: Option<NativeParticleAtlasAnimation>,
}

impl NativeParticleAtlas {
    pub(super) fn has_animation(&self) -> bool {
        self.animation.is_some()
    }

    pub(super) fn animation_atlas_patches(
        &self,
        previous_tick: u64,
        tick: u64,
    ) -> Result<Vec<AtlasMipPatch>> {
        let Some(animation) = self.animation.as_ref() else {
            return Ok(Vec::new());
        };
        animation
            .frames
            .frame_mip_patches(&animation.layout, previous_tick, tick)
    }
}

#[derive(Debug, Clone)]
struct NativeParticleAtlasAnimation {
    layout: AtlasLayout,
    frames: AtlasAnimationMipCache,
}

impl NativeParticleAtlasAnimation {
    fn new(layout: AtlasLayout, images: &[SpriteImage]) -> Result<Option<Self>> {
        if !images.iter().any(|image| {
            image
                .animation
                .as_ref()
                .is_some_and(|animation| animation.frames.len() > 1)
        }) {
            return Ok(None);
        }
        let frames = layout.prepare_animation_mip_cache(images, 0)?;
        Ok(Some(Self { layout, frames }))
    }
}

/// The stitched particle atlas plus each sprite id's atlas index.
pub(super) fn particle_atlas_from_images(
    images: Vec<SpriteImage>,
) -> Result<(NativeParticleAtlas, HashMap<String, u32>)> {
    let packer = AtlasPacker::new(4096, 1)?;
    let has_any_animation = images.iter().any(|image| image.animation.is_some());
    let atlas = if has_any_animation {
        packer.stitch_animation_frame(&images, 0)?
    } else {
        packer.stitch(&images)?
    };
    let sprite_indices = atlas
        .layout
        .sprites
        .iter()
        .enumerate()
        .map(|(index, sprite)| (sprite.id.clone(), index as u32))
        .collect();
    let sprite_uvs = atlas
        .layout
        .sprites
        .iter()
        .map(|sprite| ParticleSpriteUv {
            uv: particle_uv_rect(&atlas.layout, sprite),
            has_translucent: sprite.transparency.has_translucent,
        })
        .collect();
    let width = atlas.layout.width;
    let height = atlas.layout.height;
    let animation = NativeParticleAtlasAnimation::new(atlas.layout, &images)?;
    Ok((
        NativeParticleAtlas {
            width,
            height,
            rgba: atlas.rgba,
            sprite_uvs,
            animation,
        },
        sprite_indices,
    ))
}

pub(super) fn advance_particle_texture_animation_tick(
    runtime: &mut NativeParticleRenderRuntime,
    now: Instant,
) -> Option<(u64, u64)> {
    let Some(last) = runtime.last_texture_animation_at else {
        runtime.last_texture_animation_at = Some(now);
        return None;
    };
    let elapsed = now.saturating_duration_since(last);
    let ticks = elapsed.as_millis() / PARTICLE_TEXTURE_ANIMATION_INTERVAL.as_millis();
    if ticks == 0 {
        return None;
    }

    let previous_tick = runtime.texture_animation_tick;
    let ticks = u64::try_from(ticks).unwrap_or(u64::MAX);
    runtime.texture_animation_tick = runtime.texture_animation_tick.saturating_add(ticks);
    let advanced = Duration::from_millis(
        ticks.saturating_mul(PARTICLE_TEXTURE_ANIMATION_INTERVAL.as_millis() as u64),
    );
    runtime.last_texture_animation_at = last.checked_add(advanced).or(Some(now));
    Some((previous_tick, runtime.texture_animation_tick))
}

fn particle_uv_rect(layout: &AtlasLayout, sprite: &AtlasSprite) -> ParticleUvRect {
    let width = layout.width as f32;
    let height = layout.height as f32;
    let x0 = sprite.content.x as f32;
    let y0 = sprite.content.y as f32;
    let x1 = (sprite.content.x + sprite.content.width) as f32;
    let y1 = (sprite.content.y + sprite.content.height) as f32;
    ParticleUvRect {
        min: [(x0 + 0.5) / width, (y0 + 0.5) / height],
        max: [(x1 - 0.5) / width, (y1 - 0.5) / height],
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use bbb_client_assets::{
        SpriteAnimation, SpriteAnimationFrame, SpriteGuiMetadata, SpriteTextureMetadata,
        SpriteTransparency,
    };

    use super::*;

    #[test]
    fn particle_atlas_animation_only_emits_patches_for_changed_animated_sprites() {
        let static_rgba = [10, 20, 30, 255].repeat(4);
        let frame_a = [255, 0, 0, 255].repeat(4);
        let frame_b = [0, 255, 0, 255].repeat(4);
        let static_sprite = SpriteImage::new("minecraft:static_dot", 2, 2, static_rgba).unwrap();
        let animated_sprite = SpriteImage {
            id: "minecraft:blink_dot".to_string(),
            width: 2,
            height: 2,
            transparency: SpriteTransparency::default(),
            animation: Some(SpriteAnimation {
                frame_count: 2,
                default_frame_time: 2,
                interpolate: false,
                frames: vec![
                    SpriteAnimationFrame { index: 0, time: 2 },
                    SpriteAnimationFrame { index: 1, time: 2 },
                ],
            }),
            texture_metadata: SpriteTextureMetadata::default(),
            gui_metadata: SpriteGuiMetadata::default(),
            animation_sheet_columns: 0,
            static_mip_sheet: None,
            animation_frames_rgba: vec![frame_a.clone(), frame_b],
            rgba: frame_a,
        };

        let (atlas, _) = particle_atlas_from_images(vec![static_sprite, animated_sprite]).unwrap();
        assert!(atlas.has_animation());

        // Non-interpolated frametime=2 sprite stays on frame 0 from tick 0 -> 1.
        let unchanged = atlas.animation_atlas_patches(0, 1).unwrap();
        assert!(unchanged.is_empty());

        // Switching to frame 1 on tick 2 patches only the animated sprite's 4x4 padded rect.
        let changed = atlas.animation_atlas_patches(1, 2).unwrap();
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0].level, 0);
        assert_eq!(changed[0].rect.width, 4);
        assert_eq!(changed[0].rect.height, 4);
        assert!(changed[0].rect.width < atlas.width || changed[0].rect.height < atlas.height);
    }

    #[test]
    fn empty_or_filtered_particle_definitions_bind_missingno_sprite() {
        // Minimal valid 1x1 RGBA PNG.
        const ONE_BY_ONE_PNG: &[u8] = &[
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1f, 0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0, 0x1f, 0x00, 0x05, 0x00, 0x01, 0xff, 0x89, 0x99,
            0x3d, 0x1d, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
        ];
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root: PathBuf =
            std::env::temp_dir().join(format!("bbb-client-particle-missing-{nanos}"));
        let assets = root
            .join("sources")
            .join(bbb_client_assets::MC_VERSION)
            .join("assets")
            .join("minecraft");
        std::fs::create_dir_all(assets.join("textures").join("particle")).unwrap();
        std::fs::create_dir_all(assets.join("atlases")).unwrap();
        std::fs::create_dir_all(assets.join("particles")).unwrap();
        std::fs::write(
            assets
                .join("textures")
                .join("particle")
                .join("generic_0.png"),
            ONE_BY_ONE_PNG,
        )
        .unwrap();
        std::fs::write(
            assets.join("atlases").join("particles.json"),
            r#"{"sources":[{"type":"minecraft:directory","prefix":"","source":"particle"}]}"#,
        )
        .unwrap();
        std::fs::write(
            assets.join("particles").join("flame.json"),
            r#"{"textures":[]}"#,
        )
        .unwrap();
        std::fs::write(
            assets.join("particles").join("cloud.json"),
            r#"{"textures":["minecraft:generic_0","minecraft:filtered_out"]}"#,
        )
        .unwrap();

        let resources = NativeParticleResources::load(
            &PackRoots::from_root(&root).unwrap(),
            ClientParticleStatus::All,
        )
        .unwrap();
        let missing = resources
            .simulation
            .particle_sprite_indices
            .get(MISSING_TEXTURE_ID)
            .copied()
            .expect("missingno stitched into particle atlas");
        let generic = resources
            .simulation
            .particle_sprite_indices
            .get("minecraft:generic_0")
            .copied()
            .expect("generic_0 stitched into particle atlas");
        assert_ne!(missing, MISSING_PARTICLE_SPRITE);
        assert_eq!(
            resources.simulation.kind_sprites[ParticleKind::FLAME.index()].as_ref(),
            &[missing]
        );
        assert_eq!(
            resources.simulation.kind_sprites[ParticleKind::CLOUD.index()].as_ref(),
            &[generic, missing]
        );

        std::fs::remove_dir_all(&root).unwrap();
    }
}
