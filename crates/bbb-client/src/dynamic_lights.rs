//! Client-side dynamic point-light extractor for held torches/lanterns, burning entities, and glowing mobs.

use bbb_client_render::item_model::NativeItemRuntime;
use bbb_client_render::{
    ArrowModelTexture, CameraFrustum, CameraPose, DynamicLightsMode, DynamicPointLight,
    EntityModelInstance, EntityModelKind, MAX_DYNAMIC_POINT_LIGHTS,
};
use bbb_client_world::{EntityRenderCandidateState, FxHashSet, WorldStore};
use bbb_protocol::entity_types::vanilla_entity_type;
use bbb_protocol::packets::ItemStackSummary;

fn item_light_spec(resource_id: &str) -> Option<(f32, [f32; 3], f32)> {
    match resource_id {
        "minecraft:torch"
        | "minecraft:wall_torch"
        | "minecraft:lantern"
        | "minecraft:glowstone"
        | "minecraft:glowstone_dust"
        | "minecraft:shroomlight"
        | "minecraft:sea_lantern"
        | "minecraft:jack_o_lantern"
        | "minecraft:ochre_froglight"
        | "minecraft:verdant_froglight"
        | "minecraft:pearlescent_froglight"
        | "minecraft:lava_bucket"
        | "minecraft:blaze_rod"
        | "minecraft:end_rod"
        | "minecraft:campfire" => Some((14.0, [1.0, 0.78, 0.45], 0.95)),
        "minecraft:soul_torch" | "minecraft:soul_lantern" | "minecraft:soul_campfire" => {
            Some((10.0, [0.45, 0.85, 1.0], 0.90))
        }
        "minecraft:redstone_torch"
        | "minecraft:redstone_lamp"
        | "minecraft:magma_block"
        | "minecraft:magma_cream" => Some((8.0, [1.0, 0.35, 0.2], 0.80)),
        "minecraft:beacon" | "minecraft:conduit" | "minecraft:nether_star" => {
            Some((14.0, [0.85, 0.96, 1.0], 1.0))
        }
        _ => None,
    }
}

fn stack_light_spec(
    stack: &ItemStackSummary,
    item_runtime: Option<&NativeItemRuntime>,
) -> Option<(f32, [f32; 3], f32)> {
    let runtime = item_runtime?;
    let item_id = stack.item_id?;
    if stack.count <= 0 {
        return None;
    }
    let resource_id = runtime.item_resource_id(item_id)?;
    item_light_spec(resource_id)
}

fn best_light(
    a: Option<(f32, [f32; 3], f32)>,
    b: Option<(f32, [f32; 3], f32)>,
) -> Option<(f32, [f32; 3], f32)> {
    match (a, b) {
        (Some(la), Some(lb)) => {
            if la.0 * la.2 >= lb.0 * lb.2 {
                Some(la)
            } else {
                Some(lb)
            }
        }
        (Some(la), None) => Some(la),
        (None, Some(lb)) => Some(lb),
        (None, None) => None,
    }
}

