use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AtlasRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AtlasMipPatch {
    pub level: u32,
    pub rect: AtlasRect,
    pub rgba: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct AtlasGpuAnimationPlan {
    pub atlas_width: u32,
    pub atlas_height: u32,
    pub padding: u32,
    pub mip_level: u32,
    pub sprites: Vec<AtlasGpuAnimationSprite>,
}

#[derive(Debug, Clone)]
pub struct AtlasGpuAnimationSprite {
    pub id: String,
    pub destination: AtlasRect,
    pub content_width: u32,
    pub content_height: u32,
    pub animation: SpriteAnimation,
    pub frames: Vec<AtlasGpuAnimationFrame>,
}

#[derive(Debug, Clone)]
pub struct AtlasGpuAnimationFrame {
    pub index: u32,
    pub mips: Vec<SpriteMipLevel>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpriteMipLevel {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpriteAnimation {
    pub frame_count: u32,
    pub default_frame_time: u32,
    pub interpolate: bool,
    pub frames: Vec<SpriteAnimationFrame>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpriteAnimationFrame {
    pub index: u32,
    pub time: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpriteAnimationFrameTick {
    pub frame_index: u32,
    pub next_frame_index: u32,
    pub frame_progress: f32,
}

/// Precomputed cumulative frame-end schedule for `O(log N)` random-access tick
/// lookups and `O(1)` sequential single-tick stepping (matching Vanilla
/// `SpriteContents.java:330-359`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpriteAnimationSchedule {
    pub interpolate: bool,
    frames: Vec<SpriteAnimationFrame>,
    cumulative_ends: Vec<u64>,
}

/// Cursor tracking the active frame position and elapsed sub-frame ticks inside
/// a [`SpriteAnimationSchedule`], matching Vanilla `SpriteContents.AnimationState`
/// (`SpriteContents.java:330-359`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpriteAnimationCursor {
    tick: u64,
    frame_pos: usize,
    sub_frame: u32,
}

impl SpriteAnimationCursor {
    pub const fn tick(self) -> u64 {
        self.tick
    }
}

impl SpriteAnimationSchedule {
    pub fn from_animation(animation: &SpriteAnimation) -> Option<Self> {
        if animation.frames.is_empty() {
            return None;
        }
        let mut cumulative_ends = Vec::with_capacity(animation.frames.len());
        let mut total = 0u64;
        for frame in &animation.frames {
            total = total.checked_add(u64::from(frame.time))?;
            cumulative_ends.push(total);
        }
        if total == 0 {
            return None;
        }
        Some(Self {
            interpolate: animation.interpolate,
            frames: animation.frames.clone(),
            cumulative_ends,
        })
    }

    pub fn total_duration(&self) -> u64 {
        *self
            .cumulative_ends
            .last()
            .expect("validated non-empty animation schedule")
    }

    pub fn cursor_at_tick(&self, tick: u64) -> SpriteAnimationCursor {
        let remaining = tick % self.total_duration();
        let frame_pos = self
            .cumulative_ends
            .partition_point(|&end| end <= remaining);
        let start = frame_pos
            .checked_sub(1)
            .map_or(0, |prev| self.cumulative_ends[prev]);
        let sub_frame = (remaining - start) as u32;
        SpriteAnimationCursor {
            tick,
            frame_pos,
            sub_frame,
        }
    }

    pub fn frame_index(&self, cursor: SpriteAnimationCursor) -> u32 {
        self.frames[cursor.frame_pos].index
    }

    pub fn tick_state(&self, cursor: SpriteAnimationCursor) -> SpriteAnimationFrameTick {
        let frame = self.frames[cursor.frame_pos];
        let next = self.frames[(cursor.frame_pos + 1) % self.frames.len()].index;
        SpriteAnimationFrameTick {
            frame_index: frame.index,
            next_frame_index: next,
            frame_progress: cursor.sub_frame as f32 / frame.time as f32,
        }
    }

    pub fn step_cursor(
        &self,
        cursor: &mut SpriteAnimationCursor,
        target_tick: u64,
    ) -> SpriteAnimationFrameTick {
        if target_tick != cursor.tick {
            if cursor.tick.checked_add(1) == Some(target_tick) {
                cursor.tick = target_tick;
                cursor.sub_frame = cursor.sub_frame.saturating_add(1);
                while cursor.sub_frame >= self.frames[cursor.frame_pos].time {
                    cursor.frame_pos = (cursor.frame_pos + 1) % self.frames.len();
                    cursor.sub_frame = 0;
                    if self.frames[cursor.frame_pos].time > 0 {
                        break;
                    }
                }
            } else {
                *cursor = self.cursor_at_tick(target_tick);
            }
        }
        self.tick_state(*cursor)
    }

    pub fn frame_index_at_tick(&self, tick: u64) -> u32 {
        self.frame_index(self.cursor_at_tick(tick))
    }

    pub fn frame_at_tick(&self, tick: u64) -> SpriteAnimationFrameTick {
        self.tick_state(self.cursor_at_tick(tick))
    }
}

impl SpriteAnimation {
    pub fn compile_schedule(&self) -> Option<SpriteAnimationSchedule> {
        SpriteAnimationSchedule::from_animation(self)
    }

    pub fn frame_index_at_tick(&self, tick: u64) -> Option<u32> {
        self.frame_at_tick(tick).map(|frame| frame.frame_index)
    }

    pub fn frame_at_tick(&self, tick: u64) -> Option<SpriteAnimationFrameTick> {
        if self.frames.is_empty() {
            return None;
        }
        let total_duration = self.frames.iter().try_fold(0u64, |total, frame| {
            total.checked_add(u64::from(frame.time))
        })?;
        if total_duration == 0 {
            return None;
        }

        let mut remaining = tick % total_duration;
        for (position, frame) in self.frames.iter().enumerate() {
            let duration = u64::from(frame.time);
            if remaining < duration {
                let next = self.frames[(position + 1) % self.frames.len()].index;
                return Some(SpriteAnimationFrameTick {
                    frame_index: frame.index,
                    next_frame_index: next,
                    frame_progress: remaining as f32 / duration as f32,
                });
            }
            remaining -= duration;
        }
        self.frames.last().map(|frame| SpriteAnimationFrameTick {
            frame_index: frame.index,
            next_frame_index: self.frames[0].index,
            frame_progress: 0.0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compiled_schedule_matches_direct_lookup_across_steps_wraps_and_jumps() {
        let animation = SpriteAnimation {
            frame_count: 4,
            default_frame_time: 1,
            interpolate: true,
            frames: vec![
                SpriteAnimationFrame { index: 0, time: 1 },
                SpriteAnimationFrame { index: 2, time: 3 },
                SpriteAnimationFrame { index: 1, time: 2 },
                SpriteAnimationFrame { index: 3, time: 5 },
            ],
        };
        let schedule = animation.compile_schedule().expect("valid schedule");
        assert_eq!(schedule.total_duration(), 11);

        let mut cursor = schedule.cursor_at_tick(0);
        for tick in 0..40 {
            let expected = animation.frame_at_tick(tick).unwrap();
            assert_eq!(schedule.frame_at_tick(tick), expected);
            assert_eq!(schedule.frame_index_at_tick(tick), expected.frame_index);
            assert_eq!(schedule.step_cursor(&mut cursor, tick), expected);
        }

        // Non-sequential time jumps and replays stay exact.
        for jump in [1_000_003u64, 5, 0, 10, 11, 21, 7] {
            let expected = animation.frame_at_tick(jump).unwrap();
            assert_eq!(schedule.step_cursor(&mut cursor, jump), expected);
            assert_eq!(
                schedule.step_cursor(&mut cursor, jump + 1),
                animation.frame_at_tick(jump + 1).unwrap()
            );
        }
    }

    #[test]
    fn compiled_schedule_skips_zero_duration_frames_like_direct_lookup() {
        let animation = SpriteAnimation {
            frame_count: 3,
            default_frame_time: 1,
            interpolate: false,
            frames: vec![
                SpriteAnimationFrame { index: 0, time: 2 },
                SpriteAnimationFrame { index: 1, time: 0 },
                SpriteAnimationFrame { index: 2, time: 1 },
            ],
        };
        let schedule = animation.compile_schedule().expect("valid schedule");
        let mut cursor = schedule.cursor_at_tick(0);
        for tick in 0..10 {
            assert_eq!(
                schedule.step_cursor(&mut cursor, tick),
                animation.frame_at_tick(tick).unwrap()
            );
        }
    }
}
