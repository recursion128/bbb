use super::inventory_items::{
    apply_stonecutter_recipe_hover_highlight, hud_inventory_quick_craft_slot_preview,
    push_yellow_item_count_label, QUICK_CRAFT_SLOT_FILL_COLOR,
};
use super::*;
use crate::input::InventorySlotLayout;

const CRAFTER_GRID_SLOT_COUNT: i16 = 9;

#[derive(Debug, Clone, PartialEq)]
struct CachedInventorySlotInput {
    slot_id: i16,
    x: i32,
    y: i32,
    item: Option<ItemStackSummary>,
    bundle_selected: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DynamicItemWorldContext {
    day_time: Option<i64>,
    player_position_bits: Option<[u64; 3]>,
    player_y_rot_bits: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
struct InventorySlotCacheKey {
    level_generation: u64,
    resource_generation: u64,
    resources_loaded: bool,
    terrain_textures_epoch: u64,
    background: InventoryScreenBackground,
    container_id: i32,
    open_container_revision: u64,
    local_inventory_open: bool,
    selected_hotbar_slot_id: Option<i16>,
    owner_team_color_rgb: Option<u32>,
    owner_main_hand_left: Option<bool>,
    shift_down: bool,
    keybind_context: ItemModelKeybindContext,
    quick_craft_button_num: Option<i8>,
    quick_craft_slots: Vec<i16>,
    quick_craft_carried_item: Option<ItemStackSummary>,
    slot_inputs: Vec<CachedInventorySlotInput>,
    /// Populated only when at least one slot contains a clock, compass, or
    /// non-vanilla item whose resolved model varies with world time or pose.
    dynamic_item_context: Option<DynamicItemWorldContext>,
}

/// Caches projected container slots (2D icons and 3D block models) independently
/// of cursor position, hover target, tooltips, and frame-varying cooldown or
/// entity preview animations. Cached slots always store `cooldown_progress = None`
/// so expired cooldown overlays can never reappear on later cache hits.
#[derive(Debug, Default)]
pub(super) struct InventorySlotCache {
    key: Option<InventorySlotCacheKey>,
    slots: Vec<HudInventorySlot>,
    quick_craft_fill_layers: Vec<HudInventoryFillLayer>,
    quick_craft_count_labels: Vec<HudInventoryTextLabel>,
    #[cfg(test)]
    pub(super) slot_rebuilds: usize,
}

#[derive(Debug, Clone)]
pub(super) struct HudInventoryScreenBuild {
    pub(super) screen: HudInventoryScreen,
    pub(super) background: InventoryScreenBackground,
    pub(super) main_offset_x: i32,
    pub(super) carried_floating_index: Option<usize>,
    pub(super) carried_remainder_label_index: Option<usize>,
    pub(super) had_cooldowns: bool,
}

fn item_needs_dynamic_world_context(stack: &ItemStackSummary) -> bool {
    let Some(item_id) = stack.item_id else {
        return false;
    };
    if stack.count <= 0 {
        return false;
    }
    match bbb_protocol::item_types::vanilla_item_type(item_id) {
        Some(entry) => matches!(
            entry.resource_id,
            "minecraft:clock" | "minecraft:compass" | "minecraft:recovery_compass"
        ),
        None => true,
    }
}

fn update_inventory_slot_cooldowns(
    slots: &mut [HudInventorySlot],
    world: &WorldStore,
    container: &ContainerState,
    item_runtime: Option<&NativeItemRuntime>,
    quick_craft_button_num: Option<i8>,
    quick_craft_slots: &[i16],
    partial_tick: f32,
) {
    let has_cooldowns = !world.cooldowns().is_empty();
    for slot in slots {
        let Some(icon) = slot.icon.as_mut() else {
            continue;
        };
        if !has_cooldowns {
            icon.cooldown_progress = None;
            continue;
        }
        let Ok(slot_id) = i16::try_from(slot.slot_id) else {
            continue;
        };
        if let Some((preview_item, _)) = hud_inventory_quick_craft_slot_preview(
            world,
            container,
            slot_id,
            quick_craft_button_num,
            quick_craft_slots,
        ) {
            icon.cooldown_progress = hud_item_cooldown_progress_for_stack(
                world,
                item_runtime,
                &preview_item,
                partial_tick,
            );
        } else if let Some(inv_slot) = world.inventory().container_slot(container, slot_id) {
            icon.cooldown_progress = hud_item_cooldown_progress_for_stack(
                world,
                item_runtime,
                inv_slot.item,
                partial_tick,
            );
        } else {
            icon.cooldown_progress = None;
        }
    }
}

/// Fast-patches only the frame-varying parts of a cached container screen
/// (cooldown progress bars, enchanting book / player / mount entity previews,
/// and carried cursor item position) without rebuilding slot models, tooltips,
/// background layout, or narration.
#[allow(clippy::too_many_arguments)]
pub(super) fn patch_container_screen_dynamic_state(
    build: &mut HudInventoryScreenBuild,
    world: &WorldStore,
    item_runtime: Option<&NativeItemRuntime>,
    local_state: &InventoryHudLocalState,
    enchantment_book: Option<EnchantmentBookHudState>,
    partial_tick: f32,
    previous_carried_cursor: Option<(i32, i32)>,
    current_carried_cursor: Option<(i32, i32)>,
) {
    let container = if world.local_inventory_is_open() {
        &world.inventory().inventory_menu
    } else {
        let Some(open) = world.inventory().open_container.as_ref() else {
            return;
        };
        open
    };
    let has_cooldowns = !world.cooldowns().is_empty();
    if has_cooldowns || build.had_cooldowns {
        update_inventory_slot_cooldowns(
            &mut build.screen.slots,
            world,
            container,
            item_runtime,
            local_state.quick_craft_button_num,
            &local_state.quick_craft_slots,
            partial_tick,
        );
        if let Some(idx) = build.carried_floating_index {
            if let Some(carried) = build.screen.floating_items.get_mut(idx) {
                carried.icon.cooldown_progress = if has_cooldowns {
                    hud_item_cooldown_progress_for_stack(
                        world,
                        item_runtime,
                        &world.inventory().cursor_item,
                        partial_tick,
                    )
                } else {
                    None
                };
            }
        }
        build.had_cooldowns = has_cooldowns;
    }
    if matches!(
        build.background,
        InventoryScreenBackground::EnchantmentTable
            | InventoryScreenBackground::LocalInventory
            | InventoryScreenBackground::Mount { .. }
    ) {
        let mut previews = hud_inventory_entity_previews(
            world,
            item_runtime,
            build.background,
            local_state,
            enchantment_book,
            partial_tick,
        );
        offset_hud_entity_previews(&mut previews, build.main_offset_x);
        build.screen.entity_previews = previews;
    }
    if let (Some((prev_x, prev_y)), Some((cur_x, cur_y))) =
        (previous_carried_cursor, current_carried_cursor)
    {
        let dx = cur_x - prev_x;
        let dy = cur_y - prev_y;
        if dx != 0 || dy != 0 {
            if let Some(idx) = build.carried_floating_index {
                if let Some(item) = build.screen.floating_items.get_mut(idx) {
                    item.x += dx;
                    item.y += dy;
                }
            }
            if let Some(idx) = build.carried_remainder_label_index {
                if let Some(label) = build.screen.text_labels.get_mut(idx) {
                    label.x += dx;
                    label.y += dy;
                }
            }
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct InventoryHudLocalState {
    pub(super) stonecutter_recipe_scroll_row: Option<i32>,
    pub(super) beacon_effect_selection: Option<(Option<i32>, Option<i32>)>,
    pub(super) loom_pattern_scroll_row: Option<i32>,
    pub(super) loom_selected_pattern_index: Option<i32>,
    pub(super) anvil_rename_text: Option<String>,
    pub(super) anvil_rename_field: Option<crate::input::TextField>,
    pub(super) recipe_book_search: RecipeBookSearchHudState,
    pub(super) recipe_book_tabs: RecipeBookTabSelectionHudState,
    pub(super) recipe_book_pages: RecipeBookPageHudState,
    pub(super) recipe_book_presentation: RecipeBookPresentationHudState,
    pub(super) recipe_book_overlay: Option<RecipeBookOverlayHudState>,
    pub(super) recipe_book_overlay_recipe_ids: Vec<i32>,
    pub(super) cursor_position: Option<(i32, i32)>,
    pub(super) merchant_focused_trade_row: Option<i32>,
    pub(super) quick_craft_button_num: Option<i8>,
    pub(super) quick_craft_slots: Vec<i16>,
    pub(super) shift_down: bool,
    pub(super) keybind_context: ItemModelKeybindContext,
    pub(super) advanced_item_tooltips: bool,
    pub(super) item_inspector: bool,
    pub(super) smithing: smithing_screen::SmithingScreenFrame,
}

/// Test helper: the inventory screen with default local state and no resident terrain atlas (so block
/// items resolve no 3D model — the tests assert the 2D icon / layout path).
#[cfg(test)]
pub(super) fn hud_inventory_screen(
    world: &WorldStore,
    item_runtime: Option<&NativeItemRuntime>,
    hovered_slot_id: Option<i16>,
    partial_tick: f32,
) -> Option<HudInventoryScreen> {
    hud_inventory_screen_with_local_state(
        world,
        item_runtime,
        &TerrainTextureState::default(),
        hovered_slot_id,
        InventoryHudLocalState::default(),
        partial_tick,
    )
}

#[cfg(test)]
pub(super) fn hud_inventory_screen_with_local_state(
    world: &WorldStore,
    item_runtime: Option<&NativeItemRuntime>,
    terrain_textures: &TerrainTextureState,
    hovered_slot_id: Option<i16>,
    local_state: InventoryHudLocalState,
    partial_tick: f32,
) -> Option<HudInventoryScreen> {
    hud_inventory_screen_with_local_state_for_surface(
        world,
        item_runtime,
        terrain_textures,
        hovered_slot_id,
        local_state,
        winit::dpi::PhysicalSize::new(1280, 720),
        partial_tick,
    )
}

pub(super) fn update_advancement_hover_fade(
    screen: &mut AdvancementsScreen,
    world: &WorldStore,
    cursor_position: Option<(i32, i32)>,
    surface_size: winit::dpi::PhysicalSize<u32>,
) {
    let widgets = world.selected_advancement_widgets();
    let scroll_delta = screen.scroll_delta(world.selected_advancements_tab());
    let Some((scroll_x, scroll_y)) = advancements_widget_scroll(&widgets, scroll_delta) else {
        screen.update_hover_fade(false);
        return;
    };
    let (window_x, window_y) = advancements_window_origin_for_surface(surface_size);
    let inside_x = window_x + ADVANCEMENTS_WINDOW_INSIDE_X;
    let inside_y = window_y + ADVANCEMENTS_WINDOW_INSIDE_Y;
    let hovering = advancement_hovered_widget(
        &widgets,
        scroll_x,
        scroll_y,
        inside_x,
        inside_y,
        cursor_position,
    )
    .is_some();
    screen.update_hover_fade(hovering);
}

#[cfg(test)]
pub(super) fn hud_inventory_screen_with_local_state_for_surface(
    world: &WorldStore,
    item_runtime: Option<&NativeItemRuntime>,
    terrain_textures: &TerrainTextureState,
    hovered_slot_id: Option<i16>,
    local_state: InventoryHudLocalState,
    surface_size: winit::dpi::PhysicalSize<u32>,
    partial_tick: f32,
) -> Option<HudInventoryScreen> {
    let hud_fonts = approximate_inventory_hud_fonts();
    hud_inventory_screen_for_surface(
        world,
        item_runtime,
        terrain_textures,
        hovered_slot_id,
        local_state,
        surface_size,
        &hud_fonts,
        None,
        None,
        partial_tick,
    )
}

#[cfg(test)]
pub(super) fn approximate_inventory_hud_fonts() -> HudFontGlyphBook {
    let mut glyphs = bbb_client_render::HudFontGlyphMap::new();
    for ch in ' '..='~' {
        let advance = hud_ascii_approx_char_width(ch);
        glyphs.insert_first_wins(
            ch,
            bbb_client_render::HudAsciiGlyph {
                width: advance.saturating_sub(1),
                height: 8,
                advance: advance as f32,
                ..bbb_client_render::HudAsciiGlyph::default()
            },
        );
    }
    HudFontGlyphBook::from_fonts(
        "minecraft:default",
        BTreeMap::from([
            ("minecraft:default".to_string(), glyphs.clone()),
            (ENCHANTMENT_ALT_FONT_ID.to_string(), glyphs),
        ]),
    )
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(super) fn hud_inventory_screen_for_surface(
    world: &WorldStore,
    item_runtime: Option<&NativeItemRuntime>,
    terrain_textures: &TerrainTextureState,
    hovered_slot_id: Option<i16>,
    local_state: InventoryHudLocalState,
    surface_size: winit::dpi::PhysicalSize<u32>,
    hud_fonts: &HudFontGlyphBook,
    entity_variant_textures: Option<&NativeEntityVariantTextureRuntime>,
    enchantment_book: Option<EnchantmentBookHudState>,
    partial_tick: f32,
) -> Option<HudInventoryScreen> {
    let mut slot_cache = InventorySlotCache::default();
    hud_inventory_screen_for_surface_cached(
        world,
        item_runtime,
        terrain_textures,
        0,
        hovered_slot_id,
        local_state,
        surface_size,
        hud_fonts,
        entity_variant_textures,
        enchantment_book,
        partial_tick,
        &mut slot_cache,
    )
    .map(|build| build.screen)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn hud_inventory_screen_for_surface_cached(
    world: &WorldStore,
    item_runtime: Option<&NativeItemRuntime>,
    terrain_textures: &TerrainTextureState,
    terrain_textures_epoch: u64,
    hovered_slot_id: Option<i16>,
    local_state: InventoryHudLocalState,
    surface_size: winit::dpi::PhysicalSize<u32>,
    hud_fonts: &HudFontGlyphBook,
    entity_variant_textures: Option<&NativeEntityVariantTextureRuntime>,
    enchantment_book: Option<EnchantmentBookHudState>,
    partial_tick: f32,
    slot_cache: &mut InventorySlotCache,
) -> Option<HudInventoryScreenBuild> {
    let layout = inventory_screen_layout_for_surface(world, surface_size)?;
    if layout.background == InventoryScreenBackground::Lectern {
        return None;
    }
    let container = if world.local_inventory_is_open() {
        &world.inventory().inventory_menu
    } else {
        world.inventory().open_container.as_ref()?
    };
    let enchantment_options =
        enchantment_option_hud_states(world, local_state.cursor_position, hud_fonts);
    let main_offset_x = layout
        .recipe_book
        .map(|recipe_book| recipe_book.main_gui_x_offset)
        .unwrap_or_default();
    let recipe_book_x = layout
        .recipe_book
        .map(|recipe_book| recipe_book.x)
        .unwrap_or_default();
    let recipe_book_cursor_position = local_state
        .cursor_position
        .map(|(x, y)| (x - recipe_book_x, y));

    let selected_hotbar_slot_id = inventory_screen_selected_hotbar_slot_id(world);
    let background = layout.background;
    let loom_presentation = (background == InventoryScreenBackground::Loom).then(|| {
        loom_screen::loom_table_presentation(
            world,
            item_runtime,
            entity_variant_textures,
            local_state.loom_pattern_scroll_row.unwrap_or_default(),
            local_state.loom_selected_pattern_index,
            local_state.cursor_position,
        )
    });
    let hud_glyphs = hud_fonts.glyphs(None);
    let has_quick_craft =
        local_state.quick_craft_button_num.is_some() && !local_state.quick_craft_slots.is_empty();
    let mut needs_dynamic_world_context = false;
    let slot_inputs: Vec<CachedInventorySlotInput> = layout
        .slots
        .iter()
        .copied()
        .map(|slot_layout| {
            let inv_slot = world.inventory().container_slot(container, slot_layout.slot_id);
            let item = inv_slot.map(|slot| slot.item.clone());
            if item.as_ref().is_some_and(item_needs_dynamic_world_context) {
                needs_dynamic_world_context = true;
            }
            CachedInventorySlotInput {
                slot_id: slot_layout.slot_id,
                x: slot_layout.x,
                y: slot_layout.y,
                item,
                bundle_selected: inv_slot.map_or(-1, |slot| slot.local_selected_bundle_item_index),
            }
        })
        .collect();
    if has_quick_craft && item_needs_dynamic_world_context(&world.inventory().cursor_item) {
        needs_dynamic_world_context = true;
    }
    let dynamic_item_context = needs_dynamic_world_context.then(|| {
        let day_time = world.world_time().map(|time| time.day_time);
        let pose = world.local_player_pose();
        DynamicItemWorldContext {
            day_time,
            player_position_bits: pose
                .map(|p| [p.position.x.to_bits(), p.position.y.to_bits(), p.position.z.to_bits()]),
            player_y_rot_bits: pose.map(|p| p.y_rot.to_bits()),
        }
    });
    let slot_cache_key = InventorySlotCacheKey {
        level_generation: world.client_level_generation(),
        resource_generation: item_runtime.map_or(0, NativeItemRuntime::resource_generation),
        resources_loaded: item_runtime.is_some(),
        terrain_textures_epoch,
        background,
        container_id: container.container_id,
        open_container_revision: world.inventory().open_container_revision,
        local_inventory_open: world.local_inventory_is_open(),
        selected_hotbar_slot_id,
        owner_team_color_rgb: world.local_player_team_color_rgb(),
        owner_main_hand_left: world.local_player_main_arm_left(),
        shift_down: local_state.shift_down,
        keybind_context: local_state.keybind_context,
        quick_craft_button_num: local_state.quick_craft_button_num,
        quick_craft_slots: local_state.quick_craft_slots.clone(),
        quick_craft_carried_item: has_quick_craft.then(|| world.inventory().cursor_item.clone()),
        slot_inputs,
        dynamic_item_context,
    };
    let has_cooldowns = !world.cooldowns().is_empty();
    let (mut slots, quick_craft_fill_layers, mut quick_craft_count_labels) =
        if slot_cache.key.as_ref() == Some(&slot_cache_key) {
            let mut cached_slots = slot_cache.slots.clone();
            if has_cooldowns {
                update_inventory_slot_cooldowns(
                    &mut cached_slots,
                    world,
                    container,
                    item_runtime,
                    local_state.quick_craft_button_num,
                    &local_state.quick_craft_slots,
                    partial_tick,
                );
            }
            (
                cached_slots,
                slot_cache.quick_craft_fill_layers.clone(),
                slot_cache.quick_craft_count_labels.clone(),
            )
        } else {
            #[cfg(test)]
            {
                slot_cache.slot_rebuilds += 1;
            }
            let item_models = HudItemModelContext::new(world, item_runtime);
            let mut quick_craft_fill_layers = Vec::new();
            let mut quick_craft_count_labels = Vec::new();
            let projected_slots: Vec<HudInventorySlot> = layout
                .slots
                .iter()
                .copied()
                .map(|layout| {
                    let inventory_slot = world.inventory().container_slot(container, layout.slot_id);
                    let owner_team_color_rgb =
                        if inventory_screen_slot_uses_fake_item(background, layout.slot_id) {
                            None
                        } else {
                            world.local_player_team_color_rgb()
                        };
                    let quick_craft_preview = hud_inventory_quick_craft_slot_preview(
                        world,
                        container,
                        layout.slot_id,
                        local_state.quick_craft_button_num,
                        &local_state.quick_craft_slots,
                    );
                    let (projection, capped_count) =
                        if let Some((preview_item, capped)) = &quick_craft_preview {
                            quick_craft_fill_layers.push(HudInventoryFillLayer {
                                x: layout.x,
                                y: layout.y,
                                width: 16,
                                height: 16,
                                tint: QUICK_CRAFT_SLOT_FILL_COLOR,
                                stage: HudInventoryFillStage::BeforeGhostItem,
                            });
                            let projection = item_models.project(
                                preview_item,
                                HudItemSlotState {
                                    selected_item: selected_hotbar_slot_id == Some(layout.slot_id),
                                    shift_down: local_state.shift_down,
                                    keybind: local_state.keybind_context,
                                    ..HudItemSlotState::default()
                                },
                                owner_team_color_rgb,
                            );
                            (projection, (*capped).then_some(preview_item.count))
                        } else {
                            let projection = inventory_slot.and_then(|slot| {
                                item_models.project(
                                    slot.item,
                                    HudItemSlotState {
                                        bundle_selected_item_index: (slot
                                            .local_selected_bundle_item_index
                                            >= 0)
                                            .then_some(slot.local_selected_bundle_item_index),
                                        selected_item: selected_hotbar_slot_id
                                            == Some(layout.slot_id),
                                        shift_down: local_state.shift_down,
                                        keybind: local_state.keybind_context,
                                        ..HudItemSlotState::default()
                                    },
                                    owner_team_color_rgb,
                                )
                            });
                            (projection, None)
                        };
                    let mut icon = projection
                        .as_ref()
                        .and_then(|projection| projection.icon(partial_tick));
                    if let Some(capped_count) = capped_count {
                        if let Some(icon) = icon.as_mut() {
                            icon.count_label = None;
                        }
                        push_yellow_item_count_label(
                            &mut quick_craft_count_labels,
                            layout.x,
                            layout.y,
                            capped_count,
                            hud_glyphs,
                        );
                    }
                    HudInventorySlot {
                        slot_id: u16::try_from(layout.slot_id).unwrap_or_default(),
                        x: layout.x,
                        y: layout.y,
                        icon,
                        block_model: projection
                            .as_ref()
                            .and_then(|projection| projection.block_model(terrain_textures)),
                    }
                })
                .collect();
            let mut cached_slots = projected_slots.clone();
            for slot in &mut cached_slots {
                if let Some(icon) = slot.icon.as_mut() {
                    icon.cooldown_progress = None;
                }
            }
            slot_cache.key = Some(slot_cache_key);
            slot_cache.slots = cached_slots;
            slot_cache.quick_craft_fill_layers = quick_craft_fill_layers.clone();
            slot_cache.quick_craft_count_labels = quick_craft_count_labels.clone();
            (
                projected_slots,
                quick_craft_fill_layers,
                quick_craft_count_labels,
            )
        };
    let _ = &mut slots;

    let mut background_layers = hud_inventory_background_layers(
        world,
        item_runtime,
        layout.background,
        &local_state,
        enchantment_options.as_ref(),
    );
    if background == InventoryScreenBackground::Stonecutter {
        apply_stonecutter_recipe_hover_highlight(
            &mut background_layers,
            local_state.cursor_position,
        );
    }
    if background == InventoryScreenBackground::Smithing {
        background_layers.extend(local_state.smithing.background_layers.iter().copied());
    }
    if let Some(presentation) = &loom_presentation {
        background_layers.extend(presentation.background_layers.iter().copied());
    }
    if main_offset_x != 0 {
        for layer in &mut background_layers {
            layer.x += main_offset_x;
        }
    }
    if let Some(recipe_book) = layout.recipe_book {
        let mut layer = hud_recipe_book_background_layer();
        layer.x += recipe_book.x;
        if recipe_book.narrow {
            background_layers.push(layer);
        } else {
            background_layers.insert(0, layer);
        }
    }
    let mut recipe_book_tab_layers = hud_recipe_book_tab_layers(
        world,
        layout.background,
        &local_state.recipe_book_tabs,
        &local_state.recipe_book_presentation,
        partial_tick,
    );
    offset_hud_inventory_background_layers(&mut recipe_book_tab_layers, recipe_book_x);
    background_layers.extend(recipe_book_tab_layers);
    if let Some(layer) =
        hud_recipe_book_search_box_layer(world, layout.background, &local_state.recipe_book_search)
    {
        let mut layers = vec![layer];
        offset_hud_inventory_background_layers(&mut layers, recipe_book_x);
        background_layers.extend(layers);
    }
    let mut recipe_book_button_layers = hud_recipe_book_recipe_button_layers(
        world,
        item_runtime,
        layout.background,
        &local_state.recipe_book_tabs,
        &local_state.recipe_book_pages,
        &local_state.recipe_book_search,
        &local_state.recipe_book_presentation,
        partial_tick,
    );
    offset_hud_inventory_background_layers(&mut recipe_book_button_layers, recipe_book_x);
    background_layers.extend(recipe_book_button_layers);
    let mut recipe_book_page_layers = hud_recipe_book_page_button_layers(
        world,
        item_runtime,
        layout.background,
        &local_state.recipe_book_tabs,
        &local_state.recipe_book_pages,
        &local_state.recipe_book_search,
        recipe_book_cursor_position,
    );
    offset_hud_inventory_background_layers(&mut recipe_book_page_layers, recipe_book_x);
    background_layers.extend(recipe_book_page_layers);
    if let Some(layer) = hud_recipe_book_button_layer(
        layout.background,
        main_offset_x,
        local_state.cursor_position,
    ) {
        background_layers.push(layer);
    }
    if let Some(layer) =
        hud_recipe_book_filter_button_layer(world, layout.background, recipe_book_cursor_position)
    {
        let mut layers = vec![layer];
        offset_hud_inventory_background_layers(&mut layers, recipe_book_x);
        background_layers.extend(layers);
    }
    let mut recipe_book_overlay_layers = hud_recipe_book_overlay_layers(
        world,
        item_runtime,
        layout.background,
        &local_state.recipe_book_tabs,
        &local_state.recipe_book_pages,
        &local_state.recipe_book_search,
        local_state.recipe_book_overlay,
        &local_state.recipe_book_overlay_recipe_ids,
        recipe_book_cursor_position,
        partial_tick,
    );
    offset_hud_inventory_background_layers(&mut recipe_book_overlay_layers, recipe_book_x);
    background_layers.extend(recipe_book_overlay_layers);
    let labels_before_cursor = quick_craft_count_labels.len();
    let mut floating_items = hud_inventory_floating_items(
        world,
        item_runtime,
        terrain_textures,
        layout.background,
        main_offset_x,
        local_state.stonecutter_recipe_scroll_row,
        local_state.cursor_position,
        local_state.quick_craft_button_num,
        &local_state.quick_craft_slots,
        local_state.shift_down,
        local_state.keybind_context,
        hud_glyphs,
        &mut quick_craft_count_labels,
        partial_tick,
    );
    let carried_floating_index = if !item_stack_is_empty(&world.inventory().cursor_item) {
        local_state.cursor_position.and_then(|(cx, cy)| {
            floating_items
                .len()
                .checked_sub(1)
                .filter(|&idx| floating_items[idx].x == cx - 8 && floating_items[idx].y == cy - 8)
        })
    } else {
        None
    };
    let carried_added_remainder_label = quick_craft_count_labels.len() > labels_before_cursor;
    let mut recipe_book_tab_icon_items = hud_recipe_book_tab_icon_items(
        world,
        item_runtime,
        terrain_textures,
        layout.background,
        &local_state.recipe_book_tabs,
        &local_state.recipe_book_presentation,
        local_state.keybind_context,
        partial_tick,
    );
    offset_hud_inventory_items(&mut recipe_book_tab_icon_items, recipe_book_x);
    floating_items.extend(recipe_book_tab_icon_items);
    let mut recipe_book_recipe_button_icon_items = hud_recipe_book_recipe_button_icon_items(
        world,
        item_runtime,
        terrain_textures,
        layout.background,
        &local_state.recipe_book_tabs,
        &local_state.recipe_book_pages,
        &local_state.recipe_book_search,
        &local_state.recipe_book_presentation,
        local_state.keybind_context,
        partial_tick,
    );
    offset_hud_inventory_items(&mut recipe_book_recipe_button_icon_items, recipe_book_x);
    floating_items.extend(recipe_book_recipe_button_icon_items);
    let mut recipe_book_overlay_icon_items = hud_recipe_book_overlay_icon_items(
        world,
        item_runtime,
        terrain_textures,
        layout.background,
        &local_state.recipe_book_tabs,
        &local_state.recipe_book_pages,
        &local_state.recipe_book_search,
        local_state.recipe_book_overlay,
        &local_state.recipe_book_overlay_recipe_ids,
        local_state.keybind_context,
        partial_tick,
    );
    offset_hud_inventory_items(&mut recipe_book_overlay_icon_items, recipe_book_x);
    floating_items.extend(recipe_book_overlay_icon_items);
    let (mut fill_layers, ghost_items) = hud_recipe_book_ghost_layers_and_items(
        world,
        item_runtime,
        layout.background,
        &layout.slots,
        local_state.keybind_context,
        partial_tick,
    );
    fill_layers.extend(quick_craft_fill_layers);
    let mut entity_previews = hud_inventory_entity_previews(
        world,
        item_runtime,
        layout.background,
        &local_state,
        enchantment_book,
        partial_tick,
    );
    if let Some(result) = loom_presentation
        .as_ref()
        .and_then(|presentation| presentation.result.as_ref())
    {
        entity_previews.push(HudEntityPreview {
            entity: EntityModelInstance::banner_flag(-1, result.base_color, result.layers)
                .with(|s| s.light_coords = ENTITY_FULL_BRIGHT_LIGHT_COORDS),
            lighting: GuiItemLightingEntry::ItemsFlat,
            rect: HudEntityPreviewRect {
                x: 141,
                y: 8,
                width: 20,
                height: 40,
            },
            scissor: None,
            translation: [0.0, 0.25, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            override_camera_rotation: None,
            scale: 16.0,
            depth_isolated: true,
            after_background_layer: Some(result.after_background_layer),
            item_layers: Vec::new(),
        });
    }
    offset_hud_entity_previews(&mut entity_previews, main_offset_x);
    let mut map_previews = if layout.background == InventoryScreenBackground::CartographyTable {
        cartography_table_presentation(world, item_runtime).map_previews
    } else {
        Vec::new()
    };
    offset_hud_inventory_map_previews(&mut map_previews, main_offset_x);
    let mut banner_pattern_previews = loom_presentation
        .as_ref()
        .map(|presentation| presentation.pattern_previews.clone())
        .unwrap_or_default();
    for preview in &mut banner_pattern_previews {
        preview.x += main_offset_x;
    }
    let mut text_labels = hud_inventory_text_labels(
        world,
        item_runtime,
        layout.background,
        layout.height,
        &local_state,
        enchantment_options.as_ref(),
    );
    offset_hud_inventory_text_labels(&mut text_labels, main_offset_x);
    let mut recipe_book_text_labels = Vec::new();
    if let Some(label) = hud_recipe_book_search_text_label(
        world,
        item_runtime,
        layout.background,
        &local_state.recipe_book_search,
    ) {
        recipe_book_text_labels.push(label);
    }
    if let Some(label) = hud_recipe_book_page_text_label(
        world,
        item_runtime,
        layout.background,
        &local_state.recipe_book_tabs,
        &local_state.recipe_book_pages,
        &local_state.recipe_book_search,
    ) {
        recipe_book_text_labels.push(label);
    }
    offset_hud_inventory_text_labels(&mut recipe_book_text_labels, recipe_book_x);
    text_labels.extend(recipe_book_text_labels);
    text_labels.extend(quick_craft_count_labels);
    let carried_remainder_label_index =
        carried_added_remainder_label.then(|| text_labels.len().saturating_sub(1));
    let foreground_layers = if layout.background == InventoryScreenBackground::Merchant {
        hud_merchant_discount_layers(world)
    } else {
        Vec::new()
    };
    let creative = world.gameplay().game_type == GameType::Creative.id();
    let inventory_tooltip = hud_recipe_book_tooltip(
        world,
        item_runtime,
        layout.background,
        &local_state.recipe_book_tabs,
        &local_state.recipe_book_pages,
        &local_state.recipe_book_search,
        local_state.recipe_book_overlay,
        recipe_book_cursor_position,
        recipe_book_x,
        local_state.advanced_item_tooltips,
        creative,
        partial_tick,
    )
    .or_else(|| {
        hud_recipe_book_ghost_tooltip(
            world,
            item_runtime,
            layout.background,
            hovered_slot_id,
            &layout.slots,
            local_state.advanced_item_tooltips,
            creative,
            partial_tick,
        )
    })
    .or_else(|| {
        hud_inventory_tooltip_with_inspector(
            world,
            item_runtime,
            hovered_slot_id,
            &layout.slots,
            container,
            local_state.advanced_item_tooltips,
            creative,
            local_state.item_inspector,
        )
    });
    let tooltip = match layout.background {
        InventoryScreenBackground::EnchantmentTable => hud_enchantment_table_tooltip(
            world,
            item_runtime,
            local_state.cursor_position,
            enchantment_options.as_ref(),
        )
        .or(inventory_tooltip),
        InventoryScreenBackground::Merchant => hud_merchant_trade_tooltip_with_inspector(
            world,
            item_runtime,
            local_state.cursor_position,
            local_state.advanced_item_tooltips,
            creative,
            local_state.item_inspector,
        )
        .or(inventory_tooltip),
        InventoryScreenBackground::Stonecutter => hud_stonecutter_recipe_tooltip_with_inspector(
            world,
            item_runtime,
            local_state.cursor_position,
            local_state
                .stonecutter_recipe_scroll_row
                .unwrap_or_default(),
            local_state.advanced_item_tooltips,
            creative,
            local_state.item_inspector,
        )
        .or(inventory_tooltip),
        InventoryScreenBackground::Loom => loom_presentation
            .as_ref()
            .and_then(|presentation| presentation.tooltip.clone())
            .or(inventory_tooltip),
        InventoryScreenBackground::Smithing => smithing_screen::tooltip(
            world,
            item_runtime,
            hovered_slot_id,
            local_state.cursor_position,
            hud_fonts,
        )
        .or(inventory_tooltip),
        InventoryScreenBackground::Crafter => hud_crafter_togglable_slot_tooltip(
            world,
            item_runtime,
            hovered_slot_id,
            local_state.cursor_position,
            &layout.slots,
        )
        .or(inventory_tooltip),
        InventoryScreenBackground::Beacon => hud_beacon_tooltip(
            item_runtime,
            local_state.cursor_position,
            local_state
                .beacon_effect_selection
                .unwrap_or_else(|| beacon_effect_selection_from_world(world)),
        )
        .or(inventory_tooltip),
        _ => inventory_tooltip,
    };

    let screen_width = u32::try_from(layout.width).unwrap_or_default();
    let screen_height = u32::try_from(layout.height).unwrap_or_default();
    let preedit_overlay = if layout.background == InventoryScreenBackground::Anvil {
        local_state.anvil_rename_field.as_ref().and_then(|field| {
            bbb_client_render::hud_text_field_preedit_overlay(
                &field.hud(true, false),
                screen_width,
                screen_height,
                main_offset_x + 62,
                24,
                103,
                10,
                surface_size,
                hud_fonts.glyphs(None),
            )
        })
    } else if local_state.recipe_book_search.focused
        && recipe_book_type_for_background(layout.background).is_some()
        && recipe_book_main_gui_offset(world, layout.background) != 0
    {
        bbb_client_render::hud_text_field_preedit_overlay(
            &local_state.recipe_book_search.edit.hud(true, false),
            screen_width,
            screen_height,
            recipe_book_x + RECIPE_BOOK_SEARCH_BOX_X + RECIPE_BOOK_SEARCH_TEXT_X_OFFSET,
            RECIPE_BOOK_SEARCH_BOX_Y + RECIPE_BOOK_SEARCH_TEXT_Y_OFFSET,
            u32::try_from(RECIPE_BOOK_SEARCH_BOX_WIDTH - 8).unwrap_or_default(),
            10,
            surface_size,
            hud_fonts.glyphs(None),
        )
    } else {
        None
    };

    Some(HudInventoryScreenBuild {
        screen: HudInventoryScreen {
            width: screen_width,
            height: screen_height,
            background_layers,
            foreground_layers,
            fill_layers,
            slots,
            floating_items,
            foreground_items: Vec::new(),
            ghost_items,
            entity_previews,
            map_previews,
            banner_pattern_previews,
            text_labels,
            scroll_area: None,
            preedit_overlay,
            hovered_slot_id: hovered_slot_id.and_then(|slot| u16::try_from(slot).ok()),
            tooltip,
        },
        background,
        main_offset_x,
        carried_floating_index,
        carried_remainder_label_index,
        had_cooldowns: has_cooldowns,
    })
}

/// Vanilla `CrafterScreen.extractRenderState` (`CrafterScreen.java:100-106`):
/// empty enabled Crafter grid slots show `gui.togglable_slot` when cursor is empty
/// and the player is not in Spectator mode.
fn hud_crafter_togglable_slot_tooltip(
    world: &WorldStore,
    item_runtime: Option<&NativeItemRuntime>,
    hovered_slot_id: Option<i16>,
    cursor_position: Option<(i32, i32)>,
    slots: &[InventorySlotLayout],
) -> Option<HudInventoryTooltip> {
    let slot_id = hovered_slot_id?;
    if !(0..CRAFTER_GRID_SLOT_COUNT).contains(&slot_id)
        || world.gameplay().game_type == GameType::Spectator.id()
        || !item_stack_is_empty(&world.inventory().cursor_item)
        || world.open_container_data_value(slot_id).unwrap_or_default() == 1
        || open_container_slot_has_item(world, slot_id)
    {
        return None;
    }
    let (x, y) = cursor_position.or_else(|| {
        slots
            .iter()
            .find(|slot| slot.slot_id == slot_id)
            .map(|slot| (slot.x, slot.y))
    })?;
    Some(HudInventoryTooltip {
        slot_id: u16::try_from(slot_id).ok()?,
        x,
        y,
        style: None,
        lines: vec![HudInventoryTooltipLine {
            text: localized_gui_text(item_runtime, "gui.togglable_slot", "Click to toggle slot"),
            tint: [1.0, 1.0, 1.0, 1.0],
            runs: Vec::new(),
        }],
    })
}

pub(super) fn inventory_screen_slot_uses_fake_item(
    background: InventoryScreenBackground,
    slot_id: i16,
) -> bool {
    matches!(
        (background, slot_id),
        (
            InventoryScreenBackground::LocalInventory | InventoryScreenBackground::CraftingTable,
            0
        ) | (InventoryScreenBackground::Crafter, 45)
    )
}

fn offset_hud_entity_previews(previews: &mut [HudEntityPreview], x_offset: i32) {
    if x_offset == 0 {
        return;
    }
    for preview in previews {
        preview.rect.x += x_offset;
        if let Some(scissor) = &mut preview.scissor {
            scissor.x += x_offset;
        }
    }
}

fn offset_hud_inventory_map_previews(previews: &mut [HudInventoryMapPreview], x_offset: i32) {
    if x_offset == 0 {
        return;
    }
    for preview in previews {
        preview.x += x_offset;
    }
}

fn offset_hud_inventory_background_layers(
    layers: &mut [HudInventoryBackgroundLayer],
    x_offset: i32,
) {
    if x_offset == 0 {
        return;
    }
    for layer in layers {
        layer.x += x_offset;
    }
}

fn offset_hud_inventory_items(items: &mut [HudInventoryItem], x_offset: i32) {
    if x_offset == 0 {
        return;
    }
    for item in items {
        item.x += x_offset;
    }
}

fn offset_hud_inventory_text_labels(labels: &mut [HudInventoryTextLabel], x_offset: i32) {
    if x_offset == 0 {
        return;
    }
    for label in labels {
        label.x += x_offset;
        if let Some(background) = &mut label.background {
            background.x += x_offset;
        }
        if let Some(scrolling) = &mut label.scrolling {
            scrolling.x += x_offset;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bbb_protocol::menu_types::{
        VANILLA_MENU_TYPE_CRAFTER_3X3_ID, VANILLA_MENU_TYPE_GENERIC_9X1_ID,
        VANILLA_MENU_TYPE_STONECUTTER_ID,
    };
    use bbb_protocol::packets::{
        ContainerSetContent, ContainerSetData, OpenScreen, RecipePropertySetSummary,
        SlotDisplaySummary, StonecutterSelectableRecipeSummary, UpdateRecipes,
    };
    use bbb_protocol::recipe_wire_types::VANILLA_SLOT_DISPLAY_TYPE_ITEM_ID;

    #[test]
    fn quick_craft_projects_slot_fill_and_yellow_zero_remainder_in_generic_container() {
        let mut world = WorldStore::new();
        world.apply_open_screen(OpenScreen {
            container_id: 7,
            menu_type_id: VANILLA_MENU_TYPE_GENERIC_9X1_ID,
            title: bbb_protocol::RichTextComponent::plain("Chest"),
        });
        world.apply_container_set_content(ContainerSetContent {
            container_id: 7,
            state_id: 1,
            items: vec![ItemStackSummary::empty(); 45],
            carried_item: ItemStackSummary {
                item_id: Some(bbb_protocol::item_types::VANILLA_ITEM_STONE_ID),
                count: 2,
                component_patch: bbb_protocol::packets::DataComponentPatchSummary::default().into(),
            },
        });
        let terrain = TerrainTextureState::default();
        let screen = hud_inventory_screen_with_local_state(
            &world,
            None,
            &terrain,
            None,
            InventoryHudLocalState {
                cursor_position: Some((600, 360)),
                quick_craft_button_num: Some(0),
                quick_craft_slots: vec![0, 1],
                ..InventoryHudLocalState::default()
            },
            0.0,
        )
        .unwrap();

        assert_eq!(screen.fill_layers.len(), 2);
        assert!(screen
            .fill_layers
            .iter()
            .all(|layer| layer.stage == HudInventoryFillStage::BeforeGhostItem));
        assert!(screen
            .text_labels
            .iter()
            .any(|label| label.text == "0" && label.tint == [1.0, 1.0, 85.0 / 255.0, 1.0]));
    }

    #[test]
    fn crafter_empty_enabled_slot_shows_togglable_slot_tooltip() {
        let mut world = WorldStore::new();
        world.apply_open_screen(OpenScreen {
            container_id: 8,
            menu_type_id: VANILLA_MENU_TYPE_CRAFTER_3X3_ID,
            title: bbb_protocol::RichTextComponent::plain("Crafter"),
        });
        world.apply_container_set_content(ContainerSetContent {
            container_id: 8,
            state_id: 1,
            items: vec![ItemStackSummary::empty(); 46],
            carried_item: ItemStackSummary::empty(),
        });
        let layout = crate::input::inventory_screen_layout(&world).unwrap();
        let slot0 = layout.slots.iter().find(|s| s.slot_id == 0).unwrap();
        let terrain = TerrainTextureState::default();
        let screen = hud_inventory_screen_with_local_state(
            &world,
            None,
            &terrain,
            Some(0),
            InventoryHudLocalState {
                cursor_position: Some((slot0.x + 8, slot0.y + 8)),
                ..InventoryHudLocalState::default()
            },
            0.0,
        )
        .unwrap();

        assert_eq!(
            screen
                .tooltip
                .as_ref()
                .and_then(|tooltip| tooltip.lines.first())
                .map(|line| line.text.as_str()),
            Some("Click to toggle slot")
        );
    }

    #[test]
    fn stonecutter_hovered_unselected_recipe_uses_highlighted_sprite() {
        let mut world = WorldStore::new();
        let mut raw_payload = Vec::new();
        bbb_protocol::codec::write_var_i32_to(&mut raw_payload, VANILLA_SLOT_DISPLAY_TYPE_ITEM_ID);
        bbb_protocol::codec::write_var_i32_to(
            &mut raw_payload,
            bbb_protocol::item_types::VANILLA_ITEM_STONE_ID,
        );
        world.apply_update_recipes(UpdateRecipes {
            property_sets: Vec::<RecipePropertySetSummary>::new(),
            stonecutter_recipes: vec![StonecutterSelectableRecipeSummary {
                input: bbb_protocol::packets::IngredientSummary {
                    tag: None,
                    item_ids: vec![bbb_protocol::item_types::VANILLA_ITEM_STONE_ID],
                },
                option_display: SlotDisplaySummary {
                    display_type_id: VANILLA_SLOT_DISPLAY_TYPE_ITEM_ID,
                    item_stack: Some(ItemStackSummary {
                        item_id: Some(bbb_protocol::item_types::VANILLA_ITEM_STONE_ID),
                        count: 1,
                        component_patch: bbb_protocol::packets::DataComponentPatchSummary::default(
                        )
                        .into(),
                    }),
                    tag: None,
                    raw_payload,
                },
            }],
        });
        world.apply_open_screen(OpenScreen {
            container_id: 9,
            menu_type_id: VANILLA_MENU_TYPE_STONECUTTER_ID,
            title: bbb_protocol::RichTextComponent::plain("Stonecutter"),
        });
        let mut items = vec![ItemStackSummary::empty(); 38];
        items[0] = ItemStackSummary {
            item_id: Some(bbb_protocol::item_types::VANILLA_ITEM_STONE_ID),
            count: 1,
            component_patch: bbb_protocol::packets::DataComponentPatchSummary::default().into(),
        };
        world.apply_container_set_content(ContainerSetContent {
            container_id: 9,
            state_id: 1,
            items,
            carried_item: ItemStackSummary::empty(),
        });
        world.apply_container_set_data(ContainerSetData {
            container_id: 9,
            id: 0,
            value: -1,
        });
        let terrain = TerrainTextureState::default();
        let screen = hud_inventory_screen_with_local_state(
            &world,
            None,
            &terrain,
            None,
            InventoryHudLocalState {
                cursor_position: Some((52 + 4, 14 + 4)),
                ..InventoryHudLocalState::default()
            },
            0.0,
        )
        .unwrap();

        assert!(screen.background_layers.iter().any(|layer| {
            layer.texture
                == HudInventoryBackgroundTexture::Sprite("container/stonecutter/recipe_highlighted")
        }));
    }

    #[test]
    fn bundle_capacity_bar_and_visual_tooltip_match_vanilla_rules() {
        use bbb_protocol::data_component_types::VANILLA_DATA_COMPONENT_BUNDLE_CONTENTS_TYPE_ID;
        use bbb_protocol::item_types::{
            VANILLA_ITEM_BUNDLE_ID, VANILLA_ITEM_DIAMOND_ID, VANILLA_ITEM_STICK_ID,
        };
        use bbb_protocol::packets::ItemStackTemplateSummary;

        let world = WorldStore::new();
        let mut bundle = ItemStackSummary {
            item_id: Some(VANILLA_ITEM_BUNDLE_ID),
            count: 1,
            component_patch: Default::default(),
        };
        assert_eq!(
            super::super::hud_item_durability_bar_for_stack(&world, &bundle),
            None,
            "empty bundle shows no capacity bar"
        );
        let empty_tooltip = super::super::hud_bundle_tooltip_for_stack(
            &world,
            None,
            &bundle,
            -1,
            false,
            ItemModelKeybindContext::default(),
            0.0,
        )
        .expect("empty bundle produces visual tooltip");
        assert!(empty_tooltip.items.is_empty());
        assert_eq!(empty_tooltip.progress_label.as_deref(), Some("Empty"));

        bundle
            .component_patch
            .added_type_ids
            .push(VANILLA_DATA_COMPONENT_BUNDLE_CONTENTS_TYPE_ID);
        bundle.component_patch.bundle_contents_items = (0..13)
            .map(|idx| ItemStackTemplateSummary {
                item_id: if idx == 0 {
                    VANILLA_ITEM_DIAMOND_ID
                } else {
                    VANILLA_ITEM_STICK_ID
                },
                count: 2,
                component_patch: Default::default(),
            })
            .collect();

        let bar = super::super::hud_item_durability_bar_for_stack(&world, &bundle)
            .expect("non-empty bundle shows capacity bar");
        // 26 / 64 weight => 1 + floor(26 * 12 / 64) = 5, not full => light blue.
        assert_eq!(bar.width, 5);
        assert_eq!(bar.color, [0.44, 0.53, 1.0]);

        let tooltip = super::super::hud_bundle_tooltip_for_stack(
            &world,
            None,
            &bundle,
            0,
            false,
            ItemModelKeybindContext::default(),
            0.0,
        )
        .expect("populated bundle tooltip");
        // 13 stacks => 8 shown (11 - 3 empty slots on row), 5 hidden stacks * count 2 = 10.
        assert_eq!(tooltip.items.len(), 8);
        assert_eq!(tooltip.hidden_item_count, 10);
        assert_eq!(tooltip.selected_index, Some(0));
        assert!(tooltip.selected_item_name.is_some());
        assert_eq!(tooltip.progress_label, None);

        // Full bundle switches to red full color & "Full" label.
        bundle.component_patch.bundle_contents_items = vec![ItemStackTemplateSummary {
            item_id: VANILLA_ITEM_STICK_ID,
            count: 64,
            component_patch: Default::default(),
        }];
        let full_bar = super::super::hud_item_durability_bar_for_stack(&world, &bundle).unwrap();
        assert_eq!(full_bar.width, 13);
        assert_eq!(full_bar.color, [1.0, 0.33, 0.33]);
        let full_tooltip = super::super::hud_bundle_tooltip_for_stack(
            &world,
            None,
            &bundle,
            -1,
            false,
            ItemModelKeybindContext::default(),
            0.0,
        )
        .unwrap();
        assert_eq!(full_tooltip.progress_label.as_deref(), Some("Full"));

        // TOOLTIP_DISPLAY hiding bundle_contents suppresses the visual tooltip.
        bundle
            .component_patch
            .tooltip_hidden_component_type_ids
            .push(VANILLA_DATA_COMPONENT_BUNDLE_CONTENTS_TYPE_ID);
        assert!(super::super::hud_bundle_tooltip_for_stack(
            &world,
            None,
            &bundle,
            -1,
            false,
            ItemModelKeybindContext::default(),
            0.0,
        )
        .is_none());
    }

    #[test]
    fn inventory_slot_cache_reuses_slots_across_hover_and_cooldown_updates() {
        let mut world = WorldStore::new();
        let pearl_id = bbb_protocol::item_types::vanilla_item_type_for_resource_id(
            "minecraft:ender_pearl",
        )
        .unwrap()
        .id;
        world.apply_open_screen(OpenScreen {
            container_id: 9,
            menu_type_id: VANILLA_MENU_TYPE_GENERIC_9X1_ID,
            title: bbb_protocol::RichTextComponent::plain("Chest"),
        });
        let mut items = vec![ItemStackSummary::empty(); 45];
        items[0] = ItemStackSummary {
            item_id: Some(pearl_id),
            count: 1,
            component_patch: bbb_protocol::packets::DataComponentPatchSummary::default().into(),
        };
        world.apply_container_set_content(ContainerSetContent {
            container_id: 9,
            state_id: 1,
            items,
            carried_item: ItemStackSummary::empty(),
        });
        world.apply_cooldown(bbb_protocol::packets::Cooldown {
            cooldown_group: "minecraft:ender_pearl".to_string(),
            duration: 20,
        });

        let terrain = TerrainTextureState::default();
        let fonts = approximate_inventory_hud_fonts();
        let surface = winit::dpi::PhysicalSize::new(640, 360);
        let mut slot_cache = InventorySlotCache::default();

        let _ = hud_inventory_screen_for_surface_cached(
            &world,
            None,
            &terrain,
            0,
            Some(0),
            InventoryHudLocalState {
                cursor_position: Some((12, 22)),
                ..InventoryHudLocalState::default()
            },
            surface,
            &fonts,
            None,
            None,
            0.0,
            &mut slot_cache,
        )
        .unwrap();
        assert_eq!(slot_cache.slot_rebuilds, 1);

        // Changing hover, moving cursor, and advancing cooldown ticks must reuse cached slots.
        world.advance_item_cooldowns(5);
        let _ = hud_inventory_screen_for_surface_cached(
            &world,
            None,
            &terrain,
            0,
            Some(1),
            InventoryHudLocalState {
                cursor_position: Some((30, 22)),
                ..InventoryHudLocalState::default()
            },
            surface,
            &fonts,
            None,
            None,
            0.5,
            &mut slot_cache,
        )
        .unwrap();
        assert_eq!(slot_cache.slot_rebuilds, 1);

        // Mutating an actual slot item invalidates the slot cache.
        world.apply_container_set_slot(bbb_protocol::packets::ContainerSetSlot {
            container_id: 9,
            state_id: 2,
            slot: 1,
            item: ItemStackSummary {
                item_id: Some(bbb_protocol::item_types::VANILLA_ITEM_STONE_ID),
                count: 4,
                component_patch: bbb_protocol::packets::DataComponentPatchSummary::default().into(),
            },
        });
        let _ = hud_inventory_screen_for_surface_cached(
            &world,
            None,
            &terrain,
            0,
            Some(1),
            InventoryHudLocalState {
                cursor_position: Some((30, 22)),
                ..InventoryHudLocalState::default()
            },
            surface,
            &fonts,
            None,
            None,
            0.5,
            &mut slot_cache,
        )
        .unwrap();
        assert_eq!(slot_cache.slot_rebuilds, 2);
    }

    #[test]
    fn enchantment_book_dynamic_patch_interpolates_between_ticks_without_slot_rebuild() {
        let mut world = WorldStore::new();
        let mut input = crate::input::ClientInputState::new(true);
        let mut counters = NetCounters::default();
        let sword_id = bbb_protocol::item_types::vanilla_item_type_for_resource_id(
            "minecraft:diamond_sword",
        )
        .unwrap()
        .id;
        world.apply_open_screen(OpenScreen {
            container_id: 4,
            menu_type_id: bbb_protocol::menu_types::VANILLA_MENU_TYPE_ENCHANTMENT_ID,
            title: bbb_protocol::RichTextComponent::plain("Enchant"),
        });
        input.apply_screen_requests(&mut world, &mut counters, &None);
        let mut items = vec![ItemStackSummary::empty(); 38];
        items[0] = ItemStackSummary {
            item_id: Some(sword_id),
            count: 1,
            component_patch: bbb_protocol::packets::DataComponentPatchSummary::default().into(),
        };
        world.apply_container_set_content(ContainerSetContent {
            container_id: 4,
            state_id: 1,
            items,
            carried_item: ItemStackSummary::empty(),
        });
        world.apply_container_set_data(ContainerSetData {
            container_id: 4,
            id: 0,
            value: 5,
        });
        // Advance 1 tick so book opening moves 0.0 -> 0.2 and flip begins moving.
        input.advance_enchantment_screen(&world, 1);
        assert!(world.cooldowns().is_empty());

        let terrain = TerrainTextureState::default();
        let fonts = approximate_inventory_hud_fonts();
        let surface = winit::dpi::PhysicalSize::new(640, 360);
        let mut slot_cache = InventorySlotCache::default();
        let local_state = InventoryHudLocalState::default();

        let mut build = hud_inventory_screen_for_surface_cached(
            &world,
            None,
            &terrain,
            0,
            None,
            local_state.clone(),
            surface,
            &fonts,
            None,
            input.enchantment_book_hud_state(0.0),
            0.0,
            &mut slot_cache,
        )
        .unwrap();
        assert_eq!(slot_cache.slot_rebuilds, 1);
        let pose_at_zero = build.screen.entity_previews[0].entity;

        patch_container_screen_dynamic_state(
            &mut build,
            &world,
            None,
            &local_state,
            input.enchantment_book_hud_state(0.5),
            0.5,
            None,
            None,
        );
        let pose_at_half = build.screen.entity_previews[0].entity;

        patch_container_screen_dynamic_state(
            &mut build,
            &world,
            None,
            &local_state,
            input.enchantment_book_hud_state(1.0),
            1.0,
            None,
            None,
        );
        let pose_at_one = build.screen.entity_previews[0].entity;

        assert_eq!(slot_cache.slot_rebuilds, 1);
        assert_ne!(pose_at_zero, pose_at_half);
        assert_ne!(pose_at_half, pose_at_one);
    }

    #[test]
    fn inventory_slot_cache_never_restores_expired_cooldown_overlay() {
        let root = std::env::temp_dir().join(format!(
            "bbb-client-slot-cache-cooldown-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let assets = root
            .join("sources")
            .join(bbb_client_assets::MC_VERSION)
            .join("assets")
            .join("minecraft");
        let write_file = |path: std::path::PathBuf, contents: &str| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        };
        write_file(
            assets.join("atlases").join("items.json"),
            r#"{"sources":[{"type":"minecraft:directory","prefix":"item/","source":"item"}]}"#,
        );
        write_file(
            assets.join("atlases").join("blocks.json"),
            r#"{"sources":[]}"#,
        );
        write_file(
            assets.join("items").join("ender_pearl.json"),
            r#"{"model":{"type":"minecraft:model","model":"minecraft:item/ender_pearl"}}"#,
        );
        write_file(
            assets.join("models").join("item").join("ender_pearl.json"),
            r#"{"parent":"minecraft:builtin/generated","textures":{"layer0":"minecraft:item/ender_pearl"}}"#,
        );
        let tex_path = assets
            .join("textures")
            .join("item")
            .join("ender_pearl.png");
        std::fs::create_dir_all(tex_path.parent().unwrap()).unwrap();
        image::save_buffer(
            &tex_path,
            &[40u8, 160, 140, 255],
            1,
            1,
            image::ColorType::Rgba8,
        )
        .unwrap();
        write_file(assets.join("lang").join("en_us.json"), "{}");
        crate::item_registry_test_fixture::write_item_registry_fixture(&root, &["ender_pearl"]);
        let item_runtime =
            NativeItemRuntime::load(&bbb_client_assets::PackRoots::from_root(&root).unwrap())
                .unwrap();

        let mut world = WorldStore::new();
        // `write_item_registry_fixture(&root, &["ender_pearl"])` maps `"minecraft:ender_pearl"` to protocol ID 0.
        let pearl_id = 0;
        world.apply_open_screen(OpenScreen {
            container_id: 11,
            menu_type_id: VANILLA_MENU_TYPE_GENERIC_9X1_ID,
            title: bbb_protocol::RichTextComponent::plain("Chest"),
        });
        let mut items = vec![ItemStackSummary::empty(); 45];
        items[0] = ItemStackSummary {
            item_id: Some(pearl_id),
            count: 1,
            component_patch: bbb_protocol::packets::DataComponentPatchSummary::default().into(),
        };
        world.apply_container_set_content(ContainerSetContent {
            container_id: 11,
            state_id: 1,
            items,
            carried_item: ItemStackSummary::empty(),
        });
        world.apply_cooldown(bbb_protocol::packets::Cooldown {
            cooldown_group: "minecraft:ender_pearl".to_string(),
            duration: 20,
        });

        let terrain = TerrainTextureState::default();
        let fonts = approximate_inventory_hud_fonts();
        let surface = winit::dpi::PhysicalSize::new(640, 360);
        let mut slot_cache = InventorySlotCache::default();

        // First build while cooldown is active populates the slot cache with a cooldown-free base.
        let active = hud_inventory_screen_for_surface_cached(
            &world,
            Some(&item_runtime),
            &terrain,
            0,
            Some(0),
            InventoryHudLocalState {
                cursor_position: Some((12, 22)),
                ..InventoryHudLocalState::default()
            },
            surface,
            &fonts,
            None,
            None,
            0.0,
            &mut slot_cache,
        )
        .unwrap();
        assert_eq!(slot_cache.slot_rebuilds, 1);
        let active_progress = active.screen.slots[0]
            .icon
            .as_ref()
            .expect("ender pearl icon")
            .cooldown_progress;
        assert!(active_progress.is_some_and(|p| p > 0.0));
        assert_eq!(
            slot_cache.slots[0]
                .icon
                .as_ref()
                .unwrap()
                .cooldown_progress,
            None
        );

        // Cooldown ticks down and remains active on a cached rebuild.
        world.advance_item_cooldowns(5);
        let ticking = hud_inventory_screen_for_surface_cached(
            &world,
            Some(&item_runtime),
            &terrain,
            0,
            Some(1),
            InventoryHudLocalState {
                cursor_position: Some((30, 22)),
                ..InventoryHudLocalState::default()
            },
            surface,
            &fonts,
            None,
            None,
            0.0,
            &mut slot_cache,
        )
        .unwrap();
        assert_eq!(slot_cache.slot_rebuilds, 1);
        assert!(ticking.screen.slots[0]
            .icon
            .as_ref()
            .unwrap()
            .cooldown_progress
            .is_some_and(|p| p > 0.0 && p < 1.0));

        // Let the cooldown expire while the container stays open with unchanged slots.
        world.advance_item_cooldowns(15);
        assert!(world.cooldowns().is_empty());

        let post_expiry_first = hud_inventory_screen_for_surface_cached(
            &world,
            Some(&item_runtime),
            &terrain,
            0,
            Some(2),
            InventoryHudLocalState {
                cursor_position: Some((48, 22)),
                ..InventoryHudLocalState::default()
            },
            surface,
            &fonts,
            None,
            None,
            0.0,
            &mut slot_cache,
        )
        .unwrap();
        assert_eq!(slot_cache.slot_rebuilds, 1);
        assert_eq!(
            post_expiry_first.screen.slots[0]
                .icon
                .as_ref()
                .unwrap()
                .cooldown_progress,
            None
        );

        // A second cached rebuild after expiry (hover/mouse change only) must keep cooldown cleared.
        let post_expiry_second = hud_inventory_screen_for_surface_cached(
            &world,
            Some(&item_runtime),
            &terrain,
            0,
            Some(3),
            InventoryHudLocalState {
                cursor_position: Some((66, 22)),
                ..InventoryHudLocalState::default()
            },
            surface,
            &fonts,
            None,
            None,
            0.0,
            &mut slot_cache,
        )
        .unwrap();
        assert_eq!(slot_cache.slot_rebuilds, 1);
        assert_eq!(
            post_expiry_second.screen.slots[0]
                .icon
                .as_ref()
                .unwrap()
                .cooldown_progress,
            None
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
