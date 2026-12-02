use super::*;
use bbb_server_datapack::damage::{
    builtin_damage_type_registry, player_max_absorption, player_max_health, tick_damage_state,
    DamageTypeFacts, HurtEntity,
};

struct NoopHooks;

impl PlayerHurtHooks for NoopHooks {
    fn immune_to_damage(&mut self) -> bool {
        false
    }
    fn item_blocking(&mut self, _damage: f32) -> Option<f32> {
        None
    }
    fn hurt_helmet(&mut self, _damage: f32) -> bool {
        false
    }
    fn absorb(&mut self, damage: f32) -> f32 {
        damage
    }
}

fn hurt_player(
    target: HurtTarget,
    source: HurtSource<'_>,
    damage: f32,
    difficulty: Difficulty,
    rules: DamageGameRules,
) -> HurtOutcome {
    hurt_player_with_hooks(
        target,
        source,
        false,
        damage,
        difficulty,
        rules,
        &mut NoopHooks,
    )
}

fn registry() -> &'static [DamageTypeFacts] {
    builtin_damage_type_registry()
}

fn damage_type<'a>(registry: &'a [DamageTypeFacts], resource_id: &str) -> &'a DamageTypeFacts {
    registry
        .iter()
        .find(|entry| entry.resource_id == resource_id)
        .unwrap_or_else(|| panic!("{resource_id} is in the damage type registry"))
}

fn survival_target(state: PlayerDamageState) -> HurtTarget {
    HurtTarget {
        state,
        abilities_invulnerable: false,
        entity_invulnerable: false,
        client_loaded: true,
        changing_dimension: false,
        max_health: player_max_health(),
        max_absorption: player_max_absorption(),
    }
}

fn generic<'a>(registry: &'a [DamageTypeFacts]) -> HurtSource<'a> {
    HurtSource {
        damage_type: damage_type(registry, "minecraft:generic"),
        causing_player: None,
        direct_player: None,
        source_position: None,
        arrow_owner_player: false,
        team_refuses_harm: false,
    }
}

#[test]
fn the_health_clamps_follow_the_attribute_rather_than_its_base() {
    let absorbed = hurt_player(
        HurtTarget {
            state: PlayerDamageState {
                absorption_amount: 4.0,
                ..PlayerDamageState::created()
            },
            max_absorption: 4.0,
            ..survival_target(PlayerDamageState::created())
        },
        generic(registry()),
        3.0,
        Difficulty::Normal,
        DamageGameRules::default(),
    );
    assert!(absorbed.succeeded);
    assert_eq!(absorbed.state.health, 20.0);
    assert_eq!(absorbed.state.absorption_amount, 1.0);
}

#[test]
fn a_hurt_reports_what_it_applied_and_what_absorption_ate() {
    let registry = registry();
    let rules = DamageGameRules::default();

    let plain = hurt_player(
        survival_target(PlayerDamageState::created()),
        generic(registry),
        7.0,
        Difficulty::Normal,
        rules,
    );
    assert_eq!(plain.applied_damage, 7.0);
    assert_eq!(plain.absorbed_damage, 0.0);
    assert_eq!(plain.state.health, 13.0);

    let split = hurt_player(
        HurtTarget {
            state: PlayerDamageState {
                absorption_amount: 4.0,
                ..PlayerDamageState::created()
            },
            max_absorption: 4.0,
            ..survival_target(PlayerDamageState::created())
        },
        generic(registry),
        7.0,
        Difficulty::Normal,
        rules,
    );
    assert_eq!(split.absorbed_damage, 4.0);
    assert_eq!(split.applied_damage, 3.0);
    assert_eq!(split.state.health, 17.0);

    let swallowed = hurt_player(
        HurtTarget {
            state: PlayerDamageState {
                absorption_amount: 9.0,
                ..PlayerDamageState::created()
            },
            max_absorption: 9.0,
            ..survival_target(PlayerDamageState::created())
        },
        generic(registry),
        7.0,
        Difficulty::Normal,
        rules,
    );
    assert_eq!(swallowed.absorbed_damage, 7.0);
    assert_eq!(swallowed.applied_damage, 0.0);
    assert_eq!(swallowed.state.absorption_amount, 2.0);
    assert_eq!(swallowed.state.health, 20.0);

    let overkill = hurt_player(
        survival_target(PlayerDamageState {
            health: 5.0,
            ..PlayerDamageState::created()
        }),
        generic(registry),
        40.0,
        Difficulty::Normal,
        rules,
    );
    assert_eq!(overkill.applied_damage, 40.0);
    assert_eq!(overkill.state.health, 0.0);
    assert!(overkill.died);

    let refused = hurt_player(
        HurtTarget {
            abilities_invulnerable: true,
            ..survival_target(PlayerDamageState::created())
        },
        generic(registry),
        7.0,
        Difficulty::Normal,
        rules,
    );
    assert!(!refused.succeeded);
    assert_eq!(refused.applied_damage, 0.0);
    assert_eq!(refused.absorbed_damage, 0.0);
}

