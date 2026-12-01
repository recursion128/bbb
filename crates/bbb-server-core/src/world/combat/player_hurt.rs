//! Live player damage execution (`ServerPlayer.hurtServer`, `Player.hurtServer`,
//! `LivingEntity.hurtServer`, and `Player.actuallyHurt`).

use bbb_protocol::difficulties::Difficulty;
use bbb_server_datapack::damage::{
    player_is_invulnerable_to, DamageGameRules, DamageScaling, HurtSource, HurtTarget,
    PlayerDamageState, HURT_DURATION, INVULNERABLE_TICKS, INVULNERABLE_TICKS_HALF,
};

/// `SoundEvents.PLAYER_DEATH`, the one sound `Player.getDeathSound`
/// (`Player.java:575-577`) answers with whatever killed the player.
pub(super) const PLAYER_DEATH_SOUND: &str = "minecraft:entity.player.death";

/// What one hurt did.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct HurtOutcome {
    /// `hurtServer`'s own return value, which is what `/damage` reports on.
    pub(super) succeeded: bool,
    /// The state the target now holds.
    pub(super) state: PlayerDamageState,
    /// Whether `ServerLevel.broadcastDamageEvent` ran
    /// (`LivingEntity.java:1219`, `ServerLevel.java:1186-1188`). A blocked hit
    /// answers false; it still runs when blocking broke the item in use
    /// (`:1215-1217`), which only the caller holding that item can tell.
    pub(super) broadcast_damage_event: bool,
    /// The sound `makeSound` played: the death sound when the hit killed
    /// (`LivingEntity.java:1248`) and the hurt sound otherwise (`:1255`).
    pub(super) sound: Option<&'static str>,
    /// Whether the hit reached `isDeadOrDying` (`LivingEntity.java:1245`).
    /// `checkTotemDeathProtection` (`:1246`) reads the held stacks, so the
    /// caller runs it and skips `sound` and `die` when it cancels the death.
    pub(super) died: bool,
    /// The `dmg` that reached `setHealth`, before its clamp at zero.
    pub(super) applied_damage: f32,
    /// `applyItemBlocking`'s answer (`LivingEntity.java:1178-1180`) when it got
    /// past its own refusals and resolved a blocked amount, which is when
    /// `hurtBlockingItem` runs (`:1310`) even for a zero answer.
    pub(super) item_blocking: Option<f32>,
    /// `tookFullDamage` (`:1195`) of a hit that got past the cooldown refusal
    /// (`:1196-1199`); `None` for one `hurtServer` returned on before it.
    pub(super) took_full_damage: Option<bool>,
    /// The damage left after blocking (`:1180`) as `markHurt` reads it
    /// (`:1222`).
    pub(super) damage_after_blocking: f32,
    /// Damage after difficulty scaling and the negative clamp, before blocking
    /// (`LivingEntity.java:1177`).
    pub(super) original_damage: f32,
    /// `absorbedDamage` (`Player.java:755`): the part of the same hit the
    /// absorption hearts took instead.
    pub(super) absorbed_damage: f32,
    /// The amount `causeFoodExhaustion` was called with (`Player.java:761`).
    pub(super) food_exhaustion: f32,
}

/// The parts of a player's `hurtServer` that read or mutate session equipment,
/// status effects, and world state.
pub(super) trait PlayerHurtHooks {
    fn hurt_admitted(&mut self) {}
    /// Whether the target has Fire Resistance (`LivingEntity.java:1164-1166`).
    fn fire_resistant(&mut self) -> bool {
        false
    }
    /// `EnchantmentHelper.isImmuneToDamage` (`EnchantmentHelper.java:135-164`),
    /// the arm `LivingEntity.isInvulnerableTo` (`LivingEntity.java:3934`) adds.
    fn immune_to_damage(&mut self) -> bool;
    /// `applyItemBlocking` past its `damage <= 0` guard
    /// (`LivingEntity.java:1283-1320`): the blocked amount, or `None` where it
    /// returns zero without resolving one.
    fn item_blocking(&mut self, damage: f32) -> Option<f32>;
    /// `:1186-1188`: `hurtHelmet` for a `DAMAGES_HELMET` source on an occupied
    /// head, answering whether it ran.
    fn hurt_helmet(&mut self, damage: f32) -> bool;
    /// `getDamageAfterArmorAbsorb` then `getDamageAfterMagicAbsorb`
    /// (`LivingEntity.java:1869-1919`), as `Player.actuallyHurt` runs them
    /// (`Player.java:750-751`).
    fn absorb(&mut self, damage: f32) -> f32;
}

/// `DamageSource.scalesWithDifficulty` (`DamageSource.java:92-98`).
fn scales_with_difficulty(source: &HurtSource<'_>, causing_living_non_player: bool) -> bool {
    match source.damage_type.scaling {
        DamageScaling::Never => false,
        DamageScaling::WhenCausedByLivingNonPlayer => causing_living_non_player,
        DamageScaling::Always => true,
    }
}

