use std::collections::VecDeque;

use bbb_protocol::packets::{FireworkExplosionShapeSummary, FireworkExplosionSummary};

use super::{
    descriptors::ParticleRandom, ParticleKind, ParticleParams, ParticleSpawn, PendingParticles,
};

/// Active multi-star firework emitter (`FireworkParticles.java:215-281`) that
/// retains only the remaining explosion descriptors and emits each star's
/// sparks and flash on its due tick directly into the bounded pending queue.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct FireworkStarter {
    pub(super) position: [f64; 3],
    pub(super) movement: [f64; 3],
    pub(super) explosions: VecDeque<FireworkExplosionSummary>,
    pub(super) retained_bytes: usize,
    pub(super) emit_firework: bool,
    pub(super) emit_flash: bool,
    pub(super) delay_ticks: u32,
}

pub(super) fn firework_explosion_color_bytes(explosion: &FireworkExplosionSummary) -> usize {
    explosion
        .colors
        .capacity()
        .saturating_add(explosion.fade_colors.capacity())
        .saturating_mul(std::mem::size_of::<i32>())
}

pub(super) fn firework_explosion_entry_bytes(explosion: &FireworkExplosionSummary) -> usize {
    std::mem::size_of::<FireworkExplosionSummary>().saturating_add(
        explosion
            .colors
            .len()
            .saturating_add(explosion.fade_colors.len())
            .saturating_mul(std::mem::size_of::<i32>()),
    )
}

/// Emits one firework explosion's sparks and flash (`FireworkParticles.java:240-270`).
pub(super) fn emit_firework_explosion_group(
    pending: &mut PendingParticles,
    random: &mut ParticleRandom,
    position: [f64; 3],
    movement: [f64; 3],
    explosion: &FireworkExplosionSummary,
    emit_firework: bool,
    emit_flash: bool,
) {
    let colors = firework_explosion_colors(explosion);
    if emit_firework {
        let spark = FireworkSpark {
            position,
            colors: &colors,
            explosion,
        };
        match explosion.shape {
            FireworkExplosionShapeSummary::SmallBall => {
                spawn_firework_particle_ball(pending, random, &spark, 0.25, 2);
            }
            FireworkExplosionShapeSummary::LargeBall => {
                spawn_firework_particle_ball(pending, random, &spark, 0.5, 4);
            }
            FireworkExplosionShapeSummary::Star => {
                spawn_firework_particle_shape(
                    pending,
                    random,
                    &spark,
                    0.5,
                    FIREWORK_STAR_PARTICLE_COORDS,
                    false,
                );
            }
            FireworkExplosionShapeSummary::Creeper => {
                spawn_firework_particle_shape(
                    pending,
                    random,
                    &spark,
                    0.5,
                    FIREWORK_CREEPER_PARTICLE_COORDS,
                    true,
                );
            }
            FireworkExplosionShapeSummary::Burst => {
                spawn_firework_particle_burst(pending, random, &spark, movement);
            }
        }
    }
    if emit_flash {
        pending.push(
            ParticleSpawn::new(ParticleKind::FLASH, position, [0.0; 3])
                .with_params(ParticleParams::Color(firework_argb_color(colors[0]))),
        );
    }
}

struct FireworkSpark<'a> {
    position: [f64; 3],
    colors: &'a [i32],
    explosion: &'a FireworkExplosionSummary,
}

fn spawn_firework_particle_ball(
    pending: &mut PendingParticles,
    random: &mut ParticleRandom,
    spark: &FireworkSpark<'_>,
    base_speed: f64,
    steps: i32,
) {
    for y_step in -steps..=steps {
        for x_step in -steps..=steps {
            let mut z_step = -steps;
            while z_step <= steps {
                let xa = f64::from(x_step) + (random.next_double() - random.next_double()) * 0.5;
                let ya = f64::from(y_step) + (random.next_double() - random.next_double()) * 0.5;
                let za = f64::from(z_step) + (random.next_double() - random.next_double()) * 0.5;
                let len = (xa * xa + ya * ya + za * za).sqrt() / base_speed
                    + random.next_gaussian() * 0.05;
                spawn_firework_spark(pending, random, spark, [xa / len, ya / len, za / len]);
                if y_step != -steps && y_step != steps && x_step != -steps && x_step != steps {
                    z_step += steps * 2 - 1;
                }
                z_step += 1;
            }
        }
    }
}

