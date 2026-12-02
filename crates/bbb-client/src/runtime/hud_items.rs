use super::*;

#[cfg(test)]
pub(super) fn hotbar_item_icons(
    world: &WorldStore,
    item_runtime: Option<&NativeItemRuntime>,
    partial_tick: f32,
) -> [Option<HudItemIcon>; HUD_HOTBAR_SLOTS] {
    hotbar_item_icons_with_input_context(
        &HudItemModelContext::new(world, item_runtime),
        partial_tick,
        false,
        ItemModelKeybindContext::default(),
    )
}

#[cfg(test)]
pub(super) fn hotbar_item_icons_with_extended_view(
    world: &WorldStore,
    item_runtime: Option<&NativeItemRuntime>,
    partial_tick: f32,
    shift_down: bool,
) -> [Option<HudItemIcon>; HUD_HOTBAR_SLOTS] {
    hotbar_item_icons_with_input_context(
        &HudItemModelContext::new(world, item_runtime),
        partial_tick,
        shift_down,
        ItemModelKeybindContext::default(),
    )
}

pub(super) fn hotbar_item_icons_with_input_context(
    item_models: &HudItemModelContext<'_>,
    partial_tick: f32,
    shift_down: bool,
    keybind_context: ItemModelKeybindContext,
) -> [Option<HudItemIcon>; HUD_HOTBAR_SLOTS] {
    let world = item_models.world;
    let item_runtime = item_models.item_runtime;
    let mut icons: [Option<HudItemIcon>; HUD_HOTBAR_SLOTS] = std::array::from_fn(|_| None);
    if !world.hud_camera_player_is_local_player() {
        return icons;
    }
    let selected_slot = usize::from(world.local_player().selected_hotbar_slot.min(8));
    // Vanilla `IsUsingItem.get` (`IsUsingItem.java:14-17`) checks whether this
    // stack is the active use item; main-hand slots animate only during main-hand use.
    let using_main_hand = world.local_player().interaction.using_item
        && world
            .local_player()
            .interaction
            .using_item_hand
            .unwrap_or(bbb_protocol::packets::InteractionHand::MainHand)
            == bbb_protocol::packets::InteractionHand::MainHand;
    let pop_times = world.hotbar_pop_times();
    let hotbar = world.inventory().hotbar_item_states();
    for (slot_index, item) in hotbar.into_iter().enumerate() {
        let Some(item) = item else { continue };
        let selected_item = slot_index == selected_slot;
        let fishing_rod_cast =
            local_player_fishing_rod_casts_item(world, item_runtime, item.item, selected_item);
        icons[slot_index] = hud_item_icon(
            item_models,
            item.item,
            HudItemSlotState {
                bundle_selected_item_index: item.local_selected_bundle_item_index(),
                using_item: using_main_hand && selected_item,
                selected_item,
                fishing_rod_cast,
                shift_down,
                keybind: keybind_context,
                seed: i32::try_from(slot_index + 1).unwrap_or(0),
                ..HudItemSlotState::default()
            },
            world.local_player_team_color_rgb(),
            partial_tick,
        );
        // Vanilla `Gui.extractSlot` poses the slot by
        // `itemStack.getPopTime() - getGameTimeDeltaPartialTick(false)`.
        if let Some(icon) = icons[slot_index].as_mut() {
            icon.pop = pop_times
                .get(slot_index)
                .map_or(0.0, |ticks| f32::from(*ticks) - partial_tick);
        }
    }

    icons
}

pub(super) fn hud_offhand_slot_side(world: &WorldStore) -> Option<bool> {
    (world.hud_camera_player_is_local_player()
        && world
            .inventory()
            .offhand_item_state()
            .is_some_and(|state| state.item.count > 0))
    .then(|| !world.local_player_main_arm_left().unwrap_or(false))
}

