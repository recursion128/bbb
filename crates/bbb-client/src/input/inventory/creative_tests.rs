use std::{
    fs,
    time::{SystemTime, UNIX_EPOCH},
};

use bbb_client_render::hud_creative_inventory_scroller_y;
use bbb_client_world::{
    CreativeInventoryBackground, CreativeInventoryMaterializationRevision,
    CreativeInventoryTabType, RegistryAccessRevision,
};
use bbb_protocol::{
    item_types::VANILLA_ITEM_STONE_ID,
    packets::{
        PlayerAbilities, RegistryTags, TagNetworkPayload, UpdateEnabledFeatures, UpdateTags,
    },
};

use super::*;

fn stack(item_id: i32) -> ItemStackSummary {
    ItemStackSummary {
        item_id: Some(item_id),
        count: 1,
        component_patch: Default::default(),
    }
}

fn tab(
    resource_id: &str,
    row: CreativeInventoryTabRow,
    column: u8,
    tab_type: CreativeInventoryTabType,
    item_count: usize,
) -> CreativeInventoryTabSnapshot {
    CreativeInventoryTabSnapshot {
        resource_id: resource_id.to_string(),
        row,
        column,
        title_key: format!("itemGroup.{resource_id}"),
        icon: stack(0),
        tab_type,
        background: match tab_type {
            CreativeInventoryTabType::Search => CreativeInventoryBackground::ItemSearch,
            CreativeInventoryTabType::Inventory => CreativeInventoryBackground::Inventory,
            _ => CreativeInventoryBackground::Items,
        },
        aligned_right: column >= 6,
        show_title: tab_type != CreativeInventoryTabType::Search,
        can_scroll: tab_type != CreativeInventoryTabType::Inventory,
        items: (0..item_count)
            .map(|index| stack(i32::try_from(index).unwrap()))
            .collect(),
    }
}

fn snapshot(generation: u64, include_building: bool) -> CreativeInventorySnapshot {
    let mut tabs = Vec::new();
    if include_building {
        tabs.push(tab(
            "minecraft:building_blocks",
            CreativeInventoryTabRow::Top,
            0,
            CreativeInventoryTabType::Category,
            46,
        ));
    }
    tabs.push(tab(
        "minecraft:search",
        CreativeInventoryTabRow::Top,
        6,
        CreativeInventoryTabType::Search,
        100,
    ));
    tabs.push(tab(
        "minecraft:inventory",
        CreativeInventoryTabRow::Bottom,
        6,
        CreativeInventoryTabType::Inventory,
        0,
    ));
    CreativeInventorySnapshot {
        generation,
        revision: CreativeInventoryMaterializationRevision {
            registry: RegistryAccessRevision {
                session: 1,
                contents: 1,
                tags: 1,
            },
            enabled_features: vec!["minecraft:vanilla".to_string()],
            has_permissions: false,
        },
        tabs,
    }
}

fn reopen(state: CreativeInventoryInputState) -> CreativeInventoryInputState {
    let mut input = crate::input::ClientInputState::new(true);
    input.set_screen_for_test(crate::input::Screen::Creative(state));
    input.close_screens(&mut NetCounters::default(), &None);
    assert!(input.current_screen().is_none());
    CreativeInventoryInputState::new(
        input.creative_selected_tab.take(),
        input.creative_drop_spam_count,
    )
}

fn creative_action_world() -> WorldStore {
    let mut world = WorldStore::new();
    world.apply_update_enabled_features(UpdateEnabledFeatures {
        features: Vec::new(),
    });
    world.apply_player_abilities(PlayerAbilities {
        invulnerable: true,
        flying: false,
        can_fly: true,
        instabuild: true,
        flying_speed: 0.05,
        walking_speed: 0.1,
    });
    assert!(world.open_local_inventory_with_operator_tab(false).unwrap());
    world.apply_update_enabled_features(UpdateEnabledFeatures {
        features: vec!["minecraft:vanilla".to_string()],
    });
    world
}

#[test]
fn row_count_and_thumb_cover_zero_one_and_many_extra_rows() {
    assert_eq!(creative_inventory_max_scroll_row(45), 0);
    assert_eq!(creative_inventory_max_scroll_row(46), 1);
    assert_eq!(creative_inventory_max_scroll_row(99), 6);
    assert_eq!(hud_creative_inventory_scroller_y(0, 6), 18);
    assert_eq!(hud_creative_inventory_scroller_y(3, 6), 65);
    assert_eq!(hud_creative_inventory_scroller_y(6, 6), 113);
}

#[test]
fn selection_survives_resource_and_catalog_refresh_but_invalidates_to_first_category() {
    let original = snapshot(1, true);
    let mut state = CreativeInventoryInputState::default();
    state.refresh_catalog(&original);
    assert_eq!(
        state.selected_tab(&original).unwrap().resource_id,
        "minecraft:building_blocks"
    );
    state.select_tab(&original.tabs[1]);
    state.search.set_text("stone", None);

    state.refresh_catalog(&original);
    assert_eq!(
        state.selected_tab(&original).unwrap().resource_id,
        "minecraft:search"
    );
    assert_eq!(state.search.text(), "stone");
    assert!(state.hovered.is_none());

    let refreshed = snapshot(2, true);
    state.refresh_catalog(&refreshed);
    assert_eq!(
        state.selected_tab(&refreshed).unwrap().resource_id,
        "minecraft:search"
    );
    assert_eq!(state.search.text(), "stone");

    let mut invalidated = snapshot(3, false);
    invalidated.tabs.push(tab(
        "minecraft:natural_blocks",
        CreativeInventoryTabRow::Top,
        2,
        CreativeInventoryTabType::Category,
        12,
    ));
    state.selected_tab = Some("minecraft:missing".to_string());
    state.refresh_catalog(&invalidated);
    assert_eq!(
        state.selected_tab(&invalidated).unwrap().resource_id,
        "minecraft:natural_blocks"
    );
    assert!(state.search.is_empty());

    state.scroll_row = 4;
    state.scroll_accumulator = 0.5;
    state = reopen(state);
    assert!(state.selected_tab(&invalidated).is_some());
    assert_eq!(state.scroll_row, 0);
    assert_eq!(state.scroll_accumulator, 0.0);
}

