use std::cell::RefCell;

use anyhow::{bail, Result};
use bbb_render_types::{
    PostEffectInput, PostEffectResourceProjection, PostEffectUniformValue, ShaderSourceKey,
    ShaderStage,
};
use sha2::{Digest, Sha256};

use super::{
    depth::PostEffectDepthCopies, PostEffectExternalTarget, PostEffectGlobals,
    PostEffectGraphGeneration, PostEffectGraphGenerationResize, VanillaPostEffect,
};

pub struct PostEffectGraphRuntime {
    generation: PostEffectGraphGeneration,
    depth_copies: RefCell<Option<PostEffectDepthCopies>>,
    vanilla_transparency_direct: bool,
}

pub struct PostEffectGraphRuntimeResize {
    generation: Option<PostEffectGraphGenerationResize>,
    depth_copies: Option<super::depth::DepthCopyReplacement>,
}

pub struct PostEffectTransparencyTargets<'a> {
    pub main_color: &'a wgpu::TextureView,
    pub main_depth: &'a wgpu::TextureView,
    pub translucent_color: &'a wgpu::TextureView,
    pub translucent_depth: &'a wgpu::TextureView,
    pub item_entity_color: &'a wgpu::TextureView,
    pub item_entity_depth: &'a wgpu::TextureView,
    pub particles_color: &'a wgpu::TextureView,
    pub particles_depth: &'a wgpu::TextureView,
    pub clouds_color: &'a wgpu::TextureView,
    pub clouds_depth: &'a wgpu::TextureView,
    pub weather_color: &'a wgpu::TextureView,
    pub weather_depth: &'a wgpu::TextureView,
    pub size: [u32; 2],
}

