use bbb_render_types::{SelectionBox, SelectionOutline};

use crate::{BlockPos, TerrainMaterialClass};
use bbb_protocol::packets::Direction as ProtocolDirection;
use std::collections::BTreeMap;

use super::super::*;
use super::support::*;

#[test]
fn selection_outline_uses_slab_bounds() {
    assert_eq!(
        selection_outline_for_box(
            BlockPos { x: -2, y: 63, z: 4 },
            BlockOutlineBox {
                min: [0.0, 0.0, 0.0],
                max: [1.0, 0.5, 1.0]
            },
        ),
        SelectionOutline::from_box([-2.0, 63.0, 4.0], [-1.0, 63.5, 5.0])
    );
    assert_eq!(
        selection_outline_for_box(
            BlockPos { x: -2, y: 63, z: 4 },
            BlockOutlineBox {
                min: [0.0, 0.5, 0.0],
                max: [1.0, 1.0, 1.0]
            },
        ),
        SelectionOutline::from_box([-2.0, 63.5, 4.0], [-1.0, 64.0, 5.0])
    );
}

#[test]
fn selection_outline_uses_snow_layer_bounds() {
    assert_eq!(
        outline_shape_for_block(Some("minecraft:snow"), &snow_properties(3))
            .unwrap()
            .selection_outline(BlockPos { x: -2, y: 63, z: 4 }),
        SelectionOutline::from_box([-2.0, 63.0, 4.0], [-1.0, 63.375, 5.0])
    );
}

#[test]
fn selection_outline_uses_flat_carpet_bounds() {
    assert_eq!(
        selection_outline_for_box(
            BlockPos { x: -2, y: 63, z: 4 },
            BlockOutlineBox {
                min: [0.0, 0.0, 0.0],
                max: [1.0, 0.0625, 1.0]
            }
        ),
        SelectionOutline::from_box([-2.0, 63.0, 4.0], [-1.0, 63.0625, 5.0])
    );
}

#[test]
fn invisible_material_can_clip_when_block_has_outline_shape() {
    let target = BlockOutlineTarget::full_block(TerrainMaterialClass::Invisible);

    assert_eq!(
        target.clip(
            [0.5, 0.5, -1.0],
            [0.0, 0.0, 1.0],
            4.5,
            BlockPos { x: 0, y: 0, z: 0 },
        ),
        Some(BlockOutlineHit {
            distance: 1.0,
            face: ProtocolDirection::North,
            inside: false,
        })
    );
}

#[test]
fn invisible_render_blocks_use_vanilla_outline_shapes() {
    assert!(outline_shape_for_block(Some("minecraft:bubble_column"), &BTreeMap::new()).is_none());
    assert!(outline_shape_for_block(Some("minecraft:light"), &BTreeMap::new()).is_none());
    assert!(outline_shape_for_block(Some("minecraft:moving_piston"), &BTreeMap::new()).is_none());

    assert_eq!(
        outline_shape_for_block(Some("minecraft:barrier"), &BTreeMap::new())
            .unwrap()
            .selection_outline(BlockPos { x: -2, y: 63, z: 4 }),
        SelectionOutline::from_box([-2.0, 63.0, 4.0], [-1.0, 64.0, 5.0])
    );
    assert_eq!(
        outline_shape_for_block(Some("minecraft:end_gateway"), &BTreeMap::new())
            .unwrap()
            .selection_outline(BlockPos { x: -2, y: 63, z: 4 }),
        SelectionOutline::from_box([-2.0, 63.0, 4.0], [-1.0, 64.0, 5.0])
    );
    assert_eq!(
        outline_shape_for_block(Some("minecraft:structure_void"), &BTreeMap::new())
            .unwrap()
            .selection_outline(BlockPos { x: -2, y: 63, z: 4 }),
        SelectionOutline::from_box([-1.6875, 63.3125, 4.3125], [-1.3125, 63.6875, 4.6875])
    );
    assert_eq!(
        outline_shape_for_block(Some("minecraft:end_portal"), &BTreeMap::new())
            .unwrap()
            .selection_outline(BlockPos { x: -2, y: 63, z: 4 }),
        SelectionOutline::from_box([-2.0, 63.375, 4.0], [-1.0, 63.75, 5.0])
    );
}