#[test]
fn a_player_keeps_the_absorption_that_the_living_entity_body_would_take_twice() {
    let huge = hurt_player(
        HurtTarget {
            state: PlayerDamageState {
                absorption_amount: 0.5,
                ..PlayerDamageState::created()
            },
            max_absorption: 0.5,
            ..survival_target(PlayerDamageState::created())
        },
        generic(registry()),
        1.0e9,
        Difficulty::Normal,
        DamageGameRules::default(),
    );
    assert_eq!(huge.absorbed_damage, 0.0, "1.0e9 - 0.5 is 1.0e9 in f32");
    assert_eq!(huge.state.absorption_amount, 0.5);
    assert!(huge.died);
}

#[test]
fn a_hurt_reports_the_hunger_the_damage_type_costs() {
    let registry = registry();
    let rules = DamageGameRules::default();
    let cactus = HurtSource {
        damage_type: damage_type(registry, "minecraft:cactus"),
        ..generic(registry)
    };
    let landed = hurt_player(
        survival_target(PlayerDamageState::created()),
        cactus,
        1.0,
        Difficulty::Normal,
        rules,
    );
    assert_eq!(landed.applied_damage, 1.0);
    assert_eq!(landed.food_exhaustion, 0.1);

    let swallowed = hurt_player(
        HurtTarget {
            state: PlayerDamageState {
                absorption_amount: 4.0,
                ..PlayerDamageState::created()
            },
            max_absorption: 4.0,
            ..survival_target(PlayerDamageState::created())
        },
        cactus,
        1.0,
        Difficulty::Normal,
        rules,
    );
    assert_eq!(swallowed.applied_damage, 0.0);
    assert_eq!(swallowed.food_exhaustion, 0.0);

    let refused = hurt_player(
        HurtTarget {
            abilities_invulnerable: true,
            ..survival_target(PlayerDamageState::created())
        },
        cactus,
        1.0,
        Difficulty::Normal,
        rules,
    );
    assert!(!refused.succeeded);
    assert_eq!(refused.food_exhaustion, 0.0);
}

#[test]
fn a_creative_target_refuses_a_source_that_does_not_bypass_invulnerability() {
    let registry = registry();
    let target = HurtTarget {
        abilities_invulnerable: true,
        ..survival_target(PlayerDamageState::created())
    };
    let refused = hurt_player(
        target,
        generic(registry),
        5.0,
        Difficulty::Normal,
        DamageGameRules::default(),
    );
    assert!(!refused.succeeded);
    assert_eq!(refused.state, PlayerDamageState::created());

    let killed = hurt_player(
        target,
        HurtSource {
            damage_type: damage_type(registry, "minecraft:out_of_world"),
            ..generic(registry)
        },
        5.0,
        Difficulty::Normal,
        DamageGameRules::default(),
    );
    assert!(killed.succeeded);
    assert_eq!(killed.state.health, 15.0);
}

#[test]
fn the_twenty_tick_window_only_charges_the_difference() {
    let registry = registry();
    let source = generic(registry);
    let first = hurt_player(
        survival_target(PlayerDamageState::created()),
        source,
        4.0,
        Difficulty::Normal,
        DamageGameRules::default(),
    );
    assert!(first.succeeded);
    assert_eq!(first.state.health, 16.0);
    assert_eq!(first.state.invulnerable_time, INVULNERABLE_TICKS);
    assert_eq!(first.state.last_hurt, 4.0);
    assert_eq!(first.state.hurt_time, HURT_DURATION);

    let ignored = hurt_player(
        survival_target(first.state),
        source,
        4.0,
        Difficulty::Normal,
        DamageGameRules::default(),
    );
    assert!(!ignored.succeeded);
    assert_eq!(ignored.state, first.state);

    let mut inside_window = first.state;
    for _ in 0..5 {
        inside_window = tick_damage_state(inside_window);
    }
    assert_eq!(inside_window.invulnerable_time, INVULNERABLE_TICKS - 5);
    assert_eq!(inside_window.hurt_time, HURT_DURATION - 5);
    let topped_up = hurt_player(
        survival_target(inside_window),
        source,
        6.0,
        Difficulty::Normal,
        DamageGameRules::default(),
    );
    assert!(topped_up.succeeded);
    assert_eq!(topped_up.state.health, 14.0);
    assert_eq!(topped_up.state.last_hurt, 6.0);
    assert_eq!(topped_up.state.invulnerable_time, INVULNERABLE_TICKS - 5);
    assert_eq!(topped_up.state.hurt_time, HURT_DURATION - 5);
    assert!(!topped_up.broadcast_damage_event);
    assert_eq!(topped_up.sound, None);

    let mut state = first.state;
    for _ in 0..(INVULNERABLE_TICKS - 10) {
        state = tick_damage_state(state);
    }
    assert_eq!(state.invulnerable_time, 10);
    let full = hurt_player(
        survival_target(state),
        source,
        1.0,
        Difficulty::Normal,
        DamageGameRules::default(),
    );
    assert!(full.succeeded);
    assert_eq!(full.state.health, 15.0);
    assert_eq!(full.state.invulnerable_time, INVULNERABLE_TICKS);
}

