use super::*;
use crate::options::{key_bindings::KeyBindings, ClientOptions};
use bbb_client_world::{
    CreativeInventoryBackground, CreativeInventoryMaterializationRevision,
    CreativeInventorySnapshot, CreativeInventoryTabRow, CreativeInventoryTabSnapshot,
    CreativeInventoryTabType, RegistryAccessRevision,
};
use bbb_protocol::packets::{
    ContainerSetSlot, OpenScreen, PlayerAbilities, RecipeBookSettings, RecipeBookTypeSettings,
    RenameItem, SetCursorItem, UpdateEnabledFeatures,
};

fn key_bindings_with(overrides: &[(&str, &str)]) -> KeyBindings {
    let mut options = ClientOptions::defaults(Default::default());
    for &(key, value) in overrides {
        options.set_dynamic_raw_for_test(key, value);
    }
    KeyBindings::from_options(&options)
}

#[test]
fn saturated_queue_blocks_container_click_and_quick_craft_without_local_mutation() {
    let (tx, mut rx) = mpsc::channel(2);
    tx.try_send(NetCommand::ClientTickEnd).unwrap();
    tx.try_send(NetCommand::ClientTickEnd).unwrap();
    let commands = Some(tx);
    let mut input = ClientInputState::container_for_test();
    let mut counters = NetCounters::default();
    let mut world = WorldStore::new();
    world.apply_set_player_inventory(SetPlayerInventory {
        slot: 0,
        item: item_stack(42, 4),
    });
    assert!(world.open_local_inventory());

    let surface = PhysicalSize::new(1280, 720);
    let layout = inventory_screen_layout(&world).unwrap();
    let (origin_x, origin_y) = inventory_screen_origin(surface, &layout);
    let slot_36 = layout.slots.iter().find(|s| s.slot_id == 36).unwrap();
    let slot_37 = layout.slots.iter().find(|s| s.slot_id == 37).unwrap();
    let pos_36 = PhysicalPosition::new(
        origin_x + f64::from(slot_36.x + 8),
        origin_y + f64::from(slot_36.y + 8),
    );
    let pos_37 = PhysicalPosition::new(
        origin_x + f64::from(slot_37.x + 8),
        origin_y + f64::from(slot_37.y + 8),
    );

    // Channel is completely full: ordinary pickup click must NOT mutate local inventory.
    assert!(handle_inventory_mouse_input(
        &mut input,
        &mut world,
        &mut counters,
        &commands,
        MouseButton::Left,
        ElementState::Pressed,
        Some(pos_36),
        surface,
    ));
    assert_eq!(counters.container_click_commands_queued, 0);
    assert_eq!(player_slot_item(&world, 0), item_stack(42, 4));
    assert_eq!(world.inventory().cursor_item, ItemStackSummary::empty());

    // Drain to leave capacity for 2 packets; a 2-slot quick-craft needs 4 permits
    // (start + 2 adds + finish), so it must reject the whole batch without mutating.
    assert_eq!(rx.try_recv().unwrap(), NetCommand::ClientTickEnd);
    assert_eq!(rx.try_recv().unwrap(), NetCommand::ClientTickEnd);
    input.container_mut().inventory_last_click_at = None;
    world.apply_set_cursor_item(SetCursorItem {
        item: item_stack(99, 4),
    });
    world.apply_set_player_inventory(SetPlayerInventory {
        slot: 0,
        item: ItemStackSummary::empty(),
    });
    assert!(handle_inventory_mouse_input(
        &mut input,
        &mut world,
        &mut counters,
        &commands,
        MouseButton::Left,
        ElementState::Pressed,
        Some(pos_36),
        surface,
    ));
    assert!(handle_inventory_cursor_moved(
        &mut input,
        &mut world,
        &mut counters,
        &commands,
        Some(pos_36),
        surface,
    ));
    assert!(handle_inventory_cursor_moved(
        &mut input,
        &mut world,
        &mut counters,
        &commands,
        Some(pos_37),
        surface,
    ));
    assert!(handle_inventory_mouse_input(
        &mut input,
        &mut world,
        &mut counters,
        &commands,
        MouseButton::Left,
        ElementState::Released,
        Some(pos_37),
        surface,
    ));

    assert_eq!(counters.container_click_commands_queued, 0);
    assert!(rx.try_recv().is_err());
    assert_eq!(world.inventory().cursor_item, item_stack(99, 4));
    assert_eq!(player_slot_item(&world, 0), ItemStackSummary::empty());
    assert_eq!(player_slot_item(&world, 1), ItemStackSummary::empty());
}