fn opaque_target(outline: Option<BlockOutlineShape>) -> BlockOutlineTarget {
    BlockOutlineTarget {
        material: TerrainMaterialClass::Opaque,
        outline,
        interaction: &[],
        fluid: None,
    }
}

#[test]
fn pressure_plate_outline_clip_uses_thin_shape() {
    let target = opaque_target(outline_shape_for_block(
        Some("minecraft:oak_pressure_plate"),
        &pressure_plate_properties(false),
    ));

    assert_eq!(
        target.clip(
            [0.5, 2.0, 0.5],
            [0.0, -1.0, 0.0],
            4.5,
            BlockPos { x: 0, y: 0, z: 0 },
        ),
        Some(BlockOutlineHit {
            distance: 1.9375,
            face: ProtocolDirection::Up,
            inside: false,
        })
    );
}

#[test]
fn flower_pot_outline_clip_uses_small_column_shape() {
    let target = opaque_target(outline_shape_for_block(
        Some("minecraft:potted_oak_sapling"),
        &BTreeMap::new(),
    ));

    assert_eq!(
        target.clip(
            [-1.0, 0.25, 0.5],
            [1.0, 0.0, 0.0],
            4.5,
            BlockPos { x: 0, y: 0, z: 0 },
        ),
        Some(BlockOutlineHit {
            distance: 1.3125,
            face: ProtocolDirection::West,
            inside: false,
        })
    );
}

#[test]
fn wall_sign_outline_clip_uses_thin_direction_shape() {
    let target = opaque_target(outline_shape_for_block(
        Some("minecraft:oak_wall_sign"),
        &wall_sign_properties("south"),
    ));

    assert_eq!(
        target.clip(
            [0.5, 0.5, -1.0],
            [0.0, 0.0, 1.0],
            4.5,
            BlockPos { x: 0, y: 0, z: 0 },
        ),
        Some(BlockOutlineHit {
            distance: 1.0,
            face: ProtocolDirection::North,
            inside: false,
        })
    );
}

#[test]
fn selection_outline_preserves_pale_moss_multi_box_shape() {
    let shape = outline_shape_for_block(
        Some("minecraft:pale_moss_carpet"),
        &pale_moss_properties(
            true,
            [
                ("north", "low"),
                ("east", "tall"),
                ("south", "none"),
                ("west", "none"),
            ],
        ),
    )
    .unwrap();

    assert_eq!(
        shape.selection_outline(BlockPos { x: -2, y: 63, z: 4 }),
        SelectionOutline::from_boxes([
            SelectionBox {
                min: [-2.0, 63.0, 4.0],
                max: [-1.0, 63.0625, 5.0],
            },
            SelectionBox {
                min: [-2.0, 63.0625, 4.0],
                max: [-1.0, 63.625, 4.0625],
            },
            SelectionBox {
                min: [-1.0625, 63.0625, 4.0625],
                max: [-1.0, 64.0, 5.0],
            },
            SelectionBox {
                min: [-1.0625, 63.625, 4.0],
                max: [-1.0, 64.0, 4.0625],
            },
        ])
    );
}

#[test]
fn multi_box_outline_clip_uses_nearest_hit() {
    let target = opaque_target(Some(BlockOutlineShape::from_boxes(vec![
        BlockOutlineBox {
            min: [0.8125, 0.0, 0.0],
            max: [1.0, 1.0, 1.0],
        },
        BlockOutlineBox {
            min: [0.0, 0.0, 0.0],
            max: [1.0, 0.625, 0.1875],
        },
    ])));

    assert_eq!(
        target.clip(
            [0.5, 0.5, -1.0],
            [0.0, 0.0, 1.0],
            4.5,
            BlockPos { x: 0, y: 0, z: 0 },
        ),
        Some(BlockOutlineHit {
            distance: 1.0,
            face: ProtocolDirection::North,
            inside: false,
        })
    );
}

