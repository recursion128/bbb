//! Recipe-book pointer, keyboard, search-box, and overlay input handlers.

use crate::control::NetCounters;
use crate::recipe_book_ui::{
    crafting_recipe_book_visible_tab_indices, furnace_recipe_book_visible_tab_indices,
    recipe_book_overlay_origin, recipe_book_slot_select_index,
};
use bbb_client_net::NetCommand;
use bbb_client_render::item_model::NativeItemRuntime;
use bbb_client_world::WorldStore;
use bbb_protocol::packets::{
    PlaceRecipeCommand, RecipeBookChangeSettingsCommand, RecipeBookType,
};
use tokio::sync::mpsc;
use winit::{
    dpi::{PhysicalPosition, PhysicalSize},
    keyboard::KeyCode,
};

use super::super::{
    commands::{queue_place_recipe_command, queue_recipe_book_change_settings_command},
    text_field, ClientInputState, DebugClipboard, RecipeBookOverlayHudState,
};
use super::layout::{
    inventory_screen_layout, inventory_screen_layout_for_surface, recipe_book_main_gui_offset,
    recipe_book_recipe_button_position, recipe_book_tab_count_for_background,
    recipe_book_type_for_background, recipe_book_type_settings, InventoryScreenBackground,
    RECIPE_BOOK_SEARCH_BOX_WIDTH, RECIPE_BOOK_SEARCH_BOX_X, RECIPE_BOOK_SEARCH_TEXT_X_OFFSET,
};
use super::menu_widgets::{
    recipe_book_button_at_position, recipe_book_collection_at_position,
    recipe_book_crafting_grid_for_background, recipe_book_filter_button_at_position,
    recipe_book_furnace_family_for_background, recipe_book_overlay_recipe_at_position,
    recipe_book_page_button_at_position, recipe_book_recipe_button_at_position,
    recipe_book_search_box_at_position, recipe_book_tab_at_position,
};
use super::{inventory_screen_origin, RecipeBookPageTurn, VANILLA_DOUBLE_CLICK_THRESHOLD};

const RECIPE_BOOK_SEARCH_INNER_WIDTH: i32 = RECIPE_BOOK_SEARCH_BOX_WIDTH - 8;

pub(crate) fn recipe_book_visible_tab_indices(
    world: &WorldStore,
    background: InventoryScreenBackground,
) -> Vec<usize> {
    let Some(tab_count) = recipe_book_tab_count_for_background(background) else {
        return Vec::new();
    };
    if let Some(grid) = recipe_book_crafting_grid_for_background(background) {
        return crafting_recipe_book_visible_tab_indices(world, grid, tab_count);
    }
    if let Some(family) = recipe_book_furnace_family_for_background(background) {
        return furnace_recipe_book_visible_tab_indices(world, family, tab_count);
    }
    (0..tab_count).collect()
}

pub(super) fn narrow_recipe_book_consumes_container_click(
    world: &WorldStore,
    surface_size: PhysicalSize<u32>,
) -> bool {
    inventory_screen_layout_for_surface(world, surface_size)
        .and_then(|layout| layout.recipe_book)
        .is_some_and(|recipe_book| recipe_book.narrow)
}

pub(super) fn maybe_queue_recipe_book_filter_click(
    world: &mut WorldStore,
    counters: &mut NetCounters,
    net_commands: &Option<mpsc::Sender<NetCommand>>,
    cursor_position: Option<PhysicalPosition<f64>>,
    surface_size: PhysicalSize<u32>,
) -> bool {
    let Some(book_type) =
        recipe_book_filter_button_at_position(world, cursor_position, surface_size)
    else {
        return false;
    };
    let mut settings = recipe_book_type_settings(world, book_type);
    settings.filtering = !settings.filtering;
    world.set_local_recipe_book_type_settings(book_type, settings);
    queue_recipe_book_change_settings_command(
        counters,
        net_commands,
        RecipeBookChangeSettingsCommand {
            book_type,
            open: settings.open,
            filtering: settings.filtering,
        },
    );
    true
}

