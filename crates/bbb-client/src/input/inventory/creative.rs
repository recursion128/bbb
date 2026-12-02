use crate::control::NetCounters;
use crate::item_models::tooltip::{tooltip_lines_for_stack_with_context, NativeItemTooltipOptions};
use crate::options::key_bindings::{BoundInput, KeyBindings};
use bbb_client_net::NetCommand;
use bbb_client_render::item_model::NativeItemRuntime;
use bbb_client_render::{
    hud_creative_inventory_slot_layouts, hud_creative_inventory_tab_hit_y,
    hud_creative_inventory_tab_x, HudCreativeInventorySlot as CreativeInventorySlot,
    HudCreativeInventorySlotLayoutKind, HudCreativeInventoryTabRow, HudFontGlyphMap,
    HUD_CREATIVE_INVENTORY_HEIGHT, HUD_CREATIVE_INVENTORY_WIDTH, HUD_CREATIVE_PICKER_COLUMNS,
    HUD_CREATIVE_PICKER_ROWS, HUD_CREATIVE_SCROLLER_X, HUD_CREATIVE_SCROLLER_Y,
    HUD_CREATIVE_SEARCH_HEIGHT, HUD_CREATIVE_SEARCH_WIDTH, HUD_CREATIVE_SEARCH_X,
    HUD_CREATIVE_SEARCH_Y, HUD_CREATIVE_TAB_HEIGHT, HUD_CREATIVE_TAB_WIDTH,
};
use bbb_client_world::{
    CreativeInventoryAction, CreativeInventorySnapshot, CreativeInventoryTabRow,
    CreativeInventoryTabSnapshot, CreativeInventoryTabType, WorldStore,
};
use bbb_protocol::item_types::vanilla_item_type;
use bbb_protocol::packets::{ContainerInput, ItemStackSummary};
use std::sync::Arc;
use tokio::sync::mpsc;
use winit::{
    dpi::{PhysicalPosition, PhysicalSize},
    event::{MouseButton, MouseScrollDelta},
    keyboard::KeyCode,
};

use super::super::{
    commands::{
        hotbar_slot_for_key, hotbar_slot_for_mouse,
        queue_set_creative_mode_slot_commands_atomically, QueueCreativeModeSlotBatchError,
    },
    text_field::{BoundedTextField, TextField, TextFieldModifiers},
    DebugClipboard,
};
use super::screen::CachedInventoryGlyphs;

