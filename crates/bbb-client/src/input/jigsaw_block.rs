use crate::control::NetCounters;
use bbb_client_net::NetCommand;
use bbb_client_render::{hud_jigsaw_block_editor_layout, HudCommandBlockEditorRect};
use bbb_client_world::{BlockPos, JigsawBlockEditorState, WorldStore};
use bbb_protocol::normalize_resource_location;
use bbb_protocol::packets::{
    JigsawGenerate, JigsawJoint, SetJigsawBlock, MAX_JIGSAW_FINAL_STATE_UTF16_UNITS,
    MAX_JIGSAW_RESOURCE_UTF16_UNITS,
};
use tokio::sync::mpsc;
use winit::{
    dpi::{PhysicalPosition, PhysicalSize},
    event::{ElementState, MouseButton},
    keyboard::KeyCode,
};

use super::{
    physical_position_floor_i32, queue_jigsaw_generate_command, queue_set_jigsaw_block_command,
    screen::Screen, text_field::TextField, ClientInputState, CommandSuggestionTextMeasurer,
    DebugClipboard,
};

const PRIORITY_FIELD_UTF16_UNITS: usize = 3;
/// `JigsawBlockEditScreen` levels slider width (`JigsawBlockEditScreen.java:134`)
/// and `AbstractSliderButton.keyPressed` step divisor (`width - 8`, `AbstractSliderButton.java:120`).
const JIGSAW_LEVELS_SLIDER_USABLE_WIDTH: f64 = 100.0 - 8.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JigsawBlockEditorFocus {
    Pool,
    Name,
    Target,
    FinalState,
    SelectionPriority,
    PlacementPriority,
    Joint,
    Levels,
    KeepJigsaws,
    Generate,
    Done,
    Cancel,
}

impl JigsawBlockEditorFocus {
    const ALL: [Self; 12] = [
        Self::Pool,
        Self::Name,
        Self::Target,
        Self::FinalState,
        Self::SelectionPriority,
        Self::PlacementPriority,
        Self::Joint,
        Self::Levels,
        Self::KeepJigsaws,
        Self::Generate,
        Self::Done,
        Self::Cancel,
    ];

    pub(crate) fn index(self) -> usize {
        match self {
            Self::Pool => 0,
            Self::Name => 1,
            Self::Target => 2,
            Self::FinalState => 3,
            Self::SelectionPriority => 4,
            Self::PlacementPriority => 5,
            Self::Joint => 6,
            Self::Levels => 7,
            Self::KeepJigsaws => 8,
            Self::Generate => 9,
            Self::Done => 10,
            Self::Cancel => 11,
        }
    }

    fn text_field_from_index(index: usize) -> Self {
        match index % 6 {
            0 => Self::Pool,
            1 => Self::Name,
            2 => Self::Target,
            3 => Self::FinalState,
            4 => Self::SelectionPriority,
            _ => Self::PlacementPriority,
        }
    }