fn recipe_book_search_text_x(
    world: &WorldStore,
    cursor_position: Option<PhysicalPosition<f64>>,
    surface_size: PhysicalSize<u32>,
) -> Option<i32> {
    let layout = inventory_screen_layout_for_surface(world, surface_size)?;
    let recipe_book = layout.recipe_book?;
    let cursor = cursor_position?;
    if !cursor.x.is_finite() {
        return None;
    }
    let (origin_x, _) = inventory_screen_origin(surface_size, &layout);
    Some(
        (cursor.x - origin_x).floor() as i32
            - (recipe_book.x + RECIPE_BOOK_SEARCH_BOX_X + RECIPE_BOOK_SEARCH_TEXT_X_OFFSET),
    )
}

/// Vanilla `EditBox.onClick` (`EditBox.java:382-388`) and `EditBox.onDrag`
/// (`EditBox.java:391-393`) for the recipe-book search box (`RecipeBookComponent.java:124-129`).
pub(super) fn maybe_focus_recipe_book_search(
    input: &mut ClientInputState,
    world: &WorldStore,
    cursor_position: Option<PhysicalPosition<f64>>,
    surface_size: PhysicalSize<u32>,
) -> bool {
    if !recipe_book_search_box_is_open(world) {
        let container = input.container_mut();
        container.recipe_book_search_focused = false;
        container.recipe_book_search_dragging = false;
        container.recipe_book_search_last_click_at = None;
        container.recipe_book_search_suppress_open_key_commit = false;
        return false;
    }
    if !recipe_book_search_box_at_position(world, cursor_position, surface_size) {
        let container = input.container_mut();
        container.recipe_book_search_focused = false;
        container.recipe_book_search_dragging = false;
        container.recipe_book_search_last_click_at = None;
        container.recipe_book_search_suppress_open_key_commit = false;
        return false;
    }

    let shift_down = input.shift_down();
    let text_x = recipe_book_search_text_x(world, cursor_position, surface_size);
    let now = bbb_client_clock::now();
    clear_recipe_book_overlay(input);
    let container = input.container_mut();
    let double_click = container
        .recipe_book_search_last_click_at
        .and_then(|last| now.checked_duration_since(last))
        .is_some_and(|elapsed| elapsed < VANILLA_DOUBLE_CLICK_THRESHOLD);
    container.recipe_book_search_last_click_at = Some(now);
    container.recipe_book_search_focused = true;
    container.recipe_book_search.focus();
    if let Some(text_x) = text_x {
        let glyphs = container.text_glyphs.clone();
        if double_click {
            container.recipe_book_search.select_word_at(
                text_x,
                RECIPE_BOOK_SEARCH_INNER_WIDTH,
                glyphs.glyphs(),
            );
            container.recipe_book_search_dragging = false;
        } else {
            container.recipe_book_search.click(
                text_x,
                RECIPE_BOOK_SEARCH_INNER_WIDTH,
                glyphs.glyphs(),
                shift_down,
            );
            container.recipe_book_search_dragging = true;
        }
    } else {
        let end = container.recipe_book_search.value().len();
        container.recipe_book_search.move_cursor(end, false, None);
        container.recipe_book_search_dragging = false;
    }
    container.recipe_book_search_suppress_open_key_commit = false;
    true
}

pub(super) fn update_recipe_book_search_drag(
    input: &mut ClientInputState,
    world: &WorldStore,
    cursor_position: Option<PhysicalPosition<f64>>,
    surface_size: PhysicalSize<u32>,
) -> bool {
    if !input.container().recipe_book_search_dragging {
        return false;
    }
    if !recipe_book_search_box_is_open(world) {
        input.container_mut().recipe_book_search_dragging = false;
        return false;
    }
    if let Some(text_x) = recipe_book_search_text_x(world, cursor_position, surface_size) {
        let container = input.container_mut();
        let glyphs = container.text_glyphs.clone();
        container.recipe_book_search.click(
            text_x,
            RECIPE_BOOK_SEARCH_INNER_WIDTH,
            glyphs.glyphs(),
            true,
        );
    }
    true
}

