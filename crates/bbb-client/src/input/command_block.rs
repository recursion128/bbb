//! Command block editor input and HUD state.

use std::time::Duration;

use bbb_client_clock::Instant;
use bbb_client_render::HudTextField;

use super::*;

/// Vanilla `MouseHandler.onButton` (`MouseHandler.java:103`) double-click threshold.
const COMMAND_BLOCK_DOUBLE_CLICK_WINDOW: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CommandBlockTextFieldTarget {
    Command,
    PreviousOutput,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CommandBlockEditorInputState {
    pub(super) pos: BlockPos,
    pub(crate) mode: CommandBlockMode,
    pub(crate) conditional: bool,
    pub(crate) automatic: bool,
    pub(super) track_output: bool,
    pub(super) previous_output: String,
    pub(crate) controls_enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CommandBlockEditorHudState<'a> {
    pub(crate) block: Option<&'a CommandBlockEditorInputState>,
    pub(crate) track_output: bool,
    pub(crate) previous_output: &'a str,
    pub(crate) previous_output_field: HudTextField,
    pub(crate) mouse_position: Option<(i32, i32)>,
}

impl ChatEntryState {
    pub(super) fn command_block_displayed_previous_output(&self) -> Option<&str> {
        match &self.owner {
            CommandEntryKind::CommandBlock(editor) => Some(if editor.track_output {
                editor.previous_output.as_str()
            } else {
                "-"
            }),
            CommandEntryKind::MinecartCommandBlock(editor) => Some(if editor.track_output {
                editor.previous_output.as_str()
            } else {
                "-"
            }),
            CommandEntryKind::Chat(_) => None,
        }
    }

    pub(super) fn sync_previous_output_edit(&mut self) {
        let Some(displayed) = self.command_block_displayed_previous_output() else {
            self.previous_output_focused = false;
            self.command_block_dragging = None;
            return;
        };
        let displayed_units: Vec<u16> = displayed.encode_utf16().collect();
        if self.previous_output_edit.value() != displayed_units.as_slice() {
            self.previous_output_edit.set_value(&displayed_units, None);
        }
        if self.previous_output_edit.is_empty() {
            self.previous_output_focused = false;
            if self.command_block_dragging == Some(CommandBlockTextFieldTarget::PreviousOutput) {
                self.command_block_dragging = None;
            }
        }
    }

    fn previous_output_hud_field(&self, hovered: bool) -> HudTextField {
        let displayed = self.command_block_displayed_previous_output().unwrap_or("");
        let displayed_units: Vec<u16> = displayed.encode_utf16().collect();
        if self.previous_output_edit.value() == displayed_units.as_slice() {
            self.previous_output_edit.hud(
                self.previous_output_focused && !displayed.is_empty(),
                hovered,
            )
        } else {
            text_field::TextField::with_value(
                &displayed_units,
                MAX_COMMAND_BLOCK_COMMAND_UTF16_UNITS,
            )
            .hud(false, hovered)
        }
    }
}

fn select_word_bordered(
    field: &mut text_field::TextField,
    rect: bbb_client_render::HudCommandBlockEditorRect,
    mouse_x: i32,
    glyphs: &bbb_client_render::HudFontGlyphMap,
) {
    field.select_word_at(
        mouse_x.saturating_sub(rect.x).saturating_sub(4),
        i32::try_from(rect.width.saturating_sub(8)).unwrap_or(i32::MAX),
        glyphs,
    );
}

impl ClientInputState {
    pub(crate) fn command_block_editor_hud_state(&self) -> Option<CommandBlockEditorHudState<'_>> {
        let entry = self.screen.chat_entry()?;
        let (block, track_output, previous_output) = match &entry.owner {
            CommandEntryKind::CommandBlock(editor) => (
                Some(editor),
                editor.track_output,
                editor.previous_output.as_str(),
            ),
            CommandEntryKind::MinecartCommandBlock(editor) => {
                (None, editor.track_output, editor.previous_output.as_str())
            }
            CommandEntryKind::Chat(_) => return None,
        };
        Some(CommandBlockEditorHudState {
            block,
            track_output,
            previous_output,
            previous_output_field: entry.previous_output_hud_field(false),
            mouse_position: entry.mouse_position,
        })
    }

    pub(crate) fn command_block_editor_command_text(&self) -> Option<String> {
        let entry = self.screen.chat_entry()?;
        (!matches!(entry.owner, CommandEntryKind::Chat(_))).then(|| entry.edit.text())
    }

    #[cfg(test)]
    pub(crate) fn command_block_previous_output_focused(&self) -> bool {
        self.screen
            .chat_entry()
            .is_some_and(|entry| entry.previous_output_focused)
    }

    #[cfg(test)]
    pub(crate) fn command_block_previous_output_selection(&self) -> Option<(usize, usize)> {
        self.screen.chat_entry().map(|entry| {
            (
                entry.previous_output_edit.cursor(),
                entry.previous_output_edit.selection(),
            )
        })
    }

    pub(super) fn open_command_block_editor(
        &mut self,
        authoritative: bbb_client_world::CommandBlockEditorState,
        world: &mut WorldStore,
        counters: &mut NetCounters,
        net_commands: &Option<mpsc::Sender<NetCommand>>,
    ) {
        release_active_input(self, world, counters, net_commands);
        self.set_screen(
            Screen::CommandEntry(command_block_entry(authoritative, false)),
            counters,
            net_commands,
        );
        self.reset_chat_scroll();
        maybe_queue_command_suggestion_request(self, counters, world, net_commands);
    }

    pub(super) fn refresh_command_block_editor(
        &mut self,
        authoritative: bbb_client_world::CommandBlockEditorState,
    ) {
        for entry in self.command_entries_mut() {
            if matches!(&entry.owner, CommandEntryKind::CommandBlock(editor) if editor.pos == authoritative.pos)
            {
                *entry = command_block_entry(authoritative.clone(), true);
            }
        }
    }

    pub(super) fn refresh_command_block_editor_mode(
        &mut self,
        pos: BlockPos,
        mode: Option<(CommandBlockMode, bool)>,
        world: &WorldStore,
    ) {
        let Some((mode, conditional)) = mode else {
            self.close_command_entry_if(
                |kind| matches!(kind, CommandEntryKind::CommandBlock(editor) if editor.pos == pos),
            );
            return;
        };
        for entry in self.command_entries_mut() {
            if let CommandEntryKind::CommandBlock(editor) = &entry.owner {
                if editor.pos == pos {
                    if let Some(data) = world.command_block_data_at(pos) {
                        let authoritative = bbb_client_world::CommandBlockEditorState {
                            pos,
                            data: data.clone(),
                            mode,
                            conditional,
                        };
                        *entry = command_block_entry(authoritative, editor.controls_enabled);
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    #[cfg(test)]
    pub(crate) fn handle_command_block_editor_mouse_input(
        &mut self,
        world: &mut WorldStore,
        counters: &mut NetCounters,
        net_commands: &Option<mpsc::Sender<NetCommand>>,
        button: MouseButton,
        state: ElementState,
        cursor_position: Option<PhysicalPosition<f64>>,
        surface_size: PhysicalSize<u32>,
        measurer: &impl CommandSuggestionTextMeasurer,
    ) -> bool {
        self.handle_command_block_editor_mouse_input_at(
            world,
            counters,
            net_commands,
            button,
            state,
            cursor_position,
            surface_size,
            measurer,
            bbb_client_clock::now(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn handle_command_block_editor_mouse_input_at(
        &mut self,
        world: &mut WorldStore,
        counters: &mut NetCounters,
        net_commands: &Option<mpsc::Sender<NetCommand>>,
        button: MouseButton,
        state: ElementState,
        cursor_position: Option<PhysicalPosition<f64>>,
        surface_size: PhysicalSize<u32>,
        measurer: &impl CommandSuggestionTextMeasurer,
        now: Instant,
    ) -> bool {
        let extend = self.shift_down();
        let Some(entry) = self.screen.chat_entry_mut() else {
            return false;
        };
        let (layout, controls_enabled) = match &entry.owner {
            CommandEntryKind::CommandBlock(editor) => (
                hud_command_block_editor_layout(surface_size),
                editor.controls_enabled,
            ),
            CommandEntryKind::MinecartCommandBlock(_) => (
                bbb_client_render::hud_minecart_command_block_editor_layout(surface_size),
                true,
            ),
            CommandEntryKind::Chat(_) => return false,
        };
        entry.sync_previous_output_edit();
        entry.mouse_position = cursor_position.and_then(physical_position_floor_i32);
        if button == MouseButton::Left && state == ElementState::Released {
            entry.command_block_dragging = None;
            return true;
        }
        if !matches!((button, state), (MouseButton::Left, ElementState::Pressed)) {
            return true;
        }
        let Some((mouse_x, mouse_y)) = entry.mouse_position else {
            return true;
        };
        let glyphs = measurer.command_suggestion_glyphs();
        if layout.command_input.contains(mouse_x, mouse_y) {
            let double_click = entry.command_block_last_click.is_some_and(
                |(prev_target, prev_button, prev_at)| {
                    prev_target == CommandBlockTextFieldTarget::Command
                        && prev_button == button
                        && now.saturating_duration_since(prev_at)
                            < COMMAND_BLOCK_DOUBLE_CLICK_WINDOW
                },
            );
            entry.previous_output_focused = false;
            entry.edit.focus();
            if double_click {
                select_word_bordered(&mut entry.edit, layout.command_input, mouse_x, glyphs);
            } else {
                entry
                    .edit
                    .click_bordered(layout.command_input, mouse_x, glyphs, extend);
            }
            entry.command_block_dragging = Some(CommandBlockTextFieldTarget::Command);
            entry.command_block_last_click =
                Some((CommandBlockTextFieldTarget::Command, button, now));
            return true;
        }
        // Vanilla `AbstractCommandBlockEditScreen.init` (`AbstractCommandBlockEditScreen.java:55-59`)
        // and `EditBox.onClick` (`EditBox.java:382-388`): `previousEdit` is focusable
        // and selectable when visible, while remaining read-only.
        if !entry.previous_output_edit.is_empty()
            && layout.previous_output.contains(mouse_x, mouse_y)
        {
            let double_click = entry.command_block_last_click.is_some_and(
                |(prev_target, prev_button, prev_at)| {
                    prev_target == CommandBlockTextFieldTarget::PreviousOutput
                        && prev_button == button
                        && now.saturating_duration_since(prev_at)
                            < COMMAND_BLOCK_DOUBLE_CLICK_WINDOW
                },
            );
            entry.previous_output_focused = true;
            entry.previous_output_edit.focus();
            if double_click {
                select_word_bordered(
                    &mut entry.previous_output_edit,
                    layout.previous_output,
                    mouse_x,
                    glyphs,
                );
            } else {
                entry.previous_output_edit.click_bordered(
                    layout.previous_output,
                    mouse_x,
                    glyphs,
                    extend,
                );
            }
            entry.command_block_dragging = Some(CommandBlockTextFieldTarget::PreviousOutput);
            entry.command_block_last_click =
                Some((CommandBlockTextFieldTarget::PreviousOutput, button, now));
            return true;
        }
        entry.command_block_dragging = None;
        entry.command_block_last_click = None;
        if layout.cancel.contains(mouse_x, mouse_y) {
            self.screen.take_chat_entry();
            self.reset_chat_scroll();
            return true;
        }
        if !controls_enabled {
            return true;
        }
        if layout.done.contains(mouse_x, mouse_y) {
            submit_chat_entry(self, counters, world, net_commands);
            return true;
        }
        let editor = match &mut entry.owner {
            CommandEntryKind::CommandBlock(editor) => editor,
            CommandEntryKind::MinecartCommandBlock(editor) => {
                if layout.track_output.contains(mouse_x, mouse_y) {
                    editor.track_output = !editor.track_output;
                    world.set_minecart_command_block_track_output(
                        editor.entity_id,
                        editor.track_output,
                    );
                    entry.sync_previous_output_edit();
                }
                return true;
            }
            CommandEntryKind::Chat(_) => unreachable!(),
        };
        if layout.mode.contains(mouse_x, mouse_y) {
            editor.mode = match editor.mode {
                CommandBlockMode::Sequence => CommandBlockMode::Auto,
                CommandBlockMode::Auto => CommandBlockMode::Redstone,
                CommandBlockMode::Redstone => CommandBlockMode::Sequence,
            };
        } else if layout.conditional.contains(mouse_x, mouse_y) {
            editor.conditional = !editor.conditional;
        } else if layout.automatic.contains(mouse_x, mouse_y) {
            editor.automatic = !editor.automatic;
        } else if layout.track_output.contains(mouse_x, mouse_y) {
            editor.track_output = !editor.track_output;
            world.set_command_block_track_output(editor.pos, editor.track_output);
            entry.sync_previous_output_edit();
        }
        true
    }

    pub(crate) fn handle_command_block_editor_cursor_moved(
        &mut self,
        cursor_position: Option<PhysicalPosition<f64>>,
        surface_size: PhysicalSize<u32>,
        measurer: &impl CommandSuggestionTextMeasurer,
    ) -> bool {
        let Some(entry) = self.screen.chat_entry_mut() else {
            return false;
        };
        let layout = match &entry.owner {
            CommandEntryKind::CommandBlock(_) => hud_command_block_editor_layout(surface_size),
            CommandEntryKind::MinecartCommandBlock(_) => {
                bbb_client_render::hud_minecart_command_block_editor_layout(surface_size)
            }
            CommandEntryKind::Chat(_) => return false,
        };
        entry.mouse_position = cursor_position.and_then(physical_position_floor_i32);
        let Some((mouse_x, _)) = entry.mouse_position else {
            return true;
        };
        let glyphs = measurer.command_suggestion_glyphs();
        match entry.command_block_dragging {
            Some(CommandBlockTextFieldTarget::Command) => {
                entry
                    .edit
                    .click_bordered(layout.command_input, mouse_x, glyphs, true);
            }
            Some(CommandBlockTextFieldTarget::PreviousOutput) => {
                entry.sync_previous_output_edit();
                if !entry.previous_output_edit.is_empty() {
                    entry.previous_output_edit.click_bordered(
                        layout.previous_output,
                        mouse_x,
                        glyphs,
                        true,
                    );
                }
            }
            None => {}
        }
        true
    }
}

fn command_block_entry(
    authoritative: bbb_client_world::CommandBlockEditorState,
    controls_enabled: bool,
) -> ChatEntryState {
    let mut entry = ChatEntryState {
        edit: text_field::TextField::with_value(
            authoritative.data.command.units(),
            MAX_COMMAND_BLOCK_COMMAND_UTF16_UNITS,
        ),
        owner: CommandEntryKind::CommandBlock(CommandBlockEditorInputState {
            pos: authoritative.pos,
            mode: authoritative.mode,
            conditional: authoritative.conditional,
            automatic: authoritative.data.automatic,
            track_output: authoritative.data.track_output,
            previous_output: authoritative
                .data
                .last_output
                .as_ref()
                .map(|output| output.text().to_string())
                .unwrap_or_default(),
            controls_enabled,
        }),
        ..ChatEntryState::default()
    };
    entry.sync_previous_output_edit();
    entry
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestClipboard(String);

    impl DebugClipboard for TestClipboard {
        fn set_debug_clipboard_text(&mut self, text: &str) -> bool {
            self.0 = text.to_string();
            true
        }

        fn get_debug_clipboard_text(&mut self) -> Option<String> {
            Some(self.0.clone())
        }
    }

    #[test]
    fn previous_output_supports_focus_selection_copy_and_stays_read_only() {
        let mut world = WorldStore::new();
        let mut input = ClientInputState::new(true);
        let mut counters = NetCounters::default();
        let surface = PhysicalSize::new(640, 360);
        let layout = hud_command_block_editor_layout(surface);
        let pos = BlockPos { x: 1, y: 64, z: 2 };

        let authoritative = bbb_client_world::CommandBlockEditorState {
            pos,
            data: bbb_client_world::CommandBlockEntityDataState {
                command: "say hi".into(),
                last_output: Some(bbb_protocol::RichTextComponent::plain("Error near token")),
                track_output: true,
                automatic: false,
                ..bbb_client_world::CommandBlockEntityDataState::default()
            },
            mode: CommandBlockMode::Redstone,
            conditional: false,
        };
        input.open_command_block_editor(authoritative, &mut world, &mut counters, &None);
        assert!(!input.command_block_previous_output_focused());
        assert!(input.text_input_is_active(&world));

        let t0 = Instant::now();
        let prev_click = Some(PhysicalPosition::new(
            f64::from(layout.previous_output.x + 12),
            f64::from(layout.previous_output.y + 8),
        ));
        assert!(input.handle_command_block_editor_mouse_input_at(
            &mut world,
            &mut counters,
            &None,
            MouseButton::Left,
            ElementState::Pressed,
            prev_click,
            surface,
            &FallbackTextMeasurer,
            t0,
        ));
        assert!(input.command_block_previous_output_focused());
        assert!(!input.text_input_is_active(&world));

        // Double-click inside "Error" selects the word.
        assert!(input.handle_command_block_editor_mouse_input_at(
            &mut world,
            &mut counters,
            &None,
            MouseButton::Left,
            ElementState::Pressed,
            prev_click,
            surface,
            &FallbackTextMeasurer,
            t0 + Duration::from_millis(40),
        ));
        let (cursor, selection) = input.command_block_previous_output_selection().unwrap();
        // Vanilla `EditBox.getWordPosition(1, pos)` advances past the word and trailing space.
        assert_eq!((cursor.min(selection), cursor.max(selection)), (0, 6));

        // Ctrl+A + Ctrl+C copies the entire previous output without modifying it.
        #[cfg(target_os = "macos")]
        let shortcut_key = KeyCode::SuperLeft;
        #[cfg(not(target_os = "macos"))]
        let shortcut_key = KeyCode::ControlLeft;
        let mut board = TestClipboard(String::new());

        input.set_key_down(shortcut_key, true);
        input.set_control_key(shortcut_key, true);
        handle_chat_entry_key(
            &mut input,
            &mut counters,
            &mut world,
            &None,
            KeyCode::KeyA,
            true,
            Some(&mut board),
            &FallbackTextMeasurer,
        );
        handle_chat_entry_key(
            &mut input,
            &mut counters,
            &mut world,
            &None,
            KeyCode::KeyC,
            true,
            Some(&mut board),
            &FallbackTextMeasurer,
        );
        assert_eq!(board.0, "Error near token");

        // Ctrl+X copies without deleting, and Ctrl+V / Backspace / Delete / typed text do not mutate.
        board.0.clear();
        handle_chat_entry_key(
            &mut input,
            &mut counters,
            &mut world,
            &None,
            KeyCode::KeyX,
            true,
            Some(&mut board),
            &FallbackTextMeasurer,
        );
        assert_eq!(board.0, "Error near token");
        board.0 = "injected".to_string();
        handle_chat_entry_key(
            &mut input,
            &mut counters,
            &mut world,
            &None,
            KeyCode::KeyV,
            true,
            Some(&mut board),
            &FallbackTextMeasurer,
        );
        input.set_key_down(shortcut_key, false);
        input.set_control_key(shortcut_key, false);

        for code in [KeyCode::Backspace, KeyCode::Delete] {
            handle_chat_entry_key(
                &mut input,
                &mut counters,
                &mut world,
                &None,
                code,
                true,
                Some(&mut board),
                &FallbackTextMeasurer,
            );
        }
        let layout_field = input.chat_input_layout(&FallbackTextMeasurer);
        let edited = insert_chat_entry_text(
            input.screen.chat_entry_mut().unwrap(),
            "typed",
            &layout_field,
        );
        assert!(!edited);
        let hud = input.command_block_editor_hud_state().unwrap();
        assert_eq!(hud.previous_output_field.text, "Error near token");
        assert!(hud.previous_output_field.focused);
        assert_eq!(
            input.command_block_editor_command_text().as_deref(),
            Some("say hi")
        );

        // Tab returns focus to command input and re-enables editing.
        handle_chat_entry_key(
            &mut input,
            &mut counters,
            &mut world,
            &None,
            KeyCode::Tab,
            true,
            None,
            &FallbackTextMeasurer,
        );
        assert!(!input.command_block_previous_output_focused());
        assert!(input.text_input_is_active(&world));
    }
}
