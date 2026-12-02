use super::*;

#[test]
fn multipart_many_weighted_selectors_do_not_overflow_combination_or_seeded_resolution() {
    let root = unique_temp_dir("multipart-weighted-overflow");
    let asset_root = root
        .join("sources")
        .join(MC_VERSION)
        .join("assets")
        .join("minecraft");
    for (name, texture) in [("a", "minecraft:block/a"), ("b", "minecraft:block/b")] {
        write_json(
            &asset_root
                .join("models")
                .join("block")
                .join(format!("{name}.json")),
            &format!(
                r##"{{
                    "textures": {{ "all": "{texture}" }},
                    "elements": [{{
                        "from": [0, 0, 0],
                        "to": [16, 8, 16],
                        "faces": {{
                            "north": {{ "texture": "#all" }}
                        }}
                    }}]
                }}"##
            ),
        );
    }
    // 80 selectors * 2 weighted variants = 2^80 combinations (overflows usize).
    let selectors = (0..80)
        .map(|_| {
            r#"{ "apply": [
                { "model": "minecraft:block/a", "weight": 1 },
                { "model": "minecraft:block/b", "weight": 1 }
            ] }"#
        })
        .collect::<Vec<_>>()
        .join(",");
    write_json(
        &asset_root.join("blockstates").join("many_weighted.json"),
        &format!(r#"{{ "multipart": [{selectors}] }}"#),
    );

    let catalog = PackRoots::from_root(&root)
        .unwrap()
        .load_block_model_catalog()
        .unwrap();
    let props = BTreeMap::new();
    let choices = catalog
        .block_state_model_choices("minecraft:many_weighted", &props)
        .unwrap();
    assert_eq!(choices.combination_count(), usize::MAX);
    let comb = choices.combination(Some(123_456_789));
    assert!(catalog.block_state_model(&choices, comb).is_some());
    let seeded = catalog
        .block_render_model_with_seed("minecraft:many_weighted", &props, Some(123_456_789))
        .unwrap();
    let BlockModelShape::Boxes(boxes) = seeded.shape else {
        panic!("expected combined multipart boxes");
    };
    assert_eq!(boxes.len(), 80);

    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn model_parent_cycles_and_deep_chains_resolve_iteratively_to_none() {
    let root = unique_temp_dir("model-parent-cycles-and-depth");
    let asset_root = root
        .join("sources")
        .join(MC_VERSION)
        .join("assets")
        .join("minecraft");
    let block_dir = asset_root.join("models").join("block");
    write_json(
        &block_dir.join("cycle_a.json"),
        r#"{ "parent": "minecraft:block/cycle_b" }"#,
    );
    write_json(
        &block_dir.join("cycle_b.json"),
        r#"{ "parent": "minecraft:block/cycle_a" }"#,
    );
    write_single_texture_model(&block_dir.join("chain_0.json"), "minecraft:block/base");
    for i in 1..=300 {
        write_json(
            &block_dir.join(format!("chain_{i}.json")),
            &format!(r#"{{ "parent": "minecraft:block/chain_{}" }}"#, i - 1),
        );
    }

    let catalog = PackRoots::from_root(&root)
        .unwrap()
        .load_block_model_catalog()
        .unwrap();
    assert!(catalog.resolve_model("minecraft:block/cycle_a").is_none());
    assert!(catalog.resolve_model("minecraft:block/cycle_b").is_none());
    assert!(catalog.resolve_model("minecraft:block/chain_300").is_none());
    assert!(catalog.resolve_model("minecraft:block/chain_20").is_some());

    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn block_model_catalog_enforces_caps_caches_variants_and_reports_translucency() {
    // 1. Rejects > MAX_MULTIPART_SELECTORS_PER_BLOCKSTATE selectors.
    {
        let root = unique_temp_dir("multipart-selector-cap");
        let asset_root = root
            .join("sources")
            .join(MC_VERSION)
            .join("assets")
            .join("minecraft");
        write_single_texture_model(
            &asset_root.join("models").join("block").join("a.json"),
            "minecraft:block/a",
        );
        let selectors = (0..=super::super::blockstates::MAX_MULTIPART_SELECTORS_PER_BLOCKSTATE)
            .map(|_| r#"{ "apply": { "model": "minecraft:block/a" } }"#)
            .collect::<Vec<_>>()
            .join(",");
        write_json(
            &asset_root.join("blockstates").join("too_many.json"),
            &format!(r#"{{ "multipart": [{selectors}] }}"#),
        );
        assert!(PackRoots::from_root(&root)
            .unwrap()
            .load_block_model_catalog()
            .is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    // 2. Rejects cuboid model with > MAX_ELEMENTS_PER_CUBOID_MODEL elements.
    {
        let root = unique_temp_dir("cuboid-element-cap");
        let asset_root = root
            .join("sources")
            .join(MC_VERSION)
            .join("assets")
            .join("minecraft");
        let elements = (0..=super::super::MAX_ELEMENTS_PER_CUBOID_MODEL)
            .map(|_| r##"{ "faces": { "north": { "texture": "#all" } } }"##)
            .collect::<Vec<_>>()
            .join(",");
        write_json(
            &asset_root.join("models").join("block").join("huge.json"),
            &format!(
                r#"{{ "textures": {{ "all": "minecraft:block/a" }}, "elements": [{elements}] }}"#
            ),
        );
        assert!(PackRoots::from_root(&root)
            .unwrap()
            .load_block_model_catalog()
            .is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    // 3. Rejects multipart blockstate combining > MAX_COMBINED_ELEMENTS_PER_BLOCKSTATE elements.
    {
        let root = unique_temp_dir("multipart-combined-element-cap");
        let asset_root = root
            .join("sources")
            .join(MC_VERSION)
            .join("assets")
            .join("minecraft");
        let elements = (0..500)
            .map(|_| r##"{ "faces": { "north": { "texture": "#all" } } }"##)
            .collect::<Vec<_>>()
            .join(",");
        write_json(
            &asset_root.join("models").join("block").join("heavy.json"),
            &format!(
                r#"{{ "textures": {{ "all": "minecraft:block/a" }}, "elements": [{elements}] }}"#
            ),
        );
        // 5 * 500 = 2500 > 2048 combined element cap.
        let selectors = (0..5)
            .map(|_| r#"{ "apply": { "model": "minecraft:block/heavy" } }"#)
            .collect::<Vec<_>>()
            .join(",");
        write_json(
            &asset_root.join("blockstates").join("bomb.json"),
            &format!(r#"{{ "multipart": [{selectors}] }}"#),
        );
        assert!(PackRoots::from_root(&root)
            .unwrap()
            .load_block_model_catalog()
            .is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    // 4. Caches rotated variants by normalized key and exposes fast translucency flag.
    {
        let root = unique_temp_dir("variant-cache-and-translucency");
        let asset_root = root
            .join("sources")
            .join(MC_VERSION)
            .join("assets")
            .join("minecraft");
        write_json(
            &asset_root.join("models").join("block").join("opaque.json"),
            r##"{
                "textures": { "all": "minecraft:block/stone" },
                "elements": [{ "faces": { "north": { "texture": "#all" } } }]
            }"##,
        );
        write_json(
            &asset_root.join("models").join("block").join("glassy.json"),
            r##"{
                "textures": { "all": { "sprite": "minecraft:block/glass", "force_translucent": true } },
                "elements": [{ "faces": { "north": { "texture": "#all" } } }]
            }"##,
        );
        write_json(
            &asset_root.join("blockstates").join("opaque_block.json"),
            r#"{ "variants": { "": { "model": "minecraft:block/opaque", "y": 90 } } }"#,
        );
        write_json(
            &asset_root.join("blockstates").join("mixed_block.json"),
            r#"{
                "multipart": [
                    { "when": { "lit": "false" }, "apply": { "model": "minecraft:block/opaque" } },
                    { "when": { "lit": "true" }, "apply": { "model": "minecraft:block/glassy" } }
                ]
            }"#,
        );

        let catalog = PackRoots::from_root(&root)
            .unwrap()
            .load_block_model_catalog()
            .unwrap();
        let v1: super::super::RawModelVariant =
            serde_json::from_str(r#"{ "model": "block/opaque", "y": 90 }"#).unwrap();
        let v2: super::super::RawModelVariant =
            serde_json::from_str(r#"{ "model": "minecraft:block/opaque", "x": 360, "y": -270 }"#)
                .unwrap();
        let c1 = catalog.cached_rotated_variant(&v1).unwrap();
        let c2 = catalog.cached_rotated_variant(&v2).unwrap();
        assert!(std::sync::Arc::ptr_eq(&c1, &c2));

        let props = BTreeMap::from([("lit".to_string(), "false".to_string())]);
        assert_eq!(
            catalog.block_material_force_translucent("minecraft:opaque_block", &BTreeMap::new()),
            Some(false)
        );
        assert_eq!(
            catalog.block_material_force_translucent("minecraft:mixed_block", &props),
            Some(true)
        );

        std::fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn negated_multipart_empty_elements_literal_slot_and_fractional_uvs_match_vanilla() {
    let root = unique_temp_dir("block-model-p2-fixes");
    let assets = root
        .join("sources")
        .join(MC_VERSION)
        .join("assets")
        .join("minecraft");

    // F-109: Negated multipart terms (`!north`, `!east|south`) match Vanilla KeyValueCondition.
    write_json(
        &assets.join("blockstates/negated_part.json"),
        r#"{
            "multipart": [
                { "when": { "facing": "!north" }, "apply": { "model": "minecraft:block/cube_a" } },
                { "when": { "facing": "!east|south" }, "apply": { "model": "minecraft:block/cube_b" } }
            ]
        }"#,
    );
    // F-110: Explicit `"elements": []` hides parent geometry instead of inheriting it.
    write_json(
        &assets.join("blockstates/hidden_child.json"),
        r#"{ "variants": { "": { "model": "minecraft:block/empty_child" } } }"#,
    );
    write_json(
        &assets.join("models/block/cube_a.json"),
        r##"{
            "textures": { "all": "minecraft:block/stone" },
            "elements": [{
                "from": [0, 0, 0], "to": [16, 16, 16],
                "faces": { "north": { "texture": "#all" } }
            }]
        }"##,
    );
    write_json(
        &assets.join("models/block/cube_b.json"),
        r##"{
            "textures": { "all": "minecraft:block/dirt" },
            "elements": [{
                "from": [0, 0, 0], "to": [16, 16, 16],
                "faces": { "south": { "texture": "#all" } }
            }]
        }"##,
    );
    write_json(
        &assets.join("models/block/empty_child.json"),
        r#"{
            "parent": "minecraft:block/cube_a",
            "elements": []
        }"#,
    );
    // F-110 edge: omitted `elements` with a missing parent must NOT become an invisible empty block
    // (returns `None` so the renderer uses the missing-model fallback cube, Vanilla `ModelDiscovery.java:44-50`).
    write_json(
        &assets.join("blockstates/missing_parent_child.json"),
        r#"{ "variants": { "": { "model": "minecraft:block/missing_parent_child" } } }"#,
    );
    write_json(
        &assets.join("models/block/missing_parent_child.json"),
        r#"{
            "parent": "minecraft:block/does_not_exist"
        }"#,
    );
    // F-110 edge: an empty `{}` model (no parent, no elements) in a multipart block
    // hides just that selector's geometry without rejecting the rest of the blockstate.
    write_json(
        &assets.join("blockstates/oak_fence.json"),
        r#"{
            "multipart": [
                { "apply": { "model": "minecraft:block/cube_a" } },
                { "when": { "north": "true" }, "apply": { "model": "minecraft:block/empty_side" } }
            ]
        }"#,
    );
    write_json(&assets.join("models/block/empty_side.json"), "{}");
    // F-109 edge: misspelled negated value (`!nroth`) on a known Vanilla block (`minecraft:furnace`)
    // must be rejected instead of matching every facing (`KeyValueCondition.java:142-154`).
    write_json(
        &assets.join("blockstates/furnace.json"),
        r#"{
            "multipart": [
                { "when": { "facing": "!nroth" }, "apply": { "model": "minecraft:block/cube_a" } }
            ]
        }"#,
    );
    // F-310: Literal sprite ID matching another slot name must NOT redirect or cycle.
    write_json(
        &assets.join("blockstates/literal_slot.json"),
        r#"{ "variants": { "": { "model": "minecraft:block/literal_slot" } } }"#,
    );
    write_json(
        &assets.join("models/block/literal_slot.json"),
        r##"{
            "textures": {
                "all": "stone",
                "stone": "block/gold_block",
                "self_lit": "self_lit"
            },
            "elements": [{
                "from": [0, 0, 0], "to": [16, 16, 16],
                "faces": {
                    "north": { "texture": "#all" },
                    "south": { "texture": "#self_lit" }
                }
            }]
        }"##,
    );
    // F-372: Integer box with fractional explicit UV (`[8, 0, 9.5, 8]`) keeps exact float UVs.
    write_json(
        &assets.join("blockstates/shelf_uv.json"),
        r#"{ "variants": { "": { "model": "minecraft:block/shelf_uv" } } }"#,
    );
    write_json(
        &assets.join("models/block/shelf_uv.json"),
        r##"{
            "textures": { "all": "minecraft:block/oak_shelf" },
            "elements": [{
                "from": [0, 0, 13], "to": [16, 16, 16],
                "faces": {
                    "east": { "uv": [8, 0, 9.5, 8], "texture": "#all", "cullface": "east" }
                }
            }]
        }"##,
    );

    let catalog = PackRoots::from_root(&root)
        .unwrap()
        .load_block_model_catalog()
        .unwrap();

    // Verify F-109
    let north = catalog
        .block_render_model(
            "minecraft:negated_part",
            &BTreeMap::from([("facing".to_string(), "north".to_string())]),
        )
        .unwrap();
    // `!north` is false; `!east|south` is true (`north != east`), so only `cube_b` applies.
    assert_eq!(
        north.face_textures.get(BlockModelFace::South),
        "minecraft:block/dirt"
    );
    assert_eq!(
        north.face_textures.get(BlockModelFace::North),
        "minecraft:block/dirt"
    );
    let east = catalog
        .block_render_model(
            "minecraft:negated_part",
            &BTreeMap::from([("facing".to_string(), "east".to_string())]),
        )
        .unwrap();
    // `!north` is true (`cube_a`), `!east|south` is false.
    assert_eq!(
        east.face_textures.get(BlockModelFace::North),
        "minecraft:block/stone"
    );

    // Verify F-109 misspelled negated value does not unconditionally match on a known Vanilla block.
    assert!(catalog
        .block_render_model(
            "minecraft:furnace",
            &BTreeMap::from([("facing".to_string(), "north".to_string())]),
        )
        .is_none());

    // Verify F-110
    let hidden = catalog
        .block_render_model("minecraft:hidden_child", &BTreeMap::new())
        .unwrap();
    assert_eq!(hidden.shape, BlockModelShape::Boxes(Vec::new()));
    assert!(catalog
        .block_render_model("minecraft:missing_parent_child", &BTreeMap::new())
        .is_none());
    let fence_with_empty_side = catalog
        .block_render_model(
            "minecraft:oak_fence",
            &BTreeMap::from([("north".to_string(), "true".to_string())]),
        )
        .unwrap();
    assert_eq!(
        fence_with_empty_side
            .face_textures
            .get(BlockModelFace::North),
        "minecraft:block/stone"
    );
    let empty_direct = catalog
        .resolve_direct_block_model("minecraft:block/empty_side")
        .unwrap();
    assert_eq!(empty_direct.shape, BlockModelShape::Boxes(Vec::new()));

    // Verify F-310
    let literal = catalog
        .block_render_model("minecraft:literal_slot", &BTreeMap::new())
        .unwrap();
    assert_eq!(
        literal.face_textures.get(BlockModelFace::North),
        "minecraft:stone"
    );
    assert_eq!(
        literal.face_textures.get(BlockModelFace::South),
        "minecraft:self_lit"
    );

    // Verify F-372
    let shelf = catalog
        .block_render_model("minecraft:shelf_uv", &BTreeMap::new())
        .unwrap();
    let BlockModelShape::Quads(quads) = shelf.shape else {
        panic!(
            "fractional UV box must bake through float quad path, got {:?}",
            shelf.shape
        );
    };
    assert_eq!(quads.len(), 1);
    let u_min = quads[0]
        .uvs
        .iter()
        .map(|uv| uv[0])
        .fold(f32::INFINITY, f32::min);
    let u_max = quads[0]
        .uvs
        .iter()
        .map(|uv| uv[0])
        .fold(f32::NEG_INFINITY, f32::max);
    assert!((u_min - 8.0 / 16.0).abs() < 1e-6);
    assert!((u_max - 9.5 / 16.0).abs() < 1e-6);

    std::fs::remove_dir_all(root).unwrap();
}