#[test]
fn container_and_creative_honor_rebound_mouse_and_keyboard_pick_and_swap_bindings() {
    let (tx, mut rx) = mpsc::channel(16);
    let commands = Some(tx);
    let mut counters = NetCounters::default();
    let mut world = WorldStore::new();
    world.apply_player_abilities(PlayerAbilities {
        invulnerable: true,
        flying: false,
        can_fly: true,
        instabuild: true,
        flying_speed: 0.05,
        walking_speed: 0.1,
    });
    world.apply_set_player_inventory(SetPlayerInventory {
        slot: 0,
        item: item_stack(42, 3),
    });
    assert!(world.open_local_inventory());

    let surface = PhysicalSize::new(1280, 720);
    let layout = inventory_screen_layout(&world).unwrap();
    let (origin_x, origin_y) = inventory_screen_origin(surface, &layout);
    let slot_36 = layout.slots.iter().find(|s| s.slot_id == 36).unwrap();
    let pos_36 = PhysicalPosition::new(
        origin_x + f64::from(slot_36.x + 8),
        origin_y + f64::from(slot_36.y + 8),
    );

    // Rebind key.pickItem -> KeyG, key.swapOffhand -> MouseMiddle.
    let mut input = ClientInputState::container_for_test();
    input.set_key_bindings(key_bindings_with(&[
        ("key_key.pickItem", "key.keyboard.g"),
        ("key_key.swapOffhand", "key.mouse.middle"),
    ]));

    // Middle-click must now swap offhand (button_num = 40), NOT clone!
    assert!(handle_inventory_mouse_input(
        &mut input,
        &mut world,
        &mut counters,
        &commands,
        MouseButton::Middle,
        ElementState::Pressed,
        Some(pos_36),
        surface,
    ));
    match rx.try_recv().unwrap() {
        NetCommand::ContainerClick(click) => {
            assert_eq!(click.slot_num, 36);
            assert_eq!(click.button_num, 40);
            assert_eq!(click.input, ContainerInput::Swap);
        }
        other => panic!("expected offhand swap click, got {other:?}"),
    }

    // Put item back in slot 36, hover it, and press rebound keyboard key.pickItem (KeyG) -> Clone.
    world.apply_set_player_inventory(SetPlayerInventory {
        slot: 0,
        item: item_stack(42, 3),
    });
    assert!(handle_inventory_cursor_moved(
        &mut input,
        &mut world,
        &mut counters,
        &commands,
        Some(pos_36),
        surface,
    ));
    assert!(handle_inventory_key_input(
        &mut input,
        &mut world,
        &mut counters,
        &commands,
        None,
        KeyCode::KeyG,
    ));
    match rx.try_recv().unwrap() {
        NetCommand::ContainerClick(click) => {
            assert_eq!(click.slot_num, 36);
            assert_eq!(click.button_num, 0);
            assert_eq!(click.input, ContainerInput::Clone);
        }
        other => panic!("expected keyboard clone click, got {other:?}"),
    }

    // Rebind key.hotbar.2 -> MouseMiddle and clear cursor: middle-click swaps with hotbar slot 1.
    world.apply_set_cursor_item(SetCursorItem {
        item: ItemStackSummary::empty(),
    });
    input.set_key_bindings(key_bindings_with(&[
        ("key_key.pickItem", "key.keyboard.g"),
        ("key_key.hotbar.2", "key.mouse.middle"),
    ]));
    assert!(handle_inventory_mouse_input(
        &mut input,
        &mut world,
        &mut counters,
        &commands,
        MouseButton::Middle,
        ElementState::Pressed,
        Some(pos_36),
        surface,
    ));
    match rx.try_recv().unwrap() {
        NetCommand::ContainerClick(click) => {
            assert_eq!(click.slot_num, 36);
            assert_eq!(click.button_num, 1);
            assert_eq!(click.input, ContainerInput::Swap);
        }
        other => panic!("expected hotbar swap click, got {other:?}"),
    }

    // Creative screen also honors rebound mouse swapOffhand / keyboard pickItem.
    let creative_snapshot = CreativeInventorySnapshot {
        generation: 1,
        revision: CreativeInventoryMaterializationRevision {
            registry: RegistryAccessRevision {
                session: 1,
                contents: 1,
                tags: 1,
            },
            enabled_features: vec!["minecraft:vanilla".to_string()],
            has_permissions: false,
        },
        tabs: vec![CreativeInventoryTabSnapshot {
            resource_id: "minecraft:inventory".to_string(),
            row: CreativeInventoryTabRow::Bottom,
            column: 6,
            title_key: "itemGroup.inventory".to_string(),
            icon: item_stack(1, 1),
            tab_type: CreativeInventoryTabType::Inventory,
            background: CreativeInventoryBackground::Inventory,
            aligned_right: true,
            show_title: false,
            can_scroll: false,
            items: Vec::new(),
        }],
    };
    let mut creative = creative::CreativeInventoryInputState::default();
    creative.refresh_catalog(&creative_snapshot);
    world.apply_container_set_content(ContainerSetContent {
        container_id: 0,
        state_id: 2,
        items: {
            let mut items = vec![ItemStackSummary::empty(); 46];
            items[36] = item_stack(42, 3);
            items
        },
        carried_item: ItemStackSummary::empty(),
    });
    let creative_origin_x =
        (f64::from(surface.width) - f64::from(bbb_client_render::HUD_CREATIVE_INVENTORY_WIDTH))
            * 0.5;
    let creative_origin_y =
        (f64::from(surface.height) - f64::from(bbb_client_render::HUD_CREATIVE_INVENTORY_HEIGHT))
            * 0.5;
    let slot_36_layout = bbb_client_render::hud_creative_inventory_slot_layouts(
        bbb_client_render::HudCreativeInventorySlotLayoutKind::Inventory,
    )
    .find(|s| s.slot == bbb_client_render::HudCreativeInventorySlot::Inventory(36))
    .unwrap();
    creative.set_cursor_position(
        Some(PhysicalPosition::new(
            creative_origin_x + f64::from(slot_36_layout.x + 8),
            creative_origin_y + f64::from(slot_36_layout.y + 8),
        )),
        surface,
        &creative_snapshot,
        0,
    );
    let creative_bindings = key_bindings_with(&[
        ("key_key.pickItem", "key.keyboard.g"),
        ("key_key.swapOffhand", "key.mouse.middle"),
    ]);
    assert!(creative.handle_mouse_action_press(
        &mut world,
        &mut counters,
        &commands,
        None,
        &creative_snapshot,
        &creative_bindings,
        MouseButton::Middle,
        false,
    ));
    assert_eq!(
        world.inventory().inventory_menu_slot_item(45),
        Some(&item_stack(42, 3)),
        "rebound MouseMiddle key.swapOffhand must swap slot 36 into offhand slot 45 in Creative"
    );
    while rx.try_recv().is_ok() {}

    // Put stack back in slot 36 and clone via rebound keyboard key.pickItem (KeyG).
    world.apply_container_set_content(ContainerSetContent {
        container_id: 0,
        state_id: 3,
        items: {
            let mut items = vec![ItemStackSummary::empty(); 46];
            items[36] = item_stack(42, 3);
            items
        },
        carried_item: ItemStackSummary::empty(),
    });
    assert!(creative.handle_action_key(
        &mut world,
        &mut counters,
        &commands,
        None,
        &creative_snapshot,
        &creative_bindings,
        KeyCode::KeyG,
        false,
    ));
    assert_eq!(world.inventory().cursor_item.item_id, Some(42));
    assert_eq!(world.inventory().cursor_item.count, 64);
}