impl PostEffectGraphRuntime {
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        format: wgpu::TextureFormat,
        width: u32,
        height: u32,
        resources: &PostEffectResourceProjection,
    ) -> Result<Self> {
        let required_ids = VanillaPostEffect::REQUIRED.map(VanillaPostEffect::id);
        let generation = PostEffectGraphGeneration::new_for_graphs(
            device,
            queue,
            format,
            width,
            height,
            resources,
            &required_ids,
        )?;
        for effect in VanillaPostEffect::REQUIRED {
            if !generation.contains_graph(effect.id()) {
                bail!(
                    "selected post-effect catalog is missing required graph {}",
                    effect.id()
                );
            }
            let allowed_external: &[(&str, bool)] = match effect {
                VanillaPostEffect::Blur
                | VanillaPostEffect::Creeper
                | VanillaPostEffect::Spider
                | VanillaPostEffect::Invert => &[("minecraft:main", true)],
                VanillaPostEffect::EntityOutline => {
                    &[("minecraft:entity_outline", true), ("minecraft:main", true)]
                }
                VanillaPostEffect::Transparency => &[
                    ("minecraft:main", true),
                    ("minecraft:translucent", true),
                    ("minecraft:item_entity", true),
                    ("minecraft:particles", true),
                    ("minecraft:clouds", true),
                    ("minecraft:weather", true),
                ],
            };
            generation.validate_external_targets(effect.id(), allowed_external)?;
        }
        let vanilla_transparency_direct = resources_have_vanilla_26_1_transparency(resources);
        // On the default Vanilla 26.1 direct transparency path `execute_transparency()` is never
        // needed; defer allocating the 6 full-screen R32Float depth-copy textures until a custom
        // transparency graph (or explicit caller) actually executes it.
        let depth_copies = if vanilla_transparency_direct {
            None
        } else {
            Some(PostEffectDepthCopies::new(device, width, height)?)
        };
        Ok(Self {
            generation,
            depth_copies: RefCell::new(depth_copies),
            vanilla_transparency_direct,
        })
    }

    pub fn generation(&self) -> u64 {
        self.generation.generation()
    }

    pub fn uses_vanilla_transparency_direct_path(&self) -> bool {
        self.vanilla_transparency_direct
    }

    pub fn entity_outline_uses_main(&self) -> bool {
        self.generation
            .uses_target(VanillaPostEffect::EntityOutline.id(), "minecraft:main")
    }

    pub fn samples_target_depth(&self, effect: VanillaPostEffect, target_id: &str) -> bool {
        self.generation.samples_target_depth(effect.id(), target_id)
    }

    #[cfg(test)]
    pub(crate) fn has_depth_copies(&self) -> bool {
        self.depth_copies.borrow().is_some()
    }

    /// Reconciles a staged runtime against the live surface dimensions before committing it:
    /// validates target dimension/VRAM budgets for every graph (including unmaterialized ones)
    /// without allocating replacement GPU textures outside the reload error scope, and retires
    /// stale depth-copy surfaces so they reallocate lazily on demand.
    pub fn reconcile_staged_surface_size(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
    ) -> Result<()> {
        let screen_size = [width.max(1), height.max(1)];
        let max_dim = device.limits().max_texture_dimension_2d;
        if screen_size[0] > max_dim || screen_size[1] > max_dim {
            bail!(
                "post-effect depth copy dimensions {}x{} exceed device limit {max_dim}",
                screen_size[0],
                screen_size[1]
            );
        }
        self.generation
            .reconcile_staged_surface_size(device, queue, width, height)?;
        if self
            .depth_copies
            .get_mut()
            .as_ref()
            .is_some_and(|copies| copies.size() != screen_size)
        {
            if let Some(previous) = self.depth_copies.get_mut().take() {
                previous.retire(queue);
            }
        }
        Ok(())
    }

    pub fn prepare_resize(
        &self,
        device: &wgpu::Device,
        width: u32,
        height: u32,
    ) -> Result<PostEffectGraphRuntimeResize> {
        super::capture_gpu_errors(device, || {
            self.prepare_resize_in_scope(device, width, height)
        })
    }

    pub(crate) fn prepare_resize_in_scope(
        &self,
        device: &wgpu::Device,
        width: u32,
        height: u32,
    ) -> Result<PostEffectGraphRuntimeResize> {
        let depth_copies = self
            .depth_copies
            .borrow()
            .as_ref()
            .map(|copies| copies.prepare_resize_in_scope(device, width, height))
            .transpose()?
            .flatten();
        let generation = self
            .generation
            .prepare_resize_in_scope(device, width, height)?;
        Ok(PostEffectGraphRuntimeResize {
            generation,
            depth_copies,
        })
    }

    pub fn apply_resize(&mut self, resize: PostEffectGraphRuntimeResize) {
        if let Some(generation) = resize.generation {
            self.generation.apply_resize(generation);
        }
        if let Some(depth_copies) = self.depth_copies.get_mut().as_mut() {
            depth_copies.apply_resize(resize.depth_copies);
        }
    }

    pub fn apply_resize_with_retire(
        &mut self,
        queue: &wgpu::Queue,
        resize: PostEffectGraphRuntimeResize,
    ) {
        if let Some(generation) = resize.generation {
            self.generation.apply_resize_with_retire(queue, generation);
        }
        if let Some(depth_copies) = self.depth_copies.get_mut().as_mut() {
            depth_copies.apply_resize_with_retire(queue, resize.depth_copies);
        }
    }

    pub(crate) fn retire(&self, queue: &wgpu::Queue) {
        self.generation.retire(queue);
        if let Some(depth_copies) = self.depth_copies.borrow().as_ref() {
            depth_copies.retire(queue);
        }
    }

    fn ensure_depth_copies<'a>(
        slot: &'a mut Option<PostEffectDepthCopies>,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        size: [u32; 2],
    ) -> Result<&'a PostEffectDepthCopies> {
        if slot.is_none() {
            *slot = Some(PostEffectDepthCopies::new(device, size[0], size[1])?);
        }
        let depth_copies = slot.as_mut().expect("depth copies initialized above");
        if let Some(replacement) = depth_copies.prepare_resize_in_scope(device, size[0], size[1])? {
            depth_copies.apply_resize_with_retire(queue, Some(replacement));
        }
        Ok(depth_copies)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn execute_color_graph(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        effect: VanillaPostEffect,
        target_id: &str,
        color: &wgpu::TextureView,
        depth: Option<&wgpu::TextureView>,
        size: [u32; 2],
        globals: PostEffectGlobals,
    ) -> Result<(u64, u64)> {
        if self.generation.samples_target_depth(effect.id(), target_id) {
            if let Some(depth_source) = depth {
                let mut depth_copies_slot = self.depth_copies.borrow_mut();
                let depth_copies =
                    Self::ensure_depth_copies(&mut depth_copies_slot, device, queue, size)?;
                let depth_view = depth_copies.encode_slot(device, encoder, 0, depth_source);
                let external_targets = [(
                    target_id,
                    PostEffectExternalTarget {
                        color,
                        depth: Some(depth_view),
                        size,
                    },
                )];
                let graph_passes = self.generation.execute_with_targets(
                    device,
                    queue,
                    encoder,
                    effect.id(),
                    &external_targets,
                    globals,
                )?;
                return Ok((graph_passes, 1));
            }
        }
        let external_targets = [(
            target_id,
            PostEffectExternalTarget {
                color,
                depth: None,
                size,
            },
        )];
        let graph_passes = self.generation.execute_with_targets(
            device,
            queue,
            encoder,
            effect.id(),
            &external_targets,
            globals,
        )?;
        Ok((graph_passes, 0))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn execute_entity_outline(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        outline_color: &wgpu::TextureView,
        outline_depth: &wgpu::TextureView,
        main_color: &wgpu::TextureView,
        main_depth: &wgpu::TextureView,
        size: [u32; 2],
        globals: PostEffectGlobals,
    ) -> Result<(u64, u64)> {
        let id = VanillaPostEffect::EntityOutline.id();
        let needs_outline_depth = self
            .generation
            .samples_target_depth(id, "minecraft:entity_outline");
        let needs_main_depth = self.generation.samples_target_depth(id, "minecraft:main");
        if needs_outline_depth || needs_main_depth {
            let mut depth_copies_slot = self.depth_copies.borrow_mut();
            let depth_copies =
                Self::ensure_depth_copies(&mut depth_copies_slot, device, queue, size)?;
            let mut depth_copy_passes = 0_u64;
            let outline_depth_copy = needs_outline_depth.then(|| {
                depth_copy_passes += 1;
                depth_copies.encode_slot(device, encoder, 0, outline_depth)
            });
            let main_depth_copy = needs_main_depth.then(|| {
                depth_copy_passes += 1;
                depth_copies.encode_slot(device, encoder, 1, main_depth)
            });
            let external_targets = [
                (
                    "minecraft:entity_outline",
                    PostEffectExternalTarget {
                        color: outline_color,
                        depth: outline_depth_copy,
                        size,
                    },
                ),
                (
                    "minecraft:main",
                    PostEffectExternalTarget {
                        color: main_color,
                        depth: main_depth_copy,
                        size,
                    },
                ),
            ];
            let graph_passes = self.generation.execute_with_targets(
                device,
                queue,
                encoder,
                id,
                &external_targets,
                globals,
            )?;
            return Ok((graph_passes, depth_copy_passes));
        }
        let external_targets = [
            (
                "minecraft:entity_outline",
                PostEffectExternalTarget {
                    color: outline_color,
                    depth: None,
                    size,
                },
            ),
            (
                "minecraft:main",
                PostEffectExternalTarget {
                    color: main_color,
                    depth: None,
                    size,
                },
            ),
        ];
        let graph_passes = self.generation.execute_with_targets(
            device,
            queue,
            encoder,
            id,
            &external_targets,
            globals,
        )?;
        Ok((graph_passes, 0))
    }

    pub fn execute_transparency(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        targets: PostEffectTransparencyTargets<'_>,
        globals: PostEffectGlobals,
    ) -> Result<(u64, u64)> {
        let mut depth_copies_slot = self.depth_copies.borrow_mut();
        let depth_copies =
            Self::ensure_depth_copies(&mut depth_copies_slot, device, queue, targets.size)?;
        let depth_copy_passes = depth_copies.encode(
            device,
            encoder,
            [
                targets.main_depth,
                targets.translucent_depth,
                targets.item_entity_depth,
                targets.particles_depth,
                targets.clouds_depth,
                targets.weather_depth,
            ],
        );
        let [main_depth, translucent_depth, item_entity_depth, particles_depth, clouds_depth, weather_depth] =
            depth_copies.views();
        let size = targets.size;
        let external_targets = [
            (
                "minecraft:main",
                PostEffectExternalTarget {
                    color: targets.main_color,
                    depth: Some(main_depth),
                    size,
                },
            ),
            (
                "minecraft:translucent",
                PostEffectExternalTarget {
                    color: targets.translucent_color,
                    depth: Some(translucent_depth),
                    size,
                },
            ),
            (
                "minecraft:item_entity",
                PostEffectExternalTarget {
                    color: targets.item_entity_color,
                    depth: Some(item_entity_depth),
                    size,
                },
            ),
            (
                "minecraft:particles",
                PostEffectExternalTarget {
                    color: targets.particles_color,
                    depth: Some(particles_depth),
                    size,
                },
            ),
            (
                "minecraft:clouds",
                PostEffectExternalTarget {
                    color: targets.clouds_color,
                    depth: Some(clouds_depth),
                    size,
                },
            ),
            (
                "minecraft:weather",
                PostEffectExternalTarget {
                    color: targets.weather_color,
                    depth: Some(weather_depth),
                    size,
                },
            ),
        ];
        let graph_passes = self.generation.execute_with_targets(
            device,
            queue,
            encoder,
            VanillaPostEffect::Transparency.id(),
            &external_targets,
            globals,
        )?;
        Ok((graph_passes, depth_copy_passes))
    }
}

