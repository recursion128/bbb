use crate::control::AudioCounters;
use bbb_client_world::{
    AmbientLoopSoundState, BlockPos, EnvironmentBiomeSampling, LevelEventSoundRandomState,
    LocalPlayerAmbientAudioTickState, LocalPlayerBubbleColumnAudioTransition, LocalPlayerPoseState,
    LocalPlayerUnderwaterAudioTransition, LocalSoundEventState, SoundEventState, SoundHolderState,
    TerrainLight, WorldLevelInfo, WorldStore,
};
use bbb_protocol::environment_audio::{
    AmbientMood as ClientAmbientMood, AmbientSounds as ClientAmbientSounds,
    SoundEventHolderValue as ClientSoundEventHolder,
};
use bbb_protocol::packets::{SoundSource, Vec3d as ProtocolVec3d};

use crate::audio_runtime::AudioEventSink;

const LOOP_SOUND_CROSS_FADE_TICKS: i32 = 40;
const SKY_MOOD_RECOVERY_RATE: f32 = 0.001;
const SOUND_EVENT_REGISTRY: &str = "minecraft:sound_event";
const UNDERWATER_ENTER_SOUND: &str = "minecraft:ambient.underwater.enter";
const UNDERWATER_EXIT_SOUND: &str = "minecraft:ambient.underwater.exit";
const UNDERWATER_LOOP_SOUND: &str = "minecraft:ambient.underwater.loop";
const UNDERWATER_ADDITION_SOUND: &str = "minecraft:ambient.underwater.loop.additions";
const UNDERWATER_RARE_ADDITION_SOUND: &str = "minecraft:ambient.underwater.loop.additions.rare";
const UNDERWATER_ULTRA_RARE_ADDITION_SOUND: &str =
    "minecraft:ambient.underwater.loop.additions.ultra_rare";
const BUBBLE_COLUMN_UPWARDS_INSIDE_SOUND: &str = "minecraft:block.bubble_column.upwards_inside";
const BUBBLE_COLUMN_WHIRLPOOL_INSIDE_SOUND: &str = "minecraft:block.bubble_column.whirlpool_inside";
const END_FLASH_SOUND: &str = "minecraft:weather.end_flash";

/// Vanilla `EndFlashState.SOUND_DELAY_IN_TICKS` (`EndFlashState.java:7`).
pub(crate) const VANILLA_END_FLASH_SOUND_DELAY_TICKS: u32 = 30;
const VANILLA_END_FLASH_INTERVAL_TICKS: i64 = 600;
const VANILLA_END_FLASH_MAX_OFFSET_TICKS: i32 = 200;
const VANILLA_END_FLASH_MIN_DURATION_TICKS: i32 = 100;
const VANILLA_END_FLASH_MAX_DURATION_TICKS: i32 = 380;

/// Single production owner for Vanilla `EndFlashState` (`EndFlashState.java:6-60`),
/// shared by End lightmap brightening, End sky flash rendering, and delayed
/// directional thunder playback.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub(crate) struct EndFlashState {
    flash_seed: i64,
    offset: i32,
    duration: i32,
    intensity: f32,
    old_intensity: f32,
    x_angle: f32,
    y_angle: f32,
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub(crate) struct EndFlashSkySample {
    pub(crate) intensity: f32,
    pub(crate) x_angle_degrees: f32,
    pub(crate) y_angle_degrees: f32,
}

impl EndFlashState {
    pub(crate) fn tick(&mut self, clock_time: i64) {
        self.calculate_flash_parameters(clock_time);
        self.old_intensity = self.intensity;
        self.intensity = self.calculate_intensity(clock_time);
    }

    fn calculate_flash_parameters(&mut self, clock_time: i64) {
        let new_seed = clock_time / VANILLA_END_FLASH_INTERVAL_TICKS;
        if new_seed == self.flash_seed {
            return;
        }

        let mut random = LevelEventSoundRandomState::with_seed(new_seed);
        random.next_float();
        self.offset = random_between_inclusive(&mut random, 0, VANILLA_END_FLASH_MAX_OFFSET_TICKS);
        let max_duration = VANILLA_END_FLASH_MAX_DURATION_TICKS.min(600 - self.offset);
        self.duration = random_between_inclusive(
            &mut random,
            VANILLA_END_FLASH_MIN_DURATION_TICKS,
            max_duration,
        );
        self.x_angle = random_between(&mut random, -60.0, 10.0);
        self.y_angle = random_between(&mut random, -180.0, 180.0);
        self.flash_seed = new_seed;
    }

    fn calculate_intensity(&self, clock_time: i64) -> f32 {
        if self.duration <= 0 {
            return 0.0;
        }

        let clock_time_within_interval = clock_time % VANILLA_END_FLASH_INTERVAL_TICKS;
        let offset = i64::from(self.offset);
        let duration = i64::from(self.duration);
        if clock_time_within_interval >= offset && clock_time_within_interval <= offset + duration {
            ((clock_time_within_interval - offset) as f32 * std::f32::consts::PI
                / self.duration as f32)
                .sin()
        } else {
            0.0
        }
    }

    pub(crate) fn x_angle(&self) -> f32 {
        self.x_angle
    }

    pub(crate) fn y_angle(&self) -> f32 {
        self.y_angle
    }

    pub(crate) fn intensity(&self, partial_tick: f32) -> f32 {
        let partial_tick = if partial_tick.is_finite() {
            partial_tick.clamp(0.0, 1.0)
        } else {
            1.0
        };
        self.old_intensity + (self.intensity - self.old_intensity) * partial_tick
    }

    pub(crate) fn flash_started_this_tick(&self) -> bool {
        self.intensity > 0.0 && self.old_intensity <= 0.0
    }
}

/// Samples the deterministic Vanilla `EndFlashState` at `(clock_time, partial_tick)`
/// for sky rendering (`SkyRenderer.java:265-271`).
pub(crate) fn sample_end_flash_sky(clock_time: i64, partial_tick: f32) -> EndFlashSkySample {
    let mut state = EndFlashState::default();
    if clock_time > 0 {
        state.tick(clock_time - 1);
    }
    state.tick(clock_time);
    EndFlashSkySample {
        intensity: state.intensity(partial_tick),
        x_angle_degrees: state.x_angle(),
        y_angle_degrees: state.y_angle(),
    }
}

/// Computes Vanilla `DirectionalSoundInstance.setPosition` offset:
/// `Vec3.directionFromRotation(xAngle, yAngle).scale(10.0)`
/// (`DirectionalSoundInstance.java:24-29`, `Vec3.java:263-269`).
pub(crate) fn end_flash_direction_offset(x_angle_degrees: f32, y_angle_degrees: f32) -> [f64; 3] {
    let y_rad = -y_angle_degrees * (std::f32::consts::PI / 180.0) - std::f32::consts::PI;
    let x_rad = -x_angle_degrees * (std::f32::consts::PI / 180.0);
    let y_cos = y_rad.cos();
    let y_sin = y_rad.sin();
    let x_cos = -x_rad.cos();
    let x_sin = x_rad.sin();
    [
        f64::from(y_sin * x_cos) * 10.0,
        f64::from(x_sin) * 10.0,
        f64::from(y_cos * x_cos) * 10.0,
    ]
}

pub(crate) fn level_has_end_flashes(level: &WorldLevelInfo) -> bool {
    if let Some(dimension_type) = level.dimension_type_name.as_deref() {
        return dimension_type == "minecraft:the_end";
    }
    level.dimension_type_id == 2 || level.dimension == "minecraft:the_end"
}

fn random_between_inclusive(
    random: &mut LevelEventSoundRandomState,
    min: i32,
    max_inclusive: i32,
) -> i32 {
    random.next_int_bound(max_inclusive - min + 1) + min
}

fn random_between(random: &mut LevelEventSoundRandomState, min: f32, max_exclusive: f32) -> f32 {
    random.next_float() * (max_exclusive - min) + min
}