#[test]
fn search_editing_is_bounded_and_tab_changes_clear_incompatible_text() {
    let snapshot = snapshot(1, true);
    let mut state = CreativeInventoryInputState::default();
    state.refresh_catalog(&snapshot);
    state.select_tab(&snapshot.tabs[1]);
    assert!(state.handle_text(&snapshot, &"a".repeat(80)));
    assert_eq!(state.search.value().len(), 50);
    assert!(state.handle_key(
        &snapshot,
        &KeyBindings::default(),
        KeyCode::KeyA,
        TextFieldModifiers {
            shortcut: true,
            ..TextFieldModifiers::default()
        },
        &mut None
    ));
    assert!(state.handle_text(&snapshot, "stone"));
    assert_eq!(state.search.text(), "stone");
    state.select_tab(&snapshot.tabs[0]);
    assert!(state.search.is_empty());
    assert!(!state.search_focused);

    state.select_tab(&snapshot.tabs[1]);
    state = reopen(state);
    assert!(!state.search_focused);
    state.refresh_catalog(&snapshot);
    assert!(state.search_focused);
    assert!(state.search.is_empty());
}

#[test]
fn search_open_key_pointer_drag_and_wheel_follow_screen_gestures() {
    let snapshot = snapshot(1, true);
    let mut state = CreativeInventoryInputState::default();
    state.refresh_catalog(&snapshot);
    state.set_visible_item_count(100);

    assert!(state.handle_key(
        &snapshot,
        &KeyBindings::default(),
        KeyCode::KeyT,
        TextFieldModifiers::default(),
        &mut None
    ));
    assert_eq!(
        state.selected_tab(&snapshot).unwrap().resource_id,
        "minecraft:search"
    );
    assert!(state.search_focused);
    assert!(state.handle_text(&snapshot, "t"));
    assert!(state.search.is_empty());
    assert!(state.handle_text(&snapshot, "stone"));
    assert_eq!(state.search.text(), "stone");

    let surface = PhysicalSize::new(395, 336);
    state.set_cursor_position(
        Some(PhysicalPosition::new(288.0, 229.0)),
        surface,
        &snapshot,
        100,
    );
    assert_eq!(state.hovered, Some(CreativeInventoryHover::Scroller));
    assert!(state.handle_primary_press(&snapshot, 100));
    assert!(state.scrolling);
    assert_eq!(state.scroll_row, 7);

    state.handle_primary_release(&snapshot);
    assert!(!state.scrolling);
    state.handle_wheel(MouseScrollDelta::LineDelta(0.0, 1.0), 100);
    assert_eq!(state.scroll_row, 6);
    state.handle_wheel(
        MouseScrollDelta::PixelDelta(PhysicalPosition::new(0.0, -20.0)),
        100,
    );
    assert_eq!(state.scroll_row, 7);

    state.set_cursor_position(
        Some(PhysicalPosition::new(100.0, 70.0)),
        surface,
        &snapshot,
        100,
    );
    assert_eq!(state.hovered, None, "tab edge is outside hover tooltip");
    state.handle_primary_release(&snapshot);
    assert_eq!(
        state.selected_tab(&snapshot).unwrap().resource_id,
        "minecraft:building_blocks",
        "the inclusive tab click target still selects from its sprite edge"
    );
}

#[test]
fn resource_id_tag_matching_trims_namespace_and_path_terms() {
    assert!(resource_id_matches_search(
        "minecraft:stone_tool_materials",
        "stone"
    ));
    assert!(resource_id_matches_search(
        "minecraft:stone_tool_materials",
        "mine: tool"
    ));
    assert!(!resource_id_matches_search(
        "example:stone_tool_materials",
        "mine:tool"
    ));
}

#[test]
fn small_surfaces_keep_centered_relative_cursor_geometry() {
    assert_eq!(
        creative_inventory_relative_cursor_position(
            Some(PhysicalPosition::new(0.0, 0.0)),
            PhysicalSize::new(100, 80),
        ),
        Some((47, 28))
    );
    assert_eq!(
        creative_inventory_relative_cursor_position(
            Some(PhysicalPosition::new(100.0, 100.0)),
            PhysicalSize::new(395, 336),
        ),
        Some((0, 0))
    );
    assert_eq!(
        creative_inventory_relative_cursor_position(
            Some(PhysicalPosition::new(22.5, 32.0)),
            PhysicalSize::new(240, 200),
        ),
        Some((0, 0)),
        "odd surface deltas use the renderer's half-pixel centered origin"
    );
}

#[test]
fn saturated_action_retries_without_mutating_or_duplicating_the_hotbar() {
    let mut world = creative_action_world();
    let mut state = CreativeInventoryInputState::default();
    let mut counters = NetCounters::default();
    let (tx, mut rx) = mpsc::channel(1);
    tx.try_send(NetCommand::ClientTickEnd).unwrap();
    let commands = Some(tx);
    let action = CreativeInventoryAction::PickerClick {
        item: stack(VANILLA_ITEM_STONE_ID),
        button_num: 0,
        input: ContainerInput::Swap,
    };

    assert!(state.submit_action(&mut world, &mut counters, &commands, action));
    assert!(state.has_pending_action());
    assert!(world.inventory().hotbar_items()[0].item_id.is_none());
    assert_eq!(counters.set_creative_mode_slot_commands_queued, 0);

    assert_eq!(rx.try_recv().unwrap(), NetCommand::ClientTickEnd);
    state.advance_commands(&mut world, &mut counters, &commands, 1);
    assert!(!state.has_pending_action());
    assert_eq!(
        world.inventory().hotbar_items()[0],
        ItemStackSummary {
            item_id: Some(VANILLA_ITEM_STONE_ID),
            count: 64,
            component_patch: Default::default(),
        }
    );
    assert_eq!(counters.set_creative_mode_slot_commands_queued, 1);
    assert!(matches!(
        rx.try_recv().unwrap(),
        NetCommand::SetCreativeModeSlot(command)
            if command.slot_num == 36 && command.item.count == 64
    ));
    assert!(rx.try_recv().is_err());
}