pub(super) fn end_recipe_book_search_drag(input: &mut ClientInputState) {
    input.container_mut().recipe_book_search_dragging = false;
}

pub(super) fn clear_recipe_book_overlay(input: &mut ClientInputState) {
    let container = input.container_mut();
    container.recipe_book_overlay = None;
    container.recipe_book_overlay_recipe_ids.clear();
}

pub(super) fn maybe_select_recipe_book_tab(
    input: &mut ClientInputState,
    world: &WorldStore,
    cursor_position: Option<PhysicalPosition<f64>>,
    surface_size: PhysicalSize<u32>,
) -> bool {
    let Some((book_type, index)) =
        recipe_book_tab_at_position(world, cursor_position, surface_size)
    else {
        return false;
    };
    set_recipe_book_selected_tab_index(input, book_type, index);
    clear_recipe_book_overlay(input);
    let container = input.container_mut();
    container.recipe_book_search_focused = false;
    container.recipe_book_search_dragging = false;
    container.recipe_book_search_suppress_open_key_commit = false;
    true
}

pub(super) fn maybe_turn_recipe_book_page(
    input: &mut ClientInputState,
    world: &WorldStore,
    item_runtime: Option<&NativeItemRuntime>,
    cursor_position: Option<PhysicalPosition<f64>>,
    surface_size: PhysicalSize<u32>,
) -> bool {
    let Some((book_type, turn, page_count)) = recipe_book_page_button_at_position(
        input,
        world,
        item_runtime,
        cursor_position,
        surface_size,
    ) else {
        return false;
    };
    let current_page =
        selected_recipe_book_page_index(input, book_type).min(page_count.saturating_sub(1));
    let next_page = match turn {
        RecipeBookPageTurn::Previous => current_page.saturating_sub(1),
        RecipeBookPageTurn::Next => (current_page + 1).min(page_count.saturating_sub(1)),
    };
    set_recipe_book_page_index(input, book_type, next_page);
    clear_recipe_book_overlay(input);
    let container = input.container_mut();
    container.recipe_book_search_focused = false;
    container.recipe_book_search_dragging = false;
    container.recipe_book_search_suppress_open_key_commit = false;
    true
}

#[allow(clippy::too_many_arguments)]
pub(super) fn maybe_handle_recipe_book_overlay_click(
    input: &mut ClientInputState,
    world: &mut WorldStore,
    counters: &mut NetCounters,
    net_commands: &Option<mpsc::Sender<NetCommand>>,
    item_runtime: Option<&NativeItemRuntime>,
    button_num: i8,
    cursor_position: Option<PhysicalPosition<f64>>,
    surface_size: PhysicalSize<u32>,
) -> bool {
    if input.container_mut().recipe_book_overlay.is_none() {
        return false;
    }
    // Vanilla `RecipeBookPage.mouseClicked` (`RecipeBookPage.java:164-173`) and
    // `RecipeBookComponent.mouseClicked` (`RecipeBookComponent.java:333-348`):
    // selecting a variant keeps the chooser open in wide layout; clicking
    // outside or with a non-left button closes it.
    if button_num == 0 {
        if let Some((recipe_index, craftable)) = recipe_book_overlay_recipe_at_position(
            input,
            world,
            item_runtime,
            cursor_position,
            surface_size,
        ) {
            maybe_queue_recipe_book_place_recipe(
                input,
                world,
                counters,
                net_commands,
                recipe_index,
                craftable,
                surface_size,
            );
            let container = input.container_mut();
            container.recipe_book_search_focused = false;
            container.recipe_book_search_dragging = false;
            container.recipe_book_search_suppress_open_key_commit = false;
            return true;
        }
    }
    clear_recipe_book_overlay(input);
    let container = input.container_mut();
    container.recipe_book_search_focused = false;
    container.recipe_book_search_dragging = false;
    container.recipe_book_search_suppress_open_key_commit = false;
    true
}