/// Non-serializable owner of Vanilla LocalPlayer ambient-sound handler state
/// and ClientLevel End-flash directional thunder state.
#[derive(Debug, Default)]
pub(crate) struct EnvironmentAudioRuntime {
    local_player_identity: Option<(u64, u64, usize)>,
    previous_loop_sound: Option<ClientSoundEventHolder>,
    loop_sounds: Vec<LoopSound>,
    underwater_loops: Vec<UnderwaterLoopSound>,
    underwater_addition_active: bool,
    last_synced_loops: Option<Vec<AmbientLoopSoundState>>,
    moodiness: f32,
    random: LevelEventSoundRandomState,
    end_flash_level_identity: Option<(u64, u64)>,
    end_flash_state: Option<EndFlashState>,
    last_end_flash_day_time: Option<i64>,
    end_flash_random: LevelEventSoundRandomState,
}

#[derive(Debug)]
struct LoopSound {
    sound: ClientSoundEventHolder,
    seed: i64,
    fade_direction: i32,
    fade: i32,
    stopped: bool,
}

#[derive(Debug)]
struct UnderwaterLoopSound {
    seed: i64,
    fade: i32,
}

impl EnvironmentAudioRuntime {
    pub(crate) fn project_diagnostics(&self, counters: &mut AudioCounters) {
        counters.sound_mood_percent = (self.moodiness * 100.0).round().clamp(0.0, 100.0) as u8;
    }

    pub(crate) fn advance_for_ticks(
        &mut self,
        world: &mut WorldStore,
        connection_generation: u64,
        local_player_ticks: u32,
        audio: &mut dyn AudioEventSink,
    ) {
        // Every respawn constructs fresh LocalPlayer ambient handlers, even
        // when Vanilla retains the same ClientLevel. `level_load.starts` is
        // the canonical respawn/login edge; pairing it with connection and
        // level identities keeps clear/reconnect values unambiguous.
        let local_player_identity = (
            connection_generation,
            world.client_level_generation(),
            world.level_load().starts,
        );
        if self.local_player_identity != Some(local_player_identity) {
            self.local_player_identity = Some(local_player_identity);
            self.previous_loop_sound = None;
            self.loop_sounds.clear();
            self.underwater_loops.clear();
            if self.underwater_addition_active {
                audio.stop_underwater_ambient_additions();
                self.underwater_addition_active = false;
            }
            self.last_synced_loops = None;
            self.moodiness = 0.0;
            self.random = LevelEventSoundRandomState::default();
            audio.sync_ambient_loops(&[]);
            self.last_synced_loops = Some(Vec::new());
        }

        self.advance_end_flash_audio(world, connection_generation, local_player_ticks, audio);

        let mut ambient_ticks = world.take_pending_local_player_ambient_audio_ticks();
        for _ in ambient_ticks.len() as u32..local_player_ticks {
            world.advance_local_player_ambient_audio_tick();
        }
        ambient_ticks.extend(world.take_pending_local_player_ambient_audio_ticks());

        for ambient_tick in ambient_ticks {
            let Some(player) = world.local_player_pose() else {
                continue;
            };
            self.tick(world, player, ambient_tick, audio);
        }
    }

    /// Vanilla `ClientLevel.tick` (`ClientLevel.java:287-304`): advances the
    /// End-flash clock state and schedules `minecraft:weather.end_flash` 30
    /// ticks after flash onset in the flash's sky direction.
    fn advance_end_flash_audio(
        &mut self,
        world: &WorldStore,
        connection_generation: u64,
        ticks: u32,
        audio: &mut dyn AudioEventSink,
    ) {
        let level_identity = (connection_generation, world.client_level_generation());
        if self.end_flash_level_identity != Some(level_identity) {
            self.end_flash_level_identity = Some(level_identity);
            self.end_flash_state = None;
            self.last_end_flash_day_time = None;
            self.end_flash_random = LevelEventSoundRandomState::default();
        }

        if !world.level_info().is_some_and(level_has_end_flashes) {
            self.end_flash_state = None;
            self.last_end_flash_day_time = None;
            return;
        }
        if ticks == 0 {
            return;
        }

        let day_time = world.world_time().map(|time| time.day_time).unwrap_or(0);
        let end_flash = self
            .end_flash_state
            .get_or_insert_with(EndFlashState::default);
        let stepped_sequential = self
            .last_end_flash_day_time
            .is_some_and(|prev| day_time > prev && day_time - prev <= i64::from(ticks));
        let mut tick_clock = |clock_time: i64| {
            end_flash.tick(clock_time);
            if end_flash.flash_started_this_tick() {
                let state = LocalSoundEventState {
                    sound: builtin_sound_holder(END_FLASH_SOUND),
                    source: SoundSource::Weather.as_str().to_string(),
                    volume: 1.0,
                    pitch: 1.0,
                    seed: self.end_flash_random.next_long(),
                };
                audio.play_directional_sound(
                    &state,
                    end_flash_direction_offset(end_flash.x_angle(), end_flash.y_angle()),
                    VANILLA_END_FLASH_SOUND_DELAY_TICKS,
                );
            }
        };
        if stepped_sequential {
            let prev = self.last_end_flash_day_time.unwrap_or(day_time);
            for clock_time in (prev + 1)..=day_time {
                tick_clock(clock_time);
            }
        } else {
            for _ in 0..ticks {
                tick_clock(day_time);
            }
        }
        self.last_end_flash_day_time = Some(day_time);
    }

    fn tick(
        &mut self,
        world: &mut WorldStore,
        player: LocalPlayerPoseState,
        ambient_tick: LocalPlayerAmbientAudioTickState,
        audio: &mut dyn AudioEventSink,
    ) {
        self.loop_sounds.retain(|sound| !sound.stopped);
        self.apply_underwater_tick(world, ambient_tick, audio);
        self.apply_bubble_column_tick(world, ambient_tick, audio);
        let ambient = world
            .sampled_client_environment_attributes_at(
                [player.position.x, player.position.y, player.position.z],
                EnvironmentBiomeSampling::Direct,
            )
            .ok()
            .and_then(|attributes| attributes.ambient_sounds)
            .unwrap_or_default();

        self.select_loop_sound(ambient.loop_sound.as_ref(), world);
        self.play_additions(&ambient, world, audio);
        if let Some(mood) = ambient.mood.as_ref() {
            let mood_sound = sound_holder_state(world, &mood.sound);
            self.advance_mood(
                mood,
                mood_sound,
                player,
                world.local_player_eye_height(player),
                |pos| world.sample_block_light(pos),
                audio,
            );
        }
        self.advance_loop_sounds(ambient_tick.underwater, audio);
    }

    fn apply_underwater_tick(
        &mut self,
        world: &mut WorldStore,
        tick: LocalPlayerAmbientAudioTickState,
        audio: &mut dyn AudioEventSink,
    ) {
        match tick.underwater_transition {
            Some(LocalPlayerUnderwaterAudioTransition::Enter { loop_seed }) => {
                let sound_seed = self.random.next_long();
                let sound = world.record_positioned_sound(positioned_ambient_sound(
                    UNDERWATER_ENTER_SOUND,
                    tick.position,
                    sound_seed,
                ));
                audio.play_positioned_sound(&sound);
                if let Some(existing) = self.underwater_loops.last_mut() {
                    existing.fade = existing.fade.max(0);
                } else {
                    self.underwater_loops
                        .push(UnderwaterLoopSound::new(loop_seed));
                }
            }
            Some(LocalPlayerUnderwaterAudioTransition::Exit) => {
                let sound_seed = self.random.next_long();
                let sound = world.record_positioned_sound(positioned_ambient_sound(
                    UNDERWATER_EXIT_SOUND,
                    tick.position,
                    sound_seed,
                ));
                audio.play_positioned_sound(&sound);
            }
            None => {}
        }

        if tick.underwater {
            let sample = self.random.next_float();
            let sound = if sample < 1.0e-4 {
                Some(UNDERWATER_ULTRA_RARE_ADDITION_SOUND)
            } else if sample < 0.001 {
                Some(UNDERWATER_RARE_ADDITION_SOUND)
            } else if sample < 0.01 {
                Some(UNDERWATER_ADDITION_SOUND)
            } else {
                None
            };
            if let Some(sound) = sound {
                let seed = world.next_sound_seed();
                let state = world.record_local_sound(local_ambient_sound(sound, seed));
                audio.play_underwater_ambient_addition(&state);
                self.underwater_addition_active = true;
            }
        } else if self.underwater_addition_active {
            // Vanilla `UnderwaterAmbientSoundInstances.SubSound.tick`
            // (`UnderwaterAmbientSoundInstances.java:22-26`) stops active
            // underwater addition clips as soon as the player surfaces.
            audio.stop_underwater_ambient_additions();
            self.underwater_addition_active = false;
        }
    }

