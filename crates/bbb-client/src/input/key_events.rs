//! Keyboard bookkeeping and gameplay actions below native screen dispatch.

use super::death_screen::DeathScreenPlatformRequest;
use super::disconnected_screen::DisconnectedScreenPlatformRequest;
use super::game_event_screen::GameEventScreenPlatformRequest;
use super::social::SocialInteractionsPlatformRequest;
use super::*;
use crate::narrator_runtime::{ScreenNarrationInput, ScreenNarrationTarget};
use crate::runtime::handle_dialog_key_input_with_modifiers_for_surface_and_measurer;
use crate::simulation::effects::{PlatformEffect, PlatformEffects};

pub(crate) fn capture_cursor(captured: &mut bool, requested: bool, platform: &mut PlatformEffects) {
    if *captured != requested {
        *captured = requested;
        platform.submit(PlatformEffect::SetCursorCapture(requested));
    }
}

fn record_key_input(input: &mut ClientInputState, code: KeyCode, pressed: bool) {
    input.note_key_input_type(code);
    input.set_key_down(code, pressed);
    input.set_shift_key(code, pressed);
    input.set_control_key(code, pressed);
}

fn record_physical_binding_input(
    input: &mut ClientInputState,
    bound: ResolvedBinding,
    pressed: bool,
) {
    match bound {
        ResolvedBinding::Key(code) => record_key_input(input, code, pressed),
        ResolvedBinding::Scancode(code) => input.set_scancode_down(code, pressed),
        ResolvedBinding::Mouse(_) | ResolvedBinding::Unbound => {}
    }
}

fn hotbar_slot_for_resolved_binding(bindings: &KeyBindings, bound: ResolvedBinding) -> Option<u8> {
    if bound == ResolvedBinding::Unbound {
        return None;
    }
    HOTBAR_BINDING_NAMES
        .iter()
        .position(|name| bindings.resolved(name) == bound)
        .map(|slot| slot as u8)
}

fn handle_player_status_binding(
    input: &ClientInputState,
    counters: &mut NetCounters,
    world: &mut WorldStore,
    net_commands: &Option<mpsc::Sender<NetCommand>>,
    bound: ResolvedBinding,
    pressed: bool,
) -> bool {
    if !pressed {
        return false;
    }
    if world.local_player_is_dead() {
        if matches!(
            bound,
            ResolvedBinding::Key(KeyCode::Enter | KeyCode::Space)
        ) {
            queue_perform_respawn_command(counters, net_commands);
        }
        return true;
    }

    if world.local_player_is_sleeping() {
        if matches!(
            bound,
            ResolvedBinding::Key(KeyCode::Escape | KeyCode::Enter | KeyCode::Space)
        ) {
            queue_player_command_action(
                counters,
                world,
                net_commands,
                PlayerCommandAction::StopSleeping,
                0,
            );
            return true;
        }
        // Vanilla `InBedChatScreen` allows opening chat/command while sleeping.
        if input.binding_matches_resolved("key.chat", bound)
            || input.binding_matches_resolved("key.command", bound)
        {
            return false;
        }
        return true;
    }
    false
}

fn handle_player_status_key(
    input: &ClientInputState,
    counters: &mut NetCounters,
    world: &mut WorldStore,
    net_commands: &Option<mpsc::Sender<NetCommand>>,
    code: KeyCode,
    pressed: bool,
) -> bool {
    handle_player_status_binding(
        input,
        counters,
        world,
        net_commands,
        ResolvedBinding::Key(code),
        pressed,
    )
}

/// Vanilla `Minecraft.getQuickActionsDialog` (`Minecraft.java:2036-2045`):
/// resolves `#minecraft:quick_actions` from `minecraft:dialog`, opening the
/// sole entry directly or `minecraft:quick_actions` when multiple exist.
fn resolve_quick_actions_dialog(world: &WorldStore) -> Option<bbb_client_world::DialogState> {
    const DIALOG_REGISTRY: &str = "minecraft:dialog";
    const QUICK_ACTIONS_ID: &str = "minecraft:quick_actions";
    let holder_ids = world.registry_holder_ids_for_tag(DIALOG_REGISTRY, QUICK_ACTIONS_ID)?;
    if holder_ids.is_empty() {
        return None;
    }
    let (registry_id, resource_id) = if holder_ids.len() == 1 {
        let holder_id = holder_ids[0];
        let resource_id = world
            .registry_resource_id_by_holder_id(DIALOG_REGISTRY, holder_id)
            .map(str::to_string);
        (Some(holder_id), resource_id)
    } else {
        let holder_id =
            world.registry_holder_id_by_resource_id(DIALOG_REGISTRY, QUICK_ACTIONS_ID)?;
        (Some(holder_id), Some(QUICK_ACTIONS_ID.to_string()))
    };
    world.resolve_dialog_state(&bbb_client_world::DialogState {
        holder_kind: "reference".to_string(),
        registry_id,
        resource_id,
        dialog: None,
        resolution_error: None,
        data: None,
        semantic_error: None,
    })
}