pub(super) fn hud_offhand_slot(
    item_models: &HudItemModelContext<'_>,
    partial_tick: f32,
    shift_down: bool,
    keybind_context: ItemModelKeybindContext,
) -> Option<HudOffhandSlot> {
    let world = item_models.world;
    let on_left = hud_offhand_slot_side(world)?;
    let offhand = world.inventory().offhand_item_state()?;
    let using_offhand = world.local_player().interaction.using_item
        && world.local_player().interaction.using_item_hand
            == Some(bbb_protocol::packets::InteractionHand::OffHand);
    let icon = hud_item_icon(
        item_models,
        offhand.item,
        HudItemSlotState {
            bundle_selected_item_index: offhand.local_selected_bundle_item_index(),
            using_item: using_offhand,
            shift_down,
            keybind: keybind_context,
            seed: i32::try_from(HUD_HOTBAR_SLOTS + 1).unwrap_or(0),
            ..HudItemSlotState::default()
        },
        world.local_player_team_color_rgb(),
        partial_tick,
    )?;
    Some(HudOffhandSlot { on_left, icon })
}

pub(super) fn hud_offhand_block_item_model(
    item_models: &HudItemModelContext<'_>,
    terrain_textures: &TerrainTextureState,
    shift_down: bool,
    keybind_context: ItemModelKeybindContext,
) -> Option<HudBlockItemModel> {
    let world = item_models.world;

    hud_offhand_slot_side(world)?;
    let offhand = world.inventory().offhand_item_state()?;
    let using_offhand = world.local_player().interaction.using_item
        && world.local_player().interaction.using_item_hand
            == Some(bbb_protocol::packets::InteractionHand::OffHand);
    hud_block_item_model(
        item_models,
        offhand.item,
        HudItemSlotState {
            bundle_selected_item_index: offhand.local_selected_bundle_item_index(),
            using_item: using_offhand,
            shift_down,
            keybind: keybind_context,
            seed: i32::try_from(HUD_HOTBAR_SLOTS + 1).unwrap_or(0),
            ..HudItemSlotState::default()
        },
        world.local_player_team_color_rgb(),
        terrain_textures,
    )
}

pub(super) fn hotbar_block_item_models(
    item_models: &HudItemModelContext<'_>,
    terrain_textures: &TerrainTextureState,
    shift_down: bool,
    keybind_context: ItemModelKeybindContext,
) -> Vec<Option<HudBlockItemModel>> {
    let world = item_models.world;
    let item_runtime = item_models.item_runtime;
    let mut models: Vec<Option<HudBlockItemModel>> = (0..HUD_HOTBAR_SLOTS).map(|_| None).collect();
    if !world.hud_camera_player_is_local_player() {
        return models;
    }
    let selected_slot = usize::from(world.local_player().selected_hotbar_slot.min(8));
    let using_main_hand = world.local_player().interaction.using_item
        && world
            .local_player()
            .interaction
            .using_item_hand
            .unwrap_or(bbb_protocol::packets::InteractionHand::MainHand)
            == bbb_protocol::packets::InteractionHand::MainHand;
    let hotbar = world.inventory().hotbar_item_states();
    for (slot, item) in hotbar.into_iter().enumerate() {
        let Some(item) = item else { continue };
        let selected_item = slot == selected_slot;
        let fishing_rod_cast =
            local_player_fishing_rod_casts_item(world, item_runtime, item.item, selected_item);
        models[slot] = hud_block_item_model(
            item_models,
            item.item,
            HudItemSlotState {
                bundle_selected_item_index: item.local_selected_bundle_item_index(),
                using_item: using_main_hand && selected_item,
                selected_item,
                fishing_rod_cast,
                shift_down,
                keybind: keybind_context,
                seed: i32::try_from(slot + 1).unwrap_or(0),
                ..HudItemSlotState::default()
            },
            world.local_player_team_color_rgb(),
            terrain_textures,
        );
    }
    models
}

#[cfg(test)]
mod tests {
    use super::*;
    use bbb_protocol::packets::{InteractionHand, ItemStackSummary, SetPlayerInventory};

