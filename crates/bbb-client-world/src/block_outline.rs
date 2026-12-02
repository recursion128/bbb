mod geometry;
mod shapes;

#[cfg(test)]
mod tests;

use bbb_facts::collision::{apply_interaction_face_override, shape_clip, BlockFace, CollisionBox};
use bbb_protocol::packets::Direction as ProtocolDirection;
use bbb_render_types::SelectionOutline;

use crate::{BlockPos, BlockProbe, BlockStateInfo, BlockView, TerrainMaterialClass, WorldStore};

use geometry::{BlockOutlineBox, BlockOutlineHit, BlockOutlineShape};
use shapes::{outline_shape_for_state, outline_shape_for_state_with_registry};

#[derive(Debug, Clone)]
pub struct BlockOutlineTarget {
    material: TerrainMaterialClass,
    outline: Option<BlockOutlineShape>,
    interaction: &'static [bbb_facts::collision::CollisionBox],
    fluid: Option<BlockOutlineBox>,
}

impl BlockOutlineTarget {
    pub fn full_block(material: TerrainMaterialClass) -> Self {
        Self {
            material,
            outline: Some(BlockOutlineShape::single(BlockOutlineBox::FULL)),
            interaction: &[],
            fluid: None,
        }
    }

    pub fn from_world_view(world: &WorldStore, block: &BlockView) -> Self {
        Self {
            material: block.material,
            outline: outline_shape_for_world_view(world, block),
            interaction: bbb_facts::collision::vanilla_block_state_interaction_boxes(
                block.block_state_id,
            ),
            fluid: None,
        }
    }

    pub fn from_fluid_height(height: f64) -> Self {
        Self {
            material: TerrainMaterialClass::Translucent,
            outline: Some(BlockOutlineShape::single(BlockOutlineBox {
                min: [0.0, 0.0, 0.0],
                max: [1.0, height.clamp(0.0, 1.0), 1.0],
            })),
            interaction: &[],
            fluid: None,
        }
    }

    pub fn from_world_view_with_fluid_height(
        world: &WorldStore,
        block: &BlockView,
        height: f64,
    ) -> Self {
        let (outline, interaction) = if is_selectable_crosshair_material(block.material) {
            (
                outline_shape_for_world_view(world, block),
                bbb_facts::collision::vanilla_block_state_interaction_boxes(block.block_state_id),
            )
        } else {
            (None, &[][..])
        };
        Self {
            material: TerrainMaterialClass::Translucent,
            outline,
            interaction,
            fluid: Some(BlockOutlineBox {
                min: [0.0, 0.0, 0.0],
                max: [1.0, height.clamp(0.0, 1.0), 1.0],
            }),
        }
    }

    pub fn from_box(material: TerrainMaterialClass, min: [f64; 3], max: [f64; 3]) -> Self {
        Self {
            material,
            outline: Some(BlockOutlineShape::single(BlockOutlineBox { min, max })),
            interaction: &[],
            fluid: None,
        }
    }

    pub fn clip(
        self,
        eye: [f64; 3],
        direction: [f64; 3],
        max_distance: f64,
        pos: BlockPos,
    ) -> Option<BlockOutlineHit> {
        if !is_selectable_crosshair_material(self.material) {
            return None;
        }
        let block_hit = self.outline.and_then(|outline| {
            if self.interaction.is_empty() {
                return outline.clip(eye, direction, max_distance, pos);
            }
            // `BlockGetter.clipWithInteractionOverride` (`BlockGetter.java:82-94`) clips both
            // the outline and interaction shapes via Vanilla's `VoxelShape.clip` (`0.001` probe).
            let boxes: Vec<CollisionBox> = outline
                .boxes_min_max()
                .into_iter()
                .map(|(min, max)| CollisionBox::from_arrays(min, max))
                .collect();
            clip_boxes_with_vanilla_probe(
                &boxes,
                self.interaction,
                eye,
                direction,
                max_distance,
                pos,
            )
        });
        let fluid_hit = self.fluid.and_then(|fluid| {
            if self.interaction.is_empty() {
                BlockOutlineShape::single(fluid).clip(eye, direction, max_distance, pos)
            } else {
                let boxes = [CollisionBox::from_arrays(fluid.min, fluid.max)];
                clip_boxes_with_vanilla_probe(&boxes, &[], eye, direction, max_distance, pos)
            }
        });
        match (block_hit, fluid_hit) {
            (Some(block), Some(fluid)) => {
                if block.distance <= fluid.distance {
                    Some(block)
                } else {
                    Some(fluid)
                }
            }
            (Some(block), None) => Some(block),
            (None, Some(fluid)) => Some(fluid),
            (None, None) => None,
        }
    }
}