#[test]
fn starting_drag_outside_panel_arms_quick_craft_and_distributes_without_dropping() {
    let (tx, mut rx) = mpsc::channel(16);
    let commands = Some(tx);
    let mut input = ClientInputState::container_for_test();
    let mut counters = NetCounters::default();
    let mut world = WorldStore::new();
    world.apply_set_cursor_item(SetCursorItem {
        item: item_stack(42, 4),
    });
    assert!(world.open_local_inventory());

    let surface = PhysicalSize::new(1280, 720);
    let layout = inventory_screen_layout(&world).unwrap();
    let (origin_x, origin_y) = inventory_screen_origin(surface, &layout);
    let outside = PhysicalPosition::new(origin_x - 20.0, origin_y + 10.0);
    let slot_36 = layout.slots.iter().find(|s| s.slot_id == 36).unwrap();
    let slot_37 = layout.slots.iter().find(|s| s.slot_id == 37).unwrap();
    let pos_36 = PhysicalPosition::new(
        origin_x + f64::from(slot_36.x + 8),
        origin_y + f64::from(slot_36.y + 8),
    );
    let pos_37 = PhysicalPosition::new(
        origin_x + f64::from(slot_37.x + 8),
        origin_y + f64::from(slot_37.y + 8),
    );

    // Press outside panel while carrying 4 items -> arms quick-craft, does NOT drop!
    assert!(handle_inventory_mouse_input(
        &mut input,
        &mut world,
        &mut counters,
        &commands,
        MouseButton::Left,
        ElementState::Pressed,
        Some(outside),
        surface,
    ));
    assert_eq!(counters.container_click_commands_queued, 0);
    assert_eq!(world.inventory().cursor_item, item_stack(42, 4));

    // Drag across slots 36 and 37 and release -> distributes 2 each with zero outside drop.
    assert!(handle_inventory_cursor_moved(
        &mut input,
        &mut world,
        &mut counters,
        &commands,
        Some(pos_36),
        surface,
    ));
    assert!(handle_inventory_cursor_moved(
        &mut input,
        &mut world,
        &mut counters,
        &commands,
        Some(pos_37),
        surface,
    ));
    assert!(handle_inventory_mouse_input(
        &mut input,
        &mut world,
        &mut counters,
        &commands,
        MouseButton::Left,
        ElementState::Released,
        Some(pos_37),
        surface,
    ));

    assert_eq!(counters.container_click_commands_queued, 4);
    assert_eq!(player_slot_item(&world, 0), item_stack(42, 2));
    assert_eq!(player_slot_item(&world, 1), item_stack(42, 2));
    assert_eq!(world.inventory().cursor_item, ItemStackSummary::empty());
    for _ in 0..4 {
        assert!(matches!(
            rx.try_recv().unwrap(),
            NetCommand::ContainerClick(click) if click.input == ContainerInput::QuickCraft
        ));
    }
    assert!(rx.try_recv().is_err());
}

