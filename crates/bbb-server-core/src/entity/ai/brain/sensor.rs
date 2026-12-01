//! The `Sensor` contract and the world one brain tick reads.

use crate::random::GameRandom;
use bbb_protocol::packets::{BlockPos, Vec3d};
use bbb_server_types::geometry::Aabb;
use uuid::Uuid;

use super::effect::BrainWorldEffect;
use super::memory::MemoryPath;
use crate::entity::ai::mob::brain_runtime::BrainBodyFacts;
use crate::entity::GroundPathType;

/// `Sensor.DEFAULT_SCAN_RATE` (`Sensor.java:14`), which a sensor naming no rate
/// scans at (`Sensor.java:36-38`).
pub const DEFAULT_SCAN_RATE: i32 = 20;

/// Every field is a state-local read: the collision shape and the face
/// predicates come from the generated 26.1 block-state facts, so a state whose
/// shape is dynamic has no answer here and [`BrainWorld::block_facts`] refuses
/// it rather than reporting a stale one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrainBlockFacts {
    pub is_air: bool,
    pub is_solid_render: bool,
    pub has_fluid: bool,
    pub fluid_is_water: bool,
    pub fluid_supports_frogspawn: bool,
    pub supports_frogspawn: bool,
    pub prefers_frog_jump: bool,
    pub is_water_block: bool,
    pub collision_shape_empty: bool,
    pub collision_face_up_empty: bool,
    pub face_sturdy_up: bool,
}

/// The candidate's own brain is not reachable while this body ticks, so
/// [`BrainWorld::entity_breed_facts`] answers from the projection the mob
/// runtime took before the tick; a candidate outside it is one this world
/// cannot answer for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrainBreedFacts {
    pub same_class: bool,
    pub in_love: bool,
    pub panicking: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SensorType {
    NearestLivingEntities,
    NearestPlayers,
    HurtBy,
    FrogTemptations,
    FrogAttackables,
    IsInWater,
    SecondaryPois,
    VillagerHostiles,
    GolemDetected,
}

impl SensorType {
    /// The registry path the type is registered under (`SensorType.java:16-19`,
    /// `:21`, `:38`, `:40`, `:41`).
    pub const fn resource_id(self) -> &'static str {
        match self {
            Self::NearestLivingEntities => "minecraft:nearest_living_entities",
            Self::NearestPlayers => "minecraft:nearest_players",
            Self::HurtBy => "minecraft:hurt_by",
            Self::FrogTemptations => "minecraft:frog_temptations",
            Self::FrogAttackables => "minecraft:frog_attackables",
            Self::IsInWater => "minecraft:is_in_water",
            Self::SecondaryPois => "minecraft:secondary_pois",
            Self::VillagerHostiles => "minecraft:villager_hostiles",
            Self::GolemDetected => "minecraft:golem_detected",
        }
    }
}

/// One cell as a farmer sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FarmCell {
    /// A `CropBlock` at its maximum age.
    RipeCrop,
    GrowingCrop,
    /// Air above farmland.
    EmptyFarmland,
    Other,
}

/// See [`BrainWorld::villager_job_facts`].
#[derive(Debug, Clone, PartialEq)]
pub struct VillagerJobFacts {
    pub profession: &'static str,
    pub xp: i32,
    pub job_site: Option<super::memory::MemoryGlobalPos>,
    pub has_potential_job_site: bool,
}

/// Live age and play partner of a nearby villager.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VillagerPlayFacts {
    pub baby: bool,
    pub interaction_target: Option<i32>,
}

/// What a world knows about another entity a sensor names.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BrainEntityFacts {
    /// `Entity.isAlive()`.
    pub alive: bool,
    pub living: bool,
    pub entity_resource_id: &'static str,
    pub uuid: Uuid,
    pub position: Vec3d,
    pub eye_y: f64,
    pub bounding_box: Aabb,
    pub slime_size: Option<i32>,
    pub spectator: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EntityTargetingTest {
    pub entity_id: i32,
    /// `TargetingConditions.forCombat()` rather than `forNonCombat()`.
    pub combat: bool,
    pub range: f64,
    pub ignore_line_of_sight: bool,
    pub ignore_invisibility: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BrainPlayer {
    /// `Entity.getId()`.
    pub entity_id: i32,
    /// `Player.getMainHandItem().getItem()` as a built-in item type id, `None`
    /// for the empty stack `Player.getMainHandItem()` answers with.
    pub main_hand_item_id: Option<i32>,
    /// `Player.getOffhandItem().getItem()`, the same way.
    pub off_hand_item_id: Option<i32>,
}

/// Concrete borrowed world context for one brain tick.
///
/// Production builds wrap [`MobBrainWorld`] directly with zero trait dispatch
/// or replay buffering; unit tests can pass `&mut TestWorld` via `Into`.
#[cfg(not(test))]
pub struct BrainWorld<'a, 'l, 'w>(
    crate::entity::ai::mob::brain_runtime::MobBrainWorld<'a, 'l, 'w>,
);