#[test]
fn stair_outline_clip_hits_step_face_inside_block() {
    let target = opaque_target(outline_shape_for_block(
        Some("minecraft:oak_stairs"),
        &stair_properties("south", "bottom", "straight"),
    ));

    assert_eq!(
        target.clip(
            [0.5, 0.62, -1.0],
            [0.0, 0.0, 1.0],
            4.5,
            BlockPos { x: 0, y: 0, z: 0 },
        ),
        Some(BlockOutlineHit {
            distance: 1.5,
            face: ProtocolDirection::North,
            inside: false,
        })
    );
}

#[test]
fn trapdoor_outline_clip_uses_thin_closed_shape() {
    let target = opaque_target(outline_shape_for_block(
        Some("minecraft:oak_trapdoor"),
        &trapdoor_properties("north", "top", false),
    ));

    assert_eq!(
        target.clip(
            [0.5, 2.0, 0.5],
            [0.0, -1.0, 0.0],
            4.5,
            BlockPos { x: 0, y: 0, z: 0 },
        ),
        Some(BlockOutlineHit {
            distance: 1.0,
            face: ProtocolDirection::Up,
            inside: false,
        })
    );
}

#[test]
fn door_outline_clip_uses_thin_direction_shape() {
    let target = opaque_target(outline_shape_for_block(
        Some("minecraft:oak_door"),
        &door_properties("north", "left", false, "lower"),
    ));

    assert_eq!(
        target.clip(
            [0.5, 0.5, 2.0],
            [0.0, 0.0, -1.0],
            4.5,
            BlockPos { x: 0, y: 0, z: 0 },
        ),
        Some(BlockOutlineHit {
            distance: 1.0,
            face: ProtocolDirection::South,
            inside: false,
        })
    );
}

#[test]
fn ladder_outline_clip_uses_thin_direction_shape() {
    let target = opaque_target(outline_shape_for_block(
        Some("minecraft:ladder"),
        &ladder_properties("south"),
    ));

    assert_eq!(
        target.clip(
            [0.5, 0.5, -1.0],
            [0.0, 0.0, 1.0],
            4.5,
            BlockPos { x: 0, y: 0, z: 0 },
        ),
        Some(BlockOutlineHit {
            distance: 1.0,
            face: ProtocolDirection::North,
            inside: false,
        })
    );
}

#[test]
fn floor_torch_outline_clip_uses_center_column_shape() {
    let target = opaque_target(outline_shape_for_block(
        Some("minecraft:torch"),
        &BTreeMap::new(),
    ));

    assert_eq!(
        target.clip(
            [-1.0, 0.5, 0.5],
            [1.0, 0.0, 0.0],
            4.5,
            BlockPos { x: 0, y: 0, z: 0 },
        ),
        Some(BlockOutlineHit {
            distance: 1.375,
            face: ProtocolDirection::West,
            inside: false,
        })
    );
}

#[test]
fn wall_torch_outline_clip_uses_direction_shape() {
    let target = opaque_target(outline_shape_for_block(
        Some("minecraft:wall_torch"),
        &wall_torch_properties("south"),
    ));

    assert_eq!(
        target.clip(
            [0.5, 0.5, -1.0],
            [0.0, 0.0, 1.0],
            4.5,
            BlockPos { x: 0, y: 0, z: 0 },
        ),
        Some(BlockOutlineHit {
            distance: 1.0,
            face: ProtocolDirection::North,
            inside: false,
        })
    );
}

#[test]
fn button_outline_clip_uses_pressed_wall_shape() {
    let target = opaque_target(outline_shape_for_block(
        Some("minecraft:oak_button"),
        &button_properties("south", "wall", true),
    ));

    assert_eq!(
        target.clip(
            [0.5, 0.5, -1.0],
            [0.0, 0.0, 1.0],
            4.5,
            BlockPos { x: 0, y: 0, z: 0 },
        ),
        Some(BlockOutlineHit {
            distance: 1.0,
            face: ProtocolDirection::North,
            inside: false,
        })
    );
}

#[test]
fn lever_outline_clip_uses_wall_shape() {
    let target = opaque_target(outline_shape_for_block(
        Some("minecraft:lever"),
        &lever_properties("south", "wall", true),
    ));

    assert_eq!(
        target.clip(
            [0.5, 0.5, -1.0],
            [0.0, 0.0, 1.0],
            4.5,
            BlockPos { x: 0, y: 0, z: 0 },
        ),
        Some(BlockOutlineHit {
            distance: 1.0,
            face: ProtocolDirection::North,
            inside: false,
        })
    );
}

