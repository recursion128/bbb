use crate::control::NetCounters;
use bbb_client_net::NetCommand;
use bbb_client_world::WorldStore;
#[cfg(test)]
use bbb_protocol::packets::SelectBundleItem;
use bbb_protocol::packets::{ContainerInput, DataComponentPatchSummary, ItemStackSummary};
use tokio::sync::mpsc;
use winit::event::MouseScrollDelta;

use super::{
    commands::{reserve_net_command_permits, send_reserved_select_bundle_item_command},
    ClientInputState,
};

const BUNDLES_ITEM_TAG: &str = "minecraft:bundles";

pub(crate) fn select_bundle_item(
    counters: &mut NetCounters,
    world: &mut WorldStore,
    net_commands: &Option<mpsc::Sender<NetCommand>>,
    slot_id: i32,
    selected_item_index: i32,
) -> bool {
    if selected_item_index < -1 {
        return false;
    }
    let Ok(mut permits) = reserve_net_command_permits(net_commands, 1) else {
        return false;
    };
    if !world.apply_local_select_bundle_item(slot_id, selected_item_index) {
        return false;
    }
    send_reserved_select_bundle_item_command(
        counters,
        permits.as_mut().and_then(Iterator::next),
        slot_id,
        selected_item_index,
    );
    true
}

pub(crate) fn handle_bundle_slot_mouse_scroll(
    input: &mut ClientInputState,
    world: &mut WorldStore,
    counters: &mut NetCounters,
    net_commands: &Option<mpsc::Sender<NetCommand>>,
    slot_id: i32,
    delta: MouseScrollDelta,
) -> bool {
    if !input.focused {
        return false;
    }
    if bundle_slot_shown_item_count(world, slot_id).is_none_or(|count| count == 0) {
        return false;
    }
    if let Some(wheel) = bundle_wheel_steps_from_scroll(input, delta) {
        select_bundle_item_from_scroll(counters, world, net_commands, slot_id, wheel);
    }
    true
}

pub(crate) fn handle_bundle_slot_hover_end(
    world: &mut WorldStore,
    counters: &mut NetCounters,
    net_commands: &Option<mpsc::Sender<NetCommand>>,
    slot_id: i32,
) -> bool {
    if !bundle_slot_matches_tag(world, slot_id) {
        return false;
    }
    select_bundle_item(counters, world, net_commands, slot_id, -1)
}

pub(crate) fn bundle_slot_click_needs_unselect(
    world: &WorldStore,
    slot_id: i32,
    input: ContainerInput,
) -> bool {
    matches!(input, ContainerInput::QuickMove | ContainerInput::Swap)
        && bundle_slot_matches_tag(world, slot_id)
}

pub(crate) fn apply_bundle_slot_click_with_permit(
    world: &mut WorldStore,
    counters: &mut NetCounters,
    permit: Option<mpsc::Permit<'_, NetCommand>>,
    slot_id: i32,
    input: ContainerInput,
) -> bool {
    if !matches!(input, ContainerInput::QuickMove | ContainerInput::Swap) {
        return false;
    }
    if !bundle_slot_matches_tag(world, slot_id) {
        return false;
    }
    if !world.apply_local_select_bundle_item(slot_id, -1) {
        return false;
    }
    send_reserved_select_bundle_item_command(counters, permit, slot_id, -1);
    true
}

#[cfg(test)]
pub(crate) fn handle_bundle_slot_click(
    world: &mut WorldStore,
    counters: &mut NetCounters,
    net_commands: &Option<mpsc::Sender<NetCommand>>,
    slot_id: i32,
    input: ContainerInput,
) -> bool {
    if !matches!(input, ContainerInput::QuickMove | ContainerInput::Swap) {
        return false;
    }
    if !bundle_slot_matches_tag(world, slot_id) {
        return false;
    }
    select_bundle_item(counters, world, net_commands, slot_id, -1)
}

fn select_bundle_item_from_scroll(
    counters: &mut NetCounters,
    world: &mut WorldStore,
    net_commands: &Option<mpsc::Sender<NetCommand>>,
    slot_id: i32,
    wheel: i32,
) -> bool {
    let Some((selected_item_index, shown_item_count)) =
        bundle_slot_selection(world, slot_id).filter(|(_, count)| *count > 0)
    else {
        return false;
    };
    let Some(updated_selected_item_index) =
        bundle_item_index_for_scroll(wheel, selected_item_index, shown_item_count)
    else {
        return false;
    };
    if updated_selected_item_index == selected_item_index {
        return false;
    }
    select_bundle_item(
        counters,
        world,
        net_commands,
        slot_id,
        updated_selected_item_index,
    )
}

