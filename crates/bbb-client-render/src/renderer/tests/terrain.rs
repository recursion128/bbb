use super::*;
use crate::gpu::TerrainGpuVertex;
use crate::renderer::{
    translucency_point_of_view, TerrainChunkMeshOwner, TerrainLayer, TerrainSectionMeshOwner,
    TerrainSectionRenderState,
};
use crate::terrain::{TerrainMesh, TerrainSectionMesh, TerrainSectionMeshLayers, TerrainTint};

fn terrain_vertex(position: [f32; 3]) -> TerrainGpuVertex {
    TerrainGpuVertex::pack(position, [0.0; 2], 0, TerrainTint::WHITE, 1.0, 1.0)
}

fn chunk(chunk_x: i32) -> TerrainChunkMeshOwner {
    TerrainChunkMeshOwner {
        level_generation: 7,
        chunk_x,
        chunk_z: 0,
    }
}

fn section(chunk_x: i32, section_y: i32) -> TerrainSectionMeshOwner {
    TerrainSectionMeshOwner {
        chunk: chunk(chunk_x),
        section_y,
    }
}

fn visible(owners: &[TerrainSectionMeshOwner], visibility: f32) -> Vec<TerrainSectionRenderState> {
    owners
        .iter()
        .map(|&owner| TerrainSectionRenderState {
            owner,
            visibility,
            nearby: true,
        })
        .collect()
}

fn triangle_layers(section_y: i32) -> TerrainSectionMeshLayers {
    TerrainSectionMeshLayers {
        opaque: vec![TerrainSectionMesh {
            section_y,
            mesh: TerrainMesh {
                vertices: vec![
                    terrain_vertex([0.0, 0.0, 0.0]),
                    terrain_vertex([1.0, 0.0, 0.0]),
                    terrain_vertex([0.0, 1.0, 0.0]),
                ],
                indices: vec![0, 1, 2],
                source_sections: 1,
                opaque_faces: 1,
                ..TerrainMesh::default()
            },
        }],
        source_sections: 1,
        ..TerrainSectionMeshLayers::default()
    }
}

fn translucent_layers(section_ys: impl IntoIterator<Item = i32>) -> TerrainSectionMeshLayers {
    let quad = |z: f32| {
        [
            terrain_vertex([0.0, 0.0, z]),
            terrain_vertex([1.0, 0.0, z]),
            terrain_vertex([1.0, 1.0, z]),
            terrain_vertex([0.0, 1.0, z]),
        ]
    };
    TerrainSectionMeshLayers {
        translucent: section_ys
            .into_iter()
            .map(|section_y| TerrainSectionMesh {
                section_y,
                mesh: TerrainMesh {
                    vertices: [quad(0.0), quad(1.0)].concat(),
                    indices: vec![4, 5, 6, 6, 7, 4, 0, 1, 2, 2, 3, 0],
                    source_sections: 1,
                    translucent_faces: 2,
                    ..TerrainMesh::default()
                },
            })
            .collect(),
        source_sections: 1,
        ..TerrainSectionMeshLayers::default()
    }
}

fn prepare_test_draws(renderer: &mut Renderer) {
    let (encoder, staging) = renderer.frame_uploads.record(&renderer.device);
    renderer
        .terrain
        .prepare_draws(&renderer.device, encoder, staging);
    renderer.frame_uploads.submit(&renderer.queue);
}

#[test]
fn terrain_visibility_filter_limits_resident_section_draws_and_counter() {
    let Some(mut renderer) = crate::Renderer::new_offscreen(16, 16) else {
        return;
    };
    let layers = triangle_layers(4);
    let sync = |renderer: &mut Renderer, west_revision| {
        renderer.synchronize_terrain_section_mesh_layer_refs(
            3,
            [
                (chunk(-1), &[(4, west_revision)][..], &layers, [0.0; 3]),
                (chunk(0), &[(4, 1)][..], &layers, [0.0; 3]),
                (chunk(1), &[(4, 1)][..], &layers, [0.0; 3]),
            ],
        );
    };
    sync(&mut renderer, 1);
    renderer.set_terrain_section_states(1, &visible(&[section(0, 4)], 1.0));
    renderer.set_terrain_section_states(2, &visible(&[section(-1, 4)], 1.0));
    renderer.set_terrain_section_states(3, &visible(&[section(0, 4)], 1.0));

    assert_eq!(renderer.counters().uploaded_sections, 3);
    assert_eq!(renderer.counters().visible_sections, 1);
    prepare_test_draws(&mut renderer);
    assert_eq!(
        renderer.terrain.layer_draws(TerrainLayer::Solid),
        [section(0, 4)]
    );

    sync(&mut renderer, 1);
    assert_eq!(
        renderer.counters().visible_sections,
        1,
        "unchanged residency keeps the current graph result"
    );
    sync(&mut renderer, 2);
    assert_eq!(renderer.counters().visible_sections, 1);
    prepare_test_draws(&mut renderer);
    assert_eq!(
        renderer.terrain.layer_draws(TerrainLayer::Solid),
        [section(0, 4)],
        "recompiling a culled owner cannot bypass the current native projection"
    );
}

#[test]
fn opaque_draws_follow_and_translucent_draws_reverse_the_visible_traversal() {
    let Some(mut renderer) = crate::Renderer::new_offscreen(16, 16) else {
        return;
    };
    let layers = TerrainSectionMeshLayers {
        cutout: triangle_layers(0).opaque,
        translucent: translucent_layers([0]).translucent,
        ..triangle_layers(0)
    };
    let (near, middle, far, hidden) = (section(0, 0), section(1, 0), section(2, 0), section(3, 0));
    // Upload order is deliberately unrelated to the visible traversal.
    for owner in [middle, hidden, far, near] {
        renderer.update_terrain_section_mesh_layer_refs(4, [(owner, 1, &layers, [0.0; 3])], []);
    }
    renderer.set_terrain_section_states(1, &visible(&[near, middle, far], 1.0));
    prepare_test_draws(&mut renderer);
    assert_eq!(
        renderer.terrain.layer_draws(TerrainLayer::Translucent),
        [far, middle, near]
    );
    for layer in [TerrainLayer::Solid, TerrainLayer::Cutout] {
        assert_eq!(renderer.terrain.layer_draws(layer), [near, middle, far]);
    }

    renderer.set_terrain_section_states(2, &visible(&[far, middle, near], 1.0));
    prepare_test_draws(&mut renderer);
    assert_eq!(
        renderer.terrain.layer_draws(TerrainLayer::Translucent),
        [near, middle, far]
    );
    for layer in [TerrainLayer::Solid, TerrainLayer::Cutout] {
        assert_eq!(renderer.terrain.layer_draws(layer), [far, middle, near]);
    }
    renderer.update_terrain_section_mesh_layer_refs(4, [(near, 2, &layers, [0.0; 3])], []);
    prepare_test_draws(&mut renderer);
    for layer in [TerrainLayer::Solid, TerrainLayer::Cutout] {
        assert_eq!(renderer.terrain.layer_draws(layer), [far, middle, near]);
    }
}

#[test]
fn terrain_visibility_filter_changes_deterministic_frame_pixels() {
    for layer in [
        TerrainLayer::Solid,
        TerrainLayer::Cutout,
        TerrainLayer::Translucent,
    ] {
        let Some(mut indirect) = crate::Renderer::new_offscreen(64, 64) else {
            return;
        };
        let Some(mut direct) = crate::Renderer::new_offscreen_with_indirect_draws(64, 64, false)
        else {
            return;
        };
        assert_eq!(
            terrain_visibility_frames(&mut indirect, layer),
            terrain_visibility_frames(&mut direct, layer),
            "{layer:?} indirect and direct submission must produce identical frames",
        );
    }
}