    fn apply_bubble_column_tick(
        &mut self,
        world: &mut WorldStore,
        tick: LocalPlayerAmbientAudioTickState,
        audio: &mut dyn AudioEventSink,
    ) {
        let sound_id = match tick.bubble_column_transition {
            Some(LocalPlayerBubbleColumnAudioTransition::Upwards) => {
                BUBBLE_COLUMN_UPWARDS_INSIDE_SOUND
            }
            Some(LocalPlayerBubbleColumnAudioTransition::Whirlpool) => {
                BUBBLE_COLUMN_WHIRLPOOL_INSIDE_SOUND
            }
            None => return,
        };
        let seed = self.random.next_long();
        let sound = world.record_positioned_sound(positioned_sound(
            sound_id,
            SoundSource::Players,
            tick.bubble_column_position,
            1.0,
            1.0,
            seed,
        ));
        audio.play_positioned_sound(&sound);
    }

    fn select_loop_sound(
        &mut self,
        selected: Option<&ClientSoundEventHolder>,
        world: &mut WorldStore,
    ) {
        if selected == self.previous_loop_sound.as_ref() {
            return;
        }

        self.previous_loop_sound = selected.cloned();
        for sound in &mut self.loop_sounds {
            sound.fade_out();
        }
        let Some(selected) = selected else {
            return;
        };
        if let Some(sound) = self
            .loop_sounds
            .iter_mut()
            .find(|sound| sound.sound == *selected)
        {
            sound.fade_in();
        } else {
            let mut sound = LoopSound::new(selected.clone(), world.next_sound_seed());
            sound.fade_in();
            self.loop_sounds.push(sound);
        }
    }

    fn play_additions(
        &mut self,
        ambient: &ClientAmbientSounds,
        world: &mut WorldStore,
        audio: &mut dyn AudioEventSink,
    ) {
        for addition in &ambient.additions {
            if self.random.next_double() < f64::from_bits(addition.tick_chance_bits) {
                audio.play_local_sound(&LocalSoundEventState {
                    sound: sound_holder_state(world, &addition.sound),
                    source: SoundSource::Ambient.as_str().to_string(),
                    volume: 1.0,
                    pitch: 1.0,
                    seed: world.next_sound_seed(),
                });
            }
        }
    }

    fn advance_mood(
        &mut self,
        mood: &ClientAmbientMood,
        mood_sound: SoundHolderState,
        player: LocalPlayerPoseState,
        eye_height: f64,
        sample_light: impl FnOnce(BlockPos) -> Option<TerrainLight>,
        audio: &mut dyn AudioEventSink,
    ) {
        let Some(search_span) = mood
            .block_search_extent
            .checked_mul(2)
            .and_then(|span| span.checked_add(1))
            .filter(|span| *span > 0)
        else {
            return;
        };
        if mood.tick_delay <= 0 {
            return;
        }

        let sample_pos = BlockPos {
            x: containing_block_coordinate(
                player.position.x + f64::from(self.random.next_int_bound(search_span))
                    - f64::from(mood.block_search_extent),
            ),
            y: containing_block_coordinate(
                player.position.y + eye_height + f64::from(self.random.next_int_bound(search_span))
                    - f64::from(mood.block_search_extent),
            ),
            z: containing_block_coordinate(
                player.position.z + f64::from(self.random.next_int_bound(search_span))
                    - f64::from(mood.block_search_extent),
            ),
        };
        let Some(light) = sample_light(sample_pos) else {
            return;
        };

        if light.sky > 0 {
            self.moodiness -= f32::from(light.sky) / 15.0 * SKY_MOOD_RECOVERY_RATE;
        } else {
            self.moodiness -= (f32::from(light.block) - 1.0) / mood.tick_delay as f32;
        }

        if self.moodiness >= 1.0 {
            let sample_center = [
                f64::from(sample_pos.x) + 0.5,
                f64::from(sample_pos.y) + 0.5,
                f64::from(sample_pos.z) + 0.5,
            ];
            let player_eye = [
                player.position.x,
                player.position.y + eye_height,
                player.position.z,
            ];
            let direction = [
                sample_center[0] - player_eye[0],
                sample_center[1] - player_eye[1],
                sample_center[2] - player_eye[2],
            ];
            let distance = direction
                .iter()
                .map(|component| component * component)
                .sum::<f64>()
                .sqrt();
            let offset = f64::from_bits(mood.offset_bits);
            let sound_source_distance = distance + offset;
            if distance > 0.0 && distance.is_finite() && sound_source_distance.is_finite() {
                let scale = sound_source_distance / distance;
                audio.play_positioned_sound(&SoundEventState {
                    sound: mood_sound,
                    source: SoundSource::Ambient.as_str().to_string(),
                    position: ProtocolVec3d {
                        x: player_eye[0] + direction[0] * scale,
                        y: player_eye[1] + direction[1] * scale,
                        z: player_eye[2] + direction[2] * scale,
                    },
                    volume: 1.0,
                    pitch: 1.0,
                    seed: self.random.next_long(),
                    distance_delay: false,
                });
            }
            self.moodiness = 0.0;
        } else {
            self.moodiness = self.moodiness.max(0.0);
        }
    }

    fn advance_loop_sounds(&mut self, underwater: bool, audio: &mut dyn AudioEventSink) {
        self.underwater_loops
            .retain_mut(|sound| sound.advance(underwater));
        for sound in &mut self.loop_sounds {
            sound.advance();
        }
        let desired = self
            .underwater_loops
            .iter()
            .map(UnderwaterLoopSound::state)
            .chain(
                self.loop_sounds
                    .iter()
                    .filter(|sound| !sound.stopped)
                    .map(LoopSound::state),
            )
            .collect::<Vec<_>>();
        if self.last_synced_loops.as_deref() != Some(desired.as_slice()) {
            audio.sync_ambient_loops(&desired);
            self.last_synced_loops = Some(desired);
        }
    }
}

impl UnderwaterLoopSound {
    fn new(seed: i64) -> Self {
        Self { seed, fade: 0 }
    }

    fn advance(&mut self, underwater: bool) -> bool {
        if self.fade < 0 {
            return false;
        }
        self.fade = if underwater {
            self.fade.saturating_add(1)
        } else {
            self.fade.saturating_sub(2)
        }
        .min(LOOP_SOUND_CROSS_FADE_TICKS);
        true
    }

    fn state(&self) -> AmbientLoopSoundState {
        AmbientLoopSoundState {
            sound: ClientSoundEventHolder::Reference {
                resource_id: UNDERWATER_LOOP_SOUND.to_string(),
            },
            gain: (self.fade as f32 / LOOP_SOUND_CROSS_FADE_TICKS as f32).clamp(0.0, 1.0),
            seed: self.seed,
        }
    }
}

impl LoopSound {
    fn new(sound: ClientSoundEventHolder, seed: i64) -> Self {
        Self {
            sound,
            seed,
            fade_direction: 0,
            fade: 0,
            stopped: false,
        }
    }

    fn fade_out(&mut self) {
        self.fade = self.fade.min(LOOP_SOUND_CROSS_FADE_TICKS);
        self.fade_direction = -1;
    }