#[test]
fn saturated_shift_trash_retries_all_forty_six_packets_atomically() {
    let mut world = creative_action_world();
    let mut state = CreativeInventoryInputState::default();
    let mut counters = NetCounters::default();
    let (tx, mut rx) = mpsc::channel(46);
    let commands = Some(tx);
    assert!(state.submit_action(
        &mut world,
        &mut counters,
        &commands,
        CreativeInventoryAction::PickerClick {
            item: stack(VANILLA_ITEM_STONE_ID),
            button_num: 0,
            input: ContainerInput::Swap,
        },
    ));
    assert!(matches!(
        rx.try_recv().unwrap(),
        NetCommand::SetCreativeModeSlot(command) if command.slot_num == 36
    ));
    commands
        .as_ref()
        .unwrap()
        .try_send(NetCommand::ClientTickEnd)
        .unwrap();

    assert!(state.submit_action(
        &mut world,
        &mut counters,
        &commands,
        CreativeInventoryAction::Trash { quick_move: true },
    ));
    assert!(state.has_pending_action());
    assert_eq!(world.inventory().hotbar_items()[0].count, 64);
    assert_eq!(rx.try_recv().unwrap(), NetCommand::ClientTickEnd);
    assert!(rx.try_recv().is_err());

    state.advance_commands(&mut world, &mut counters, &commands, 0);
    assert!(!state.has_pending_action());
    assert!(world.inventory().hotbar_items()[0].item_id.is_none());
    for expected_slot in 0..=45 {
        assert!(matches!(
            rx.try_recv().unwrap(),
            NetCommand::SetCreativeModeSlot(command)
                if command.slot_num == expected_slot && command.item.item_id.is_none()
        ));
    }
    assert!(rx.try_recv().is_err());
    assert_eq!(counters.set_creative_mode_slot_commands_queued, 47);
}

#[test]
fn pointer_clone_right_pickup_number_key_and_throw_emit_creative_actions() {
    let mut world = creative_action_world();
    let mut catalog = snapshot(1, true);
    catalog.tabs[0].items[0] = stack(VANILLA_ITEM_STONE_ID);
    let mut state = CreativeInventoryInputState::default();
    state.refresh_catalog(&catalog);
    state.hovered = Some(CreativeInventoryHover::Slot(CreativeInventorySlot::Picker(
        0,
    )));
    let mut counters = NetCounters::default();
    let (tx, mut rx) = mpsc::channel(4);
    let commands = Some(tx);

    assert!(state.handle_action_press(
        &mut world,
        &mut counters,
        &commands,
        None,
        &catalog,
        2,
        false,
    ));
    assert_eq!(world.inventory().cursor_item.count, 64);
    assert!(state.handle_action_press(
        &mut world,
        &mut counters,
        &commands,
        None,
        &catalog,
        1,
        false,
    ));
    assert_eq!(world.inventory().cursor_item.count, 63);

    state.hovered = Some(CreativeInventoryHover::Slot(CreativeInventorySlot::Trash));
    assert!(state.handle_action_press(
        &mut world,
        &mut counters,
        &commands,
        None,
        &catalog,
        0,
        false,
    ));
    assert!(state.handle_action_release(
        &mut world,
        &mut counters,
        &commands,
        None,
        &catalog,
        0,
        false,
    ));
    assert!(world.inventory().cursor_item.item_id.is_none());

    state.hovered = Some(CreativeInventoryHover::Slot(CreativeInventorySlot::Picker(
        0,
    )));
    assert!(state.handle_action_key(
        &mut world,
        &mut counters,
        &commands,
        None,
        &catalog,
        &KeyBindings::default(),
        KeyCode::Digit3,
        false,
    ));
    assert_eq!(world.inventory().hotbar_items()[2].count, 64);
    assert!(state.handle_action_key(
        &mut world,
        &mut counters,
        &commands,
        None,
        &catalog,
        &KeyBindings::default(),
        KeyCode::KeyQ,
        false,
    ));
    assert_eq!(state.drop_spam_count(), 20);

    assert!(matches!(
        rx.try_recv().unwrap(),
        NetCommand::SetCreativeModeSlot(command)
            if command.slot_num == 38 && command.item.count == 64
    ));
    assert!(matches!(
        rx.try_recv().unwrap(),
        NetCommand::SetCreativeModeSlot(command)
            if command.slot_num == -1 && command.item.count == 1
    ));
    assert!(rx.try_recv().is_err());
}

#[test]
fn creative_drop_throttler_limits_decays_and_resets_when_the_level_closes() {
    let mut world = creative_action_world();
    let mut state = CreativeInventoryInputState::default();
    let mut counters = NetCounters::default();
    let (tx, mut rx) = mpsc::channel(128);
    let commands = Some(tx);
    let drop = CreativeInventoryAction::PickerClick {
        item: stack(VANILLA_ITEM_STONE_ID),
        button_num: 0,
        input: ContainerInput::Throw,
    };

    for _ in 0..64 {
        assert!(state.submit_action(&mut world, &mut counters, &commands, drop.clone(),));
    }
    assert_eq!(state.drop_spam_count(), 1280);
    assert!(!state.submit_action(&mut world, &mut counters, &commands, drop.clone(),));
    assert_eq!(counters.set_creative_mode_slot_commands_queued, 64);

    state.advance_commands(&mut world, &mut counters, &commands, 1);
    assert_eq!(state.drop_spam_count(), 1279);
    assert!(state.submit_action(&mut world, &mut counters, &commands, drop));
    assert_eq!(state.drop_spam_count(), 1299);
    assert_eq!(counters.set_creative_mode_slot_commands_queued, 65);
    for _ in 0..65 {
        assert!(matches!(
            rx.try_recv().unwrap(),
            NetCommand::SetCreativeModeSlot(command) if command.slot_num == -1
        ));
    }

    let mut input = crate::input::ClientInputState::new(true);
    input.set_screen_for_test(crate::input::Screen::Creative(state));
    world.clear_client_level();
    input.apply_screen_requests(&mut world, &mut counters, &commands);
    assert!(input.current_screen().is_none());
    assert_eq!(input.creative_drop_spam_count, 0);
}