fn terrain_visibility_frames(renderer: &mut Renderer, layer: TerrainLayer) -> Vec<Vec<u8>> {
    renderer.terrain.set_page_size(
        if layer == TerrainLayer::Translucent {
            8
        } else {
            16
        },
        24,
    );
    renderer.config.present_mode = wgpu::PresentMode::Immediate;
    renderer.set_clear_color(crate::ClearColor {
        r: 0.0,
        g: 0.0,
        b: 1.0,
        a: 1.0,
    });
    renderer.set_camera_pose(Some(CameraPose {
        position: [0.0; 3],
        y_rot: 0.0,
        x_rot: 0.0,
        eye_height: 0.0,
    }));
    renderer
        .upload_terrain_texture_atlas(1, 1, &[255; 4])
        .expect("white terrain atlas");
    let vertex = |position| {
        TerrainGpuVertex::pack(
            position,
            [0.5; 2],
            0x00F0_00F0,
            TerrainTint { r: 255, g: 0, b: 0 },
            1.0,
            1.0,
        )
    };
    let mut layers = TerrainSectionMeshLayers {
        opaque: vec![TerrainSectionMesh {
            section_y: 0,
            mesh: TerrainMesh {
                vertices: vec![
                    vertex([-1.0, -1.0, 2.0]),
                    vertex([1.0, -1.0, 2.0]),
                    vertex([1.0, 1.0, 2.0]),
                    vertex([-1.0, 1.0, 2.0]),
                ],
                // Both windings keep this readback independent of the
                // backend's viewport-Y front-face convention.
                indices: vec![0, 1, 2, 2, 3, 0, 0, 3, 2, 2, 1, 0],
                source_sections: 1,
                opaque_faces: 2,
                ..TerrainMesh::default()
            },
        }],
        source_sections: 1,
        ..TerrainSectionMeshLayers::default()
    };
    match layer {
        TerrainLayer::Solid => {}
        TerrainLayer::Cutout => {
            layers.cutout = std::mem::take(&mut layers.opaque);
            layers.cutout[0].mesh.opaque_faces = 0;
            layers.cutout[0].mesh.cutout_faces = 2;
        }
        TerrainLayer::Translucent => {
            layers.translucent = std::mem::take(&mut layers.opaque);
            layers.translucent[0].mesh.opaque_faces = 0;
            layers.translucent[0].mesh.translucent_faces = 2;
        }
    }
    let owner = section(0, 0);
    // Reserve slot zero so the visible section's fade requires nonzero first_instance.
    renderer.synchronize_terrain_section_mesh_layer_refs(
        2,
        [
            (chunk(-1), &[(0, 1)][..], &layers, [0.0; 3]),
            (chunk(0), &[(0, 1)][..], &layers, [0.0; 3]),
        ],
    );
    renderer.set_terrain_section_states(1, &visible(&[owner], 1.0));
    renderer.set_terrain_section_states(1, &[]);
    assert!(renderer.terrain.is_visible(&owner));
    let visible_frame = renderer
        .render_offscreen_frame()
        .expect("visible terrain frame");

    renderer.set_terrain_section_states(2, &visible(&[owner], 0.0));
    let faded = renderer
        .render_offscreen_frame()
        .expect("zero-visibility terrain frame");

    renderer.set_terrain_section_states(3, &[]);
    assert_eq!(renderer.terrain.fade(owner), Some(1.0));
    let hidden = renderer
        .render_offscreen_frame()
        .expect("culled terrain frame");

    let visible_center = visible_frame.pixel(32, 32);
    let faded_center = faded.pixel(32, 32);
    let hidden_center = hidden.pixel(32, 32);
    assert!(
        visible_center[0] > visible_center[2],
        "visible owner should draw the red terrain quad, got {visible_center:?}"
    );
    assert!(
        faded_center[0] < visible_center[0],
        "section visibility should mix terrain toward fog color: {faded_center:?} vs {visible_center:?}"
    );
    assert!(
        hidden_center[2] > hidden_center[0],
        "culled owner should expose the blue clear color, got {hidden_center:?}"
    );
    assert_ne!(visible_frame.rgba, hidden.rgba);

    let overlapping = section(-1, -1);
    let adjacent = section(0, -1);
    let first = section(-1, 0);
    let green_for = |target: TerrainSectionMeshOwner| {
        let local_dx = (-target.chunk.chunk_x * 16) as f32;
        let local_dy = (-target.section_y * 16) as f32;
        let green_vertex = |position: [f32; 3]| {
            TerrainGpuVertex::pack(
                [position[0] + local_dx, position[1] + local_dy, position[2]],
                [0.5; 2],
                0x00F0_00F0,
                TerrainTint { r: 0, g: 255, b: 0 },
                1.0,
                1.0,
            )
        };
        let mut vertices = vec![
            green_vertex([-1.0, -1.0, 2.0]),
            green_vertex([1.0, -1.0, 2.0]),
            green_vertex([1.0, 1.0, 2.0]),
            green_vertex([-1.0, 1.0, 2.0]),
        ];
        let mut indices = vec![0, 1, 2, 2, 3, 0, 0, 3, 2, 2, 1, 0];
        if layer != TerrainLayer::Translucent {
            vertices.extend([vertices[0], vertices[3], vertices[2], vertices[1]]);
            indices = vec![0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7];
        }
        let section_mesh = TerrainSectionMesh {
            section_y: target.section_y,
            mesh: TerrainMesh {
                vertices,
                indices,
                source_sections: 1,
                opaque_faces: usize::from(layer == TerrainLayer::Solid) * 2,
                cutout_faces: usize::from(layer == TerrainLayer::Cutout) * 2,
                translucent_faces: usize::from(layer == TerrainLayer::Translucent) * 2,
                ..TerrainMesh::default()
            },
        };
        let mut green = TerrainSectionMeshLayers {
            source_sections: 1,
            ..TerrainSectionMeshLayers::default()
        };
        match layer {
            TerrainLayer::Solid => green.opaque.push(section_mesh),
            TerrainLayer::Cutout => green.cutout.push(section_mesh),
            TerrainLayer::Translucent => green.translucent.push(section_mesh),
        }
        green
    };
    let green_meshes = [overlapping, adjacent, first].map(|target| (target, green_for(target)));
    renderer.update_terrain_section_mesh_layer_refs(
        4,
        green_meshes
            .iter()
            .map(|(target, green)| (*target, 2, green, [0.0; 3])),
        [],
    );
    let order = if layer == TerrainLayer::Translucent {
        [owner, overlapping, adjacent, first]
    } else {
        [first, adjacent, overlapping, owner]
    };
    renderer.set_terrain_section_states(4, &visible(&order, 1.0));
    let before_rebuild = renderer.render_offscreen_frame().unwrap();
    let center = before_rebuild.pixel(32, 32);
    assert!(
        center[0] > center[1],
        "last visible coplanar quad must be red: {center:?}"
    );
    renderer.update_terrain_section_mesh_layer_refs(2, [(owner, 2, &layers, [0.0; 3])], []);
    let after_rebuild = renderer.render_offscreen_frame().unwrap();
    assert_eq!(before_rebuild.rgba, after_rebuild.rgba);
    renderer.set_terrain_section_states(5, &visible(&[overlapping], 1.0));
    let singleton = renderer.render_offscreen_frame().unwrap();
    let center = singleton.pixel(32, 32);
    assert!(
        center[1] > center[0],
        "single visible owner must draw the green quad: {center:?}"
    );
    renderer.set_terrain_section_states(6, &visible(&order, 1.0));
    let restored = renderer.render_offscreen_frame().unwrap();
    assert_eq!(after_rebuild.rgba, restored.rgba);
    renderer.synchronize_terrain_section_mesh_layer_refs(0, []);
    assert_eq!(renderer.counters().resident_bytes, 0);
    vec![
        visible_frame.rgba,
        faded.rgba,
        hidden.rgba,
        before_rebuild.rgba,
        after_rebuild.rgba,
        singleton.rgba,
        restored.rgba,
    ]
}

