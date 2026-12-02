use bbb_protocol::entity_types::{
    VANILLA_ENTITY_TYPE_BLOCK_DISPLAY_ID, VANILLA_ENTITY_TYPE_ITEM_DISPLAY_ID,
    VANILLA_ENTITY_TYPE_TEXT_DISPLAY_ID,
};
use bbb_protocol::packets::{EntityDataValue, EntityDataValueKind, ItemStackSummary};
use bbb_protocol::RichTextComponent;

use super::record::{EntityIdentity, EntityMetadata, EntityTransform};
use super::schema::{
    vanilla_entity_metadata_accessor_for_entity_type, vanilla_entity_metadata_entity_accessors,
};
use super::EntityVec3;
use crate::TerrainLight;

const DEFAULT_TRANSLATION: [f32; 3] = [0.0; 3];
const DEFAULT_SCALE: [f32; 3] = [1.0; 3];
const DEFAULT_ROTATION: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
const DEFAULT_VIEW_RANGE: f32 = 1.0;
const DEFAULT_SHADOW_RADIUS: f32 = 0.0;
const DEFAULT_SHADOW_STRENGTH: f32 = 1.0;
const DEFAULT_CULLING_WIDTH: f32 = 0.0;
const DEFAULT_CULLING_HEIGHT: f32 = 0.0;
const DEFAULT_BRIGHTNESS_OVERRIDE: i32 = -1;
const DEFAULT_GLOW_COLOR_OVERRIDE: i32 = -1;
const DEFAULT_TEXT_LINE_WIDTH: i32 = 200;
const DEFAULT_TEXT_BACKGROUND_COLOR: i32 = 1_073_741_824;
const DEFAULT_TEXT_OPACITY: i8 = -1;
const DEFAULT_TEXT_FLAGS: i8 = 0;

/// Client-side display interpolation state (`Display.java:98-184, 363-374, 408-431`).
/// Tracks the previous and target transformation/shadow/text states alongside the
/// synchronized start client tick and interpolation duration.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct EntityDisplayInterpolation {
    tick_count: i64,
    interpolation_start_client_tick: i64,
    interpolation_duration: i32,
    update_start_tick: bool,
    update_interpolation_duration: bool,
    update_render_state: bool,
    has_render_state: bool,
    previous_transformation: DisplayTransformation,
    target_transformation: DisplayTransformation,
    previous_shadow_radius: f32,
    target_shadow_radius: f32,
    previous_shadow_strength: f32,
    target_shadow_strength: f32,
    previous_text_opacity: i8,
    target_text_opacity: i8,
    previous_background_color: i32,
    target_background_color: i32,
}

impl Default for EntityDisplayInterpolation {
    fn default() -> Self {
        Self {
            tick_count: 0,
            // Vanilla `Display.java:98`: `interpolationStartClientTick = Integer.MIN_VALUE`.
            interpolation_start_client_tick: i64::from(i32::MIN),
            interpolation_duration: 0,
            update_start_tick: false,
            update_interpolation_duration: false,
            update_render_state: false,
            has_render_state: false,
            previous_transformation: DisplayTransformation::default(),
            target_transformation: DisplayTransformation::default(),
            previous_shadow_radius: DEFAULT_SHADOW_RADIUS,
            target_shadow_radius: DEFAULT_SHADOW_RADIUS,
            previous_shadow_strength: DEFAULT_SHADOW_STRENGTH,
            target_shadow_strength: DEFAULT_SHADOW_STRENGTH,
            previous_text_opacity: DEFAULT_TEXT_OPACITY,
            target_text_opacity: DEFAULT_TEXT_OPACITY,
            previous_background_color: DEFAULT_TEXT_BACKGROUND_COLOR,
            target_background_color: DEFAULT_TEXT_BACKGROUND_COLOR,
        }
    }
}

impl EntityDisplayInterpolation {
    /// Vanilla `Display.onSyncedDataUpdated` (`Display.java:116-137`, `:575-580`, `:703-708`).
    pub(crate) fn on_synced_data_updated(
        &mut self,
        entity_type_id: i32,
        updated_values: &[EntityDataValue],
    ) {
        let start_delta_id = accessor_id(
            entity_type_id,
            "DATA_TRANSFORMATION_INTERPOLATION_START_DELTA_TICKS_ID",
        );
        let duration_id = accessor_id(
            entity_type_id,
            "DATA_TRANSFORMATION_INTERPOLATION_DURATION_ID",
        );
        let render_state_ids = [
            accessor_id(entity_type_id, "DATA_TRANSLATION_ID"),
            accessor_id(entity_type_id, "DATA_SCALE_ID"),
            accessor_id(entity_type_id, "DATA_LEFT_ROTATION_ID"),
            accessor_id(entity_type_id, "DATA_RIGHT_ROTATION_ID"),
            accessor_id(entity_type_id, "DATA_BILLBOARD_RENDER_CONSTRAINTS_ID"),
            accessor_id(entity_type_id, "DATA_BRIGHTNESS_OVERRIDE_ID"),
            accessor_id(entity_type_id, "DATA_SHADOW_RADIUS_ID"),
            accessor_id(entity_type_id, "DATA_SHADOW_STRENGTH_ID"),
            accessor_id(entity_type_id, "DATA_BLOCK_STATE_ID"),
            accessor_id(entity_type_id, "DATA_ITEM_STACK_ID"),
            accessor_id(entity_type_id, "DATA_ITEM_DISPLAY_ID"),
            accessor_id(entity_type_id, "DATA_TEXT_ID"),
            accessor_id(entity_type_id, "DATA_LINE_WIDTH_ID"),
            accessor_id(entity_type_id, "DATA_BACKGROUND_COLOR_ID"),
            accessor_id(entity_type_id, "DATA_TEXT_OPACITY_ID"),
            accessor_id(entity_type_id, "DATA_STYLE_FLAGS_ID"),
        ];

        for value in updated_values {
            if start_delta_id == Some(value.data_id) {
                self.update_start_tick = true;
            }
            if duration_id == Some(value.data_id) {
                self.update_interpolation_duration = true;
            }
            if render_state_ids.contains(&Some(value.data_id)) {
                self.update_render_state = true;
            }
        }
    }