#[test]
fn screen_replacement_clears_a_saturated_pending_action() {
    let mut world = creative_action_world();
    let mut state = CreativeInventoryInputState::default();
    let mut counters = NetCounters::default();
    let (tx, _rx) = mpsc::channel(1);
    tx.try_send(NetCommand::ClientTickEnd).unwrap();
    let commands = Some(tx);
    assert!(state.submit_action(
        &mut world,
        &mut counters,
        &commands,
        CreativeInventoryAction::PickerClick {
            item: stack(VANILLA_ITEM_STONE_ID),
            button_num: 0,
            input: ContainerInput::Swap,
        },
    ));
    assert!(state.has_pending_action());

    state = reopen(state);
    assert!(!state.has_pending_action());
}

#[test]
fn vanilla_item_ids_are_registry_holder_ids_for_tag_search() {
    assert_eq!(
        vanilla_item_type(1).map(|item| item.id),
        Some(1),
        "creative tag filtering passes item protocol ids to the item registry"
    );
}

#[test]
fn search_matches_localized_names_and_live_namespaced_tags_in_catalog_order() {
    let root = std::env::temp_dir().join(format!(
        "bbb-creative-search-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let lang = root
        .join("sources")
        .join(bbb_client_assets::MC_VERSION)
        .join("assets/minecraft/lang");
    fs::create_dir_all(&lang).unwrap();
    fs::write(
        lang.join("en_us.json"),
        r#"{
            "item.minecraft.stone": "Polished Stone",
            "item.minecraft.dirt": "Soft Dirt"
        }"#,
    )
    .unwrap();
    let assets = lang.parent().unwrap();
    let atlases = assets.join("atlases");
    fs::create_dir_all(&atlases).unwrap();
    fs::write(
        atlases.join("items.json"),
        r#"{
            "sources": [{
                "type": "minecraft:directory",
                "prefix": "item/",
                "source": "item"
            }]
        }"#,
    )
    .unwrap();
    fs::write(atlases.join("blocks.json"), r#"{"sources":[]}"#).unwrap();
    for (item, rgba) in [
        ("stone", [128, 128, 128, 255]),
        ("dirt", [120, 80, 48, 255]),
    ] {
        let items = assets.join("items");
        let models = assets.join("models/item");
        let textures = assets.join("textures/item");
        fs::create_dir_all(&items).unwrap();
        fs::create_dir_all(&models).unwrap();
        fs::create_dir_all(&textures).unwrap();
        fs::write(
            items.join(format!("{item}.json")),
            format!(
                r#"{{
                    "model": {{
                        "type": "minecraft:model",
                        "model": "minecraft:item/{item}"
                    }}
                }}"#
            ),
        )
        .unwrap();
        fs::write(
            models.join(format!("{item}.json")),
            format!(
                r#"{{
                    "textures": {{
                        "layer0": "minecraft:item/{item}"
                    }}
                }}"#
            ),
        )
        .unwrap();
        image::save_buffer(
            textures.join(format!("{item}.png")),
            &rgba,
            1,
            1,
            image::ColorType::Rgba8,
        )
        .unwrap();
    }
    crate::item_registry_test_fixture::write_item_registry_fixture(&root, &["stone", "dirt"]);
    let runtime =
        NativeItemRuntime::load(&bbb_client_assets::PackRoots::from_root(&root).unwrap()).unwrap();
    fs::remove_dir_all(&root).unwrap();

    let search = tab(
        "minecraft:search",
        CreativeInventoryTabRow::Top,
        6,
        CreativeInventoryTabType::Search,
        0,
    );
    let search = CreativeInventoryTabSnapshot {
        items: vec![stack(0), stack(1)],
        ..search
    };
    let mut world = WorldStore::default();
    assert_eq!(
        creative_inventory_visible_items(&world, Some(&runtime), &search, "polished",)
            .iter()
            .filter_map(|stack| stack.item_id)
            .collect::<Vec<_>>(),
        vec![0]
    );
    assert_eq!(
        creative_inventory_visible_items(&world, Some(&runtime), &search, "minecraft:polished",)
            .iter()
            .filter_map(|stack| stack.item_id)
            .collect::<Vec<_>>(),
        vec![0],
        "namespaced full-text search intersects the item namespace with names and paths"
    );
    assert!(
        creative_inventory_visible_items(&world, Some(&runtime), &search, "example:polished",)
            .is_empty()
    );

    world.apply_update_tags(UpdateTags {
        registries: vec![RegistryTags {
            registry: "minecraft:item".to_string(),
            tags: vec![
                TagNetworkPayload {
                    tag: "mine:soft_soil".to_string(),
                    entries: vec![1],
                },
                TagNetworkPayload {
                    tag: "minecraft:stone_family".to_string(),
                    entries: vec![0],
                },
            ],
        }],
    });
    assert_eq!(
        creative_inventory_visible_items(&world, Some(&runtime), &search, "#mine: soil",)
            .iter()
            .filter_map(|stack| stack.item_id)
            .collect::<Vec<_>>(),
        vec![1]
    );
    assert_eq!(
        creative_inventory_matching_item_tags(&world, &stack(1), "#mine: soil",),
        vec!["mine:soft_soil"]
    );
}

