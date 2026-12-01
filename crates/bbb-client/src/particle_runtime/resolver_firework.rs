use super::*;

struct FireworkSounds {
    blast: i32,
    blast_far: i32,
    large_blast: i32,
    large_blast_far: i32,
    twinkle: i32,
    twinkle_far: i32,
}

static FIREWORK_SOUNDS: LazyLock<FireworkSounds> = LazyLock::new(|| FireworkSounds {
    blast: sound_event("minecraft:entity.firework_rocket.blast"),
    blast_far: sound_event("minecraft:entity.firework_rocket.blast_far"),
    large_blast: sound_event("minecraft:entity.firework_rocket.large_blast"),
    large_blast_far: sound_event("minecraft:entity.firework_rocket.large_blast_far"),
    twinkle: sound_event("minecraft:entity.firework_rocket.twinkle"),
    twinkle_far: sound_event("minecraft:entity.firework_rocket.twinkle_far"),
});

impl NativeParticleRuntime {
    pub(crate) fn spawn_firework_empty_explosion_particles(
        &mut self,
        out: &mut ParticleEngine,
        position: [f64; 3],
        camera_position: Option<[f64; 3]>,
    ) {
        let count = self.random.next_i32(3) + 2;
        let Some(kind) = self.defined(ParticleKind::POOF) else {
            return;
        };
        let spawn_position = Vec3d {
            x: position[0],
            y: position[1],
            z: position[2],
        };
        for _ in 0..count {
            let velocity = Vec3d {
                x: self.random.next_gaussian() * 0.05,
                y: 0.005,
                z: self.random.next_gaussian() * 0.05,
            };
            if self.should_spawn_level_particle(
                kind.override_limiter(),
                false,
                spawn_position,
                camera_position,
            ) {
                out.spawn(particle_spawn(kind, spawn_position, velocity));
            }
        }
    }

    /// `FireworkParticles.Starter` (`FireworkParticles.java:215-281`): blast
    /// sound, one explosion group's sparks and flash every 2 client ticks,
    /// then the delayed twinkle.
    pub(crate) fn spawn_firework_explosion_particles(
        &mut self,
        out: &mut ParticleEngine,
        state: &FireworkRocketExplosionParticleState,
        camera_position: Option<[f64; 3]>,
    ) {
        let emit_firework = self.defined(ParticleKind::FIREWORK).is_some();
        let emit_flash = self.defined(ParticleKind::FLASH).is_some();

        if !state.explosions.is_empty() {
            let sound = self.firework_blast_sound(state, camera_position);
            out.play_sound(sound);
            out.spawn_firework_explosion(
                [state.position.x, state.position.y, state.position.z],
                [
                    state.delta_movement.x,
                    state.delta_movement.y,
                    state.delta_movement.z,
                ],
                &state.explosions,
                emit_firework,
                emit_flash,
            );
        }

        if state
            .explosions
            .iter()
            .any(|explosion| explosion.has_twinkle)
        {
            let sound = self.firework_twinkle_sound(state);
            out.schedule_sound(sound);
        }
    }

    pub(super) fn spawn_firework_rocket_trail(
        &mut self,
        out: &mut ParticleEngine,
        state: FireworkRocketTrailParticleState,
    ) {
        let Some(kind) = self.defined(ParticleKind::FIREWORK) else {
            return;
        };
        let position = state.position;
        let velocity = Vec3d {
            x: self.random.next_gaussian() * 0.05,
            y: -state.delta_movement.y * 0.5,
            z: self.random.next_gaussian() * 0.05,
        };
        out.spawn(particle_spawn(kind, position, velocity));
    }

    pub(crate) fn spawn_ominous_item_spawner_particles(
        &mut self,
        out: &mut ParticleEngine,
        state: OminousItemSpawnerParticleState,
    ) {
        let Some(kind) = self.defined(ParticleKind::OMINOUS_SPAWNING) else {
            return;
        };
        let position = state.position;
        let particle_count = self.random.next_i32(3) + 1;
        for _ in 0..particle_count {
            let velocity = Vec3d {
                x: 0.4 * (self.random.next_gaussian() - self.random.next_gaussian()),
                y: 0.4 * (self.random.next_gaussian() - self.random.next_gaussian()),
                z: 0.4 * (self.random.next_gaussian() - self.random.next_gaussian()),
            };
            out.spawn(particle_spawn(kind, position, velocity));
        }
    }