pub(super) fn maybe_open_recipe_book_overlay(
    input: &mut ClientInputState,
    world: &WorldStore,
    item_runtime: Option<&NativeItemRuntime>,
    cursor_position: Option<PhysicalPosition<f64>>,
    surface_size: PhysicalSize<u32>,
) -> bool {
    let Some((book_type, page, visible_index, collection)) = recipe_book_collection_at_position(
        input,
        world,
        item_runtime,
        cursor_position,
        surface_size,
    ) else {
        return false;
    };
    let item_tag_entries = world.registry_tags("minecraft:item").map(|tags| &tags.tags);
    let entries = collection
        .overlay_entries(item_tag_entries, recipe_book_slot_select_index(world, 0.0));
    let entry_count = entries.len();
    if entry_count <= 1 {
        return false;
    }
    let recipe_ids: Vec<i32> = entries.iter().map(|entry| entry.recipe_index).collect();
    let (button_x, button_y) = recipe_book_recipe_button_position(visible_index);
    let (x, y) = recipe_book_overlay_origin(button_x, button_y, entry_count);
    let tab_index = selected_recipe_book_tab_index(input, book_type);
    let container = input.container_mut();
    container.recipe_book_overlay = Some(RecipeBookOverlayHudState {
        book_type,
        tab_index,
        page_index: page,
        button_index: visible_index,
        x,
        y,
    });
    container.recipe_book_overlay_recipe_ids = recipe_ids;
    container.recipe_book_search_focused = false;
    container.recipe_book_search_dragging = false;
    container.recipe_book_search_suppress_open_key_commit = false;
    true
}

pub(super) fn maybe_queue_recipe_book_recipe_click(
    input: &mut ClientInputState,
    world: &mut WorldStore,
    counters: &mut NetCounters,
    net_commands: &Option<mpsc::Sender<NetCommand>>,
    item_runtime: Option<&NativeItemRuntime>,
    cursor_position: Option<PhysicalPosition<f64>>,
    surface_size: PhysicalSize<u32>,
) -> bool {
    let Some((recipe_index, craftable)) = recipe_book_recipe_button_at_position(
        input,
        world,
        item_runtime,
        cursor_position,
        surface_size,
    ) else {
        return false;
    };
    if !maybe_queue_recipe_book_place_recipe(
        input,
        world,
        counters,
        net_commands,
        recipe_index,
        craftable,
        surface_size,
    ) {
        return false;
    }
    let container = input.container_mut();
    container.recipe_book_search_focused = false;
    container.recipe_book_search_dragging = false;
    container.recipe_book_search_suppress_open_key_commit = false;
    true
}

pub(super) fn maybe_queue_recipe_book_place_recipe(
    input: &mut ClientInputState,
    world: &mut WorldStore,
    counters: &mut NetCounters,
    net_commands: &Option<mpsc::Sender<NetCommand>>,
    recipe_index: i32,
    craftable: bool,
    surface_size: PhysicalSize<u32>,
) -> bool {
    let Some(container_id) = world.open_container_id() else {
        return false;
    };
    if !craftable
        && input.container_mut().recipe_book_last_placed_recipe
            == Some((container_id, recipe_index))
    {
        return false;
    }
    input.container_mut().recipe_book_last_placed_recipe = Some((container_id, recipe_index));
    input.container_mut().recipe_book_last_selected_recipe = Some((container_id, recipe_index));
    world.clear_ghost_recipe();
    queue_place_recipe_command(
        counters,
        net_commands,
        PlaceRecipeCommand {
            container_id,
            recipe_index,
            use_max_items: input.shift_down(),
        },
    );
    close_narrow_recipe_book_after_place(input, world, counters, net_commands, surface_size);
    true
}

