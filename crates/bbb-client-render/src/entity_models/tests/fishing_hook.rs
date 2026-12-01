use super::*;

use crate::camera::CameraPose;

fn fishing_hook_test_atlas() -> EntityModelTextureAtlasLayout {
    EntityModelTextureAtlasLayout {
        width: 16,
        height: 16,
        entries: vec![EntityModelTextureAtlasEntry {
            texture: FISHING_HOOK_TEXTURE_REF,
            uv: EntityModelUvRect {
                min: [0.0, 0.0],
                max: [1.0, 1.0],
            },
        }],
    }
}

fn fishing_hook_instance() -> EntityModelInstance {
    EntityModelInstance::new(17, EntityModelKind::FishingHook, [10.0, 20.0, 30.0], 0.0).with(|s| {
        s.kind.fishing_hook_mut().line_origin_offset = Some([4.0, 2.0, -8.0]);
        s.light_coords = (12 << 4) | (3 << 20);
    })
}

#[test]
fn fishing_hook_quad_matches_vanilla_renderer() {
    let instance = fishing_hook_instance();
    let pose = CameraPose {
        position: [0.0, 64.0, 0.0],
        y_rot: 0.0,
        x_rot: 0.0,
        eye_height: CameraPose::STANDING_EYE_HEIGHT,
    };
    let meshes = entity_model_textured_meshes_with_dynamic_textures_for_camera(
        std::slice::from_ref(&instance),
        &fishing_hook_test_atlas(),
        None,
        None,
        None,
        Some(pose),
    );

    let mesh = &meshes.cutout_cull;
    assert_eq!(mesh.indices, vec![0, 1, 2, 0, 2, 3]);
    assert_eq!(mesh.vertices.len(), 4);
    assert_eq!(mesh.vertices[0].position, [10.25, 19.75, 30.0]);
    assert_eq!(mesh.vertices[1].position, [9.75, 19.75, 30.0]);
    assert_eq!(mesh.vertices[2].position, [9.75, 20.25, 30.0]);
    assert_eq!(mesh.vertices[3].position, [10.25, 20.25, 30.0]);
    assert_eq!(mesh.vertices[0].uv, [0.0, 1.0]);
    assert_eq!(mesh.vertices[1].uv, [1.0, 1.0]);
    assert_eq!(mesh.vertices[2].uv, [1.0, 0.0]);
    assert_eq!(mesh.vertices[3].uv, [0.0, 0.0]);
    for vertex in &mesh.vertices {
        assert_eq!(vertex.tint, [1.0; 4]);
        assert_eq!(vertex.light, [12.0 / 15.0, 3.0 / 15.0]);
        assert_eq!(vertex.overlay, ENTITY_VERTEX_NO_OVERLAY);
        assert_eq!(vertex.normal, [0.0, 1.0, 0.0]);
    }
}

#[test]
fn fishing_hook_line_uses_vanilla_sixteen_step_parabola() {
    let lines = fishing_hook_line_segments(&fishing_hook_instance(), 3.75, [0.0; 3]).unwrap();

    assert_eq!(lines.len(), 16);
    assert_eq!(lines[0].from, [10.0, 20.25, 30.0]);
    assert_eq!(lines[7].to, [12.0, 21.0, 26.0]);
    assert_eq!(lines[15].to, [14.0, 22.25, 22.0]);
    assert!(lines
        .iter()
        .all(|line| line.color == [0.0, 0.0, 0.0, 1.0] && line.width == 3.75));
    for pair in lines.windows(2) {
        assert_eq!(pair[0].to, pair[1].from);
    }
}

#[test]
fn fishing_hook_requires_owner_line_state_and_camera() {
    let atlas = fishing_hook_test_atlas();
    let without_owner = EntityModelInstance::new(17, EntityModelKind::FishingHook, [0.0; 3], 0.0);
    let pose = CameraPose {
        position: [0.0; 3],
        y_rot: 0.0,
        x_rot: 0.0,
        eye_height: CameraPose::STANDING_EYE_HEIGHT,
    };
    let meshes = entity_model_textured_meshes_with_dynamic_textures_for_camera(
        &[without_owner],
        &atlas,
        None,
        None,
        None,
        Some(pose),
    );

    assert!(meshes.cutout_cull.vertices.is_empty());
    assert!(fishing_hook_line_segments(&without_owner, 2.5, [0.0; 3]).is_none());

    let meshes = entity_model_textured_meshes_with_dynamic_textures_for_camera(
        &[fishing_hook_instance()],
        &atlas,
        None,
        None,
        None,
        None,
    );

    assert!(meshes.cutout_cull.vertices.is_empty());
}

#[test]
fn fishing_hook_texture_and_catalog_selection_are_registered() {
    assert!(entity_model_texture_refs().contains(&FISHING_HOOK_TEXTURE_REF));
}

#[test]
fn fishing_hook_line_preserves_sub_block_precision_near_world_border() {
    let origin = crate::snapped_world_render_origin(Some([29_999_990.5, 64.0, -29_999_990.5]));
    let hook_world = [29_999_990.35_f64, 64.25, -29_999_991.65];
    let instance = EntityModelInstance::new(
        19,
        EntityModelKind::FishingHook,
        hook_world.map(|v| v as f32),
        0.0,
    )
    .with_precise_position(hook_world)
    .with(|s| {
        s.kind.fishing_hook_mut().line_origin_offset = Some([0.35, 1.3, 1.8]);
    });

    let lines = fishing_hook_line_segments(&instance, 2.0, origin).unwrap();
    let expected_start = [
        (hook_world[0] - origin[0]) as f32,
        (hook_world[1] - origin[1]) as f32 + 0.25,
        (hook_world[2] - origin[2]) as f32,
    ];
    for i in 0..3 {
        assert!((lines[0].from[i] - expected_start[i]).abs() < 1e-4);
        assert!(
            (lines[15].to[i] - (expected_start[i] + [0.35, 1.3, 1.8][i])).abs() < 1e-4,
            "world-border line endpoint must keep sub-block hand offset along axis {i}"
        );
    }
}