fn bundle_slot_shown_item_count(world: &WorldStore, slot_id: i32) -> Option<usize> {
    bundle_slot_selection(world, slot_id).map(|(_, shown_item_count)| shown_item_count)
}

fn bundle_slot_matches_tag(world: &WorldStore, slot_id: i32) -> bool {
    bundle_slot_item_and_selection(world, slot_id)
        .is_some_and(|(item, _)| item_matches_bundles_tag(world, item))
}

fn bundle_slot_selection(world: &WorldStore, slot_id: i32) -> Option<(i32, usize)> {
    let (item, selected_item_index) = bundle_slot_item_and_selection(world, slot_id)?;
    if !item_matches_bundles_tag(world, item) {
        return None;
    }
    bundle_item_selection(&item.component_patch, selected_item_index)
}

fn bundle_slot_item_and_selection(
    world: &WorldStore,
    slot_id: i32,
) -> Option<(&ItemStackSummary, i32)> {
    if let Some(container) = world.inventory().open_container.as_ref().or_else(|| {
        world
            .local_inventory_is_open()
            .then_some(&world.inventory().inventory_menu)
    }) {
        let slot_id = i16::try_from(slot_id).ok()?;
        let slot = world.inventory().container_slot(container, slot_id)?;
        return Some((slot.item, slot.local_selected_bundle_item_index));
    }

    let slot = world.inventory().player_slot(slot_id)?;
    Some((&slot.item, slot.local_selected_bundle_item_index))
}

/// Mirrors Vanilla `BundleMouseActions.matches` (`BundleMouseActions.java:24-26`):
/// consult the synchronized `#minecraft:bundles` item tag once item tags are present.
fn item_matches_bundles_tag(world: &WorldStore, item: &ItemStackSummary) -> bool {
    if item.count <= 0 {
        return false;
    }
    let Some(item_id) = item.item_id else {
        return false;
    };
    if world.registry_tags("minecraft:item").is_some() {
        world.registry_holder_is_in_tag("minecraft:item", BUNDLES_ITEM_TAG, item_id)
    } else {
        item.component_patch.explicit_bundle_contents().is_some()
    }
}

fn bundle_item_selection(
    patch: &DataComponentPatchSummary,
    selected_item_index: i32,
) -> Option<(i32, usize)> {
    let item_count = patch.explicit_bundle_contents()?.len();
    Some((
        selected_item_index,
        bundle_number_of_items_to_show(item_count),
    ))
}

fn bundle_number_of_items_to_show(item_count: usize) -> usize {
    let available_items_to_show = if item_count > 12 { 11 } else { 12 };
    let items_on_non_full_row = item_count % 4;
    let empty_space_on_non_full_row = if items_on_non_full_row == 0 {
        0
    } else {
        4 - items_on_non_full_row
    };
    item_count.min(available_items_to_show - empty_space_on_non_full_row)
}

fn bundle_item_index_for_scroll(
    wheel: i32,
    current_selected: i32,
    item_count: usize,
) -> Option<i32> {
    if item_count == 0 {
        return None;
    }
    let step = wheel.signum();
    if step == 0 {
        return None;
    }

    let limit = i32::try_from(item_count).ok()?;
    let mut selected = (current_selected - step).max(-1);
    while selected < 0 {
        selected += limit;
    }
    while selected >= limit {
        selected -= limit;
    }
    Some(selected)
}

fn bundle_wheel_steps_from_scroll(
    input: &mut ClientInputState,
    delta: MouseScrollDelta,
) -> Option<i32> {
    let (x, y) = crate::input::scroll_delta_lines(delta);

    if input.bundle_scroll_accumulated_x != 0.0
        && scroll_signum(x) != scroll_signum(input.bundle_scroll_accumulated_x)
    {
        input.bundle_scroll_accumulated_x = 0.0;
    }
    if input.bundle_scroll_accumulated_y != 0.0
        && scroll_signum(y) != scroll_signum(input.bundle_scroll_accumulated_y)
    {
        input.bundle_scroll_accumulated_y = 0.0;
    }

    input.bundle_scroll_accumulated_x += x;
    input.bundle_scroll_accumulated_y += y;
    let wheel_x = input.bundle_scroll_accumulated_x as i32;
    let wheel_y = input.bundle_scroll_accumulated_y as i32;
    if wheel_x == 0 && wheel_y == 0 {
        return None;
    }

    input.bundle_scroll_accumulated_x -= f64::from(wheel_x);
    input.bundle_scroll_accumulated_y -= f64::from(wheel_y);
    let wheel = if wheel_y == 0 { -wheel_x } else { wheel_y };
    (wheel != 0).then_some(wheel)
}