#[test]
fn terrain_arena_reuses_freed_ranges_and_keeps_geometry_across_growth() {
    let Some(mut renderer) = crate::Renderer::new_offscreen(32, 32) else {
        return;
    };
    renderer.set_clear_color(crate::ClearColor {
        r: 0.0,
        g: 0.0,
        b: 1.0,
        a: 1.0,
    });
    renderer.set_camera_pose(Some(CameraPose {
        position: [0.0, 0.0, -3.0],
        y_rot: 0.0,
        x_rot: 0.0,
        eye_height: 0.0,
    }));
    renderer
        .upload_terrain_texture_atlas(1, 1, &[255; 4])
        .expect("white terrain atlas");
    let vertex = |position| {
        TerrainGpuVertex::pack(
            position,
            [0.5; 2],
            0x00F0_00F0,
            TerrainTint { r: 255, g: 0, b: 0 },
            1.0,
            1.0,
        )
    };
    let quad = TerrainSectionMeshLayers {
        opaque: vec![TerrainSectionMesh {
            section_y: 0,
            mesh: TerrainMesh {
                vertices: vec![
                    vertex([-0.75, -0.75, 0.0]),
                    vertex([0.75, -0.75, 0.0]),
                    vertex([0.75, 0.75, 0.0]),
                    vertex([-0.75, 0.75, 0.0]),
                ],
                indices: vec![0, 1, 2, 2, 3, 0, 0, 3, 2, 2, 1, 0],
                source_sections: 1,
                opaque_faces: 2,
                ..TerrainMesh::default()
            },
        }],
        source_sections: 1,
        ..TerrainSectionMeshLayers::default()
    };
    let (red, small) = (section(0, 0), section(1, 0));
    renderer.update_terrain_section_mesh_layer_refs(1, [(red, 1, &quad, [0.0; 3])], []);
    renderer.update_terrain_section_mesh_layer_refs(
        2,
        [(small, 1, &triangle_layers(0), [0.0; 3])],
        [],
    );
    let small_range = renderer.terrain.mesh_range(small, TerrainLayer::Solid);
    renderer.update_terrain_section_mesh_layer_refs(1, [], [small]);
    renderer.update_terrain_section_mesh_layer_refs(
        2,
        [(small, 2, &triangle_layers(0), [0.0; 3])],
        [],
    );
    assert_eq!(
        renderer.terrain.mesh_range(small, TerrainLayer::Solid),
        small_range,
        "a freed range is reused first-fit"
    );

    let (buffers_before, indices_before) = renderer
        .terrain
        .layer_buffers(TerrainLayer::Solid, red)
        .expect("resident solid arena");
    // Degenerate geometry far behind the camera; large enough to force both u16 arenas on `red`'s page to grow.
    let mut big_owners = Vec::new();
    for x in 2..6 {
        let owner = section(x, 0);
        let chunk_layers = TerrainSectionMeshLayers {
            opaque: vec![TerrainSectionMesh {
                section_y: 0,
                mesh: TerrainMesh {
                    vertices: vec![vertex([0.0, 0.0, -8.0]); 50_000],
                    indices: vec![0; 75_000],
                    source_sections: 1,
                    opaque_faces: 1,
                    ..TerrainMesh::default()
                },
            }],
            source_sections: 1,
            ..TerrainSectionMeshLayers::default()
        };
        renderer.update_terrain_section_mesh_layer_refs(
            3 + (x - 2) as usize,
            [(owner, 1, &chunk_layers, [0.0; 3])],
            [],
        );
        big_owners.push(owner);
    }
    let (buffers_after, indices_after) = renderer
        .terrain
        .layer_buffers(TerrainLayer::Solid, red)
        .expect("resident solid arena");
    assert_ne!(buffers_before, buffers_after, "the vertex arena grew");
    assert_ne!(indices_before, indices_after, "the index arena grew");
    let mut visible_owners = vec![red];
    visible_owners.extend_from_slice(&big_owners);
    renderer.set_terrain_section_states(1, &visible(&visible_owners, 1.0));
    let pixel = renderer
        .render_offscreen_frame()
        .expect("terrain frame")
        .pixel(16, 16);
    assert!(
        pixel[0] > pixel[2],
        "geometry uploaded before growth must survive the copy, got {pixel:?}"
    );
}

