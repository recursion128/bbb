use anyhow::{bail, Context, Result};
use bbb_render_types::{CoreShaderSourceProjection, PostEffectResourceProjection};

use crate::{
    post_effect_graph::PostEffectGraphRuntime,
    renderer::{CorePipelines, PackResources},
    Renderer,
};

/// The accepted resource generation, kept whole while a reload stages the next one in the
/// renderer. Commit drops it; a failed stage puts it back, so no owner is re-decoded or
/// re-uploaded and no mixed generation escapes the render-thread barrier.
pub(crate) struct RendererResourceReloadCheckpoint {
    pack: PackResources,
    // Font uploads rewrap live chat; rollback restores the accepted wrapping.
    chat_lines: Vec<crate::hud::HudChatLine>,
    pipelines: Option<CorePipelines>,
    core_shader_generation: Option<u64>,
    post_effect_graphs: Option<Option<PostEffectGraphRuntime>>,
    counters: crate::RendererCounters,
}

type ValidationSlot = std::sync::Arc<std::sync::Mutex<Option<std::result::Result<(), String>>>>;

#[cfg(target_arch = "wasm32")]
type PendingWebGpuValidation =
    std::pin::Pin<Box<dyn std::future::Future<Output = std::result::Result<(), String>>>>;

/// Candidate GPU resource generation staged off the active renderer state until GPU validation
/// completes. While staged, `Renderer` keeps rendering with the last validated generation, and
/// overlapping reloads cannot retire or corrupt the active working generation.
pub struct StagedResourceReload<T> {
    candidate: RendererResourceReloadCheckpoint,
    baseline_atlas_reallocations: u64,
    payload: T,
    validation: ValidationSlot,
    #[cfg(target_arch = "wasm32")]
    pending_validation: Option<PendingWebGpuValidation>,
}

impl<T> StagedResourceReload<T> {
    /// Returns `Some(Ok(()))` when GPU validation passed, `Some(Err(msg))` when GPU validation or
    /// allocation failed, or `None` while asynchronous WebGPU error-scope validation is pending.
    pub fn poll_validation(&self) -> Option<std::result::Result<(), String>> {
        self.validation.lock().ok()?.clone()
    }

    pub fn payload(&self) -> &T {
        &self.payload
    }

    pub fn map_payload<U>(self, map: impl FnOnce(T) -> U) -> StagedResourceReload<U> {
        StagedResourceReload {
            candidate: self.candidate,
            baseline_atlas_reallocations: self.baseline_atlas_reallocations,
            payload: map(self.payload),
            validation: self.validation,
            #[cfg(target_arch = "wasm32")]
            pending_validation: self.pending_validation,
        }
    }

    #[cfg(target_arch = "wasm32")]
    pub fn spawn_validation(&mut self, on_resolved: impl FnOnce() + 'static) {
        let Some(future) = self.pending_validation.take() else {
            return;
        };
        let slot = std::sync::Arc::clone(&self.validation);
        wasm_bindgen_futures::spawn_local(async move {
            let status = future.await;
            if let Ok(mut guard) = slot.lock() {
                *guard = Some(status);
            }
            on_resolved();
        });
    }

    #[cfg(target_arch = "wasm32")]
    pub async fn wait_validation_async(&mut self) -> Result<()> {
        if let Some(future) = self.pending_validation.take() {
            let status = future.await;
            if let Ok(mut guard) = self.validation.lock() {
                *guard = Some(status.clone());
            }
            return status.map_err(|msg| anyhow::anyhow!("{msg}"));
        }
        match self.poll_validation() {
            Some(Ok(())) => Ok(()),
            Some(Err(msg)) => Err(anyhow::anyhow!("{msg}")),
            None => bail!("staged WebGPU resource reload validation did not start"),
        }
    }
}

impl Renderer {
    pub(crate) fn reload_core_shaders(
        &mut self,
        resources: &CoreShaderSourceProjection,
        allow_embedded_fallback: bool,
    ) -> Result<()> {
        let shaders = crate::renderer::SelectedCoreShaders::adapt(
            resources,
            self.terrain_texture_filtering,
            allow_embedded_fallback,
        )?;
        let next = (shaders != self.pipelines.shaders)
            .then(|| {
                crate::post_effect_graph::capture_gpu_errors(&self.device, || {
                    crate::renderer::CorePipelines::new(&self.core_pipeline_layouts(), shaders)
                })
            })
            .transpose()?;
        if let Some(next) = next {
            let entity_vertex_layout_changed = next.shaders.uses_embedded_entity()
                != self.pipelines.shaders.uses_embedded_entity();
            let previous = std::mem::replace(&mut self.pipelines, next);
            if entity_vertex_layout_changed {
                self.refresh_entity_model_meshes();
            }
            if let Some(checkpoint) = self.resource_reload_checkpoint.as_mut() {
                checkpoint.pipelines.get_or_insert(previous);
            }
        }
        self.core_shader_generation = Some(resources.generation());
        Ok(())
    }

    pub fn core_shader_generation(&self) -> Option<u64> {
        self.core_shader_generation
    }

    pub(crate) fn reload_post_effect_graphs(
        &mut self,
        resources: &PostEffectResourceProjection,
    ) -> Result<()> {
        let next = PostEffectGraphRuntime::new(
            &self.device,
            &self.queue,
            self.config.format,
            self.config.width,
            self.config.height,
            resources,
        )?;
        let previous = self.post_effect_graphs.replace(next);
        if let Some(checkpoint) = self.resource_reload_checkpoint.as_mut() {
            if checkpoint.post_effect_graphs.is_none() {
                checkpoint.post_effect_graphs = Some(previous);
            } else if let Some(replaced) = previous {
                replaced.retire(&self.queue);
            }
        } else if let Some(replaced) = previous {
            replaced.retire(&self.queue);
        }
        Ok(())
    }