fn close_narrow_recipe_book_after_place(
    input: &mut ClientInputState,
    world: &mut WorldStore,
    counters: &mut NetCounters,
    net_commands: &Option<mpsc::Sender<NetCommand>>,
    surface_size: PhysicalSize<u32>,
) {
    let Some(layout) = inventory_screen_layout_for_surface(world, surface_size) else {
        return;
    };
    let Some(recipe_book) = layout.recipe_book else {
        return;
    };
    if !recipe_book.narrow {
        return;
    }
    let Some(book_type) = recipe_book_type_for_background(layout.background) else {
        return;
    };
    close_recipe_book(input, world, counters, net_commands, book_type);
}

pub(crate) fn maybe_close_narrow_recipe_book(
    input: &mut ClientInputState,
    world: &mut WorldStore,
    counters: &mut NetCounters,
    net_commands: &Option<mpsc::Sender<NetCommand>>,
    surface_size: PhysicalSize<u32>,
) -> bool {
    let Some(layout) = inventory_screen_layout_for_surface(world, surface_size) else {
        return false;
    };
    let Some(recipe_book) = layout.recipe_book else {
        return false;
    };
    if !recipe_book.narrow {
        return false;
    }
    let Some(book_type) = recipe_book_type_for_background(layout.background) else {
        return false;
    };
    close_recipe_book(input, world, counters, net_commands, book_type);
    true
}

fn close_recipe_book(
    input: &mut ClientInputState,
    world: &mut WorldStore,
    counters: &mut NetCounters,
    net_commands: &Option<mpsc::Sender<NetCommand>>,
    book_type: RecipeBookType,
) {
    let mut settings = recipe_book_type_settings(world, book_type);
    if !settings.open {
        return;
    }
    settings.open = false;
    clear_recipe_book_overlay(input);
    let container = input.container_mut();
    container.recipe_book_search_focused = false;
    container.recipe_book_search_dragging = false;
    container.recipe_book_search_suppress_open_key_commit = false;
    world.set_local_recipe_book_type_settings(book_type, settings);
    queue_recipe_book_change_settings_command(
        counters,
        net_commands,
        RecipeBookChangeSettingsCommand {
            book_type,
            open: false,
            filtering: settings.filtering,
        },
    );
}

pub(super) fn maybe_queue_recipe_book_toggle_click(
    input: &mut ClientInputState,
    world: &mut WorldStore,
    counters: &mut NetCounters,
    net_commands: &Option<mpsc::Sender<NetCommand>>,
    cursor_position: Option<PhysicalPosition<f64>>,
    surface_size: PhysicalSize<u32>,
) -> bool {
    let Some(book_type) = recipe_book_button_at_position(world, cursor_position, surface_size)
    else {
        return false;
    };
    let mut settings = recipe_book_type_settings(world, book_type);
    settings.open = !settings.open;
    if !settings.open {
        let container = input.container_mut();
        container.recipe_book_search_focused = false;
        container.recipe_book_search_dragging = false;
        container.recipe_book_search_suppress_open_key_commit = false;
    }
    clear_recipe_book_overlay(input);
    world.set_local_recipe_book_type_settings(book_type, settings);
    queue_recipe_book_change_settings_command(
        counters,
        net_commands,
        RecipeBookChangeSettingsCommand {
            book_type,
            open: settings.open,
            filtering: settings.filtering,
        },
    );
    true
}

pub(super) fn clear_recipe_book_last_placed_if_crafting_slot(
    input: &mut ClientInputState,
    world: &mut WorldStore,
    slot_num: i16,
) {
    let Some(background) = inventory_screen_layout(world).map(|layout| layout.background) else {
        return;
    };
    let is_crafting_slot = match background {
        InventoryScreenBackground::LocalInventory => (0..=4).contains(&slot_num),
        InventoryScreenBackground::CraftingTable => (0..=9).contains(&slot_num),
        InventoryScreenBackground::Furnace
        | InventoryScreenBackground::BlastFurnace
        | InventoryScreenBackground::Smoker => (0..=2).contains(&slot_num),
        _ => false,
    };
    if is_crafting_slot {
        input.container_mut().recipe_book_last_placed_recipe = None;
        world.clear_ghost_recipe();
    }
}