    fn fade_in(&mut self) {
        self.fade = self.fade.max(0);
        self.fade_direction = 1;
        self.stopped = false;
    }

    fn advance(&mut self) {
        if self.fade < 0 {
            self.stopped = true;
        }
        self.fade = self.fade.saturating_add(self.fade_direction);
    }

    fn state(&self) -> AmbientLoopSoundState {
        AmbientLoopSoundState {
            sound: self.sound.clone(),
            gain: (self.fade as f32 / LOOP_SOUND_CROSS_FADE_TICKS as f32).clamp(0.0, 1.0),
            seed: self.seed,
        }
    }
}

pub(crate) fn sound_holder_state(
    world: &WorldStore,
    sound: &ClientSoundEventHolder,
) -> SoundHolderState {
    let registry_id = match sound {
        ClientSoundEventHolder::Reference { resource_id } => world
            .resolved_registry_entry_by_resource_id(SOUND_EVENT_REGISTRY, resource_id)
            .map(|entry| entry.holder_id),
        ClientSoundEventHolder::Direct { .. } => None,
    };
    sound_holder_state_from_parts(sound, registry_id)
}

fn positioned_ambient_sound(sound_id: &str, position: ProtocolVec3d, seed: i64) -> SoundEventState {
    positioned_sound(sound_id, SoundSource::Ambient, position, 1.0, 1.0, seed)
}

fn positioned_sound(
    sound_id: &str,
    source: SoundSource,
    position: ProtocolVec3d,
    volume: f32,
    pitch: f32,
    seed: i64,
) -> SoundEventState {
    SoundEventState {
        sound: builtin_sound_holder(sound_id),
        source: source.as_str().to_string(),
        position,
        volume,
        pitch,
        seed,
        distance_delay: false,
    }
}

fn local_ambient_sound(sound_id: &str, seed: i64) -> LocalSoundEventState {
    LocalSoundEventState {
        sound: builtin_sound_holder(sound_id),
        source: SoundSource::Ambient.as_str().to_string(),
        volume: 1.0,
        pitch: 1.0,
        seed,
    }
}

fn builtin_sound_holder(sound_id: &str) -> SoundHolderState {
    SoundHolderState {
        kind: "direct".to_string(),
        registry_id: None,
        location: Some(sound_id.to_string()),
        fixed_range: None,
    }
}

fn sound_holder_state_from_parts(
    sound: &ClientSoundEventHolder,
    registry_id: Option<i32>,
) -> SoundHolderState {
    match sound {
        ClientSoundEventHolder::Reference { .. } => SoundHolderState {
            kind: "reference".to_string(),
            registry_id,
            location: None,
            fixed_range: None,
        },
        ClientSoundEventHolder::Direct {
            sound_id,
            range_bits,
        } => SoundHolderState {
            kind: "direct".to_string(),
            registry_id: None,
            location: Some(sound_id.clone()),
            fixed_range: range_bits.map(f32::from_bits),
        },
    }
}

fn containing_block_coordinate(value: f64) -> i32 {
    value.floor() as i32
}

#[cfg(test)]
mod tests {
    use crate::control::AudioCounters;
    use bbb_client_assets::{JukeboxSongRegistry, SoundEventRegistry};
    use bbb_client_world::{
        ChunkColumn, ChunkPos, ChunkSection, ChunkState, JukeboxLevelEventState, LightData,
        PaletteDomain, PaletteKind, PalettedContainerData, RegistryPacketEntry,
        SoundEntityEventState, StopSoundEventState, TickableEntitySoundState, WorldDimension,
    };
    use bbb_protocol::environment_audio::AmbientAddition as ClientAmbientAddition;
    use bbb_protocol::packets::{
        ChunkBiomeData, ChunkPos as ProtocolChunkPos, ChunksBiomes, CommonPlayerSpawnInfo,
        PlayLogin, Respawn,
    };

    use super::*;

    #[derive(Default)]
    struct RecordingAudio {
        local: Vec<LocalSoundEventState>,
        underwater_additions: Vec<LocalSoundEventState>,
        underwater_addition_stops: u32,
        directional: Vec<(LocalSoundEventState, [f64; 3], u32)>,
        positioned: Vec<SoundEventState>,
        loop_syncs: Vec<Vec<AmbientLoopSoundState>>,
    }

    impl AudioEventSink for RecordingAudio {
        fn counters(&self) -> AudioCounters {
            AudioCounters::default()
        }

        fn set_sound_event_registry(&mut self, _registry: SoundEventRegistry) {}

        fn set_jukebox_song_registry(&mut self, _registry: JukeboxSongRegistry) {}

        fn play_local_sound(&mut self, state: &LocalSoundEventState) {
            self.local.push(state.clone());
        }

        fn play_underwater_ambient_addition(&mut self, state: &LocalSoundEventState) {
            self.local.push(state.clone());
            self.underwater_additions.push(state.clone());
        }

        fn stop_underwater_ambient_additions(&mut self) {
            self.underwater_addition_stops += 1;
        }

        fn play_directional_sound(
            &mut self,
            state: &LocalSoundEventState,
            direction_offset: [f64; 3],
            delay_ticks: u32,
        ) {
            self.directional
                .push((state.clone(), direction_offset, delay_ticks));
        }

        fn play_positioned_sound(&mut self, state: &SoundEventState) {
            self.positioned.push(state.clone());
        }

        fn play_entity_sound(
            &mut self,
            _state: &SoundEntityEventState,
            _position: Option<[f64; 3]>,
        ) {
        }

        fn play_jukebox_song(&mut self, _state: &JukeboxLevelEventState) {}

        fn stop_jukebox_song(&mut self, _state: &JukeboxLevelEventState) {}

        fn stop_sound(&mut self, _state: &StopSoundEventState) {}

        fn set_music_gain(&mut self, _gain: f32) {}

        fn sync_ambient_loops(&mut self, loops: &[AmbientLoopSoundState]) {
            self.loop_syncs.push(loops.to_vec());
        }

        fn tick_entity_sound_positions(
            &mut self,
            _listener: Option<bbb_client_audio::AudioListenerState>,
            _entity_position: &dyn Fn(i32) -> Option<[f64; 3]>,
            _tickable_sounds: &[TickableEntitySoundState],
            _elapsed_ticks: u32,
        ) {
        }
    }

    #[test]
    fn environment_audio_cross_fades_loops_over_40_ticks_and_reuses_a_fading_holder() {
        let mut runtime = EnvironmentAudioRuntime::default();
        let mut world = WorldStore::default();
        let mut audio = RecordingAudio::default();
        let first = direct_sound("example:first", None);
        let second = direct_sound("example:second", None);

        runtime.select_loop_sound(Some(&first), &mut world);
        for _ in 0..LOOP_SOUND_CROSS_FADE_TICKS {
            runtime.advance_loop_sounds(false, &mut audio);
        }
        let first_seed = audio.loop_syncs.last().unwrap()[0].seed;
        assert_eq!(audio.loop_syncs[0][0].gain, 1.0 / 40.0);
        assert_eq!(audio.loop_syncs.last().unwrap()[0].gain, 1.0);

        runtime.select_loop_sound(Some(&second), &mut world);
        runtime.advance_loop_sounds(false, &mut audio);
        let transition = audio.loop_syncs.last().unwrap();
        assert_eq!(transition.len(), 2);
        assert_eq!(transition[0].sound, first);
        assert_eq!(transition[0].gain, 39.0 / 40.0);
        assert_eq!(transition[1].sound, second);
        assert_eq!(transition[1].gain, 1.0 / 40.0);

        for _ in 0..19 {
            runtime.advance_loop_sounds(false, &mut audio);
        }
        runtime.select_loop_sound(Some(&first), &mut world);
        runtime.advance_loop_sounds(false, &mut audio);
        let reversed = audio.loop_syncs.last().unwrap();
        assert_eq!(reversed[0].sound, first);
        assert_eq!(reversed[0].gain, 21.0 / 40.0);
        assert_eq!(reversed[0].seed, first_seed);
        assert_eq!(reversed[1].gain, 19.0 / 40.0);
    }