#[test]
fn a_lethal_hit_bottoms_the_health_out_and_reports_the_death_sound() {
    let registry = registry();
    let killed = hurt_player(
        survival_target(PlayerDamageState::created()),
        generic(registry),
        40.0,
        Difficulty::Normal,
        DamageGameRules::default(),
    );
    assert!(killed.succeeded);
    assert!(killed.died);
    assert_eq!(killed.state.health, 0.0);
    assert!(killed.state.is_dead_or_dying());
    assert_eq!(killed.sound, Some(PLAYER_DEATH_SOUND));
    assert!(killed.broadcast_damage_event);

    let again = hurt_player(
        survival_target(killed.state),
        generic(registry),
        1.0,
        Difficulty::Normal,
        DamageGameRules::default(),
    );
    assert!(!again.succeeded);
}

#[test]
fn a_restored_absorption_takes_the_hit_before_the_health_does() {
    let registry = registry();
    let restored = PlayerDamageState {
        absorption_amount: 6.0,
        ..PlayerDamageState::created()
    };
    let absorbed = hurt_player(
        survival_target(restored),
        generic(registry),
        4.0,
        Difficulty::Normal,
        DamageGameRules::default(),
    );
    assert!(absorbed.succeeded);
    assert_eq!(absorbed.state.health, 20.0);
    assert_eq!(absorbed.state.absorption_amount, 0.0);
}

#[test]
fn only_the_always_scaled_types_follow_the_difficulty() {
    let registry = registry();
    for difficulty in [
        Difficulty::Peaceful,
        Difficulty::Easy,
        Difficulty::Normal,
        Difficulty::Hard,
    ] {
        let hurt = hurt_player(
            survival_target(PlayerDamageState::created()),
            generic(registry),
            4.0,
            difficulty,
            DamageGameRules::default(),
        );
        assert!(hurt.succeeded, "{difficulty:?}");
        assert_eq!(hurt.state.health, 16.0, "{difficulty:?}");
    }

    let explosion = damage_type(registry, "minecraft:explosion");
    assert_eq!(explosion.scaling, DamageScaling::Always);
    let scaled = |difficulty| {
        hurt_player(
            survival_target(PlayerDamageState::created()),
            HurtSource {
                damage_type: explosion,
                ..generic(registry)
            },
            4.0,
            difficulty,
            DamageGameRules::default(),
        )
    };
    assert!(!scaled(Difficulty::Peaceful).succeeded);
    assert_eq!(scaled(Difficulty::Easy).state.health, 17.0);
    assert_eq!(scaled(Difficulty::Normal).state.health, 16.0);
    assert_eq!(scaled(Difficulty::Hard).state.health, 14.0);
}