pub(crate) fn recipe_book_search_entry_consumes_key(
    input: &ClientInputState,
    world: &WorldStore,
    _code: KeyCode,
) -> bool {
    recipe_book_search_is_active(input, world)
}

pub(super) fn handle_recipe_book_search_text_input(
    input: &mut ClientInputState,
    world: &WorldStore,
    text: &str,
) -> bool {
    if !recipe_book_search_is_active(input, world) {
        return false;
    }
    if input
        .container_mut()
        .recipe_book_search_suppress_open_key_commit
    {
        input
            .container_mut()
            .recipe_book_search_suppress_open_key_commit = false;
        let matches_open = match input.key_bindings().input("key.chat") {
            crate::options::key_bindings::BoundInput::Key(code) => {
                crate::input::key_code_matches_opening_text(code, text)
            }
            _ => matches!(text, "t" | "T"),
        };
        if matches_open {
            return true;
        }
    }
    if !text.chars().any(text_field::is_allowed_chat_character) {
        return false;
    }
    input
        .container_mut()
        .recipe_book_search
        .type_text(text, None);
    clear_recipe_book_overlay(input);
    maybe_request_recipe_book_language(input);
    true
}

pub(super) fn handle_recipe_book_key_input(
    input: &mut ClientInputState,
    world: &mut WorldStore,
    counters: &mut NetCounters,
    net_commands: &Option<mpsc::Sender<NetCommand>>,
    code: KeyCode,
    clipboard: &mut Option<&mut dyn DebugClipboard>,
) -> bool {
    if !recipe_book_search_box_is_open(world) {
        let container = input.container_mut();
        container.recipe_book_search_focused = false;
        container.recipe_book_search_dragging = false;
        container.recipe_book_search_suppress_open_key_commit = false;
        return false;
    }

    if !input.container_mut().recipe_book_search_focused {
        if input.binding_matches("key.chat", code) {
            let container = input.container_mut();
            container.recipe_book_search_focused = true;
            container.recipe_book_search.focus();
            let end = container.recipe_book_search.value().len();
            container.recipe_book_search.move_cursor(end, false, None);
            container.recipe_book_search_suppress_open_key_commit = true;
            return true;
        }
        // Vanilla `RecipeBookComponent.keyPressed` (`RecipeBookComponent.java:427-449`):
        // Space / Enter / NumpadEnter repeats the last selected recipe with the
        // current Shift modifier controlling maximum placement.
        if matches!(code, KeyCode::Space | KeyCode::Enter | KeyCode::NumpadEnter) {
            if let (Some((selected_container_id, recipe_index)), Some(open_container_id)) = (
                input.container().recipe_book_last_selected_recipe,
                world.open_container_id(),
            ) {
                if selected_container_id == open_container_id {
                    let Some(background) =
                        inventory_screen_layout(world).map(|layout| layout.background)
                    else {
                        return false;
                    };
                    if let Some(craftable) = crate::recipe_book_ui::recipe_book_recipe_is_craftable(
                        world,
                        recipe_book_crafting_grid_for_background(background),
                        recipe_book_furnace_family_for_background(background),
                        recipe_index,
                    ) {
                        let surface_size = input
                            .container()
                            .last_surface_size
                            .unwrap_or(PhysicalSize::new(800, 600));
                        let _ = maybe_queue_recipe_book_place_recipe(
                            input,
                            world,
                            counters,
                            net_commands,
                            recipe_index,
                            craftable,
                            surface_size,
                        );
                        return true;
                    }
                }
            }
        }
        return false;
    }

    if code == KeyCode::Escape {
        return false;
    }
    let modifiers = input.text_field_modifiers();
    let search_box_handled = input
        .container_mut()
        .recipe_book_search
        .key(code, modifiers, clipboard, None)
        .is_some();
    if search_box_handled {
        clear_recipe_book_overlay(input);
        maybe_request_recipe_book_language(input);
    }
    // `RecipeBookComponent.keyPressed` consumes every non-Escape key while
    // its visible search box is focused, but calls `checkSearchStringUpdate`
    // only when `EditBox.keyPressed` returned true.
    true
}