    pub(crate) fn is_text_field(self) -> bool {
        self.index() < 6
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct JigsawBlockEditorInputState {
    pub(super) pos: BlockPos,
    pub(super) fields: [TextField; 6],
    pub(super) focus: JigsawBlockEditorFocus,
    pub(super) joint: JigsawJoint,
    pub(super) joint_editable: bool,
    pub(super) slider_value_bits: u64,
    pub(super) levels: i32,
    pub(super) levels_can_change_value: bool,
    pub(super) keep_jigsaws: bool,
    pub(super) dragging_levels: bool,
    pub(super) mouse_position: Option<(i32, i32)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct JigsawBlockEditorHudState<'a> {
    pub(crate) fields: &'a [TextField; 6],
    pub(crate) focus_index: usize,
    pub(crate) joint: JigsawJoint,
    pub(crate) joint_editable: bool,
    pub(crate) slider_value_bits: u64,
    pub(crate) levels: i32,
    pub(crate) keep_jigsaws: bool,
    pub(crate) dragging_levels: bool,
    pub(crate) mouse_position: Option<(i32, i32)>,
    pub(crate) controls_enabled: bool,
}

impl JigsawBlockEditorHudState<'_> {
    pub(crate) fn is_joint_focused(&self) -> bool {
        self.focus_index == JigsawBlockEditorFocus::Joint.index()
    }

    pub(crate) fn is_levels_focused(&self) -> bool {
        self.focus_index == JigsawBlockEditorFocus::Levels.index()
    }

    pub(crate) fn is_keep_jigsaws_focused(&self) -> bool {
        self.focus_index == JigsawBlockEditorFocus::KeepJigsaws.index()
    }

    pub(crate) fn is_generate_focused(&self) -> bool {
        self.focus_index == JigsawBlockEditorFocus::Generate.index()
    }

    pub(crate) fn is_done_focused(&self) -> bool {
        self.focus_index == JigsawBlockEditorFocus::Done.index()
    }

    pub(crate) fn is_cancel_focused(&self) -> bool {
        self.focus_index == JigsawBlockEditorFocus::Cancel.index()
    }
}

impl JigsawBlockEditorInputState {
    pub(crate) fn focus_index(&self) -> usize {
        self.focus.index()
    }

    fn focused_field_mut(&mut self) -> Option<&mut TextField> {
        self.fields.get_mut(self.focus.index())
    }

    fn control_is_focusable(&self, control: JigsawBlockEditorFocus) -> bool {
        match control {
            JigsawBlockEditorFocus::Joint => self.joint_editable,
            JigsawBlockEditorFocus::Generate | JigsawBlockEditorFocus::Done => {
                self.controls_enabled()
            }
            _ => true,
        }
    }

    fn set_focus(&mut self, focus: JigsawBlockEditorFocus, allow_slider_arrows: bool) {
        self.focus = focus;
        self.levels_can_change_value =
            focus == JigsawBlockEditorFocus::Levels && allow_slider_arrows;
        if let Some(field) = self.focused_field_mut() {
            field.focus();
        }
    }

    fn step_focus(&mut self, forward: bool, allow_slider_arrows: bool) {
        let len = JigsawBlockEditorFocus::ALL.len();
        let start = self.focus.index();
        for step in 1..=len {
            let next_index = if forward {
                (start + step) % len
            } else {
                (start + len - step) % len
            };
            let candidate = JigsawBlockEditorFocus::ALL[next_index];
            if self.control_is_focusable(candidate) {
                self.set_focus(candidate, allow_slider_arrows);
                return;
            }
        }
    }

    fn set_slider_value(&mut self, value: f64) {
        let clamped = value.clamp(0.0, 1.0);
        self.slider_value_bits = clamped.to_bits();
        self.levels = (clamped * 20.0).floor() as i32;
    }

    fn normalized_resources(&self) -> Option<[String; 3]> {
        Some([
            normalize_resource_location(self.fields[1].text()).ok()?,
            normalize_resource_location(self.fields[2].text()).ok()?,
            normalize_resource_location(self.fields[0].text()).ok()?,
        ])
    }

    fn controls_enabled(&self) -> bool {
        self.normalized_resources().is_some()
    }

    fn set_packet(&self) -> Option<SetJigsawBlock> {
        let [name, target, pool] = self.normalized_resources()?;
        Some(SetJigsawBlock {
            pos: self.pos,
            name,
            target,
            pool,
            final_state: self.fields[3].value().to_vec().into(),
            joint: self.joint,
            selection_priority: parse_priority(&self.fields[4].text()),
            placement_priority: parse_priority(&self.fields[5].text()),
        })
    }

    fn generate_packet(&self) -> JigsawGenerate {
        JigsawGenerate {
            pos: self.pos,
            levels: self.levels,
            keep_jigsaws: self.keep_jigsaws,
        }
    }