#[test]
fn fence_outline_clip_hits_connected_arm_before_post() {
    let target = opaque_target(outline_shape_for_block(
        Some("minecraft:oak_fence"),
        &fence_properties(["west"]),
    ));

    assert_eq!(
        target.clip(
            [-1.0, 0.5, 0.5],
            [1.0, 0.0, 0.0],
            4.5,
            BlockPos { x: 0, y: 0, z: 0 },
        ),
        Some(BlockOutlineHit {
            distance: 1.0,
            face: ProtocolDirection::West,
            inside: false,
        })
    );
}

#[test]
fn fence_gate_outline_clip_uses_shape_even_when_open() {
    let target = opaque_target(outline_shape_for_block(
        Some("minecraft:oak_fence_gate"),
        &fence_gate_properties("north", false, true),
    ));

    assert_eq!(
        target.clip(
            [0.5, 0.5, -1.0],
            [0.0, 0.0, 1.0],
            4.5,
            BlockPos { x: 0, y: 0, z: 0 },
        ),
        Some(BlockOutlineHit {
            distance: 1.375,
            face: ProtocolDirection::North,
            inside: false,
        })
    );
}

#[test]
fn pane_outline_clip_hits_connected_arm_before_post() {
    let target = opaque_target(outline_shape_for_block(
        Some("minecraft:glass_pane"),
        &pane_properties(["north"]),
    ));

    assert_eq!(
        target.clip(
            [0.5, 0.5, -1.0],
            [0.0, 0.0, 1.0],
            4.5,
            BlockPos { x: 0, y: 0, z: 0 },
        ),
        Some(BlockOutlineHit {
            distance: 1.0,
            face: ProtocolDirection::North,
            inside: false,
        })
    );
}

#[test]
fn wall_outline_clip_hits_low_side_shape() {
    let target = opaque_target(outline_shape_for_block(
        Some("minecraft:cobblestone_wall"),
        &wall_properties(true, [("north", "low")]),
    ));

    assert_eq!(
        target.clip(
            [0.5, 0.5, -1.0],
            [0.0, 0.0, 1.0],
            4.5,
            BlockPos { x: 0, y: 0, z: 0 },
        ),
        Some(BlockOutlineHit {
            distance: 1.0,
            face: ProtocolDirection::North,
            inside: false,
        })
    );
}