    #[test]
    fn environment_audio_omits_a_faded_loop_when_vanilla_stops_it() {
        let mut runtime = EnvironmentAudioRuntime::default();
        let mut world = WorldStore::default();
        let mut audio = RecordingAudio::default();
        let sound = direct_sound("example:loop", None);

        runtime.select_loop_sound(Some(&sound), &mut world);
        for _ in 0..LOOP_SOUND_CROSS_FADE_TICKS {
            runtime.advance_loop_sounds(false, &mut audio);
        }
        runtime.select_loop_sound(None, &mut world);
        for _ in 0..=LOOP_SOUND_CROSS_FADE_TICKS {
            runtime.advance_loop_sounds(false, &mut audio);
        }
        assert_eq!(audio.loop_syncs.last().unwrap().len(), 1);
        assert_eq!(audio.loop_syncs.last().unwrap()[0].gain, 0.0);

        runtime.advance_loop_sounds(false, &mut audio);
        assert!(audio.loop_syncs.last().unwrap().is_empty());
    }

    #[test]
    fn underwater_audio_plays_transition_sounds_and_fades_loop_at_vanilla_rates() {
        let mut runtime = EnvironmentAudioRuntime::default();
        let mut expected_level_random = LevelEventSoundRandomState::default();
        let enter_seed = expected_level_random.next_long();
        let addition_sample = expected_level_random.next_float();
        assert!(addition_sample >= 0.01);
        let mut world = WorldStore::default();
        let mut audio = RecordingAudio::default();
        let position = ProtocolVec3d {
            x: 1.0,
            y: 2.0,
            z: 3.0,
        };

        runtime.apply_underwater_tick(
            &mut world,
            LocalPlayerAmbientAudioTickState {
                position,
                bubble_column_position: position,
                underwater: true,
                underwater_transition: Some(LocalPlayerUnderwaterAudioTransition::Enter {
                    loop_seed: 12,
                }),
                bubble_column_transition: None,
            },
            &mut audio,
        );
        runtime.advance_loop_sounds(true, &mut audio);

        assert_eq!(audio.positioned.len(), 1);
        assert_eq!(
            audio.positioned[0].sound.location.as_deref(),
            Some(UNDERWATER_ENTER_SOUND)
        );
        assert_eq!(audio.positioned[0].source, "ambient");
        assert_eq!(audio.positioned[0].position, position);
        assert_eq!(audio.positioned[0].seed, enter_seed);
        assert_eq!(world.last_sound(), audio.positioned.last());
        assert_eq!(audio.loop_syncs.last().unwrap().len(), 1);
        assert_eq!(audio.loop_syncs.last().unwrap()[0].gain, 1.0 / 40.0);
        assert_eq!(audio.loop_syncs.last().unwrap()[0].seed, 12);

        for _ in 1..LOOP_SOUND_CROSS_FADE_TICKS {
            runtime.advance_loop_sounds(true, &mut audio);
        }
        assert_eq!(audio.loop_syncs.last().unwrap()[0].gain, 1.0);

        let exit_seed = expected_level_random.next_long();
        runtime.apply_underwater_tick(
            &mut world,
            LocalPlayerAmbientAudioTickState {
                position,
                bubble_column_position: position,
                underwater: false,
                underwater_transition: Some(LocalPlayerUnderwaterAudioTransition::Exit),
                bubble_column_transition: None,
            },
            &mut audio,
        );
        runtime.advance_loop_sounds(false, &mut audio);
        assert_eq!(
            audio.positioned.last().unwrap().sound.location.as_deref(),
            Some(UNDERWATER_EXIT_SOUND)
        );
        assert_eq!(audio.positioned.last().unwrap().seed, exit_seed);
        assert_eq!(audio.loop_syncs.last().unwrap()[0].gain, 38.0 / 40.0);
        assert_eq!(
            runtime.random.next_long(),
            expected_level_random.next_long(),
            "enter/exit and the underwater handler must share level.random"
        );

        for _ in 0..20 {
            runtime.advance_loop_sounds(false, &mut audio);
        }
        assert_eq!(audio.loop_syncs.last().unwrap()[0].gain, 0.0);
        runtime.advance_loop_sounds(false, &mut audio);
        assert!(audio.loop_syncs.last().unwrap().is_empty());
    }

    #[test]
    fn underwater_audio_quick_reentry_keeps_the_fading_instance_and_starts_a_new_loop() {
        let mut runtime = EnvironmentAudioRuntime::default();
        let mut world = WorldStore::default();
        let mut audio = RecordingAudio::default();
        let position = ProtocolVec3d::default();

        runtime.apply_underwater_tick(
            &mut world,
            LocalPlayerAmbientAudioTickState {
                position,
                bubble_column_position: position,
                underwater: true,
                underwater_transition: Some(LocalPlayerUnderwaterAudioTransition::Enter {
                    loop_seed: 2,
                }),
                bubble_column_transition: None,
            },
            &mut audio,
        );
        for _ in 0..LOOP_SOUND_CROSS_FADE_TICKS {
            runtime.advance_loop_sounds(true, &mut audio);
        }
        runtime.apply_underwater_tick(
            &mut world,
            LocalPlayerAmbientAudioTickState {
                position,
                bubble_column_position: position,
                underwater: false,
                underwater_transition: Some(LocalPlayerUnderwaterAudioTransition::Exit),
                bubble_column_transition: None,
            },
            &mut audio,
        );
        runtime.advance_loop_sounds(false, &mut audio);
        runtime.apply_underwater_tick(
            &mut world,
            LocalPlayerAmbientAudioTickState {
                position,
                bubble_column_position: position,
                underwater: true,
                underwater_transition: Some(LocalPlayerUnderwaterAudioTransition::Enter {
                    loop_seed: 5,
                }),
                bubble_column_transition: None,
            },
            &mut audio,
        );
        runtime.advance_loop_sounds(true, &mut audio);

        let loops = audio.loop_syncs.last().unwrap();
        assert_eq!(loops.len(), 1);
        assert_eq!(loops[0].seed, 2);
        assert_eq!(loops[0].gain, 39.0 / 40.0);
    }

    #[test]
    fn underwater_audio_additions_use_vanilla_thresholds() {
        for (seed, expected_sound) in [
            (5188, Some(UNDERWATER_ULTRA_RARE_ADDITION_SOUND)),
            (5184, Some(UNDERWATER_RARE_ADDITION_SOUND)),
            (5120, Some(UNDERWATER_ADDITION_SOUND)),
            (0, None),
        ] {
            let mut runtime = EnvironmentAudioRuntime {
                random: LevelEventSoundRandomState::with_seed(seed),
                ..EnvironmentAudioRuntime::default()
            };
            let mut world = WorldStore::default();
            let mut audio = RecordingAudio::default();

            runtime.apply_underwater_tick(
                &mut world,
                LocalPlayerAmbientAudioTickState {
                    position: ProtocolVec3d::default(),
                    bubble_column_position: ProtocolVec3d::default(),
                    underwater: true,
                    underwater_transition: None,
                    bubble_column_transition: None,
                },
                &mut audio,
            );

            assert_eq!(
                audio
                    .local
                    .last()
                    .and_then(|sound| sound.sound.location.as_deref()),
                expected_sound,
                "unexpected underwater addition for random seed {seed}"
            );
            assert!(audio.local.iter().all(|sound| {
                sound.source == "ambient" && sound.volume == 1.0 && sound.pitch == 1.0
            }));
        }
    }