    fn firework_blast_sound(
        &mut self,
        state: &FireworkRocketExplosionParticleState,
        camera_position: Option<[f64; 3]>,
    ) -> ParticleSound {
        let far_effect = camera_position.is_some_and(|camera| {
            let dx = state.position.x - camera[0];
            let dy = state.position.y - camera[1];
            let dz = state.position.z - camera[2];
            dx * dx + dy * dy + dz * dz >= 256.0
        });
        let large_explosion = state.explosions.len() >= 3
            || state
                .explosions
                .iter()
                .any(|explosion| explosion.shape == FireworkExplosionShapeSummary::LargeBall);
        let sounds = &*FIREWORK_SOUNDS;
        let sound = match (large_explosion, far_effect) {
            (true, true) => sounds.large_blast_far,
            (true, false) => sounds.large_blast,
            (false, true) => sounds.blast_far,
            (false, false) => sounds.blast,
        };
        ParticleSound {
            sound,
            source: SoundSource::Ambient,
            position: [state.position.x, state.position.y, state.position.z],
            volume: 20.0,
            pitch: 0.95 + self.random.next_float() * 0.1,
            seed: self.particle_level_random.next_i64(),
            distance_delay: true,
        }
    }

    fn firework_twinkle_sound(
        &mut self,
        state: &FireworkRocketExplosionParticleState,
    ) -> ScheduledParticleSound {
        let sounds = &*FIREWORK_SOUNDS;
        ScheduledParticleSound {
            sound: ParticleSound {
                sound: sounds.twinkle,
                source: SoundSource::Ambient,
                position: [state.position.x, state.position.y, state.position.z],
                volume: 20.0,
                pitch: 0.9 + self.random.next_float() * 0.15,
                seed: self.particle_level_random.next_i64(),
                distance_delay: true,
            },
            delay_ticks: firework_twinkle_delay_ticks(state.explosions.len()),
            far_sound: Some((sounds.twinkle_far, 256.0)),
        }
    }
}

fn firework_twinkle_delay_ticks(explosion_count: usize) -> u32 {
    if explosion_count == 0 {
        0
    } else {
        (explosion_count as u32).saturating_mul(2) - 1 + 15
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bbb_client_world::{
        particles::{ParticleLevel, ParticleTickContext},
        ParticleBlockFluidSurfaceSample,
    };
    use bbb_protocol::packets::FireworkExplosionSummary;

    struct OpenAirLevel;

    impl ParticleLevel for OpenAirLevel {
        fn entity_position(&self, _id: i32) -> Option<[f64; 3]> {
            None
        }

        fn clip_movement(
            &self,
            _position: [f64; 3],
            movement: [f64; 3],
            _half_width: f64,
            _height: f64,
        ) -> [f64; 3] {
            movement
        }

        fn block_fluid_surface(&self, _position: [f64; 3]) -> ParticleBlockFluidSurfaceSample {
            ParticleBlockFluidSurfaceSample::default()
        }
    }

    fn test_explosion(color: i32, has_twinkle: bool) -> FireworkExplosionSummary {
        FireworkExplosionSummary {
            shape: FireworkExplosionShapeSummary::SmallBall,
            colors: vec![color],
            fade_colors: Vec::new(),
            has_trail: false,
            has_twinkle,
        }
    }

    #[test]
    fn multi_star_firework_staggers_stars_every_two_ticks_and_clears_on_reload() {
        let mut runtime = NativeParticleRuntime::for_tests();
        let mut engine = ParticleEngine::default();
        let state = FireworkRocketExplosionParticleState {
            entity_id: 1,
            position: Vec3d {
                x: 0.0,
                y: 80.0,
                z: 0.0,
            },
            delta_movement: Vec3d::default(),
            has_explosions: true,
            explosions: vec![
                test_explosion(0xff0000, false),
                test_explosion(0x00ff00, true),
                test_explosion(0x0000ff, false),
            ],
        };
        runtime.spawn_firework_explosion_particles(&mut engine, &state, Some([0.0, 80.0, 0.0]));

        let level = OpenAirLevel;
        let ctx = ParticleTickContext::default();
        let flash_count = |engine: &ParticleEngine| {
            engine
                .instances()
                .filter(|instance| instance.kind == ParticleKind::FLASH)
                .count()
        };

        // Tick 1 activates only star 0 (its sparks + 1 flash).
        engine.advance(1, &level, ctx);
        let star_0_total = engine.len();
        assert_eq!(flash_count(&engine), 1);
        assert!(star_0_total > 1);

        // Tick 2 does not release star 1 yet.
        engine.advance(1, &level, ctx);
        assert_eq!(flash_count(&engine), 1);

        // Tick 3 releases star 1 (2 ticks after star 0).
        engine.advance(1, &level, ctx);
        assert_eq!(flash_count(&engine), 2);
        assert!(engine.len() > star_0_total);

        // Resource reload before star 2 drops live particles, star 2, and delayed twinkle.
        let _ = engine.drain_sounds().count();
        engine.set_sprites(ParticleSpriteTable::default());
        engine.advance(30, &level, ctx);
        assert!(engine.is_empty());
        assert_eq!(engine.drain_sounds().count(), 0);
    }
}