/// `RecipeBookComponent.checkSearchStringUpdate` lowercases with
/// `Locale.ROOT` and compares with the fixed `excitedze` token after both
/// `keyPressed` and `charTyped`. The language owner decides whether `en_pt`
/// exists and whether it is already selected.
fn maybe_request_recipe_book_language(input: &mut ClientInputState) {
    if input
        .container_mut()
        .recipe_book_search
        .text()
        .eq_ignore_ascii_case("excitedze")
    {
        input.recipe_book_language_requests = input.recipe_book_language_requests.saturating_add(1);
    }
}

pub(crate) fn recipe_book_search_is_active(input: &ClientInputState, world: &WorldStore) -> bool {
    input
        .screen
        .container()
        .is_some_and(|state| state.recipe_book_search_focused)
        && recipe_book_search_box_is_open(world)
}

pub(super) fn set_recipe_book_selected_tab_index(
    input: &mut ClientInputState,
    book_type: RecipeBookType,
    index: usize,
) {
    if selected_recipe_book_tab_index(input, book_type) != index {
        set_recipe_book_page_index(input, book_type, 0);
    }
    match book_type {
        RecipeBookType::Crafting => input.recipe_book_crafting_tab_index = index,
        RecipeBookType::Furnace => input.recipe_book_furnace_tab_index = index,
        RecipeBookType::BlastFurnace => input.recipe_book_blast_furnace_tab_index = index,
        RecipeBookType::Smoker => input.recipe_book_smoker_tab_index = index,
    }
}

pub(super) fn selected_recipe_book_tab_index(
    input: &ClientInputState,
    book_type: RecipeBookType,
) -> usize {
    match book_type {
        RecipeBookType::Crafting => input.recipe_book_crafting_tab_index,
        RecipeBookType::Furnace => input.recipe_book_furnace_tab_index,
        RecipeBookType::BlastFurnace => input.recipe_book_blast_furnace_tab_index,
        RecipeBookType::Smoker => input.recipe_book_smoker_tab_index,
    }
}

pub(super) fn selected_recipe_book_page_index(
    input: &ClientInputState,
    book_type: RecipeBookType,
) -> usize {
    match book_type {
        RecipeBookType::Crafting => input.recipe_book_crafting_page,
        RecipeBookType::Furnace => input.recipe_book_furnace_page,
        RecipeBookType::BlastFurnace => input.recipe_book_blast_furnace_page,
        RecipeBookType::Smoker => input.recipe_book_smoker_page,
    }
}

pub(super) fn set_recipe_book_page_index(
    input: &mut ClientInputState,
    book_type: RecipeBookType,
    page: usize,
) {
    match book_type {
        RecipeBookType::Crafting => input.recipe_book_crafting_page = page,
        RecipeBookType::Furnace => input.recipe_book_furnace_page = page,
        RecipeBookType::BlastFurnace => input.recipe_book_blast_furnace_page = page,
        RecipeBookType::Smoker => input.recipe_book_smoker_page = page,
    }
}

pub(super) fn recipe_book_search_box_is_open(world: &WorldStore) -> bool {
    let Some(layout) = inventory_screen_layout(world) else {
        return false;
    };
    recipe_book_type_for_background(layout.background).is_some()
        && recipe_book_main_gui_offset(world, layout.background) != 0
}