#[test]
fn creative_saved_hotbars_search_key_gating_offhand_and_empty_picker_click_match_vanilla() {
    let mut world = creative_action_world();
    let mut counters = NetCounters::default();
    let (tx, mut rx) = mpsc::channel(16);
    let commands = Some(tx);
    let hotbars = tab(
        "minecraft:hotbar",
        CreativeInventoryTabRow::Top,
        5,
        CreativeInventoryTabType::Hotbar,
        0,
    );
    let search = CreativeInventoryTabSnapshot {
        items: vec![stack(VANILLA_ITEM_STONE_ID)],
        ..tab(
            "minecraft:search",
            CreativeInventoryTabRow::Top,
            6,
            CreativeInventoryTabType::Search,
            0,
        )
    };
    let mut catalog = snapshot(1, false);
    catalog.tabs = vec![hotbars, search];
    let mut state = CreativeInventoryInputState::default();
    state.refresh_catalog(&catalog);
    state.set_saved_hotbars(
        vec![vec![stack(
            bbb_protocol::item_types::VANILLA_ITEM_DIAMOND_ID,
        )]],
        KeyBindings::default(),
    );

    // Clicking slot 0 on Saved Hotbars picks up the saved diamond item.
    state.hovered = Some(CreativeInventoryHover::Slot(CreativeInventorySlot::Picker(
        0,
    )));
    assert!(state.handle_action_press(
        &mut world,
        &mut counters,
        &commands,
        None,
        &catalog,
        0,
        false,
    ));
    assert_eq!(
        world.inventory().cursor_item,
        stack(bbb_protocol::item_types::VANILLA_ITEM_DIAMOND_ID)
    );

    // Clicking empty picker cell with non-empty cursor clears the cursor.
    state.hovered = Some(CreativeInventoryHover::Slot(CreativeInventorySlot::Picker(
        1,
    )));
    assert!(state.handle_action_press(
        &mut world,
        &mut counters,
        &commands,
        None,
        &catalog,
        0,
        false,
    ));
    assert_eq!(world.inventory().cursor_item, ItemStackSummary::empty());

    // key.swapOffhand (F) works on non-search tab (slot 45 offhand), blocked on Search tab.
    state.hovered = Some(CreativeInventoryHover::Slot(CreativeInventorySlot::Picker(
        0,
    )));
    let keys = KeyBindings::default();
    assert!(state.handle_action_key(
        &mut world,
        &mut counters,
        &commands,
        None,
        &catalog,
        &keys,
        KeyCode::KeyF,
        false,
    ));
    assert!(matches!(
        rx.try_recv().unwrap(),
        NetCommand::SetCreativeModeSlot(cmd)
            if cmd.slot_num == 45
                && cmd.item.item_id == Some(bbb_protocol::item_types::VANILLA_ITEM_DIAMOND_ID)
                && cmd.item.count == 64
    ));

    state.select_tab(&catalog.tabs[1]);
    state.hovered = Some(CreativeInventoryHover::Slot(CreativeInventorySlot::Picker(
        0,
    )));
    assert!(!state.handle_action_key(
        &mut world,
        &mut counters,
        &commands,
        None,
        &catalog,
        &keys,
        KeyCode::KeyQ,
        false,
    ));
    assert!(!state.handle_action_key(
        &mut world,
        &mut counters,
        &commands,
        None,
        &catalog,
        &keys,
        KeyCode::KeyF,
        false,
    ));
}

#[test]
fn creative_search_cache_reuses_live_snapshot_and_caches_tag_queries() {
    let mut world = WorldStore::new();
    world.begin_registry_configuration();
    for data in bbb_client_render::scene::synchronized_registry_test_fixture::minimal_non_empty_synchronized_registry_data() {
        world.record_registry_data(data);
    }
    world
        .finish_registry_configuration()
        .expect("finish registry configuration");
    world.apply_update_tags(bbb_protocol::packets::UpdateTags {
        registries: vec![
            bbb_protocol::packets::RegistryTags {
                registry: bbb_client_world::PAINTING_VARIANT_REGISTRY.to_string(),
                tags: vec![bbb_protocol::packets::TagNetworkPayload {
                    tag: "minecraft:placeable".to_string(),
                    entries: vec![0],
                }],
            },
            bbb_protocol::packets::RegistryTags {
                registry: bbb_client_world::INSTRUMENT_REGISTRY.to_string(),
                tags: vec![
                    bbb_protocol::packets::TagNetworkPayload {
                        tag: "minecraft:goat_horns".to_string(),
                        entries: vec![0],
                    },
                    bbb_protocol::packets::TagNetworkPayload {
                        tag: "minecraft:regular_goat_horns".to_string(),
                        entries: vec![0],
                    },
                    bbb_protocol::packets::TagNetworkPayload {
                        tag: "minecraft:screaming_goat_horns".to_string(),
                        entries: vec![],
                    },
                ],
            },
        ],
    });
    world
        .rebuild_creative_inventory(false)
        .expect("rebuild creative inventory");
    let shared_a = world
        .creative_inventory_snapshot_shared()
        .expect("shared snapshot");
    let shared_b = world
        .creative_inventory_snapshot_shared()
        .expect("shared snapshot");
    assert!(std::ptr::eq(&*shared_a, &*shared_b));

    let search_tab = world
        .creative_inventory_snapshot()
        .and_then(|snapshot| snapshot.tab("minecraft:search"))
        .expect("search tab");

    let builds_before = CREATIVE_SEARCH_CACHE.with(|cell| cell.borrow().index_builds);
    let first = creative_inventory_visible_items(&world, None, search_tab, "diamond");
    let builds_after_first = CREATIVE_SEARCH_CACHE.with(|cell| cell.borrow().index_builds);
    let second = creative_inventory_visible_items(&world, None, search_tab, "diamond");
    let third = creative_inventory_visible_items(&world, None, search_tab, "iron");
    let builds_after_third = CREATIVE_SEARCH_CACHE.with(|cell| cell.borrow().index_builds);
    assert!(!first.is_empty());
    assert_eq!(first.len(), second.len());
    assert!(!third.is_empty());
    assert_eq!(builds_after_first, builds_before + 1);
    assert_eq!(builds_after_third, builds_after_first);

    world.apply_update_tags(bbb_protocol::packets::UpdateTags {
        registries: vec![bbb_protocol::packets::RegistryTags {
            registry: "minecraft:item".to_string(),
            tags: vec![bbb_protocol::packets::TagNetworkPayload {
                tag: "example:gems".to_string(),
                entries: vec![bbb_protocol::item_types::VANILLA_ITEM_DIAMOND_ID],
            }],
        }],
    });
    let search_tab = world
        .creative_inventory_snapshot()
        .and_then(|snapshot| snapshot.tab("minecraft:search"))
        .expect("search tab");
    let scans_before = CREATIVE_SEARCH_CACHE.with(|cell| cell.borrow().tag_scans);
    let tag_first = creative_inventory_visible_items(&world, None, search_tab, "#gems");
    let scans_after_first = CREATIVE_SEARCH_CACHE.with(|cell| cell.borrow().tag_scans);
    let tag_second = creative_inventory_visible_items(&world, None, search_tab, "#gems");
    let scans_after_second = CREATIVE_SEARCH_CACHE.with(|cell| cell.borrow().tag_scans);
    assert_eq!(tag_first.len(), 1);
    assert_eq!(tag_second.len(), 1);
    assert_eq!(scans_after_first, scans_before + 1);
    assert_eq!(scans_after_second, scans_after_first);

    world.apply_update_tags(bbb_protocol::packets::UpdateTags {
        registries: vec![bbb_protocol::packets::RegistryTags {
            registry: "minecraft:item".to_string(),
            tags: vec![bbb_protocol::packets::TagNetworkPayload {
                tag: "example:gems".to_string(),
                entries: vec![
                    bbb_protocol::item_types::VANILLA_ITEM_DIAMOND_ID,
                    bbb_protocol::item_types::VANILLA_ITEM_EMERALD_ID,
                ],
            }],
        }],
    });
    let search_tab = world
        .creative_inventory_snapshot()
        .and_then(|snapshot| snapshot.tab("minecraft:search"))
        .expect("search tab");
    let tag_updated = creative_inventory_visible_items(&world, None, search_tab, "#gems");
    let scans_after_update = CREATIVE_SEARCH_CACHE.with(|cell| cell.borrow().tag_scans);
    assert_eq!(tag_updated.len(), 2);
    assert_eq!(scans_after_update, scans_after_second + 1);
}