    #[test]
    fn bubble_column_audio_maps_entry_kind_to_player_positioned_sound() {
        let mut runtime = EnvironmentAudioRuntime::default();
        let mut expected_random = LevelEventSoundRandomState::default();
        let mut world = WorldStore::default();
        let mut audio = RecordingAudio::default();
        let position = ProtocolVec3d {
            x: 4.0,
            y: 5.0,
            z: 6.0,
        };

        for (transition, expected_sound) in [
            (
                LocalPlayerBubbleColumnAudioTransition::Upwards,
                BUBBLE_COLUMN_UPWARDS_INSIDE_SOUND,
            ),
            (
                LocalPlayerBubbleColumnAudioTransition::Whirlpool,
                BUBBLE_COLUMN_WHIRLPOOL_INSIDE_SOUND,
            ),
        ] {
            runtime.apply_bubble_column_tick(
                &mut world,
                LocalPlayerAmbientAudioTickState {
                    position,
                    bubble_column_position: position,
                    underwater: false,
                    underwater_transition: None,
                    bubble_column_transition: Some(transition),
                },
                &mut audio,
            );
            let sound = audio.positioned.last().unwrap();
            assert_eq!(sound.sound.location.as_deref(), Some(expected_sound));
            assert_eq!(sound.source, "player");
            assert_eq!(sound.position, position);
            assert_eq!(sound.volume, 1.0);
            assert_eq!(sound.pitch, 1.0);
            assert_eq!(sound.seed, expected_random.next_long());
            assert!(!sound.distance_delay);
        }
        assert_eq!(world.last_sound(), audio.positioned.last());
    }

    #[test]
    fn ambient_handlers_consume_level_random_in_vanilla_order() {
        let ambient = ClientAmbientSounds {
            loop_sound: None,
            mood: None,
            additions: vec![ClientAmbientAddition {
                sound: direct_sound("example:never", None),
                tick_chance_bits: (-1.0_f64).to_bits(),
            }],
        };
        let mut runtime = EnvironmentAudioRuntime {
            random: LevelEventSoundRandomState::with_seed(0),
            ..EnvironmentAudioRuntime::default()
        };
        let mut expected = LevelEventSoundRandomState::with_seed(0);
        let _ = expected.next_float();
        let bubble_seed = expected.next_long();
        let _ = expected.next_double();
        let mut world = WorldStore::default();
        let mut audio = RecordingAudio::default();

        runtime.apply_underwater_tick(
            &mut world,
            LocalPlayerAmbientAudioTickState {
                position: ProtocolVec3d::default(),
                bubble_column_position: ProtocolVec3d::default(),
                underwater: true,
                underwater_transition: None,
                bubble_column_transition: None,
            },
            &mut audio,
        );
        runtime.apply_bubble_column_tick(
            &mut world,
            LocalPlayerAmbientAudioTickState {
                position: ProtocolVec3d::default(),
                bubble_column_position: ProtocolVec3d::default(),
                underwater: true,
                underwater_transition: None,
                bubble_column_transition: Some(LocalPlayerBubbleColumnAudioTransition::Upwards),
            },
            &mut audio,
        );
        runtime.play_additions(&ambient, &mut world, &mut audio);

        assert_eq!(audio.positioned[0].seed, bubble_seed);
        assert_eq!(runtime.random.next_long(), expected.next_long());
        assert!(audio.local.is_empty());
    }

    #[test]
    fn environment_audio_tests_additions_in_order_and_preserves_random_consumption() {
        let ambient = ClientAmbientSounds {
            loop_sound: None,
            mood: None,
            additions: vec![
                ClientAmbientAddition {
                    sound: direct_sound("example:first", None),
                    tick_chance_bits: 1.0_f64.to_bits(),
                },
                ClientAmbientAddition {
                    sound: direct_sound("example:never", None),
                    tick_chance_bits: (-1.0_f64).to_bits(),
                },
                ClientAmbientAddition {
                    sound: direct_sound("example:third", None),
                    tick_chance_bits: 1.0_f64.to_bits(),
                },
            ],
        };
        let mut runtime = EnvironmentAudioRuntime::default();
        let mut expected_random = LevelEventSoundRandomState::default();
        for _ in &ambient.additions {
            let _ = expected_random.next_double();
        }
        let mut world = WorldStore::default();
        let mut audio = RecordingAudio::default();

        runtime.play_additions(&ambient, &mut world, &mut audio);

        assert_eq!(audio.local.len(), 2);
        assert_eq!(
            audio.local[0].sound.location.as_deref(),
            Some("example:first")
        );
        assert_eq!(
            audio.local[1].sound.location.as_deref(),
            Some("example:third")
        );
        assert_eq!(runtime.random.next_long(), expected_random.next_long());
    }

    #[test]
    fn environment_audio_mood_uses_eye_center_offset_and_level_random_seed() {
        let mood = ClientAmbientMood {
            sound: direct_sound("example:mood", Some(24.0)),
            tick_delay: 100,
            block_search_extent: 0,
            offset_bits: 2.0_f64.to_bits(),
        };
        let player = player_pose([10.0, 20.0, 30.0]);
        let mut expected_random = LevelEventSoundRandomState::default();
        for _ in 0..3 {
            let _ = expected_random.next_int_bound(1);
        }
        let expected_seed = expected_random.next_long();
        let mut runtime = EnvironmentAudioRuntime {
            moodiness: 0.999,
            ..EnvironmentAudioRuntime::default()
        };
        let mut audio = RecordingAudio::default();
        let mut sampled = None;

        runtime.advance_mood(
            &mood,
            sound_holder_state_from_parts(&mood.sound, None),
            player,
            1.62,
            |pos| {
                sampled = Some(pos);
                Some(TerrainLight::DARK)
            },
            &mut audio,
        );

        let sample_pos = BlockPos {
            x: 10,
            y: 21,
            z: 30,
        };
        assert_eq!(sampled, Some(sample_pos));
        assert_eq!(audio.positioned.len(), 1);
        let sound = &audio.positioned[0];
        assert_eq!(sound.sound.location.as_deref(), Some("example:mood"));
        assert_eq!(sound.sound.fixed_range, Some(24.0));
        assert_eq!(sound.seed, expected_seed);
        assert_eq!(sound.source, "ambient");
        assert_eq!(runtime.moodiness, 0.0);

        let eye = [10.0, 20.0 + 1.62, 30.0];
        let direction = [0.5, 21.5 - eye[1], 0.5];
        let distance = direction
            .iter()
            .map(|component| component * component)
            .sum::<f64>()
            .sqrt();
        let scale = (distance + 2.0) / distance;
        assert_position_close(
            sound.position,
            [
                eye[0] + direction[0] * scale,
                eye[1] + direction[1] * scale,
                eye[2] + direction[2] * scale,
            ],
        );
    }

    #[test]
    fn environment_audio_missing_light_skips_mood_without_fabricating_darkness() {
        let mood = ClientAmbientMood {
            sound: direct_sound("example:mood", None),
            tick_delay: 1,
            block_search_extent: 0,
            offset_bits: 2.0_f64.to_bits(),
        };
        let mut runtime = EnvironmentAudioRuntime {
            moodiness: 0.75,
            ..EnvironmentAudioRuntime::default()
        };
        let mut expected_random = LevelEventSoundRandomState::default();
        for _ in 0..3 {
            let _ = expected_random.next_int_bound(1);
        }
        let mut audio = RecordingAudio::default();

        runtime.advance_mood(
            &mood,
            sound_holder_state_from_parts(&mood.sound, None),
            player_pose([0.0, 0.0, 0.0]),
            1.62,
            |_| None,
            &mut audio,
        );

        assert_eq!(runtime.moodiness, 0.75);
        assert!(audio.positioned.is_empty());
        assert_eq!(runtime.random.next_long(), expected_random.next_long());
    }