#[test]
fn a_fragmented_arena_at_its_size_limit_compacts_and_a_failed_upload_retries() {
    let Some(mut renderer) = crate::Renderer::new_offscreen(32, 32) else {
        return;
    };
    renderer.set_clear_color(crate::ClearColor {
        r: 0.0,
        g: 0.0,
        b: 1.0,
        a: 1.0,
    });
    renderer.set_camera_pose(Some(CameraPose {
        position: [0.0, 0.0, -3.0],
        y_rot: 0.0,
        x_rot: 0.0,
        eye_height: 0.0,
    }));
    renderer
        .upload_terrain_texture_atlas(1, 1, &[255; 4])
        .expect("white terrain atlas");
    renderer.terrain.limit_arenas(32, u32::MAX);
    let red = |position| {
        TerrainGpuVertex::pack(
            position,
            [0.5; 2],
            0x00F0_00F0,
            TerrainTint { r: 255, g: 0, b: 0 },
            1.0,
            1.0,
        )
    };
    // `count` vertices; only a red quad in front of the camera when `quad` is set.
    let layers = |count: usize, quad: bool| {
        let mut vertices = vec![terrain_vertex([0.0, 0.0, -8.0]); count];
        let mut indices = vec![0, 0, 0];
        if quad {
            vertices[..4].copy_from_slice(&[
                red([-0.75, -0.75, 0.0]),
                red([0.75, -0.75, 0.0]),
                red([0.75, 0.75, 0.0]),
                red([-0.75, 0.75, 0.0]),
            ]);
            indices = vec![0, 1, 2, 2, 3, 0, 0, 3, 2, 2, 1, 0];
        }
        TerrainSectionMeshLayers {
            opaque: vec![TerrainSectionMesh {
                section_y: 0,
                mesh: TerrainMesh {
                    vertices,
                    indices,
                    source_sections: 1,
                    opaque_faces: 2,
                    ..TerrainMesh::default()
                },
            }],
            source_sections: 1,
            ..TerrainSectionMeshLayers::default()
        }
    };
    let [a, b, c, d, e, f] = [-1, 0, 1, 2, 3, 4].map(|x| section(x, 0));
    let quarter = layers(8, false);
    let quad = layers(8, true);
    for (owner, layers) in [(a, &quarter), (b, &quad), (c, &quarter), (d, &quarter)] {
        renderer.update_terrain_section_mesh_layer_refs(1, [(owner, 1, layers, [0.0; 3])], []);
    }
    assert_eq!(
        renderer.terrain.mesh_range(d, TerrainLayer::Solid),
        Some((24, 18))
    );
    renderer.update_terrain_section_mesh_layer_refs(1, [], [a, c]);

    // 12 of 32 vertices fit only after the two freed quarters are packed together.
    let three_eighths = layers(12, false);
    renderer.update_terrain_section_mesh_layer_refs(1, [(e, 1, &three_eighths, [0.0; 3])], []);
    assert_eq!(
        renderer.terrain.mesh_range(b, TerrainLayer::Solid),
        Some((0, 3))
    );
    assert_eq!(
        renderer.terrain.mesh_range(d, TerrainLayer::Solid),
        Some((8, 18))
    );
    assert_eq!(
        renderer.terrain.mesh_range(e, TerrainLayer::Solid),
        Some((16, 0))
    );
    assert_eq!(renderer.counters().terrain_failed_owners, 0);
    renderer.set_terrain_section_states(1, &visible(&[b, d, e], 1.0));
    let pixel = renderer
        .render_offscreen_frame()
        .expect("terrain frame")
        .pixel(16, 16);
    assert!(
        pixel[0] > pixel[2],
        "geometry moved by the compaction must still draw, got {pixel:?}"
    );

    // 16 vertices do not fit the 4 left: the owner stays unrecorded and retries after a release.
    let large = layers(16, false);
    renderer.update_terrain_section_mesh_layer_refs(1, [(f, 1, &large, [0.0; 3])], []);
    assert_eq!(renderer.terrain.mesh_range(f, TerrainLayer::Solid), None);
    assert_eq!(renderer.counters().terrain_failed_owners, 1);
    assert!(renderer.terrain_retry_owners().is_empty());
    renderer.update_terrain_section_mesh_layer_refs(1, [], [e]);
    assert_eq!(renderer.terrain_retry_owners(), vec![f]);
    renderer.update_terrain_section_mesh_layer_refs(1, [(f, 1, &large, [0.0; 3])], []);
    assert_eq!(
        renderer.terrain.mesh_range(f, TerrainLayer::Solid),
        Some((16, 0))
    );
    assert_eq!(renderer.counters().terrain_failed_owners, 0);
    assert!(renderer.terrain_retry_owners().is_empty());
}

#[test]
fn incremental_terrain_residency_replaces_only_changed_section_owners() {
    let Some(mut renderer) = crate::Renderer::new_offscreen(16, 16) else {
        return;
    };
    let layers = triangle_layers(4);
    renderer.synchronize_terrain_section_mesh_layer_refs(
        2,
        [
            (chunk(-1), &[(4, 1)][..], &layers, [0.0; 3]),
            (chunk(0), &[(4, 1)][..], &layers, [0.0; 3]),
        ],
    );
    let one_owner_bytes = renderer.counters().upload_bytes / 2;
    assert_eq!(renderer.counters().terrain_changed_owners, 2);
    assert_eq!(renderer.counters().terrain_uploaded_owners, 2);
    assert_eq!(renderer.counters().terrain_vertices, 6);
    let east_range = renderer
        .terrain
        .mesh_range(section(0, 4), TerrainLayer::Solid);

    renderer.synchronize_terrain_section_mesh_layer_refs(
        2,
        [
            (chunk(-1), &[(4, 1)][..], &layers, [0.0; 3]),
            (chunk(0), &[(4, 1)][..], &layers, [0.0; 3]),
        ],
    );
    assert_eq!(renderer.counters().terrain_changed_owners, 0);
    assert_eq!(renderer.counters().terrain_uploaded_owners, 0);
    assert_eq!(renderer.counters().terrain_removed_owners, 0);
    assert_eq!(renderer.counters().upload_bytes, 0);

    renderer.synchronize_terrain_section_mesh_layer_refs(
        2,
        [
            (chunk(-1), &[(4, 2)][..], &layers, [0.0; 3]),
            (chunk(0), &[(4, 1)][..], &layers, [0.0; 3]),
        ],
    );
    assert_eq!(renderer.counters().terrain_changed_owners, 1);
    assert_eq!(renderer.counters().terrain_uploaded_owners, 1);
    assert_eq!(renderer.counters().terrain_removed_owners, 1);
    assert_eq!(renderer.counters().upload_bytes, one_owner_bytes);
    assert_eq!(renderer.counters().terrain_vertices, 6);
    assert_eq!(
        renderer
            .terrain
            .mesh_range(section(0, 4), TerrainLayer::Solid),
        east_range,
        "an unchanged sibling keeps its arena range"
    );

    renderer.synchronize_terrain_section_mesh_layer_refs(
        1,
        [(chunk(0), &[(4, 1)][..], &layers, [0.0; 3])],
    );
    assert_eq!(renderer.counters().terrain_changed_owners, 0);
    assert_eq!(renderer.counters().terrain_removed_owners, 1);
    assert_eq!(renderer.counters().terrain_vertices, 3);
    assert_eq!(renderer.terrain.revision(&section(-1, 4)), None);
    assert_eq!(renderer.terrain.revision(&section(0, 4)), Some(1));

    let next_level = TerrainChunkMeshOwner {
        level_generation: 8,
        ..chunk(0)
    };
    renderer.synchronize_terrain_section_mesh_layer_refs(
        1,
        [(next_level, &[(4, 1)][..], &layers, [0.0; 3])],
    );
    assert_eq!(renderer.counters().terrain_changed_owners, 1);
    assert_eq!(renderer.counters().terrain_uploaded_owners, 1);
    assert_eq!(renderer.counters().terrain_removed_owners, 1);
}

#[test]
fn recompiled_and_removed_owners_keep_the_native_fade_projection() {
    let Some(mut renderer) = crate::Renderer::new_offscreen(16, 16) else {
        return;
    };
    let layers = triangle_layers(4);
    let (west, east) = (section(-1, 4), section(0, 4));
    renderer.synchronize_terrain_section_mesh_layer_refs(
        2,
        [
            (chunk(-1), &[(4, 1)][..], &layers, [0.0; 3]),
            (chunk(0), &[(4, 1)][..], &layers, [0.0; 3]),
        ],
    );
    assert_eq!(
        renderer.counters().visible_sections,
        0,
        "new residency waits for the native membership/fade projection"
    );
    renderer.set_terrain_section_states(1, &visible(&[east], 0.4));

    renderer.update_terrain_section_mesh_layer_refs(2, [(west, 2, &layers, [0.0; 3])], []);
    assert_eq!(renderer.counters().terrain_changed_owners, 1);
    assert_eq!(renderer.counters().terrain_uploaded_owners, 1);
    assert_eq!(renderer.counters().terrain_removed_owners, 1);
    assert_eq!(renderer.counters().visible_sections, 1);
    assert_eq!(renderer.terrain.fade(east), Some(0.4));
    assert_eq!(renderer.terrain.revision(&east), Some(1));

    renderer.update_terrain_section_mesh_layer_refs(2, [(east, 2, &layers, [0.0; 3])], []);
    assert_eq!(renderer.counters().visible_sections, 1);
    assert_eq!(renderer.terrain.fade(east), Some(0.4));

    renderer.update_terrain_section_mesh_layer_refs(1, [], [east]);
    assert_eq!(renderer.counters().terrain_changed_owners, 0);
    assert_eq!(renderer.counters().terrain_removed_owners, 1);
    assert_eq!(renderer.counters().visible_sections, 0);
    renderer.update_terrain_section_mesh_layer_refs(2, [(east, 3, &layers, [0.0; 3])], []);
    assert_eq!(
        renderer.terrain.fade(east),
        Some(1.0),
        "a re-admitted owner starts unfaded and culled"
    );

    renderer.set_terrain_section_states(3, &visible(&[east], 0.4));
    let replacement = section(1, 4);
    renderer.update_terrain_section_mesh_layer_refs(
        2,
        [(replacement, 1, &layers, [0.0; 3])],
        [east],
    );
    prepare_test_draws(&mut renderer);
    assert!(renderer.terrain.layer_draws(TerrainLayer::Solid).is_empty());
    assert_eq!(renderer.terrain.fade(replacement), Some(1.0));

    renderer.set_terrain_section_states(4, &visible(&[west], 0.4));
    type SynchronizedSectionLayerRef<'a> = (
        TerrainChunkMeshOwner,
        &'a [(i32, u64)],
        &'a TerrainSectionMeshLayers,
        [f32; 3],
    );
    let no_chunks: [SynchronizedSectionLayerRef<'_>; 0] = [];
    renderer.synchronize_terrain_section_mesh_layer_refs(0, no_chunks);
    assert_eq!(renderer.counters().visible_sections, 0);
    assert_eq!(renderer.counters().uploaded_sections, 0);
    assert_eq!(renderer.counters().resident_bytes, 0);
}