#[test]
fn creative_click_without_drag_performs_pickup_instead_of_quick_craft() {
    let mut world = creative_action_world();
    let mut counters = NetCounters::default();
    let (tx, mut rx) = mpsc::channel(16);
    let commands = Some(tx);
    let inventory_tab = tab(
        "minecraft:inventory",
        CreativeInventoryTabRow::Bottom,
        0,
        CreativeInventoryTabType::Inventory,
        0,
    );
    let mut catalog = snapshot(1, false);
    catalog.tabs = vec![inventory_tab];
    let mut state = CreativeInventoryInputState::default();
    state.refresh_catalog(&catalog);

    world.apply_container_set_content(bbb_protocol::packets::ContainerSetContent {
        container_id: 0,
        state_id: 1,
        items: {
            let mut items = vec![ItemStackSummary::empty(); 46];
            items[36] = stack(bbb_protocol::item_types::VANILLA_ITEM_DIAMOND_ID);
            items
        },
        carried_item: stack(VANILLA_ITEM_STONE_ID),
    });
    world.open_local_inventory();
    state.hovered = Some(CreativeInventoryHover::Slot(
        CreativeInventorySlot::Inventory(36),
    ));

    assert!(state.handle_action_press(
        &mut world,
        &mut counters,
        &commands,
        None,
        &catalog,
        0,
        false,
    ));
    assert!(
        state.quick_craft_slots.is_empty(),
        "mouse down alone must not add a quick-craft slot"
    );
    assert!(state.handle_action_release(
        &mut world,
        &mut counters,
        &commands,
        None,
        &catalog,
        0,
        false,
    ));
    assert_eq!(
        world.inventory().inventory_menu_slot_item(36),
        Some(&stack(VANILLA_ITEM_STONE_ID)),
        "clicking an occupied different-item slot must swap via Pickup"
    );
    assert_eq!(
        world.inventory().cursor_item,
        stack(bbb_protocol::item_types::VANILLA_ITEM_DIAMOND_ID)
    );
    assert!(rx.try_recv().is_ok());
}