#[test]
fn anvil_sync_resets_stale_server_rename_when_next_unnamed_item_enters_slot_zero() {
    let (tx, mut rx) = mpsc::channel(8);
    let commands = Some(tx);
    let mut input = ClientInputState::container_for_test();
    let mut counters = NetCounters::default();
    let mut world = WorldStore::new();
    world.apply_open_screen(OpenScreen {
        container_id: 7,
        menu_type_id: VANILLA_MENU_TYPE_ANVIL_ID,
        title: bbb_protocol::RichTextComponent::plain("Anvil"),
    });
    let mut items = vec![ItemStackSummary::empty(); 39];
    items[0] = item_stack(42, 1);
    world.apply_container_set_content(ContainerSetContent {
        container_id: 7,
        state_id: 1,
        items,
        carried_item: ItemStackSummary::empty(),
    });

    // Initial sync with unnamed sword 1 sends empty rename.
    input.sync_anvil_rename(&world, &mut counters, &commands, None);
    assert_eq!(
        rx.try_recv().unwrap(),
        NetCommand::RenameItem(RenameItem {
            name: String::new(),
        })
    );

    // User names sword 1 "Excalibur".
    assert!(handle_inventory_text_input(
        &mut input,
        &world,
        &mut counters,
        &commands,
        None,
        "Excalibur",
    ));
    assert_eq!(
        rx.try_recv().unwrap(),
        NetCommand::RenameItem(RenameItem {
            name: "Excalibur".to_string(),
        })
    );

    // Sword 1 is removed from slot 0: local box clears, no packet sent, stale server name remembered.
    world.apply_container_set_slot(ContainerSetSlot {
        container_id: 7,
        state_id: 2,
        slot: 0,
        item: ItemStackSummary::empty(),
    });
    input.sync_anvil_rename(&world, &mut counters, &commands, None);
    assert_eq!(input.anvil_rename_text(), "");
    assert!(rx.try_recv().is_err());

    // Unnamed tool 2 enters slot 0: sync must immediately send RenameItem("") to clear "Excalibur"!
    world.apply_container_set_slot(ContainerSetSlot {
        container_id: 7,
        state_id: 3,
        slot: 0,
        item: item_stack(99, 1),
    });
    input.sync_anvil_rename(&world, &mut counters, &commands, None);
    assert_eq!(
        rx.try_recv().unwrap(),
        NetCommand::RenameItem(RenameItem {
            name: String::new(),
        })
    );

    // Custom-named tool 3 enters slot 0: sync immediately sends its custom name.
    let mut named = item_stack(99, 1);
    named.component_patch.custom_name = Some("Lucky Pick".to_string());
    world.apply_container_set_slot(ContainerSetSlot {
        container_id: 7,
        state_id: 4,
        slot: 0,
        item: named,
    });
    input.sync_anvil_rename(&world, &mut counters, &commands, None);
    assert_eq!(input.anvil_rename_text(), "Lucky Pick");
    assert_eq!(
        rx.try_recv().unwrap(),
        NetCommand::RenameItem(RenameItem {
            name: "Lucky Pick".to_string(),
        })
    );
    assert!(rx.try_recv().is_err());
}