#[allow(clippy::too_many_arguments)]
fn handle_inventory_screen_key(
    input: &mut ClientInputState,
    counters: &mut NetCounters,
    world: &mut WorldStore,
    net_commands: &Option<mpsc::Sender<NetCommand>>,
    item_runtime: Option<&NativeItemRuntime>,
    code: KeyCode,
    pressed: bool,
    just_pressed: bool,
    surface_size: PhysicalSize<u32>,
    mut clipboard: Option<&mut dyn DebugClipboard>,
) {
    if handle_player_status_key(input, counters, world, net_commands, code, pressed) {
        return;
    }

    if just_pressed {
        if matches!(code, KeyCode::Escape)
            && input.screen.container().is_some()
            && maybe_close_narrow_recipe_book(input, world, counters, net_commands, surface_size)
        {
            return;
        }
        if matches!(code, KeyCode::Escape)
            && queue_container_close_command(counters, world, net_commands)
        {
            input.apply_screen_requests(world, counters, net_commands);
            return;
        }
        if input.binding_matches("key.inventory", code)
            && !anvil_rename_entry_consumes_key(world, code)
            && !recipe_book_search_entry_consumes_key(input, world, code)
            && !creative_inventory_search_entry_consumes_key(input, world, code)
            && queue_container_close_command(counters, world, net_commands)
        {
            input.apply_screen_requests(world, counters, net_commands);
            return;
        }
    }
    // Vanilla routes every open-screen hotbar key through
    // AbstractContainerScreen.checkHotbarKeyPressed. In particular, the
    // creative C/X activators do not reach handleHotbarLoadOrSave while
    // CreativeModeInventoryScreen is open; the hovered-slot swap wins.
    if pressed {
        handle_inventory_key_input_with_clipboard(
            input,
            world,
            counters,
            net_commands,
            item_runtime,
            code,
            &mut clipboard,
        );
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_gameplay_mouse_input_with_item_runtime(
    input: &mut ClientInputState,
    counters: &mut NetCounters,
    world: &mut WorldStore,
    net_commands: &Option<mpsc::Sender<NetCommand>>,
    item_runtime: Option<&NativeItemRuntime>,
    button: MouseButton,
    state: ElementState,
    text_measurer: &impl CommandSuggestionTextMeasurer,
    first_person_hand_presentation: &mut crate::item_models::FirstPersonHandPresentation,
    entity_partial_tick: f32,
    level_random: &mut bbb_client_world::LevelEventSoundRandomState,
    audio_events: &mut Option<&mut dyn crate::audio_runtime::AudioEventSink>,
) {
    if !input.focused
        || input.sign_editor_is_open()
        || input.death_screen().is_some()
        || input.game_event_screen_runtime().is_some()
        || input.screen.book().is_some()
        || input.advancements_screen_is_open()
        || input.game_rules_screen().is_some()
    {
        return;
    }
    let pressed = state == ElementState::Pressed;
    let just_pressed = pressed;
    input.set_mouse_button_down(button, pressed);
    let bound = ResolvedBinding::from_mouse_button(button);
    handle_gameplay_binding(
        input,
        counters,
        world,
        net_commands,
        item_runtime,
        bound,
        pressed,
        just_pressed,
        text_measurer,
        first_person_hand_presentation,
        entity_partial_tick,
        level_random,
        audio_events,
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn dispatch_gameplay_mouse_input(
    input: &mut ClientInputState,
    counters: &mut NetCounters,
    world: &mut WorldStore,
    net_commands: &Option<mpsc::Sender<NetCommand>>,
    item_runtime: Option<&NativeItemRuntime>,
    button: MouseButton,
    state: ElementState,
    text_measurer: &impl CommandSuggestionTextMeasurer,
    first_person_hand_presentation: &mut crate::item_models::FirstPersonHandPresentation,
    entity_partial_tick: f32,
    level_random: &mut bbb_client_world::LevelEventSoundRandomState,
    audio_events: &mut Option<&mut dyn crate::audio_runtime::AudioEventSink>,
    platform: &mut PlatformEffects,
) {
    let pressed = state == ElementState::Pressed;
    handle_gameplay_mouse_input_with_item_runtime(
        input,
        counters,
        world,
        net_commands,
        item_runtime,
        button,
        state,
        text_measurer,
        first_person_hand_presentation,
        entity_partial_tick,
        level_random,
        audio_events,
    );
    if input.chat_entry_is_active() && pressed {
        platform.submit(PlatformEffect::ScreenNarrationInput {
            target: ScreenNarrationTarget::Chat,
            input: ScreenNarrationInput::MouseAction,
        });
    }
    if input.social_interactions_runtime().is_some() && pressed {
        platform.submit(PlatformEffect::ScreenNarrationInput {
            target: ScreenNarrationTarget::SocialInteractions,
            input: ScreenNarrationInput::MouseAction,
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_gameplay_binding(
    input: &mut ClientInputState,
    counters: &mut NetCounters,
    world: &mut WorldStore,
    net_commands: &Option<mpsc::Sender<NetCommand>>,
    item_runtime: Option<&NativeItemRuntime>,
    bound: ResolvedBinding,
    pressed: bool,
    just_pressed: bool,
    text_measurer: &impl CommandSuggestionTextMeasurer,
    first_person_hand_presentation: &mut crate::item_models::FirstPersonHandPresentation,
    entity_partial_tick: f32,
    level_random: &mut bbb_client_world::LevelEventSoundRandomState,
    audio_events: &mut Option<&mut dyn crate::audio_runtime::AudioEventSink>,
) {
    if handle_player_status_binding(input, counters, world, net_commands, bound, pressed) {
        return;
    }

    if pressed {
        if let ResolvedBinding::Key(code) = bound {
            if just_pressed && matches!(code, KeyCode::Escape) {
                input.set_key_down(code, false);
                input.open_debug_pause_screen_with_menu(world, counters, net_commands);
                return;
            }
            if just_pressed {
                input.record_debug_profiler_chart_navigation_key(code);
            }
        }
        if just_pressed && input.binding_matches_resolved("key.toggleGui", bound) {
            input.hide_gui = !input.hide_gui;
            return;
        }
        if just_pressed
            && input.binding_matches_resolved("key.toggleSpectatorShaderEffects", bound)
        {
            input.toggle_camera_post_effect();
            return;
        }
        if just_pressed && input.binding_matches_resolved("key.togglePerspective", bound) {
            input.cycle_camera_type(current_post_effect_id_from_world(world));
            return;
        }
        if let Some(slot) = hotbar_slot_for_resolved_binding(input.key_bindings(), bound) {
            if world.local_player_is_spectator() {
                input.handle_spectator_hotbar_selected(world, counters, net_commands, slot);
                return;
            }
            if handle_creative_hotbar_preset_key(input, world, counters, net_commands, slot) {
                return;
            }
            select_hotbar_slot(counters, world, net_commands, slot);
            return;
        }
        // Vanilla `KeyboardHandler.keyPress` (`KeyboardHandler.java:582-588`) queues
        // clicks on keyboard repeat as well as initial press, and `Minecraft.handleKeybinds`
        // (`Minecraft.java:1981-1985`) consumes every queued `keyDrop` click.
        if input.binding_matches_resolved("key.drop", bound) {
            if world.local_player_is_spectator() {
                return;
            }
            let drop_all = input.control_down();
            let action = if drop_all {
                PlayerActionKind::DropAllItems
            } else {
                PlayerActionKind::DropItem
            };
            let dropped_item = world.drop_local_selected_hotbar_item(drop_all);
            queue_zero_pos_player_action_command(counters, net_commands, action);
            if dropped_item {
                queue_swing_command(world, counters, net_commands, InteractionHand::MainHand);
            }
            return;
        }
        if just_pressed && input.binding_matches_resolved("key.swapOffhand", bound) {
            if world.local_player_is_spectator() {
                return;
            }
            queue_zero_pos_player_action_command(
                counters,
                net_commands,
                PlayerActionKind::SwapItemWithOffhand,
            );
            return;
        }
        if just_pressed && input.binding_matches_resolved("key.inventory", bound) {
            if world
                .local_player_server_controlled_inventory_vehicle_id()
                .is_some()
            {
                queue_player_command_action(
                    counters,
                    world,
                    net_commands,
                    PlayerCommandAction::OpenInventory,
                    0,
                );
            } else {
                world.tutorial_on_open_inventory();
                input.close_screens(counters, net_commands);
                world.open_local_inventory();
                input.apply_screen_requests(world, counters, net_commands);
                input.refresh_creative_visible_items(world, item_runtime);
            }
            return;
        }
        if just_pressed && input.binding_matches_resolved("key.advancements", bound) {
            input.open_advancements_screen(counters, world, net_commands, false);
            return;
        }
        if just_pressed && input.binding_matches_resolved("key.quickActions", bound) {
            if let Some(dialog) = resolve_quick_actions_dialog(world) {
                input.show_dialog(dialog);
            }
            return;
        }
        if just_pressed && input.binding_matches_resolved("key.socialInteractions", bound) {
            input.open_social_interactions_screen(world, counters, net_commands);
            return;
        }
        if just_pressed && input.binding_matches_resolved("key.smoothCamera", bound) {
            // Vanilla `Minecraft.handleKeybinds`: each `key.smoothCamera`
            // click flips the transient `Options.smoothCamera` toggle.
            input.smooth_camera = !input.smooth_camera;
            return;
        }
        let suppress_opening_text =
            matches!(bound, ResolvedBinding::Key(_) | ResolvedBinding::Scancode(_));
        if just_pressed && input.binding_matches_resolved("key.chat", bound) {
            open_chat_entry_with_measurer(
                input,
                world,
                counters,
                net_commands,
                ChatMethod::Message,
                suppress_opening_text,
                text_measurer,
            );
            return;
        }
        if just_pressed && input.binding_matches_resolved("key.command", bound) {
            open_chat_entry_with_measurer(
                input,
                world,
                counters,
                net_commands,
                ChatMethod::Command,
                suppress_opening_text,
                text_measurer,
            );
            input.refresh_chat_command_suggestions(counters, world, net_commands);
            return;
        }
    }

    if !pressed || just_pressed {
        let state = if pressed {
            ElementState::Pressed
        } else {
            ElementState::Released
        };
        mouse::handle_gameplay_bound_input(
            input,
            first_person_hand_presentation,
            world,
            counters,
            net_commands,
            bound,
            state,
            entity_partial_tick,
            level_random,
            audio_events,
        );
    }

    // Vanilla `KeyboardInput.tick` (`KeyboardInput.java:24-32`) reads only the
    // configured movement `KeyMapping`s without hardcoded arrow/right-modifier aliases.
    let before = player_input_from_state(input);
    let mut handled = false;
    if input.binding_matches_resolved("key.forward", bound) {
        input.forward = pressed;
        if pressed && !before.forward {
            maybe_apply_forward_sprint_trigger(input, world);
        }
        handled = true;
    }
    if input.binding_matches_resolved("key.back", bound) {
        input.backward = pressed;
        if pressed {
            input.clear_sprint_trigger();
        }
        handled = true;
    }
    if input.binding_matches_resolved("key.left", bound) {
        input.left = pressed;
        handled = true;
    }
    if input.binding_matches_resolved("key.right", bound) {
        input.right = pressed;
        handled = true;
    }
    if input.binding_matches_resolved("key.jump", bound) {
        input.jump = pressed;
        handled = true;
    }
    if input.binding_matches_resolved("key.sneak", bound) {
        input.sneak = input.toggled_down(input.toggle_crouch, input.sneak, just_pressed, pressed);
        if input.sneak {
            input.clear_sprint_trigger();
        }
        handled = true;
    }
    if input.binding_matches_resolved("key.sprint", bound) {
        input.sprint_key_down = input.toggled_down(
            input.toggle_sprint,
            input.sprint_key_down,
            just_pressed,
            pressed,
        );
        if input.sprint_key_down {
            input.clear_sprint_trigger();
        }
        handled = true;
    }
    if handled {
        let after = player_input_from_state(input);
        if after != before {
            queue_player_input_command(counters, net_commands, after);
            let just_toggled_creative_flight =
                maybe_toggle_creative_flight(input, counters, world, net_commands, before, after);
            if !just_toggled_creative_flight
                && should_queue_start_fall_flying(world, before, after)
                && world.try_start_local_player_fall_flying()
            {
                queue_player_command_action(
                    counters,
                    world,
                    net_commands,
                    PlayerCommandAction::StartFallFlying,
                    0,
                );
            }
        }
    }
}

#[cfg(test)]
pub(crate) fn handle_key_input(
    input: &mut ClientInputState,
    counters: &mut NetCounters,
    world: &mut WorldStore,
    net_commands: &Option<mpsc::Sender<NetCommand>>,
    physical_key: PhysicalKey,
    state: ElementState,
) {
    crate::input::key_events::dispatch_key_input(
        input,
        counters,
        world,
        net_commands,
        None,
        physical_key,
        state,
        PhysicalSize::new(1280, 720),
        &FallbackTextMeasurer,
        None,
        None,
        &mut true,
        &mut crate::simulation::effects::PlatformEffects::default(),
    );
}

fn handle_chat_entry_text(
    input: &mut ClientInputState,
    counters: &mut NetCounters,
    world: &mut WorldStore,
    net_commands: &Option<mpsc::Sender<NetCommand>>,
    text: &str,
    text_measurer: &impl CommandSuggestionTextMeasurer,
) {
    if input.screen.chat_entry().is_none() {
        return;
    }

    let chat_binding = input.key_bindings().resolved("key.chat");
    let command_binding = input.key_bindings().resolved("key.command");
    let suppress_opening_text = input.screen.chat_entry_mut().is_some_and(|entry| {
        if !entry.suppress_open_key_commit {
            return false;
        }
        entry.suppress_open_key_commit = false;
        match &entry.owner {
            CommandEntryKind::Chat(screen) => match screen.method {
                ChatMethod::Message => match chat_binding {
                    ResolvedBinding::Scancode(_) => true,
                    ResolvedBinding::Key(code) => {
                        crate::input::key_code_matches_opening_text(code, text)
                    }
                    ResolvedBinding::Mouse(_) | ResolvedBinding::Unbound => false,
                },
                ChatMethod::Command => {
                    text.is_empty()
                        || match command_binding {
                            ResolvedBinding::Scancode(_) => true,
                            ResolvedBinding::Key(code) => {
                                crate::input::key_code_matches_opening_text(code, text)
                            }
                            ResolvedBinding::Mouse(_) | ResolvedBinding::Unbound => false,
                        }
                }
            },
            CommandEntryKind::CommandBlock(_) | CommandEntryKind::MinecartCommandBlock(_) => false,
        }
    });
    if suppress_opening_text {
        maybe_queue_command_suggestion_request(input, counters, world, net_commands);
        return;
    }
    let layout = input.chat_input_layout(text_measurer);
    let Some(entry) = input.screen.chat_entry_mut() else {
        return;
    };
    let edited = insert_chat_entry_text(entry, text, &layout);
    update_chat_entry_after_text_change(input, counters, world, net_commands, edited);
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn dispatch_key_input(
    input: &mut ClientInputState,
    counters: &mut NetCounters,
    world: &mut WorldStore,
    net_commands: &Option<mpsc::Sender<NetCommand>>,
    item_runtime: Option<&NativeItemRuntime>,
    physical_key: PhysicalKey,
    state: ElementState,
    surface_size: PhysicalSize<u32>,
    text_measurer: &impl CommandSuggestionTextMeasurer,
    clipboard: Option<&mut dyn DebugClipboard>,
    terrain_reload: Option<&mut dyn TerrainReloadRequestSink>,
    cursor_captured: &mut bool,
    platform: &mut PlatformEffects,
) -> bool {
    let mut first_person_hand_presentation =
        crate::item_models::FirstPersonHandPresentation::default();
    let mut level_random = bbb_client_world::LevelEventSoundRandomState::default();
    let mut audio_events = None;
    dispatch_key_input_with_gameplay_effects(
        input,
        counters,
        world,
        net_commands,
        item_runtime,
        physical_key,
        state,
        surface_size,
        text_measurer,
        clipboard,
        terrain_reload,
        cursor_captured,
        platform,
        &mut first_person_hand_presentation,
        1.0,
        &mut level_random,
        &mut audio_events,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn dispatch_key_input_with_gameplay_effects(
    input: &mut ClientInputState,
    counters: &mut NetCounters,
    world: &mut WorldStore,
    net_commands: &Option<mpsc::Sender<NetCommand>>,
    item_runtime: Option<&NativeItemRuntime>,
    physical_key: PhysicalKey,
    state: ElementState,
    surface_size: PhysicalSize<u32>,
    text_measurer: &impl CommandSuggestionTextMeasurer,
    mut clipboard: Option<&mut dyn DebugClipboard>,
    terrain_reload: Option<&mut dyn TerrainReloadRequestSink>,
    cursor_captured: &mut bool,
    platform: &mut PlatformEffects,
    first_person_hand_presentation: &mut crate::item_models::FirstPersonHandPresentation,
    entity_partial_tick: f32,
    level_random: &mut bbb_client_world::LevelEventSoundRandomState,
    audio_events: &mut Option<&mut dyn crate::audio_runtime::AudioEventSink>,
) -> bool {
    input.set_chat_input_surface_size(surface_size);
    let bound = ResolvedBinding::from_physical_key(physical_key);
    if bound == ResolvedBinding::Unbound {
        return false;
    }
    let key_code = match bound {
        ResolvedBinding::Key(code) => Some(code),
        _ => None,
    };
    let pressed = state == ElementState::Pressed;
    let just_pressed = pressed
        && match bound {
            ResolvedBinding::Key(code) => !input.physical_key_down(code),
            ResolvedBinding::Scancode(scancode) => !input.physical_scancode_down(scancode),
            ResolvedBinding::Mouse(_) | ResolvedBinding::Unbound => false,
        };
    if input.handle_global_key_press(physical_key, state) {
        record_physical_binding_input(input, bound, pressed);
        return true;
    }
    match bound {
        ResolvedBinding::Key(code) => input.set_physical_key_down(code, pressed),
        ResolvedBinding::Scancode(scancode) => input.set_physical_scancode_down(scancode, pressed),
        ResolvedBinding::Mouse(_) | ResolvedBinding::Unbound => {}
    }
    let screen_was_open = input.current_screen().is_some();
    macro_rules! narrator_key {
        () => {
            if pressed && key_code == Some(KeyCode::KeyB) {
                input.handle_narrator_hotkey(world);
            }
        };
    }
    let mut terrain_reload = terrain_reload;
    macro_rules! debug_key {
        () => {
            if input.handle_debug_overlay_key_with_clipboard_and_net(
                physical_key,
                state,
                Some(world),
                terrain_reload.take(),
                clipboard
                    .as_mut()
                    .map(|v| &mut **v as &mut dyn DebugClipboard),
                counters,
                net_commands,
            ) {
                if screen_was_open && input.current_screen().is_none() {
                    capture_cursor(cursor_captured, true, platform);
                } else if !screen_was_open && input.current_screen().is_some() {
                    capture_cursor(cursor_captured, false, platform);
                }
                return true;
            }
        };
    }
    match input.current_screen() {
        Some(Screen::CommandConfirmation(_)) => {
            record_physical_binding_input(input, bound, pressed);
            narrator_key!();
            if let Some(code) = key_code {
                input.handle_command_confirmation_key(
                    world,
                    counters,
                    net_commands,
                    code,
                    pressed,
                    text_measurer,
                );
            }
            if pressed {
                platform.submit(PlatformEffect::ScreenNarrationInput {
                    target: ScreenNarrationTarget::CommandConfirmation,
                    input: ScreenNarrationInput::KeyboardAction,
                });
            }
            capture_cursor(
                cursor_captured,
                !input.wants_cursor() && !input.command_entry_is_active(),
                platform,
            );
        }
        Some(Screen::Disconnected(_)) => {
            record_physical_binding_input(input, bound, pressed);
            capture_cursor(cursor_captured, false, platform);
            if let Some(code) = key_code {
                input.handle_disconnected_screen_key(code, state);
            }
            collect_disconnected_screen_platform_effects(input, platform);
            if pressed {
                platform.submit(PlatformEffect::ScreenNarrationInput {
                    target: ScreenNarrationTarget::Disconnected,
                    input: ScreenNarrationInput::KeyboardAction,
                });
            }
        }
        Some(Screen::ServerReconfig(_)) => {
            record_physical_binding_input(input, bound, pressed);
            capture_cursor(cursor_captured, false, platform);
            if let Some(code) = key_code {
                input.handle_server_reconfig_key(code, just_pressed);
            }
        }
        Some(Screen::ChatRestrictions(_)) => {
            record_physical_binding_input(input, bound, pressed);
            narrator_key!();
            capture_cursor(cursor_captured, false, platform);
            if just_pressed
                && matches!(
                    key_code,
                    Some(KeyCode::Escape | KeyCode::Enter | KeyCode::NumpadEnter)
                )
            {
                input.close_chat_restrictions_screen();
            }
            if pressed {
                platform.submit(PlatformEffect::ScreenNarrationInput {
                    target: ScreenNarrationTarget::Chat,
                    input: ScreenNarrationInput::KeyboardAction,
                });
            }
        }
        Some(Screen::Death(_)) => {
            record_physical_binding_input(input, bound, pressed);
            narrator_key!();
            capture_cursor(cursor_captured, false, platform);
            if let Some(code) = key_code {
                input.handle_death_screen_key(counters, net_commands, code, just_pressed);
            }
            collect_death_screen_platform_effects(input, platform);
            platform.submit(PlatformEffect::ScreenNarrationInput {
                target: ScreenNarrationTarget::Death,
                input: ScreenNarrationInput::KeyboardAction,
            });
            if input.death_screen().is_none() {
                capture_cursor(cursor_captured, true, platform);
            }
        }
        Some(Screen::GameEvent(_)) => {
            record_physical_binding_input(input, bound, pressed);
            narrator_key!();
            capture_cursor(cursor_captured, false, platform);
            if let Some(code) = key_code {
                input.handle_game_event_screen_key(
                    counters,
                    net_commands,
                    code,
                    pressed,
                    just_pressed,
                );
            }
            collect_game_event_screen_platform_effects(input, platform);
            platform.submit(PlatformEffect::ScreenNarrationInput {
                target: ScreenNarrationTarget::GameEvent,
                input: ScreenNarrationInput::KeyboardAction,
            });
            if input.game_event_screen_runtime().is_none() {
                capture_cursor(cursor_captured, true, platform);
            }
        }
        Some(Screen::Social(_)) => {
            record_physical_binding_input(input, bound, pressed);
            narrator_key!();
            capture_cursor(cursor_captured, false, platform);
            input.refresh_social_interactions_scroll_bounds(surface_size);
            if let Some(code) = key_code {
                input.handle_social_interactions_key_state(
                    world,
                    code,
                    pressed,
                    just_pressed,
                    &mut clipboard,
                );
            }
            collect_social_interactions_platform_effects(input, platform);
            if pressed {
                platform.submit(PlatformEffect::ScreenNarrationInput {
                    target: ScreenNarrationTarget::SocialInteractions,
                    input: ScreenNarrationInput::KeyboardAction,
                });
            }
        }
        Some(Screen::Pause(_)) => {
            if !pressed {
                record_physical_binding_input(input, bound, false);
            }
            if input.handle_debug_pause_screen_key(world, physical_key, state) {
                if pressed {
                    platform.submit(PlatformEffect::ScreenNarrationInput {
                        target: ScreenNarrationTarget::Pause,
                        input: ScreenNarrationInput::KeyboardAction,
                    });
                }
            } else {
                let handled = input.handle_debug_overlay_key_with_clipboard_and_net(
                    physical_key,
                    state,
                    Some(world),
                    terrain_reload.take(),
                    clipboard.take(),
                    counters,
                    net_commands,
                );
                if screen_was_open && input.current_screen().is_none() {
                    capture_cursor(cursor_captured, true, platform);
                }
                return handled;
            }
        }
        Some(Screen::DebugOptions(_)) => {
            if !pressed {
                record_physical_binding_input(input, bound, false);
            }
            let search_before = input.debug_options_screen_search_text();
            if input.handle_debug_options_screen_key_with_clipboard_and_surface(
                physical_key,
                state,
                clipboard
                    .as_mut()
                    .map(|v| &mut **v as &mut dyn DebugClipboard),
                surface_size,
            ) {
                if pressed {
                    platform.submit(PlatformEffect::ScreenNarrationInput {
                        target: ScreenNarrationTarget::DebugOptions,
                        input: if input.debug_options_screen_search_text() != search_before {
                            ScreenNarrationInput::Immediate
                        } else {
                            ScreenNarrationInput::KeyboardAction
                        },
                    });
                }
                if input.wants_cursor() {
                    capture_cursor(cursor_captured, false, platform);
                }
            } else {
                let handled = input.handle_debug_overlay_key_with_clipboard_and_net(
                    physical_key,
                    state,
                    Some(world),
                    terrain_reload.take(),
                    clipboard.take(),
                    counters,
                    net_commands,
                );
                if screen_was_open && input.current_screen().is_none() {
                    capture_cursor(cursor_captured, true, platform);
                }
                return handled;
            }
        }
        Some(Screen::GameModeSwitcher(_)) => {
            if !pressed {
                record_physical_binding_input(input, bound, false);
            }
            debug_key!();
        }
        Some(
            Screen::Dialog(_)
            | Screen::DialogLink(_)
            | Screen::DialogWarning(_)
            | Screen::DialogWaiting(_),
        ) => {
            debug_key!();
            if !pressed {
                record_physical_binding_input(input, bound, false);
            } else if let Some(code) = key_code {
                input.set_shift_key(code, true);
                input.set_control_key(code, true);
            }
            capture_cursor(cursor_captured, false, platform);
            let shift = input.shift_down();
            let control = if matches!(
                key_code,
                Some(KeyCode::KeyA | KeyCode::KeyC | KeyCode::KeyV | KeyCode::KeyX)
            ) {
                input.text_edit_shortcut_down()
            } else {
                input.text_field_modifiers().word && !input.alt_down()
            };
            handle_dialog_key_input_with_modifiers_for_surface_and_measurer(
                input,
                counters,
                world,
                net_commands,
                clipboard,
                physical_key,
                state,
                shift,
                control,
                surface_size,
                text_measurer.command_suggestion_glyphs(),
            );
            if pressed {
                platform.submit(PlatformEffect::ScreenNarrationInput {
                    target: ScreenNarrationTarget::Dialog,
                    input: ScreenNarrationInput::KeyboardAction,
                });
            }
            if !input.wants_cursor() {
                capture_cursor(cursor_captured, true, platform);
            }
        }
        Some(Screen::GameRules(_)) => {
            debug_key!();
            record_physical_binding_input(input, bound, pressed);
            narrator_key!();
            capture_cursor(cursor_captured, false, platform);
            if let Some(code) = key_code {
                input.handle_game_rules_screen_key(
                    counters,
                    net_commands,
                    code,
                    pressed,
                    surface_size,
                    &mut clipboard,
                );
            }
        }
        Some(Screen::StructureBlock(_)) => {
            debug_key!();
            record_physical_binding_input(input, bound, pressed);
            narrator_key!();
            capture_cursor(cursor_captured, false, platform);
            if let Some(code) = key_code {
                input.handle_structure_block_editor_key(
                    counters,
                    net_commands,
                    code,
                    pressed,
                    &mut clipboard,
                );
            }
            if pressed {
                platform.submit(PlatformEffect::ScreenNarrationInput {
                    target: ScreenNarrationTarget::StructureBlock,
                    input: ScreenNarrationInput::KeyboardAction,
                });
            }
            if !input.wants_cursor() {
                capture_cursor(cursor_captured, true, platform);
            }
        }
        Some(Screen::JigsawBlock(_)) => {
            debug_key!();
            record_physical_binding_input(input, bound, pressed);
            narrator_key!();
            capture_cursor(cursor_captured, false, platform);
            if let Some(code) = key_code {
                input.handle_jigsaw_block_editor_key(
                    counters,
                    net_commands,
                    code,
                    pressed,
                    &mut clipboard,
                );
            }
            if pressed {
                platform.submit(PlatformEffect::ScreenNarrationInput {
                    target: ScreenNarrationTarget::JigsawBlock,
                    input: ScreenNarrationInput::KeyboardAction,
                });
            }
            if !input.wants_cursor() {
                capture_cursor(cursor_captured, true, platform);
            }
        }
        Some(Screen::TestBlock(_)) => {
            debug_key!();
            record_physical_binding_input(input, bound, pressed);
            narrator_key!();
            capture_cursor(cursor_captured, false, platform);
            if let Some(code) = key_code {
                input.handle_test_block_editor_key(code, pressed, &mut clipboard);
            }
            if !input.wants_cursor() {
                capture_cursor(cursor_captured, true, platform);
            }
        }
        Some(Screen::TestInstanceBlock(_)) => {
            debug_key!();
            record_physical_binding_input(input, bound, pressed);
            narrator_key!();
            capture_cursor(cursor_captured, false, platform);
            if let Some(code) = key_code {
                input.handle_test_instance_block_editor_key(
                    counters,
                    net_commands,
                    code,
                    pressed,
                    &mut clipboard,
                );
            }
            if !input.wants_cursor() {
                capture_cursor(cursor_captured, true, platform);
            }
        }
        Some(Screen::Sign(_)) => {
            debug_key!();
            record_physical_binding_input(input, bound, pressed);
            narrator_key!();
            capture_cursor(cursor_captured, false, platform);
            if let Some(code) = key_code {
                handle_sign_editor_key(
                    input,
                    counters,
                    net_commands,
                    code,
                    pressed,
                    text_measurer,
                    &mut clipboard,
                );
            }
            if pressed {
                platform.submit(PlatformEffect::ScreenNarrationInput {
                    target: ScreenNarrationTarget::Sign,
                    input: ScreenNarrationInput::KeyboardAction,
                });
            }
        }
        Some(Screen::CommandEntry(_)) => {
            debug_key!();
            record_physical_binding_input(input, bound, pressed);
            narrator_key!();
            capture_cursor(cursor_captured, false, platform);
            let is_command_block = input.command_block_editor_hud_state().is_some();
            if let Some(code) = key_code {
                handle_chat_entry_key(
                    input,
                    counters,
                    world,
                    net_commands,
                    code,
                    pressed,
                    clipboard,
                    text_measurer,
                );
                // Vanilla `InBedChatScreen.onClose` (`InBedChatScreen.java:25-32`):
                // pressing Escape to close bed chat also wakes the player up.
                if just_pressed
                    && code == KeyCode::Escape
                    && !is_command_block
                    && world.local_player_is_sleeping()
                {
                    queue_player_command_action(
                        counters,
                        world,
                        net_commands,
                        PlayerCommandAction::StopSleeping,
                        0,
                    );
                }
            }
            if pressed {
                platform.submit(PlatformEffect::ScreenNarrationInput {
                    target: if is_command_block {
                        ScreenNarrationTarget::CommandBlock
                    } else {
                        ScreenNarrationTarget::Chat
                    },
                    input: ScreenNarrationInput::KeyboardAction,
                });
            }
            if !input.command_entry_is_active() && !input.wants_cursor() {
                capture_cursor(cursor_captured, true, platform);
            }
        }
        Some(Screen::Book(_)) => {
            debug_key!();
            record_physical_binding_input(input, bound, pressed);
            narrator_key!();
            capture_cursor(cursor_captured, false, platform);
            if let Some(code) = key_code {
                input.handle_book_screen_key(
                    counters,
                    world,
                    net_commands,
                    code,
                    pressed,
                    text_measurer,
                    &mut clipboard,
                );
            }
            if pressed {
                platform.submit(PlatformEffect::ScreenNarrationInput {
                    target: ScreenNarrationTarget::Book,
                    input: ScreenNarrationInput::KeyboardAction,
                });
            }
        }
        Some(Screen::Advancements(_)) => {
            debug_key!();
            record_physical_binding_input(input, bound, pressed);
            narrator_key!();
            capture_cursor(cursor_captured, false, platform);
            input.handle_advancements_screen_physical_key(
                counters,
                world,
                net_commands,
                bound,
                pressed,
            );
        }
        Some(Screen::Stats(_)) => {
            debug_key!();
            record_physical_binding_input(input, bound, pressed);
            narrator_key!();
            capture_cursor(cursor_captured, false, platform);
            if pressed {
                platform.submit(PlatformEffect::ScreenNarrationInput {
                    target: ScreenNarrationTarget::Stats,
                    input: ScreenNarrationInput::KeyboardAction,
                });
            }
            if let Some(code) = key_code {
                input.handle_stats_screen_key(counters, world, net_commands, code, pressed);
            }
        }
        Some(Screen::Container(_) | Screen::Creative(_)) => {
            debug_key!();
            record_physical_binding_input(input, bound, pressed);
            narrator_key!();
            let lectern_open =
                input.screen.container().is_some() && world.lectern_book_view().is_some();
            let recipe_book_open = recipe_book_screen_is_open(input, world);
            if let Some(code) = key_code {
                // Vanilla `LecternScreen` extends `BookViewScreen` (`LecternScreen.java:13,71-78`,
                // `BookViewScreen.java:150-166`), not `AbstractContainerScreen`, so PageUp/PageDown
                // turn pages and `key.inventory` does not close it.
                if lectern_open {
                    input.handle_book_screen_key(
                        counters,
                        world,
                        net_commands,
                        code,
                        pressed,
                        text_measurer,
                        &mut clipboard,
                    );
                } else {
                    handle_inventory_screen_key(
                        input,
                        counters,
                        world,
                        net_commands,
                        item_runtime,
                        code,
                        pressed,
                        just_pressed,
                        surface_size,
                        clipboard,
                    );
                }
            } else if !lectern_open
                && just_pressed
                && input.binding_matches_resolved("key.inventory", bound)
                && queue_container_close_command(counters, world, net_commands)
            {
                input.apply_screen_requests(world, counters, net_commands);
            }
            if !input.wants_cursor() && !input.command_entry_is_active() {
                capture_cursor(cursor_captured, true, platform);
            }
            if pressed {
                let target = if lectern_open {
                    ScreenNarrationTarget::Book
                } else if recipe_book_open {
                    ScreenNarrationTarget::RecipeBook
                } else {
                    ScreenNarrationTarget::Inventory
                };
                platform.submit(PlatformEffect::ScreenNarrationInput {
                    target,
                    input: ScreenNarrationInput::KeyboardAction,
                });
            }
        }
        None => {
            if world.level_load().screen_is_up() {
                if !pressed {
                    record_physical_binding_input(input, bound, false);
                }
                capture_cursor(cursor_captured, false, platform);
                return false;
            }
            debug_key!();
            let pause_escape = just_pressed && key_code == Some(KeyCode::Escape);
            if pause_escape {
                capture_cursor(cursor_captured, false, platform);
                release_active_input(input, world, counters, net_commands);
            }
            if !*cursor_captured && !pause_escape {
                if !pressed {
                    record_physical_binding_input(input, bound, false);
                }
                return false;
            }
            record_physical_binding_input(input, bound, pressed);
            narrator_key!();
            handle_gameplay_binding(
                input,
                counters,
                world,
                net_commands,
                item_runtime,
                bound,
                pressed,
                just_pressed,
                text_measurer,
                first_person_hand_presentation,
                entity_partial_tick,
                level_random,
                audio_events,
            );
            if input.chat_entry_is_active() && pressed {
                platform.submit(PlatformEffect::ScreenNarrationInput {
                    target: ScreenNarrationTarget::Chat,
                    input: ScreenNarrationInput::KeyboardAction,
                });
            }
            if input.social_interactions_runtime().is_some() && pressed {
                capture_cursor(cursor_captured, false, platform);
                platform.submit(PlatformEffect::ScreenNarrationInput {
                    target: ScreenNarrationTarget::SocialInteractions,
                    input: ScreenNarrationInput::KeyboardAction,
                });
            }
        }
    }
    // Centralize cursor recapture/release on Screen transitions, matching
    // Vanilla `Minecraft.setScreen` (`Minecraft.java:1146-1158`).
    if screen_was_open && input.current_screen().is_none() && !world.level_load().screen_is_up() {
        capture_cursor(cursor_captured, true, platform);
    } else if !screen_was_open
        && (input.current_screen().is_some() || world.level_load().screen_is_up())
    {
        capture_cursor(cursor_captured, false, platform);
    }
    false
}

pub(crate) fn recipe_book_screen_is_open(
    input: &crate::input::ClientInputState,
    world: &WorldStore,
) -> bool {
    input.screen.container().is_some()
        && inventory_screen_layout(world)
            .and_then(|layout| recipe_book_type_for_background(layout.background))
            .is_some_and(|book_type| recipe_book_type_settings(world, book_type).open)
}

pub(crate) fn collect_game_event_screen_platform_effects(
    input: &mut crate::input::ClientInputState,
    platform: &mut PlatformEffects,
) {
    for request in input.take_game_event_screen_platform_requests() {
        platform.submit(match request {
            GameEventScreenPlatformRequest::OpenUri(url) => PlatformEffect::OpenUri(url.into()),
            GameEventScreenPlatformRequest::ClipboardWrite(text) => {
                PlatformEffect::ClipboardWrite(text.into())
            }
        });
    }
}

pub(crate) fn collect_social_interactions_platform_effects(
    input: &mut crate::input::ClientInputState,
    platform: &mut PlatformEffects,
) {
    for request in input.take_social_interactions_platform_requests() {
        platform.submit(match request {
            SocialInteractionsPlatformRequest::OpenUri(url) => PlatformEffect::OpenUri(url.into()),
            SocialInteractionsPlatformRequest::ClipboardWrite(text) => {
                PlatformEffect::ClipboardWrite(text.into())
            }
        });
    }
}

pub(crate) fn collect_death_screen_platform_effects(
    input: &mut crate::input::ClientInputState,
    platform: &mut PlatformEffects,
) {
    for request in input.take_death_screen_platform_requests() {
        platform.submit(match request {
            DeathScreenPlatformRequest::OpenUri(url) => PlatformEffect::OpenUri(url),
            DeathScreenPlatformRequest::ClipboardWrite(text) => {
                PlatformEffect::ClipboardWrite(text)
            }
        });
    }
}

pub(crate) fn collect_disconnected_screen_platform_effects(
    input: &mut crate::input::ClientInputState,
    platform: &mut PlatformEffects,
) {
    for request in input.take_disconnected_screen_platform_requests() {
        platform.submit(match request {
            DisconnectedScreenPlatformRequest::OpenPath(path) => PlatformEffect::OpenPath(path),
            #[cfg(not(target_arch = "wasm32"))]
            DisconnectedScreenPlatformRequest::Exit => PlatformEffect::Exit,
            DisconnectedScreenPlatformRequest::Reconnect => PlatformEffect::Reconnect,
        });
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextInputSource {
    Ime,
    Control,
}

pub(crate) fn handle_text_input_with_item_runtime(
    input: &mut ClientInputState,
    counters: &mut NetCounters,
    world: &mut WorldStore,
    net_commands: &Option<mpsc::Sender<NetCommand>>,
    item_runtime: Option<&NativeItemRuntime>,
    text: &str,
    text_measurer: &impl CommandSuggestionTextMeasurer,
) {
    dispatch_text_input(
        input,
        counters,
        world,
        net_commands,
        item_runtime,
        text,
        text_measurer,
        &mut true,
        &mut PlatformEffects::default(),
        TextInputSource::Control,
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn dispatch_text_input(
    input: &mut ClientInputState,
    counters: &mut NetCounters,
    world: &mut WorldStore,
    net_commands: &Option<mpsc::Sender<NetCommand>>,
    item_runtime: Option<&NativeItemRuntime>,
    text: &str,
    text_measurer: &impl CommandSuggestionTextMeasurer,
    cursor_captured: &mut bool,
    platform: &mut PlatformEffects,
    source: TextInputSource,
) {
    if source == TextInputSource::Control && !input.focused {
        return;
    }
    match input.current_screen() {
        Some(Screen::CommandConfirmation(_)) => {}
        Some(Screen::DebugOptions(_)) => {
            capture_cursor(cursor_captured, false, platform);
            let before = input.debug_options_screen_search_text();
            input.handle_debug_options_screen_text_input(text);
            if input.debug_options_screen_search_text() != before {
                platform.submit(PlatformEffect::ScreenNarrationInput {
                    target: ScreenNarrationTarget::DebugOptions,
                    input: ScreenNarrationInput::Immediate,
                });
            }
        }
        Some(
            Screen::Dialog(_)
            | Screen::DialogLink(_)
            | Screen::DialogWarning(_)
            | Screen::DialogWaiting(_),
        ) => {
            capture_cursor(cursor_captured, false, platform);
            crate::runtime::handle_dialog_text_input_with_measurer(
                input,
                world,
                text,
                text_measurer.command_suggestion_glyphs(),
            );
            platform.submit(PlatformEffect::ScreenNarrationInput {
                target: ScreenNarrationTarget::Dialog,
                input: ScreenNarrationInput::KeyboardAction,
            });
        }
        Some(Screen::Social(_)) => {
            capture_cursor(cursor_captured, false, platform);
            input.handle_social_interactions_text(world, text);
            platform.submit(PlatformEffect::ScreenNarrationInput {
                target: ScreenNarrationTarget::SocialInteractions,
                input: ScreenNarrationInput::KeyboardAction,
            });
        }
        Some(Screen::GameRules(_)) => {
            capture_cursor(cursor_captured, false, platform);
            if !input.focused {
                return;
            }
            input.handle_game_rules_screen_text(text);
        }
        Some(Screen::StructureBlock(_)) => {
            capture_cursor(cursor_captured, false, platform);
            if !input.focused {
                return;
            }
            input.handle_structure_block_editor_text(text);
            platform.submit(PlatformEffect::ScreenNarrationInput {
                target: ScreenNarrationTarget::StructureBlock,
                input: ScreenNarrationInput::KeyboardAction,
            });
        }
        Some(Screen::JigsawBlock(_)) => {
            capture_cursor(cursor_captured, false, platform);
            if !input.focused {
                return;
            }
            input.handle_jigsaw_block_editor_text(text);
            platform.submit(PlatformEffect::ScreenNarrationInput {
                target: ScreenNarrationTarget::JigsawBlock,
                input: ScreenNarrationInput::KeyboardAction,
            });
        }
        Some(Screen::TestBlock(_)) => {
            capture_cursor(cursor_captured, false, platform);
            if !input.focused {
                return;
            }
            input.handle_test_block_editor_text(text);
        }
        Some(Screen::TestInstanceBlock(_)) => {
            capture_cursor(cursor_captured, false, platform);
            if !input.focused {
                return;
            }
            input.handle_test_instance_block_editor_text(counters, net_commands, text);
        }
        Some(Screen::Sign(_)) => {
            capture_cursor(cursor_captured, false, platform);
            if !input.focused {
                return;
            }
            handle_sign_editor_text(input, text, text_measurer);
            platform.submit(PlatformEffect::ScreenNarrationInput {
                target: ScreenNarrationTarget::Sign,
                input: ScreenNarrationInput::KeyboardAction,
            });
        }
        Some(Screen::Book(_)) => {
            capture_cursor(cursor_captured, false, platform);
            if !input.focused {
                return;
            }
            input.handle_book_screen_text(text, text_measurer);
            platform.submit(PlatformEffect::ScreenNarrationInput {
                target: ScreenNarrationTarget::Book,
                input: ScreenNarrationInput::KeyboardAction,
            });
        }
        Some(Screen::Container(_) | Screen::Creative(_)) => {
            capture_cursor(cursor_captured, false, platform);
            if input.focused {
                let _ = handle_inventory_text_input(
                    input,
                    world,
                    counters,
                    net_commands,
                    item_runtime,
                    text,
                );
            }
            platform.submit(PlatformEffect::ScreenNarrationInput {
                target: if recipe_book_screen_is_open(input, world) {
                    ScreenNarrationTarget::RecipeBook
                } else {
                    ScreenNarrationTarget::Inventory
                },
                input: ScreenNarrationInput::KeyboardAction,
            });
        }
        Some(Screen::CommandEntry(_)) => {
            capture_cursor(cursor_captured, false, platform);
            let is_command_block = input.command_block_editor_hud_state().is_some();
            if input.focused {
                handle_chat_entry_text(input, counters, world, net_commands, text, text_measurer);
            }
            platform.submit(PlatformEffect::ScreenNarrationInput {
                target: if is_command_block {
                    ScreenNarrationTarget::CommandBlock
                } else {
                    ScreenNarrationTarget::Chat
                },
                input: ScreenNarrationInput::KeyboardAction,
            });
        }
        Some(Screen::Advancements(_) | Screen::Stats(_)) => {
            capture_cursor(cursor_captured, false, platform);
        }
        Some(
            Screen::ChatRestrictions(_)
            | Screen::Death(_)
            | Screen::GameEvent(_)
            | Screen::Disconnected(_)
            | Screen::ServerReconfig(_)
            | Screen::Pause(_)
            | Screen::GameModeSwitcher(_),
        )
        | None => {
            // Vanilla `KeyboardHandler.charTyped` (`KeyboardHandler.java:594-608`)
            // delivers text only when an active screen is open; gameplay opens
            // chat/command exclusively via `key.chat`/`key.command` keybinds.
        }
    }
}