#[test]
fn creative_shift_press_drag_quick_crafts_and_shift_click_without_drag_quick_moves() {
    let mut world = creative_action_world();
    let mut counters = NetCounters::default();
    let (tx, mut rx) = mpsc::channel(16);
    let commands = Some(tx);
    let inventory_tab = tab(
        "minecraft:inventory",
        CreativeInventoryTabRow::Bottom,
        0,
        CreativeInventoryTabType::Inventory,
        0,
    );
    let mut catalog = snapshot(1, false);
    catalog.tabs = vec![inventory_tab];
    let mut state = CreativeInventoryInputState::default();
    state.refresh_catalog(&catalog);

    let mut carried = stack(VANILLA_ITEM_STONE_ID);
    carried.count = 4;
    world.apply_container_set_content(bbb_protocol::packets::ContainerSetContent {
        container_id: 0,
        state_id: 1,
        items: {
            let mut items = vec![ItemStackSummary::empty(); 46];
            items[36] = stack(VANILLA_ITEM_STONE_ID);
            items
        },
        carried_item: carried,
    });
    world.open_local_inventory();
    state.hovered = Some(CreativeInventoryHover::Slot(
        CreativeInventorySlot::Inventory(36),
    ));

    // Shift-press while carrying a stack arms quick-craft instead of immediately deleting slot 36.
    assert!(state.handle_action_press(
        &mut world,
        &mut counters,
        &commands,
        None,
        &catalog,
        0,
        true,
    ));
    assert_eq!(
        world.inventory().inventory_menu_slot_item(36),
        Some(&stack(VANILLA_ITEM_STONE_ID))
    );
    // Dragging across slots 36 and 37 distributes the carried stack.
    state.hovered = Some(CreativeInventoryHover::Slot(
        CreativeInventorySlot::Inventory(36),
    ));
    state.maybe_add_quick_craft_slot(&world, &catalog.tabs[0]);
    state.hovered = Some(CreativeInventoryHover::Slot(
        CreativeInventorySlot::Inventory(37),
    ));
    state.maybe_add_quick_craft_slot(&world, &catalog.tabs[0]);
    assert!(state.handle_action_release(
        &mut world,
        &mut counters,
        &commands,
        None,
        &catalog,
        0,
        true,
    ));
    assert_eq!(
        world
            .inventory()
            .inventory_menu_slot_item(36)
            .map(|s| s.count),
        Some(3)
    );
    assert_eq!(
        world
            .inventory()
            .inventory_menu_slot_item(37)
            .map(|s| s.count),
        Some(2)
    );
    assert!(world.inventory().cursor_item.item_id.is_none());
    while rx.try_recv().is_ok() {}

    // Shift-click without dragging while carrying a stack still falls back to QuickMove on release.
    world.apply_container_set_content(bbb_protocol::packets::ContainerSetContent {
        container_id: 0,
        state_id: 2,
        items: {
            let mut items = vec![ItemStackSummary::empty(); 46];
            items[38] = stack(bbb_protocol::item_types::VANILLA_ITEM_DIAMOND_ID);
            items
        },
        carried_item: stack(VANILLA_ITEM_STONE_ID),
    });
    state.hovered = Some(CreativeInventoryHover::Slot(
        CreativeInventorySlot::Inventory(38),
    ));
    assert!(state.handle_action_press(
        &mut world,
        &mut counters,
        &commands,
        None,
        &catalog,
        0,
        true,
    ));
    assert!(state.handle_action_release(
        &mut world,
        &mut counters,
        &commands,
        None,
        &catalog,
        0,
        true,
    ));
    assert_eq!(
        world.inventory().inventory_menu_slot_item(38),
        Some(&ItemStackSummary::empty())
    );
    assert!(rx.try_recv().is_ok());
}

#[test]
fn creative_drop_key_on_trash_slot_does_not_delete_carried_stack() {
    let mut world = creative_action_world();
    let mut counters = NetCounters::default();
    let (tx, mut rx) = mpsc::channel(8);
    let commands = Some(tx);
    let inventory_tab = tab(
        "minecraft:inventory",
        CreativeInventoryTabRow::Bottom,
        0,
        CreativeInventoryTabType::Inventory,
        0,
    );
    let mut catalog = snapshot(1, false);
    catalog.tabs = vec![inventory_tab];
    let mut state = CreativeInventoryInputState::default();
    state.refresh_catalog(&catalog);

    world.apply_container_set_content(bbb_protocol::packets::ContainerSetContent {
        container_id: 0,
        state_id: 1,
        items: vec![ItemStackSummary::empty(); 46],
        carried_item: stack(bbb_protocol::item_types::VANILLA_ITEM_DIAMOND_ID),
    });
    world.open_local_inventory();
    state.hovered = Some(CreativeInventoryHover::Slot(CreativeInventorySlot::Trash));

    assert!(!state.handle_action_key(
        &mut world,
        &mut counters,
        &commands,
        None,
        &catalog,
        &KeyBindings::default(),
        KeyCode::KeyQ,
        false,
    ));
    assert_eq!(
        world.inventory().cursor_item,
        stack(bbb_protocol::item_types::VANILLA_ITEM_DIAMOND_ID)
    );
    assert!(rx.try_recv().is_err());
}

#[test]
fn creative_double_click_collects_matching_stacks_via_pickup_all() {
    let mut world = creative_action_world();
    let mut counters = NetCounters::default();
    let (tx, mut rx) = mpsc::channel(16);
    let commands = Some(tx);
    let inventory_tab = tab(
        "minecraft:inventory",
        CreativeInventoryTabRow::Bottom,
        0,
        CreativeInventoryTabType::Inventory,
        0,
    );
    let mut catalog = snapshot(1, false);
    catalog.tabs = vec![inventory_tab];
    let mut state = CreativeInventoryInputState::default();
    state.refresh_catalog(&catalog);

    world.apply_container_set_content(bbb_protocol::packets::ContainerSetContent {
        container_id: 0,
        state_id: 1,
        items: {
            let mut items = vec![ItemStackSummary::empty(); 46];
            items[36] = stack(VANILLA_ITEM_STONE_ID);
            items[37] = stack(VANILLA_ITEM_STONE_ID);
            items[38] = stack(VANILLA_ITEM_STONE_ID);
            items
        },
        carried_item: ItemStackSummary::empty(),
    });
    world.open_local_inventory();
    state.hovered = Some(CreativeInventoryHover::Slot(
        CreativeInventorySlot::Inventory(36),
    ));

    // First click picks up slot 36 into the cursor.
    assert!(state.handle_action_press(
        &mut world,
        &mut counters,
        &commands,
        None,
        &catalog,
        0,
        false,
    ));
    assert!(state.handle_action_release(
        &mut world,
        &mut counters,
        &commands,
        None,
        &catalog,
        0,
        false,
    ));
    assert_eq!(world.inventory().cursor_item.count, 1);

    // Second rapid click on the same (now-empty) slot collects all matching stacks.
    assert!(state.handle_action_press(
        &mut world,
        &mut counters,
        &commands,
        None,
        &catalog,
        0,
        false,
    ));
    assert!(state.handle_action_release(
        &mut world,
        &mut counters,
        &commands,
        None,
        &catalog,
        0,
        false,
    ));
    assert_eq!(world.inventory().cursor_item.count, 3);
    assert_eq!(
        world.inventory().inventory_menu_slot_item(37),
        Some(&ItemStackSummary::empty())
    );
    assert_eq!(
        world.inventory().inventory_menu_slot_item(38),
        Some(&ItemStackSummary::empty())
    );
    assert!(rx.try_recv().is_ok());
}

