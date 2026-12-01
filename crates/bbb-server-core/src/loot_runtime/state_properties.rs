use super::{unsupported_field, LootRuntimeReason};
use bbb_protocol::block_state_types::{
    vanilla_block_property_kind, vanilla_block_property_value_rank, VanillaBlockPropertyKind,
    VanillaBlockStateIdentity, VANILLA_BLOCK_STATE_COUNT,
};
use bbb_server_datapack::loot::{PropertyMatcher, StatePropertiesPredicate};
use bbb_server_types::block_state_parse::MOD_STATE_OFFSET_PROPERTY;

/// `StatePropertiesPredicate.matches`: a property the state lacks fails before
/// its matcher; values compare by their parsed rank, not their spelling; an
/// unparsable bound fails.
pub fn matches_state_properties(
    predicate: &StatePropertiesPredicate,
    state: &VanillaBlockStateIdentity,
) -> Result<bool, LootRuntimeReason> {
    for (name, matcher) in &predicate.0 {
        let matched = name
            .with_utf8(|name| -> Result<bool, LootRuntimeReason> {
                let Some(actual) = state.properties.get(name) else {
                    return Ok(false);
                };
                let custom_kind;
                let kind = if let Some(kind) = vanilla_block_property_kind(&state.name, name) {
                    kind
                } else if name == MOD_STATE_OFFSET_PROPERTY && state.id >= VANILLA_BLOCK_STATE_COUNT
                {
                    let state_count = match matcher {
                        PropertyMatcher::ModOffsetExact { state_count, .. }
                        | PropertyMatcher::ModOffsetRanged { state_count, .. } => {
                            Some(*state_count)
                        }
                        PropertyMatcher::Exact(_) | PropertyMatcher::Ranged { .. } => None,
                    };
                    let max = state_count
                        .filter(|&count| count > 1)
                        .map_or(i32::from(u16::MAX - 1), |count| i32::from(count - 1));
                    custom_kind = VanillaBlockPropertyKind::Integer { min: 0, max };
                    &custom_kind
                } else {
                    return Err(unsupported_field(
                        "state properties predicate",
                        format!("missing type for {}.{name}", state.name),
                    ));
                };
                let actual = vanilla_block_property_value_rank(kind, actual).ok_or_else(|| {
                    unsupported_field(
                        "state properties predicate",
                        format!("invalid actual {}.{name}", state.name),
                    )
                })?;
                Ok(matches_property_value(matcher, actual, |value| {
                    vanilla_block_property_value_rank(kind, value)
                }))
            })
            .unwrap_or(Ok(false))?;
        if !matched {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) fn matches_property_value(
    matcher: &PropertyMatcher,
    actual: i32,
    rank: impl Fn(&str) -> Option<i32>,
) -> bool {
    match matcher {
        PropertyMatcher::Exact(value) | PropertyMatcher::ModOffsetExact { value, .. } => {
            value.with_utf8(&rank).flatten() == Some(actual)
        }
        PropertyMatcher::Ranged { min, max }
        | PropertyMatcher::ModOffsetRanged { min, max, .. } => {
            let bound = |value: &Option<bbb_protocol::JavaString>, inside: fn(i32, i32) -> bool| {
                match value {
                    None => true,
                    Some(value) => value
                        .with_utf8(&rank)
                        .flatten()
                        .is_some_and(|bound| inside(actual, bound)),
                }
            };
            bound(min, |actual, min| actual >= min) && bound(max, |actual, max| actual <= max)
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod custom_block_state_tests {
    use crate::loot_runtime::{
        matches_conditions, param_sets, LootOrigin, LootParams, LootTool, RegistryItemEnvironment,
    };
    use crate::random::GameRandom;
    use bbb_protocol::content_registry::{ContentRegistryBuilder, ModBlockRegistration};
    use bbb_server_datapack::dynamic_registry::DatapackGeneration;
    use bbb_server_datapack::frozen_lookup::FrozenDatapackRegistryLookup;
    use bbb_server_datapack::loot::{parse_loot_condition, LootRegistries};
    use bbb_server_datapack::tag_loader::TagLoadReport;
    use serde_json::json;

    #[test]
    fn custom_block_state_offset_matches_exact_and_registered_ranges() {
        let mut builder = ContentRegistryBuilder::new();
        builder.register_block(ModBlockRegistration {
            resource_id: "modtest:lamp".to_string(),
            state_count: 4,
            light_emission: 0,
            destroy_speed: 1.0,
            full_cube_collision: true,
            dynamic_light_rgb: None,
        });
        let content_registry = builder.freeze_for_session().unwrap();
        let lamp = content_registry
            .block_by_resource_id("modtest:lamp")
            .unwrap();
        let state_id = lamp.first_state_id + 2;
        let generation = DatapackGeneration {
            registries: Vec::new(),
            worldgen: Default::default(),
        };
        let tags = TagLoadReport::default();
        let lookup = FrozenDatapackRegistryLookup::new_with_content_registry(
            &generation,
            &tags,
            &content_registry,
        );
        let env = RegistryItemEnvironment::new(&lookup);
        let tool = LootTool::empty();
        let registries = LootRegistries {
            registries: Vec::new(),
            warnings: Vec::new(),
            tag_warnings: Vec::new(),
        };
        let params = LootParams {
            item_environment: Some(&env),
            origin: Some(LootOrigin {
                x: 0.0,
                y: 64.0,
                z: 0.0,
            }),
            block_state_id: Some(state_id),
            tool: Some(&tool),
            ..LootParams::new(param_sets::BLOCK)
        };
        let random = GameRandom::with_seed(1);

        for (props, expected) in [
            (json!({"bbb_state_offset": "2"}), true),
            (json!({"bbb_state_offset": "+02"}), true),
            (json!({"bbb_state_offset": "1"}), false),
            (json!({"bbb_state_offset": {"min": "1", "max": "3"}}), true),
            (json!({"bbb_state_offset": {"min": "3"}}), false),
            // Registered range is 0..=3, so an out-of-range bound fails like Vanilla IntegerProperty.
            (json!({"bbb_state_offset": {"max": "4"}}), false),
            (json!({"bbb_state_offset": {"min": "-1"}}), false),
        ] {
            let condition = parse_loot_condition(
                &json!({
                    "condition": "minecraft:block_state_property",
                    "block": "modtest:lamp",
                    "properties": props,
                }),
                Some(&lookup),
            )
            .unwrap();
            assert_eq!(
                matches_conditions(&registries, "custom", &[condition], &params, &random),
                Ok(expected),
                "props={props}"
            );
        }
    }
}