fn dist_sq(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    dx * dx + dy * dy + dz * dz
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct DynamicLightCameraContext {
    /// Active render camera pose used for distance ranking.
    pub(crate) render_camera_pose: Option<CameraPose>,
    /// Local player's interpolated world pose for held-item and burning lights.
    pub(crate) local_player_pose: Option<CameraPose>,
    /// Active view frustum used to cull off-screen emitters by their light radius.
    pub(crate) frustum: Option<CameraFrustum>,
    /// Effective terrain render distance in chunks.
    pub(crate) render_distance_chunks: u32,
}

#[cfg(test)]
pub(crate) fn extract_dynamic_point_lights(
    mode: DynamicLightsMode,
    world: &WorldStore,
    item_runtime: Option<&NativeItemRuntime>,
    entity_instances: &[EntityModelInstance],
    camera_pose: Option<CameraPose>,
) -> Vec<DynamicPointLight> {
    extract_dynamic_point_lights_for_frame(
        mode,
        world,
        item_runtime,
        entity_instances,
        &[],
        DynamicLightCameraContext {
            render_camera_pose: camera_pose,
            local_player_pose: camera_pose,
            frustum: None,
            render_distance_chunks: 12,
        },
    )
}

#[cfg(test)]
pub(crate) fn extract_dynamic_point_lights_with_occluded(
    mode: DynamicLightsMode,
    world: &WorldStore,
    item_runtime: Option<&NativeItemRuntime>,
    entity_instances: &[EntityModelInstance],
    occluded_candidates: &[EntityRenderCandidateState],
    camera_pose: Option<CameraPose>,
) -> Vec<DynamicPointLight> {
    extract_dynamic_point_lights_for_frame(
        mode,
        world,
        item_runtime,
        entity_instances,
        occluded_candidates,
        DynamicLightCameraContext {
            render_camera_pose: camera_pose,
            local_player_pose: camera_pose,
            frustum: None,
            render_distance_chunks: 12,
        },
    )
}

pub(crate) fn extract_dynamic_point_lights_for_frame(
    mode: DynamicLightsMode,
    world: &WorldStore,
    item_runtime: Option<&NativeItemRuntime>,
    entity_instances: &[EntityModelInstance],
    all_candidates: &[EntityRenderCandidateState],
    camera: DynamicLightCameraContext,
) -> Vec<DynamicPointLight> {
    if !mode.is_enabled() {
        return Vec::new();
    }
    let camera_eye = camera.render_camera_pose.map_or([0.0; 3], |pose| {
        [
            f64::from(pose.position[0]),
            f64::from(pose.position[1] + pose.eye_height),
            f64::from(pose.position[2]),
        ]
    });
    let mut candidates: Vec<(f64, DynamicPointLight)> = Vec::new();

    if let Some(pose) = camera.local_player_pose {
        let hand_light = best_light(
            world
                .inventory()
                .hotbar_item_states()
                .get(usize::from(
                    world.local_player().selected_hotbar_slot.min(8),
                ))
                .and_then(|slot| slot.as_ref())
                .and_then(|hotbar| stack_light_spec(hotbar.item, item_runtime)),
            world
                .inventory()
                .offhand_item_state()
                .and_then(|hotbar| stack_light_spec(hotbar.item, item_runtime)),
        );
        let fire_light =
            world
                .local_player_is_on_fire()
                .then_some((12.0_f32, [1.0_f32, 0.55, 0.2], 0.95_f32));
        if let Some((radius, color, intensity)) = best_light(hand_light, fire_light) {
            let pos = [
                f64::from(pose.position[0]),
                f64::from(pose.position[1]) + f64::from(pose.eye_height) * 0.65,
                f64::from(pose.position[2]),
            ];
            candidates.push((
                dist_sq(pos, camera_eye),
                DynamicPointLight {
                    position: pos,
                    radius,
                    color,
                    intensity,
                },
            ));
        }
    }

    let local_id = world.local_player_id();
    let mut seen_entity_ids = FxHashSet::default();
    for instance in entity_instances {
        if Some(instance.entity_id) == local_id {
            continue;
        }
        seen_entity_ids.insert(instance.entity_id);
        let hand_light = best_light(
            world
                .held_item(instance.entity_id, false)
                .and_then(|stack| stack_light_spec(stack, item_runtime)),
            world
                .held_item(instance.entity_id, true)
                .and_then(|stack| stack_light_spec(stack, item_runtime)),
        );
        let entity_type_id = world.entity_type_id(instance.entity_id);
        let mod_light_rgb = entity_type_id
            .and_then(|type_id| world.content_registry().entity_by_id(type_id))
            .and_then(|entry| entry.dynamic_light_rgb);
        let inherent_light = if let Some(rgb) = mod_light_rgb {
            let anim_state = match instance.kind {
                EntityModelKind::DataDriven { anim_state, .. } => anim_state,
                _ => 0,
            };
            let intensity = if anim_state >= 1 { 1.0 } else { 0.85 };
            Some((15.0_f32, rgb, intensity))
        } else if instance.render_state.flame_dimensions.is_some()
            || matches!(
                instance.kind,
                EntityModelKind::Blaze | EntityModelKind::MagmaCube { .. }
            )
        {
            Some((13.0_f32, [1.0_f32, 0.58, 0.22], 0.95_f32))
        } else if let (None, EntityModelKind::DataDriven { anim_state, .. }) =
            (entity_type_id, instance.kind)
        {
            let intensity = if anim_state >= 1 { 1.0 } else { 0.85 };
            Some((15.0_f32, [1.0_f32, 0.52, 0.18], intensity))
        } else if matches!(instance.kind, EntityModelKind::Squid { glow: true, .. }) {
            Some((9.0_f32, [0.4_f32, 0.9, 0.85], 0.75_f32))
        } else if matches!(
            instance.kind,
            EntityModelKind::Arrow {
                texture: ArrowModelTexture::Spectral
            }
        ) {
            Some((7.0_f32, [1.0_f32, 0.9, 0.4], 0.70_f32))
        } else {
            None
        };

        if let Some((radius, color, intensity)) = best_light(hand_light, inherent_light) {
            let base = instance
                .precise_position
                .unwrap_or_else(|| instance.position.map(f64::from));
            let pos = [base[0], base[1] + 1.0, base[2]];
            candidates.push((
                dist_sq(pos, camera_eye),
                DynamicPointLight {
                    position: pos,
                    radius,
                    color,
                    intensity,
                },
            ));
        }
    }

    let render_distance_blocks = f64::from(camera.render_distance_chunks.max(2)) * 16.0;
    for candidate in all_candidates {
        if Some(candidate.entity_id) == local_id || seen_entity_ids.contains(&candidate.entity_id) {
            continue;
        }
        let hand_light = best_light(
            world
                .held_item(candidate.entity_id, false)
                .and_then(|stack| stack_light_spec(stack, item_runtime)),
            world
                .held_item(candidate.entity_id, true)
                .and_then(|stack| stack_light_spec(stack, item_runtime)),
        );
        let mod_light_rgb = world
            .content_registry()
            .entity_by_id(candidate.entity_type_id)
            .and_then(|entry| entry.dynamic_light_rgb);
        let resource_id =
            vanilla_entity_type(candidate.entity_type_id).map(|entry| entry.resource_id);
        let inherent_light = if let Some(rgb) = mod_light_rgb {
            Some((15.0_f32, rgb, 0.90_f32))
        } else if world.entity_is_on_fire(candidate.entity_id)
            || matches!(
                resource_id,
                Some("minecraft:blaze" | "minecraft:magma_cube")
            )
        {
            Some((13.0_f32, [1.0_f32, 0.58, 0.22], 0.95_f32))
        } else if matches!(resource_id, Some("minecraft:glow_squid")) {
            Some((9.0_f32, [0.4_f32, 0.9, 0.85], 0.75_f32))
        } else if matches!(resource_id, Some("minecraft:spectral_arrow")) {
            Some((7.0_f32, [1.0_f32, 0.9, 0.4], 0.70_f32))
        } else {
            None
        };
        if let Some((radius, color, intensity)) = best_light(hand_light, inherent_light) {
            let pos = [
                candidate.position.x,
                candidate.position.y + 1.0,
                candidate.position.z,
            ];
            let distance_sq = dist_sq(pos, camera_eye);
            let max_distance = render_distance_blocks + f64::from(radius);
            if camera.render_camera_pose.is_some() && distance_sq > max_distance * max_distance {
                continue;
            }
            if let Some(frustum) = camera.frustum {
                let r = f64::from(radius);
                let min = [pos[0] - r, pos[1] - r, pos[2] - r];
                let max = [pos[0] + r, pos[1] + r, pos[2] + r];
                if !frustum.intersects_aabb(min, max) {
                    continue;
                }
            }
            candidates.push((
                distance_sq,
                DynamicPointLight {
                    position: pos,
                    radius,
                    color,
                    intensity,
                },
            ));
        }
    }

    candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
    candidates.truncate(MAX_DYNAMIC_POINT_LIGHTS);
    candidates.into_iter().map(|(_, light)| light).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use bbb_client_render::{EntityModelInstance, EntityRenderState};

    #[test]
    fn dynamic_lights_off_mode_fast_returns_empty() {
        let world = WorldStore::new();
        let mut blaze = EntityModelInstance::new(42, EntityModelKind::Blaze, [4.0, 64.0, 4.0], 0.0);
        blaze.render_state = EntityRenderState::default();
        let lights =
            extract_dynamic_point_lights(DynamicLightsMode::Off, &world, None, &[blaze], None);
        assert!(lights.is_empty());
    }

    #[test]
    fn dynamic_lights_emits_closest_lights_for_fire_blaze_and_data_driven_boss() {
        let world = WorldStore::new();
        let pose = CameraPose {
            position: [0.0, 64.0, 0.0],
            y_rot: 0.0,
            x_rot: 0.0,
            eye_height: 1.62,
        };
        let far_blaze = EntityModelInstance::new(1, EntityModelKind::Blaze, [30.0, 64.0, 0.0], 0.0);
        let near_boss = EntityModelInstance::new(
            2,
            EntityModelKind::DataDriven {
                rig_id: 0,
                anim_state: 1,
            },
            [5.0, 64.0, 0.0],
            0.0,
        );
        let burning_zombie = EntityModelInstance::new(
            3,
            EntityModelKind::Zombie { baby: false },
            [12.0, 64.0, 0.0],
            0.0,
        )
        .with(|state| state.flame_dimensions = Some([0.6, 1.8]));

        let lights = extract_dynamic_point_lights(
            DynamicLightsMode::Fancy,
            &world,
            None,
            &[far_blaze, burning_zombie, near_boss],
            Some(pose),
        );
        assert_eq!(lights.len(), 3);
        assert_eq!(lights[0].position, [5.0, 65.0, 0.0]);
        assert_eq!(lights[0].intensity, 1.0);
        assert_eq!(lights[1].position, [12.0, 65.0, 0.0]);
        assert_eq!(lights[2].position, [30.0, 65.0, 0.0]);
    }

    #[test]
    fn dynamic_lights_respects_content_registry_entity_color() {
        use bbb_protocol::content_registry::{ContentRegistryBuilder, ModEntityRegistration};
        let mut builder = ContentRegistryBuilder::new();
        builder.register_entity(ModEntityRegistration {
            resource_id: "bbb_demo:azure_wisp".to_string(),
            dynamic_light_rgb: Some([0.2, 0.65, 1.0]),
            ..Default::default()
        });
        builder.register_entity(ModEntityRegistration {
            resource_id: "bbb_demo:unlit_crawler".to_string(),
            dynamic_light_rgb: None,
            ..Default::default()
        });
        let registry = builder.freeze().expect("freeze registry");
        let wisp_type_id = registry
            .entity_by_resource_id("bbb_demo:azure_wisp")
            .unwrap()
            .id;
        let unlit_type_id = registry
            .entity_by_resource_id("bbb_demo:unlit_crawler")
            .unwrap()
            .id;

        let mut world = WorldStore::new();
        world.set_content_registry(std::sync::Arc::new(registry));
        world.apply_add_entity(bbb_protocol::packets::AddEntity {
            id: 201,
            uuid: uuid::Uuid::from_u128(201),
            entity_type_id: wisp_type_id,
            position: bbb_protocol::packets::Vec3d {
                x: 2.0,
                y: 64.0,
                z: 0.0,
            },
            delta_movement: bbb_protocol::packets::Vec3d::default(),
            x_rot: 0.0,
            y_rot: 0.0,
            y_head_rot: 0.0,
            data: 0,
        });
        world.apply_add_entity(bbb_protocol::packets::AddEntity {
            id: 202,
            uuid: uuid::Uuid::from_u128(202),
            entity_type_id: unlit_type_id,
            position: bbb_protocol::packets::Vec3d {
                x: 3.0,
                y: 64.0,
                z: 0.0,
            },
            delta_movement: bbb_protocol::packets::Vec3d::default(),
            x_rot: 0.0,
            y_rot: 0.0,
            y_head_rot: 0.0,
            data: 0,
        });

        let wisp = EntityModelInstance::new(
            201,
            EntityModelKind::DataDriven {
                rig_id: 0,
                anim_state: 0,
            },
            [2.0, 64.0, 0.0],
            0.0,
        );
        let unlit = EntityModelInstance::new(
            202,
            EntityModelKind::DataDriven {
                rig_id: 0,
                anim_state: 0,
            },
            [3.0, 64.0, 0.0],
            0.0,
        );
        let lights = extract_dynamic_point_lights(
            DynamicLightsMode::Fancy,
            &world,
            None,
            &[wisp, unlit],
            None,
        );
        assert_eq!(lights.len(), 1);
        assert_eq!(lights[0].color, [0.2, 0.65, 1.0]);
        assert_eq!(lights[0].intensity, 0.85);
    }

    #[test]
    fn occluded_emissive_candidates_still_contribute_dynamic_lights() {
        let mut world = WorldStore::new();
        let blaze_type =
            bbb_protocol::entity_types::vanilla_entity_type_id_for_resource_id("minecraft:blaze")
                .expect("vanilla blaze type");
        world.apply_add_entity(bbb_protocol::packets::AddEntity {
            id: 301,
            uuid: uuid::Uuid::from_u128(301),
            entity_type_id: blaze_type,
            position: bbb_protocol::packets::Vec3d {
                x: 4.0,
                y: 64.0,
                z: 8.0,
            },
            delta_movement: bbb_protocol::packets::Vec3d::default(),
            x_rot: 0.0,
            y_rot: 0.0,
            y_head_rot: 0.0,
            data: 0,
        });
        let candidate = world
            .entity_render_candidates_at_partial_tick(1.0)
            .into_iter()
            .find(|c| c.entity_id == 301)
            .expect("blaze candidate");
        let lights = extract_dynamic_point_lights_with_occluded(
            DynamicLightsMode::Fancy,
            &world,
            None,
            &[],
            &[candidate],
            None,
        );
        assert_eq!(lights.len(), 1);
        assert_eq!(lights[0].position, [4.0, 65.0, 8.0]);
        assert_eq!(lights[0].radius, 13.0);
    }

    #[test]
    fn local_player_light_uses_player_pose_in_third_person_and_ranks_by_camera() {
        let mut world = WorldStore::new();
        world.apply_add_entity(bbb_protocol::packets::AddEntity {
            id: 7,
            uuid: uuid::Uuid::from_u128(7),
            entity_type_id: bbb_protocol::entity_types::VANILLA_ENTITY_TYPE_PLAYER_ID,
            position: bbb_protocol::packets::Vec3d {
                x: 10.0,
                y: 64.0,
                z: 0.0,
            },
            delta_movement: bbb_protocol::packets::Vec3d::default(),
            x_rot: 0.0,
            y_rot: 0.0,
            y_head_rot: 0.0,
            data: 0,
        });
        world.apply_login(&bbb_protocol::packets::PlayLogin {
            player_id: 7,
            hardcore: false,
            levels: vec!["minecraft:overworld".to_string()],
            max_players: 20,
            chunk_radius: 8,
            simulation_distance: 6,
            reduced_debug_info: false,
            show_death_screen: true,
            do_limited_crafting: false,
            common_spawn_info: bbb_protocol::packets::CommonPlayerSpawnInfo {
                dimension_type_id: 0,
                dimension: "minecraft:overworld".to_string(),
                seed: 0,
                game_type: 0,
                previous_game_type: -1,
                is_debug: false,
                is_flat: false,
                last_death_location: None,
                portal_cooldown: 0,
                sea_level: 63,
            },
            enforces_secure_chat: false,
        });
        // Set local player on fire (entity shared flags bit 0).
        world.apply_set_entity_data(bbb_protocol::packets::SetEntityData {
            id: 7,
            values: vec![bbb_protocol::packets::EntityDataValue {
                data_id: 0,
                serializer_id:
                    bbb_protocol::entity_data_serializers::VANILLA_ENTITY_DATA_SERIALIZER_BYTE_ID,
                value: bbb_protocol::packets::EntityDataValueKind::Byte(1),
            }],
        });

        let player_pose = CameraPose {
            position: [10.0, 64.0, 0.0],
            y_rot: 0.0,
            x_rot: 0.0,
            eye_height: 1.62,
        };
        let detached_camera = CameraPose {
            position: [10.0, 65.62, -4.0],
            y_rot: 0.0,
            x_rot: 0.0,
            eye_height: 0.0,
        };
        let near_camera_blaze =
            EntityModelInstance::new(99, EntityModelKind::Blaze, [10.0, 64.0, -3.5], 0.0);
        let lights = extract_dynamic_point_lights_for_frame(
            DynamicLightsMode::Fancy,
            &world,
            None,
            &[near_camera_blaze],
            &[],
            DynamicLightCameraContext {
                render_camera_pose: Some(detached_camera),
                local_player_pose: Some(player_pose),
                frustum: None,
                render_distance_chunks: 12,
            },
        );
        assert_eq!(lights.len(), 2);
        // Blaze is nearer the detached camera, so it ranks first.
        assert_eq!(lights[0].position, [10.0, 65.0, -3.5]);
        // Local burning player light stays at the player pose, NOT the detached camera.
        assert!((lights[1].position[0] - 10.0).abs() < 1.0e-5);
        assert!((lights[1].position[1] - (64.0 + 1.62 * 0.65)).abs() < 1.0e-4);
        assert!((lights[1].position[2] - 0.0).abs() < 1.0e-5);
    }

    #[test]
    fn offscreen_emitter_within_light_radius_stays_lit_while_far_behind_camera_is_culled() {
        let mut world = WorldStore::new();
        let blaze_type =
            bbb_protocol::entity_types::vanilla_entity_type_id_for_resource_id("minecraft:blaze")
                .expect("vanilla blaze type");
        // Camera at origin looking toward +Z (y_rot = 0).
        let camera = CameraPose {
            position: [0.0, 64.0, 0.0],
            y_rot: 0.0,
            x_rot: 0.0,
            eye_height: 1.62,
        };
        let frustum = CameraFrustum::from_pose(camera, 16.0 / 9.0, 70.0);
        // Blaze just behind the camera (-3 Z): model outside frustum, but radius 13 illuminates view.
        world.apply_add_entity(bbb_protocol::packets::AddEntity {
            id: 401,
            uuid: uuid::Uuid::from_u128(401),
            entity_type_id: blaze_type,
            position: bbb_protocol::packets::Vec3d {
                x: 0.0,
                y: 64.0,
                z: -3.0,
            },
            delta_movement: bbb_protocol::packets::Vec3d::default(),
            x_rot: 0.0,
            y_rot: 0.0,
            y_head_rot: 0.0,
            data: 0,
        });
        // Blaze far behind the camera (-40 Z): radius 13 cannot reach the frustum.
        world.apply_add_entity(bbb_protocol::packets::AddEntity {
            id: 402,
            uuid: uuid::Uuid::from_u128(402),
            entity_type_id: blaze_type,
            position: bbb_protocol::packets::Vec3d {
                x: 0.0,
                y: 64.0,
                z: -40.0,
            },
            delta_movement: bbb_protocol::packets::Vec3d::default(),
            x_rot: 0.0,
            y_rot: 0.0,
            y_head_rot: 0.0,
            data: 0,
        });
        let all_candidates = world.entity_render_candidates_at_partial_tick(1.0);
        let lights = extract_dynamic_point_lights_for_frame(
            DynamicLightsMode::Fancy,
            &world,
            None,
            &[],
            &all_candidates,
            DynamicLightCameraContext {
                render_camera_pose: Some(camera),
                local_player_pose: Some(camera),
                frustum: Some(frustum),
                render_distance_chunks: 12,
            },
        );
        assert_eq!(lights.len(), 1);
        assert_eq!(lights[0].position, [0.0, 65.0, -3.0]);
    }
}
