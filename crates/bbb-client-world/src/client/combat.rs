use bbb_protocol::attribute_types::{
    VANILLA_ATTRIBUTE_ATTACK_DAMAGE_ID, VANILLA_ATTRIBUTE_ATTACK_KNOCKBACK_ID,
    VANILLA_ATTRIBUTE_ATTACK_SPEED_ID, VANILLA_ATTRIBUTE_KNOCKBACK_RESISTANCE_ID,
};
use bbb_protocol::entity_types::{
    vanilla_entity_type_is_redirectable_projectile, VANILLA_ENTITY_TYPE_PLAYER_ID,
};
use bbb_protocol::packets::{
    PlayerCombatEnd as ProtocolPlayerCombatEnd, PlayerCombatKill as ProtocolPlayerCombatKill,
};
use bbb_protocol::RichTextComponent;
use serde::{Deserialize, Serialize};

use crate::entities::{
    calculate_view_vector, vanilla_entity_metadata_type_accepts_local_attack_hurt,
    vanilla_entity_metadata_type_is_projectile,
};
use crate::WorldStore;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientCombatState {
    #[serde(default)]
    pub last_combat: Option<PlayerCombatEventState>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayerCombatEventState {
    pub kind: String,
    pub duration: Option<i32>,
    pub player_id: Option<i32>,
    pub message: Option<RichTextComponent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientDeathScreenState {
    pub generation: u64,
    pub cause_of_death: RichTextComponent,
    pub score: i32,
    pub hardcore: bool,
}

/// Canonical world inputs for Vanilla's crosshair attack indicator.
///
/// Target range is intentionally absent: native's canonical crosshair pick
/// already applies the active item's `ATTACK_RANGE` before it supplies
/// `target_entity_id`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LocalPlayerCrosshairAttackIndicatorState {
    pub strength_scale: f32,
    pub full: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayerCombatKillApplyOutcome {
    Ignored,
    DeathScreenOpened,
    PerformRespawn,
}

impl WorldStore {
    pub fn apply_player_combat_enter(&mut self) {
        self.counters.player_combat_enter_packets += 1;
        self.client_combat.last_combat = Some(PlayerCombatEventState {
            kind: "enter".to_string(),
            duration: None,
            player_id: None,
            message: None,
        });
    }

    pub fn apply_player_combat_end(&mut self, packet: ProtocolPlayerCombatEnd) {
        self.counters.player_combat_end_packets += 1;
        self.client_combat.last_combat = Some(PlayerCombatEventState {
            kind: "end".to_string(),
            duration: Some(packet.duration),
            player_id: None,
            message: None,
        });
    }

    pub fn apply_player_combat_kill(
        &mut self,
        packet: ProtocolPlayerCombatKill,
    ) -> PlayerCombatKillApplyOutcome {
        self.counters.player_combat_kill_packets += 1;
        if !self.preflight_packet_components(&packet, "player combat kill") {
            return PlayerCombatKillApplyOutcome::Ignored;
        }
        self.client_combat.last_combat = Some(PlayerCombatEventState {
            kind: "kill".to_string(),
            duration: None,
            player_id: Some(packet.player_id),
            message: Some(packet.message.clone()),
        });

        if self.local_player_id() != Some(packet.player_id) {
            return PlayerCombatKillApplyOutcome::Ignored;
        }
        if !self.gameplay.show_death_screen {
            return PlayerCombatKillApplyOutcome::PerformRespawn;
        }

        let score = self.local_player_score();
        let hardcore = self.is_hardcore();
        self.client_ui.replace_screen();
        self.client_ui.death_screen_generation =
            self.client_ui.death_screen_generation.saturating_add(1);
        self.push_screen_request(crate::ScreenRequest::Death(ClientDeathScreenState {
            generation: self.client_ui.death_screen_generation,
            cause_of_death: packet.message,
            score,
            hardcore,
        }));
        PlayerCombatKillApplyOutcome::DeathScreenOpened
    }

    pub fn client_combat(&self) -> &ClientCombatState {
        &self.client_combat
    }

    pub fn last_player_combat(&self) -> Option<&PlayerCombatEventState> {
        self.client_combat.last_combat.as_ref()
    }

    /// Applies the client-owned state mutations from Vanilla `Player.attack`.
    ///
    /// The server remains authoritative for damage, enchantments, critical and
    /// sweep effects, sounds, stats, item damage, and target removal. The return
    /// value reports whether `causeExtraKnockback` called `setSprinting(false)`;
    /// the native input owner uses it to keep command ordering outside world.
    pub fn apply_local_player_attack_prediction(
        &mut self,
        target_id: i32,
        sprinting: bool,
    ) -> bool {
        let Some(target_type_id) = self.entity_type_id(target_id) else {
            return false;
        };
        let Some(mut player_pose) = self.local_player.pose else {
            return false;
        };

        // Vanilla `Player.deflectProjectile` (`Player.java:1019-1028`) queries
        // live `#minecraft:redirectable_projectile` on the target entity holder.
        if self.entity_type_is_in_tag(
            target_type_id,
            "minecraft:redirectable_projectile",
            vanilla_entity_type_is_redirectable_projectile,
        ) && vanilla_entity_metadata_type_is_projectile(target_type_id)
        {
            let look = calculate_view_vector(player_pose.x_rot, player_pose.y_rot);
            let _ = self
                .entities
                .with_transform_mut(target_id, |target| target.delta_movement = look);
            return false;
        }

        // Vanilla `RemotePlayer.hurtClient` (`RemotePlayer.java:32-34`) returns
        // true, so `Player.attack` (`Player.java:985-987`) reaches
        // `causeExtraKnockback` against other players as well as accepting
        // non-living and custom living targets.
        let target_is_living = target_type_id == VANILLA_ENTITY_TYPE_PLAYER_ID
            || crate::entities::content_facts::mod_entity_spec(
                target_type_id,
                self.content_registry(),
            )
            .is_some_and(|spec| spec.is_living);
        let accepts_attack_hurt = target_is_living
            || vanilla_entity_metadata_type_accepts_local_attack_hurt(target_type_id);
        if !accepts_attack_hurt {
            return false;
        }

        // LocalPlayer inherits Player.getEnchantedDamage, which returns the
        // input damage unchanged. Only ServerPlayer applies enchantments.
        let Some(base_damage) =
            self.local_player_attribute_value(VANILLA_ATTRIBUTE_ATTACK_DAMAGE_ID)
        else {
            return false;
        };
        if !base_damage.is_finite() || base_damage <= 0.0 {
            return false;
        }

        let attack_strength = self.local_player_attack_strength_scale(0.5);
        let sprint_knockback = if sprinting && attack_strength > 0.9 {
            0.5_f32
        } else {
            0.0
        };
        let attribute_knockback = self
            .local_player_attribute_value(VANILLA_ATTRIBUTE_ATTACK_KNOCKBACK_ID)
            .filter(|value| value.is_finite())
            .unwrap_or(0.0) as f32
            / 2.0;
        let knockback = attribute_knockback + sprint_knockback;
        if knockback <= 0.0 {
            return false;
        }

        // Vanilla `Player.causeExtraKnockback` (`Player.java:1120-1134`):
        // living targets take `LivingEntity.knockback` (`LivingEntity.java:1612-1630`),
        // non-living targets take `Entity.push`, and the attacker always slows down
        // horizontally and stops sprinting whenever `knockback > 0`.
        let pushed = if target_is_living {
            let knockback_resistance = self
                .entities
                .attribute_value(target_id, VANILLA_ATTRIBUTE_KNOCKBACK_RESISTANCE_ID)
                .filter(|value| value.is_finite())
                .unwrap_or(0.0);
            let power = f64::from(knockback) * (1.0 - knockback_resistance);
            let yaw_rad = player_pose.y_rot * (std::f32::consts::PI / 180.0);
            let xd = f64::from(yaw_rad.sin());
            let zd = -f64::from(yaw_rad.cos());
            let norm = (xd * xd + zd * zd).sqrt();
            let (dx, dz) = if norm > 0.0 {
                (xd / norm * power, zd / norm * power)
            } else {
                (0.0, 0.0)
            };
            self.entities
                .with_transform_mut(target_id, |target| {
                    if power > 0.0 {
                        let old = target.delta_movement;
                        target.delta_movement.x = old.x / 2.0 - dx;
                        target.delta_movement.y = if target.on_ground.unwrap_or(false) {
                            (old.y / 2.0 + power).min(0.4)
                        } else {
                            old.y
                        };
                        target.delta_movement.z = old.z / 2.0 - dz;
                    }
                })
                .is_some()
        } else {
            let push_direction = calculate_view_vector(0.0, player_pose.y_rot);
            let push_x = (push_direction.x as f32 * knockback) as f64;
            let push_z = (push_direction.z as f32 * knockback) as f64;
            self.entities
                .with_transform_mut(target_id, |target| {
                    target.delta_movement.x += push_x;
                    target.delta_movement.y += 0.1;
                    target.delta_movement.z += push_z;
                })
                .is_some()
        };
        if !pushed {
            return false;
        }

        player_pose.delta_movement.x *= 0.6;
        player_pose.delta_movement.z *= 0.6;
        self.local_player.pose = Some(player_pose);
        self.local_player.sprinting = false;
        true
    }

    pub fn local_player_crosshair_attack_indicator_state(
        &self,
        target_entity_id: Option<i32>,
    ) -> Option<LocalPlayerCrosshairAttackIndicatorState> {
        self.local_player_crosshair_attack_indicator_state_inner(
            target_entity_id.map(|entity_id| (entity_id, None)),
        )
    }

    /// Vanilla `Gui.extractCrosshair` (`Gui.java:431-436`) plus
    /// `AttackRange.isInRange(LocalPlayer, Vec3)` (`AttackRange.java:104-117`):
    /// validates the crosshair hit location against the active item's
    /// `minecraft:attack_range` component before showing the full indicator.
    pub fn local_player_crosshair_attack_indicator_state_for_hit(
        &self,
        target: Option<(i32, [f64; 3])>,
    ) -> Option<LocalPlayerCrosshairAttackIndicatorState> {
        self.local_player_crosshair_attack_indicator_state_inner(
            target.map(|(entity_id, location)| (entity_id, Some(location))),
        )
    }

    fn local_player_crosshair_attack_indicator_state_inner(
        &self,
        target: Option<(i32, Option<[f64; 3]>)>,
    ) -> Option<LocalPlayerCrosshairAttackIndicatorState> {
        let delay = self.local_player_attack_strength_delay()?;
        let strength_scale =
            ((self.local_player_attack_strength_ticks() as f32) / delay).clamp(0.0, 1.0);
        let full = strength_scale >= 1.0
            && delay > 5.0
            && target.is_some_and(|(entity_id, hit_location)| {
                let target_alive_living =
                    self.entity_type_id(entity_id)
                        .is_some_and(|entity_type_id| {
                            crate::entities::content_facts::entity_is_living(
                                entity_type_id,
                                self.content_registry(),
                            )
                        })
                        && self
                            .entities
                            .living_entity_health(entity_id)
                            .is_some_and(|health| health > 0.0);
                if !target_alive_living {
                    return false;
                }
                let Some(range) = self.local_active_item_attack_range() else {
                    return true;
                };
                let Some(hit_location) = hit_location else {
                    return true;
                };
                self.local_player_hit_in_attack_range(range, hit_location)
            });
        Some(LocalPlayerCrosshairAttackIndicatorState {
            strength_scale,
            full,
        })
    }

    fn local_player_hit_in_attack_range(
        &self,
        range: crate::ItemAttackRange,
        hit_location: [f64; 3],
    ) -> bool {
        let Some(pose) = self.local_player.pose else {
            return false;
        };
        let eye = [
            pose.position.x,
            pose.position.y + self.local_player_eye_height(pose),
            pose.position.z,
        ];
        let dx = hit_location[0] - eye[0];
        let dy = hit_location[1] - eye[1];
        let dz = hit_location[2] - eye[2];
        let distance = (dx * dx + dy * dy + dz * dz).sqrt();
        let is_creative = self
            .local_player
            .abilities
            .is_some_and(|abilities| abilities.instabuild);
        let effective_min = if is_creative {
            range.min_creative_reach
        } else {
            range.min_reach
        };
        let effective_max = if is_creative {
            range.max_creative_reach
        } else {
            range.max_reach
        };
        let min_reach = f64::from(effective_min) - f64::from(range.hitbox_margin);
        let max_reach = f64::from(effective_max) + f64::from(range.hitbox_margin);
        distance >= min_reach && distance <= max_reach
    }

    fn local_player_attack_strength_delay(&self) -> Option<f32> {
        let attack_speed = self.local_player_attribute_value(VANILLA_ATTRIBUTE_ATTACK_SPEED_ID)?;
        if !attack_speed.is_finite() || attack_speed <= 0.0 {
            return None;
        }
        Some((1.0 / attack_speed * 20.0) as f32)
    }

    fn local_player_attack_strength_scale(&self, partial_tick: f32) -> f32 {
        let Some(delay) = self.local_player_attack_strength_delay() else {
            return 0.0;
        };
        ((self.local_player_attack_strength_ticks() as f32 + partial_tick) / delay).clamp(0.0, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bbb_protocol::packets::{
        AddEntity as ProtocolAddEntity, EntityDataValue, EntityDataValueKind, SetEntityData,
        Vec3d as ProtocolVec3d,
    };
    use uuid::Uuid;

    #[test]
    fn tracks_last_player_combat_event_and_counters() {
        let mut store = WorldStore::new();

        store.apply_player_combat_enter();
        assert_eq!(
            store.last_player_combat(),
            Some(&PlayerCombatEventState {
                kind: "enter".to_string(),
                duration: None,
                player_id: None,
                message: None,
            })
        );

        store.apply_player_combat_end(ProtocolPlayerCombatEnd { duration: 37 });
        assert_eq!(
            store.last_player_combat(),
            Some(&PlayerCombatEventState {
                kind: "end".to_string(),
                duration: Some(37),
                player_id: None,
                message: None,
            })
        );

        store.apply_player_combat_kill(ProtocolPlayerCombatKill {
            player_id: 123,
            message: RichTextComponent::plain("You died"),
        });
        assert_eq!(
            store.last_player_combat(),
            Some(&PlayerCombatEventState {
                kind: "kill".to_string(),
                duration: None,
                player_id: Some(123),
                message: Some(RichTextComponent::plain("You died")),
            })
        );

        let counters = store.counters();
        assert_eq!(counters.player_combat_enter_packets, 1);
        assert_eq!(counters.player_combat_end_packets, 1);
        assert_eq!(counters.player_combat_kill_packets, 1);
    }

    #[test]
    fn player_combat_kill_only_opens_death_screen_for_local_player() {
        let mut store = local_player_world(7);
        store.gameplay.hardcore = true;

        assert_eq!(
            store.apply_player_combat_kill(ProtocolPlayerCombatKill {
                player_id: 8,
                message: RichTextComponent::plain("Remote death"),
            }),
            PlayerCombatKillApplyOutcome::Ignored
        );
        assert!(store.screen_requests().is_empty());

        assert_eq!(
            store.apply_player_combat_kill(ProtocolPlayerCombatKill {
                player_id: 7,
                message: RichTextComponent::plain("Local death"),
            }),
            PlayerCombatKillApplyOutcome::DeathScreenOpened
        );
        let [crate::ScreenRequest::Death(screen)] = store.screen_requests() else {
            panic!("local death screen");
        };
        assert_eq!(screen.generation, 1);
        assert_eq!(screen.cause_of_death.text(), "Local death");
        assert_eq!(screen.score, 42);
        assert!(screen.hardcore);
    }

    #[test]
    fn player_combat_kill_requests_immediate_respawn_when_screen_is_disabled() {
        let mut store = local_player_world(7);
        store.gameplay.show_death_screen = false;

        assert_eq!(
            store.apply_player_combat_kill(ProtocolPlayerCombatKill {
                player_id: 7,
                message: RichTextComponent::plain("Local death"),
            }),
            PlayerCombatKillApplyOutcome::PerformRespawn
        );
        assert!(store.screen_requests().is_empty());
    }

    #[test]
    fn local_attack_aim_deflects_redirectable_projectile_without_player_knockback() {
        let mut store = local_player_world(7);
        store.set_local_player_pose(crate::LocalPlayerPoseState {
            delta_movement: ProtocolVec3d {
                x: 0.25,
                y: 0.5,
                z: -0.75,
            },
            y_rot: 90.0,
            x_rot: -30.0,
            ..crate::LocalPlayerPoseState::default()
        });
        add_target(
            &mut store,
            8,
            bbb_protocol::entity_types::VANILLA_ENTITY_TYPE_FIREBALL_ID,
            ProtocolVec3d {
                x: 4.0,
                y: 5.0,
                z: 6.0,
            },
        );

        assert!(!store.apply_local_player_attack_prediction(8, true));

        let expected = calculate_view_vector(-30.0, 90.0);
        let target = store.probe_entity_transform(8).unwrap();
        assert_eq!(target.delta_movement.x, expected.x);
        assert_eq!(target.delta_movement.y, expected.y);
        assert_eq!(target.delta_movement.z, expected.z);
        assert_eq!(
            store.local_player_pose().unwrap().delta_movement,
            ProtocolVec3d {
                x: 0.25,
                y: 0.5,
                z: -0.75,
            }
        );
    }

    #[test]
    fn full_strength_sprint_attack_pushes_hurt_client_vehicle_and_slows_player() {
        let mut store = local_player_world(7);
        store.set_local_player_pose(crate::LocalPlayerPoseState {
            delta_movement: ProtocolVec3d {
                x: 0.2,
                y: 0.4,
                z: -0.3,
            },
            ..crate::LocalPlayerPoseState::default()
        });
        add_target(
            &mut store,
            8,
            bbb_protocol::entity_types::VANILLA_ENTITY_TYPE_MINECART_ID,
            ProtocolVec3d {
                x: 0.1,
                y: 0.2,
                z: 0.3,
            },
        );
        store.advance_client_level_entity_ticks_with_observation(5);

        assert!(store.apply_local_player_attack_prediction(8, true));

        let target = store.probe_entity_transform(8).unwrap();
        assert_f64_near(target.delta_movement.x, 0.1);
        assert_f64_near(target.delta_movement.y, 0.3);
        assert_f64_near(target.delta_movement.z, 0.8);
        let player = store.local_player_pose().unwrap();
        assert_f64_near(player.delta_movement.x, 0.12);
        assert_f64_near(player.delta_movement.y, 0.4);
        assert_f64_near(player.delta_movement.z, -0.18);
    }

    #[test]
    fn weak_or_server_hurt_target_attack_has_no_local_knockback() {
        let mut store = local_player_world(7);
        store.set_local_player_pose(crate::LocalPlayerPoseState {
            delta_movement: ProtocolVec3d {
                x: 0.2,
                y: 0.4,
                z: -0.3,
            },
            ..crate::LocalPlayerPoseState::default()
        });
        add_target(
            &mut store,
            8,
            bbb_protocol::entity_types::VANILLA_ENTITY_TYPE_MINECART_ID,
            ProtocolVec3d::default(),
        );
        add_target(
            &mut store,
            9,
            bbb_protocol::entity_types::VANILLA_ENTITY_TYPE_ZOMBIE_ID,
            ProtocolVec3d::default(),
        );

        assert!(!store.apply_local_player_attack_prediction(8, true));
        store.advance_client_level_entity_ticks_with_observation(5);
        assert!(!store.apply_local_player_attack_prediction(9, true));

        let vehicle = store.probe_entity_transform(8).unwrap().delta_movement;
        assert_eq!([vehicle.x, vehicle.y, vehicle.z], [0.0; 3]);
        let living = store.probe_entity_transform(9).unwrap().delta_movement;
        assert_eq!([living.x, living.y, living.z], [0.0; 3]);
        assert_eq!(
            store.local_player_pose().unwrap().delta_movement,
            ProtocolVec3d {
                x: 0.2,
                y: 0.4,
                z: -0.3,
            }
        );
    }

    #[test]
    fn crosshair_attack_indicator_projects_canonical_charge_and_target_eligibility() {
        let mut store = local_player_world(7);
        add_target(
            &mut store,
            8,
            bbb_protocol::entity_types::VANILLA_ENTITY_TYPE_ZOMBIE_ID,
            ProtocolVec3d::default(),
        );
        add_target(
            &mut store,
            9,
            bbb_protocol::entity_types::VANILLA_ENTITY_TYPE_MINECART_ID,
            ProtocolVec3d::default(),
        );
        assert!(
            store.apply_update_attributes(bbb_protocol::packets::UpdateAttributes {
                entity_id: 7,
                attributes: vec![bbb_protocol::packets::AttributeSnapshot {
                    attribute_id: VANILLA_ATTRIBUTE_ATTACK_SPEED_ID,
                    base: 2.0,
                    modifiers: Vec::new(),
                }],
            })
        );

        store.advance_client_level_entity_ticks_with_observation(5);
        assert_eq!(
            store.local_player_crosshair_attack_indicator_state(Some(8)),
            Some(LocalPlayerCrosshairAttackIndicatorState {
                strength_scale: 0.5,
                full: false,
            })
        );

        store.advance_client_level_entity_ticks_with_observation(5);
        assert_eq!(
            store.local_player_crosshair_attack_indicator_state(None),
            Some(LocalPlayerCrosshairAttackIndicatorState {
                strength_scale: 1.0,
                full: false,
            })
        );
        assert_eq!(
            store.local_player_crosshair_attack_indicator_state(Some(9)),
            Some(LocalPlayerCrosshairAttackIndicatorState {
                strength_scale: 1.0,
                full: false,
            })
        );
        assert_eq!(
            store.local_player_crosshair_attack_indicator_state(Some(8)),
            Some(LocalPlayerCrosshairAttackIndicatorState {
                strength_scale: 1.0,
                full: true,
            })
        );
    }

    #[test]
    fn crosshair_full_attack_indicator_requires_slow_weapon_and_positive_health() {
        let mut store = local_player_world(7);
        add_target(
            &mut store,
            8,
            bbb_protocol::entity_types::VANILLA_ENTITY_TYPE_ZOMBIE_ID,
            ProtocolVec3d::default(),
        );
        store.advance_client_level_entity_ticks_with_observation(5);
        assert_eq!(
            store.local_player_crosshair_attack_indicator_state(Some(8)),
            Some(LocalPlayerCrosshairAttackIndicatorState {
                strength_scale: 1.0,
                full: false,
            }),
            "the default 4.0 attack speed has an exact five-tick delay"
        );

        assert!(
            store.apply_update_attributes(bbb_protocol::packets::UpdateAttributes {
                entity_id: 7,
                attributes: vec![bbb_protocol::packets::AttributeSnapshot {
                    attribute_id: VANILLA_ATTRIBUTE_ATTACK_SPEED_ID,
                    base: 2.0,
                    modifiers: Vec::new(),
                }],
            })
        );
        store.advance_client_level_entity_ticks_with_observation(5);
        let accessors = crate::vanilla_entity_metadata_living_entity_accessors_for_entity_type(
            bbb_protocol::entity_types::VANILLA_ENTITY_TYPE_ZOMBIE_ID,
        )
        .expect("generated zombie living accessors");
        assert!(store.apply_set_entity_data(SetEntityData {
            id: 8,
            values: vec![EntityDataValue {
                data_id: accessors.health_data_id,
                serializer_id:
                    bbb_protocol::entity_data_serializers::VANILLA_ENTITY_DATA_SERIALIZER_FLOAT_ID,
                value: EntityDataValueKind::Float(0.0),
            }],
        }));
        assert_eq!(
            store.local_player_crosshair_attack_indicator_state(Some(8)),
            Some(LocalPlayerCrosshairAttackIndicatorState {
                strength_scale: 1.0,
                full: false,
            })
        );
    }

    #[test]
    fn crosshair_attack_indicator_is_absent_without_a_local_player() {
        assert_eq!(
            WorldStore::new().local_player_crosshair_attack_indicator_state(None),
            None
        );
    }

    #[test]
    fn local_attack_hurt_policy_covers_exact_accepting_runtime_families() {
        for entity_type_id in [
            bbb_protocol::entity_types::VANILLA_ENTITY_TYPE_OAK_BOAT_ID,
            bbb_protocol::entity_types::VANILLA_ENTITY_TYPE_MINECART_ID,
            bbb_protocol::entity_types::VANILLA_ENTITY_TYPE_SHULKER_BULLET_ID,
            bbb_protocol::entity_types::VANILLA_ENTITY_TYPE_END_CRYSTAL_ID,
        ] {
            assert!(vanilla_entity_metadata_type_accepts_local_attack_hurt(
                entity_type_id
            ));
        }
        for entity_type_id in [
            bbb_protocol::entity_types::VANILLA_ENTITY_TYPE_ZOMBIE_ID,
            bbb_protocol::entity_types::VANILLA_ENTITY_TYPE_EXPERIENCE_ORB_ID,
            bbb_protocol::entity_types::VANILLA_ENTITY_TYPE_ITEM_FRAME_ID,
            bbb_protocol::entity_types::VANILLA_ENTITY_TYPE_FIREBALL_ID,
        ] {
            assert!(!vanilla_entity_metadata_type_accepts_local_attack_hurt(
                entity_type_id
            ));
        }
    }

    fn local_player_world(id: i32) -> WorldStore {
        let mut store = WorldStore::new();
        store.local_player_id = Some(id);
        store.apply_add_entity(ProtocolAddEntity {
            id,
            uuid: Uuid::from_u128(id as u128),
            entity_type_id: bbb_protocol::entity_types::VANILLA_ENTITY_TYPE_PLAYER_ID,
            position: ProtocolVec3d::default(),
            delta_movement: ProtocolVec3d::default(),
            x_rot: 0.0,
            y_rot: 0.0,
            y_head_rot: 0.0,
            data: 0,
        });
        let (score_data_id, score_default) =
            crate::vanilla_entity_metadata_player_score_accessor_for_entity_type(
                bbb_protocol::entity_types::VANILLA_ENTITY_TYPE_PLAYER_ID,
            )
            .expect("generated Player score accessor");
        assert_eq!(score_default, 0);
        assert!(store.apply_set_entity_data(SetEntityData {
            id,
            values: vec![EntityDataValue {
                data_id: score_data_id,
                serializer_id:
                    bbb_protocol::entity_data_serializers::VANILLA_ENTITY_DATA_SERIALIZER_INT_ID,
                value: EntityDataValueKind::Int(42),
            }],
        }));
        store
    }

    fn add_target(
        store: &mut WorldStore,
        id: i32,
        entity_type_id: i32,
        delta_movement: ProtocolVec3d,
    ) {
        store.apply_add_entity(ProtocolAddEntity {
            id,
            uuid: Uuid::from_u128(id as u128),
            entity_type_id,
            position: ProtocolVec3d {
                x: 0.0,
                y: 1.0,
                z: 3.0,
            },
            delta_movement,
            x_rot: 0.0,
            y_rot: 0.0,
            y_head_rot: 0.0,
            data: 0,
        });
    }

    fn assert_f64_near(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() <= 1.0e-12,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn projectile_redirection_honors_live_entity_type_tag() {
        let mut store = local_player_world(1);
        store.set_local_player_pose(crate::LocalPlayerPoseState {
            position: ProtocolVec3d::default(),
            y_rot: 90.0,
            x_rot: 0.0,
            ..crate::LocalPlayerPoseState::default()
        });
        add_target(
            &mut store,
            2,
            bbb_protocol::entity_types::VANILLA_ENTITY_TYPE_FIREBALL_ID,
            ProtocolVec3d {
                x: 0.0,
                y: 0.0,
                z: 1.0,
            },
        );

        // Removing fireball from `#minecraft:redirectable_projectile` suppresses melee redirect.
        store.apply_update_tags(bbb_protocol::packets::UpdateTags {
            registries: vec![bbb_protocol::packets::RegistryTags {
                registry: "minecraft:entity_type".to_string(),
                tags: vec![bbb_protocol::packets::TagNetworkPayload {
                    tag: "minecraft:redirectable_projectile".to_string(),
                    entries: Vec::new(),
                }],
            }],
        });
        assert!(!store.apply_local_player_attack_prediction(2, false));
        assert_f64_near(store.entities.transform(2).unwrap().delta_movement.z, 1.0);
    }

    #[test]
    fn sprint_hit_on_remote_player_slows_attacker_and_applies_living_knockback() {
        let mut store = local_player_world(7);
        store.local_player.sprinting = true;
        store.set_local_player_pose(crate::LocalPlayerPoseState {
            y_rot: 0.0,
            delta_movement: ProtocolVec3d {
                x: 0.2,
                y: 0.4,
                z: -0.3,
            },
            ..crate::LocalPlayerPoseState::default()
        });
        add_target(
            &mut store,
            8,
            VANILLA_ENTITY_TYPE_PLAYER_ID,
            ProtocolVec3d {
                x: 0.1,
                y: 0.2,
                z: 0.3,
            },
        );
        store
            .entities
            .with_transform_mut(8, |target| target.on_ground = Some(true));
        store.advance_client_level_entity_ticks_with_observation(5);

        assert!(store.apply_local_player_attack_prediction(8, true));

        let target = store.probe_entity_transform(8).unwrap();
        assert_f64_near(target.delta_movement.x, 0.05);
        assert_f64_near(target.delta_movement.y, 0.4);
        assert_f64_near(target.delta_movement.z, 0.65);
        let player = store.local_player_pose().unwrap();
        assert_f64_near(player.delta_movement.x, 0.12);
        assert_f64_near(player.delta_movement.y, 0.4);
        assert_f64_near(player.delta_movement.z, -0.18);
        assert!(!store.local_player_is_sprinting());

        // Full knockback resistance suppresses target impulse but still slows the attacker.
        store.local_player.sprinting = true;
        store.set_local_player_pose(crate::LocalPlayerPoseState {
            y_rot: 0.0,
            delta_movement: ProtocolVec3d {
                x: 0.5,
                y: 0.0,
                z: 0.5,
            },
            ..crate::LocalPlayerPoseState::default()
        });
        add_target(
            &mut store,
            9,
            VANILLA_ENTITY_TYPE_PLAYER_ID,
            ProtocolVec3d {
                x: 0.1,
                y: 0.0,
                z: 0.2,
            },
        );
        assert!(
            store.apply_update_attributes(bbb_protocol::packets::UpdateAttributes {
                entity_id: 9,
                attributes: vec![bbb_protocol::packets::AttributeSnapshot {
                    attribute_id: VANILLA_ATTRIBUTE_KNOCKBACK_RESISTANCE_ID,
                    base: 1.0,
                    modifiers: Vec::new(),
                }],
            })
        );
        store.advance_client_level_entity_ticks_with_observation(5);

        assert!(store.apply_local_player_attack_prediction(9, true));
        let resistant = store.probe_entity_transform(9).unwrap();
        assert_f64_near(resistant.delta_movement.x, 0.1);
        assert_f64_near(resistant.delta_movement.z, 0.2);
        let slowed = store.local_player_pose().unwrap();
        assert_f64_near(slowed.delta_movement.x, 0.3);
        assert_f64_near(slowed.delta_movement.z, 0.3);
        assert!(!store.local_player_is_sprinting());
    }

    #[test]
    fn crosshair_attack_indicator_respects_active_item_min_and_max_attack_range() {
        let mut store = local_player_world(1);
        store.set_local_player_pose(crate::LocalPlayerPoseState {
            position: ProtocolVec3d {
                x: 0.0,
                y: 64.0,
                z: 0.0,
            },
            ..crate::LocalPlayerPoseState::default()
        });
        // Attack speed 1.0 -> delay 20 ticks (> 5.0).
        assert!(
            store.apply_update_attributes(bbb_protocol::packets::UpdateAttributes {
                entity_id: 1,
                attributes: vec![bbb_protocol::packets::AttributeSnapshot {
                    attribute_id: VANILLA_ATTRIBUTE_ATTACK_SPEED_ID,
                    base: 1.0,
                    modifiers: Vec::new(),
                }],
            })
        );
        store.advance_local_player_attack_strength_ticks(25);
        add_target(
            &mut store,
            2,
            bbb_protocol::entity_types::VANILLA_ENTITY_TYPE_ZOMBIE_ID,
            ProtocolVec3d {
                x: 0.0,
                y: 64.0,
                z: 1.0,
            },
        );
        // Put a spear with Vanilla min_reach = 2.0, max_reach = 4.5, hitbox_margin = 0.125 in slot 0.
        let mut item = bbb_protocol::packets::ItemStackSummary::empty();
        item.count = 1;
        item.item_id = Some(1);
        item.component_patch = bbb_protocol::packets::DataComponentPatchSummary {
            added_type_ids: vec![
                bbb_protocol::data_component_types::VANILLA_DATA_COMPONENT_ATTACK_RANGE_TYPE_ID,
            ],
            attack_range: Some(bbb_protocol::packets::AttackRangeSummary {
                min_reach: 2.0,
                max_reach: 4.5,
                min_creative_reach: 2.0,
                max_creative_reach: 4.5,
                hitbox_margin: 0.125,
                mob_factor: 1.0,
            }),
            ..Default::default()
        }
        .into();
        store.apply_set_player_inventory(bbb_protocol::packets::SetPlayerInventory {
            slot: 0,
            item,
        });
        let eye_y = 64.0 + store.local_player_eye_height(store.local_player_pose().unwrap());

        // Inside minimum reach (1.0 < 2.0 - 0.125): must not show full indicator.
        let too_close = store
            .local_player_crosshair_attack_indicator_state_for_hit(Some((2, [0.0, eye_y, 1.0])))
            .expect("attack indicator state");
        assert_eq!(too_close.strength_scale, 1.0);
        assert!(!too_close.full);

        // Within valid spear reach (3.0 in [1.875, 4.625]): shows full indicator.
        let in_range = store
            .local_player_crosshair_attack_indicator_state_for_hit(Some((2, [0.0, eye_y, 3.0])))
            .expect("attack indicator state");
        assert!(in_range.full);

        // Beyond max reach (5.0 > 4.625): must not show full indicator.
        let too_far = store
            .local_player_crosshair_attack_indicator_state_for_hit(Some((2, [0.0, eye_y, 5.0])))
            .expect("attack indicator state");
        assert!(!too_far.full);
    }
}