fn resources_have_vanilla_26_1_transparency(resources: &PostEffectResourceProjection) -> bool {
    let Some(graph) = resources.graph(VanillaPostEffect::Transparency.id()) else {
        return false;
    };
    let Some(final_target) = graph.internal_targets.get("minecraft:final") else {
        return false;
    };
    if graph.internal_targets.len() != 1
        || final_target.width.is_some()
        || final_target.height.is_some()
        || final_target.persistent
        || final_target.clear_color_argb != 0
        || graph.passes.len() != 2
    {
        return false;
    }

    let combine = &graph.passes[0];
    let expected_inputs = [
        ("Main", "minecraft:main", false),
        ("MainDepth", "minecraft:main", true),
        ("Translucent", "minecraft:translucent", false),
        ("TranslucentDepth", "minecraft:translucent", true),
        ("ItemEntity", "minecraft:item_entity", false),
        ("ItemEntityDepth", "minecraft:item_entity", true),
        ("Particles", "minecraft:particles", false),
        ("ParticlesDepth", "minecraft:particles", true),
        ("Clouds", "minecraft:clouds", false),
        ("CloudsDepth", "minecraft:clouds", true),
        ("Weather", "minecraft:weather", false),
        ("WeatherDepth", "minecraft:weather", true),
    ];
    if combine.vertex_shader != "minecraft:core/screenquad"
        || combine.fragment_shader != "minecraft:post/transparency"
        || combine.output != "minecraft:final"
        || !combine.uniforms.is_empty()
        || combine.inputs.len() != expected_inputs.len()
        || !combine.inputs.iter().zip(expected_inputs).all(
            |(input, (sampler_name, target, use_depth_buffer))| {
                matches!(
                    input,
                    PostEffectInput::Target {
                        sampler_name: actual_sampler,
                        target: actual_target,
                        use_depth_buffer: actual_depth,
                        bilinear: false,
                    } if actual_sampler == sampler_name
                        && actual_target == target
                        && *actual_depth == use_depth_buffer
                )
            },
        )
    {
        return false;
    }

    let blit = &graph.passes[1];
    if blit.vertex_shader != "minecraft:core/screenquad"
        || blit.fragment_shader != "minecraft:post/blit"
        || blit.output != "minecraft:main"
        || !matches!(
            blit.inputs.as_slice(),
            [PostEffectInput::Target {
                sampler_name,
                target,
                use_depth_buffer: false,
                bilinear: false,
            }] if sampler_name == "In" && target == "minecraft:final"
        )
        || !matches!(
            blit.uniforms.get("BlitConfig").map(Vec::as_slice),
            Some([uniform]) if uniform.value == PostEffectUniformValue::Vec4([1.0; 4])
        )
        || blit.uniforms.len() != 1
    {
        return false;
    }

    [
        (
            "minecraft:core/screenquad",
            ShaderStage::Vertex,
            "c4a7088b7fb8fe75793f9499597426ee32b989c3e972f221fc9e9c8a6cc0a55e",
        ),
        (
            "minecraft:post/transparency",
            ShaderStage::Fragment,
            "f2fbfa88584afe39fd0ecba7e530b8c5faa35177ef4ea73eda636be145dd2c8a",
        ),
        (
            "minecraft:post/blit",
            ShaderStage::Fragment,
            "5be94ececa9950834ff5b2864efbd1946fc0342f882f5b8a929e18412388a06b",
        ),
    ]
    .into_iter()
    .all(|(id, stage, expected_sha256)| {
        let key = ShaderSourceKey {
            id: id.to_string(),
            stage,
        };
        resources.shader(&key).is_some_and(|shader| {
            let digest = Sha256::digest(shader.source.as_bytes());
            let mut hex = String::with_capacity(digest.len() * 2);
            for byte in digest {
                use std::fmt::Write as _;
                let _ = write!(hex, "{byte:02x}");
            }
            hex == expected_sha256
        })
    })
}