#[test]
fn translucent_camera_resort_uploads_indices_without_replacing_vertices() {
    let Some(mut renderer) = crate::Renderer::new_offscreen(16, 16) else {
        return;
    };
    let owner = section(0, 0);
    renderer.synchronize_terrain_section_mesh_layer_refs(
        1,
        [(
            chunk(0),
            &[(0, 1)][..],
            &translucent_layers([0]),
            [0.5, 0.5, -4.0],
        )],
    );
    renderer.set_terrain_section_states(1, &visible(&[owner], 1.0));
    let vertex_upload_bytes = renderer.counters().terrain_vertex_upload_bytes;

    renderer.set_camera_pose(Some(CameraPose {
        position: [0.5, 0.5, 4.0],
        y_rot: 0.0,
        x_rot: 0.0,
        eye_height: 0.0,
    }));

    assert_eq!(renderer.counters().terrain_translucent_resort_owners, 1);
    assert_eq!(
        renderer.counters().terrain_translucent_resort_index_bytes,
        12 * size_of::<u16>() as u64
    );
    assert_eq!(
        renderer.counters().terrain_vertex_upload_bytes,
        vertex_upload_bytes
    );
    assert_eq!(renderer.counters().terrain_changed_owners, 1);
}

#[test]
fn translucent_camera_resort_drains_block_boundary_work_over_updates() {
    let Some(mut renderer) = crate::Renderer::new_offscreen(16, 16) else {
        return;
    };
    let revisions = [(0, 1), (1, 1), (2, 1), (3, 1), (4, 1)];
    renderer.synchronize_terrain_section_mesh_layer_refs(
        5,
        [(
            chunk(0),
            &revisions[..],
            &translucent_layers(0..5),
            [0.5, 32.5, -4.0],
        )],
    );
    let owners: Vec<_> = (0..5).map(|section_y| section(0, section_y)).collect();
    renderer.set_terrain_section_states(1, &visible(&owners, 1.0));

    let mut completed = 0;
    for x in [0.5, 0.6, 0.7, 0.8, 0.9, 0.95] {
        renderer.set_camera_pose(Some(CameraPose {
            position: [x, 32.5, 4.0],
            y_rot: 0.0,
            x_rot: 0.0,
            eye_height: 0.0,
        }));
        let resorts = renderer.counters().terrain_translucent_resort_owners;
        assert!(resorts <= 1, "one resort per camera update");
        completed += resorts;
    }
    assert_eq!(completed, 5, "every scheduled section drains exactly once");
}

#[test]
fn translucent_camera_resort_drains_while_camera_is_stationary() {
    let Some(mut renderer) = crate::Renderer::new_offscreen(16, 16) else {
        return;
    };
    let revisions = [(0, 1), (1, 1), (2, 1), (3, 1), (4, 1)];
    renderer.synchronize_terrain_section_mesh_layer_refs(
        5,
        [(
            chunk(0),
            &revisions[..],
            &translucent_layers(0..5),
            [0.5, 32.5, -4.0],
        )],
    );
    let owners: Vec<_> = (0..5).map(|section_y| section(0, section_y)).collect();
    renderer.set_terrain_section_states(1, &visible(&owners, 1.0));

    let fixed_frame = crate::RendererCameraFrame {
        pose: Some(CameraPose {
            position: [0.5, 32.5, 4.0],
            y_rot: 0.0,
            x_rot: 0.0,
            eye_height: 0.0,
        }),
        ..crate::RendererCameraFrame::default()
    };
    let mut completed = 0;
    for _ in 0..6 {
        renderer.set_camera_frame(fixed_frame);
        let resorts = renderer.counters().terrain_translucent_resort_owners;
        assert!(resorts <= 1, "one resort per camera frame");
        completed += resorts;
    }
    assert_eq!(
        completed, 5,
        "queued translucent resorts must keep draining even while the camera is stationary"
    );
}

#[test]
fn translucent_point_of_view_matches_section_coordinates() {
    let owner = TerrainSectionMeshOwner {
        chunk: TerrainChunkMeshOwner {
            level_generation: 1,
            chunk_x: -2,
            chunk_z: 4,
        },
        section_y: 7,
    };
    assert_eq!(
        translucency_point_of_view([-31.5, 127.9, 64.0], owner),
        [0, 0, 0]
    );
    assert_eq!(
        translucency_point_of_view([100.0, 0.0, 0.0], owner),
        [1, -1, -1]
    );
}

#[test]
fn terrain_renders_identically_at_30m_world_border_coordinates() {
    let render_at = |chunk_x: i32, section_y: i32, chunk_z: i32| -> Option<Vec<u8>> {
        let mut renderer = crate::Renderer::new_offscreen(48, 48)?;
        renderer.set_clear_color(crate::ClearColor {
            r: 0.0,
            g: 0.0,
            b: 1.0,
            a: 1.0,
        });
        renderer.set_camera_pose(Some(CameraPose {
            position: [
                (chunk_x * 16) as f32,
                (section_y * 16) as f32,
                (chunk_z * 16) as f32,
            ],
            y_rot: 0.0,
            x_rot: 0.0,
            eye_height: 0.0,
        }));
        renderer
            .upload_terrain_texture_atlas(1, 1, &[255; 4])
            .expect("white terrain atlas");
        let vertex = |position| {
            TerrainGpuVertex::pack(
                position,
                [0.5; 2],
                0x00F0_00F0,
                TerrainTint {
                    r: 220,
                    g: 96,
                    b: 32,
                },
                1.0,
                1.0,
            )
        };
        let owner = TerrainSectionMeshOwner {
            chunk: TerrainChunkMeshOwner {
                level_generation: 1,
                chunk_x,
                chunk_z,
            },
            section_y,
        };
        let layers = TerrainSectionMeshLayers {
            opaque: vec![TerrainSectionMesh {
                section_y,
                mesh: TerrainMesh {
                    // Sub-block coordinates (`-0.375..0.375`) collapse to zero area under f32
                    // world-space positions at 30,000,000 (`1 ULP == 2.0`), so matching origin
                    // pixels proves exact integer section-origin subtraction in the vertex shader.
                    vertices: vec![
                        vertex([-0.375, -0.375, 2.0]),
                        vertex([0.375, -0.375, 2.0]),
                        vertex([0.375, 0.375, 2.0]),
                        vertex([-0.375, 0.375, 2.0]),
                    ],
                    indices: vec![0, 1, 2, 2, 3, 0, 0, 3, 2, 2, 1, 0],
                    source_sections: 1,
                    opaque_faces: 2,
                    ..TerrainMesh::default()
                },
            }],
            source_sections: 1,
            ..TerrainSectionMeshLayers::default()
        };
        renderer.update_terrain_section_mesh_layer_refs(1, [(owner, 1, &layers, [0.0; 3])], []);
        renderer.set_terrain_section_states(1, &visible(&[owner], 1.0));
        let frame = renderer.render_offscreen_frame().expect("terrain frame");
        assert!(frame.pixel(24, 24)[0] > 180);
        Some(frame.rgba)
    };
    let Some(origin_rgba) = render_at(0, 0, 0) else {
        return;
    };
    let border_rgba = render_at(1_875_000, 20, -1_875_000).expect("world-border terrain frame");
    assert_eq!(origin_rgba, border_rgba);
}