/// `Entity.hurtServer` for a player: `ServerPlayer.hurtServer`
/// (`ServerPlayer.java:971-984`), `Player.hurtServer` (`Player.java:679-709`),
/// and `LivingEntity.hurtServer` (`LivingEntity.java:1155-1281`).
pub(super) fn hurt_player_with_hooks(
    target: HurtTarget,
    source: HurtSource<'_>,
    causing_living_non_player: bool,
    damage: f32,
    difficulty: Difficulty,
    rules: DamageGameRules,
    hooks: &mut dyn PlayerHurtHooks,
) -> HurtOutcome {
    let mut outcome = HurtOutcome {
        succeeded: false,
        state: target.state,
        broadcast_damage_event: false,
        sound: None,
        died: false,
        item_blocking: None,
        took_full_damage: None,
        damage_after_blocking: 0.0,
        original_damage: 0.0,
        applied_damage: 0.0,
        absorbed_damage: 0.0,
        food_exhaustion: 0.0,
    };

    // `ServerPlayer.hurtServer` (ServerPlayer.java:971-984).
    if player_is_invulnerable_to(&target, &source, rules) || hooks.immune_to_damage() {
        return outcome;
    }
    // `:976-981`: the two `canHarmPlayer` refusals (`ServerPlayer.java:987-989`).
    if (source.causing_player.is_some() || source.arrow_owner_player)
        && (!rules.pvp || source.team_refuses_harm)
    {
        return outcome;
    }

    // `Player.hurtServer` (Player.java:679-709).
    if target.abilities_invulnerable && !source.damage_type.bypasses_invulnerability {
        return outcome;
    }
    if outcome.state.is_dead_or_dying() {
        return outcome;
    }
    hooks.hurt_admitted();
    let mut damage = damage;
    if scales_with_difficulty(&source, causing_living_non_player) {
        // `:694-706`.
        if difficulty == Difficulty::Peaceful {
            damage = 0.0;
        }
        if difficulty == Difficulty::Easy {
            damage = (damage / 2.0 + 1.0).min(damage);
        }
        if difficulty == Difficulty::Hard {
            damage = damage * 3.0 / 2.0;
        }
    }
    if damage == 0.0 {
        // `:708`.
        return outcome;
    }

    // `LivingEntity.hurtServer` (LivingEntity.java:1155-1281).
    if source.damage_type.is_fire && hooks.fire_resistant() {
        return outcome;
    }
    if damage < 0.0 {
        // `:1173-1175`.
        damage = 0.0;
    }
    outcome.original_damage = damage;
    // `:1178-1181`.
    let damage_blocked = if damage > 0.0 {
        outcome.item_blocking = hooks.item_blocking(damage);
        outcome.item_blocking.unwrap_or(0.0)
    } else {
        0.0
    };
    damage -= damage_blocked;
    let blocked = damage_blocked > 0.0;
    if hooks.hurt_helmet(damage) {
        // `:1188`.
        damage *= 0.75;
    }
    if damage.is_nan() || damage.is_infinite() {
        // `:1191-1193`.
        damage = f32::MAX;
    }
    outcome.damage_after_blocking = damage;

    let mut took_full_damage = true;
    if outcome.state.invulnerable_time > INVULNERABLE_TICKS_HALF
        && !source.damage_type.bypasses_cooldown
    {
        // `:1196-1203`.
        if damage <= outcome.state.last_hurt {
            return outcome;
        }
        let above_the_last = damage - outcome.state.last_hurt;
        actually_hurt(&mut outcome, &target, &source, rules, hooks, above_the_last);
        outcome.state.last_hurt = damage;
        took_full_damage = false;
    } else {
        // `:1205-1209`.
        outcome.state.last_hurt = damage;
        outcome.state.invulnerable_time = INVULNERABLE_TICKS;
        actually_hurt(&mut outcome, &target, &source, rules, hooks, damage);
        outcome.state.hurt_time = HURT_DURATION;
    }
    outcome.took_full_damage = Some(took_full_damage);

    if took_full_damage {
        // `:1215-1220`.
        outcome.broadcast_damage_event = !blocked;
    }

    if outcome.state.is_dead_or_dying() {
        // `:1245-1253`.
        if took_full_damage {
            outcome.sound = Some(PLAYER_DEATH_SOUND);
        }
        outcome.died = true;
    } else if took_full_damage {
        // `:1254-1257`.
        outcome.sound = Some(source.damage_type.effects.sound_resource_id());
    }

    outcome.succeeded = !blocked || damage > 0.0;
    outcome
}

/// `Player.actuallyHurt` (`Player.java:748-770`), which overrides
/// `LivingEntity.actuallyHurt` (`LivingEntity.java:1921-1939`) without a
/// `super` call.
fn actually_hurt(
    outcome: &mut HurtOutcome,
    target: &HurtTarget,
    source: &HurtSource<'_>,
    rules: DamageGameRules,
    hooks: &mut dyn PlayerHurtHooks,
    damage: f32,
) {
    // `Player.java:749`.
    if player_is_invulnerable_to(target, source, rules) {
        return;
    }
    // `:750-751`.
    let mut damage = hooks.absorb(damage);
    // `:752-754`.
    let original_damage = damage;
    let state = &mut outcome.state;
    damage = (damage - state.absorption_amount).max(0.0);
    state.set_absorption_amount(
        state.absorption_amount - (original_damage - damage),
        target.max_absorption,
    );
    // `:755`.
    let absorbed_damage = original_damage - damage;
    let mut food_exhaustion = 0.0;
    if damage != 0.0 {
        // `:761`.
        food_exhaustion = source.damage_type.exhaustion;
        // `:762-768`.
        state.set_health(state.health - damage, target.max_health);
    }
    outcome.applied_damage = damage;
    outcome.absorbed_damage = absorbed_damage;
    outcome.food_exhaustion = food_exhaustion;
}

#[cfg(test)]
mod tests;
