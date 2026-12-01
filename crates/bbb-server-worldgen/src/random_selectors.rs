//! Vanilla selector features that pick one nested placed feature:
//! `RandomSelectorFeature` (`Feature.java:135-137`),
//! `SimpleRandomSelectorFeature` (`Feature.java:138-140`) and
//! `RandomBooleanSelectorFeature` (`Feature.java:141-143`).

use bbb_protocol::packets::BlockPos;
use bbb_registry_codec::random_source::RandomSource;
use bbb_server_datapack::worldgen::{PlacedFeatureHolder, PlacedFeatureSet, RandomSelectorConfig};

use super::placed_feature::place_placed_feature_holder;
use super::WorldGenLevel;

/// Vanilla `RandomSelectorFeature.place`.
pub fn place_random_selector<L: WorldGenLevel>(
    config: &RandomSelectorConfig,
    level: &mut L,
    origin: BlockPos,
    random: &mut dyn RandomSource,
) -> Option<bool> {
    for (feature, chance) in &config.features {
        if random.next_float() < *chance {
            return Some(place_placed_feature_holder(feature, level, random, origin));
        }
    }
    Some(place_placed_feature_holder(
        &config.default,
        level,
        random,
        origin,
    ))
}

/// Vanilla `SimpleRandomSelectorFeature.place` (`SimpleRandomSelectorFeature.java:17-26`).
pub fn place_simple_random_selector<L: WorldGenLevel>(
    features: &PlacedFeatureSet,
    level: &mut L,
    origin: BlockPos,
    random: &mut dyn RandomSource,
) -> Option<bool> {
    match features {
        PlacedFeatureSet::Direct(features) => {
            if features.is_empty() {
                return Some(false);
            }
            let index = random.next_int(features.len() as i32);
            Some(place_placed_feature_holder(
                &features[index as usize],
                level,
                random,
                origin,
            ))
        }
        PlacedFeatureSet::Tag(tag) => {
            let members = level.registry_tag_members("minecraft:worldgen/placed_feature", tag);
            if members.is_empty() {
                return Some(false);
            }
            let index = random.next_int(members.len() as i32) as usize;
            let holder = PlacedFeatureHolder::Named(members[index].to_owned());
            Some(place_placed_feature_holder(&holder, level, random, origin))
        }
    }
}

/// Vanilla `RandomBooleanSelectorFeature.place`.
pub fn place_random_boolean_selector<L: WorldGenLevel>(
    feature_true: &PlacedFeatureHolder,
    feature_false: &PlacedFeatureHolder,
    level: &mut L,
    origin: BlockPos,
    random: &mut dyn RandomSource,
) -> Option<bool> {
    let feature = if random.next_boolean() {
        feature_true
    } else {
        feature_false
    };
    Some(place_placed_feature_holder(feature, level, random, origin))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::random::WorldgenRandom;
    use crate::tests::recording_level::RecordingLevel;
    use bbb_facts::block_state_types::vanilla_block_default_state_id;
    use bbb_facts::block_types::VANILLA_BLOCK_STONE_ID;
    use bbb_server_datapack::worldgen::{
        BlockStateProvider, ConfiguredFeature, ConfiguredFeatureHolder, PlacedFeature,
    };
    use std::sync::Arc;

    struct TagSelectorLevel {
        inner: RecordingLevel,
        feature: Arc<PlacedFeature>,
    }

    impl WorldGenLevel for TagSelectorLevel {
        fn ensure_can_write(&self, origin: BlockPos) -> bool {
            self.inner.ensure_can_write(origin)
        }
        fn get_block(&self, pos: BlockPos) -> i32 {
            self.inner.get_block(pos)
        }
        fn can_survive_at(&self, _state: i32, _pos: BlockPos) -> bool {
            true
        }
        fn set_block(&mut self, pos: BlockPos, state: i32, update_flags: i32) -> bool {
            self.inner.set_block(pos, state, update_flags)
        }
        fn get_min_y(&self) -> i32 {
            self.inner.get_min_y()
        }
        fn get_max_y(&self) -> i32 {
            self.inner.get_max_y()
        }
        fn get_sea_level(&self) -> i32 {
            self.inner.get_sea_level()
        }
        fn schedule_fluid_tick(&mut self, pos: BlockPos, delay: i32) {
            self.inner.schedule_fluid_tick(pos, delay)
        }
        fn schedule_block_tick(&mut self, pos: BlockPos, delay: i32) {
            self.inner.schedule_block_tick(pos, delay)
        }
        fn mark_pos_for_postprocessing(&mut self, pos: BlockPos) {
            self.inner.mark_pos_for_postprocessing(pos)
        }
        fn registry_tag_members(&self, registry_id: &str, tag_id: &str) -> Vec<&str> {
            if registry_id == "minecraft:worldgen/placed_feature" && tag_id == "test:choices" {
                vec!["test:stone_dot"]
            } else {
                Vec::new()
            }
        }
        fn placed_feature(&self, resource_id: &str) -> Option<Arc<PlacedFeature>> {
            (resource_id == "test:stone_dot").then(|| Arc::clone(&self.feature))
        }
    }

    #[test]
    fn simple_random_selector_expands_placed_feature_tag_members() {
        let stone = vanilla_block_default_state_id(VANILLA_BLOCK_STONE_ID).unwrap();
        let placed = Arc::new(PlacedFeature {
            feature: ConfiguredFeatureHolder::Inline(Arc::new(ConfiguredFeature::SimpleBlock {
                to_place: BlockStateProvider::Simple(stone),
                schedule_tick: false,
            })),
            placement: Vec::new(),
        });
        let mut level = TagSelectorLevel {
            inner: RecordingLevel::admitting(),
            feature: placed,
        };
        let origin = BlockPos { x: 2, y: 64, z: 3 };
        let mut random = WorldgenRandom::with_seed(1);
        assert_eq!(
            place_simple_random_selector(
                &PlacedFeatureSet::Tag("test:choices".to_string()),
                &mut level,
                origin,
                &mut random,
            ),
            Some(true)
        );
        assert_eq!(level.get_block(origin), stone);
        assert_eq!(
            place_simple_random_selector(
                &PlacedFeatureSet::Tag("test:empty".to_string()),
                &mut level,
                origin,
                &mut random,
            ),
            Some(false)
        );
    }
}