#[test]
fn creative_search_plain_query_matches_tooltip_only_and_namespaced_matches_id() {
    let world = WorldStore::new();
    let mut sword = stack(bbb_protocol::item_types::VANILLA_ITEM_STONE_SWORD_ID);
    sword.component_patch = bbb_protocol::packets::DataComponentPatchSummary {
        custom_name: Some("Excalibur".to_string()),
        ..Default::default()
    }
    .into();
    let plain_sword = stack(bbb_protocol::item_types::VANILLA_ITEM_STONE_SWORD_ID);
    let mut search_tab = tab(
        "minecraft:search",
        CreativeInventoryTabRow::Top,
        6,
        CreativeInventoryTabType::Search,
        0,
    );
    search_tab.items = vec![plain_sword, sword];

    // Plain query without `:` must NOT match raw resource path `stone_sword`.
    assert!(creative_inventory_visible_items(&world, None, &search_tab, "stone_sword").is_empty());
    // Plain query matches display/tooltip text only.
    assert_eq!(
        creative_inventory_visible_items(&world, None, &search_tab, "stone sword").len(),
        1
    );
    assert_eq!(
        creative_inventory_visible_items(&world, None, &search_tab, "excalibur").len(),
        1
    );
    // Namespaced query matches namespace + (path OR tooltip text).
    assert_eq!(
        creative_inventory_visible_items(&world, None, &search_tab, "minecraft:stone_sword").len(),
        2
    );
    assert_eq!(
        creative_inventory_visible_items(&world, None, &search_tab, "minecraft:excalibur").len(),
        1
    );
}

#[test]
fn creative_shift_press_on_trash_with_carried_stack_arms_quick_craft_and_clears_only_on_release_without_drag(
) {
    let mut world = creative_action_world();
    let mut counters = NetCounters::default();
    let (tx, mut rx) = mpsc::channel(64);
    let commands = Some(tx);
    let inventory_tab = tab(
        "minecraft:inventory",
        CreativeInventoryTabRow::Bottom,
        0,
        CreativeInventoryTabType::Inventory,
        0,
    );
    let mut catalog = snapshot(1, false);
    catalog.tabs = vec![inventory_tab];
    let mut state = CreativeInventoryInputState::default();
    state.refresh_catalog(&catalog);

    let mut carried = stack(VANILLA_ITEM_STONE_ID);
    carried.count = 4;
    world.apply_container_set_content(bbb_protocol::packets::ContainerSetContent {
        container_id: 0,
        state_id: 1,
        items: {
            let mut items = vec![ItemStackSummary::empty(); 46];
            items[38] = stack(bbb_protocol::item_types::VANILLA_ITEM_DIAMOND_ID);
            items
        },
        carried_item: carried,
    });
    world.open_local_inventory();
    state.hovered = Some(CreativeInventoryHover::Slot(CreativeInventorySlot::Trash));

    // Shift-press on Trash while carrying must arm quick-craft instead of clearing inventory.
    assert!(state.handle_action_press(
        &mut world,
        &mut counters,
        &commands,
        None,
        &catalog,
        0,
        true,
    ));
    assert_eq!(
        world.inventory().inventory_menu_slot_item(38),
        Some(&stack(bbb_protocol::item_types::VANILLA_ITEM_DIAMOND_ID))
    );
    assert!(rx.try_recv().is_err());

    // Dragging onto hotbar slots 36 & 37 distributes the carried stack without clearing slot 38.
    state.hovered = Some(CreativeInventoryHover::Slot(
        CreativeInventorySlot::Inventory(36),
    ));
    state.maybe_add_quick_craft_slot(&world, &catalog.tabs[0]);
    state.hovered = Some(CreativeInventoryHover::Slot(
        CreativeInventorySlot::Inventory(37),
    ));
    state.maybe_add_quick_craft_slot(&world, &catalog.tabs[0]);
    assert!(state.handle_action_release(
        &mut world,
        &mut counters,
        &commands,
        None,
        &catalog,
        0,
        true,
    ));
    assert_eq!(
        world
            .inventory()
            .inventory_menu_slot_item(36)
            .map(|s| s.count),
        Some(2)
    );
    assert_eq!(
        world
            .inventory()
            .inventory_menu_slot_item(37)
            .map(|s| s.count),
        Some(2)
    );
    assert_eq!(
        world.inventory().inventory_menu_slot_item(38),
        Some(&stack(bbb_protocol::item_types::VANILLA_ITEM_DIAMOND_ID)),
        "dragging from Trash onto inventory slots must distribute, not clear inventory"
    );
    while rx.try_recv().is_ok() {}

    // Shift-press and release on Trash without dragging clears the entire inventory.
    world.apply_container_set_content(bbb_protocol::packets::ContainerSetContent {
        container_id: 0,
        state_id: 2,
        items: {
            let mut items = vec![ItemStackSummary::empty(); 46];
            items[38] = stack(bbb_protocol::item_types::VANILLA_ITEM_DIAMOND_ID);
            items
        },
        carried_item: stack(VANILLA_ITEM_STONE_ID),
    });
    state.hovered = Some(CreativeInventoryHover::Slot(CreativeInventorySlot::Trash));
    assert!(state.handle_action_press(
        &mut world,
        &mut counters,
        &commands,
        None,
        &catalog,
        0,
        true,
    ));
    assert_eq!(
        world.inventory().inventory_menu_slot_item(38),
        Some(&stack(bbb_protocol::item_types::VANILLA_ITEM_DIAMOND_ID)),
        "mouse-down alone must not clear inventory before release"
    );
    assert!(state.handle_action_release(
        &mut world,
        &mut counters,
        &commands,
        None,
        &catalog,
        0,
        true,
    ));
    assert_eq!(
        world.inventory().inventory_menu_slot_item(38),
        Some(&ItemStackSummary::empty()),
        "Shift-release on Trash without dragging clears inventory"
    );
    assert!(rx.try_recv().is_ok());
}