    fn update_slider_from_mouse(&mut self, mouse_x: i32, rect: HudCommandBlockEditorRect) {
        let usable = rect.width.saturating_sub(8).max(1);
        let value =
            f64::from(mouse_x.saturating_sub(rect.x.saturating_add(4))) / f64::from(usable);
        self.set_slider_value(value);
    }
}

impl ClientInputState {
    pub(crate) fn jigsaw_block_editor_is_active(&self) -> bool {
        self.screen.jigsaw_block().is_some()
    }

    pub(crate) fn jigsaw_block_editor_hud_state(&self) -> Option<JigsawBlockEditorHudState<'_>> {
        let editor = self.screen.jigsaw_block()?;
        Some(JigsawBlockEditorHudState {
            fields: &editor.fields,
            focus_index: editor.focus.index(),
            joint: editor.joint,
            joint_editable: editor.joint_editable,
            slider_value_bits: editor.slider_value_bits,
            levels: editor.levels,
            keep_jigsaws: editor.keep_jigsaws,
            dragging_levels: editor.dragging_levels,
            mouse_position: editor.mouse_position,
            controls_enabled: editor.controls_enabled(),
        })
    }

    pub(crate) fn open_jigsaw_block_editor(
        &mut self,
        world: &mut WorldStore,
        counters: &mut NetCounters,
        net_commands: &Option<mpsc::Sender<NetCommand>>,
        authoritative: JigsawBlockEditorState,
    ) {
        let data = authoritative.data;
        let editor = JigsawBlockEditorInputState {
            pos: authoritative.pos,
            fields: [
                TextField::with_text(&data.pool, MAX_JIGSAW_RESOURCE_UTF16_UNITS),
                TextField::with_text(&data.name, MAX_JIGSAW_RESOURCE_UTF16_UNITS),
                TextField::with_text(&data.target, MAX_JIGSAW_RESOURCE_UTF16_UNITS),
                TextField::with_value(data.final_state.units(), MAX_JIGSAW_FINAL_STATE_UTF16_UNITS),
                TextField::with_text(
                    &data.selection_priority.to_string(),
                    PRIORITY_FIELD_UTF16_UNITS,
                ),
                TextField::with_text(
                    &data.placement_priority.to_string(),
                    PRIORITY_FIELD_UTF16_UNITS,
                ),
            ],
            focus: JigsawBlockEditorFocus::Pool,
            joint: data.joint,
            joint_editable: authoritative.joint_editable,
            slider_value_bits: 0.0_f64.to_bits(),
            levels: 0,
            levels_can_change_value: false,
            keep_jigsaws: true,
            dragging_levels: false,
            mouse_position: None,
        };
        self.open_editor_screen(Screen::JigsawBlock(editor), world, counters, net_commands);
    }

    pub(crate) fn handle_jigsaw_block_editor_cursor_moved(
        &mut self,
        cursor_position: Option<PhysicalPosition<f64>>,
        surface_size: PhysicalSize<u32>,
    ) -> bool {
        let Some(editor) = self.screen.jigsaw_block_mut() else {
            return false;
        };
        editor.mouse_position = cursor_position.and_then(physical_position_floor_i32);
        if editor.dragging_levels {
            if let Some((mouse_x, _)) = editor.mouse_position {
                editor.update_slider_from_mouse(
                    mouse_x,
                    hud_jigsaw_block_editor_layout(surface_size).levels,
                );
            }
        }
        true
    }