    /// Vanilla `ClientLevel.tickNonPassenger` (`ClientLevel.java:347`) + `Display.tick`
    /// (`Display.java:159-181`, `:408-431`, `:808-842`).
    pub(crate) fn advance_tick(&mut self, entity_type_id: i32, data_values: &[EntityDataValue]) {
        self.tick_count = self.tick_count.saturating_add(1);
        // Sample the previous transition's progress before overwriting start tick / duration,
        // matching Vanilla's `this.lastProgress` captured prior to `tick()`.
        let previous_progress = self.calculate_progress(0.0);

        if self.update_start_tick {
            self.update_start_tick = false;
            let start_delta = metadata_int(
                entity_type_id,
                data_values,
                "DATA_TRANSFORMATION_INTERPOLATION_START_DELTA_TICKS_ID",
                0,
            );
            self.interpolation_start_client_tick =
                self.tick_count.saturating_add(i64::from(start_delta));
        }

        if self.update_interpolation_duration {
            self.update_interpolation_duration = false;
            self.interpolation_duration = metadata_int(
                entity_type_id,
                data_values,
                "DATA_TRANSFORMATION_INTERPOLATION_DURATION_ID",
                0,
            );
        }

        if self.update_render_state {
            self.update_render_state = false;
            let next_transformation = metadata_transformation(entity_type_id, data_values);
            let next_shadow_radius = metadata_float(
                entity_type_id,
                data_values,
                "DATA_SHADOW_RADIUS_ID",
                DEFAULT_SHADOW_RADIUS,
            );
            let next_shadow_strength = metadata_float(
                entity_type_id,
                data_values,
                "DATA_SHADOW_STRENGTH_ID",
                DEFAULT_SHADOW_STRENGTH,
            );
            let next_text_opacity = if entity_type_id == VANILLA_ENTITY_TYPE_TEXT_DISPLAY_ID {
                metadata_byte(
                    entity_type_id,
                    data_values,
                    "DATA_TEXT_OPACITY_ID",
                    DEFAULT_TEXT_OPACITY,
                )
            } else {
                DEFAULT_TEXT_OPACITY
            };
            let next_background_color = if entity_type_id == VANILLA_ENTITY_TYPE_TEXT_DISPLAY_ID {
                metadata_int(
                    entity_type_id,
                    data_values,
                    "DATA_BACKGROUND_COLOR_ID",
                    DEFAULT_TEXT_BACKGROUND_COLOR,
                )
            } else {
                DEFAULT_TEXT_BACKGROUND_COLOR
            };

            let should_interpolate = self.interpolation_duration != 0;
            if should_interpolate && self.has_render_state {
                self.previous_transformation = self.sample_transformation(previous_progress);
                self.target_transformation = next_transformation;
                self.previous_shadow_radius = lerp_f32(
                    previous_progress,
                    self.previous_shadow_radius,
                    self.target_shadow_radius,
                );
                self.target_shadow_radius = next_shadow_radius;
                self.previous_shadow_strength = lerp_f32(
                    previous_progress,
                    self.previous_shadow_strength,
                    self.target_shadow_strength,
                );
                self.target_shadow_strength = next_shadow_strength;
                self.previous_text_opacity = lerp_i8(
                    previous_progress,
                    self.previous_text_opacity,
                    self.target_text_opacity,
                );
                self.target_text_opacity = next_text_opacity;
                self.previous_background_color = srgb_lerp_argb(
                    previous_progress,
                    self.previous_background_color,
                    self.target_background_color,
                );
                self.target_background_color = next_background_color;
            } else {
                self.previous_transformation = next_transformation;
                self.target_transformation = next_transformation;
                self.previous_shadow_radius = next_shadow_radius;
                self.target_shadow_radius = next_shadow_radius;
                self.previous_shadow_strength = next_shadow_strength;
                self.target_shadow_strength = next_shadow_strength;
                self.previous_text_opacity = next_text_opacity;
                self.target_text_opacity = next_text_opacity;
                self.previous_background_color = next_background_color;
                self.target_background_color = next_background_color;
                self.has_render_state = true;
            }
        }
    }

    /// Vanilla `Display.calculateInterpolationProgress` (`Display.java:363-374`).
    pub(crate) fn calculate_progress(&self, partial_ticks: f32) -> f32 {
        let duration = self.interpolation_duration;
        if duration <= 0 {
            return 1.0;
        }
        let ticks_since_update = (self.tick_count - self.interpolation_start_client_tick) as f32;
        let partial_ticks_since_last_update = ticks_since_update + partial_ticks;
        (partial_ticks_since_last_update / duration as f32).clamp(0.0, 1.0)
    }