#[cfg(test)]
enum BrainWorldInner<'a, 'l, 'w> {
    Live(Box<crate::entity::ai::mob::brain_runtime::MobBrainWorld<'a, 'l, 'w>>),
    Test(&'a mut super::tests::TestWorld),
}

#[cfg(test)]
pub struct BrainWorld<'a, 'l, 'w>(BrainWorldInner<'a, 'l, 'w>);

impl<'a, 'l, 'w> BrainWorld<'a, 'l, 'w> {
    pub(crate) fn live(
        world: crate::entity::ai::mob::brain_runtime::MobBrainWorld<'a, 'l, 'w>,
    ) -> Self {
        #[cfg(not(test))]
        {
            Self(world)
        }
        #[cfg(test)]
        {
            Self(BrainWorldInner::Live(Box::new(world)))
        }
    }
}

#[cfg(test)]
impl<'a> From<&'a mut super::tests::TestWorld> for BrainWorld<'a, '_, '_> {
    fn from(world: &'a mut super::tests::TestWorld) -> Self {
        Self(BrainWorldInner::Test(world))
    }
}

macro_rules! delegate_brain_world {
    (
        $(
            $(#[$meta:meta])*
            fn $name:ident(&self $(, $arg:ident : $ty:ty)* $(,)?) -> $ret:ty $(= $default:expr)?;
        )*
    ) => {
        impl<'a, 'l, 'w> BrainWorld<'a, 'l, 'w> {
            $(
                $(#[$meta])*
                pub fn $name(&self $(, $arg : $ty)*) -> $ret {
                    #[cfg(not(test))]
                    {
                        self.0.$name($($arg),*)
                    }
                    #[cfg(test)]
                    {
                        match &self.0 {
                            BrainWorldInner::Live(world) => world.$name($($arg),*),
                            BrainWorldInner::Test(_world) => delegate_brain_world!(@test_call _world, $name ($($arg),*) $(, $default)?),
                        }
                    }
                }
            )*
        }
    };
    (@test_call $world:ident, $name:ident ($($arg:ident),*)) => {
        $world.$name($($arg),*)
    };
    (@test_call $world:ident, $name:ident ($($arg:ident),*), $default:expr) => {
        $default
    };
}

macro_rules! delegate_brain_world_mut {
    (
        $(
            $(#[$meta:meta])*
            fn $name:ident(&mut self $(, $arg:ident : $ty:ty)* $(,)?) $(-> $ret:ty)? $(= $default:expr)?;
        )*
    ) => {
        impl<'a, 'l, 'w> BrainWorld<'a, 'l, 'w> {
            $(
                $(#[$meta])*
                pub fn $name(&mut self $(, $arg : $ty)*) $(-> $ret)? {
                    #[cfg(not(test))]
                    {
                        self.0.$name($($arg),*)
                    }
                    #[cfg(test)]
                    {
                        match &mut self.0 {
                            BrainWorldInner::Live(world) => world.$name($($arg),*),
                            BrainWorldInner::Test(_world) => delegate_brain_world_mut!(@test_call _world, $name ($($arg),*) $(, $default)?),
                        }
                    }
                }
            )*
        }
    };
    (@test_call $world:ident, $name:ident ($($arg:ident),*)) => {
        $world.$name($($arg),*)
    };
    (@test_call $world:ident, $name:ident ($($arg:ident),*), $default:expr) => {
        $default
    };
}

delegate_brain_world! {
    fn game_time(&self) -> i64;
    fn body(&self) -> &BrainBodyFacts;
    fn body_has_passenger(&self, entity_id: i32) -> bool;
    fn entity_breed_facts(&self, entity_id: i32) -> Option<BrainBreedFacts>;
    fn body_can_attack(&self, entity_id: i32) -> bool;
    fn damage_type_in_tag(&self, damage_type: &str, tag_id: &str) -> bool;
    fn entity_type_in_tag(&self, entity_resource_id: &str, tag_id: &str) -> bool;
    fn item_in_tag(&self, item_type_id: i32, tag_id: &str) -> bool;
    fn entity_facts(&self, entity_id: i32) -> Option<BrainEntityFacts>;
    fn nearest_living_entities(&self, range: f64) -> Vec<i32>;
    fn nearest_players(&self, range: f64) -> Vec<i32>;
    fn players_within(&self, range: f64) -> Vec<BrainPlayer>;
    fn targeting_test(&self, test: EntityTargetingTest) -> bool;
    fn entity_distance_to_sqr(&self, entity_id: i32) -> Option<f64>;
    fn body_path_distance_to(&self, entity_id: i32, reach_range: i32) -> Option<f32>;
    fn body_path(&self) -> Option<MemoryPath>;
    fn body_navigation_is_done(&self) -> bool;
    fn body_navigation_is_stuck(&self) -> bool;
    fn body_pathfinding_malus(&self, path_type: GroundPathType) -> f32;
    fn body_can_fit_at(&self, area: Aabb) -> bool;
    fn body_path_reaches(&self, pos: BlockPos, reach_range: i32, max_path_length: f32) -> Option<bool>;
    fn body_path_to_pois(&self, positions: &[BlockPos], reach_range: i32, max_path_length: f32) -> Option<(BlockPos, bool)>;
    fn block_facts(&self, pos: BlockPos) -> Option<BrainBlockFacts>;
    fn block_path_type(&self, pos: BlockPos) -> Option<GroundPathType>;
    fn tongue_target(&self) -> Option<i32>;
    fn dimension(&self) -> &str = "";
    fn poi_is_acquirable_job_site(&self, type_id: &str) -> bool = false;
    fn bed_occupied(&self, pos: BlockPos) -> Option<bool> = None;
    fn mob_griefing(&self) -> bool = false;
    fn villager_can_breed(&self, entity_id: i32) -> bool = false;
    fn farm_cell(&self, pos: BlockPos) -> FarmCell = FarmCell::Other;
    fn farmland_around(&self, center: BlockPos) -> Vec<BlockPos> = Vec::new();
    fn villager_sleeps_in(&self, pos: BlockPos) -> bool = false;
    fn villager_job_facts(&self, entity_id: i32) -> Option<VillagerJobFacts> = None;
    fn villager_can_reach_job_site(&self, entity_id: i32, pos: BlockPos, reach: i32) -> bool = false;
    fn villager_play_facts(&self, entity_id: i32) -> Option<VillagerPlayFacts> = None;
    fn is_village(&self, pos: BlockPos) -> bool = false;
    fn closest_village_section(&self, pos: BlockPos) -> Option<BlockPos> = None;
    fn can_see_sky(&self, pos: BlockPos) -> bool = true;
}

delegate_brain_world_mut! {
    fn body_prepare_path(&mut self, pos: BlockPos, reach_range: i32) -> Option<MemoryPath>;
    fn body_start_prepared_path(&mut self, speed_modifier: f32);
    fn body_default_random_pos_towards(
        &mut self,
        random: &GameRandom,
        horizontal_dist: i32,
        vertical_dist: i32,
        towards: Vec3d,
        max_xz_radians: f64,
    ) -> Option<Option<Vec3d>>;
    fn look_at(&mut self, position: Vec3d);
    fn request_body_jump(&mut self);
    fn body_land_random_pos(
        &mut self,
        random: &GameRandom,
        horizontal_dist: i32,
        vertical_dist: i32,
    ) -> Option<Option<Vec3d>>;
    fn body_outdoor_position(&mut self, random: &GameRandom) -> Option<Vec3d> = None;
    fn body_has_no_blocks_above(&mut self) -> bool = false;
    fn body_swim_target_pos(&mut self, random: &GameRandom) -> Option<Option<Vec3d>>;
    fn level_random_next_int(&mut self, bound: i32) -> i32;
    fn body_closest_water(
        &mut self,
        horizontal_dist: i32,
        vertical_dist: i32,
        two_wide: bool,
    ) -> Option<Option<BlockPos>>;
    fn set_tongue_target(&mut self, entity_id: Option<i32>);
    fn stop_body_navigation(&mut self);
    fn apply_effect(&mut self, effect: BrainWorldEffect);
    fn job_site_candidates(
        &mut self,
        center: BlockPos,
        radius: i32,
        poi_type: Option<&str>,
        limit: usize,
        allowed: &dyn Fn(BlockPos) -> bool,
    ) -> Vec<BlockPos> = Vec::new();
    fn poi_type_at(&mut self, pos: BlockPos) -> Option<&'static str> = None;
    fn poi_take(&mut self, pos: BlockPos) -> bool = false;
    fn poi_release(&mut self, pos: BlockPos) = ();
    fn body_land_random_pos_away(
        &mut self,
        random: &GameRandom,
        horizontal_dist: i32,
        vertical_dist: i32,
        avoid: Vec3d,
    ) -> Option<Option<Vec3d>> = None;
    fn home_pois_within(&mut self, center: BlockPos, radius: i32) -> Vec<BlockPos> = Vec::new();
}

/// One registered sensor with the counter `Sensor.tick` gates it with.
#[derive(Clone)]
pub(super) struct SensorEntry {
    pub(super) sensor_type: SensorType,
    pub(super) time_to_tick: i64,
}