#[test]
fn large_sections_over_65536_vertices_fall_back_to_u32_terrain_indices() {
    let Some(mut renderer) = crate::Renderer::new_offscreen(32, 32) else {
        return;
    };
    renderer.set_clear_color(crate::ClearColor {
        r: 0.0,
        g: 0.0,
        b: 1.0,
        a: 1.0,
    });
    renderer.set_camera_pose(Some(CameraPose {
        position: [0.0, 0.0, -3.0],
        y_rot: 0.0,
        x_rot: 0.0,
        eye_height: 0.0,
    }));
    renderer
        .upload_terrain_texture_atlas(1, 1, &[255; 4])
        .expect("white terrain atlas");
    let red = |position| {
        TerrainGpuVertex::pack(
            position,
            [0.5; 2],
            0x00F0_00F0,
            TerrainTint { r: 255, g: 0, b: 0 },
            1.0,
            1.0,
        )
    };
    // 65,540 vertices > u16::MAX+1: the final visible quad uses vertex indices 65,536..=65,539.
    let mut vertices = vec![terrain_vertex([0.0, 0.0, -8.0]); 65_540];
    vertices[65_536..].copy_from_slice(&[
        red([-0.75, -0.75, 0.0]),
        red([0.75, -0.75, 0.0]),
        red([0.75, 0.75, 0.0]),
        red([-0.75, 0.75, 0.0]),
    ]);
    let owner = section(0, 0);
    let layers = TerrainSectionMeshLayers {
        translucent: vec![TerrainSectionMesh {
            section_y: 0,
            mesh: TerrainMesh {
                vertices,
                indices: vec![
                    65_536, 65_537, 65_538, 65_538, 65_539, 65_536, 65_536, 65_539, 65_538, 65_538,
                    65_537, 65_536,
                ],
                source_sections: 1,
                translucent_faces: 1,
                ..TerrainMesh::default()
            },
        }],
        source_sections: 1,
        ..TerrainSectionMeshLayers::default()
    };
    renderer.update_terrain_section_mesh_layer_refs(1, [(owner, 1, &layers, [0.0; 3])], []);
    assert_eq!(
        renderer.counters().terrain_index_upload_bytes,
        12 * size_of::<u32>() as u64
    );
    renderer.set_terrain_section_states(1, &visible(&[owner], 1.0));
    let pixel = renderer
        .render_offscreen_frame()
        .expect("terrain frame")
        .pixel(16, 16);
    assert!(
        pixel[0] > pixel[2],
        "quad at indices 65,536..=65,539 must render via u32 fallback, got {pixel:?}"
    );
}