    /// Vanilla `Display.TransformationInterpolator.get` (`Display.java:897-901`) and
    /// `Transformation.slerp` (`Transformation.java:167-174`).
    pub(crate) fn sample_transformation(&self, progress: f32) -> DisplayTransformation {
        if progress >= 1.0 {
            return self.target_transformation;
        }
        if progress <= 0.0 {
            return self.previous_transformation;
        }
        DisplayTransformation {
            translation: lerp_vec3(
                progress,
                self.previous_transformation.translation,
                self.target_transformation.translation,
            ),
            left_rotation: slerp_quaternion(
                self.previous_transformation.left_rotation,
                self.target_transformation.left_rotation,
                progress,
            ),
            scale: lerp_vec3(
                progress,
                self.previous_transformation.scale,
                self.target_transformation.scale,
            ),
            right_rotation: slerp_quaternion(
                self.previous_transformation.right_rotation,
                self.target_transformation.right_rotation,
                progress,
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayBillboardConstraints {
    Fixed,
    Vertical,
    Horizontal,
    Center,
}

impl DisplayBillboardConstraints {
    fn from_vanilla_id(id: i8) -> Self {
        match id {
            1 => Self::Vertical,
            2 => Self::Horizontal,
            3 => Self::Center,
            // `ByIdMap.OutOfBoundsStrategy.ZERO` also maps every invalid id to
            // the first enum constant.
            _ => Self::Fixed,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayItemContext {
    None,
    ThirdPersonLeftHand,
    ThirdPersonRightHand,
    FirstPersonLeftHand,
    FirstPersonRightHand,
    Head,
    Gui,
    Ground,
    Fixed,
    OnShelf,
}

impl DisplayItemContext {
    fn from_vanilla_id(id: i8) -> Self {
        match id {
            1 => Self::ThirdPersonLeftHand,
            2 => Self::ThirdPersonRightHand,
            3 => Self::FirstPersonLeftHand,
            4 => Self::FirstPersonRightHand,
            5 => Self::Head,
            6 => Self::Gui,
            7 => Self::Ground,
            8 => Self::Fixed,
            9 => Self::OnShelf,
            // `ItemDisplayContext.BY_ID` has the same ZERO fallback.
            _ => Self::None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayTransformation {
    pub translation: [f32; 3],
    pub left_rotation: [f32; 4],
    pub scale: [f32; 3],
    pub right_rotation: [f32; 4],
}

impl Default for DisplayTransformation {
    fn default() -> Self {
        Self {
            translation: DEFAULT_TRANSLATION,
            left_rotation: DEFAULT_ROTATION,
            scale: DEFAULT_SCALE,
            right_rotation: DEFAULT_ROTATION,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayEntityCullingState {
    pub view_range: f32,
    pub width: f32,
    pub height: f32,
}

impl DisplayEntityCullingState {
    pub fn affected_by_culling(self) -> bool {
        self.width != 0.0 && self.height != 0.0
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum DisplayEntityRenderContent {
    Block {
        block_state_id: i32,
    },
    Item {
        stack: ItemStackSummary,
        context: DisplayItemContext,
    },
    Text {
        text: Option<RichTextComponent>,
        line_width: i32,
        background_color: i32,
        text_opacity: i8,
        flags: i8,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct DisplayEntityRenderSourceState {
    pub entity_id: i32,
    pub entity_type_id: i32,
    pub position: EntityVec3,
    pub y_rot: f32,
    pub x_rot: f32,
    pub transformation: DisplayTransformation,
    pub billboard: DisplayBillboardConstraints,
    pub brightness_override: i32,
    pub shadow_radius: f32,
    pub shadow_strength: f32,
    pub glow_color_override: i32,
    pub appears_glowing: bool,
    pub light: TerrainLight,
    pub content: DisplayEntityRenderContent,
}

impl DisplayEntityRenderSourceState {
    pub fn light_coords(&self) -> u32 {
        if self.brightness_override != DEFAULT_BRIGHTNESS_OVERRIDE {
            self.brightness_override as u32
        } else {
            (u32::from(self.light.block.min(15)) << 4) | (u32::from(self.light.sky.min(15)) << 20)
        }
    }
}

pub(crate) fn display_entity_culling_state(
    entity_type_id: i32,
    data_values: &[EntityDataValue],
) -> Option<DisplayEntityCullingState> {
    is_display_entity_type(entity_type_id).then(|| DisplayEntityCullingState {
        view_range: metadata_float(
            entity_type_id,
            data_values,
            "DATA_VIEW_RANGE_ID",
            DEFAULT_VIEW_RANGE,
        ),
        width: metadata_float(
            entity_type_id,
            data_values,
            "DATA_WIDTH_ID",
            DEFAULT_CULLING_WIDTH,
        ),
        height: metadata_float(
            entity_type_id,
            data_values,
            "DATA_HEIGHT_ID",
            DEFAULT_CULLING_HEIGHT,
        ),
    })
}

pub(crate) fn display_entity_render_source(
    identity: &EntityIdentity,
    transform: EntityTransform,
    metadata: &EntityMetadata,
    interpolation: Option<&EntityDisplayInterpolation>,
    partial_ticks: f32,
) -> Option<DisplayEntityRenderSourceState> {
    let entity_type_id = identity.entity_type_id;
    if !is_display_entity_type(entity_type_id) {
        return None;
    }
    let data_values = &metadata.data_values;
    let entity_accessors = vanilla_entity_metadata_entity_accessors()?;
    let shared_flags = metadata_byte(
        entity_type_id,
        data_values,
        "DATA_SHARED_FLAGS_ID",
        entity_accessors.shared_flags_default,
    );
    let active_interp = interpolation.filter(|interp| interp.has_render_state);
    let progress = active_interp.map(|interp| interp.calculate_progress(partial_ticks));
    let content = match entity_type_id {
        VANILLA_ENTITY_TYPE_BLOCK_DISPLAY_ID => DisplayEntityRenderContent::Block {
            block_state_id: metadata_block_state(
                entity_type_id,
                data_values,
                "DATA_BLOCK_STATE_ID",
                crate::vanilla_air_block_state_id(),
            ),
        },
        VANILLA_ENTITY_TYPE_ITEM_DISPLAY_ID => DisplayEntityRenderContent::Item {
            stack: metadata_item_stack(entity_type_id, data_values, "DATA_ITEM_STACK_ID")
                .cloned()
                .unwrap_or_else(ItemStackSummary::empty),
            context: DisplayItemContext::from_vanilla_id(metadata_byte(
                entity_type_id,
                data_values,
                "DATA_ITEM_DISPLAY_ID",
                0,
            )),
        },
        VANILLA_ENTITY_TYPE_TEXT_DISPLAY_ID => {
            let (background_color, text_opacity) = match (active_interp, progress) {
                (Some(interp), Some(progress)) => (
                    srgb_lerp_argb(
                        progress,
                        interp.previous_background_color,
                        interp.target_background_color,
                    ),
                    lerp_i8(
                        progress,
                        interp.previous_text_opacity,
                        interp.target_text_opacity,
                    ),
                ),
                _ => (
                    metadata_int(
                        entity_type_id,
                        data_values,
                        "DATA_BACKGROUND_COLOR_ID",
                        DEFAULT_TEXT_BACKGROUND_COLOR,
                    ),
                    metadata_byte(
                        entity_type_id,
                        data_values,
                        "DATA_TEXT_OPACITY_ID",
                        DEFAULT_TEXT_OPACITY,
                    ),
                ),
            };
            DisplayEntityRenderContent::Text {
                text: metadata_component(entity_type_id, data_values, "DATA_TEXT_ID").cloned(),
                line_width: metadata_int(
                    entity_type_id,
                    data_values,
                    "DATA_LINE_WIDTH_ID",
                    DEFAULT_TEXT_LINE_WIDTH,
                ),
                background_color,
                text_opacity,
                flags: metadata_byte(
                    entity_type_id,
                    data_values,
                    "DATA_STYLE_FLAGS_ID",
                    DEFAULT_TEXT_FLAGS,
                ),
            }
        }
        _ => return None,
    };
    let (transformation, shadow_radius, shadow_strength) = match (active_interp, progress) {
        (Some(interp), Some(progress)) => (
            interp.sample_transformation(progress),
            lerp_f32(
                progress,
                interp.previous_shadow_radius,
                interp.target_shadow_radius,
            ),
            lerp_f32(
                progress,
                interp.previous_shadow_strength,
                interp.target_shadow_strength,
            ),
        ),
        _ => (
            metadata_transformation(entity_type_id, data_values),
            metadata_float(
                entity_type_id,
                data_values,
                "DATA_SHADOW_RADIUS_ID",
                DEFAULT_SHADOW_RADIUS,
            ),
            metadata_float(
                entity_type_id,
                data_values,
                "DATA_SHADOW_STRENGTH_ID",
                DEFAULT_SHADOW_STRENGTH,
            ),
        ),
    };
    Some(DisplayEntityRenderSourceState {
        entity_id: identity.id,
        entity_type_id,
        position: transform.render_position(partial_ticks),
        y_rot: transform.render_y_rot(partial_ticks),
        x_rot: transform.render_x_rot(partial_ticks),
        transformation,
        billboard: DisplayBillboardConstraints::from_vanilla_id(metadata_byte(
            entity_type_id,
            data_values,
            "DATA_BILLBOARD_RENDER_CONSTRAINTS_ID",
            0,
        )),
        brightness_override: metadata_int(
            entity_type_id,
            data_values,
            "DATA_BRIGHTNESS_OVERRIDE_ID",
            DEFAULT_BRIGHTNESS_OVERRIDE,
        ),
        shadow_radius,
        shadow_strength,
        glow_color_override: metadata_int(
            entity_type_id,
            data_values,
            "DATA_GLOW_COLOR_OVERRIDE_ID",
            DEFAULT_GLOW_COLOR_OVERRIDE,
        ),
        appears_glowing: shared_flags & entity_accessors.glowing_mask != 0,
        light: TerrainLight::FULL_BRIGHT,
        content,
    })
}

pub(crate) fn is_display_entity_type(entity_type_id: i32) -> bool {
    matches!(
        entity_type_id,
        VANILLA_ENTITY_TYPE_BLOCK_DISPLAY_ID
            | VANILLA_ENTITY_TYPE_ITEM_DISPLAY_ID
            | VANILLA_ENTITY_TYPE_TEXT_DISPLAY_ID
    )
}

fn accessor_id(entity_type_id: i32, java_name: &str) -> Option<u8> {
    vanilla_entity_metadata_accessor_for_entity_type(entity_type_id, java_name)
        .map(|accessor| accessor.data_id)
}

fn metadata_transformation(
    entity_type_id: i32,
    data_values: &[EntityDataValue],
) -> DisplayTransformation {
    DisplayTransformation {
        translation: metadata_vector3(
            entity_type_id,
            data_values,
            "DATA_TRANSLATION_ID",
            DEFAULT_TRANSLATION,
        ),
        left_rotation: metadata_quaternion(
            entity_type_id,
            data_values,
            "DATA_LEFT_ROTATION_ID",
            DEFAULT_ROTATION,
        ),
        scale: metadata_vector3(entity_type_id, data_values, "DATA_SCALE_ID", DEFAULT_SCALE),
        right_rotation: metadata_quaternion(
            entity_type_id,
            data_values,
            "DATA_RIGHT_ROTATION_ID",
            DEFAULT_ROTATION,
        ),
    }
}

fn lerp_f32(alpha: f32, from: f32, to: f32) -> f32 {
    from + (to - from) * alpha
}

fn lerp_vec3(alpha: f32, from: [f32; 3], to: [f32; 3]) -> [f32; 3] {
    [
        lerp_f32(alpha, from[0], to[0]),
        lerp_f32(alpha, from[1], to[1]),
        lerp_f32(alpha, from[2], to[2]),
    ]
}

fn lerp_int(alpha: f32, from: i32, to: i32) -> i32 {
    from + (alpha * (to - from) as f32).floor() as i32
}

fn lerp_i8(alpha: f32, from: i8, to: i8) -> i8 {
    lerp_int(alpha, i32::from(from), i32::from(to)) as i8
}

fn srgb_lerp_argb(alpha: f32, from: i32, to: i32) -> i32 {
    let from = from as u32;
    let to = to as u32;
    let a = lerp_int(
        alpha,
        ((from >> 24) & 0xFF) as i32,
        ((to >> 24) & 0xFF) as i32,
    )
    .clamp(0, 255) as u32;
    let r = lerp_int(
        alpha,
        ((from >> 16) & 0xFF) as i32,
        ((to >> 16) & 0xFF) as i32,
    )
    .clamp(0, 255) as u32;
    let g = lerp_int(
        alpha,
        ((from >> 8) & 0xFF) as i32,
        ((to >> 8) & 0xFF) as i32,
    )
    .clamp(0, 255) as u32;
    let b = lerp_int(alpha, (from & 0xFF) as i32, (to & 0xFF) as i32).clamp(0, 255) as u32;
    ((a << 24) | (r << 16) | (g << 8) | b) as i32
}

fn normalize_quaternion(q: [f32; 4]) -> [f32; 4] {
    let len_sq = q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3];
    if !len_sq.is_finite() || len_sq <= f32::EPSILON {
        return DEFAULT_ROTATION;
    }
    let inv = len_sq.sqrt().recip();
    [q[0] * inv, q[1] * inv, q[2] * inv, q[3] * inv]
}

fn slerp_quaternion(from: [f32; 4], to: [f32; 4], alpha: f32) -> [f32; 4] {
    let a = normalize_quaternion(from);
    let mut b = normalize_quaternion(to);
    let mut dot = a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3];
    if dot < 0.0 {
        dot = -dot;
        b = [-b[0], -b[1], -b[2], -b[3]];
    }
    let (scale0, scale1) = if dot > 0.9995 {
        (1.0 - alpha, alpha)
    } else {
        let theta = dot.clamp(-1.0, 1.0).acos();
        let sin_theta = theta.sin();
        (
            ((1.0 - alpha) * theta).sin() / sin_theta,
            (alpha * theta).sin() / sin_theta,
        )
    };
    normalize_quaternion([
        a[0] * scale0 + b[0] * scale1,
        a[1] * scale0 + b[1] * scale1,
        a[2] * scale0 + b[2] * scale1,
        a[3] * scale0 + b[3] * scale1,
    ])
}

fn metadata_value<'a>(
    entity_type_id: i32,
    data_values: &'a [EntityDataValue],
    java_name: &str,
) -> Option<&'a EntityDataValueKind> {
    let data_id =
        vanilla_entity_metadata_accessor_for_entity_type(entity_type_id, java_name)?.data_id;
    super::entity_data::entity_data_value(data_values, data_id)
}

fn metadata_byte(
    entity_type_id: i32,
    data_values: &[EntityDataValue],
    java_name: &str,
    default: i8,
) -> i8 {
    match metadata_value(entity_type_id, data_values, java_name) {
        Some(EntityDataValueKind::Byte(value)) => *value,
        _ => default,
    }
}

fn metadata_int(
    entity_type_id: i32,
    data_values: &[EntityDataValue],
    java_name: &str,
    default: i32,
) -> i32 {
    match metadata_value(entity_type_id, data_values, java_name) {
        Some(EntityDataValueKind::Int(value)) => *value,
        _ => default,
    }
}

fn metadata_float(
    entity_type_id: i32,
    data_values: &[EntityDataValue],
    java_name: &str,
    default: f32,
) -> f32 {
    match metadata_value(entity_type_id, data_values, java_name) {
        Some(EntityDataValueKind::Float(value)) => *value,
        _ => default,
    }
}

fn metadata_vector3(
    entity_type_id: i32,
    data_values: &[EntityDataValue],
    java_name: &str,
    default: [f32; 3],
) -> [f32; 3] {
    match metadata_value(entity_type_id, data_values, java_name) {
        Some(EntityDataValueKind::Vector3f { x, y, z }) => [*x, *y, *z],
        _ => default,
    }
}

fn metadata_quaternion(
    entity_type_id: i32,
    data_values: &[EntityDataValue],
    java_name: &str,
    default: [f32; 4],
) -> [f32; 4] {
    match metadata_value(entity_type_id, data_values, java_name) {
        Some(EntityDataValueKind::Quaternionf { x, y, z, w }) => [*x, *y, *z, *w],
        _ => default,
    }
}

fn metadata_block_state(
    entity_type_id: i32,
    data_values: &[EntityDataValue],
    java_name: &str,
    default: i32,
) -> i32 {
    match metadata_value(entity_type_id, data_values, java_name) {
        Some(EntityDataValueKind::BlockState(value)) => *value,
        _ => default,
    }
}

fn metadata_item_stack<'a>(
    entity_type_id: i32,
    data_values: &'a [EntityDataValue],
    java_name: &str,
) -> Option<&'a ItemStackSummary> {
    match metadata_value(entity_type_id, data_values, java_name) {
        Some(EntityDataValueKind::ItemStack(value)) => Some(value),
        _ => None,
    }
}

fn metadata_component<'a>(
    entity_type_id: i32,
    data_values: &'a [EntityDataValue],
    java_name: &str,
) -> Option<&'a RichTextComponent> {
    match metadata_value(entity_type_id, data_values, java_name) {
        Some(EntityDataValueKind::Component(value)) => Some(value),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use bbb_protocol::entity_data_serializers::{
        VANILLA_ENTITY_DATA_SERIALIZER_BLOCK_STATE_ID, VANILLA_ENTITY_DATA_SERIALIZER_BYTE_ID,
        VANILLA_ENTITY_DATA_SERIALIZER_COMPONENT_ID, VANILLA_ENTITY_DATA_SERIALIZER_FLOAT_ID,
        VANILLA_ENTITY_DATA_SERIALIZER_INT_ID, VANILLA_ENTITY_DATA_SERIALIZER_ITEM_STACK_ID,
        VANILLA_ENTITY_DATA_SERIALIZER_QUATERNION_ID, VANILLA_ENTITY_DATA_SERIALIZER_VECTOR3_ID,
    };
    use uuid::Uuid;

    use super::*;
    use crate::entities::record::EntityIncarnation;
    use crate::PublicationShared;

    fn value(
        entity_type_id: i32,
        java_name: &str,
        serializer_id: i32,
        value: EntityDataValueKind,
    ) -> EntityDataValue {
        let accessor = vanilla_entity_metadata_accessor_for_entity_type(entity_type_id, java_name)
            .expect("display accessor");
        assert_eq!(accessor.serializer_id, serializer_id);
        EntityDataValue {
            data_id: accessor.data_id,
            serializer_id,
            value,
        }
    }

    fn identity(entity_type_id: i32) -> EntityIdentity {
        EntityIdentity {
            id: 42,
            uuid: Uuid::nil(),
            entity_type_id,
            data: 0,
            incarnation: EntityIncarnation(1),
        }
    }

    fn transform() -> EntityTransform {
        EntityTransform {
            position: EntityVec3 {
                x: 5.0,
                y: 7.0,
                z: 11.0,
            },
            old_position: EntityVec3 {
                x: 3.0,
                y: 5.0,
                z: 9.0,
            },
            position_base: EntityVec3::default(),
            delta_movement: EntityVec3::default(),
            y_rot: 50.0,
            old_y_rot: 30.0,
            x_rot: 20.0,
            old_x_rot: 10.0,
            y_head_rot: 0.0,
            old_y_head_rot: 0.0,
            on_ground: None,
            interpolation: None,
        }
    }

    fn metadata(values: Vec<EntityDataValue>) -> EntityMetadata {
        EntityMetadata {
            data_values: PublicationShared::from(values),
            painting_variant_projection: PublicationShared::default(),
        }
    }

    #[test]
    fn display_defaults_match_vanilla_define_synched_data() {
        let block = display_entity_render_source(
            &identity(VANILLA_ENTITY_TYPE_BLOCK_DISPLAY_ID),
            transform(),
            &metadata(Vec::new()),
            None,
            0.5,
        )
        .expect("block display source");
        assert_eq!(
            block.position,
            EntityVec3 {
                x: 4.0,
                y: 6.0,
                z: 10.0
            }
        );
        assert_eq!(block.y_rot, 40.0);
        assert_eq!(block.x_rot, 15.0);
        assert_eq!(block.transformation, DisplayTransformation::default());
        assert_eq!(block.billboard, DisplayBillboardConstraints::Fixed);
        assert_eq!(block.brightness_override, -1);
        assert_eq!(block.shadow_radius, 0.0);
        assert_eq!(block.shadow_strength, 1.0);
        assert_eq!(block.glow_color_override, -1);
        assert!(!block.appears_glowing);
        assert_eq!(
            block.content,
            DisplayEntityRenderContent::Block {
                block_state_id: crate::vanilla_air_block_state_id()
            }
        );

        for entity_type_id in [
            VANILLA_ENTITY_TYPE_BLOCK_DISPLAY_ID,
            VANILLA_ENTITY_TYPE_ITEM_DISPLAY_ID,
            VANILLA_ENTITY_TYPE_TEXT_DISPLAY_ID,
        ] {
            assert_eq!(
                display_entity_culling_state(entity_type_id, &[]),
                Some(DisplayEntityCullingState {
                    view_range: 1.0,
                    width: 0.0,
                    height: 0.0,
                })
            );
        }
    }

    #[test]
    fn display_common_metadata_projects_exact_current_render_state_and_culling() {
        let entity_type_id = VANILLA_ENTITY_TYPE_BLOCK_DISPLAY_ID;
        let values = vec![
            value(
                entity_type_id,
                "DATA_TRANSLATION_ID",
                VANILLA_ENTITY_DATA_SERIALIZER_VECTOR3_ID,
                EntityDataValueKind::Vector3f {
                    x: 1.0,
                    y: 2.0,
                    z: 3.0,
                },
            ),
            value(
                entity_type_id,
                "DATA_SCALE_ID",
                VANILLA_ENTITY_DATA_SERIALIZER_VECTOR3_ID,
                EntityDataValueKind::Vector3f {
                    x: 4.0,
                    y: 5.0,
                    z: 6.0,
                },
            ),
            value(
                entity_type_id,
                "DATA_LEFT_ROTATION_ID",
                VANILLA_ENTITY_DATA_SERIALIZER_QUATERNION_ID,
                EntityDataValueKind::Quaternionf {
                    x: 0.1,
                    y: 0.2,
                    z: 0.3,
                    w: 0.4,
                },
            ),
            value(
                entity_type_id,
                "DATA_RIGHT_ROTATION_ID",
                VANILLA_ENTITY_DATA_SERIALIZER_QUATERNION_ID,
                EntityDataValueKind::Quaternionf {
                    x: 0.5,
                    y: 0.6,
                    z: 0.7,
                    w: 0.8,
                },
            ),
            value(
                entity_type_id,
                "DATA_BILLBOARD_RENDER_CONSTRAINTS_ID",
                VANILLA_ENTITY_DATA_SERIALIZER_BYTE_ID,
                EntityDataValueKind::Byte(3),
            ),
            value(
                entity_type_id,
                "DATA_BRIGHTNESS_OVERRIDE_ID",
                VANILLA_ENTITY_DATA_SERIALIZER_INT_ID,
                EntityDataValueKind::Int((6 << 4) | (12 << 20)),
            ),
            value(
                entity_type_id,
                "DATA_VIEW_RANGE_ID",
                VANILLA_ENTITY_DATA_SERIALIZER_FLOAT_ID,
                EntityDataValueKind::Float(2.5),
            ),
            value(
                entity_type_id,
                "DATA_WIDTH_ID",
                VANILLA_ENTITY_DATA_SERIALIZER_FLOAT_ID,
                EntityDataValueKind::Float(3.0),
            ),
            value(
                entity_type_id,
                "DATA_HEIGHT_ID",
                VANILLA_ENTITY_DATA_SERIALIZER_FLOAT_ID,
                EntityDataValueKind::Float(4.0),
            ),
            value(
                entity_type_id,
                "DATA_BLOCK_STATE_ID",
                VANILLA_ENTITY_DATA_SERIALIZER_BLOCK_STATE_ID,
                EntityDataValueKind::BlockState(123),
            ),
        ];
        let source = display_entity_render_source(
            &identity(entity_type_id),
            transform(),
            &metadata(values.clone()),
            None,
            1.0,
        )
        .expect("block display source");
        assert_eq!(source.transformation.translation, [1.0, 2.0, 3.0]);
        assert_eq!(source.transformation.scale, [4.0, 5.0, 6.0]);
        assert_eq!(source.transformation.left_rotation, [0.1, 0.2, 0.3, 0.4]);
        assert_eq!(source.transformation.right_rotation, [0.5, 0.6, 0.7, 0.8]);
        assert_eq!(source.billboard, DisplayBillboardConstraints::Center);
        assert_eq!(source.light_coords(), (6 << 4) | (12 << 20));
        assert_eq!(
            source.content,
            DisplayEntityRenderContent::Block {
                block_state_id: 123
            }
        );
        let culling = display_entity_culling_state(entity_type_id, &values).unwrap();
        assert_eq!(culling.view_range, 2.5);
        assert_eq!(culling.width, 3.0);
        assert_eq!(culling.height, 4.0);
        assert!(culling.affected_by_culling());
    }

    #[test]
    fn item_and_text_display_substates_use_source_verified_ids_and_defaults() {
        let item_type = VANILLA_ENTITY_TYPE_ITEM_DISPLAY_ID;
        let stack = ItemStackSummary {
            item_id: Some(7),
            count: 2,
            component_patch: Default::default(),
        };
        let item_source = display_entity_render_source(
            &identity(item_type),
            transform(),
            &metadata(vec![
                value(
                    item_type,
                    "DATA_ITEM_STACK_ID",
                    VANILLA_ENTITY_DATA_SERIALIZER_ITEM_STACK_ID,
                    EntityDataValueKind::ItemStack(stack.clone()),
                ),
                value(
                    item_type,
                    "DATA_ITEM_DISPLAY_ID",
                    VANILLA_ENTITY_DATA_SERIALIZER_BYTE_ID,
                    EntityDataValueKind::Byte(9),
                ),
            ]),
            None,
            1.0,
        )
        .unwrap();
        assert_eq!(
            item_source.content,
            DisplayEntityRenderContent::Item {
                stack,
                context: DisplayItemContext::OnShelf,
            }
        );

        let text_type = VANILLA_ENTITY_TYPE_TEXT_DISPLAY_ID;
        let text = RichTextComponent::plain("display text");
        let text_source = display_entity_render_source(
            &identity(text_type),
            transform(),
            &metadata(vec![
                value(
                    text_type,
                    "DATA_TEXT_ID",
                    VANILLA_ENTITY_DATA_SERIALIZER_COMPONENT_ID,
                    EntityDataValueKind::Component(text.clone()),
                ),
                value(
                    text_type,
                    "DATA_LINE_WIDTH_ID",
                    VANILLA_ENTITY_DATA_SERIALIZER_INT_ID,
                    EntityDataValueKind::Int(64),
                ),
                value(
                    text_type,
                    "DATA_BACKGROUND_COLOR_ID",
                    VANILLA_ENTITY_DATA_SERIALIZER_INT_ID,
                    EntityDataValueKind::Int(0x4020_3040),
                ),
                value(
                    text_type,
                    "DATA_TEXT_OPACITY_ID",
                    VANILLA_ENTITY_DATA_SERIALIZER_BYTE_ID,
                    EntityDataValueKind::Byte(127),
                ),
                value(
                    text_type,
                    "DATA_STYLE_FLAGS_ID",
                    VANILLA_ENTITY_DATA_SERIALIZER_BYTE_ID,
                    EntityDataValueKind::Byte(0b1_1111),
                ),
            ]),
            None,
            1.0,
        )
        .unwrap();
        assert_eq!(
            text_source.content,
            DisplayEntityRenderContent::Text {
                text: Some(text),
                line_width: 64,
                background_color: 0x4020_3040,
                text_opacity: 127,
                flags: 0b1_1111,
            }
        );
    }

    #[test]
    fn display_entity_interpolates_transformation_with_start_delay_duration_and_retarget() {
        let mut world = crate::WorldStore::new();
        let entity_type_id = VANILLA_ENTITY_TYPE_BLOCK_DISPLAY_ID;
        world.apply_add_entity(bbb_protocol::packets::AddEntity {
            id: 50,
            uuid: uuid::Uuid::from_u128(50),
            entity_type_id,
            position: bbb_protocol::packets::Vec3d {
                x: 0.0,
                y: 64.0,
                z: 0.0,
            },
            delta_movement: bbb_protocol::packets::Vec3d::default(),
            x_rot: 0.0,
            y_rot: 0.0,
            y_head_rot: 0.0,
            data: 0,
        });
        assert!(
            world.apply_set_entity_data(bbb_protocol::packets::SetEntityData {
                id: 50,
                values: vec![
                    value(
                        entity_type_id,
                        "DATA_BLOCK_STATE_ID",
                        VANILLA_ENTITY_DATA_SERIALIZER_BLOCK_STATE_ID,
                        EntityDataValueKind::BlockState(1),
                    ),
                    value(
                        entity_type_id,
                        "DATA_TRANSLATION_ID",
                        VANILLA_ENTITY_DATA_SERIALIZER_VECTOR3_ID,
                        EntityDataValueKind::Vector3f {
                            x: 0.0,
                            y: 0.0,
                            z: 0.0,
                        },
                    ),
                ],
            })
        );
        world.advance_entity_client_animations(1);

        let sample = |world: &crate::WorldStore, partial_ticks: f32| {
            let candidates = world.entity_render_candidates_at_partial_tick(partial_ticks);
            let mut sources = Vec::new();
            world.fill_display_entity_render_sources_for_candidates_at_partial_tick(
                &candidates,
                partial_ticks,
                &mut sources,
            );
            sources.remove(0)
        };
        assert_eq!(
            sample(&world, 0.0).transformation.translation,
            [0.0, 0.0, 0.0]
        );

        // Configure a 2-tick start delay and 20-tick translation + 90 deg Y rotation.
        let half_90 = std::f32::consts::FRAC_PI_4;
        assert!(
            world.apply_set_entity_data(bbb_protocol::packets::SetEntityData {
                id: 50,
                values: vec![
                    value(
                        entity_type_id,
                        "DATA_TRANSFORMATION_INTERPOLATION_START_DELTA_TICKS_ID",
                        VANILLA_ENTITY_DATA_SERIALIZER_INT_ID,
                        EntityDataValueKind::Int(2),
                    ),
                    value(
                        entity_type_id,
                        "DATA_TRANSFORMATION_INTERPOLATION_DURATION_ID",
                        VANILLA_ENTITY_DATA_SERIALIZER_INT_ID,
                        EntityDataValueKind::Int(20),
                    ),
                    value(
                        entity_type_id,
                        "DATA_TRANSLATION_ID",
                        VANILLA_ENTITY_DATA_SERIALIZER_VECTOR3_ID,
                        EntityDataValueKind::Vector3f {
                            x: 10.0,
                            y: 0.0,
                            z: 0.0,
                        },
                    ),
                    value(
                        entity_type_id,
                        "DATA_SCALE_ID",
                        VANILLA_ENTITY_DATA_SERIALIZER_VECTOR3_ID,
                        EntityDataValueKind::Vector3f {
                            x: 3.0,
                            y: 3.0,
                            z: 3.0,
                        },
                    ),
                    value(
                        entity_type_id,
                        "DATA_LEFT_ROTATION_ID",
                        VANILLA_ENTITY_DATA_SERIALIZER_QUATERNION_ID,
                        EntityDataValueKind::Quaternionf {
                            x: 0.0,
                            y: half_90.sin(),
                            z: 0.0,
                            w: half_90.cos(),
                        },
                    ),
                ],
            })
        );
        // Before ticking, previously latched render state still holds at origin.
        assert_eq!(
            sample(&world, 0.5).transformation.translation,
            [0.0, 0.0, 0.0]
        );

        // Tick 2 arms start_tick = 2 + 2 = 4; during delay ticks 2..3 pose stays at origin.
        world.advance_entity_client_animations(1);
        assert_eq!(
            sample(&world, 0.5).transformation.translation,
            [0.0, 0.0, 0.0]
        );
        world.advance_entity_client_animations(1);
        assert_eq!(
            sample(&world, 0.5).transformation.translation,
            [0.0, 0.0, 0.0]
        );

        // Tick 4 begins interpolation; at tick 14 (10 ticks elapsed, partial 0.0) progress == 0.5.
        world.advance_entity_client_animations(11);
        let mid = sample(&world, 0.0);
        assert!((mid.transformation.translation[0] - 5.0).abs() < 1e-4);
        assert!((mid.transformation.scale[0] - 2.0).abs() < 1e-4);
        let half_45 = std::f32::consts::FRAC_PI_8;
        assert!((mid.transformation.left_rotation[1] - half_45.sin()).abs() < 1e-4);
        assert!((mid.transformation.left_rotation[3] - half_45.cos()).abs() < 1e-4);

        // Retarget mid-flight at tick 14: next transition must start from the current [5, 0, 0] pose.
        assert!(
            world.apply_set_entity_data(bbb_protocol::packets::SetEntityData {
                id: 50,
                values: vec![
                    value(
                        entity_type_id,
                        "DATA_TRANSFORMATION_INTERPOLATION_START_DELTA_TICKS_ID",
                        VANILLA_ENTITY_DATA_SERIALIZER_INT_ID,
                        EntityDataValueKind::Int(0),
                    ),
                    value(
                        entity_type_id,
                        "DATA_TRANSFORMATION_INTERPOLATION_DURATION_ID",
                        VANILLA_ENTITY_DATA_SERIALIZER_INT_ID,
                        EntityDataValueKind::Int(10),
                    ),
                    value(
                        entity_type_id,
                        "DATA_TRANSLATION_ID",
                        VANILLA_ENTITY_DATA_SERIALIZER_VECTOR3_ID,
                        EntityDataValueKind::Vector3f {
                            x: 5.5,
                            y: 10.0,
                            z: 0.0,
                        },
                    ),
                ],
            })
        );
        // Tick 15 captures previous_progress at tick 15 = (15 - 4) / 20 = 0.55 => x = 5.5,
        // and starts the 10-tick transition from [5.5, 0, 0] to [5.5, 10, 0].
        world.advance_entity_client_animations(1);
        let retarget_start = sample(&world, 0.0);
        assert!((retarget_start.transformation.translation[0] - 5.5).abs() < 1e-4);
        assert!(retarget_start.transformation.translation[1].abs() < 1e-4);
        world.advance_entity_client_animations(5);
        let retarget_mid = sample(&world, 0.0);
        assert!((retarget_mid.transformation.translation[0] - 5.5).abs() < 1e-4);
        assert!((retarget_mid.transformation.translation[1] - 5.0).abs() < 1e-4);
        world.advance_entity_client_animations(5);
        let retarget_end = sample(&world, 0.0);
        assert_eq!(retarget_end.transformation.translation, [5.5, 10.0, 0.0]);
    }
}
