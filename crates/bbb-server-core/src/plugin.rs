//! Server-side plugin registry binding frozen content specs to mob behaviors.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use bbb_facts::boss_bar_styles::{
    VANILLA_BOSS_BAR_COLOR_RED_ORDINAL, VANILLA_BOSS_BAR_OVERLAY_NOTCHED_10_ORDINAL,
};
use bbb_facts::entity_data_serializers::VANILLA_ENTITY_DATA_SERIALIZER_BYTE_ID;
use bbb_facts::entity_types::VanillaEntityMobCategory;
use bbb_protocol::attribute_types::{
    VANILLA_ATTRIBUTE_ATTACK_DAMAGE_ID, VANILLA_ATTRIBUTE_FOLLOW_RANGE_ID,
    VANILLA_ATTRIBUTE_MAX_HEALTH_ID, VANILLA_ATTRIBUTE_MOVEMENT_SPEED_ID,
};
use bbb_protocol::codec::Result as ProtocolResult;
use bbb_protocol::content_registry::{
    ContentRegistry, ContentRegistryBuilder, ModBlockRegistration, ModBossBarSpec,
    ModEntityRegistration, ModEntityTypeSpec, ModItemRegistration, ModParticleRegistration,
    ModSynchedFieldSpec,
};
use bbb_protocol::packets::{EntityDataValue, EntityDataValueKind};

use crate::entity::store::EntityStore;
use crate::entity::Entity;
use crate::world::simulation_level::LevelCtx;

pub use crate::entity::plugin_mob::{
    DefaultPluginMobBehavior, MobBehaviorSpec, MobGoalSpec, PluginMobBehavior, PluginMobState,
};

#[derive(Debug, Clone)]
pub struct RegisteredPluginMob {
    pub spec: ModEntityTypeSpec,
    pub behavior_spec: MobBehaviorSpec,
    pub behavior: Arc<dyn PluginMobBehavior>,
}

/// Immutable per-world plugin registry paired with the frozen session
/// [`ContentRegistry`].
#[derive(Debug)]
pub struct ServerPluginRegistry {
    content_registry: Arc<ContentRegistry>,
    mobs_by_offset: Vec<RegisteredPluginMob>,
}

impl Default for ServerPluginRegistry {
    fn default() -> Self {
        Self {
            content_registry: Arc::clone(ContentRegistry::vanilla()),
            mobs_by_offset: Vec::new(),
        }
    }
}

impl ServerPluginRegistry {
    pub fn vanilla() -> &'static Arc<Self> {
        static VANILLA: OnceLock<Arc<ServerPluginRegistry>> = OnceLock::new();
        VANILLA.get_or_init(|| Arc::new(Self::default()))
    }

    pub fn is_vanilla_only(&self) -> bool {
        self.content_registry.is_vanilla_only() && self.mobs_by_offset.is_empty()
    }

    pub fn content_registry(&self) -> &Arc<ContentRegistry> {
        &self.content_registry
    }

    pub fn mob_entry(&self, entity_type_id: i32) -> Option<&RegisteredPluginMob> {
        let offset = usize::try_from(entity_type_id - ContentRegistry::entity_base_id()).ok()?;
        self.mobs_by_offset.get(offset)
    }

    pub fn mob_entry_by_resource_id(&self, resource_id: &str) -> Option<&RegisteredPluginMob> {
        let spec = self.content_registry.entity_by_resource_id(resource_id)?;
        self.mob_entry(spec.id)
    }
}

#[derive(Debug, Default)]
pub struct ServerPluginRegistryBuilder {
    content: ContentRegistryBuilder,
    pending_mobs: Vec<(String, MobBehaviorSpec, Arc<dyn PluginMobBehavior>)>,
}

