//! Anvil rename text field synchronization, pointer selection, and keyboard editing.

use crate::control::NetCounters;
use crate::item_models::tooltip::{tooltip_lines_for_stack_with_context, NativeItemTooltipOptions};
use bbb_client_net::NetCommand;
use bbb_client_render::item_model::NativeItemRuntime;
use bbb_client_world::WorldStore;
use bbb_protocol::menu_types::VANILLA_MENU_TYPE_ANVIL_ID;
use bbb_protocol::packets::{ItemStackSummary, RenameItem};
use tokio::sync::mpsc;
use winit::{
    dpi::{PhysicalPosition, PhysicalSize},
    keyboard::KeyCode,
};

use super::super::{
    commands::queue_rename_item_command, AnvilRenameInputSignature, ClientInputState,
    DebugClipboard,
};
use super::layout::{inventory_screen_layout_for_surface, InventoryScreenBackground};
use super::{inventory_screen_origin, item_stack_is_empty, VANILLA_DOUBLE_CLICK_THRESHOLD};

/// Vanilla `AnvilScreen.subInit` (`AnvilScreen.java:37-42`): borderless `EditBox`
/// positioned at `(xo + 62, yo + 24)` with size `103 x 12`.
pub(super) const ANVIL_RENAME_BOX_X: i32 = 62;
pub(super) const ANVIL_RENAME_BOX_Y: i32 = 24;
pub(super) const ANVIL_RENAME_BOX_WIDTH: i32 = 103;
pub(super) const ANVIL_RENAME_BOX_HEIGHT: i32 = 12;

pub(crate) fn anvil_rename_entry_consumes_key(world: &WorldStore, _code: KeyCode) -> bool {
    anvil_rename_input_signature(world).is_some()
}

pub(crate) fn anvil_screen_is_open(world: &WorldStore) -> bool {
    world
        .inventory()
        .open_container
        .as_ref()
        .is_some_and(|container| container.menu_type_id == Some(VANILLA_MENU_TYPE_ANVIL_ID))
}

/// Synchronizes the anvil rename box when slot 0 changes and sends
/// `ServerboundRenameItemPacket` whenever the normalized rename string differs
/// from the last value sent for this anvil menu (`AnvilScreen.java:78-90`,
/// `AnvilScreen.java:141-147`, `AnvilMenu.java:280-295`).
pub(crate) fn sync_anvil_rename_and_queue(
    input: &mut ClientInputState,
    world: &WorldStore,
    counters: &mut NetCounters,
    net_commands: &Option<mpsc::Sender<NetCommand>>,
    item_runtime: Option<&NativeItemRuntime>,
) {
    if input.screen.container().is_none() || !anvil_screen_is_open(world) {
        return;
    }
    let changed = sync_anvil_rename_input(input, world, item_runtime);
    if input.container().anvil_rename_input.is_some()
        && (changed
            || input.container().anvil_last_sent_rename.as_deref()
                != Some(anvil_rename_wire_name(input).as_str()))
    {
        queue_anvil_rename_if_changed(input, counters, net_commands);
    }
}

pub(super) fn handle_anvil_rename_text_input(
    input: &mut ClientInputState,
    world: &WorldStore,
    counters: &mut NetCounters,
    net_commands: &Option<mpsc::Sender<NetCommand>>,
    item_runtime: Option<&NativeItemRuntime>,
    text: &str,
) -> bool {
    if !anvil_screen_is_open(world) {
        return false;
    }
    sync_anvil_rename_input(input, world, item_runtime);
    if input.container_mut().anvil_rename_input.is_none() {
        return true;
    }

    let before = input.container_mut().anvil_rename.value().to_vec();
    input.container_mut().anvil_rename.type_text(text, None);
    if input.container_mut().anvil_rename.value() != before {
        queue_anvil_rename_if_changed(input, counters, net_commands);
    }
    true
}