    #[test]
    fn offhand_use_animates_offhand_slot_without_animating_selected_mainhand_slot() {
        let root =
            std::env::temp_dir().join(format!("bbb-hud-items-offhand-use-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let assets = root
            .join("sources")
            .join(bbb_client_assets::MC_VERSION)
            .join("assets")
            .join("minecraft");
        let write = |path: std::path::PathBuf, body: &str| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        };
        write(
            assets.join("atlases").join("items.json"),
            r#"{"sources":[{"type":"minecraft:directory","prefix":"item/","source":"item"}]}"#,
        );
        write(
            assets.join("atlases").join("blocks.json"),
            r#"{"sources":[]}"#,
        );
        write(
            assets.join("items").join("bow.json"),
            r#"{"model":{"type":"minecraft:condition","property":"minecraft:using_item","on_false":{"type":"minecraft:model","model":"minecraft:item/bow"},"on_true":{"type":"minecraft:model","model":"minecraft:item/bow_pulling_0"}}}"#,
        );
        for (name, rgba) in [
            ("bow", [80u8, 120, 160, 255]),
            ("bow_pulling_0", [160u8, 80, 120, 255]),
        ] {
            write(
                assets
                    .join("models")
                    .join("item")
                    .join(format!("{name}.json")),
                &format!(
                    r#"{{"parent":"minecraft:builtin/generated","textures":{{"layer0":"minecraft:item/{name}"}}}}"#
                ),
            );
            let tex = assets
                .join("textures")
                .join("item")
                .join(format!("{name}.png"));
            std::fs::create_dir_all(tex.parent().unwrap()).unwrap();
            image::save_buffer(&tex, &rgba, 1, 1, image::ColorType::Rgba8).unwrap();
        }
        write(assets.join("lang").join("en_us.json"), "{}");
        crate::item_registry_test_fixture::write_item_registry_fixture(&root, &["bow"]);
        let item_runtime =
            NativeItemRuntime::load(&bbb_client_assets::PackRoots::from_root(&root).unwrap())
                .unwrap();
        let stack = ItemStackSummary {
            item_id: Some(0),
            count: 1,
            component_patch: Default::default(),
        };
        let normal_uv = item_runtime
            .resolve_item_model(
                &stack,
                &bbb_client_render::item_model::ItemModelContext::new(
                    bbb_client_assets::BlockModelDisplayContext::Gui,
                ),
            )
            .and_then(|model| model.flat_icon())
            .unwrap()
            .layers[0]
            .uv;
        let using_uv = item_runtime
            .resolve_item_model(
                &stack,
                &bbb_client_render::item_model::ItemModelContext {
                    using_item: true,
                    ..bbb_client_render::item_model::ItemModelContext::new(
                        bbb_client_assets::BlockModelDisplayContext::Gui,
                    )
                },
            )
            .and_then(|model| model.flat_icon())
            .unwrap()
            .layers[0]
            .uv;
        assert_ne!(normal_uv, using_uv);

        let mut world = WorldStore::new();
        world.apply_set_player_inventory(SetPlayerInventory {
            slot: 0,
            item: stack.clone(),
        });
        world.apply_set_player_inventory(SetPlayerInventory {
            slot: 40,
            item: stack,
        });
        assert!(world.set_local_selected_hotbar_slot(0));
        world.set_local_using_item_with_hand(true, InteractionHand::OffHand);

        let models = HudItemModelContext::new(&world, Some(&item_runtime));
        let hotbar = hotbar_item_icons_with_input_context(
            &models,
            0.0,
            false,
            ItemModelKeybindContext::default(),
        );
        let offhand = hud_offhand_slot(&models, 0.0, false, ItemModelKeybindContext::default())
            .expect("offhand slot");
        assert_eq!(
            hotbar[0].as_ref().unwrap().layers[0].uv,
            HudUvRect {
                min: normal_uv.min,
                max: normal_uv.max,
            }
        );
        assert_eq!(
            offhand.icon.layers[0].uv,
            HudUvRect {
                min: using_uv.min,
                max: using_uv.max,
            }
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