const CREATIVE_SEARCH_MAX_LENGTH: usize = 50;
const CREATIVE_SCROLLBAR_HIT_WIDTH: i32 = 14;
const CREATIVE_SCROLLBAR_HIT_HEIGHT: i32 = 112;
const CREATIVE_SCROLLER_HEIGHT: i32 = 15;
const CREATIVE_SCROLL_DRAG_RANGE: f64 = 97.0;
const CREATIVE_DROP_THROTTLE_INCREMENT: u16 = 20;
const CREATIVE_DROP_THROTTLE_LIMIT: u16 = 1280;
const CREATIVE_DOUBLE_CLICK_THRESHOLD: std::time::Duration = std::time::Duration::from_millis(250);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CreativeInventoryHover {
    Slot(CreativeInventorySlot),
    Tab(usize),
    Search,
    Scroller,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CreativeInventoryHudState {
    pub(crate) selected_tab: String,
    pub(crate) search: TextField,
    pub(crate) search_focused: bool,
    pub(crate) scroll_row: usize,
    pub(crate) hovered: Option<CreativeInventoryHover>,
    pub(crate) cursor_position: Option<(i32, i32)>,
    pub(crate) saved_hotbars: Vec<Vec<ItemStackSummary>>,
    pub(crate) hotbar_key_bindings: KeyBindings,
    pub(crate) quick_craft_button_num: Option<i8>,
    pub(crate) quick_craft_slots: Vec<i16>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct CreativeInventoryInputState {
    pub(crate) display_operator_tab: bool,
    pub(crate) selected_tab: Option<String>,
    search: BoundedTextField<CREATIVE_SEARCH_MAX_LENGTH>,
    search_focused: bool,
    search_dragging: bool,
    search_last_click_at: Option<bbb_client_clock::Instant>,
    suppress_open_search_key_commit: Option<KeyCode>,
    scroll_row: usize,
    scrolling: bool,
    scroll_accumulator: f64,
    hovered: Option<CreativeInventoryHover>,
    cursor_position: Option<(i32, i32)>,
    visible_item_count: usize,
    quick_craft_button_num: Option<i8>,
    quick_craft_mouse_button: Option<MouseButton>,
    quick_craft_slots: Vec<i16>,
    last_click_slot: Option<CreativeInventorySlot>,
    last_click_button_num: Option<i8>,
    last_click_at: Option<bbb_client_clock::Instant>,
    double_click: bool,
    skip_next_release: bool,
    last_quick_moved: Option<ItemStackSummary>,
    pub(crate) drop_spam_count: u16,
    pending_action: Option<CreativeInventoryAction>,
    suppress_hotbar_key_commit: bool,
    saved_hotbars: Vec<Vec<ItemStackSummary>>,
    hotbar_key_bindings: KeyBindings,
    hotbar_presets_loaded: bool,
    text_glyphs: CachedInventoryGlyphs,
}

impl CreativeInventoryInputState {
    pub(in crate::input) fn search_mut(&mut self) -> &mut TextField {
        &mut self.search
    }

    pub(crate) fn sync_text_glyphs(&mut self, glyphs: &Arc<HudFontGlyphMap>) {
        self.text_glyphs.sync(glyphs);
    }

    pub(crate) fn new(selected_tab: Option<String>, drop_spam_count: u16) -> Self {
        Self {
            selected_tab,
            drop_spam_count,
            ..Self::default()
        }
    }

    pub(crate) fn refresh_catalog(&mut self, snapshot: &CreativeInventorySnapshot) {
        let selected_is_valid = self
            .selected_tab
            .as_deref()
            .is_some_and(|selected| snapshot.tabs.iter().any(|tab| tab.resource_id == selected));
        if !selected_is_valid {
            self.selected_tab = default_tab(snapshot).map(|tab| tab.resource_id.clone());
            self.search.set_text("", None);
            self.search_focused = false;
            self.scroll_row = 0;
        }

        self.hovered = None;
        self.scrolling = false;
        self.search_dragging = false;
        self.search_last_click_at = None;
        self.scroll_accumulator = 0.0;
        self.suppress_open_search_key_commit = None;
        self.quick_craft_button_num = None;
        self.quick_craft_mouse_button = None;
        self.quick_craft_slots.clear();
        self.last_click_slot = None;
        self.last_click_button_num = None;
        self.last_click_at = None;
        self.double_click = false;
        self.skip_next_release = false;
        self.last_quick_moved = None;
        self.pending_action = None;
        self.suppress_hotbar_key_commit = false;
        self.hotbar_presets_loaded = false;
        match self.selected_tab(snapshot).map(|tab| tab.tab_type) {
            Some(CreativeInventoryTabType::Search) => self.search_focused = true,
            _ => {
                self.search.set_text("", None);
                self.search_focused = false;
            }
        }
    }

    pub(crate) fn set_saved_hotbars(
        &mut self,
        rows: Vec<Vec<ItemStackSummary>>,
        key_bindings: KeyBindings,
    ) {
        self.saved_hotbars = rows;
        self.hotbar_key_bindings = key_bindings;
        self.hotbar_presets_loaded = true;
    }

    pub(crate) fn hotbar_presets_loaded(&self) -> bool {
        self.hotbar_presets_loaded
    }

    pub(crate) fn hotbar_key_bindings(&self) -> &KeyBindings {
        &self.hotbar_key_bindings
    }

    pub(crate) fn hud_state(
        &self,
        snapshot: &CreativeInventorySnapshot,
        visible_item_count: usize,
    ) -> Option<CreativeInventoryHudState> {
        let selected = self.selected_tab(snapshot)?;
        let max_row = creative_inventory_max_scroll_row(visible_item_count);
        Some(CreativeInventoryHudState {
            selected_tab: selected.resource_id.clone(),
            search: TextField::clone(&self.search),
            search_focused: self.search_focused
                && selected.tab_type == CreativeInventoryTabType::Search,
            scroll_row: self.scroll_row.min(max_row),
            hovered: self.hovered,
            cursor_position: self.cursor_position,
            saved_hotbars: self.saved_hotbars.clone(),
            hotbar_key_bindings: self.hotbar_key_bindings.clone(),
            quick_craft_button_num: self.quick_craft_button_num,
            quick_craft_slots: self.quick_craft_slots.clone(),
        })
    }

    pub(crate) fn selected_tab<'a>(
        &self,
        snapshot: &'a CreativeInventorySnapshot,
    ) -> Option<&'a CreativeInventoryTabSnapshot> {
        let selected = self.selected_tab.as_deref()?;
        snapshot.tabs.iter().find(|tab| tab.resource_id == selected)
    }

    pub(crate) fn search_text(&self) -> String {
        self.search.text()
    }

    pub(crate) fn cursor_position(&self) -> Option<(i32, i32)> {
        self.cursor_position
    }

    pub(crate) fn hovered_slot(&self) -> Option<CreativeInventorySlot> {
        match self.hovered {
            Some(CreativeInventoryHover::Slot(slot)) => Some(slot),
            _ => None,
        }
    }

    pub(crate) fn visible_item_count(&self) -> usize {
        self.visible_item_count
    }

    pub(crate) fn set_visible_item_count(&mut self, count: usize) {
        self.visible_item_count = count;
        self.scroll_row = self
            .scroll_row
            .min(creative_inventory_max_scroll_row(count));
    }

    pub(crate) fn search_entry_consumes_key(
        &self,
        snapshot: &CreativeInventorySnapshot,
        _code: KeyCode,
    ) -> bool {
        self.search_is_active(snapshot)
    }

    pub(crate) fn set_cursor_position(
        &mut self,
        cursor_position: Option<PhysicalPosition<f64>>,
        surface_size: PhysicalSize<u32>,
        snapshot: &CreativeInventorySnapshot,
        visible_item_count: usize,
    ) {
        self.cursor_position =
            creative_inventory_relative_cursor_position(cursor_position, surface_size);
        let Some((x, y)) = self.cursor_position else {
            self.hovered = None;
            return;
        };
        let Some(selected) = self.selected_tab(snapshot) else {
            self.hovered = None;
            return;
        };
        if self.scrolling {
            self.set_scroll_from_cursor(y, visible_item_count);
        }
        if self.search_dragging && selected.tab_type == CreativeInventoryTabType::Search {
            let text_x = x.saturating_sub(HUD_CREATIVE_SEARCH_X);
            let inner_width = i32::try_from(HUD_CREATIVE_SEARCH_WIDTH).unwrap_or(i32::MAX);
            self.search
                .click(text_x, inner_width, self.text_glyphs.glyphs(), true);
        }
        self.hovered = creative_inventory_hover_at(snapshot, selected, x, y);
    }

    pub(crate) fn update_quick_craft_drag(
        &mut self,
        world: &WorldStore,
        snapshot: &CreativeInventorySnapshot,
    ) {
        let Some(selected) = self.selected_tab(snapshot) else {
            return;
        };
        self.maybe_add_quick_craft_slot(world, selected);
    }

    #[cfg(test)]
    pub(crate) fn handle_primary_press(
        &mut self,
        snapshot: &CreativeInventorySnapshot,
        visible_item_count: usize,
    ) -> bool {
        self.handle_primary_press_with_shift(snapshot, visible_item_count, false)
    }

    pub(crate) fn handle_primary_press_with_shift(
        &mut self,
        snapshot: &CreativeInventorySnapshot,
        visible_item_count: usize,
        shift_down: bool,
    ) -> bool {
        let Some(hovered) = self.hovered else {
            self.search_dragging = false;
            self.search_last_click_at = None;
            if self
                .selected_tab(snapshot)
                .is_none_or(|tab| tab.tab_type != CreativeInventoryTabType::Search)
            {
                self.search_focused = false;
            }
            return true;
        };
        match hovered {
            CreativeInventoryHover::Tab(_) => {
                self.search_dragging = false;
                self.search_last_click_at = None;
            }
            CreativeInventoryHover::Search => {
                if self
                    .selected_tab(snapshot)
                    .is_some_and(|tab| tab.tab_type == CreativeInventoryTabType::Search)
                {
                    // Vanilla `CreativeModeInventoryScreen.init` (`CreativeModeInventoryScreen.java:327-332`)
                    // and `EditBox.onClick` (`EditBox.java:382-388`): borderless EditBox click/drag.
                    let now = bbb_client_clock::now();
                    let double_click = self
                        .search_last_click_at
                        .and_then(|last| now.checked_duration_since(last))
                        .is_some_and(|elapsed| elapsed < CREATIVE_DOUBLE_CLICK_THRESHOLD);
                    self.search_last_click_at = Some(now);
                    self.search_focused = true;
                    self.search.focus();
                    if let Some((x, _)) = self.cursor_position {
                        let text_x = x.saturating_sub(HUD_CREATIVE_SEARCH_X);
                        let inner_width =
                            i32::try_from(HUD_CREATIVE_SEARCH_WIDTH).unwrap_or(i32::MAX);
                        if double_click {
                            self.search.select_word_at(
                                text_x,
                                inner_width,
                                self.text_glyphs.glyphs(),
                            );
                            self.search_dragging = false;
                        } else {
                            self.search.click(
                                text_x,
                                inner_width,
                                self.text_glyphs.glyphs(),
                                shift_down,
                            );
                            self.search_dragging = true;
                        }
                    } else {
                        let end = self.search.value().len();
                        self.search.move_cursor(end, false, None);
                        self.search_dragging = false;
                    }
                }
            }
            CreativeInventoryHover::Scroller
                if creative_inventory_max_scroll_row(visible_item_count) > 0 =>
            {
                self.search_dragging = false;
                self.search_last_click_at = None;
                self.scrolling = true;
                if let Some((_, y)) = self.cursor_position {
                    self.set_scroll_from_cursor(y, visible_item_count);
                }
            }
            CreativeInventoryHover::Slot(_) | CreativeInventoryHover::Scroller => {
                self.search_dragging = false;
                self.search_last_click_at = None;
                if self
                    .selected_tab(snapshot)
                    .is_none_or(|tab| tab.tab_type != CreativeInventoryTabType::Search)
                {
                    self.search_focused = false;
                }
            }
        }
        true
    }

    pub(crate) fn handle_primary_release(&mut self, snapshot: &CreativeInventorySnapshot) {
        self.scrolling = false;
        self.search_dragging = false;
        let Some((x, y)) = self.cursor_position else {
            return;
        };
        if let Some((_, tab)) = creative_inventory_clicked_tab_at(snapshot, x, y) {
            self.select_tab(tab);
        }
    }

    pub(crate) fn cancel_primary_interaction(&mut self) {
        self.scrolling = false;
        self.search_dragging = false;
        self.search_last_click_at = None;
        self.quick_craft_button_num = None;
        self.quick_craft_mouse_button = None;
        self.quick_craft_slots.clear();
        self.last_click_slot = None;
        self.last_click_button_num = None;
        self.last_click_at = None;
        self.double_click = false;
        self.skip_next_release = false;
        self.last_quick_moved = None;
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn handle_mouse_action_press(
        &mut self,
        world: &mut WorldStore,
        counters: &mut NetCounters,
        net_commands: &Option<mpsc::Sender<NetCommand>>,
        item_runtime: Option<&NativeItemRuntime>,
        snapshot: &CreativeInventorySnapshot,
        bindings: &KeyBindings,
        button: MouseButton,
        shift_down: bool,
    ) -> bool {
        // Vanilla `AbstractContainerScreen.mouseClicked` (`AbstractContainerScreen.java:312-401`):
        // resolve `key.pickItem`, `key.swapOffhand`, and `key.hotbar.1..9` against `BoundInput::Mouse`.
        let cloning = bindings.input("key.pickItem") == BoundInput::Mouse(button);
        if !matches!(button, MouseButton::Left | MouseButton::Right) && !cloning {
            let swap_button_num = if bindings.input("key.swapOffhand") == BoundInput::Mouse(button)
            {
                Some(40)
            } else {
                hotbar_slot_for_mouse(bindings, button).map(|slot| slot as i8)
            };
            if let (
                Some(swap_button_num),
                Some(selected),
                Some(CreativeInventoryHover::Slot(slot)),
            ) = (swap_button_num, self.selected_tab(snapshot), self.hovered)
            {
                if item_stack_is_empty(&world.inventory().cursor_item) {
                    if let Some(action) = self.action_for_slot(
                        world,
                        item_runtime,
                        selected,
                        slot,
                        swap_button_num,
                        ContainerInput::Swap,
                    ) {
                        return self.submit_action(world, counters, net_commands, action);
                    }
                }
            }
            return false;
        }
        let button_num = match button {
            MouseButton::Left => 0,
            MouseButton::Right => 1,
            _ => 2,
        };
        self.handle_action_press_inner(
            world,
            counters,
            net_commands,
            item_runtime,
            snapshot,
            button_num,
            cloning,
            shift_down,
            Some(button),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn handle_mouse_action_release(
        &mut self,
        world: &mut WorldStore,
        counters: &mut NetCounters,
        net_commands: &Option<mpsc::Sender<NetCommand>>,
        item_runtime: Option<&NativeItemRuntime>,
        snapshot: &CreativeInventorySnapshot,
        bindings: &KeyBindings,
        button: MouseButton,
        shift_down: bool,
    ) -> bool {
        let cloning = bindings.input("key.pickItem") == BoundInput::Mouse(button);
        if !matches!(button, MouseButton::Left | MouseButton::Right)
            && !cloning
            && self.quick_craft_mouse_button != Some(button)
        {
            return false;
        }
        let button_num = match button {
            MouseButton::Left => 0,
            MouseButton::Right => 1,
            _ => 2,
        };
        self.handle_action_release_inner(
            world,
            counters,
            net_commands,
            item_runtime,
            snapshot,
            button_num,
            cloning,
            shift_down,
            Some(button),
        )
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn handle_action_press(
        &mut self,
        world: &mut WorldStore,
        counters: &mut NetCounters,
        net_commands: &Option<mpsc::Sender<NetCommand>>,
        item_runtime: Option<&NativeItemRuntime>,
        snapshot: &CreativeInventorySnapshot,
        button_num: i8,
        shift_down: bool,
    ) -> bool {
        self.handle_action_press_inner(
            world,
            counters,
            net_commands,
            item_runtime,
            snapshot,
            button_num,
            button_num == 2,
            shift_down,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_action_press_inner(
        &mut self,
        world: &mut WorldStore,
        counters: &mut NetCounters,
        net_commands: &Option<mpsc::Sender<NetCommand>>,
        item_runtime: Option<&NativeItemRuntime>,
        snapshot: &CreativeInventorySnapshot,
        button_num: i8,
        cloning: bool,
        shift_down: bool,
        mouse_button: Option<MouseButton>,
    ) -> bool {
        let Some(selected) = self.selected_tab(snapshot) else {
            return false;
        };
        let now = bbb_client_clock::now();
        let is_double_click = match self.hovered {
            Some(CreativeInventoryHover::Slot(slot)) => {
                let matched = self.last_click_slot == Some(slot)
                    && self.last_click_button_num == Some(button_num)
                    && self
                        .last_click_at
                        .and_then(|last| now.checked_duration_since(last))
                        .is_some_and(|elapsed| elapsed < CREATIVE_DOUBLE_CLICK_THRESHOLD);
                self.last_click_slot = Some(slot);
                self.last_click_button_num = Some(button_num);
                self.last_click_at = Some(now);
                matched
            }
            _ => {
                self.last_click_slot = None;
                self.last_click_button_num = None;
                self.last_click_at = None;
                false
            }
        };
        self.double_click = is_double_click;
        self.skip_next_release = false;
        self.quick_craft_button_num = None;
        self.quick_craft_mouse_button = None;
        self.quick_craft_slots.clear();

        let Some(hovered) = self.hovered else {
            if self.cursor_is_outside_screen(snapshot)
                && !item_stack_is_empty(&world.inventory().cursor_item)
                && matches!(button_num, 0..=2)
            {
                // Vanilla `AbstractContainerScreen.mouseClicked` (`AbstractContainerScreen.java:350-379`):
                // pressing outside while carrying arms quick-craft so dragging into slots distributes
                // instead of dropping; release outside without dragging still drops.
                self.quick_craft_button_num = Some(button_num);
                self.quick_craft_mouse_button = mouse_button;
                self.quick_craft_slots.clear();
                return true;
            }
            return false;
        };
        let CreativeInventoryHover::Slot(slot) = hovered else {
            return false;
        };
        if matches!(button_num, 0..=2)
            && !item_stack_is_empty(&world.inventory().cursor_item)
            && (self.slot_can_quick_craft(selected.tab_type, slot)
                || slot == CreativeInventorySlot::Trash)
        {
            // Vanilla `AbstractContainerScreen.mouseClicked` (`AbstractContainerScreen.java:369-379`):
            // arm quick-craft whenever carrying a stack regardless of Shift, so
            // release decides between quick-craft distribution, PickupAll, and QuickMove/Pickup
            // (including Trash / Shift+Trash clear-all on single-click release).
            self.quick_craft_button_num = Some(button_num);
            self.quick_craft_mouse_button = mouse_button;
            self.quick_craft_slots.clear();
            return true;
        }
        let input = if cloning {
            ContainerInput::Clone
        } else if shift_down {
            ContainerInput::QuickMove
        } else {
            ContainerInput::Pickup
        };
        if input == ContainerInput::QuickMove {
            self.last_quick_moved = self.real_slot_item(world, slot).cloned();
        }
        let Some(action) =
            self.action_for_slot(world, item_runtime, selected, slot, button_num, input)
        else {
            return false;
        };
        self.skip_next_release = true;
        self.submit_action(world, counters, net_commands, action)
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn handle_action_release(
        &mut self,
        world: &mut WorldStore,
        counters: &mut NetCounters,
        net_commands: &Option<mpsc::Sender<NetCommand>>,
        item_runtime: Option<&NativeItemRuntime>,
        snapshot: &CreativeInventorySnapshot,
        button_num: i8,
        shift_down: bool,
    ) -> bool {
        self.handle_action_release_inner(
            world,
            counters,
            net_commands,
            item_runtime,
            snapshot,
            button_num,
            button_num == 2,
            shift_down,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_action_release_inner(
        &mut self,
        world: &mut WorldStore,
        counters: &mut NetCounters,
        net_commands: &Option<mpsc::Sender<NetCommand>>,
        item_runtime: Option<&NativeItemRuntime>,
        snapshot: &CreativeInventorySnapshot,
        button_num: i8,
        cloning: bool,
        shift_down: bool,
        mouse_button: Option<MouseButton>,
    ) -> bool {
        let Some(selected) = self.selected_tab(snapshot) else {
            self.double_click = false;
            self.skip_next_release = false;
            self.quick_craft_button_num = None;
            self.quick_craft_mouse_button = None;
            self.quick_craft_slots.clear();
            return false;
        };
        // Vanilla `AbstractContainerScreen.mouseReleased` (`AbstractContainerScreen.java:458-476`)
        // and `CreativeModeInventoryScreen` (`CreativeModeInventoryScreen.java:239-245`,
        // `CreativeModeInventoryScreen.java:950-952`): handle double-click `PickupAll`
        // (and Shift+double-click bulk `QuickMove`) on real player slots before quick-craft.
        if self.double_click && button_num == 0 {
            if let Some(CreativeInventoryHover::Slot(slot)) = self.hovered {
                if self.slot_can_quick_craft(selected.tab_type, slot) {
                    self.double_click = false;
                    self.skip_next_release = false;
                    self.quick_craft_button_num = None;
                    self.quick_craft_mouse_button = None;
                    self.quick_craft_slots.clear();
                    if shift_down {
                        if let Some(last_quick_moved) = self.last_quick_moved.clone() {
                            if selected.tab_type == CreativeInventoryTabType::Inventory {
                                let max_stack_size = world
                                    .item_profiles()
                                    .item_stack_max_stack_size(&last_quick_moved);
                                for target_slot in 5..=45i16 {
                                    let matches = self
                                        .real_slot_item(
                                            world,
                                            CreativeInventorySlot::Inventory(target_slot),
                                        )
                                        .is_some_and(|item| {
                                            item.item_id == last_quick_moved.item_id
                                                && item.component_patch
                                                    == last_quick_moved.component_patch
                                                && item.count <= max_stack_size
                                        });
                                    if matches {
                                        if let Some(action) = self.action_for_slot(
                                            world,
                                            item_runtime,
                                            selected,
                                            CreativeInventorySlot::Inventory(target_slot),
                                            button_num,
                                            ContainerInput::QuickMove,
                                        ) {
                                            self.submit_action(
                                                world,
                                                counters,
                                                net_commands,
                                                action,
                                            );
                                        }
                                    }
                                }
                            }
                        }
                        return true;
                    }
                    let action = self.action_for_slot(
                        world,
                        item_runtime,
                        selected,
                        slot,
                        button_num,
                        ContainerInput::PickupAll,
                    );
                    return action.is_some_and(|action| {
                        self.submit_action(world, counters, net_commands, action)
                    });
                }
            }
        }
        self.double_click = false;

        if let Some(quick_craft_button_num) = self.quick_craft_button_num {
            let mismatched = match (self.quick_craft_mouse_button, mouse_button) {
                (Some(expected), Some(actual)) => expected != actual,
                _ => quick_craft_button_num != button_num,
            };
            if mismatched {
                self.quick_craft_button_num = None;
                self.quick_craft_mouse_button = None;
                self.quick_craft_slots.clear();
                self.skip_next_release = true;
                return true;
            }
        }
        if self.skip_next_release {
            self.skip_next_release = false;
            self.quick_craft_button_num = None;
            self.quick_craft_mouse_button = None;
            self.quick_craft_slots.clear();
            return true;
        }
        let Some(quick_craft_button_num) = self.quick_craft_button_num.take() else {
            return false;
        };
        self.quick_craft_mouse_button = None;
        let slots = std::mem::take(&mut self.quick_craft_slots);
        if !slots.is_empty() {
            return self.submit_action(
                world,
                counters,
                net_commands,
                CreativeInventoryAction::QuickCraft {
                    button_num: quick_craft_button_num,
                    slots,
                    sync_all_hotbar_slots: selected.tab_type != CreativeInventoryTabType::Inventory,
                },
            );
        }
        // Vanilla `AbstractContainerScreen.mouseReleased` (`AbstractContainerScreen.java:521-534`):
        // single-click release fallback evaluates Shift after drag resolution.
        let click_input = if cloning {
            ContainerInput::Clone
        } else if shift_down {
            ContainerInput::QuickMove
        } else {
            ContainerInput::Pickup
        };
        let action = match self.hovered {
            Some(CreativeInventoryHover::Slot(slot)) => {
                if click_input == ContainerInput::QuickMove {
                    self.last_quick_moved = self.real_slot_item(world, slot).cloned();
                }
                self.action_for_slot(world, item_runtime, selected, slot, button_num, click_input)
            }
            None if self.cursor_is_outside_screen(snapshot) => {
                Some(CreativeInventoryAction::OutsideClick { button_num })
            }
            _ => None,
        };
        action.is_some_and(|action| self.submit_action(world, counters, net_commands, action))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn handle_action_key(
        &mut self,
        world: &mut WorldStore,
        counters: &mut NetCounters,
        net_commands: &Option<mpsc::Sender<NetCommand>>,
        item_runtime: Option<&NativeItemRuntime>,
        snapshot: &CreativeInventorySnapshot,
        bindings: &KeyBindings,
        code: KeyCode,
        control_down: bool,
    ) -> bool {
        let Some(selected) = self.selected_tab(snapshot) else {
            return false;
        };
        let Some(CreativeInventoryHover::Slot(slot)) = self.hovered else {
            return false;
        };
        let search_active = self.search_is_active(snapshot);
        if let Some(hotbar_index) = hotbar_slot_for_key(bindings, code) {
            // Vanilla `CreativeModeInventoryScreen.keyPressed` (`CreativeModeInventoryScreen.java:413-418`)
            // and `AbstractContainerScreen.checkHotbarKeyPressed` (`AbstractContainerScreen.java:614-627`).
            if !item_stack_is_empty(&world.inventory().cursor_item) {
                return false;
            }
            if search_active && !key_code_is_numeric(code) {
                return false;
            }
            let Some(action) = self.action_for_slot(
                world,
                item_runtime,
                selected,
                slot,
                hotbar_index as i8,
                ContainerInput::Swap,
            ) else {
                return false;
            };
            if self.submit_action(world, counters, net_commands, action) {
                self.suppress_hotbar_key_commit = true;
                return true;
            }
            return false;
        }
        if search_active {
            return false;
        }
        if bindings.input("key.swapOffhand") == BoundInput::Key(code) {
            if !item_stack_is_empty(&world.inventory().cursor_item) {
                return false;
            }
            let Some(action) = self.action_for_slot(
                world,
                item_runtime,
                selected,
                slot,
                40,
                ContainerInput::Swap,
            ) else {
                return false;
            };
            return self.submit_action(world, counters, net_commands, action);
        }
        if bindings.input("key.pickItem") == BoundInput::Key(code) {
            if !self.slot_has_item(world, item_runtime, selected, slot) {
                return false;
            }
            let Some(action) = self.action_for_slot(
                world,
                item_runtime,
                selected,
                slot,
                0,
                ContainerInput::Clone,
            ) else {
                return false;
            };
            return self.submit_action(world, counters, net_commands, action);
        }
        if bindings.input("key.drop") != BoundInput::Key(code) {
            return false;
        }
        // Vanilla `AbstractContainerScreen.keyPressed` (`AbstractContainerScreen.java:603-609`):
        // keyboard drop requires an occupied item slot; never convert Q over the empty trash slot.
        if !self.slot_has_item(world, item_runtime, selected, slot) {
            return false;
        }
        let Some(action) = self.action_for_slot(
            world,
            item_runtime,
            selected,
            slot,
            i8::from(control_down),
            ContainerInput::Throw,
        ) else {
            return false;
        };
        self.submit_action(world, counters, net_commands, action)
    }

    fn real_slot_item<'a>(
        &self,
        world: &'a WorldStore,
        slot: CreativeInventorySlot,
    ) -> Option<&'a ItemStackSummary> {
        let slot_num = match slot {
            CreativeInventorySlot::Hotbar(index) => 36 + i16::try_from(index).ok()?,
            CreativeInventorySlot::Inventory(slot_num) => slot_num,
            CreativeInventorySlot::Picker(_) | CreativeInventorySlot::Trash => return None,
        };
        world
            .inventory()
            .container_slot(&world.inventory().inventory_menu, slot_num)
            .map(|row| row.item)
            .filter(|item| !item_stack_is_empty(item))
    }

    fn slot_has_item(
        &self,
        world: &WorldStore,
        item_runtime: Option<&NativeItemRuntime>,
        selected: &CreativeInventoryTabSnapshot,
        slot: CreativeInventorySlot,
    ) -> bool {
        match slot {
            CreativeInventorySlot::Trash => false,
            CreativeInventorySlot::Picker(index) => self
                .picker_item(world, item_runtime, selected, index)
                .is_some_and(|item| !item_stack_is_empty(&item)),
            CreativeInventorySlot::Hotbar(_) | CreativeInventorySlot::Inventory(_) => {
                self.real_slot_item(world, slot).is_some()
            }
        }
    }

    pub(crate) fn advance_commands(
        &mut self,
        world: &mut WorldStore,
        counters: &mut NetCounters,
        net_commands: &Option<mpsc::Sender<NetCommand>>,
        ticks: u32,
    ) {
        let ticks = u16::try_from(ticks).unwrap_or(u16::MAX);
        self.drop_spam_count = self.drop_spam_count.saturating_sub(ticks);
        self.retry_pending_action(world, counters, net_commands);
    }

    fn action_for_slot(
        &self,
        world: &WorldStore,
        item_runtime: Option<&NativeItemRuntime>,
        selected: &CreativeInventoryTabSnapshot,
        slot: CreativeInventorySlot,
        button_num: i8,
        input: ContainerInput,
    ) -> Option<CreativeInventoryAction> {
        match slot {
            CreativeInventorySlot::Picker(index) => {
                let item = self
                    .picker_item(world, item_runtime, selected, index)
                    .unwrap_or_else(ItemStackSummary::empty);
                Some(CreativeInventoryAction::PickerClick {
                    item,
                    button_num,
                    input,
                })
            }
            CreativeInventorySlot::Hotbar(index) => Some(CreativeInventoryAction::HotbarClick {
                hotbar_index: u8::try_from(index).ok()?,
                button_num,
                input,
            }),
            CreativeInventorySlot::Inventory(slot_num) => {
                Some(CreativeInventoryAction::InventoryClick {
                    slot_num,
                    button_num,
                    input,
                })
            }
            CreativeInventorySlot::Trash => Some(CreativeInventoryAction::Trash {
                quick_move: input == ContainerInput::QuickMove,
            }),
        }
    }

    fn picker_item(
        &self,
        world: &WorldStore,
        item_runtime: Option<&NativeItemRuntime>,
        selected: &CreativeInventoryTabSnapshot,
        picker_index: usize,
    ) -> Option<ItemStackSummary> {
        let index = self.scroll_row * HUD_CREATIVE_PICKER_COLUMNS + picker_index;
        if selected.tab_type == CreativeInventoryTabType::Hotbar {
            let row = index / HUD_CREATIVE_PICKER_COLUMNS;
            let column = index % HUD_CREATIVE_PICKER_COLUMNS;
            if row >= crate::hotbar_presets::HOTBAR_PRESET_COUNT {
                return None;
            }
            if let Some(saved_row) = self
                .saved_hotbars
                .get(row)
                .filter(|row| row.iter().any(|stack| !item_stack_is_empty(stack)))
            {
                return saved_row.get(column).cloned();
            }
            if column != row {
                return None;
            }
            let mut placeholder = ItemStackSummary {
                item_id: Some(bbb_protocol::item_types::VANILLA_ITEM_PAPER_ID),
                count: 1,
                component_patch: Default::default(),
            };
            placeholder.component_patch.creative_slot_lock = true;
            return Some(placeholder);
        }
        creative_inventory_visible_items(world, item_runtime, selected, &self.search.text())
            .get(index)
            .map(|item| (*item).clone())
    }

    fn slot_can_quick_craft(
        &self,
        tab_type: CreativeInventoryTabType,
        slot: CreativeInventorySlot,
    ) -> bool {
        match (tab_type, slot) {
            (CreativeInventoryTabType::Inventory, CreativeInventorySlot::Inventory(_)) => true,
            (CreativeInventoryTabType::Inventory, _) => false,
            (_, CreativeInventorySlot::Hotbar(_)) => true,
            _ => false,
        }
    }

    fn maybe_add_quick_craft_slot(
        &mut self,
        world: &WorldStore,
        selected: &CreativeInventoryTabSnapshot,
    ) {
        let Some(button_num) = self.quick_craft_button_num else {
            return;
        };
        let cursor_item = &world.inventory().cursor_item;
        if item_stack_is_empty(cursor_item) {
            return;
        }
        let slot_num = match (selected.tab_type, self.hovered) {
            (
                CreativeInventoryTabType::Inventory,
                Some(CreativeInventoryHover::Slot(CreativeInventorySlot::Inventory(slot_num))),
            ) => slot_num,
            (
                tab_type,
                Some(CreativeInventoryHover::Slot(CreativeInventorySlot::Hotbar(index))),
            ) if tab_type != CreativeInventoryTabType::Inventory => {
                let Ok(index) = i16::try_from(index) else {
                    return;
                };
                36 + index
            }
            _ => return,
        };
        if slot_num == 0 || self.quick_craft_slots.contains(&slot_num) {
            return;
        }
        if button_num != 2
            && cursor_item.count <= i32::try_from(self.quick_craft_slots.len()).unwrap_or(i32::MAX)
        {
            return;
        }
        if !world.active_container_slot_can_quick_craft(slot_num) {
            return;
        }
        self.quick_craft_slots.push(slot_num);
    }

    fn cursor_is_outside_screen(&self, snapshot: &CreativeInventorySnapshot) -> bool {
        let Some((x, y)) = self.cursor_position else {
            return false;
        };
        creative_inventory_clicked_tab_at(snapshot, x, y).is_none()
            && (x < 0
                || y < 0
                || x >= i32::try_from(HUD_CREATIVE_INVENTORY_WIDTH).unwrap_or(i32::MAX)
                || y >= i32::try_from(HUD_CREATIVE_INVENTORY_HEIGHT).unwrap_or(i32::MAX))
    }

    fn submit_action(
        &mut self,
        world: &mut WorldStore,
        counters: &mut NetCounters,
        net_commands: &Option<mpsc::Sender<NetCommand>>,
        action: CreativeInventoryAction,
    ) -> bool {
        self.retry_pending_action(world, counters, net_commands);
        if self.pending_action.is_some() {
            return false;
        }
        self.submit_action_inner(world, counters, net_commands, action)
    }

    fn retry_pending_action(
        &mut self,
        world: &mut WorldStore,
        counters: &mut NetCounters,
        net_commands: &Option<mpsc::Sender<NetCommand>>,
    ) {
        let Some(action) = self.pending_action.take() else {
            return;
        };
        self.submit_action_inner(world, counters, net_commands, action);
    }

    fn submit_action_inner(
        &mut self,
        world: &mut WorldStore,
        counters: &mut NetCounters,
        net_commands: &Option<mpsc::Sender<NetCommand>>,
        action: CreativeInventoryAction,
    ) -> bool {
        let can_drop = self.drop_spam_count < CREATIVE_DROP_THROTTLE_LIMIT;
        let Ok(plan) = world.plan_creative_inventory_action(&action, can_drop) else {
            return false;
        };
        let drop_command_count = plan.drop_command_count();
        match queue_set_creative_mode_slot_commands_atomically(
            counters,
            net_commands,
            plan.commands(),
        ) {
            Ok(()) => {}
            Err(QueueCreativeModeSlotBatchError::Full) => {
                self.pending_action = Some(action);
                return true;
            }
            Err(
                QueueCreativeModeSlotBatchError::Unavailable
                | QueueCreativeModeSlotBatchError::Closed,
            ) => return false,
        }
        plan.apply();
        let increment = u16::try_from(drop_command_count)
            .unwrap_or(u16::MAX)
            .saturating_mul(CREATIVE_DROP_THROTTLE_INCREMENT);
        self.drop_spam_count = self.drop_spam_count.saturating_add(increment);
        true
    }

    #[cfg(test)]
    fn drop_spam_count(&self) -> u16 {
        self.drop_spam_count
    }

    #[cfg(test)]
    fn has_pending_action(&self) -> bool {
        self.pending_action.is_some()
    }

    pub(crate) fn handle_wheel(&mut self, delta: MouseScrollDelta, visible_item_count: usize) {
        let max_row = creative_inventory_max_scroll_row(visible_item_count);
        if max_row == 0 {
            self.scroll_row = 0;
            self.scroll_accumulator = 0.0;
            return;
        }
        let raw = match delta {
            MouseScrollDelta::LineDelta(_, y) => f64::from(y),
            MouseScrollDelta::PixelDelta(position) => position.y / 10.0,
        };
        self.scroll_accumulator += raw;
        let whole = self.scroll_accumulator.trunc() as i32;
        self.scroll_accumulator -= f64::from(whole);
        if whole != 0 {
            self.scroll_row = (i32::try_from(self.scroll_row).unwrap_or(i32::MAX) - whole)
                .clamp(0, i32::try_from(max_row).unwrap_or(i32::MAX))
                as usize;
        }
    }

    pub(crate) fn handle_text(&mut self, snapshot: &CreativeInventorySnapshot, text: &str) -> bool {
        if !self.search_is_active(snapshot) {
            return false;
        }
        if self.suppress_hotbar_key_commit {
            self.suppress_hotbar_key_commit = false;
            if text.chars().count() == 1 && text.chars().all(|ch| ch.is_ascii_digit()) {
                return true;
            }
        }
        if let Some(open_code) = self.suppress_open_search_key_commit.take() {
            if crate::input::key_code_matches_opening_text(open_code, text) {
                return true;
            }
        }
        if self.search.type_text(text, None) {
            self.scroll_row = 0;
        }
        true
    }

    pub(crate) fn handle_key(
        &mut self,
        snapshot: &CreativeInventorySnapshot,
        key_bindings: &KeyBindings,
        code: KeyCode,
        modifiers: TextFieldModifiers,
        clipboard: &mut Option<&mut dyn DebugClipboard>,
    ) -> bool {
        if !self.search_is_active(snapshot)
            && key_bindings.input("key.chat") == BoundInput::Key(code)
        {
            if let Some(search) = snapshot
                .tabs
                .iter()
                .find(|tab| tab.tab_type == CreativeInventoryTabType::Search)
            {
                self.select_tab(search);
                self.suppress_open_search_key_commit = Some(code);
                return true;
            }
        }
        if !self.search_is_active(snapshot) {
            return false;
        }
        let before = self.search.value().to_vec();
        self.search.key(code, modifiers, clipboard, None);
        if self.search.value() != before {
            self.scroll_row = 0;
        }
        true
    }

    pub(crate) fn search_is_active(&self, snapshot: &CreativeInventorySnapshot) -> bool {
        self.search_focused
            && self
                .selected_tab(snapshot)
                .is_some_and(|tab| tab.tab_type == CreativeInventoryTabType::Search)
    }

    fn select_tab(&mut self, tab: &CreativeInventoryTabSnapshot) {
        let changed = self.selected_tab.as_deref() != Some(tab.resource_id.as_str());
        if changed && tab.tab_type == CreativeInventoryTabType::Search {
            self.search.set_text("", None);
        }
        self.selected_tab = Some(tab.resource_id.clone());
        self.scroll_row = 0;
        self.scrolling = false;
        self.search_dragging = false;
        self.search_last_click_at = None;
        self.hovered = None;
        if tab.tab_type == CreativeInventoryTabType::Search {
            self.search_focused = true;
            self.search.focus();
        } else {
            self.search.set_text("", None);
            self.search_focused = false;
            self.suppress_open_search_key_commit = None;
        }
    }

    fn set_scroll_from_cursor(&mut self, cursor_y: i32, visible_item_count: usize) {
        let max_row = creative_inventory_max_scroll_row(visible_item_count);
        if max_row == 0 {
            self.scroll_row = 0;
            return;
        }
        let fraction = ((f64::from(cursor_y)
            - f64::from(HUD_CREATIVE_SCROLLER_Y)
            - f64::from(CREATIVE_SCROLLER_HEIGHT) * 0.5)
            / CREATIVE_SCROLL_DRAG_RANGE)
            .clamp(0.0, 1.0);
        self.scroll_row = ((fraction * max_row as f64) + 0.5).floor() as usize;
    }
}

#[derive(PartialEq, Eq)]
struct CreativeSearchIndexKey {
    level_generation: u64,
    snapshot_generation: u64,
    snapshot_ptr: usize,
    resource_generation: u64,
    item_runtime_ptr: usize,
    tab_resource_id: String,
    item_count: usize,
    items_fingerprint: u64,
}

#[derive(PartialEq, Eq)]
struct CreativeTagSearchKey {
    world_ptr: usize,
    level_generation: u64,
    snapshot_generation: u64,
    snapshot_ptr: usize,
    tags_revision: u64,
    tags_fingerprint: u64,
    tab_resource_id: String,
    item_count: usize,
    items_fingerprint: u64,
    tag_query: String,
}

struct CreativeSearchEntry {
    namespace: Option<std::borrow::Cow<'static, str>>,
    path: Option<std::borrow::Cow<'static, str>>,
    tooltip_lower: Vec<String>,
}

#[derive(Default)]
struct CreativeSearchCache {
    snapshot_guard: Option<std::sync::Arc<CreativeInventorySnapshot>>,
    index_key: Option<CreativeSearchIndexKey>,
    entries: Vec<CreativeSearchEntry>,
    last_query: Option<String>,
    last_matched_indices: Vec<usize>,
    last_tag_key: Option<CreativeTagSearchKey>,
    last_tag_matched_indices: Vec<usize>,
    #[cfg(test)]
    index_builds: usize,
    #[cfg(test)]
    tag_scans: usize,
}

thread_local! {
    static CREATIVE_SEARCH_CACHE: std::cell::RefCell<CreativeSearchCache> =
        std::cell::RefCell::new(CreativeSearchCache::default());
}

fn creative_items_fingerprint(items: &[ItemStackSummary]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    items.len().hash(&mut hasher);
    for item in items {
        item.item_id.hash(&mut hasher);
        item.count.hash(&mut hasher);
        item.component_patch.custom_name.hash(&mut hasher);
        item.component_patch.item_name.hash(&mut hasher);
        item.component_patch.enchantments.len().hash(&mut hasher);
        item.component_patch
            .stored_enchantments
            .len()
            .hash(&mut hasher);
    }
    hasher.finish()
}

fn creative_item_tags_fingerprint(world: &WorldStore) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    if let Some(registry) = world.registry_tags("minecraft:item") {
        registry.tags.len().hash(&mut hasher);
        if let Some((key, ids)) = registry.tags.first_key_value() {
            key.hash(&mut hasher);
            ids.len().hash(&mut hasher);
            ids.first().hash(&mut hasher);
            ids.last().hash(&mut hasher);
        }
        if let Some((key, ids)) = registry.tags.last_key_value() {
            key.hash(&mut hasher);
            ids.len().hash(&mut hasher);
            ids.first().hash(&mut hasher);
            ids.last().hash(&mut hasher);
        }
    }
    hasher.finish()
}

fn build_creative_search_entries(
    world: &WorldStore,
    item_runtime: Option<&NativeItemRuntime>,
    items: &[ItemStackSummary],
) -> Vec<CreativeSearchEntry> {
    items
        .iter()
        .map(|stack| {
            let (namespace, path) = match stack.item_id {
                Some(id) => {
                    if let Some(item) = vanilla_item_type(id) {
                        match item.resource_id.split_once(':') {
                            Some((ns, p)) => (
                                Some(std::borrow::Cow::Borrowed(ns)),
                                Some(std::borrow::Cow::Borrowed(p)),
                            ),
                            None => (None, Some(std::borrow::Cow::Borrowed(item.resource_id))),
                        }
                    } else if let Some(resource_id) = item_runtime
                        .and_then(|runtime| runtime.item_resource_id(id))
                        .or_else(|| {
                            world
                                .content_registry()
                                .item_by_id(id)
                                .map(|spec| spec.resource_id.as_str())
                        })
                    {
                        match resource_id.split_once(':') {
                            Some((ns, p)) => (
                                Some(std::borrow::Cow::Owned(ns.to_string())),
                                Some(std::borrow::Cow::Owned(p.to_string())),
                            ),
                            None => (None, Some(std::borrow::Cow::Owned(resource_id.to_string()))),
                        }
                    } else {
                        (None, None)
                    }
                }
                None => (None, None),
            };
            let effective = world.effective_item_stack(stack);
            let tooltip_lower = match item_runtime {
                Some(runtime) => tooltip_lines_for_stack_with_context(
                    runtime,
                    effective.as_ref(),
                    NativeItemTooltipOptions {
                        item_profiles: Some(world.item_profiles()),
                        creative: true,
                        ..NativeItemTooltipOptions::default()
                    },
                )
                .map(|lines| {
                    lines
                        .into_iter()
                        .map(|line| line.text.to_lowercase())
                        .collect()
                })
                .unwrap_or_default(),
                None => {
                    let mut fallback = Vec::new();
                    if let Some(custom_name) = &effective.component_patch.custom_name {
                        fallback.push(custom_name.to_lowercase());
                    } else if let Some(item_name) = &effective.component_patch.item_name {
                        fallback.push(item_name.to_lowercase());
                    } else if let Some(path) = path.as_deref() {
                        fallback.push(path.replace('_', " ").to_lowercase());
                    }
                    fallback
                }
            };
            CreativeSearchEntry {
                namespace,
                path,
                tooltip_lower,
            }
        })
        .collect()
}

fn creative_search_entry_matches(entry: &CreativeSearchEntry, query_lower: &str) -> bool {
    // Vanilla `IdSearchTree.search` (`IdSearchTree.java:23-26`) and
    // `FullTextSearchTree` (`FullTextSearchTree.java:19-30`): plain queries match
    // tooltip text only; namespaced queries (`ns:rest`) match namespace and
    // either path or tooltip text.
    if let Some((namespace, text)) = query_lower.split_once(':') {
        let namespace_search = namespace.trim();
        let text_search = text.trim();
        if !entry
            .namespace
            .as_deref()
            .is_some_and(|ns| ns.contains(namespace_search))
        {
            return false;
        }
        return entry
            .path
            .as_deref()
            .is_some_and(|p| p.contains(text_search))
            || entry
                .tooltip_lower
                .iter()
                .any(|line| line.contains(text_search));
    }
    entry
        .tooltip_lower
        .iter()
        .any(|line| line.contains(query_lower))
}

pub(crate) fn creative_inventory_visible_items<'a>(
    world: &WorldStore,
    item_runtime: Option<&NativeItemRuntime>,
    tab: &'a CreativeInventoryTabSnapshot,
    query: &str,
) -> Vec<&'a ItemStackSummary> {
    if tab.tab_type != CreativeInventoryTabType::Search || query.is_empty() {
        return tab.items.iter().collect();
    }
    let query_lower = query.to_lowercase();
    let live_snapshot = world.creative_inventory_snapshot().filter(|snapshot| {
        snapshot
            .tabs
            .iter()
            .any(|candidate| std::ptr::eq(candidate, tab))
    });
    // Live snapshots are immutable behind PublicationShared (Arc), so holding a
    // snapshot guard prevents address reuse and avoids hashing ~1,500 items per frame.
    let (snapshot_generation, snapshot_ptr, items_fingerprint) = match live_snapshot {
        Some(snapshot) => (
            snapshot.generation,
            std::ptr::from_ref(snapshot) as usize,
            0,
        ),
        None => (0, 0, creative_items_fingerprint(&tab.items)),
    };

    CREATIVE_SEARCH_CACHE.with(|cache_cell| {
        let mut cache = cache_cell.borrow_mut();
        if let Some(snapshot) = live_snapshot {
            let same_snapshot = cache
                .snapshot_guard
                .as_deref()
                .is_some_and(|cached| std::ptr::eq(cached, snapshot));
            if !same_snapshot {
                cache.snapshot_guard = world.creative_inventory_snapshot_shared();
                cache.index_key = None;
                cache.last_query = None;
                cache.last_matched_indices.clear();
                cache.last_tag_key = None;
                cache.last_tag_matched_indices.clear();
            }
        }

        if let Some(tag_search) = query_lower.strip_prefix('#') {
            let tag_key = CreativeTagSearchKey {
                world_ptr: std::ptr::from_ref(world) as usize,
                level_generation: world.client_level_generation(),
                snapshot_generation,
                snapshot_ptr,
                tags_revision: world.registry_access_revision().tags,
                tags_fingerprint: creative_item_tags_fingerprint(world),
                tab_resource_id: tab.resource_id.clone(),
                item_count: tab.items.len(),
                items_fingerprint,
                tag_query: tag_search.to_string(),
            };
            if cache.last_tag_key.as_ref() != Some(&tag_key) {
                cache.last_tag_matched_indices.clear();
                for (index, stack) in tab.items.iter().enumerate() {
                    if stack
                        .item_id
                        .is_some_and(|id| world.creative_item_matches_tag_search(id, tag_search))
                    {
                        cache.last_tag_matched_indices.push(index);
                    }
                }
                cache.last_tag_key = Some(tag_key);
                #[cfg(test)]
                {
                    cache.tag_scans += 1;
                }
            }
            return cache
                .last_tag_matched_indices
                .iter()
                .filter_map(|&index| tab.items.get(index))
                .collect();
        }

        let index_key = CreativeSearchIndexKey {
            level_generation: world.client_level_generation(),
            snapshot_generation,
            snapshot_ptr,
            resource_generation: item_runtime.map_or(0, NativeItemRuntime::resource_generation),
            item_runtime_ptr: item_runtime
                .map_or(0, |runtime| std::ptr::from_ref(runtime) as usize),
            tab_resource_id: tab.resource_id.clone(),
            item_count: tab.items.len(),
            items_fingerprint,
        };

        if cache.index_key.as_ref() != Some(&index_key) {
            cache.entries = build_creative_search_entries(world, item_runtime, &tab.items);
            cache.index_key = Some(index_key);
            cache.last_query = None;
            cache.last_matched_indices.clear();
            #[cfg(test)]
            {
                cache.index_builds += 1;
            }
        }
        let CreativeSearchCache {
            entries,
            last_query,
            last_matched_indices,
            ..
        } = &mut *cache;
        if last_query.as_deref() != Some(query_lower.as_str()) {
            last_matched_indices.clear();
            for (index, entry) in entries.iter().enumerate() {
                if creative_search_entry_matches(entry, &query_lower) {
                    last_matched_indices.push(index);
                }
            }
            *last_query = Some(query_lower);
        }
        last_matched_indices
            .iter()
            .filter_map(|&index| tab.items.get(index))
            .collect()
    })
}

pub(crate) fn creative_inventory_matching_item_tags<'a>(
    world: &'a WorldStore,
    item: &ItemStackSummary,
    query: &str,
) -> Vec<&'a str> {
    let Some(item_id) = item.item_id else {
        return Vec::new();
    };
    let query = query
        .to_lowercase()
        .strip_prefix('#')
        .unwrap_or_default()
        .to_string();
    world
        .registry_tag_names_containing_holder_id("minecraft:item", item_id)
        .into_iter()
        .flatten()
        .filter(|tag| resource_id_matches_search(tag, &query))
        .collect()
}

pub(crate) fn creative_inventory_max_scroll_row(item_count: usize) -> usize {
    item_count
        .div_ceil(HUD_CREATIVE_PICKER_COLUMNS)
        .saturating_sub(HUD_CREATIVE_PICKER_ROWS)
}

fn default_tab(snapshot: &CreativeInventorySnapshot) -> Option<&CreativeInventoryTabSnapshot> {
    snapshot
        .tabs
        .iter()
        .find(|tab| tab.tab_type == CreativeInventoryTabType::Category)
        .or_else(|| snapshot.tabs.first())
}

fn creative_tab_x(tab: &CreativeInventoryTabSnapshot) -> i32 {
    hud_creative_inventory_tab_x(tab.column, tab.aligned_right)
}

fn creative_tab_hit_y(tab: &CreativeInventoryTabSnapshot) -> i32 {
    hud_creative_inventory_tab_hit_y(match tab.row {
        CreativeInventoryTabRow::Top => HudCreativeInventoryTabRow::Top,
        CreativeInventoryTabRow::Bottom => HudCreativeInventoryTabRow::Bottom,
    })
}

fn creative_inventory_hover_at(
    snapshot: &CreativeInventorySnapshot,
    selected: &CreativeInventoryTabSnapshot,
    x: i32,
    y: i32,
) -> Option<CreativeInventoryHover> {
    if let Some((index, _)) = snapshot.tabs.iter().enumerate().find(|(_, tab)| {
        rect_contains(
            creative_tab_x(tab) + 3,
            creative_tab_hit_y(tab) + 3,
            21,
            27,
            x,
            y,
        )
    }) {
        return Some(CreativeInventoryHover::Tab(index));
    }
    if selected.tab_type == CreativeInventoryTabType::Search
        && rect_contains(
            HUD_CREATIVE_SEARCH_X,
            HUD_CREATIVE_SEARCH_Y,
            i32::try_from(HUD_CREATIVE_SEARCH_WIDTH).unwrap_or_default(),
            i32::try_from(HUD_CREATIVE_SEARCH_HEIGHT).unwrap_or_default(),
            x,
            y,
        )
    {
        return Some(CreativeInventoryHover::Search);
    }
    if selected.can_scroll
        && rect_contains(
            HUD_CREATIVE_SCROLLER_X,
            HUD_CREATIVE_SCROLLER_Y,
            CREATIVE_SCROLLBAR_HIT_WIDTH,
            CREATIVE_SCROLLBAR_HIT_HEIGHT,
            x,
            y,
        )
    {
        return Some(CreativeInventoryHover::Scroller);
    }
    hud_creative_inventory_slot_layouts(
        if selected.tab_type == CreativeInventoryTabType::Inventory {
            HudCreativeInventorySlotLayoutKind::Inventory
        } else {
            HudCreativeInventorySlotLayoutKind::Picker
        },
    )
    .find(|slot| rect_contains(slot.x, slot.y, 16, 16, x, y))
    .map(|slot| CreativeInventoryHover::Slot(slot.slot))
}

fn creative_inventory_clicked_tab_at(
    snapshot: &CreativeInventorySnapshot,
    x: i32,
    y: i32,
) -> Option<(usize, &CreativeInventoryTabSnapshot)> {
    snapshot.tabs.iter().enumerate().find(|(_, tab)| {
        let tab_x = creative_tab_x(tab);
        let tab_y = creative_tab_hit_y(tab);
        x >= tab_x
            && x <= tab_x + i32::try_from(HUD_CREATIVE_TAB_WIDTH).unwrap_or_default()
            && y >= tab_y
            && y <= tab_y + i32::try_from(HUD_CREATIVE_TAB_HEIGHT).unwrap_or_default()
    })
}

fn creative_inventory_relative_cursor_position(
    cursor_position: Option<PhysicalPosition<f64>>,
    surface_size: PhysicalSize<u32>,
) -> Option<(i32, i32)> {
    let cursor = cursor_position?;
    if !cursor.x.is_finite() || !cursor.y.is_finite() {
        return None;
    }
    let origin_x = (f64::from(surface_size.width) - f64::from(HUD_CREATIVE_INVENTORY_WIDTH)) * 0.5;
    let origin_y =
        (f64::from(surface_size.height) - f64::from(HUD_CREATIVE_INVENTORY_HEIGHT)) * 0.5;
    Some((
        (cursor.x - origin_x).floor() as i32,
        (cursor.y - origin_y).floor() as i32,
    ))
}

fn resource_id_matches_search(resource_id: &str, search_term: &str) -> bool {
    let (namespace, path) = resource_id
        .split_once(':')
        .unwrap_or(("minecraft", resource_id));
    match search_term.split_once(':') {
        Some((namespace_search, path_search)) => {
            namespace.to_lowercase().contains(namespace_search.trim())
                && path.to_lowercase().contains(path_search.trim())
        }
        None => path.to_lowercase().contains(search_term),
    }
}

fn rect_contains(x: i32, y: i32, width: i32, height: i32, px: i32, py: i32) -> bool {
    px >= x && px < x + width && py >= y && py < y + height
}

fn key_code_is_numeric(code: KeyCode) -> bool {
    matches!(
        code,
        KeyCode::Digit0
            | KeyCode::Digit1
            | KeyCode::Digit2
            | KeyCode::Digit3
            | KeyCode::Digit4
            | KeyCode::Digit5
            | KeyCode::Digit6
            | KeyCode::Digit7
            | KeyCode::Digit8
            | KeyCode::Digit9
            | KeyCode::Numpad0
            | KeyCode::Numpad1
            | KeyCode::Numpad2
            | KeyCode::Numpad3
            | KeyCode::Numpad4
            | KeyCode::Numpad5
            | KeyCode::Numpad6
            | KeyCode::Numpad7
            | KeyCode::Numpad8
            | KeyCode::Numpad9
    )
}

fn item_stack_is_empty(item: &ItemStackSummary) -> bool {
    item.item_id.is_none() || item.count <= 0
}

#[cfg(test)]
#[path = "creative_tests.rs"]
mod tests;