pub(super) fn handle_anvil_rename_key_input(
    input: &mut ClientInputState,
    world: &WorldStore,
    counters: &mut NetCounters,
    net_commands: &Option<mpsc::Sender<NetCommand>>,
    item_runtime: Option<&NativeItemRuntime>,
    code: KeyCode,
    clipboard: &mut Option<&mut dyn DebugClipboard>,
) -> bool {
    if !anvil_screen_is_open(world) {
        return false;
    }
    sync_anvil_rename_input(input, world, item_runtime);
    // AnvilScreen.slotChanged: the name box is editable only with an input item.
    if input.container_mut().anvil_rename_input.is_none() {
        return false;
    }
    let modifiers = input.text_field_modifiers();
    let before = input.container_mut().anvil_rename.value().to_vec();
    if input
        .container_mut()
        .anvil_rename
        .key(code, modifiers, clipboard, None)
        .is_none()
    {
        return false;
    }
    if input.container_mut().anvil_rename.value() != before {
        queue_anvil_rename_if_changed(input, counters, net_commands);
    }
    true
}

fn anvil_rename_text_x(
    world: &WorldStore,
    cursor_position: Option<PhysicalPosition<f64>>,
    surface_size: PhysicalSize<u32>,
) -> Option<i32> {
    let layout = inventory_screen_layout_for_surface(world, surface_size)?;
    if layout.background != InventoryScreenBackground::Anvil {
        return None;
    }
    let cursor = cursor_position?;
    if !cursor.x.is_finite() {
        return None;
    }
    let (origin_x, _) = inventory_screen_origin(surface_size, &layout);
    Some((cursor.x - origin_x).floor() as i32 - ANVIL_RENAME_BOX_X)
}

fn anvil_rename_box_at_position(
    world: &WorldStore,
    cursor_position: Option<PhysicalPosition<f64>>,
    surface_size: PhysicalSize<u32>,
) -> bool {
    let Some(layout) = inventory_screen_layout_for_surface(world, surface_size) else {
        return false;
    };
    if layout.background != InventoryScreenBackground::Anvil {
        return false;
    }
    let Some(cursor) = cursor_position else {
        return false;
    };
    let (origin_x, origin_y) = inventory_screen_origin(surface_size, &layout);
    let x = cursor.x - origin_x - f64::from(ANVIL_RENAME_BOX_X);
    let y = cursor.y - origin_y - f64::from(ANVIL_RENAME_BOX_Y);
    x >= 0.0
        && x < f64::from(ANVIL_RENAME_BOX_WIDTH)
        && y >= 0.0
        && y < f64::from(ANVIL_RENAME_BOX_HEIGHT)
}

/// Vanilla `AnvilScreen.subInit` (`AnvilScreen.java:37-47`) + `EditBox.onClick`
/// (`EditBox.java:382-388`): click places caret at glyph-measured index,
/// Shift-click extends selection, and double-click selects the clicked word.
pub(super) fn maybe_click_anvil_rename(
    input: &mut ClientInputState,
    world: &WorldStore,
    item_runtime: Option<&NativeItemRuntime>,
    cursor_position: Option<PhysicalPosition<f64>>,
    surface_size: PhysicalSize<u32>,
) -> bool {
    if !anvil_screen_is_open(world) {
        return false;
    }
    if !anvil_rename_box_at_position(world, cursor_position, surface_size) {
        let container = input.container_mut();
        container.anvil_rename_dragging = false;
        container.anvil_rename_last_click_at = None;
        return false;
    }
    sync_anvil_rename_input(input, world, item_runtime);
    if input.container().anvil_rename_input.is_none() {
        return true;
    }
    let shift_down = input.shift_down();
    let text_x = anvil_rename_text_x(world, cursor_position, surface_size);
    let now = bbb_client_clock::now();
    let container = input.container_mut();
    let double_click = container
        .anvil_rename_last_click_at
        .and_then(|last| now.checked_duration_since(last))
        .is_some_and(|elapsed| elapsed < VANILLA_DOUBLE_CLICK_THRESHOLD);
    container.anvil_rename_last_click_at = Some(now);
    container.anvil_rename.focus();
    if let Some(text_x) = text_x {
        let glyphs = container.text_glyphs.clone();
        if double_click {
            container.anvil_rename.select_word_at(
                text_x,
                ANVIL_RENAME_BOX_WIDTH,
                glyphs.glyphs(),
            );
            container.anvil_rename_dragging = false;
        } else {
            container.anvil_rename.click(
                text_x,
                ANVIL_RENAME_BOX_WIDTH,
                glyphs.glyphs(),
                shift_down,
            );
            container.anvil_rename_dragging = true;
        }
    }
    true
}