#[test]
fn large_terrain_arena_grow_and_high_base_vertex_render_and_readback() {
    fn read_gpu_buffer(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        buffer: &wgpu::Buffer,
    ) -> Vec<u8> {
        let size = buffer.size();
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("test-terrain-readback"),
            size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("test-terrain-readback"),
        });
        encoder.copy_buffer_to_buffer(buffer, 0, &staging, 0, size);
        queue.submit(Some(encoder.finish()));
        let slice = staging.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv().unwrap().unwrap();
        let bytes = slice.get_mapped_range().unwrap().to_vec();
        staging.unmap();
        bytes
    }

    let mut report = Vec::<String>::new();
    let mut failed = false;

    // Sub-probe A: StagingBelt + GpuArena::grow (2 MiB -> 4 MiB -> 8 MiB) + holes + fades readback.
    {
        let Some(mut renderer) = crate::Renderer::new_offscreen_with_indirect_draws(64, 64, false)
        else {
            return;
        };
        renderer.set_clear_color(crate::ClearColor {
            r: 0.0,
            g: 0.0,
            b: 1.0,
            a: 1.0,
        });
        renderer.set_camera_pose(Some(CameraPose {
            position: [0.0, 0.0, -3.0],
            y_rot: 0.0,
            x_rot: 0.0,
            eye_height: 0.0,
        }));
        renderer
            .upload_terrain_texture_atlas(1, 1, &[255; 4])
            .expect("white terrain atlas");

        let make_sig_mesh = |section_id: u32, quad_count: usize| -> TerrainSectionMeshLayers {
            let mut vertices = Vec::with_capacity(quad_count * 4);
            for i in 0..(quad_count * 4) {
                let tag = section_id.wrapping_mul(131).wrapping_add(i as u32);
                vertices.push(TerrainGpuVertex {
                    pos_light: [
                        (tag & 0x7fff) as i16,
                        ((tag >> 1) & 0x7fff) as i16,
                        ((tag >> 2) & 0x7fff) as i16,
                        ((tag >> 3) & 0x7fff) as i16,
                    ],
                    color: [
                        (section_id & 0xff) as u8,
                        ((section_id >> 8) & 0xff) as u8,
                        (i & 0xff) as u8,
                        255,
                    ],
                    uv: [(tag & 0xffff) as u16, ((tag >> 4) & 0xffff) as u16],
                });
            }
            TerrainSectionMeshLayers {
                opaque: vec![TerrainSectionMesh {
                    section_y: 0,
                    mesh: TerrainMesh {
                        vertices,
                        indices: Vec::new(),
                        shared_quad_indices: true,
                        source_sections: 1,
                        opaque_faces: quad_count,
                        ..TerrainMesh::default()
                    },
                }],
                source_sections: 1,
                ..TerrainSectionMeshLayers::default()
            }
        };

        let mut expected_meshes: Vec<(TerrainSectionMeshOwner, Vec<TerrainGpuVertex>)> = Vec::new();
        let total_sections = 380u32;
        for batch in 0..20u32 {
            let start = batch * 19;
            let end = (start + 19).min(total_sections);
            let mut batch_layers = Vec::new();
            for id in start..end {
                let owner = section(id as i32, 0);
                let layers = make_sig_mesh(id + 1, 256); // 1024 vertices each
                expected_meshes.push((owner, layers.opaque[0].mesh.vertices.clone()));
                batch_layers.push((owner, 1u64, layers));
            }
            let removed: Vec<_> = if batch == 10 {
                (20..40).map(|id| section(id, 0)).collect()
            } else {
                Vec::new()
            };
            if !removed.is_empty() {
                expected_meshes.retain(|(o, _)| !removed.contains(o));
            }
            renderer.update_terrain_section_mesh_layer_refs(
                expected_meshes.len(),
                batch_layers
                    .iter()
                    .map(|(o, rev, l)| (*o, *rev, l, [0.0; 3])),
                removed,
            );
        }
        // Upload a late 32-vertex section (like (0, 4, 0) in E2E) after 8 MiB growth.
        let late_owner = section(999, 0);
        let late_layers = make_sig_mesh(999, 8);
        expected_meshes.push((late_owner, late_layers.opaque[0].mesh.vertices.clone()));
        renderer.update_terrain_section_mesh_layer_refs(
            expected_meshes.len(),
            [(late_owner, 1, &late_layers, [0.0; 3])],
            [],
        );

        let visible_owners: Vec<_> = expected_meshes
            .iter()
            .step_by(20)
            .map(|(o, _)| *o)
            .chain(std::iter::once(late_owner))
            .collect();
        renderer.set_terrain_section_states(1, &visible(&visible_owners, 1.0));
        for _ in 0..4 {
            let _ = renderer.render_offscreen_frame().expect("probe A frame");
        }

        let (vbuf, _ibuf) = renderer
            .terrain
            .layer_buffers(TerrainLayer::Solid, late_owner)
            .expect("solid vertex buffer");
        let gpu_vbytes = read_gpu_buffer(&renderer.device, &renderer.queue, &vbuf);
        let gpu_verts: &[TerrainGpuVertex] = bytemuck::cast_slice(&gpu_vbytes);
        let mut mismatched_sections = 0usize;
        let mut sample_mismatches = Vec::new();
        for (owner, expected) in &expected_meshes {
            let (first_vertex, _) = renderer
                .terrain
                .mesh_range(*owner, TerrainLayer::Solid)
                .expect("resident solid mesh");
            let actual = &gpu_verts[first_vertex as usize..first_vertex as usize + expected.len()];
            if actual != expected.as_slice() {
                mismatched_sections += 1;
                if sample_mismatches.len() < 5 {
                    let diff_idx = actual
                        .iter()
                        .zip(expected)
                        .position(|(a, b)| a != b)
                        .unwrap_or(0);
                    sample_mismatches.push(format!(
                        "owner=({},{}) first_vertex={} diff_idx={} got={:?} want={:?}",
                        owner.chunk.chunk_x,
                        owner.section_y,
                        first_vertex,
                        diff_idx,
                        actual[diff_idx],
                        expected[diff_idx]
                    ));
                }
            }
        }
        let fade_buf = renderer.terrain.fade_buffer().expect("fade buffer");
        let gpu_fbytes = read_gpu_buffer(&renderer.device, &renderer.queue, &fade_buf);
        let gpu_fades: &[crate::gpu::TerrainSectionInstance] = bytemuck::cast_slice(&gpu_fbytes);
        let mut mismatched_fades = 0usize;
        for (owner, _) in &expected_meshes {
            let slot = renderer.terrain.slot_of(*owner).expect("slot") as usize;
            let want_origin = [owner.chunk.chunk_x * 16, owner.section_y * 16, 0];
            let got = gpu_fades[slot];
            if got.origin_blocks != want_origin || got.visibility != 1.0 {
                mismatched_fades += 1;
            }
        }
        report.push(format!(
            "ProbeA(readback): sections={} vbuf_bytes={} mismatched_sections={} mismatched_fades={} samples={:?}",
            expected_meshes.len(),
            vbuf.size(),
            mismatched_sections,
            mismatched_fades,
            sample_mismatches
        ));
        if mismatched_sections > 0 || mismatched_fades > 0 {
            failed = true;
        }
    }

    // Sub-probe B: base_vertex render matrix (u16 shared quads vs u32 non-shared) x (direct vs RenderBundle).
    for use_u32 in [false, true] {
        let Some(mut renderer) = crate::Renderer::new_offscreen_with_indirect_draws(64, 64, false)
        else {
            return;
        };
        renderer.set_clear_color(crate::ClearColor {
            r: 0.0,
            g: 0.0,
            b: 1.0,
            a: 1.0,
        });
        renderer.set_camera_pose(Some(CameraPose {
            position: [0.0, 0.0, -3.0],
            y_rot: 0.0,
            x_rot: 0.0,
            eye_height: 0.0,
        }));
        renderer
            .upload_terrain_texture_atlas(1, 1, &[255; 4])
            .expect("white terrain atlas");

        let make_red_quad = |filler_quads: usize| -> TerrainSectionMeshLayers {
            let red = |position| {
                TerrainGpuVertex::pack(
                    position,
                    [0.5; 2],
                    0x00F0_00F0,
                    TerrainTint { r: 255, g: 0, b: 0 },
                    1.0,
                    1.0,
                )
            };
            let mut vertices = Vec::with_capacity((filler_quads + 2) * 4);
            // Both windings so front/back face culling never hides the quad.
            vertices.extend_from_slice(&[
                red([-1.5, -1.5, 0.0]),
                red([1.5, -1.5, 0.0]),
                red([1.5, 1.5, 0.0]),
                red([-1.5, 1.5, 0.0]),
                red([-1.5, -1.5, 0.0]),
                red([-1.5, 1.5, 0.0]),
                red([1.5, 1.5, 0.0]),
                red([1.5, -1.5, 0.0]),
            ]);
            for _ in 0..filler_quads {
                vertices.extend_from_slice(&[
                    terrain_vertex([0.0, 0.0, -8.0]),
                    terrain_vertex([0.0, 0.0, -8.0]),
                    terrain_vertex([0.0, 0.0, -8.0]),
                    terrain_vertex([0.0, 0.0, -8.0]),
                ]);
            }
            let (indices, shared_quad_indices) = if use_u32 {
                // Odd index count forces use_u16 = false on this page.
                (vec![0, 1, 2, 2, 3, 0, 4, 5, 6, 6, 7, 4, 0, 0, 0], false)
            } else {
                (Vec::new(), true)
            };
            TerrainSectionMeshLayers {
                opaque: vec![TerrainSectionMesh {
                    section_y: 0,
                    mesh: TerrainMesh {
                        vertices,
                        indices,
                        shared_quad_indices,
                        source_sections: 1,
                        opaque_faces: filler_quads + 2,
                        ..TerrainMesh::default()
                    },
                }],
                source_sections: 1,
                ..TerrainSectionMeshLayers::default()
            }
        };

        let target_offsets = [0usize, 20_000, 65_520, 70_000, 140_000, 270_000];
        let mut probe_owners = Vec::new();
        let mut next_chunk_x = 0i32;
        let mut total_verts = 0usize;
        for &target in &target_offsets {
            while total_verts < target {
                let remaining = target - total_verts;
                let filler_quads = (remaining / 4).clamp(1, 2_500);
                let owner = section(next_chunk_x, 1);
                next_chunk_x += 1;
                let mut layers = make_red_quad(filler_quads);
                layers.opaque[0].section_y = 1;
                total_verts += layers.opaque[0].mesh.vertices.len();
                renderer.update_terrain_section_mesh_layer_refs(
                    next_chunk_x as usize,
                    [(owner, 1, &layers, [0.0; 3])],
                    [],
                );
            }
            let probe_chunk_x = probe_owners.len() as i32;
            let probe_owner = section(probe_chunk_x, 0);
            let layers = make_red_quad(0);
            total_verts += layers.opaque[0].mesh.vertices.len();
            renderer.update_terrain_section_mesh_layer_refs(
                (next_chunk_x as usize) + probe_owners.len() + 1,
                [(probe_owner, 1, &layers, [0.0; 3])],
                [],
            );
            probe_owners.push(probe_owner);
        }

        let mut state_rev = 1u64;
        for &probe_owner in &probe_owners {
            let (base_vertex, _) = renderer
                .terrain
                .mesh_range(probe_owner, TerrainLayer::Solid)
                .expect("probe mesh range");
            renderer.set_camera_pose(Some(CameraPose {
                position: [(probe_owner.chunk.chunk_x * 16) as f32, 0.0, -3.0],
                y_rot: 0.0,
                x_rot: 0.0,
                eye_height: 0.0,
            }));
            renderer.set_terrain_section_states(state_rev, &visible(&[probe_owner], 1.0));
            state_rev += 1;
            let frame1 = renderer.render_offscreen_frame().expect("direct frame");
            let px1 = frame1.pixel(32, 32);
            let _ = renderer.render_offscreen_frame().expect("frame 2");
            let _ = renderer.render_offscreen_frame().expect("frame 3");
            let frame4 = renderer.render_offscreen_frame().expect("bundle frame");
            let px4 = frame4.pixel(32, 32);
            let bundle_ok = renderer.terrain.solid_bundle_present();
            let ok1 = px1[0] > 180 && px1[2] < 50;
            let ok4 = px4[0] > 180 && px4[2] < 50;
            report.push(format!(
                "ProbeB(use_u32={use_u32}): base_vertex={base_vertex} direct_px={px1:?}(ok={ok1}) bundle_px={px4:?}(ok={ok4},bundle={bundle_ok})"
            ));
            if !ok1 || !ok4 {
                failed = true;
            }
        }

        // Simultaneous multi-draw switching across low (< 65,536) and high (>= 270,000) base_vertex
        // windows inside one render pass and one cached RenderBundle.
        let low_owner = section(20, 2);
        let high_owner = section(19, 2);
        let make_shifted_quad = |section_y: i32, x_min: f32, x_max: f32, tint: TerrainTint| {
            let v =
                |position| TerrainGpuVertex::pack(position, [0.5; 2], 0x00F0_00F0, tint, 1.0, 1.0);
            let vertices = vec![
                v([x_min, -1.5, 0.0]),
                v([x_max, -1.5, 0.0]),
                v([x_max, 1.5, 0.0]),
                v([x_min, 1.5, 0.0]),
                v([x_min, -1.5, 0.0]),
                v([x_min, 1.5, 0.0]),
                v([x_max, 1.5, 0.0]),
                v([x_max, -1.5, 0.0]),
            ];
            let (indices, shared_quad_indices) = if use_u32 {
                (vec![0, 1, 2, 2, 3, 0, 4, 5, 6, 6, 7, 4, 0, 0, 0], false)
            } else {
                (Vec::new(), true)
            };
            TerrainSectionMeshLayers {
                opaque: vec![TerrainSectionMesh {
                    section_y,
                    mesh: TerrainMesh {
                        vertices,
                        indices,
                        shared_quad_indices,
                        source_sections: 1,
                        opaque_faces: 2,
                        ..TerrainMesh::default()
                    },
                }],
                source_sections: 1,
                ..TerrainSectionMeshLayers::default()
            }
        };
        // Free probe_owners[0] at base_vertex 0 so low_owner allocates inside the low window while
        // high_owner allocates at the end (> 270,000).
        let low_layers = make_shifted_quad(2, 0.25, 2.0, TerrainTint { r: 255, g: 0, b: 0 });
        let high_layers = make_shifted_quad(2, 14.0, 15.75, TerrainTint { r: 0, g: 255, b: 0 });
        renderer.update_terrain_section_mesh_layer_refs(
            501,
            [
                (low_owner, 1, &low_layers, [0.0; 3]),
                (high_owner, 1, &high_layers, [0.0; 3]),
            ],
            [probe_owners[0]],
        );
        let (low_base, _) = renderer
            .terrain
            .mesh_range(low_owner, TerrainLayer::Solid)
            .expect("low multi-draw range");
        let (high_base, _) = renderer
            .terrain
            .mesh_range(high_owner, TerrainLayer::Solid)
            .expect("high multi-draw range");
        assert!(low_base < 65_536 && high_base >= 270_000);
        renderer.set_camera_pose(Some(CameraPose {
            position: [20.0 * 16.0, 32.0, -3.0],
            y_rot: 0.0,
            x_rot: 0.0,
            eye_height: 0.0,
        }));
        renderer.set_terrain_section_states(state_rev, &visible(&[high_owner, low_owner], 1.0));
        state_rev += 1;
        let mf1 = renderer.render_offscreen_frame().expect("multi direct");
        let _ = renderer.render_offscreen_frame().expect("multi f2");
        let _ = renderer.render_offscreen_frame().expect("multi f3");
        let mf4 = renderer.render_offscreen_frame().expect("multi bundle");
        // Camera looks +Z, so +X (low_owner, red) projects to left and -X (high_owner, green) to right.
        let (m1_left, m1_right) = (mf1.pixel(16, 32), mf1.pixel(48, 32));
        let (m4_left, m4_right) = (mf4.pixel(16, 32), mf4.pixel(48, 32));
        let m1_ok = m1_left[0] > 180 && m1_right[1] > 180;
        let m4_ok = m4_left[0] > 180 && m4_right[1] > 180;
        report.push(format!(
            "ProbeB-multi(use_u32={use_u32}): low={low_base} high={high_base} direct=({m1_left:?},{m1_right:?},ok={m1_ok}) bundle=({m4_left:?},{m4_right:?},ok={m4_ok})"
        ));
        if !m1_ok || !m4_ok {
            failed = true;
        }

        // Late upload after bundle was compiled.
        let late_owner = section(6, 0);
        let late_layers = make_red_quad(0);
        renderer.update_terrain_section_mesh_layer_refs(
            502,
            [(late_owner, 1, &late_layers, [0.0; 3])],
            [],
        );
        let (late_base, _) = renderer
            .terrain
            .mesh_range(late_owner, TerrainLayer::Solid)
            .expect("late probe range");
        renderer.set_camera_pose(Some(CameraPose {
            position: [(late_owner.chunk.chunk_x * 16) as f32, 0.0, -3.0],
            y_rot: 0.0,
            x_rot: 0.0,
            eye_height: 0.0,
        }));
        renderer.set_terrain_section_states(state_rev, &visible(&[late_owner], 1.0));
        let frame1 = renderer.render_offscreen_frame().expect("late direct");
        let px1 = frame1.pixel(32, 32);
        let _ = renderer.render_offscreen_frame().expect("late f2");
        let _ = renderer.render_offscreen_frame().expect("late f3");
        let frame4 = renderer.render_offscreen_frame().expect("late bundle");
        let px4 = frame4.pixel(32, 32);
        let ok1 = px1[0] > 180 && px1[2] < 50;
        let ok4 = px4[0] > 180 && px4[2] < 50;
        report.push(format!(
            "ProbeB-late(use_u32={use_u32}): base_vertex={late_base} direct_px={px1:?}(ok={ok1}) bundle_px={px4:?}(ok={ok4})"
        ));
        if !ok1 || !ok4 {
            failed = true;
        }
    }

    assert!(
        !failed,
        "Terrain high base_vertex probe failed:\n{}",
        report.join("\n")
    );
}