    pub(crate) fn handle_jigsaw_block_editor_key(
        &mut self,
        counters: &mut NetCounters,
        net_commands: &Option<mpsc::Sender<NetCommand>>,
        code: KeyCode,
        pressed: bool,
        clipboard: &mut Option<&mut dyn DebugClipboard>,
    ) -> bool {
        if self.dialog_screen_is_open() || self.screen.jigsaw_block().is_none() {
            return false;
        }
        if !pressed {
            return true;
        }
        if code == KeyCode::Escape {
            self.screen.close();
            return true;
        }
        let modifiers = self.text_field_modifiers();
        let focus = self
            .screen
            .jigsaw_block()
            .expect("checked jigsaw editor")
            .focus;
        if code == KeyCode::Tab {
            let editor = self
                .screen
                .jigsaw_block_mut()
                .expect("checked jigsaw editor");
            // `JigsawBlockEditScreen.java:94-161`, `AbstractSliderButton.java:96-106`:
            // Tab traverses every visible active widget and arms slider arrows on focus.
            editor.step_focus(!modifiers.shift, true);
            return true;
        }
        if focus.is_text_field() {
            if matches!(code, KeyCode::Enter | KeyCode::NumpadEnter) {
                // `JigsawBlockEditScreen.java:209-218`: confirmation submits Done
                // when `doneButton.active` is true.
                self.submit_jigsaw_block(counters, net_commands, false);
                return true;
            }
            let editor = self
                .screen
                .jigsaw_block_mut()
                .expect("checked jigsaw editor");
            if let Some(field) = editor.focused_field_mut() {
                field.key(code, modifiers, clipboard, None);
            }
            return true;
        }

        let is_activation = matches!(code, KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space);
        match focus {
            JigsawBlockEditorFocus::Levels => {
                let editor = self
                    .screen
                    .jigsaw_block_mut()
                    .expect("checked jigsaw editor");
                // `AbstractSliderButton.java:109-126`: selection toggles arrow adjustment;
                // Left/Right adjust by `±1 / (width - 8)` while `canChangeValue` is set.
                if is_activation {
                    editor.levels_can_change_value = !editor.levels_can_change_value;
                } else if editor.levels_can_change_value
                    && matches!(code, KeyCode::ArrowLeft | KeyCode::ArrowRight)
                {
                    let direction = if code == KeyCode::ArrowLeft {
                        -1.0
                    } else {
                        1.0
                    };
                    let current = f64::from_bits(editor.slider_value_bits);
                    editor.set_slider_value(
                        current + direction / JIGSAW_LEVELS_SLIDER_USABLE_WIDTH,
                    );
                } else if matches!(code, KeyCode::ArrowDown | KeyCode::ArrowRight) {
                    editor.step_focus(true, false);
                } else if matches!(code, KeyCode::ArrowUp | KeyCode::ArrowLeft) {
                    editor.step_focus(false, false);
                }
            }
            JigsawBlockEditorFocus::Joint => {
                let editor = self
                    .screen
                    .jigsaw_block_mut()
                    .expect("checked jigsaw editor");
                if is_activation && editor.joint_editable {
                    editor.joint = match editor.joint {
                        JigsawJoint::Rollable => JigsawJoint::Aligned,
                        JigsawJoint::Aligned => JigsawJoint::Rollable,
                    };
                } else if matches!(code, KeyCode::ArrowDown | KeyCode::ArrowRight) {
                    editor.step_focus(true, false);
                } else if matches!(code, KeyCode::ArrowUp | KeyCode::ArrowLeft) {
                    editor.step_focus(false, false);
                }
            }
            JigsawBlockEditorFocus::KeepJigsaws => {
                let editor = self
                    .screen
                    .jigsaw_block_mut()
                    .expect("checked jigsaw editor");
                if is_activation {
                    editor.keep_jigsaws = !editor.keep_jigsaws;
                } else if matches!(code, KeyCode::ArrowDown | KeyCode::ArrowRight) {
                    editor.step_focus(true, false);
                } else if matches!(code, KeyCode::ArrowUp | KeyCode::ArrowLeft) {
                    editor.step_focus(false, false);
                }
            }
            JigsawBlockEditorFocus::Generate => {
                if is_activation {
                    self.submit_jigsaw_block(counters, net_commands, true);
                } else if matches!(code, KeyCode::ArrowDown | KeyCode::ArrowRight) {
                    self.screen
                        .jigsaw_block_mut()
                        .expect("checked jigsaw editor")
                        .step_focus(true, false);
                } else if matches!(code, KeyCode::ArrowUp | KeyCode::ArrowLeft) {
                    self.screen
                        .jigsaw_block_mut()
                        .expect("checked jigsaw editor")
                        .step_focus(false, false);
                }
            }
            JigsawBlockEditorFocus::Done => {
                if is_activation {
                    self.submit_jigsaw_block(counters, net_commands, false);
                } else if matches!(code, KeyCode::ArrowDown | KeyCode::ArrowRight) {
                    self.screen
                        .jigsaw_block_mut()
                        .expect("checked jigsaw editor")
                        .step_focus(true, false);
                } else if matches!(code, KeyCode::ArrowUp | KeyCode::ArrowLeft) {
                    self.screen
                        .jigsaw_block_mut()
                        .expect("checked jigsaw editor")
                        .step_focus(false, false);
                }
            }
            JigsawBlockEditorFocus::Cancel => {
                if is_activation {
                    self.screen.close();
                } else if matches!(code, KeyCode::ArrowDown | KeyCode::ArrowRight) {
                    self.screen
                        .jigsaw_block_mut()
                        .expect("checked jigsaw editor")
                        .step_focus(true, false);
                } else if matches!(code, KeyCode::ArrowUp | KeyCode::ArrowLeft) {
                    self.screen
                        .jigsaw_block_mut()
                        .expect("checked jigsaw editor")
                        .step_focus(false, false);
                }
            }
            _ => unreachable!("text fields handled above"),
        }
        true
    }