pub(super) fn update_anvil_rename_drag(
    input: &mut ClientInputState,
    world: &WorldStore,
    cursor_position: Option<PhysicalPosition<f64>>,
    surface_size: PhysicalSize<u32>,
) -> bool {
    if !input.container().anvil_rename_dragging {
        return false;
    }
    if !anvil_screen_is_open(world) || input.container().anvil_rename_input.is_none() {
        input.container_mut().anvil_rename_dragging = false;
        return false;
    }
    if let Some(text_x) = anvil_rename_text_x(world, cursor_position, surface_size) {
        let container = input.container_mut();
        let glyphs = container.text_glyphs.clone();
        container
            .anvil_rename
            .click(text_x, ANVIL_RENAME_BOX_WIDTH, glyphs.glyphs(), true);
    }
    true
}

pub(super) fn end_anvil_rename_drag(input: &mut ClientInputState) {
    input.container_mut().anvil_rename_dragging = false;
}

fn sync_anvil_rename_input(
    input: &mut ClientInputState,
    world: &WorldStore,
    item_runtime: Option<&NativeItemRuntime>,
) -> bool {
    let next = anvil_rename_input_signature(world);
    if input.container_mut().anvil_rename_input != next {
        let state = input.container_mut();
        state.anvil_rename_input = next;
        state.anvil_rename_hover_name = anvil_initial_rename_text(world, item_runtime);
        state
            .anvil_rename
            .set_text(&state.anvil_rename_hover_name, None);
        state.anvil_rename_dragging = false;
        return true;
    }
    false
}

fn anvil_initial_rename_text(
    world: &WorldStore,
    item_runtime: Option<&NativeItemRuntime>,
) -> String {
    let Some(input) = anvil_input_slot_item(world) else {
        return String::new();
    };
    let effective = world.effective_item_stack(input);
    item_runtime
        .and_then(|runtime| {
            tooltip_lines_for_stack_with_context(
                runtime,
                effective.as_ref(),
                NativeItemTooltipOptions {
                    item_profiles: Some(world.item_profiles()),
                    ..NativeItemTooltipOptions::default()
                },
            )
        })
        .and_then(|lines| lines.into_iter().next())
        .map(|line| line.text)
        .or_else(|| anvil_component_hover_name(effective.as_ref()))
        .unwrap_or_default()
}

fn anvil_component_hover_name(stack: &ItemStackSummary) -> Option<String> {
    if let Some(name) = &stack.component_patch.custom_name {
        return Some(name.clone());
    }
    if let Some(title) = stack
        .component_patch
        .written_book
        .as_ref()
        .map(|book| &book.title)
        .filter(|title| !title.is_minecraft_blank())
    {
        return Some(title.to_display_string());
    }
    stack.component_patch.item_name.clone()
}

fn anvil_rename_input_signature(world: &WorldStore) -> Option<AnvilRenameInputSignature> {
    let container = world.inventory().open_container.as_ref()?;
    if container.menu_type_id != Some(VANILLA_MENU_TYPE_ANVIL_ID) {
        return None;
    }
    let item = world.inventory().container_slot(container, 0)?.item;
    if item_stack_is_empty(item) {
        return None;
    }
    Some(AnvilRenameInputSignature { item: item.clone() })
}

fn anvil_input_slot_item(world: &WorldStore) -> Option<&ItemStackSummary> {
    let container = world.inventory().open_container.as_ref()?;
    if container.menu_type_id != Some(VANILLA_MENU_TYPE_ANVIL_ID) {
        return None;
    }
    let item = world.inventory().container_slot(container, 0)?.item;
    (!item_stack_is_empty(item)).then_some(item)
}

fn queue_anvil_rename_if_changed(
    input: &mut ClientInputState,
    counters: &mut NetCounters,
    net_commands: &Option<mpsc::Sender<NetCommand>>,
) {
    let name = anvil_rename_wire_name(input);
    if input.container().anvil_last_sent_rename.as_deref() == Some(name.as_str()) {
        return;
    }
    if queue_rename_item_command(counters, net_commands, RenameItem { name: name.clone() }) {
        input.container_mut().anvil_last_sent_rename = Some(name);
    }
}

fn anvil_rename_wire_name(input: &ClientInputState) -> String {
    if let Some(signature) = &input.container().anvil_rename_input {
        if signature.item.component_patch.custom_name.is_none()
            && input.container().anvil_rename.text() == input.container().anvil_rename_hover_name
        {
            return String::new();
        }
    }
    input.container().anvil_rename.text()
}