#[test]
fn hopper_and_cauldron_outline_clip_apply_interaction_face_override() {
    use bbb_facts::block_state_types::vanilla_block_default_state_id;
    use bbb_facts::block_types::{VANILLA_BLOCK_CAULDRON_ID, VANILLA_BLOCK_HOPPER_ID};
    use std::sync::OnceLock;

    static EMPTY_PROPS: OnceLock<BTreeMap<String, String>> = OnceLock::new();
    let empty_props = EMPTY_PROPS.get_or_init(BTreeMap::new);
    let world = WorldStore::new();
    let pos = BlockPos { x: 0, y: 0, z: 0 };

    // Ray enters hopper opening at (0.8, 1.0, 0.5) and hits inner east wall at (0.875, 0.8125, 0.5).
    let eye: [f64; 3] = [0.76, 1.1, 0.5];
    let raw_dir: [f64; 3] = [0.19, -0.475, 0.0];
    let len = (raw_dir[0] * raw_dir[0] + raw_dir[1] * raw_dir[1]).sqrt();
    let dir = [raw_dir[0] / len, raw_dir[1] / len, 0.0];
    let expected_distance = ((0.875_f64 - eye[0]).powi(2) + (0.8125_f64 - eye[1]).powi(2)).sqrt();

    for (block_id, name) in [
        (VANILLA_BLOCK_HOPPER_ID, "minecraft:hopper"),
        (VANILLA_BLOCK_CAULDRON_ID, "minecraft:cauldron"),
    ] {
        let block = BlockView {
            pos,
            block_state_id: vanilla_block_default_state_id(block_id).unwrap(),
            block_name: Some(name),
            block_properties: empty_props,
            material: TerrainMaterialClass::Opaque,
            fluid: None,
            has_animate_tick: false,
        };
        let hit = BlockOutlineTarget::from_world_view(&world, &block)
            .clip(eye, dir, 4.5, pos)
            .unwrap();
        assert_eq!(hit.face, ProtocolDirection::Up, "{name}");
        assert!((hit.distance - expected_distance).abs() < 1e-12, "{name}");
        assert!(!hit.inside, "{name}");
    }

    // Near-rim ray whose Vanilla `VoxelShape.clip` 0.001 interior probe enters the
    // downward hopper's interaction cavity must match Vanilla/server face `West`.
    let hopper_block = BlockView {
        pos,
        block_state_id: vanilla_block_default_state_id(VANILLA_BLOCK_HOPPER_ID).unwrap(),
        block_name: Some("minecraft:hopper"),
        block_properties: empty_props,
        material: TerrainMaterialClass::Opaque,
        fluid: None,
        has_animate_tick: false,
    };
    let near_rim_hit = BlockOutlineTarget::from_world_view(&world, &hopper_block)
        .clip([0.5, 1.001, 0.5], [0.8, -0.6, 0.0], 4.5, pos)
        .unwrap();
    assert_eq!(near_rim_hit.face, ProtocolDirection::West);

    // Cauldron ray whose Vanilla `0.001` outline probe lands inside the south rim wall while
    // the interaction cavity is struck earlier on its east face -> face must override to `East`.
    let cauldron_block = BlockView {
        pos,
        block_state_id: vanilla_block_default_state_id(VANILLA_BLOCK_CAULDRON_ID).unwrap(),
        block_name: Some("minecraft:cauldron"),
        block_properties: empty_props,
        material: TerrainMaterialClass::Opaque,
        fluid: None,
        has_animate_tick: false,
    };
    let cauldron_rim_hit = BlockOutlineTarget::from_world_view(&world, &cauldron_block)
        .clip(
            [0.876, 1.0003, 0.873],
            [-0.6, -0.3, 0.55_f64.sqrt()],
            4.5,
            pos,
        )
        .unwrap();
    assert_eq!(cauldron_rim_hit.face, ProtocolDirection::East);
    assert!(cauldron_rim_hit.inside);
}

#[test]
fn scaffolding_outline_clip_overrides_inner_face_with_closer_interaction_face() {
    use bbb_facts::block_state_types::{
        vanilla_block_default_state_id, vanilla_block_state_with_property,
    };
    use bbb_facts::block_types::VANILLA_BLOCK_SCAFFOLDING_ID;

    let world = WorldStore::new();
    let pos = BlockPos { x: 0, y: 0, z: 0 };
    let base_id = vanilla_block_default_state_id(VANILLA_BLOCK_SCAFFOLDING_ID).unwrap();

    // Ray enters the west side of the scaffold at (0.0, 0.725, 0.5) and hits
    // the underside of its top plate at (0.3, 0.875, 0.5). Vanilla's full-cube
    // `ScaffoldingBlock.getInteractionShape` overrides the hit face to `West`
    // while keeping the outline hit distance to the underside of the top plate.
    let eye: [f64; 3] = [-0.2, 0.625, 0.5];
    let raw_dir = [0.5_f64, 0.25, 0.0];
    let len = (raw_dir[0] * raw_dir[0] + raw_dir[1] * raw_dir[1]).sqrt();
    let dir = [raw_dir[0] / len, raw_dir[1] / len, 0.0];
    let expected_distance = ((0.3_f64 - eye[0]).powi(2) + (0.875_f64 - eye[1]).powi(2)).sqrt();

    for bottom_value in ["false", "true"] {
        let state_id = vanilla_block_state_with_property(base_id, "bottom", bottom_value).unwrap();
        let block = BlockView::of_state(pos, state_id);
        let hit = BlockOutlineTarget::from_world_view(&world, &block)
            .clip(eye, dir, 4.5, pos)
            .unwrap();
        assert_eq!(hit.face, ProtocolDirection::West, "bottom={bottom_value}");
        assert!(
            (hit.distance - expected_distance).abs() < 1e-12,
            "bottom={bottom_value}"
        );
        assert!(!hit.inside, "bottom={bottom_value}");
    }
}
