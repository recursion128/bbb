//! CLI `--mod` selection and `--mod-pack` manifest loading.

use std::sync::Arc;

use bbb_protocol::content_registry::{
    ContentRegistry, ModBlockRegistration, ModEntityRegistration, ModItemRegistration,
    ModParticleRegistration,
};
use bbb_server_core::plugin::{
    DefaultPluginMobBehavior, MobBehaviorSpec, ServerPluginRegistry, ServerPluginRegistryBuilder,
};

use crate::ServerOptions;

/// Builds the frozen [`ServerPluginRegistry`] enabled by CLI `--mod` / `--mod-pack` flags.
pub fn build_server_plugins(options: &ServerOptions) -> Result<Arc<ServerPluginRegistry>, String> {
    if options.mods.is_empty() && options.mod_packs.is_empty() {
        return Ok(Arc::clone(ServerPluginRegistry::vanilla()));
    }
    let mut builder = ServerPluginRegistryBuilder::new();
    for mod_id in &options.mods {
        builder.register_builtin_mod(mod_id)?;
    }
    for pack_path in &options.mod_packs {
        if !pack_path.exists() {
            return Err(format!(
                "mod pack path `{}` does not exist",
                pack_path.display()
            ));
        }
        let manifest_path = if pack_path.is_dir() {
            pack_path.join("content_registry.json")
        } else {
            pack_path.clone()
        };
        let bytes = std::fs::read(&manifest_path).map_err(|error| {
            format!(
                "failed to read mod pack manifest `{}`: {error}",
                manifest_path.display()
            )
        })?;
        let pack: ContentRegistry = serde_json::from_slice(&bytes).map_err(|error| {
            format!(
                "failed to parse mod pack manifest `{}`: {error}",
                manifest_path.display()
            )
        })?;
        for entity in pack.entities() {
            builder.register_mob(
                ModEntityRegistration {
                    resource_id: entity.resource_id.clone(),
                    width: entity.width,
                    height: entity.height,
                    eye_height: entity.eye_height,
                    client_tracking_range: entity.client_tracking_range,
                    update_interval: entity.update_interval,
                    category: entity.category,
                    is_living: entity.is_living,
                    is_mob: entity.is_mob,
                    fire_immune: entity.fire_immune,
                    can_summon: entity.can_summon,
                    serializable: entity.serializable,
                    allowed_in_peaceful: entity.allowed_in_peaceful,
                    default_attributes: entity.default_attributes.clone(),
                    synched_fields: entity.synched_fields.clone(),
                    ambient_sound: entity.ambient_sound.clone(),
                    hurt_sound: entity.hurt_sound.clone(),
                    death_sound: entity.death_sound.clone(),
                    default_loot_table: entity.default_loot_table.clone(),
                    xp_reward: entity.xp_reward,
                    rig_id: entity.rig_id.clone(),
                    dynamic_light_rgb: entity.dynamic_light_rgb,
                    boss_bar: entity.boss_bar.clone(),
                },
                MobBehaviorSpec::default(),
                Arc::new(DefaultPluginMobBehavior),
            );
        }
        for item in pack.items() {
            builder.register_item(ModItemRegistration {
                resource_id: item.resource_id.clone(),
                max_stack_size: item.max_stack_size,
                is_block_item: item.is_block_item,
            });
        }
        for block in pack.blocks() {
            builder.register_block(ModBlockRegistration {
                resource_id: block.resource_id.clone(),
                state_count: block.state_count,
                light_emission: block.light_emission,
                destroy_speed: block.destroy_speed,
                full_cube_collision: block.full_cube_collision,
                dynamic_light_rgb: block.dynamic_light_rgb,
            });
        }
        for sound in pack.sound_events() {
            builder.register_sound_event(sound.resource_id.clone());
        }
        for particle in pack.particles() {
            builder.register_particle(ModParticleRegistration {
                resource_id: particle.resource_id.clone(),
                override_limiter: particle.override_limiter,
            });
        }
    }
    builder
        .freeze()
        .map(Arc::new)
        .map_err(|error| format!("failed to freeze server plugins: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn default_server_options_build_vanilla_plugins() {
        let options = ServerOptions::parse_from(["bbb-server"]);
        let plugins = build_server_plugins(&options).expect("vanilla plugins");
        assert!(plugins.is_vanilla_only());
    }

    #[test]
    fn demo_boss_flag_freezes_inferno_warden_at_expected_id() {
        let options = ServerOptions::parse_from(["bbb-server", "--mod", "demo_boss"]);
        let plugins = build_server_plugins(&options).expect("demo boss plugins");
        assert!(!plugins.is_vanilla_only());
        let entry = plugins
            .mob_entry_by_resource_id("bbb_demo:inferno_warden")
            .expect("inferno_warden registered");
        assert_eq!(entry.spec.id, 157);
        assert!(entry.spec.boss_bar.is_some());
        assert_eq!(entry.spec.synched_fields.len(), 1);
        assert_eq!(entry.spec.synched_fields[0].data_id, 16);
    }
}