    #[test]
    fn environment_audio_sky_light_recovers_moodiness_at_vanilla_rate() {
        let mood = ClientAmbientMood {
            sound: direct_sound("example:mood", None),
            tick_delay: 1,
            block_search_extent: 0,
            offset_bits: 0.0_f64.to_bits(),
        };
        let mut runtime = EnvironmentAudioRuntime {
            moodiness: 0.5,
            ..EnvironmentAudioRuntime::default()
        };
        let mut audio = RecordingAudio::default();

        runtime.advance_mood(
            &mood,
            sound_holder_state_from_parts(&mood.sound, None),
            player_pose([0.0, 0.0, 0.0]),
            1.62,
            |_| Some(TerrainLight { sky: 15, block: 0 }),
            &mut audio,
        );

        assert!((runtime.moodiness - 0.499).abs() < f32::EPSILON);
        assert!(audio.positioned.is_empty());
    }

    #[test]
    fn environment_audio_projects_vanilla_rounded_mood_percent() {
        for (moodiness, expected) in [
            (-0.25, 0),
            (0.004, 0),
            (0.006, 1),
            (0.754, 75),
            (0.756, 76),
            (1.25, 100),
        ] {
            let runtime = EnvironmentAudioRuntime {
                moodiness,
                ..EnvironmentAudioRuntime::default()
            };
            let mut counters = AudioCounters {
                commands_submitted: 7,
                ..AudioCounters::default()
            };

            runtime.project_diagnostics(&mut counters);

            assert_eq!(counters.sound_mood_percent, expected);
            assert_eq!(counters.commands_submitted, 7);
        }
    }

    #[test]
    fn environment_audio_resolves_named_holders_against_current_registry_order() {
        let sound = ClientSoundEventHolder::Reference {
            resource_id: "example:target".to_string(),
        };
        let mut first = WorldStore::default();
        first.record_registry_entries(
            SOUND_EVENT_REGISTRY,
            0,
            vec![
                RegistryPacketEntry::stub("example:other"),
                RegistryPacketEntry::stub("example:target"),
            ],
        );
        let mut reordered = WorldStore::default();
        reordered.record_registry_entries(
            SOUND_EVENT_REGISTRY,
            0,
            vec![
                RegistryPacketEntry::stub("example:target"),
                RegistryPacketEntry::stub("example:other"),
            ],
        );

        assert_eq!(sound_holder_state(&first, &sound).registry_id, Some(1));
        assert_eq!(sound_holder_state(&reordered, &sound).registry_id, Some(0));
    }

    #[test]
    fn environment_audio_level_replacement_stops_old_loops_without_running_ticks() {
        let mut runtime = EnvironmentAudioRuntime {
            local_player_identity: Some((1, 0, 0)),
            previous_loop_sound: Some(direct_sound("example:old", None)),
            loop_sounds: vec![LoopSound::new(direct_sound("example:old", None), 7)],
            underwater_loops: vec![UnderwaterLoopSound::new(8)],
            ..EnvironmentAudioRuntime::default()
        };
        let mut world = WorldStore::default();
        let mut audio = RecordingAudio::default();

        runtime.advance_for_ticks(&mut world, 2, 0, &mut audio);

        assert_eq!(audio.loop_syncs, vec![Vec::new()]);
        assert!(runtime.loop_sounds.is_empty());
        assert!(runtime.underwater_loops.is_empty());
        assert_eq!(runtime.previous_loop_sound, None);
        assert_eq!(runtime.moodiness, 0.0);
    }

    #[test]
    fn environment_audio_rebuilds_local_player_handlers_on_same_dimension_respawn() {
        let mut world = world_with_biome_ambient_loops();
        let mut runtime = EnvironmentAudioRuntime::default();
        let mut audio = RecordingAudio::default();
        runtime.advance_for_ticks(&mut world, 1, 0, &mut audio);
        runtime.previous_loop_sound = Some(direct_sound("example:old", None));
        runtime
            .loop_sounds
            .push(LoopSound::new(direct_sound("example:old", None), 7));
        let level_generation = world.client_level_generation();

        world.apply_respawn(&Respawn {
            common_spawn_info: CommonPlayerSpawnInfo {
                dimension_type_id: 0,
                dimension: "example:level".to_string(),
                seed: 1,
                game_type: 0,
                previous_game_type: 0,
                is_debug: false,
                is_flat: false,
                last_death_location: None,
                portal_cooldown: 0,
                sea_level: 63,
            },
            data_to_keep: 0,
        });
        assert_eq!(world.client_level_generation(), level_generation);

        runtime.advance_for_ticks(&mut world, 1, 0, &mut audio);
        assert!(runtime.loop_sounds.is_empty());
        assert_eq!(runtime.previous_loop_sound, None);
        assert!(audio.loop_syncs.last().is_some_and(Vec::is_empty));
    }

    #[test]
    fn environment_audio_observes_chunks_biomes_replacement_on_the_next_tick() {
        let mut world = world_with_biome_ambient_loops();
        let mut runtime = EnvironmentAudioRuntime::default();
        let mut audio = RecordingAudio::default();

        runtime.advance_for_ticks(&mut world, 1, 1, &mut audio);
        let initial = audio.loop_syncs.last().unwrap();
        assert_eq!(initial.len(), 1);
        assert_eq!(
            initial[0].sound,
            ClientSoundEventHolder::Reference {
                resource_id: "minecraft:ambient.cave".to_string()
            }
        );
        assert_eq!(initial[0].gain, 1.0 / 40.0);

        world
            .apply_biome_update(ChunksBiomes {
                chunks: vec![ChunkBiomeData {
                    pos: ProtocolChunkPos { x: 0, z: 0 },
                    raw_biomes: [0, 1].repeat(world.dimension().section_count()),
                }],
            })
            .unwrap();
        runtime.advance_for_ticks(&mut world, 1, 1, &mut audio);

        let replaced = audio.loop_syncs.last().unwrap();
        assert_eq!(replaced.len(), 2);
        assert_eq!(
            replaced[0].sound,
            ClientSoundEventHolder::Reference {
                resource_id: "minecraft:ambient.cave".to_string()
            }
        );
        assert_eq!(replaced[0].gain, 0.0);
        assert_eq!(
            replaced[1].sound,
            ClientSoundEventHolder::Reference {
                resource_id: "minecraft:ambient.underwater.loop".to_string()
            }
        );
        assert_eq!(replaced[1].gain, 1.0 / 40.0);
    }

    fn world_with_biome_ambient_loops() -> WorldStore {
        let mut world = WorldStore::with_dimension(WorldDimension::default());
        world.begin_registry_configuration();
        world.record_registry_entries(
            "minecraft:worldgen/biome",
            0,
            vec![
                RegistryPacketEntry::with_raw_data(
                    "example:biome_a",
                    biome_with_ambient_loop_nbt("minecraft:ambient.cave"),
                ),
                RegistryPacketEntry::with_raw_data(
                    "example:biome_b",
                    biome_with_ambient_loop_nbt("minecraft:ambient.underwater.loop"),
                ),
            ],
        );
        world.record_registry_entries(
            SOUND_EVENT_REGISTRY,
            0,
            vec![
                RegistryPacketEntry::stub("minecraft:ambient.cave"),
                RegistryPacketEntry::stub("minecraft:ambient.underwater.loop"),
            ],
        );
        for data in crate::runtime::minimal_non_empty_synchronized_registry_data() {
            match data.registry.as_str() {
                "minecraft:worldgen/biome" | SOUND_EVENT_REGISTRY => {}
                _ => world.record_registry_data(data),
            }
        }
        world.finish_registry_configuration().unwrap();
        world.apply_login(&PlayLogin {
            player_id: 42,
            hardcore: false,
            levels: vec!["example:level".to_string()],
            max_players: 20,
            chunk_radius: 8,
            simulation_distance: 6,
            reduced_debug_info: false,
            show_death_screen: true,
            do_limited_crafting: false,
            common_spawn_info: CommonPlayerSpawnInfo {
                dimension_type_id: 0,
                dimension: "example:level".to_string(),
                seed: 12345,
                game_type: 0,
                previous_game_type: -1,
                is_debug: false,
                is_flat: false,
                last_death_location: None,
                portal_cooldown: 0,
                sea_level: 63,
            },
            enforces_secure_chat: true,
        });
        world.set_local_player_pose(player_pose([1.0, 32.0, 1.0]));
        world.insert_decoded_chunk(chunk_with_biome(world.dimension(), 0));
        world
    }