    pub(crate) fn handle_jigsaw_block_editor_text(&mut self, text: &str) -> bool {
        if self.dialog_screen_is_open() {
            return false;
        }
        let Some(editor) = self.screen.jigsaw_block_mut() else {
            return false;
        };
        if let Some(field) = editor.focused_field_mut() {
            field.type_text(text, None);
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn handle_jigsaw_block_editor_mouse_input(
        &mut self,
        counters: &mut NetCounters,
        net_commands: &Option<mpsc::Sender<NetCommand>>,
        button: MouseButton,
        state: ElementState,
        cursor_position: Option<PhysicalPosition<f64>>,
        surface_size: PhysicalSize<u32>,
        measurer: &impl CommandSuggestionTextMeasurer,
    ) -> bool {
        let shift_down = self.shift_down();
        let Some(editor) = self.screen.jigsaw_block_mut() else {
            return false;
        };
        editor.mouse_position = cursor_position.and_then(physical_position_floor_i32);
        if matches!((button, state), (MouseButton::Left, ElementState::Released)) {
            editor.dragging_levels = false;
            return true;
        }
        if !matches!((button, state), (MouseButton::Left, ElementState::Pressed)) {
            return true;
        }
        let Some((mouse_x, mouse_y)) = editor.mouse_position else {
            return true;
        };
        let layout = hud_jigsaw_block_editor_layout(surface_size);
        for (index, rect) in layout.fields.into_iter().enumerate() {
            if rect.contains(mouse_x, mouse_y) {
                let focus = JigsawBlockEditorFocus::text_field_from_index(index);
                if editor.focus != focus {
                    editor.set_focus(focus, false);
                }
                if let Some(field) = editor.focused_field_mut() {
                    field.click_bordered(
                        rect,
                        mouse_x,
                        measurer.command_suggestion_glyphs(),
                        shift_down,
                    );
                }
                return true;
            }
        }
        if layout.levels.contains(mouse_x, mouse_y) {
            editor.set_focus(JigsawBlockEditorFocus::Levels, true);
            editor.dragging_levels = true;
            editor.update_slider_from_mouse(mouse_x, layout.levels);
            return true;
        }
        if layout.keep_jigsaws.contains(mouse_x, mouse_y) {
            editor.set_focus(JigsawBlockEditorFocus::KeepJigsaws, false);
            editor.keep_jigsaws = !editor.keep_jigsaws;
            return true;
        }
        if editor.joint_editable && layout.joint.contains(mouse_x, mouse_y) {
            editor.set_focus(JigsawBlockEditorFocus::Joint, false);
            editor.joint = match editor.joint {
                JigsawJoint::Rollable => JigsawJoint::Aligned,
                JigsawJoint::Aligned => JigsawJoint::Rollable,
            };
            return true;
        }
        if layout.cancel.contains(mouse_x, mouse_y) {
            self.screen.close();
            return true;
        }
        let generate = layout.generate.contains(mouse_x, mouse_y);
        if layout.done.contains(mouse_x, mouse_y) || generate {
            self.submit_jigsaw_block(counters, net_commands, generate);
        }
        true
    }

    fn submit_jigsaw_block(
        &mut self,
        counters: &mut NetCounters,
        net_commands: &Option<mpsc::Sender<NetCommand>>,
        generate: bool,
    ) {
        let Some(editor) = self.screen.jigsaw_block() else {
            return;
        };
        let Some(set_packet) = editor.set_packet() else {
            return;
        };
        let generate_packet = editor.generate_packet();
        queue_set_jigsaw_block_command(counters, net_commands, set_packet);
        self.screen.close();
        if generate {
            queue_jigsaw_generate_command(counters, net_commands, generate_packet);
        }
    }
}

fn parse_priority(text: &str) -> i32 {
    text.parse::<i32>().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bbb_client_world::JigsawBlockEntityDataState;

    fn sample_jigsaw(joint_editable: bool) -> JigsawBlockEditorState {
        JigsawBlockEditorState {
            pos: BlockPos { x: 1, y: 64, z: 2 },
            data: JigsawBlockEntityDataState {
                name: "minecraft:name".to_string(),
                target: "minecraft:target".to_string(),
                pool: "minecraft:pool".to_string(),
                final_state: "minecraft:air".to_string().into(),
                joint: JigsawJoint::Rollable,
                selection_priority: 1,
                placement_priority: 2,
            },
            joint_editable,
        }
    }

    #[test]
    fn jigsaw_keyboard_navigation_reaches_all_controls_and_adjusts_levels_slider() {
        let mut world = WorldStore::new();
        let mut input = ClientInputState::new(true);
        let mut counters = NetCounters::default();
        let (tx, mut rx) = mpsc::channel(8);
        let commands = Some(tx);
        let mut clipboard: Option<&mut dyn DebugClipboard> = None;
        input.open_jigsaw_block_editor(&mut world, &mut counters, &commands, sample_jigsaw(true));

        // Tab from Pool (0) across all 6 text fields -> Joint (6).
        for expected in 1..=6 {
            assert!(input.handle_jigsaw_block_editor_key(
                &mut counters,
                &commands,
                KeyCode::Tab,
                true,
                &mut clipboard,
            ));
            assert_eq!(
                input.jigsaw_block_editor_hud_state().unwrap().focus_index,
                expected
            );
        }

        // Text typing on a non-text button is ignored (doesn't corrupt text fields).
        let pool_before = input.jigsaw_block_editor_hud_state().unwrap().fields[0].text();
        assert!(input.handle_jigsaw_block_editor_text("abc"));
        assert_eq!(
            input.jigsaw_block_editor_hud_state().unwrap().fields[0].text(),
            pool_before
        );

        // Space toggles Joint when focused.
        assert!(input.handle_jigsaw_block_editor_key(
            &mut counters,
            &commands,
            KeyCode::Space,
            true,
            &mut clipboard,
        ));
        assert_eq!(
            input.jigsaw_block_editor_hud_state().unwrap().joint,
            JigsawJoint::Aligned
        );

        // Tab -> Levels (7); ArrowRight steps slider by 1 / 92 (5 presses -> level 1).
        assert!(input.handle_jigsaw_block_editor_key(
            &mut counters,
            &commands,
            KeyCode::Tab,
            true,
            &mut clipboard,
        ));
        assert_eq!(
            input.jigsaw_block_editor_hud_state().unwrap().focus_index,
            JigsawBlockEditorFocus::Levels.index()
        );
        for _ in 0..5 {
            assert!(input.handle_jigsaw_block_editor_key(
                &mut counters,
                &commands,
                KeyCode::ArrowRight,
                true,
                &mut clipboard,
            ));
        }
        assert_eq!(input.jigsaw_block_editor_hud_state().unwrap().levels, 1);

        // Tab -> KeepJigsaws (8); Enter toggles keep_jigsaws off.
        assert!(input.handle_jigsaw_block_editor_key(
            &mut counters,
            &commands,
            KeyCode::Tab,
            true,
            &mut clipboard,
        ));
        assert_eq!(
            input.jigsaw_block_editor_hud_state().unwrap().focus_index,
            JigsawBlockEditorFocus::KeepJigsaws.index()
        );
        assert!(input.handle_jigsaw_block_editor_key(
            &mut counters,
            &commands,
            KeyCode::Enter,
            true,
            &mut clipboard,
        ));
        assert!(!input.jigsaw_block_editor_hud_state().unwrap().keep_jigsaws);

        // Tab -> Generate (9); Enter sends SetJigsawBlock + JigsawGenerate and closes.
        assert!(input.handle_jigsaw_block_editor_key(
            &mut counters,
            &commands,
            KeyCode::Tab,
            true,
            &mut clipboard,
        ));
        assert_eq!(
            input.jigsaw_block_editor_hud_state().unwrap().focus_index,
            JigsawBlockEditorFocus::Generate.index()
        );
        assert!(input.handle_jigsaw_block_editor_key(
            &mut counters,
            &commands,
            KeyCode::Enter,
            true,
            &mut clipboard,
        ));
        assert!(!input.jigsaw_block_editor_is_active());
        assert!(matches!(
            rx.try_recv(),
            Ok(NetCommand::SetJigsawBlock(packet)) if packet.joint == JigsawJoint::Aligned
        ));
        assert!(matches!(
            rx.try_recv(),
            Ok(NetCommand::JigsawGenerate(packet)) if packet.levels == 1 && !packet.keep_jigsaws
        ));
    }

    #[test]
    fn jigsaw_keyboard_navigation_skips_hidden_joint_and_cancel_closes_without_packet() {
        let mut world = WorldStore::new();
        let mut input = ClientInputState::new(true);
        let mut counters = NetCounters::default();
        let (tx, mut rx) = mpsc::channel(8);
        let commands = Some(tx);
        let mut clipboard: Option<&mut dyn DebugClipboard> = None;
        input.open_jigsaw_block_editor(&mut world, &mut counters, &commands, sample_jigsaw(false));

        // Shift+Tab from Pool wraps directly to Cancel (11).
        input.set_shift_key(KeyCode::ShiftLeft, true);
        assert!(input.handle_jigsaw_block_editor_key(
            &mut counters,
            &commands,
            KeyCode::Tab,
            true,
            &mut clipboard,
        ));
        input.set_shift_key(KeyCode::ShiftLeft, false);
        assert_eq!(
            input.jigsaw_block_editor_hud_state().unwrap().focus_index,
            JigsawBlockEditorFocus::Cancel.index()
        );
        assert!(input.handle_jigsaw_block_editor_key(
            &mut counters,
            &commands,
            KeyCode::Space,
            true,
            &mut clipboard,
        ));
        assert!(!input.jigsaw_block_editor_is_active());
        assert!(rx.try_recv().is_err());
    }
}