#[test]
fn recipe_book_anvil_and_creative_text_fields_place_caret_select_words_and_drag_select() {
    let surface = PhysicalSize::new(1280, 720);
    let mut counters = NetCounters::default();
    let commands = None;

    // 1. Recipe-book search box (bordered, text starts +4px inside box; fallback 6px glyphs).
    {
        let mut world = WorldStore::new();
        assert!(world.open_local_inventory());
        world.apply_recipe_book_settings(RecipeBookSettings {
            crafting: RecipeBookTypeSettings {
                open: true,
                filtering: false,
            },
            furnace: RecipeBookTypeSettings::default(),
            blast_furnace: RecipeBookTypeSettings::default(),
            smoker: RecipeBookTypeSettings::default(),
        });
        let mut input = ClientInputState::container_for_test();
        input
            .container_mut()
            .recipe_book_search
            .set_text("oak wood", None);
        let layout = inventory_screen_layout_for_surface(&world, surface).unwrap();
        let rb = layout.recipe_book.unwrap();
        let (origin_x, origin_y) = inventory_screen_origin(surface, &layout);
        let text_origin_x = origin_x + f64::from(rb.x + RECIPE_BOOK_SEARCH_BOX_X + 4);
        let box_mid_y = origin_y + f64::from(RECIPE_BOOK_SEARCH_BOX_Y + 6);

        // Single click at char 2 (12px) places caret at index 2 (not end=8).
        assert!(handle_inventory_mouse_input(
            &mut input,
            &mut world,
            &mut counters,
            &commands,
            MouseButton::Left,
            ElementState::Pressed,
            Some(PhysicalPosition::new(text_origin_x + 12.0, box_mid_y)),
            surface,
        ));
        assert_eq!(input.container().recipe_book_search.cursor(), 2);
        assert_eq!(input.container().recipe_book_search.selection(), 2);

        // Drag to char 6 (36px) extends selection (2..6).
        assert!(handle_inventory_cursor_moved(
            &mut input,
            &mut world,
            &mut counters,
            &commands,
            Some(PhysicalPosition::new(text_origin_x + 36.0, box_mid_y)),
            surface,
        ));
        assert_eq!(input.container().recipe_book_search.selection(), 2);
        assert_eq!(input.container().recipe_book_search.cursor(), 6);
        assert!(handle_inventory_mouse_input(
            &mut input,
            &mut world,
            &mut counters,
            &commands,
            MouseButton::Left,
            ElementState::Released,
            Some(PhysicalPosition::new(text_origin_x + 36.0, box_mid_y)),
            surface,
        ));

        // Double-click inside "wood" (char 5 = 30px) selects the word "wood" (4..8).
        input.container_mut().recipe_book_search_last_click_at = None;
        assert!(handle_inventory_mouse_input(
            &mut input,
            &mut world,
            &mut counters,
            &commands,
            MouseButton::Left,
            ElementState::Pressed,
            Some(PhysicalPosition::new(text_origin_x + 30.0, box_mid_y)),
            surface,
        ));
        assert!(handle_inventory_mouse_input(
            &mut input,
            &mut world,
            &mut counters,
            &commands,
            MouseButton::Left,
            ElementState::Released,
            Some(PhysicalPosition::new(text_origin_x + 30.0, box_mid_y)),
            surface,
        ));
        assert!(handle_inventory_mouse_input(
            &mut input,
            &mut world,
            &mut counters,
            &commands,
            MouseButton::Left,
            ElementState::Pressed,
            Some(PhysicalPosition::new(text_origin_x + 30.0, box_mid_y)),
            surface,
        ));
        assert_eq!(input.container().recipe_book_search.selection(), 4);
        assert_eq!(input.container().recipe_book_search.cursor(), 8);
    }

    // 2. Anvil rename box (borderless at x=62, y=24, width=103, height=12).
    {
        let mut world = WorldStore::new();
        world.apply_open_screen(OpenScreen {
            container_id: 7,
            menu_type_id: VANILLA_MENU_TYPE_ANVIL_ID,
            title: bbb_protocol::RichTextComponent::plain("Anvil"),
        });
        let mut items = vec![ItemStackSummary::empty(); 39];
        let mut sword = item_stack(42, 1);
        sword.component_patch.custom_name = Some("iron blade".to_string());
        items[0] = sword;
        world.apply_container_set_content(ContainerSetContent {
            container_id: 7,
            state_id: 1,
            items,
            carried_item: ItemStackSummary::empty(),
        });
        let mut input = ClientInputState::container_for_test();
        let layout = inventory_screen_layout_for_surface(&world, surface).unwrap();
        let (origin_x, origin_y) = inventory_screen_origin(surface, &layout);
        let text_origin_x = origin_x + 62.0;
        let box_mid_y = origin_y + 30.0;

        // Click at char 3 (18px) places caret at index 3.
        assert!(handle_inventory_mouse_input(
            &mut input,
            &mut world,
            &mut counters,
            &commands,
            MouseButton::Left,
            ElementState::Pressed,
            Some(PhysicalPosition::new(text_origin_x + 18.0, box_mid_y)),
            surface,
        ));
        assert_eq!(input.container().anvil_rename.cursor(), 3);

        // Drag to char 8 (48px) selects 3..8.
        assert!(handle_inventory_cursor_moved(
            &mut input,
            &mut world,
            &mut counters,
            &commands,
            Some(PhysicalPosition::new(text_origin_x + 48.0, box_mid_y)),
            surface,
        ));
        assert_eq!(input.container().anvil_rename.selection(), 3);
        assert_eq!(input.container().anvil_rename.cursor(), 8);
        assert!(handle_inventory_mouse_input(
            &mut input,
            &mut world,
            &mut counters,
            &commands,
            MouseButton::Left,
            ElementState::Released,
            Some(PhysicalPosition::new(text_origin_x + 48.0, box_mid_y)),
            surface,
        ));

        // Shift-click at char 1 (6px) extends selection to 3..1.
        input.container_mut().anvil_rename_last_click_at = None;
        input.shift_left_down = true;
        assert!(handle_inventory_mouse_input(
            &mut input,
            &mut world,
            &mut counters,
            &commands,
            MouseButton::Left,
            ElementState::Pressed,
            Some(PhysicalPosition::new(text_origin_x + 6.0, box_mid_y)),
            surface,
        ));
        assert_eq!(input.container().anvil_rename.selection(), 3);
        assert_eq!(input.container().anvil_rename.cursor(), 1);
    }

    // 3. Creative search box (borderless at x=82, y=6, width=80, height=9).
    {
        let mut world = WorldStore::new();
        world.apply_update_enabled_features(UpdateEnabledFeatures {
            features: vec!["minecraft:vanilla".to_string()],
        });
        world.apply_player_abilities(PlayerAbilities {
            invulnerable: true,
            flying: false,
            can_fly: true,
            instabuild: true,
            flying_speed: 0.05,
            walking_speed: 0.1,
        });
        let snapshot = CreativeInventorySnapshot {
            generation: 1,
            revision: CreativeInventoryMaterializationRevision {
                registry: RegistryAccessRevision {
                    session: 1,
                    contents: 1,
                    tags: 1,
                },
                enabled_features: vec!["minecraft:vanilla".to_string()],
                has_permissions: false,
            },
            tabs: vec![CreativeInventoryTabSnapshot {
                resource_id: "minecraft:search".to_string(),
                row: CreativeInventoryTabRow::Top,
                column: 6,
                title_key: "itemGroup.search".to_string(),
                icon: item_stack(1, 1),
                tab_type: CreativeInventoryTabType::Search,
                background: CreativeInventoryBackground::ItemSearch,
                aligned_right: true,
                show_title: false,
                can_scroll: true,
                items: vec![item_stack(1, 1)],
            }],
        };
        let mut creative = creative::CreativeInventoryInputState::default();
        creative.refresh_catalog(&snapshot);
        creative.search_mut().set_text("red wool", None);

        let origin_x =
            (f64::from(surface.width) - f64::from(bbb_client_render::HUD_CREATIVE_INVENTORY_WIDTH))
                * 0.5;
        let origin_y = (f64::from(surface.height)
            - f64::from(bbb_client_render::HUD_CREATIVE_INVENTORY_HEIGHT))
            * 0.5;
        let text_origin_x = origin_x + f64::from(bbb_client_render::HUD_CREATIVE_SEARCH_X);
        let box_mid_y = origin_y + f64::from(bbb_client_render::HUD_CREATIVE_SEARCH_Y + 4);

        // Single click at char 2 (12px) places caret at 2.
        creative.set_cursor_position(
            Some(PhysicalPosition::new(text_origin_x + 12.0, box_mid_y)),
            surface,
            &snapshot,
            1,
        );
        creative.handle_primary_press_with_shift(&snapshot, 1, false);
        assert_eq!(creative.hud_state(&snapshot, 1).unwrap().search.cursor(), 2);

        // Drag to char 6 (36px) extends selection (2..6).
        creative.set_cursor_position(
            Some(PhysicalPosition::new(text_origin_x + 36.0, box_mid_y)),
            surface,
            &snapshot,
            1,
        );
        let hud = creative.hud_state(&snapshot, 1).unwrap();
        assert_eq!(hud.search.selection(), 2);
        assert_eq!(hud.search.cursor(), 6);
        creative.handle_primary_release(&snapshot);
    }
}