fn clip_boxes_with_vanilla_probe(
    boxes: &[CollisionBox],
    interaction: &[CollisionBox],
    eye: [f64; 3],
    direction: [f64; 3],
    max_distance: f64,
    pos: BlockPos,
) -> Option<BlockOutlineHit> {
    let diff = [
        direction[0] * max_distance,
        direction[1] * max_distance,
        direction[2] * max_distance,
    ];
    let to = [eye[0] + diff[0], eye[1] + diff[1], eye[2] + diff[2]];
    let block_pos = [pos.x, pos.y, pos.z];
    let raw_hit = shape_clip(boxes, eye, to, block_pos)?;
    let test_local = [
        eye[0] + diff[0] * 0.001 - f64::from(pos.x),
        eye[1] + diff[1] * 0.001 - f64::from(pos.y),
        eye[2] + diff[2] * 0.001 - f64::from(pos.z),
    ];
    let inside = boxes
        .iter()
        .any(|shape| shape.contains_half_open(test_local));
    let hit = if interaction.is_empty() {
        raw_hit
    } else {
        apply_interaction_face_override(raw_hit, interaction, eye, to)
    };
    let distance = if inside {
        0.001 * max_distance
    } else {
        let axis = if direction[0].abs() >= direction[1].abs()
            && direction[0].abs() >= direction[2].abs()
        {
            0
        } else if direction[1].abs() >= direction[2].abs() {
            1
        } else {
            2
        };
        (hit.location[axis] - eye[axis]) / direction[axis]
    };
    Some(BlockOutlineHit {
        distance,
        face: block_face_to_protocol_direction(hit.face),
        inside,
    })
}

fn block_face_to_protocol_direction(face: BlockFace) -> ProtocolDirection {
    match face {
        BlockFace::Down => ProtocolDirection::Down,
        BlockFace::Up => ProtocolDirection::Up,
        BlockFace::North => ProtocolDirection::North,
        BlockFace::South => ProtocolDirection::South,
        BlockFace::West => ProtocolDirection::West,
        BlockFace::East => ProtocolDirection::East,
    }
}

fn outline_shape_for_world_view(
    world: &WorldStore,
    block: &BlockView,
) -> Option<BlockOutlineShape> {
    match world.local_player_contextual_outline_shape_boxes(block) {
        Some(boxes) => Some(BlockOutlineShape::from_boxes(
            boxes
                .into_iter()
                .map(|(min, max)| BlockOutlineBox { min, max })
                .collect(),
        )),
        None => outline_shape_for_state_with_registry(
            block.block_state_id,
            Some(block.pos),
            world.content_registry(),
        ),
    }
}

pub fn selection_outline_for_world_view(
    world: &WorldStore,
    block: &BlockView,
) -> Option<SelectionOutline> {
    outline_shape_for_world_view(world, block).map(|outline| outline.selection_outline(block.pos))
}

pub fn block_probe_has_full_block_shape(probe: &BlockProbe) -> bool {
    if matches!(
        probe.material,
        TerrainMaterialClass::Empty | TerrainMaterialClass::Fluid
    ) {
        return false;
    }
    outline_shape_for_state(probe.block_state_id, Some(probe.pos))
        .is_some_and(|outline| outline.is_full_block())
}

pub fn block_probe_shape_max_y(probe: &BlockProbe) -> Option<f64> {
    if matches!(probe.material, TerrainMaterialClass::Empty) {
        return Some(1.0);
    }
    outline_shape_for_state(probe.block_state_id, Some(probe.pos)).map(|outline| outline.max_y())
}

pub fn block_probe_shape_center_max_y(probe: &BlockProbe) -> Option<f64> {
    outline_shape_for_state(probe.block_state_id, Some(probe.pos))
        .map(|outline| outline.max_y_at_xz(0.5, 0.5))
}

pub fn block_state_shape_boxes(block_state: &BlockStateInfo) -> Option<Vec<([f64; 3], [f64; 3])>> {
    outline_shape_for_state(block_state.id, None).map(|outline| outline.boxes_min_max())
}

pub fn block_state_shape_boxes_at(
    block_state: &BlockStateInfo,
    pos: BlockPos,
) -> Option<Vec<([f64; 3], [f64; 3])>> {
    outline_shape_for_state(block_state.id, Some(pos)).map(|outline| outline.boxes_min_max())
}

pub fn block_probe_shape_boxes(probe: &BlockProbe) -> Option<Vec<([f64; 3], [f64; 3])>> {
    if matches!(
        probe.material,
        TerrainMaterialClass::Empty | TerrainMaterialClass::Fluid
    ) {
        return None;
    }
    outline_shape_for_state(probe.block_state_id, Some(probe.pos))
        .map(|outline| outline.boxes_min_max())
}

pub fn selection_outline_for_block(pos: BlockPos) -> SelectionOutline {
    selection_outline_for_box(pos, BlockOutlineBox::FULL)
}

fn selection_outline_for_box(pos: BlockPos, outline: BlockOutlineBox) -> SelectionOutline {
    BlockOutlineShape::single(outline).selection_outline(pos)
}

fn is_selectable_crosshair_material(material: TerrainMaterialClass) -> bool {
    matches!(
        material,
        TerrainMaterialClass::Invisible
            | TerrainMaterialClass::Opaque
            | TerrainMaterialClass::Cutout
            | TerrainMaterialClass::Translucent
    )
}