#[test]
fn the_four_damage_game_rules_and_the_pvp_one_refuse_their_own_sources() {
    let registry = registry();
    let rules = |rule: fn(&mut DamageGameRules)| {
        let mut rules = DamageGameRules::default();
        rule(&mut rules);
        rules
    };
    for (resource_id, off) in [
        (
            "minecraft:fall",
            rules(|rules| rules.fall_damage = false) as DamageGameRules,
        ),
        (
            "minecraft:drown",
            rules(|rules| rules.drowning_damage = false),
        ),
        (
            "minecraft:in_fire",
            rules(|rules| rules.fire_damage = false),
        ),
        (
            "minecraft:freeze",
            rules(|rules| rules.freeze_damage = false),
        ),
    ] {
        let source = HurtSource {
            damage_type: damage_type(registry, resource_id),
            ..generic(registry)
        };
        assert!(
            hurt_player(
                survival_target(PlayerDamageState::created()),
                source,
                4.0,
                Difficulty::Normal,
                DamageGameRules::default(),
            )
            .succeeded,
            "{resource_id} lands while its rule is on"
        );
        assert!(
            !hurt_player(
                survival_target(PlayerDamageState::created()),
                source,
                4.0,
                Difficulty::Normal,
                off,
            )
            .succeeded,
            "{resource_id} is refused while its rule is off"
        );
    }

    let by_player = HurtSource {
        causing_player: Some(HurtEntity {
            entity_id: 7,
            instabuild: false,
        }),
        direct_player: Some(HurtEntity {
            entity_id: 7,
            instabuild: false,
        }),
        ..generic(registry)
    };
    assert!(
        hurt_player(
            survival_target(PlayerDamageState::created()),
            by_player,
            4.0,
            Difficulty::Normal,
            DamageGameRules::default(),
        )
        .succeeded
    );
    assert!(
        !hurt_player(
            survival_target(PlayerDamageState::created()),
            by_player,
            4.0,
            Difficulty::Normal,
            DamageGameRules {
                pvp: false,
                ..DamageGameRules::default()
            },
        )
        .succeeded
    );
}

#[test]
fn a_creative_source_reaches_an_entity_invulnerable_target() {
    let registry = registry();
    let target = HurtTarget {
        entity_invulnerable: true,
        ..survival_target(PlayerDamageState::created())
    };
    assert!(
        !hurt_player(
            target,
            generic(registry),
            4.0,
            Difficulty::Normal,
            DamageGameRules::default(),
        )
        .succeeded
    );
    assert!(
        hurt_player(
            target,
            HurtSource {
                causing_player: Some(HurtEntity {
                    entity_id: 7,
                    instabuild: true,
                }),
                direct_player: Some(HurtEntity {
                    entity_id: 7,
                    instabuild: true,
                }),
                ..generic(registry)
            },
            4.0,
            Difficulty::Normal,
            DamageGameRules::default(),
        )
        .succeeded
    );
}

#[test]
fn a_session_that_has_not_loaded_takes_nothing() {
    let registry = registry();
    let target = HurtTarget {
        client_loaded: false,
        changing_dimension: false,
        ..survival_target(PlayerDamageState::created())
    };
    assert!(
        !hurt_player(
            target,
            generic(registry),
            4.0,
            Difficulty::Normal,
            DamageGameRules::default(),
        )
        .succeeded
    );
}

#[test]
fn a_session_in_the_middle_of_a_dimension_change_takes_nothing() {
    let registry = registry();
    let target = HurtTarget {
        client_loaded: true,
        changing_dimension: true,
        ..survival_target(PlayerDamageState::created())
    };
    assert!(
        !hurt_player(
            target,
            generic(registry),
            4.0,
            Difficulty::Normal,
            DamageGameRules::default(),
        )
        .succeeded
    );
}

#[test]
fn invulnerability_and_hurt_gates_agree_on_entity_tags_and_dimension_change() {
    let registry = registry();
    let rules = DamageGameRules::default();
    let base = survival_target(PlayerDamageState::created());
    for target in [
        HurtTarget {
            abilities_invulnerable: true,
            ..base
        },
        HurtTarget {
            state: PlayerDamageState {
                health: 0.0,
                death_time: 12,
                ..base.state
            },
            ..base
        },
        HurtTarget {
            state: PlayerDamageState {
                invulnerable_time: INVULNERABLE_TICKS,
                last_hurt: 10.0,
                hurt_time: HURT_DURATION,
                ..base.state
            },
            ..base
        },
    ] {
        for resource_id in ["minecraft:wither", "minecraft:in_fire"] {
            let source = HurtSource {
                damage_type: damage_type(registry, resource_id),
                ..generic(registry)
            };
            assert!(!player_is_invulnerable_to(&target, &source, rules));
            assert!(!hurt_player(target, source, 1.0, Difficulty::Normal, rules).succeeded);
        }
    }
    for resource_id in ["minecraft:generic", "minecraft:ender_pearl"] {
        let source = HurtSource {
            damage_type: damage_type(registry, resource_id),
            ..generic(registry)
        };
        let target = HurtTarget {
            changing_dimension: true,
            ..base
        };
        let immune = resource_id != "minecraft:ender_pearl";
        let outcome = hurt_player(target, source, 5.0, Difficulty::Normal, rules);
        assert_eq!(outcome.succeeded, !immune);
        assert_eq!(outcome.state.health, if immune { 20.0 } else { 15.0 });
    }
}
