//! The primed heightmaps an ordinary column keeps between packets.

use super::ChunkStore;
use bbb_protocol::heightmap_types::{
    VANILLA_HEIGHTMAP_MOTION_BLOCKING_ID, VANILLA_HEIGHTMAP_MOTION_BLOCKING_NO_LEAVES_ID,
    VANILLA_HEIGHTMAP_OCEAN_FLOOR_ID, VANILLA_HEIGHTMAP_WORLD_SURFACE_ID,
};
use bbb_server_types::chunk_data::feature_heightmaps::FeatureHeightmaps;

const BIOME: i32 = 3;

fn flat_store() -> ChunkStore {
    ChunkStore::new(
        crate::world_creation::default_overworld_level_source().unwrap(),
        BIOME,
    )
}

#[test]
fn ordinary_packet_heightmaps_follow_column_edits() {
    let mut store = flat_store();
    store.try_ensure_served_full_column(0, 0).unwrap();
    store.flush_live_relights().unwrap();
    let expected = FeatureHeightmaps::prime(store.column(0, 0).unwrap());
    let (min_y, height) = {
        let column = store.column(0, 0).unwrap();
        (column.min_y(), column.section_count() * 16)
    };
    let packed = |maps: &FeatureHeightmaps, kind_id: i32| {
        maps.packed_values(kind_id, min_y, height, "test").unwrap()
    };
    let first = store.full_chunk_packet_data(0, 0).unwrap();
    for map in &first.heightmaps {
        assert_eq!(map.data, packed(&expected, map.kind_id));
    }

    assert_lookups_match_scans(&store);
    assert_eq!(store.full_chunk_packet_data(0, 0).unwrap(), first);

    // Raising the surface of one column moves its heightmap on the next packet.
    let column = store.column(0, 0).unwrap();
    let surface =
        FeatureHeightmaps::scan_first_available(column, VANILLA_HEIGHTMAP_WORLD_SURFACE_ID, 3, 5)
            .unwrap();
    let top_state = column.get_block_state(3, surface - 1, 5).unwrap();
    assert!(store
        .set_block_state(3, surface + 2, 5, top_state)
        .is_some());
    store.flush_live_relights().unwrap();
    let raised = FeatureHeightmaps::prime(store.column(0, 0).unwrap());
    assert_ne!(raised, expected);
    let second = store.full_chunk_packet_data(0, 0).unwrap();
    for map in &second.heightmaps {
        assert_eq!(map.data, packed(&raised, map.kind_id));
    }
    assert_lookups_match_scans(&store);
}

fn assert_lookups_match_scans(store: &ChunkStore) {
    let column = store.column(0, 0).unwrap();
    for kind_id in [
        VANILLA_HEIGHTMAP_WORLD_SURFACE_ID,
        VANILLA_HEIGHTMAP_OCEAN_FLOOR_ID,
        VANILLA_HEIGHTMAP_MOTION_BLOCKING_ID,
        VANILLA_HEIGHTMAP_MOTION_BLOCKING_NO_LEAVES_ID,
    ] {
        for x in 0..16 {
            for z in 0..16 {
                assert_eq!(
                    store.final_heightmap_first_available(0, 0, kind_id, x, z),
                    FeatureHeightmaps::scan_first_available(column, kind_id, x, z),
                    "kind {kind_id} at [{x},{z}]"
                );
            }
        }
    }
}

#[test]
fn ordinary_packet_heightmaps_track_custom_solid_and_non_solid_blocks() {
    use bbb_protocol::content_registry::{ContentRegistryBuilder, ModBlockRegistration};
    use std::sync::Arc;

    let mut builder = ContentRegistryBuilder::new();
    builder.register_block(ModBlockRegistration {
        resource_id: "modtest:roof".to_string(),
        state_count: 1,
        light_emission: 0,
        destroy_speed: 1.0,
        full_cube_collision: true,
        dynamic_light_rgb: None,
    });
    builder.register_block(ModBlockRegistration {
        resource_id: "modtest:mist".to_string(),
        state_count: 1,
        light_emission: 0,
        destroy_speed: 0.0,
        full_cube_collision: false,
        dynamic_light_rgb: None,
    });
    let registry = Arc::new(builder.freeze_for_session().unwrap());
    let roof = registry
        .block_by_resource_id("modtest:roof")
        .unwrap()
        .first_state_id;
    let mist = registry
        .block_by_resource_id("modtest:mist")
        .unwrap()
        .first_state_id;

    let mut store = flat_store();
    store.install_content_registry(Arc::clone(&registry));
    store.try_ensure_served_full_column(0, 0).unwrap();
    store.flush_live_relights().unwrap();

    let base_surface = store
        .final_heightmap_first_available(0, 0, VANILLA_HEIGHTMAP_MOTION_BLOCKING_ID, 4, 6)
        .unwrap();
    let roof_y = base_surface + 3;
    let mist_y = roof_y + 2;
    assert!(store.set_block_state(4, roof_y, 6, roof).is_some());
    assert!(store.set_block_state(4, mist_y, 6, mist).is_some());
    store.flush_live_relights().unwrap();

    assert_eq!(
        store.final_heightmap_first_available(0, 0, VANILLA_HEIGHTMAP_WORLD_SURFACE_ID, 4, 6),
        Some(mist_y + 1)
    );
    for kind_id in [
        VANILLA_HEIGHTMAP_OCEAN_FLOOR_ID,
        VANILLA_HEIGHTMAP_MOTION_BLOCKING_ID,
        VANILLA_HEIGHTMAP_MOTION_BLOCKING_NO_LEAVES_ID,
    ] {
        assert_eq!(
            store.final_heightmap_first_available(0, 0, kind_id, 4, 6),
            Some(roof_y + 1),
            "kind {kind_id}"
        );
    }

    let expected = FeatureHeightmaps::prime_with_registry(store.column(0, 0).unwrap(), &registry);
    let column = store.column(0, 0).unwrap();
    let min_y = column.min_y();
    let height = column.section_count() * 16;
    let packet = store.full_chunk_packet_data(0, 0).unwrap();
    for map in &packet.heightmaps {
        assert_eq!(
            map.data,
            expected
                .packed_values(map.kind_id, min_y, height, "test")
                .unwrap()
        );
    }
}