impl ServerPluginRegistryBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_mob(
        &mut self,
        registration: ModEntityRegistration,
        behavior_spec: MobBehaviorSpec,
        behavior: Arc<dyn PluginMobBehavior>,
    ) -> &mut Self {
        let normalized_key =
            bbb_protocol::packets::normalize_resource_location(registration.resource_id.clone())
                .unwrap_or_else(|_| registration.resource_id.clone());
        self.content.register_entity(registration);
        self.pending_mobs
            .push((normalized_key, behavior_spec, behavior));
        self
    }

    pub fn register_item(&mut self, spec: ModItemRegistration) -> &mut Self {
        self.content.register_item(spec);
        self
    }

    pub fn register_block(&mut self, spec: ModBlockRegistration) -> &mut Self {
        self.content.register_block(spec);
        self
    }

    pub fn register_sound_event(&mut self, resource_id: impl Into<String>) -> &mut Self {
        self.content.register_sound_event(resource_id);
        self
    }

    pub fn register_particle(&mut self, spec: ModParticleRegistration) -> &mut Self {
        self.content.register_particle(spec);
        self
    }

    /// Registers a built-in server mod by CLI slug (for example `"demo_boss"`).
    pub fn register_builtin_mod(&mut self, mod_id: &str) -> Result<&mut Self, String> {
        match mod_id {
            "demo_boss" => Ok(self.register_demo_boss()),
            other => Err(format!("unknown server mod `{other}`")),
        }
    }

    /// Registers the built-in `bbb_demo:inferno_warden` boss mob and its
    /// half-health phase transition behavior.
    pub fn register_demo_boss(&mut self) -> &mut Self {
        self.register_mob(
            ModEntityRegistration {
                resource_id: "bbb_demo:inferno_warden".to_string(),
                width: 1.2,
                height: 3.2,
                eye_height: 2.8,
                client_tracking_range: 10,
                update_interval: 2,
                category: VanillaEntityMobCategory::Monster,
                is_living: true,
                is_mob: true,
                fire_immune: true,
                can_summon: true,
                serializable: true,
                allowed_in_peaceful: false,
                default_attributes: vec![
                    (VANILLA_ATTRIBUTE_MAX_HEALTH_ID, 250.0),
                    (VANILLA_ATTRIBUTE_ATTACK_DAMAGE_ID, 14.0),
                    (VANILLA_ATTRIBUTE_MOVEMENT_SPEED_ID, 0.30),
                    (VANILLA_ATTRIBUTE_FOLLOW_RANGE_ID, 40.0),
                ],
                synched_fields: vec![ModSynchedFieldSpec {
                    data_id: 16,
                    serializer_id: VANILLA_ENTITY_DATA_SERIALIZER_BYTE_ID,
                }],
                rig_id: Some("bbb_demo:inferno_warden".to_string()),
                dynamic_light_rgb: Some([1.0, 0.42, 0.08]),
                boss_bar: Some(ModBossBarSpec {
                    color_id: VANILLA_BOSS_BAR_COLOR_RED_ORDINAL,
                    overlay_id: VANILLA_BOSS_BAR_OVERLAY_NOTCHED_10_ORDINAL,
                    darken_screen: true,
                    play_boss_music: true,
                    create_world_fog: false,
                }),
                ..Default::default()
            },
            MobBehaviorSpec {
                goals: vec![
                    (0, MobGoalSpec::Float),
                    (
                        2,
                        MobGoalSpec::MeleeAttack {
                            speed_modifier: 1.15,
                            following_target_even_if_not_seen: true,
                        },
                    ),
                    (
                        5,
                        MobGoalSpec::WaterAvoidingRandomStroll {
                            speed_modifier: 0.8,
                        },
                    ),
                    (
                        6,
                        MobGoalSpec::LookAtPlayer {
                            look_distance: 16.0,
                        },
                    ),
                    (6, MobGoalSpec::RandomLookAround),
                ],
                targets: vec![
                    (
                        1,
                        MobGoalSpec::HurtByTarget {
                            alert_others: false,
                        },
                    ),
                    (2, MobGoalSpec::NearestAttackablePlayer { must_see: false }),
                ],
            },
            Arc::new(InfernoWardenBehavior),
        )
    }

    pub fn freeze(self) -> ProtocolResult<ServerPluginRegistry> {
        let content_registry = Arc::new(self.content.freeze()?);
        let mut behavior_map: HashMap<String, (MobBehaviorSpec, Arc<dyn PluginMobBehavior>)> = self
            .pending_mobs
            .into_iter()
            .map(|(id, spec, behavior)| (id, (spec, behavior)))
            .collect();
        let mut mobs_by_offset = Vec::with_capacity(content_registry.entities().len());
        for entity_spec in content_registry.entities() {
            let (behavior_spec, behavior) = behavior_map
                .remove(&entity_spec.resource_id)
                .unwrap_or_else(|| {
                    (
                        MobBehaviorSpec::default(),
                        crate::entity::plugin_mob::shared_default_behavior(),
                    )
                });
            mobs_by_offset.push(RegisteredPluginMob {
                spec: entity_spec.clone(),
                behavior_spec,
                behavior,
            });
        }
        Ok(ServerPluginRegistry {
            content_registry,
            mobs_by_offset,
        })
    }
}

#[derive(Debug)]
struct InfernoWardenBehavior;

impl PluginMobBehavior for InfernoWardenBehavior {
    fn initial_synched_values(&self, _spec: &ModEntityTypeSpec) -> Vec<EntityDataValue> {
        vec![EntityDataValue {
            data_id: 16,
            serializer_id: VANILLA_ENTITY_DATA_SERIALIZER_BYTE_ID,
            value: EntityDataValueKind::Byte(0),
        }]
    }

    fn on_tick(
        &self,
        entity: &mut Entity,
        _store: &mut EntityStore,
        _level: &mut LevelCtx<'_, '_>,
    ) {
        let phase = entity
            .living()
            .filter(|living| living.health() <= living.max_health() * 0.5)
            .map_or(0_i8, |_| 1_i8);
        let current_phase = entity
            .plugin_mob()
            .and_then(|plugin| plugin.synched_value(16))
            .and_then(|entry| match entry.value {
                EntityDataValueKind::Byte(val) => Some(val),
                _ => None,
            })
            .unwrap_or(0);
        if phase != current_phase {
            entity.set_plugin_synched_value(EntityDataValue {
                data_id: 16,
                serializer_id: VANILLA_ENTITY_DATA_SERIALIZER_BYTE_ID,
                value: EntityDataValueKind::Byte(phase),
            });
        }
        if let Some(plugin) = entity.plugin_mob_mut() {
            plugin.timers[0] = plugin.timers[0].saturating_add(1);
        }
    }
}