    pub fn post_effect_graph_generation(&self) -> Option<u64> {
        self.post_effect_graphs
            .as_ref()
            .map(PostEffectGraphRuntime::generation)
    }

    /// Installs one CPU-prepared shader generation and any generation-matched
    /// renderer resources synchronously in a single render-thread transaction.
    /// WebGPU callers must use `stage_shader_resource_reload` and await/poll
    /// asynchronous WebGPU validation before committing.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn transactional_shader_resource_reload<T>(
        &mut self,
        resources: &PostEffectResourceProjection,
        allow_embedded_fallback: bool,
        apply: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        let staged =
            self.stage_shader_resource_reload(resources, allow_embedded_fallback, apply)?;
        self.commit_staged_resource_reload(staged)
    }

    /// Stages one CPU-prepared shader generation and generation-matched renderer
    /// resources into a candidate generation without replacing the active
    /// validated generation until `commit_staged_resource_reload` is called.
    pub fn stage_shader_resource_reload<T>(
        &mut self,
        resources: &PostEffectResourceProjection,
        allow_embedded_fallback: bool,
        apply: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<StagedResourceReload<T>> {
        if resources.core_shader_sources().generation() != resources.generation() {
            bail!(
                "core shader generation {} does not match post-effect generation {}",
                resources.core_shader_sources().generation(),
                resources.generation()
            );
        }
        self.stage_resource_reload(|renderer| {
            renderer
                .reload_core_shaders(resources.core_shader_sources(), allow_embedded_fallback)
                .context("compile core shader pipelines during resource reload")?;
            renderer
                .reload_post_effect_graphs(resources)
                .context("compile post-effect graphs during resource reload")?;
            apply(renderer)
        })
    }

    /// Commits a validated staged candidate generation onto the renderer,
    /// reconciling any surface resize that happened while validation ran, and
    /// retiring the replaced generation.
    pub fn commit_staged_resource_reload<T>(
        &mut self,
        mut staged: StagedResourceReload<T>,
    ) -> Result<T> {
        match staged.poll_validation() {
            Some(Ok(())) => {}
            Some(Err(error)) => {
                self.discard_staged_resource_reload(staged);
                bail!("{error}");
            }
            None => {
                self.discard_staged_resource_reload(staged);
                bail!("cannot commit staged resource reload before GPU validation completes");
            }
        }
        if let Some(Some(graphs)) = staged.candidate.post_effect_graphs.as_mut() {
            if let Err(error) = graphs.reconcile_staged_surface_size(
                &self.device,
                &self.queue,
                self.config.width,
                self.config.height,
            ) {
                self.retire_reload_checkpoint(staged.candidate);
                return Err(error)
                    .context("reconcile staged post-effect graphs to current surface");
            }
        }
        let previous_pack = std::mem::replace(&mut self.pack, staged.candidate.pack);
        previous_pack.retire(&self.queue);
        if let Some(pipelines) = staged.candidate.pipelines {
            self.pipelines = pipelines;
            self.pipelines
                .hud_gui
                .update_gui_extent(&self.queue, self.gui_projection_extent());
        }
        self.core_shader_generation = staged.candidate.core_shader_generation;
        if let Some(post_effect_graphs) = staged.candidate.post_effect_graphs {
            if let Some(previous_graphs) =
                std::mem::replace(&mut self.post_effect_graphs, post_effect_graphs)
            {
                previous_graphs.retire(&self.queue);
            }
        }
        self.rebuild_chat_lines();
        self.mark_hud_dirty();
        self.rebuild_first_person_player_arm_meshes();
        self.refresh_entity_model_meshes();
        self.sky.refresh_celestials(
            &self.device,
            &mut self.frame_uploads,
            self.pack.celestial_atlas.as_ref(),
        );
        self.restore_cloud_uniform_after_resource_reload();
        let atlas_reallocations_delta = staged
            .candidate
            .counters
            .atlas_reallocations
            .saturating_sub(staged.baseline_atlas_reallocations);
        if atlas_reallocations_delta > 0 {
            self.counters.atlas_pages = staged.candidate.counters.atlas_pages;
            self.counters.atlas_width = staged.candidate.counters.atlas_width;
            self.counters.atlas_height = staged.candidate.counters.atlas_height;
            self.counters.atlas_reallocations = self
                .counters
                .atlas_reallocations
                .saturating_add(atlas_reallocations_delta);
        }
        let crosshair = self
            .pack
            .gui_sprites
            .get("hud/crosshair")
            .map_or((0, 0), |sprite| (sprite.width, sprite.height));
        self.counters.hud_crosshair_width = crosshair.0;
        self.counters.hud_crosshair_height = crosshair.1;
        self.counters.item_model_resident_bytes = 0;
        self.counters.map_texture_resident_bytes = 0;
        self.sync_panorama_resource_counters();
        Ok(staged.payload)
    }

    /// Discards an uncommitted staged candidate generation and retires its GPU
    /// objects while keeping the active validated generation untouched.
    pub fn discard_staged_resource_reload<T>(
        &mut self,
        #[cfg_attr(not(target_arch = "wasm32"), allow(unused_mut))]
        mut staged: StagedResourceReload<T>,
    ) {
        #[cfg(target_arch = "wasm32")]
        if let Some(future) = staged.pending_validation.take() {
            wasm_bindgen_futures::spawn_local(async move {
                let _ = future.await;
            });
        }
        self.retire_reload_checkpoint(staged.candidate);
    }

    /// Runs renderer-owned resource updates as one synchronous all-or-nothing
    /// transaction. Crate-internal focused tests also use this to inject
    /// failures between individual owners.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) fn transactional_resource_reload<T>(
        &mut self,
        apply: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        let staged = self.stage_resource_reload(apply)?;
        self.commit_staged_resource_reload(staged)
    }

    pub(crate) fn stage_resource_reload<T>(
        &mut self,
        apply: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<StagedResourceReload<T>> {
        if let Ok(mut guard) = self.uncaptured_gpu_error.lock() {
            *guard = None;
        }
        self.begin_resource_reload()?;
        let oom_scope = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation_scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let apply_result = apply(self);
        let validation_future = validation_scope.pop();
        let oom_future = oom_scope.pop();

        #[cfg(not(target_arch = "wasm32"))]
        let scope_error = {
            if let Err(poll_err) = self
                .device
                .poll(wgpu::PollType::wait_indefinitely())
                .context("wait for resource GPU validation")
            {
                Some(poll_err)
            } else {
                let validation = pollster::block_on(validation_future);
                let oom = pollster::block_on(oom_future);
                if let Some(error) = validation {
                    Some(anyhow::anyhow!("resource GPU validation failed: {error}"))
                } else {
                    oom.map(|error| anyhow::anyhow!("resource GPU allocation failed: {error}"))
                }
            }
        };
        #[cfg(target_arch = "wasm32")]
        let scope_error: Option<anyhow::Error> = None;

        let uncaptured_error = self
            .uncaptured_gpu_error
            .lock()
            .ok()
            .and_then(|mut guard| guard.take());
        let final_result = match (apply_result, scope_error, uncaptured_error) {
            (Err(err), _, _) => Err(err),
            (Ok(_), Some(gpu_error), _) => Err(gpu_error),
            (Ok(_), None, Some(gpu_error)) => Err(anyhow::anyhow!(
                "resource GPU validation failed during reload: {gpu_error}"
            )),
            (Ok(value), None, None) => Ok(value),
        };
        match final_result {
            Ok(payload) => {
                let baseline_atlas_reallocations = self
                    .resource_reload_checkpoint
                    .as_ref()
                    .map_or(0, |checkpoint| checkpoint.counters.atlas_reallocations);
                let candidate = self.detach_staged_reload();
                #[cfg(not(target_arch = "wasm32"))]
                let validation = std::sync::Arc::new(std::sync::Mutex::new(Some(Ok(()))));
                #[cfg(target_arch = "wasm32")]
                let validation = std::sync::Arc::new(std::sync::Mutex::new(None));
                #[cfg(target_arch = "wasm32")]
                let pending_validation: Option<PendingWebGpuValidation> =
                    Some(Box::pin(async move {
                        let validation = validation_future.await;
                        let oom = oom_future.await;
                        if let Some(err) = validation {
                            Err(format!("WebGPU validation failed: {err}"))
                        } else if let Some(err) = oom {
                            Err(format!("WebGPU allocation failed: {err}"))
                        } else {
                            Ok(())
                        }
                    }));
                Ok(StagedResourceReload {
                    candidate,
                    baseline_atlas_reallocations,
                    payload,
                    validation,
                    #[cfg(target_arch = "wasm32")]
                    pending_validation,
                })
            }
            Err(error) => {
                #[cfg(target_arch = "wasm32")]
                wasm_bindgen_futures::spawn_local(async move {
                    let _ = validation_future.await;
                    let _ = oom_future.await;
                });
                self.rollback_resource_reload();
                Err(error)
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn stage_resource_reload_with_manual_validation_for_test<T>(
        &mut self,
        apply: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<(StagedResourceReload<T>, ValidationSlot)> {
        let mut staged = self.stage_resource_reload(apply)?;
        let handle = std::sync::Arc::new(std::sync::Mutex::new(None));
        staged.validation = std::sync::Arc::clone(&handle);
        Ok((staged, handle))
    }

    fn detach_staged_reload(&mut self) -> RendererResourceReloadCheckpoint {
        let checkpoint = self
            .resource_reload_checkpoint
            .take()
            .expect("staged reload detach without a checkpoint");
        let candidate_pack = std::mem::replace(&mut self.pack, checkpoint.pack);
        let candidate_chat_lines =
            std::mem::replace(&mut self.hud_chat_lines, checkpoint.chat_lines);
        let candidate_pipelines = checkpoint
            .pipelines
            .map(|previous| std::mem::replace(&mut self.pipelines, previous));
        let candidate_core_shader_generation = std::mem::replace(
            &mut self.core_shader_generation,
            checkpoint.core_shader_generation,
        );
        let candidate_post_effect_graphs = checkpoint
            .post_effect_graphs
            .map(|previous| std::mem::replace(&mut self.post_effect_graphs, previous));
        let candidate_counters = std::mem::replace(&mut self.counters, checkpoint.counters);
        self.reconcile_active_surface_extents();
        self.mark_hud_dirty();
        self.sync_panorama_resource_counters();
        self.sky.refresh_celestials(
            &self.device,
            &mut self.frame_uploads,
            self.pack.celestial_atlas.as_ref(),
        );
        self.restore_cloud_uniform_after_resource_reload();
        RendererResourceReloadCheckpoint {
            pack: candidate_pack,
            chat_lines: candidate_chat_lines,
            pipelines: candidate_pipelines,
            core_shader_generation: candidate_core_shader_generation,
            post_effect_graphs: candidate_post_effect_graphs,
            counters: candidate_counters,
        }
    }

    fn reconcile_active_surface_extents(&mut self) {
        self.pipelines
            .hud_gui
            .update_gui_extent(&self.queue, self.gui_projection_extent());
        if let Some(graphs) = self.post_effect_graphs.as_mut() {
            if let Ok(resize) =
                graphs.prepare_resize(&self.device, self.config.width, self.config.height)
            {
                graphs.apply_resize_with_retire(&self.queue, resize);
            }
        }
    }

    fn retire_reload_checkpoint(&self, checkpoint: RendererResourceReloadCheckpoint) {
        checkpoint.pack.retire(&self.queue);
        if let Some(Some(previous_graphs)) = checkpoint.post_effect_graphs {
            previous_graphs.retire(&self.queue);
        }
    }

    pub(super) fn resource_reload_in_progress(&self) -> bool {
        self.resource_reload_checkpoint.is_some()
    }

    fn begin_resource_reload(&mut self) -> Result<()> {
        assert!(
            self.resource_reload_checkpoint.is_none(),
            "renderer resource reload transactions cannot nest"
        );
        let next = PackResources::new(
            &self.pack_context(),
            self.pack.item_model_residency.empty_for_resource_reload(),
            self.pack
                .entity_geometry
                .empty_for_resource_reload(&self.device),
        )?;
        let pack = std::mem::replace(&mut self.pack, next);
        self.resource_reload_checkpoint = Some(RendererResourceReloadCheckpoint {
            pack,
            chat_lines: self.hud_chat_lines.clone(),
            pipelines: None,
            core_shader_generation: self.core_shader_generation,
            post_effect_graphs: None,
            counters: self.counters.clone(),
        });
        Ok(())
    }

    fn rollback_resource_reload(&mut self) {
        let checkpoint = self
            .resource_reload_checkpoint
            .take()
            .expect("resource reload rollback without a checkpoint");
        self.restore_reload_checkpoint(checkpoint);
    }

    fn restore_reload_checkpoint(&mut self, checkpoint: RendererResourceReloadCheckpoint) {
        let aborted_pack = std::mem::replace(&mut self.pack, checkpoint.pack);
        aborted_pack.retire(&self.queue);
        self.hud_chat_lines = checkpoint.chat_lines;
        if let Some(pipelines) = checkpoint.pipelines {
            self.pipelines = pipelines;
        }
        self.core_shader_generation = checkpoint.core_shader_generation;
        if let Some(post_effect_graphs) = checkpoint.post_effect_graphs {
            if let Some(aborted_graphs) =
                std::mem::replace(&mut self.post_effect_graphs, post_effect_graphs)
            {
                aborted_graphs.retire(&self.queue);
            }
        }
        self.counters = checkpoint.counters;
        self.reconcile_active_surface_extents();
        self.mark_hud_dirty();
        self.sync_panorama_resource_counters();
        self.sky.refresh_celestials(
            &self.device,
            &mut self.frame_uploads,
            self.pack.celestial_atlas.as_ref(),
        );
        // Cloud dimensions are written to a permanent uniform buffer. Restore
        // its contents after restoring the exact previous CPU texture owner.
        self.restore_cloud_uniform_after_resource_reload();
    }
}

#[cfg(test)]
mod tests {
    mod gui_highlight;
    use std::{
        collections::{BTreeMap, BTreeSet},
        sync::Arc,
    };

    use anyhow::{anyhow, Result};
    use bbb_render_types::{CoreShaderSourceProjection, PostEffectResourceProjection};

    use crate::{
        entity_model_texture_refs, ClearColor, EntityModelTextureImage, HudAsciiGlyph,
        HudChatMessage, HudComponentTextRun, HudCrosshairAttackIndicator, HudFontGlyphBook,
        HudFontGlyphMap, HudVignette, ParticleSpriteUv, ParticleUvRect, Renderer,
    };

    #[test]
    fn shader_resource_generation_rejects_mismatched_projection_atomically() {
        let Some(mut renderer) = Renderer::new_offscreen(32, 32) else {
            return;
        };
        let previous_core = renderer.core_shader_generation();
        let previous_post = renderer.post_effect_graph_generation();
        let resources = PostEffectResourceProjection::new(
            2,
            Arc::new(BTreeMap::new()),
            Arc::new(BTreeSet::new()),
            CoreShaderSourceProjection::new(1, Arc::new(BTreeMap::new())),
            Arc::new(BTreeMap::new()),
        );

        let error = renderer
            .transactional_shader_resource_reload(&resources, false, |_| Ok(()))
            .expect_err("mismatched shader generation should be rejected");
        assert!(error
            .to_string()
            .contains("core shader generation 1 does not match post-effect generation 2"));
        assert_eq!(renderer.core_shader_generation(), previous_core);
        assert_eq!(renderer.post_effect_graph_generation(), previous_post);
    }

    #[test]
    #[ignore = "requires local vanilla 26.1 resources and a GPU adapter"]
    fn local_shader_resource_generation_commits_and_rolls_back_as_one_owner() {
        let Some(mut renderer) = Renderer::new_offscreen(32, 32) else {
            return;
        };
        let roots = bbb_client_assets::PackRoots::from_environment()
            .expect("discover local Vanilla resources");
        let selected = roots.selected_client_packs_or_unmanaged();
        let first_roots = roots
            .clone()
            .with_client_resource_generation(91, selected.clone())
            .expect("prepare first selected generation");
        let second_roots = roots
            .with_client_resource_generation(92, selected)
            .expect("prepare second selected generation");
        let first = bbb_client_assets::PostEffectCatalog::load(&first_roots)
            .expect("prepare first shader resource generation")
            .renderer_projection();
        let second = bbb_client_assets::PostEffectCatalog::load(&second_roots)
            .expect("prepare second shader resource generation")
            .renderer_projection();

        renderer
            .transactional_shader_resource_reload(&first, false, |_| Ok(()))
            .expect("install first shader resource generation");
        assert_eq!(renderer.core_shader_generation(), Some(91));
        assert_eq!(renderer.post_effect_graph_generation(), Some(91));
        renderer.counters.draw_calls = 123;

        renderer
            .transactional_shader_resource_reload(&second, false, |renderer| -> Result<()> {
                renderer.counters.draw_calls = 999;
                anyhow::bail!("injected failure after shader generation commit")
            })
            .expect_err("later owner failure should roll back the whole shader generation");
        assert_eq!(renderer.core_shader_generation(), Some(91));
        assert_eq!(renderer.post_effect_graph_generation(), Some(91));
        assert_eq!(renderer.counters.draw_calls, 123);

        renderer
            .transactional_shader_resource_reload(&second, false, |_| Ok(()))
            .expect("install second shader resource generation");
        assert_eq!(renderer.core_shader_generation(), Some(92));
        assert_eq!(renderer.post_effect_graph_generation(), Some(92));
    }

    #[test]
    fn injected_failure_after_each_reload_stage_restores_exact_accepted_owners() {
        let Some(mut renderer) = Renderer::new_offscreen(32, 32) else {
            return;
        };
        let old_rgba = [255, 0, 0, 255].repeat(16);
        renderer
            .add_test_gui_sprite("hud/crosshair", 4, 4, &old_rgba)
            .expect("old crosshair");
        renderer
            .add_test_gui_sprite(
                "hud/crosshair_attack_indicator_full",
                16,
                16,
                &[0, 255, 0, 255].repeat(256),
            )
            .expect("old full attack indicator");
        renderer.set_hud_crosshair_attack_indicator(HudCrosshairAttackIndicator::Full);
        for fail_after in 0..6 {
            let previous_counters = renderer.counters().clone();
            let error = renderer
                .transactional_resource_reload(|renderer| -> Result<()> {
                    renderer.upload_particle_atlas(
                        1,
                        1,
                        &[255, 255, 255, 255],
                        vec![ParticleSpriteUv {
                            uv: ParticleUvRect {
                                min: [0.0, 0.0],
                                max: [1.0, 1.0],
                            },
                            has_translucent: false,
                        }],
                    )?;
                    renderer.upload_item_atlas(1, 1, &[255, 255, 255, 255])?;
                    fail_at(0, fail_after)?;

                    renderer.upload_terrain_texture_atlas(2, 2, &[255; 16])?;
                    fail_at(1, fail_after)?;

                    renderer.add_test_gui_sprite(
                        "hud/crosshair",
                        2,
                        2,
                        &[0, 0, 255, 255].repeat(4),
                    )?;
                    renderer.add_test_gui_sprite(
                        "hud/crosshair_attack_indicator_full",
                        16,
                        16,
                        &[255, 0, 255, 255].repeat(256),
                    )?;
                    fail_at(2, fail_after)?;

                    let texture = entity_model_texture_refs()[0];
                    let rgba = vec![255; (texture.size[0] * texture.size[1] * 4) as usize];
                    renderer.upload_entity_model_textures(&[EntityModelTextureImage::new(
                        texture, rgba,
                    )])?;
                    fail_at(3, fail_after)?;

                    renderer.upload_end_sky_texture(1, 1, &[255, 255, 255, 255])?;
                    fail_at(4, fail_after)?;

                    renderer.invalidate_map_texture_residency();
                    renderer.invalidate_item_model_resources();
                    fail_at(5, fail_after)
                })
                .expect_err("injected stage failure");
            assert_eq!(
                error.to_string(),
                format!("injected failure after stage {fail_after}")
            );
            assert!(renderer.pack.particle_atlas.is_none());
            assert!(renderer.pack.item_entity_atlas.is_none());
            assert!(renderer.pack.entity_model_texture_atlas.is_none());
            assert!(renderer.pack.end_sky_texture.is_none());
            assert_eq!(renderer.counters(), previous_counters);

            let pixels = renderer
                .render_offscreen_frame()
                .expect("frame after rollback");
            let center = pixels.pixel(16, 16);
            assert!(
                center[0] > 128 && center[2] < 128,
                "rollback should retain the old red HUD owner, got {center:?}"
            );
            let attack_indicator = pixels.pixel(16, 25);
            assert!(
                attack_indicator[1] > 128 && attack_indicator[0] < 128 && attack_indicator[2] < 128,
                "rollback should retain the old green attack indicator, got {attack_indicator:?}"
            );
        }
    }

    #[test]
    fn reload_installs_one_whole_generation_and_failure_keeps_the_accepted_one() {
        let scene = || -> Option<Renderer> {
            let mut renderer = Renderer::new_offscreen(32, 32)?;
            let vertex = |position| {
                crate::gpu::TerrainGpuVertex::pack(
                    position,
                    [0.5, 0.5],
                    0x00F0_00F0,
                    crate::terrain::TerrainTint::WHITE,
                    1.0,
                    1.0,
                )
            };
            renderer.show_test_terrain_mesh(crate::terrain::TerrainMesh {
                vertices: vec![
                    vertex([-0.75, -0.75, 0.0]),
                    vertex([0.75, -0.75, 0.0]),
                    vertex([0.75, 0.75, 0.0]),
                    vertex([-0.75, 0.75, 0.0]),
                ],
                indices: vec![0, 1, 2, 0, 2, 3],
                source_sections: 1,
                opaque_faces: 1,
                ..crate::terrain::TerrainMesh::default()
            });
            Some(renderer)
        };
        let upload = |renderer: &mut Renderer, terrain: [u8; 4], crosshair: [u8; 4]| {
            renderer.upload_terrain_texture_atlas(1, 1, &terrain)?;
            renderer.add_test_gui_sprite("hud/crosshair", 4, 4, &crosshair.repeat(16))
        };
        let frame = |renderer: &mut Renderer| {
            renderer.render_offscreen_frame().unwrap();
            renderer.render_offscreen_frame().unwrap().rgba
        };
        let Some(mut renderer) = scene() else {
            return;
        };
        upload(&mut renderer, [255, 0, 0, 255], [0, 255, 0, 255]).unwrap();
        renderer
            .upload_particle_atlas(
                1,
                1,
                &[255; 4],
                vec![ParticleSpriteUv {
                    uv: ParticleUvRect {
                        min: [0.0, 0.0],
                        max: [1.0, 1.0],
                    },
                    has_translucent: false,
                }],
            )
            .unwrap();
        let accepted = frame(&mut renderer);

        renderer
            .transactional_resource_reload(|renderer| -> Result<()> {
                upload(renderer, [0, 0, 255, 255], [255, 0, 255, 255])?;
                Err(anyhow!("injected failure after every upload"))
            })
            .expect_err("injected reload failure");
        assert!(renderer.pack.particle_atlas.is_some());
        assert!(
            frame(&mut renderer) == accepted,
            "rollback keeps the accepted terrain atlas and HUD"
        );

        renderer
            .transactional_resource_reload(|renderer| {
                upload(renderer, [0, 0, 255, 255], [255, 0, 255, 255])
            })
            .expect("commit reload");
        assert!(renderer.resource_reload_checkpoint.is_none());
        assert!(
            renderer.pack.particle_atlas.is_none(),
            "an owner the new generation did not upload is gone"
        );
        let mut fresh = scene().unwrap();
        upload(&mut fresh, [0, 0, 255, 255], [255, 0, 255, 255]).unwrap();
        let committed = frame(&mut renderer);
        assert!(committed != accepted);
        assert!(
            committed == frame(&mut fresh),
            "the committed generation is the uploaded one"
        );
    }

    #[test]
    fn failed_vignette_reload_restores_the_previous_pixel_owner() {
        let Some(mut renderer) = Renderer::new_offscreen(16, 16) else {
            return;
        };
        renderer.set_clear_color(ClearColor {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 1.0,
        });
        renderer.set_hud_vignette(Some(HudVignette {
            brightness: 0.5,
            border_warning_strength: 0.5,
            color: [0.25, 0.5, 0.75],
        }));
        renderer
            .upload_hud_vignette_texture(1, 1, &[255, 255, 255, 255], true, false)
            .expect("old vignette");
        let before = renderer
            .render_offscreen_frame()
            .expect("frame before reload")
            .pixel(2, 2);

        renderer
            .transactional_resource_reload(|renderer| -> Result<()> {
                renderer.upload_hud_vignette_texture(1, 1, &[0, 0, 0, 255], true, false)?;
                Err(anyhow!("injected vignette failure"))
            })
            .expect_err("injected reload failure");

        let after = renderer
            .render_offscreen_frame()
            .expect("frame after rollback")
            .pixel(2, 2);
        assert_eq!(after, before);
    }

    #[test]
    fn failed_spyglass_scope_reload_restores_the_previous_pixel_owner() {
        let Some(mut renderer) = Renderer::new_offscreen(16, 16) else {
            return;
        };
        renderer.set_hud_spyglass_scope(Some(crate::HudSpyglassScope { scale: 1.0 }));
        renderer
            .upload_gui_texture(
                "textures/misc/spyglass_scope.png",
                1,
                1,
                &[255, 0, 0, 255],
                crate::StandaloneTextureSampling::default(),
            )
            .expect("old scope");
        let before = renderer
            .render_offscreen_frame()
            .expect("frame before reload")
            .pixel(8, 8);

        renderer
            .transactional_resource_reload(|renderer| -> Result<()> {
                renderer.upload_gui_texture(
                    "textures/misc/spyglass_scope.png",
                    1,
                    1,
                    &[0, 0, 255, 255],
                    crate::StandaloneTextureSampling::default(),
                )?;
                Err(anyhow!("injected scope failure"))
            })
            .expect_err("injected reload failure");

        let after = renderer
            .render_offscreen_frame()
            .expect("frame after rollback")
            .pixel(8, 8);
        assert_eq!(after, before);
        assert!(after[0] > 128 && after[2] < 128);
    }

    #[test]
    fn failed_hud_font_reload_restores_exact_book_and_wrapped_chat_cache() {
        let Some(mut renderer) = Renderer::new_offscreen(32, 32) else {
            return;
        };
        let mut old_glyphs = HudFontGlyphMap::new();
        old_glyphs.insert_first_wins(
            'a',
            HudAsciiGlyph {
                advance: 6.0,
                ..HudAsciiGlyph::default()
            },
        );
        let mut old_custom_glyphs = HudFontGlyphMap::new();
        old_custom_glyphs.insert_first_wins(
            'a',
            HudAsciiGlyph {
                advance: 9.0,
                ..HudAsciiGlyph::default()
            },
        );
        old_glyphs.set_missing_glyph(HudAsciiGlyph {
            advance: 6.0,
            width: 5,
            height: 8,
            ..Default::default()
        });
        old_glyphs.insert_first_wins(
            '1',
            HudAsciiGlyph {
                advance: 2.5,
                ..Default::default()
            },
        );
        let old_fonts = HudFontGlyphBook::from_fonts(
            "minecraft:default",
            std::collections::BTreeMap::from([
                ("example:old".to_string(), old_custom_glyphs),
                ("minecraft:default".to_string(), old_glyphs),
            ]),
        );
        renderer
            .upload_hud_font_atlas(1, 1, &[255, 255, 255, 255], old_fonts)
            .expect("old font");
        renderer.set_default_text_right_to_left(false);
        renderer.set_hud_chat_messages(vec![HudChatMessage {
            display_sequence: 1,
            added_tick: 0,
            runs: vec![HudComponentTextRun {
                visual: crate::HudStyledTextRun::plain("a".repeat(60)),
                font: Some("example:old".to_string()),
            }],
            interactions: Vec::new(),
            tag: None,
        }]);
        let previous_lines = renderer.hud_chat_lines.clone();
        let previous_fonts = renderer.pack.hud_font_book.clone();
        let previous_digits = renderer.pack.hud_digit_glyphs;
        assert_eq!(previous_digits[1].advance, 2.5);
        assert_eq!(previous_digits[2].advance, 6.0);
        assert_eq!(previous_digits[2].width, 5);

        let error = renderer
            .transactional_resource_reload(|renderer| -> Result<()> {
                let mut new_glyphs = HudFontGlyphMap::new();
                new_glyphs.insert_first_wins(
                    'a',
                    HudAsciiGlyph {
                        advance: 1.0,
                        ..HudAsciiGlyph::default()
                    },
                );
                new_glyphs.set_missing_glyph(HudAsciiGlyph {
                    advance: 9.0,
                    width: 5,
                    height: 8,
                    ..Default::default()
                });
                let new_fonts = HudFontGlyphBook::from_fonts(
                    "minecraft:default",
                    std::collections::BTreeMap::from([(
                        "minecraft:default".to_string(),
                        new_glyphs,
                    )]),
                );
                renderer.upload_hud_font_atlas(1, 1, &[255, 255, 255, 255], new_fonts)?;
                renderer.set_default_text_right_to_left(true);
                assert_ne!(renderer.hud_chat_lines, previous_lines);
                assert_ne!(renderer.pack.hud_font_book, previous_fonts);
                assert_eq!(renderer.pack.hud_digit_glyphs[1].advance, 9.0);
                assert_ne!(renderer.pack.hud_digit_glyphs, previous_digits);
                assert!(renderer.default_text_right_to_left());
                Err(anyhow!("injected font failure"))
            })
            .expect_err("font reload failure");

        assert_eq!(error.to_string(), "injected font failure");
        assert_eq!(renderer.hud_chat_lines, previous_lines);
        assert_eq!(renderer.pack.hud_font_book, previous_fonts);
        assert_eq!(renderer.pack.hud_digit_glyphs, previous_digits);
        assert!(!renderer.default_text_right_to_left());
    }

    #[test]
    fn failed_waypoint_locator_reload_restores_background_style_and_marker_sprite() {
        let Some(mut renderer) = Renderer::new_offscreen(320, 240) else {
            return;
        };
        let solid =
            |count: usize, rgba: [u8; 4]| -> Vec<u8> { (0..count).flat_map(|_| rgba).collect() };
        renderer
            .add_test_gui_sprite(
                "hud/locator_bar_background",
                182,
                5,
                &solid(182 * 5, [255, 0, 0, 255]),
            )
            .expect("old background");
        renderer
            .add_test_gui_sprite("old", 9, 9, &solid(9 * 9, [0, 255, 0, 255]))
            .expect("old marker");
        renderer.set_hud_locator_styles(std::collections::BTreeMap::from([(
            "test".to_string(),
            crate::HudLocatorStyle {
                near_distance: 1,
                far_distance: 2,
                sprite_ids: vec!["old".to_string()],
            },
        )]));
        renderer.set_hud_contextual_bar(crate::HudContextualBar::Locator(crate::HudLocatorBar {
            markers: vec![crate::HudLocatorMarker {
                angle_degrees: 0.0,
                pitch: crate::HudLocatorPitch::None,
                distance: 0.0,
                style_id: "test".to_string(),
                color_argb: 0xFFFF_FFFF,
            }],
            client_tick: 0,
        }));

        renderer
            .transactional_resource_reload(|renderer| -> Result<()> {
                renderer.add_test_gui_sprite(
                    "hud/locator_bar_background",
                    182,
                    5,
                    &solid(182 * 5, [0, 0, 255, 255]),
                )?;
                renderer.add_test_gui_sprite("new", 9, 9, &solid(9 * 9, [255, 0, 255, 255]))?;
                renderer.set_hud_locator_styles(std::collections::BTreeMap::from([(
                    "test".to_string(),
                    crate::HudLocatorStyle {
                        near_distance: 1,
                        far_distance: 2,
                        sprite_ids: vec!["new".to_string()],
                    },
                )]));
                Err(anyhow!("injected locator failure"))
            })
            .expect_err("locator reload should fail");

        assert!(renderer.gui_sprite("old").is_some());
        assert!(renderer.gui_sprite("new").is_none());
        let pixels = renderer
            .render_offscreen_frame()
            .expect("frame after rollback");
        let background = pixels.pixel(73, 213);
        assert!(
            background[0] > 128 && background[1] < 128 && background[2] < 128,
            "rollback should restore the old red locator background, got {background:?}"
        );
        let marker = pixels.pixel(160, 214);
        assert!(
            marker[1] > 128 && marker[0] < 128 && marker[2] < 128,
            "rollback should restore the old green locator marker/style, got {marker:?}"
        );
    }

    #[test]
    fn staged_reload_keeps_validated_generation_active_across_pending_and_overlapping_failures() {
        let Some(mut renderer) = Renderer::new_offscreen(32, 32) else {
            return;
        };
        renderer
            .add_test_gui_sprite("hud/crosshair", 4, 4, &[255, 0, 0, 255].repeat(16))
            .expect("accepted red crosshair");
        renderer
            .upload_screen_effect_underwater_texture(1, 1, &[0, 0, 255, 255])
            .expect("accepted blue underwater overlay");
        renderer.set_screen_effect_quads(vec![crate::screen_effects::ScreenEffectQuad {
            positions: [
                [-1.0, -1.0, -0.5],
                [1.0, -1.0, -0.5],
                [1.0, 1.0, -0.5],
                [-1.0, 1.0, -0.5],
            ],
            uvs: [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
            color: [1.0; 4],
            texture: crate::screen_effects::ScreenEffectTexture::Underwater,
        }]);
        let baseline = renderer.render_offscreen_frame().expect("baseline frame");
        let accepted = baseline.pixel(16, 16);
        let accepted_underwater = baseline.pixel(2, 2);
        // Red crosshair inverted-blended over blue underwater yields strong red + low green.
        assert!(
            accepted[0] > 200 && accepted[1] < 64,
            "expected crosshair over underwater baseline, got {accepted:?}"
        );
        assert!(
            accepted_underwater[2] > 200
                && accepted_underwater[0] < 64
                && accepted_underwater[1] < 64,
            "expected blue underwater baseline, got {accepted_underwater:?}"
        );

        // Stage candidate A (yellow underwater + green crosshair) while validation is still pending.
        let (staged_a, validation_a) = renderer
            .stage_resource_reload_with_manual_validation_for_test(|renderer| {
                renderer.upload_screen_effect_underwater_texture(1, 1, &[255, 255, 0, 255])?;
                renderer.add_test_gui_sprite("hud/crosshair", 4, 4, &[0, 255, 0, 255].repeat(16))
            })
            .expect("stage candidate A");
        // Rendering while A is pending must still draw the last validated red generation.
        let while_a_pending = renderer
            .render_offscreen_frame()
            .expect("frame while A pending");
        assert_eq!(while_a_pending.pixel(16, 16), accepted);
        assert_eq!(
            while_a_pending.pixel(2, 2),
            accepted_underwater,
            "staged underwater texture must not leak before commit"
        );

        // Stage overlapping candidate B (green) while A is still pending.
        let (staged_b, validation_b) = renderer
            .stage_resource_reload_with_manual_validation_for_test(|renderer| {
                renderer.upload_screen_effect_underwater_texture(1, 1, &[0, 255, 0, 255])?;
                renderer.add_test_gui_sprite("hud/crosshair", 4, 4, &[0, 255, 0, 255].repeat(16))
            })
            .expect("stage candidate B");

        // Both candidates fail GPU validation; neither may replace or retire generation 0.
        *validation_a.lock().unwrap() = Some(Err("simulated WebGPU validation failure A".into()));
        *validation_b.lock().unwrap() = Some(Err("simulated WebGPU validation failure B".into()));
        renderer
            .commit_staged_resource_reload(staged_a)
            .expect_err("failed candidate A must not commit");
        renderer
            .commit_staged_resource_reload(staged_b)
            .expect_err("failed candidate B must not commit");

        let after_both_failed = renderer
            .render_offscreen_frame()
            .expect("frame after overlapping failures");
        assert_eq!(
            after_both_failed.pixel(16, 16),
            accepted,
            "overlapping failed staged reloads must preserve the last validated generation"
        );
        assert_eq!(
            after_both_failed.pixel(2, 2),
            accepted_underwater,
            "rejected staged reloads must preserve the last validated underwater texture"
        );
    }

    #[test]
    fn staged_reload_reconciles_surface_resize_on_commit() {
        let Some(mut renderer) = Renderer::new_offscreen(32, 32) else {
            return;
        };
        let (staged, validation) = renderer
            .stage_resource_reload_with_manual_validation_for_test(|renderer| {
                // Build a candidate CorePipelines at the old 32x32 extent so commit must
                // reconcile its GUI projection buffer to the resized 64x48 extent.
                let next_pipelines = crate::renderer::CorePipelines::new(
                    &renderer.core_pipeline_layouts(),
                    crate::renderer::SelectedCoreShaders::default(),
                )?;
                let previous = std::mem::replace(&mut renderer.pipelines, next_pipelines);
                if let Some(checkpoint) = renderer.resource_reload_checkpoint.as_mut() {
                    checkpoint.pipelines.get_or_insert(previous);
                }
                renderer.add_test_gui_sprite("hud/crosshair", 4, 4, &[0, 255, 0, 255].repeat(16))
            })
            .expect("stage green crosshair and pipelines at 32x32");

        // Resize the renderer and GUI viewport while candidate validation is pending.
        let resized = winit::dpi::PhysicalSize::new(64, 48);
        renderer
            .resize(resized)
            .expect("resize while staged reload is pending");
        renderer.set_gui_viewport(resized, 1);
        assert_eq!(renderer.counters().width, 64);
        assert_eq!(renderer.counters().height, 48);
        assert_eq!(renderer.counters().surface_resizes, 1);

        // Once validation succeeds, commit must preserve resized dimensions & GUI projection.
        *validation.lock().unwrap() = Some(Ok(()));
        renderer
            .commit_staged_resource_reload(staged)
            .expect("commit validated candidate after resize");
        assert_eq!(renderer.counters().width, 64);
        assert_eq!(renderer.counters().height, 48);
        assert_eq!(renderer.counters().surface_resizes, 1);

        let device = renderer.device.clone();
        let frame = crate::post_effect_graph::capture_gpu_errors(&device, || {
            renderer.render_offscreen_frame()
        })
        .expect("resized frame after staged commit must render cleanly");
        assert_eq!((frame.width, frame.height), (64, 48));
        let center = frame.pixel(32, 24);
        assert!(
            center[1] > 128 && center[0] < 128 && center[2] < 128,
            "committed crosshair must center at the resized 64x48 extent, got {center:?}"
        );
    }

    fn fail_at(stage: usize, fail_after: usize) -> Result<()> {
        if stage == fail_after {
            return Err(anyhow!("injected failure after stage {stage}"));
        }
        Ok(())
    }
}