fn scroll_signum(value: f64) -> f64 {
    if value > 0.0 {
        1.0
    } else if value < 0.0 {
        -1.0
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bbb_protocol::menu_types::VANILLA_MENU_TYPE_GENERIC_9X3_ID;
    use bbb_protocol::packets::{
        ContainerSetContent, DataComponentPatchSummary, ItemStackSummary, OpenScreen,
        SetPlayerInventory,
    };

    #[test]
    fn bundle_number_of_items_to_show_matches_vanilla_grid() {
        assert_eq!(bundle_number_of_items_to_show(0), 0);
        assert_eq!(bundle_number_of_items_to_show(1), 1);
        assert_eq!(bundle_number_of_items_to_show(4), 4);
        assert_eq!(bundle_number_of_items_to_show(10), 10);
        assert_eq!(bundle_number_of_items_to_show(11), 11);
        assert_eq!(bundle_number_of_items_to_show(12), 12);
        assert_eq!(bundle_number_of_items_to_show(13), 8);
        assert_eq!(bundle_number_of_items_to_show(14), 9);
        assert_eq!(bundle_number_of_items_to_show(15), 10);
        assert_eq!(bundle_number_of_items_to_show(16), 11);
        assert_eq!(bundle_number_of_items_to_show(17), 8);
    }

    #[test]
    fn bundle_item_index_for_scroll_matches_vanilla_selection_wrap() {
        assert_eq!(bundle_item_index_for_scroll(-1, -1, 3), Some(0));
        assert_eq!(bundle_item_index_for_scroll(1, -1, 3), Some(2));
        assert_eq!(bundle_item_index_for_scroll(1, 0, 3), Some(2));
        assert_eq!(bundle_item_index_for_scroll(-1, 2, 3), Some(0));
        assert_eq!(bundle_item_index_for_scroll(2, 1, 3), Some(0));
        assert_eq!(bundle_item_index_for_scroll(-3, 1, 10), Some(2));
        assert_eq!(bundle_item_index_for_scroll(3, 1, 10), Some(0));
        assert_eq!(bundle_item_index_for_scroll(0, 1, 3), None);
        assert_eq!(bundle_item_index_for_scroll(1, 0, 0), None);
    }

    #[test]
    fn select_bundle_item_from_scroll_updates_world_and_queues_command() {
        let (tx, mut rx) = mpsc::channel(2);
        let commands = Some(tx);
        let mut counters = NetCounters::default();
        let mut world = WorldStore::new();
        world.apply_set_player_inventory(SetPlayerInventory {
            slot: 4,
            item: bundle_stack(42, 1, 3),
        });

        assert!(select_bundle_item_from_scroll(
            &mut counters,
            &mut world,
            &commands,
            4,
            -1,
        ));
        assert_eq!(player_slot_selection(&world, 4), Some(0));
        assert_eq!(
            rx.try_recv().unwrap(),
            NetCommand::SelectBundleItem(SelectBundleItem {
                slot_id: 4,
                selected_item_index: 0,
            })
        );

        assert!(select_bundle_item_from_scroll(
            &mut counters,
            &mut world,
            &commands,
            4,
            1,
        ));
        assert_eq!(player_slot_selection(&world, 4), Some(2));
        assert_eq!(counters.select_bundle_item_commands_queued, 2);
        assert_eq!(
            rx.try_recv().unwrap(),
            NetCommand::SelectBundleItem(SelectBundleItem {
                slot_id: 4,
                selected_item_index: 2,
            })
        );
    }

    #[test]
    fn select_bundle_item_from_scroll_uses_shown_item_count_not_total_contents() {
        let (tx, mut rx) = mpsc::channel(1);
        let commands = Some(tx);
        let mut counters = NetCounters::default();
        let mut world = WorldStore::new();
        world.apply_set_player_inventory(SetPlayerInventory {
            slot: 4,
            item: bundle_stack(42, 1, 13),
        });

        assert!(select_bundle_item_from_scroll(
            &mut counters,
            &mut world,
            &commands,
            4,
            1,
        ));

        assert_eq!(player_slot_selection(&world, 4), Some(7));
        assert_eq!(
            rx.try_recv().unwrap(),
            NetCommand::SelectBundleItem(SelectBundleItem {
                slot_id: 4,
                selected_item_index: 7,
            })
        );
    }

    #[test]
    fn select_bundle_item_from_scroll_uses_open_container_slot_when_present() {
        let (tx, mut rx) = mpsc::channel(1);
        let commands = Some(tx);
        let mut counters = NetCounters::default();
        let mut world = WorldStore::new();
        world.apply_set_player_inventory(SetPlayerInventory {
            slot: 1,
            item: bundle_stack(42, 1, 3),
        });
        world.apply_open_screen(OpenScreen {
            container_id: 7,
            menu_type_id: VANILLA_MENU_TYPE_GENERIC_9X3_ID,
            title: bbb_protocol::RichTextComponent::plain("Chest"),
        });
        world.apply_container_set_content(ContainerSetContent {
            container_id: 7,
            state_id: 1,
            items: vec![item_stack(1, 1), bundle_stack(43, 1, 2)],
            carried_item: ItemStackSummary::empty(),
        });

        assert!(select_bundle_item_from_scroll(
            &mut counters,
            &mut world,
            &commands,
            1,
            1,
        ));

        assert_eq!(player_slot_selection(&world, 1), Some(-1));
        assert_eq!(container_slot_selection(&world, 1), Some(1));
        assert_eq!(
            rx.try_recv().unwrap(),
            NetCommand::SelectBundleItem(SelectBundleItem {
                slot_id: 1,
                selected_item_index: 1,
            })
        );
    }

    #[test]
    fn select_bundle_item_from_scroll_ignores_empty_non_bundle_and_single_noop() {
        let (tx, mut rx) = mpsc::channel(1);
        let commands = Some(tx);
        let mut counters = NetCounters::default();
        let mut world = WorldStore::new();
        world.apply_set_player_inventory(SetPlayerInventory {
            slot: 4,
            item: item_stack(42, 1),
        });
        assert!(!select_bundle_item_from_scroll(
            &mut counters,
            &mut world,
            &commands,
            4,
            1,
        ));

        world.apply_set_player_inventory(SetPlayerInventory {
            slot: 4,
            item: bundle_stack(43, 1, 1),
        });
        assert!(select_bundle_item(
            &mut counters,
            &mut world,
            &commands,
            4,
            0,
        ));
        assert_eq!(
            rx.try_recv().unwrap(),
            NetCommand::SelectBundleItem(SelectBundleItem {
                slot_id: 4,
                selected_item_index: 0,
            })
        );
        assert!(!select_bundle_item_from_scroll(
            &mut counters,
            &mut world,
            &commands,
            4,
            1,
        ));

        assert_eq!(counters.select_bundle_item_commands_queued, 1);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn bundle_slot_mouse_scroll_consumes_fractional_scroll_before_selecting() {
        let (tx, mut rx) = mpsc::channel(1);
        let commands = Some(tx);
        let mut input = ClientInputState::new(true);
        let mut world = WorldStore::new();
        world.apply_set_player_inventory(SetPlayerInventory {
            slot: 4,
            item: bundle_stack(42, 1, 3),
        });
        let mut counters = NetCounters::default();

        assert!(handle_bundle_slot_mouse_scroll(
            &mut input,
            &mut world,
            &mut counters,
            &commands,
            4,
            MouseScrollDelta::LineDelta(0.0, 0.5),
        ));
        assert_eq!(player_slot_selection(&world, 4), Some(-1));
        assert!(rx.try_recv().is_err());

        assert!(handle_bundle_slot_mouse_scroll(
            &mut input,
            &mut world,
            &mut counters,
            &commands,
            4,
            MouseScrollDelta::LineDelta(0.0, 0.5),
        ));
        assert_eq!(player_slot_selection(&world, 4), Some(2));
        assert_eq!(counters.select_bundle_item_commands_queued, 1);
        assert_eq!(
            rx.try_recv().unwrap(),
            NetCommand::SelectBundleItem(SelectBundleItem {
                slot_id: 4,
                selected_item_index: 2,
            })
        );
    }

    #[test]
    fn bundle_slot_mouse_scroll_uses_vertical_before_horizontal() {
        let (tx, mut rx) = mpsc::channel(1);
        let commands = Some(tx);
        let mut input = ClientInputState::new(true);
        let mut world = WorldStore::new();
        world.apply_set_player_inventory(SetPlayerInventory {
            slot: 4,
            item: bundle_stack(42, 1, 3),
        });
        let mut counters = NetCounters::default();

        assert!(handle_bundle_slot_mouse_scroll(
            &mut input,
            &mut world,
            &mut counters,
            &commands,
            4,
            MouseScrollDelta::LineDelta(-1.0, -1.0),
        ));

        assert_eq!(player_slot_selection(&world, 4), Some(0));
        assert_eq!(
            rx.try_recv().unwrap(),
            NetCommand::SelectBundleItem(SelectBundleItem {
                slot_id: 4,
                selected_item_index: 0,
            })
        );
    }

    #[test]
    fn bundle_slot_mouse_scroll_negates_horizontal_wheel() {
        let (tx, mut rx) = mpsc::channel(1);
        let commands = Some(tx);
        let mut input = ClientInputState::new(true);
        let mut world = WorldStore::new();
        world.apply_set_player_inventory(SetPlayerInventory {
            slot: 4,
            item: bundle_stack(42, 1, 3),
        });
        let mut counters = NetCounters::default();

        assert!(handle_bundle_slot_mouse_scroll(
            &mut input,
            &mut world,
            &mut counters,
            &commands,
            4,
            MouseScrollDelta::LineDelta(1.0, 0.0),
        ));

        assert_eq!(player_slot_selection(&world, 4), Some(0));
        assert_eq!(
            rx.try_recv().unwrap(),
            NetCommand::SelectBundleItem(SelectBundleItem {
                slot_id: 4,
                selected_item_index: 0,
            })
        );
    }

    #[test]
    fn bundle_slot_hover_end_and_quick_move_click_unselect() {
        let (tx, mut rx) = mpsc::channel(2);
        let commands = Some(tx);
        let mut world = WorldStore::new();
        world.apply_set_player_inventory(SetPlayerInventory {
            slot: 4,
            item: bundle_stack(42, 1, 3),
        });
        let mut counters = NetCounters::default();

        assert!(select_bundle_item(
            &mut counters,
            &mut world,
            &commands,
            4,
            1,
        ));
        assert_eq!(
            rx.try_recv().unwrap(),
            NetCommand::SelectBundleItem(SelectBundleItem {
                slot_id: 4,
                selected_item_index: 1,
            })
        );

        assert!(handle_bundle_slot_hover_end(
            &mut world,
            &mut counters,
            &commands,
            4,
        ));
        assert_eq!(player_slot_selection(&world, 4), Some(-1));
        assert_eq!(
            rx.try_recv().unwrap(),
            NetCommand::SelectBundleItem(SelectBundleItem {
                slot_id: 4,
                selected_item_index: -1,
            })
        );

        assert!(select_bundle_item(
            &mut counters,
            &mut world,
            &commands,
            4,
            2,
        ));
        assert_eq!(
            rx.try_recv().unwrap(),
            NetCommand::SelectBundleItem(SelectBundleItem {
                slot_id: 4,
                selected_item_index: 2,
            })
        );
        assert!(!handle_bundle_slot_click(
            &mut world,
            &mut counters,
            &commands,
            4,
            ContainerInput::Pickup,
        ));
        assert!(handle_bundle_slot_click(
            &mut world,
            &mut counters,
            &commands,
            4,
            ContainerInput::QuickMove,
        ));
        assert_eq!(player_slot_selection(&world, 4), Some(-1));
        assert_eq!(counters.select_bundle_item_commands_queued, 4);
        assert_eq!(
            rx.try_recv().unwrap(),
            NetCommand::SelectBundleItem(SelectBundleItem {
                slot_id: 4,
                selected_item_index: -1,
            })
        );
    }

    #[test]
    fn bundle_slot_mouse_scroll_ignores_empty_or_unfocused_slots() {
        let (tx, mut rx) = mpsc::channel(1);
        let commands = Some(tx);
        let mut input = ClientInputState::new(true);
        let mut world = WorldStore::new();
        world.apply_set_player_inventory(SetPlayerInventory {
            slot: 4,
            item: item_stack(42, 1),
        });
        let mut counters = NetCounters::default();

        assert!(!handle_bundle_slot_mouse_scroll(
            &mut input,
            &mut world,
            &mut counters,
            &commands,
            4,
            MouseScrollDelta::LineDelta(0.0, 1.0),
        ));

        world.apply_set_player_inventory(SetPlayerInventory {
            slot: 4,
            item: bundle_stack(43, 1, 0),
        });
        assert!(!handle_bundle_slot_mouse_scroll(
            &mut input,
            &mut world,
            &mut counters,
            &commands,
            4,
            MouseScrollDelta::LineDelta(0.0, 1.0),
        ));

        input.focused = false;
        world.apply_set_player_inventory(SetPlayerInventory {
            slot: 4,
            item: bundle_stack(44, 1, 3),
        });
        assert!(!handle_bundle_slot_mouse_scroll(
            &mut input,
            &mut world,
            &mut counters,
            &commands,
            4,
            MouseScrollDelta::LineDelta(0.0, 1.0),
        ));

        assert_eq!(counters.select_bundle_item_commands_queued, 0);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn bundle_mouse_actions_respect_live_bundles_item_tag() {
        let (tx, mut rx) = mpsc::channel(4);
        let commands = Some(tx);
        let mut input = ClientInputState::new(true);
        let mut world = WorldStore::new();
        world.apply_set_player_inventory(SetPlayerInventory {
            slot: 4,
            item: bundle_stack(42, 1, 3),
        });
        world.apply_update_tags(bbb_protocol::packets::UpdateTags {
            registries: vec![bbb_protocol::packets::RegistryTags {
                registry: "minecraft:item".to_string(),
                tags: vec![bbb_protocol::packets::TagNetworkPayload {
                    tag: "minecraft:bundles".to_string(),
                    entries: vec![99],
                }],
            }],
        });
        let mut counters = NetCounters::default();

        // Removed from `#minecraft:bundles`: scroll, hover-end, and click must not fire.
        assert!(!handle_bundle_slot_mouse_scroll(
            &mut input,
            &mut world,
            &mut counters,
            &commands,
            4,
            MouseScrollDelta::LineDelta(0.0, 1.0),
        ));
        assert!(!handle_bundle_slot_hover_end(
            &mut world,
            &mut counters,
            &commands,
            4,
        ));
        assert!(!handle_bundle_slot_click(
            &mut world,
            &mut counters,
            &commands,
            4,
            ContainerInput::QuickMove,
        ));
        assert_eq!(counters.select_bundle_item_commands_queued, 0);
        assert!(rx.try_recv().is_err());

        // Restored to `#minecraft:bundles`: scrolling now selects and queues a packet.
        world.apply_update_tags(bbb_protocol::packets::UpdateTags {
            registries: vec![bbb_protocol::packets::RegistryTags {
                registry: "minecraft:item".to_string(),
                tags: vec![bbb_protocol::packets::TagNetworkPayload {
                    tag: "minecraft:bundles".to_string(),
                    entries: vec![42],
                }],
            }],
        });
        assert!(handle_bundle_slot_mouse_scroll(
            &mut input,
            &mut world,
            &mut counters,
            &commands,
            4,
            MouseScrollDelta::LineDelta(0.0, -1.0),
        ));
        assert_eq!(player_slot_selection(&world, 4), Some(0));
        assert_eq!(counters.select_bundle_item_commands_queued, 1);
    }

    fn item_stack(item_id: i32, count: i32) -> ItemStackSummary {
        ItemStackSummary {
            item_id: Some(item_id),
            count,
            component_patch: DataComponentPatchSummary::default().into(),
        }
    }

    fn bundle_stack(item_id: i32, count: i32, contents_count: usize) -> ItemStackSummary {
        let mut stack = item_stack(item_id, count);
        stack.component_patch.added_type_ids.push(
            bbb_protocol::data_component_types::VANILLA_DATA_COMPONENT_BUNDLE_CONTENTS_TYPE_ID,
        );
        stack.component_patch.bundle_contents_items = (0..contents_count)
            .map(|_| bbb_protocol::packets::ItemStackTemplateSummary {
                item_id: bbb_protocol::item_types::VANILLA_ITEM_STONE_ID,
                count: 1,
                component_patch: Default::default(),
            })
            .collect();
        stack
    }

    fn player_slot_selection(world: &WorldStore, slot_id: i32) -> Option<i32> {
        world
            .inventory()
            .player_slots
            .iter()
            .find(|slot| slot.slot == slot_id)
            .map(|slot| slot.local_selected_bundle_item_index)
    }

    fn container_slot_selection(world: &WorldStore, slot_id: i16) -> Option<i32> {
        world
            .inventory()
            .container_slot(world.inventory().open_container.as_ref()?, slot_id)
            .map(|slot| slot.local_selected_bundle_item_index)
    }
}