fn spawn_firework_particle_shape(
    pending: &mut PendingParticles,
    random: &mut ParticleRandom,
    spark: &FireworkSpark<'_>,
    base_speed: f64,
    coords: &[[f64; 2]],
    flat: bool,
) {
    let sx = coords[0][0];
    let sy = coords[0][1];
    spawn_firework_spark(
        pending,
        random,
        spark,
        [sx * base_speed, sy * base_speed, 0.0],
    );
    let base_angle = f64::from(random.next_f32()) * std::f64::consts::PI;
    let angle_mod = if flat { 0.034 } else { 0.34 };

    for angle_step in 0..3 {
        let angle = base_angle + f64::from(angle_step) * std::f64::consts::PI * angle_mod;
        let mut ox = sx;
        let mut oy = sy;
        for coord in coords.iter().skip(1) {
            let tx = coord[0];
            let ty = coord[1];
            for sub_step_index in 1..=4 {
                let sub_step = f64::from(sub_step_index) * 0.25;
                let mut xa = (ox + sub_step * (tx - ox)) * base_speed;
                let ya = (oy + sub_step * (ty - oy)) * base_speed;
                let za = xa * angle.sin();
                xa *= angle.cos();
                for flip in [-1.0, 1.0] {
                    spawn_firework_spark(pending, random, spark, [xa * flip, ya, za * flip]);
                }
            }
            ox = tx;
            oy = ty;
        }
    }
}

fn spawn_firework_particle_burst(
    pending: &mut PendingParticles,
    random: &mut ParticleRandom,
    spark: &FireworkSpark<'_>,
    movement: [f64; 3],
) {
    let base_off_x = random.next_gaussian() * 0.05;
    let base_off_z = random.next_gaussian() * 0.05;
    for _ in 0..70 {
        let velocity = [
            movement[0] * 0.5 + random.next_gaussian() * 0.15 + base_off_x,
            movement[1] * 0.5 + random.next_double() * 0.5,
            movement[2] * 0.5 + random.next_gaussian() * 0.15 + base_off_z,
        ];
        spawn_firework_spark(pending, random, spark, velocity);
    }
}

/// `FireworkParticles.Starter.createParticle`.
fn spawn_firework_spark(
    pending: &mut PendingParticles,
    random: &mut ParticleRandom,
    spark: &FireworkSpark<'_>,
    velocity: [f64; 3],
) {
    let color = firework_spark_color(random_firework_color(spark.colors, random));
    let fade_to = (!spark.explosion.fade_colors.is_empty()).then(|| {
        let [red, green, blue, _] =
            firework_argb_color(random_firework_color(&spark.explosion.fade_colors, random));
        [red, green, blue]
    });
    pending.push(
        ParticleSpawn::new(ParticleKind::FIREWORK, spark.position, velocity).with_params(
            ParticleParams::FireworkSpark {
                color,
                fade_to,
                trail: spark.explosion.has_trail,
                twinkle: spark.explosion.has_twinkle,
                half_lifetime: false,
            },
        ),
    );
}

fn firework_explosion_colors(explosion: &FireworkExplosionSummary) -> Vec<i32> {
    if explosion.colors.is_empty() {
        vec![FIREWORK_BLACK_COLOR]
    } else {
        explosion.colors.clone()
    }
}

fn random_firework_color(colors: &[i32], random: &mut ParticleRandom) -> i32 {
    let index = random.next_index(colors.len()).unwrap_or(0);
    colors[index]
}

fn firework_spark_color(rgb: i32) -> [f32; 4] {
    let [red, green, blue, _] = firework_argb_color(rgb);
    [red, green, blue, 0.99]
}

fn firework_argb_color(argb: i32) -> [f32; 4] {
    [
        ((argb >> 16) & 0xff) as f32 / 255.0,
        ((argb >> 8) & 0xff) as f32 / 255.0,
        (argb & 0xff) as f32 / 255.0,
        ((argb >> 24) & 0xff) as f32 / 255.0,
    ]
}

const FIREWORK_BLACK_COLOR: i32 = 1_973_019;
const FIREWORK_CREEPER_PARTICLE_COORDS: &[[f64; 2]] = &[
    [0.0, 0.2],
    [0.2, 0.2],
    [0.2, 0.6],
    [0.6, 0.6],
    [0.6, 0.2],
    [0.2, 0.2],
    [0.2, 0.0],
    [0.4, 0.0],
    [0.4, -0.6],
    [0.2, -0.6],
    [0.2, -0.4],
    [0.0, -0.4],
];
const FIREWORK_STAR_PARTICLE_COORDS: &[[f64; 2]] = &[
    [0.0, 1.0],
    [0.3455, 0.309],
    [0.9511, 0.309],
    [0.3795918367346939, -0.12653061224489795],
    [0.6122448979591837, -0.8040816326530612],
    [0.0, -0.35918367346938773],
];