    fn biome_with_ambient_loop_nbt(loop_sound: &str) -> Vec<u8> {
        let mut out = vec![10];
        write_nbt_byte(&mut out, "has_precipitation", 1);
        write_nbt_float(&mut out, "temperature", 0.8);
        write_nbt_float(&mut out, "downfall", 0.4);
        out.push(10);
        write_nbt_utf(&mut out, "effects");
        write_nbt_string(&mut out, "water_color", "#3f76e4");
        out.push(0);
        out.push(10);
        write_nbt_utf(&mut out, "attributes");
        out.push(10);
        write_nbt_utf(&mut out, "minecraft:audio/ambient_sounds");
        write_nbt_string(&mut out, "loop", loop_sound);
        out.push(0);
        out.push(0);
        out.push(0);
        out
    }

    fn chunk_with_biome(dimension: WorldDimension, biome_id: i32) -> ChunkColumn {
        ChunkColumn {
            pos: ChunkPos { x: 0, z: 0 },
            state: ChunkState::Decoded,
            heightmaps: Vec::new(),
            sections: (0..dimension.section_count())
                .map(|_| {
                    std::sync::Arc::new(ChunkSection {
                        non_empty_block_count: 0,
                        fluid_count: 0,
                        block_states: single_value_container(PaletteDomain::BlockStates, 4096, 0),
                        biomes: single_value_container(PaletteDomain::Biomes, 64, biome_id),
                    })
                })
                .collect(),
            block_entities: std::sync::Arc::default(),
            light: LightData::default(),
        }
    }

    fn single_value_container(
        domain: PaletteDomain,
        entry_count: usize,
        global_id: i32,
    ) -> PalettedContainerData {
        PalettedContainerData {
            domain,
            bits_per_entry: 0,
            palette_kind: PaletteKind::SingleValue,
            palette_global_ids: vec![global_id],
            packed_data: Vec::new(),
            entry_count,
        }
    }

    fn write_nbt_utf(out: &mut Vec<u8>, value: &str) {
        out.extend_from_slice(&(value.len() as u16).to_be_bytes());
        out.extend_from_slice(value.as_bytes());
    }

    fn write_nbt_byte(out: &mut Vec<u8>, name: &str, value: i8) {
        out.push(1);
        write_nbt_utf(out, name);
        out.push(value as u8);
    }

    fn write_nbt_float(out: &mut Vec<u8>, name: &str, value: f32) {
        out.push(5);
        write_nbt_utf(out, name);
        out.extend_from_slice(&value.to_bits().to_be_bytes());
    }

    fn write_nbt_string(out: &mut Vec<u8>, name: &str, value: &str) {
        out.push(8);
        write_nbt_utf(out, name);
        write_nbt_utf(out, value);
    }

    fn direct_sound(sound_id: &str, fixed_range: Option<f32>) -> ClientSoundEventHolder {
        ClientSoundEventHolder::Direct {
            sound_id: sound_id.to_string(),
            range_bits: fixed_range.map(f32::to_bits),
        }
    }

    fn player_pose(position: [f64; 3]) -> LocalPlayerPoseState {
        LocalPlayerPoseState {
            position: ProtocolVec3d {
                x: position[0],
                y: position[1],
                z: position[2],
            },
            ..LocalPlayerPoseState::default()
        }
    }

    fn assert_position_close(actual: ProtocolVec3d, expected: [f64; 3]) {
        assert!((actual.x - expected[0]).abs() < 1.0e-12);
        assert!((actual.y - expected[1]).abs() < 1.0e-12);
        assert!((actual.z - expected[2]).abs() < 1.0e-12);
    }

    #[test]
    fn underwater_ambient_additions_stop_on_surface_and_player_replacement() {
        let mut runtime = EnvironmentAudioRuntime::default();
        let mut world = WorldStore::default();
        let mut audio = RecordingAudio::default();

        // Advance underwater ticks until an addition fires.
        for _ in 0..500 {
            runtime.apply_underwater_tick(
                &mut world,
                LocalPlayerAmbientAudioTickState {
                    position: ProtocolVec3d::default(),
                    underwater: true,
                    underwater_transition: None,
                    bubble_column_position: ProtocolVec3d::default(),
                    bubble_column_transition: None,
                },
                &mut audio,
            );
            if !audio.underwater_additions.is_empty() {
                break;
            }
        }
        assert!(!audio.underwater_additions.is_empty());
        assert_eq!(audio.underwater_addition_stops, 0);

        // Surfacing stops the active underwater addition immediately.
        runtime.apply_underwater_tick(
            &mut world,
            LocalPlayerAmbientAudioTickState {
                position: ProtocolVec3d::default(),
                underwater: false,
                underwater_transition: Some(LocalPlayerUnderwaterAudioTransition::Exit),
                bubble_column_position: ProtocolVec3d::default(),
                bubble_column_transition: None,
            },
            &mut audio,
        );
        assert_eq!(audio.underwater_addition_stops, 1);

        // Replacement of the local player also stops an active addition.
        runtime.underwater_addition_active = true;
        runtime.advance_for_ticks(&mut world, 99, 0, &mut audio);
        assert_eq!(audio.underwater_addition_stops, 2);
        assert!(!runtime.underwater_addition_active);
    }

    #[test]
    fn end_flash_onset_schedules_delayed_directional_weather_sound() {
        let mut runtime = EnvironmentAudioRuntime::default();
        let mut world = WorldStore::default();
        world.apply_login(&PlayLogin {
            player_id: 1,
            hardcore: false,
            levels: vec!["minecraft:the_end".to_string()],
            max_players: 20,
            chunk_radius: 8,
            simulation_distance: 6,
            reduced_debug_info: false,
            show_death_screen: true,
            do_limited_crafting: false,
            common_spawn_info: CommonPlayerSpawnInfo {
                dimension_type_id: 2,
                dimension: "minecraft:the_end".to_string(),
                seed: 0,
                game_type: 0,
                previous_game_type: -1,
                is_debug: false,
                is_flat: false,
                last_death_location: None,
                portal_cooldown: 0,
                sea_level: 0,
            },
            enforces_secure_chat: false,
        });
        let mut audio = RecordingAudio::default();

        // Find the exact onset tick in seed interval 1 (ticks 600..1200).
        let mut reference = EndFlashState::default();
        let mut expected_angles = None;
        for clock_time in 600..1200 {
            world.apply_world_time(bbb_protocol::packets::PlayTime {
                game_time: clock_time,
                clock_updates: vec![bbb_protocol::packets::ClockUpdate {
                    clock_id: 1,
                    total_ticks: clock_time,
                    partial_tick: 0.0,
                    rate: 1.0,
                }],
            });
            runtime.advance_for_ticks(&mut world, 1, 1, &mut audio);
            reference.tick(clock_time);
            if reference.flash_started_this_tick() {
                expected_angles = Some((reference.x_angle(), reference.y_angle()));
            }
        }

        let (x_angle, y_angle) = expected_angles.expect("interval 1 has a flash onset");
        assert_eq!(audio.directional.len(), 1);
        let (state, offset, delay_ticks) = &audio.directional[0];
        assert_eq!(state.sound.location.as_deref(), Some(END_FLASH_SOUND));
        assert_eq!(state.source, SoundSource::Weather.as_str());
        assert_eq!(*delay_ticks, VANILLA_END_FLASH_SOUND_DELAY_TICKS);
        let expected_offset = end_flash_direction_offset(x_angle, y_angle);
        for axis in 0..3 {
            assert!((offset[axis] - expected_offset[axis]).abs() < 1.0e-12);
        }
        let len = (offset[0].powi(2) + offset[1].powi(2) + offset[2].powi(2)).sqrt();
        assert!((len - 10.0).abs() < 1.0e-5);
    }
}
