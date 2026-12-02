//! Vanilla death, exit-confirmation, and trusted-link-confirmation HUD.
//!
//! This module owns the shared draw/hit layout. Native input receives only
//! generation-tagged targets produced from the same rectangles and rich-text
//! runs that are rendered here.

use winit::dpi::PhysicalSize;

use crate::hud::gui_atlas::GuiSprites;

use super::{
    absolute_hud_rect, hud_coded_string_runs, hud_component_runs_width, hud_font_runs_width,
    hud_rich_tooltip_lines, hud_wrap_chat_runs_with_interactions,
    push_hud_component_screen_text_draw, push_hud_component_tooltip, push_hud_debug_options_button,
    push_hud_draw, push_hud_draw_with_uv_and_tint, push_hud_fill_gradient,
    push_hud_screen_text_draw, sanitize_hud_rich_tooltip, HudComponentScreenTextDraw,
    HudComponentTextRun, HudDebugOptionsButtonSprites, HudDrawCommand, HudFontGlyphBook,
    HudFontGlyphMap, HudObfuscatedGlyphPool, HudRichTooltip, HudScreenTextDraw, HudSpriteGpu,
    HudStyledTextRun, HudTextStyle, HudUvRect, HudVertex, HUD_TINT_WHITE,
};

const MAIN_BUTTON_WIDTH: i32 = 200;
const BUTTON_HEIGHT: i32 = 20;
const MAIN_RESPAWN_Y_OFFSET: i32 = 72;
const MAIN_TITLE_Y_OFFSET: i32 = 96;
const TITLE_Y: f32 = 30.0;
const CAUSE_Y: f32 = 85.0;
const SCORE_Y: f32 = 100.0;
const FONT_LINE_HEIGHT: i32 = 9;
const TITLE_SCALE: f32 = 2.0;
const MENU_BACKGROUND_TILE_SIZE: f32 = 32.0;
pub(super) const QUIT_BUTTON_WIDTH: i32 = 150;
const LINK_BUTTON_WIDTH: i32 = 100;
const CONFIRM_BUTTON_GAP: i32 = 4;
const CONFIRM_CHILD_SPACING: i32 = 8;
const CONFIRM_BUTTON_TOP_PADDING: i32 = 16;
const MAX_SCREEN_TEXT_CHARS: usize = 65_536;
const DEATH_BACKGROUND_TOP: [f32; 4] = [80.0 / 255.0, 0.0, 0.0, 96.0 / 255.0];
const DEATH_BACKGROUND_BOTTOM: [f32; 4] =
    [128.0 / 255.0, 48.0 / 255.0, 48.0 / 255.0, 160.0 / 255.0];
const DISABLED_TEXT_TINT: [f32; 4] = [0.63, 0.63, 0.63, 1.0];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HudDeathScreenButton {
    Respawn,
    TitleScreen,
    QuitTitleScreen,
    QuitRespawn,
    LinkOpen,
    LinkCopy,
    LinkCancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HudDeathScreenHitTargetKind {
    Button(HudDeathScreenButton),
    CauseLink { run_index: u16 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HudDeathScreenHitTarget {
    pub generation: u64,
    pub kind: HudDeathScreenHitTargetKind,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HudDeathMainScreen {
    pub generation: u64,
    pub title: String,
    pub cause_runs: Vec<HudComponentTextRun>,
    /// Canonical component-run index for each visual cause run. Non-links are
    /// `None`; native input revalidates every `Some` index before acting.
    pub cause_link_run_indices: Vec<Option<u16>>,
    /// Hover tooltip for each visual cause run (`DeathScreen.java:116-127`).
    pub cause_tooltips: Vec<Option<HudRichTooltip>>,
    pub cursor_position: Option<(i32, i32)>,
    pub advanced_item_tooltips: bool,
    pub score_runs: Vec<HudComponentTextRun>,
    pub respawn_label: String,
    pub title_screen_label: String,
    pub buttons_active: bool,
    pub focused: HudDeathScreenButton,
    pub hovered: Option<HudDeathScreenButton>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HudDeathQuitConfirmationScreen {
    pub generation: u64,
    pub title: String,
    pub title_screen_label: String,
    pub respawn_label: String,
    pub buttons_active: bool,
    pub focused: HudDeathScreenButton,
    pub hovered: Option<HudDeathScreenButton>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HudDeathLinkConfirmationScreen {
    pub generation: u64,
    pub title: String,
    pub message: String,
    pub open_label: String,
    pub copy_label: String,
    pub cancel_label: String,
    pub focused: HudDeathScreenButton,
    pub hovered: Option<HudDeathScreenButton>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum HudDeathScreen {
    Main(HudDeathMainScreen),
    QuitConfirmation(HudDeathQuitConfirmationScreen),
    LinkConfirmation(HudDeathLinkConfirmationScreen),
}

impl HudDeathScreen {
    pub fn generation(&self) -> u64 {
        match self {
            Self::Main(screen) => screen.generation,
            Self::QuitConfirmation(screen) => screen.generation,
            Self::LinkConfirmation(screen) => screen.generation,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ButtonRect {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

impl ButtonRect {
    pub(super) fn contains(self, position: (f64, f64)) -> bool {
        position.0 >= f64::from(self.x)
            && position.1 >= f64::from(self.y)
            && position.0 < f64::from(self.x.saturating_add(self.width))
            && position.1 < f64::from(self.y.saturating_add(self.height))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct ConfirmationLayout {
    title_lines: Vec<Vec<HudStyledTextRun>>,
    message_lines: Vec<Vec<HudStyledTextRun>>,
    content_y: i32,
    title_x: i32,
    message_center_x: i32,
    pub(super) buttons: Vec<ButtonRect>,
}

pub(super) fn sanitize_hud_death_screen(screen: HudDeathScreen) -> Option<HudDeathScreen> {
    Some(match screen {
        HudDeathScreen::Main(mut screen) => {
            sanitize_string(&mut screen.title);
            sanitize_component_runs(&mut screen.cause_runs);
            screen
                .cause_link_run_indices
                .truncate(screen.cause_runs.len());
            screen
                .cause_link_run_indices
                .resize(screen.cause_runs.len(), None);
            screen.cause_tooltips.truncate(screen.cause_runs.len());
            for tooltip in &mut screen.cause_tooltips {
                *tooltip = tooltip.take().and_then(sanitize_hud_rich_tooltip);
            }
            screen.cause_tooltips.resize(screen.cause_runs.len(), None);
            sanitize_component_runs(&mut screen.score_runs);
            sanitize_string(&mut screen.respawn_label);
            sanitize_string(&mut screen.title_screen_label);
            if !matches!(
                screen.focused,
                HudDeathScreenButton::Respawn | HudDeathScreenButton::TitleScreen
            ) {
                screen.focused = HudDeathScreenButton::Respawn;
            }
            screen.hovered = screen.hovered.filter(|button| {
                matches!(
                    button,
                    HudDeathScreenButton::Respawn | HudDeathScreenButton::TitleScreen
                )
            });
            HudDeathScreen::Main(screen)
        }
        HudDeathScreen::QuitConfirmation(mut screen) => {
            sanitize_string(&mut screen.title);
            sanitize_string(&mut screen.title_screen_label);
            sanitize_string(&mut screen.respawn_label);
            if !matches!(
                screen.focused,
                HudDeathScreenButton::QuitTitleScreen | HudDeathScreenButton::QuitRespawn
            ) {
                screen.focused = HudDeathScreenButton::QuitTitleScreen;
            }
            screen.hovered = screen.hovered.filter(|button| {
                matches!(
                    button,
                    HudDeathScreenButton::QuitTitleScreen | HudDeathScreenButton::QuitRespawn
                )
            });
            HudDeathScreen::QuitConfirmation(screen)
        }
        HudDeathScreen::LinkConfirmation(mut screen) => {
            sanitize_string(&mut screen.title);
            sanitize_string(&mut screen.message);
            sanitize_string(&mut screen.open_label);
            sanitize_string(&mut screen.copy_label);
            sanitize_string(&mut screen.cancel_label);
            if !matches!(
                screen.focused,
                HudDeathScreenButton::LinkOpen
                    | HudDeathScreenButton::LinkCopy
                    | HudDeathScreenButton::LinkCancel
            ) {
                screen.focused = HudDeathScreenButton::LinkOpen;
            }
            screen.hovered = screen.hovered.filter(|button| {
                matches!(
                    button,
                    HudDeathScreenButton::LinkOpen
                        | HudDeathScreenButton::LinkCopy
                        | HudDeathScreenButton::LinkCancel
                )
            });
            HudDeathScreen::LinkConfirmation(screen)
        }
    })
}

fn sanitize_string(value: &mut String) {
    if value.chars().count() > MAX_SCREEN_TEXT_CHARS {
        *value = value.chars().take(MAX_SCREEN_TEXT_CHARS).collect();
    }
}

fn sanitize_component_runs(runs: &mut Vec<HudComponentTextRun>) {
    runs.truncate(MAX_SCREEN_TEXT_CHARS);
    let mut remaining = MAX_SCREEN_TEXT_CHARS;
    for run in runs {
        if run.visual.text.chars().count() > remaining {
            run.visual.text = run.visual.text.chars().take(remaining).collect();
        }
        remaining = remaining.saturating_sub(run.visual.text.chars().count());
    }
}

pub(super) fn hud_death_screen_hit_target_at(
    screen: &HudDeathScreen,
    fonts: &HudFontGlyphBook,
    surface_size: PhysicalSize<u32>,
    position: (f64, f64),
) -> Option<HudDeathScreenHitTarget> {
    let glyphs = fonts.glyphs(None);
    let generation = screen.generation();
    let kind = match screen {
        HudDeathScreen::Main(screen) => {
            if let Some(run_index) = cause_link_at(screen, fonts, surface_size, position) {
                HudDeathScreenHitTargetKind::CauseLink { run_index }
            } else {
                if !screen.buttons_active {
                    return None;
                }
                let (respawn, title) = main_button_rects(surface_size);
                let button = [
                    (HudDeathScreenButton::Respawn, respawn),
                    (HudDeathScreenButton::TitleScreen, title),
                ]
                .into_iter()
                .find_map(|(button, rect)| rect.contains(position).then_some(button))?;
                HudDeathScreenHitTargetKind::Button(button)
            }
        }
        HudDeathScreen::QuitConfirmation(screen) => {
            if !screen.buttons_active {
                return None;
            }
            let layout = quit_confirmation_layout(screen, glyphs, surface_size);
            let button = [
                HudDeathScreenButton::QuitTitleScreen,
                HudDeathScreenButton::QuitRespawn,
            ]
            .into_iter()
            .zip(layout.buttons)
            .find_map(|(button, rect)| rect.contains(position).then_some(button))?;
            HudDeathScreenHitTargetKind::Button(button)
        }
        HudDeathScreen::LinkConfirmation(screen) => {
            let layout = link_confirmation_layout(screen, glyphs, surface_size);
            let button = [
                HudDeathScreenButton::LinkOpen,
                HudDeathScreenButton::LinkCopy,
                HudDeathScreenButton::LinkCancel,
            ]
            .into_iter()
            .zip(layout.buttons)
            .find_map(|(button, rect)| rect.contains(position).then_some(button))?;
            HudDeathScreenHitTargetKind::Button(button)
        }
    };
    Some(HudDeathScreenHitTarget { generation, kind })
}

fn cause_run_index_at(
    screen: &HudDeathMainScreen,
    fonts: &HudFontGlyphBook,
    surface_size: PhysicalSize<u32>,
    position: (f64, f64),
) -> Option<usize> {
    if position.1 < f64::from(CAUSE_Y) || position.1 >= f64::from(CAUSE_Y + 9.0) {
        return None;
    }
    let total_width = hud_component_runs_width(&screen.cause_runs, fonts)?;
    let mut x = surface_size.width.max(1) as f64 * 0.5 - f64::from(total_width) * 0.5;
    for (index, run) in screen.cause_runs.iter().enumerate() {
        let width = hud_component_runs_width(std::slice::from_ref(run), fonts)?;
        let next_x = x + f64::from(width);
        if position.0 >= x && position.0 < next_x {
            return Some(index);
        }
        x = next_x;
    }
    None
}

fn cause_link_at(
    screen: &HudDeathMainScreen,
    fonts: &HudFontGlyphBook,
    surface_size: PhysicalSize<u32>,
    position: (f64, f64),
) -> Option<u16> {
    let index = cause_run_index_at(screen, fonts, surface_size, position)?;
    screen.cause_link_run_indices.get(index).copied().flatten()
}

fn cause_tooltip_at<'a>(
    screen: &'a HudDeathMainScreen,
    fonts: &HudFontGlyphBook,
    surface_size: PhysicalSize<u32>,
    position: (f64, f64),
) -> Option<&'a HudRichTooltip> {
    let index = cause_run_index_at(screen, fonts, surface_size, position)?;
    screen
        .cause_tooltips
        .get(index)
        .and_then(Option::as_ref)
        .filter(|tooltip| {
            !hud_rich_tooltip_lines(tooltip, screen.advanced_item_tooltips).is_empty()
        })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn push_hud_death_screen<'a>(
    vertices: &mut Vec<HudVertex>,
    commands: &mut Vec<HudDrawCommand<'a>>,
    white_pixel: &'a HudSpriteGpu,
    inworld_menu_background: Option<&'a HudSpriteGpu>,
    button_sprites: HudDebugOptionsButtonSprites<'a>,
    tooltip_background: Option<&'a HudSpriteGpu>,
    tooltip_frame: Option<&'a HudSpriteGpu>,
    gui_sprites: &'a GuiSprites,
    font_atlas: Option<&'a HudSpriteGpu>,
    fonts: &HudFontGlyphBook,
    obfuscated_pool: &HudObfuscatedGlyphPool,
    frame_index: u64,
    surface_size: PhysicalSize<u32>,
    screen: &HudDeathScreen,
) {
    match screen {
        HudDeathScreen::Main(_) | HudDeathScreen::QuitConfirmation(_) => {
            push_death_background(vertices, commands, surface_size);
        }
        HudDeathScreen::LinkConfirmation(_) => {
            push_menu_background(
                vertices,
                commands,
                white_pixel,
                inworld_menu_background,
                surface_size,
            );
        }
    }
    let Some(font_atlas) = font_atlas else {
        return;
    };
    let glyphs = fonts.glyphs(None);
    match screen {
        HudDeathScreen::Main(screen) => push_main(
            vertices,
            commands,
            white_pixel,
            button_sprites,
            tooltip_background,
            tooltip_frame,
            gui_sprites,
            font_atlas,
            fonts,
            glyphs,
            obfuscated_pool,
            frame_index,
            surface_size,
            screen,
        ),
        HudDeathScreen::QuitConfirmation(screen) => push_quit_confirmation(
            vertices,
            commands,
            white_pixel,
            button_sprites,
            font_atlas,
            glyphs,
            obfuscated_pool,
            frame_index,
            surface_size,
            screen,
        ),
        HudDeathScreen::LinkConfirmation(screen) => push_link_confirmation(
            vertices,
            commands,
            white_pixel,
            button_sprites,
            font_atlas,
            glyphs,
            obfuscated_pool,
            frame_index,
            surface_size,
            screen,
        ),
    }
}

fn push_death_background(
    vertices: &mut Vec<HudVertex>,
    commands: &mut Vec<HudDrawCommand<'_>>,
    surface_size: PhysicalSize<u32>,
) {
    push_hud_fill_gradient(
        vertices,
        commands,
        surface_size,
        absolute_hud_rect(
            0.0,
            0.0,
            surface_size.width.max(1),
            surface_size.height.max(1),
        ),
        DEATH_BACKGROUND_TOP,
        DEATH_BACKGROUND_BOTTOM,
    );
}

pub(super) fn push_menu_background<'a>(
    vertices: &mut Vec<HudVertex>,
    commands: &mut Vec<HudDrawCommand<'a>>,
    white_pixel: &'a HudSpriteGpu,
    background: Option<&'a HudSpriteGpu>,
    surface_size: PhysicalSize<u32>,
) {
    let Some(background) = background else {
        push_hud_draw(
            vertices,
            commands,
            white_pixel,
            surface_size,
            absolute_hud_rect(
                0.0,
                0.0,
                surface_size.width.max(1),
                surface_size.height.max(1),
            ),
        );
        return;
    };
    push_hud_draw_with_uv_and_tint(
        vertices,
        commands,
        background,
        surface_size,
        absolute_hud_rect(
            0.0,
            0.0,
            surface_size.width.max(1),
            surface_size.height.max(1),
        ),
        HudUvRect {
            min: [0.0, 0.0],
            max: [
                surface_size.width as f32 / MENU_BACKGROUND_TILE_SIZE,
                surface_size.height as f32 / MENU_BACKGROUND_TILE_SIZE,
            ],
        },
        HUD_TINT_WHITE,
    );
}

#[allow(clippy::too_many_arguments)]
fn push_main<'a>(
    vertices: &mut Vec<HudVertex>,
    commands: &mut Vec<HudDrawCommand<'a>>,
    white_pixel: &'a HudSpriteGpu,
    button_sprites: HudDebugOptionsButtonSprites<'a>,
    tooltip_background: Option<&'a HudSpriteGpu>,
    tooltip_frame: Option<&'a HudSpriteGpu>,
    gui_sprites: &'a GuiSprites,
    font_atlas: &'a HudSpriteGpu,
    fonts: &HudFontGlyphBook,
    glyphs: &HudFontGlyphMap,
    obfuscated_pool: &HudObfuscatedGlyphPool,
    frame_index: u64,
    surface_size: PhysicalSize<u32>,
    screen: &HudDeathMainScreen,
) {
    let title_runs = hud_coded_string_runs(&screen.title);
    push_centered_runs(
        vertices,
        commands,
        white_pixel,
        font_atlas,
        glyphs,
        obfuscated_pool,
        frame_index,
        surface_size,
        &title_runs,
        TITLE_Y * TITLE_SCALE,
        TITLE_SCALE,
    );
    push_centered_component_runs(
        vertices,
        commands,
        white_pixel,
        font_atlas,
        fonts,
        frame_index,
        surface_size,
        &screen.cause_runs,
        CAUSE_Y,
        1.0,
    );
    push_centered_component_runs(
        vertices,
        commands,
        white_pixel,
        font_atlas,
        fonts,
        frame_index,
        surface_size,
        &screen.score_runs,
        SCORE_Y,
        1.0,
    );
    let (respawn, title) = main_button_rects(surface_size);
    for (button, rect, label) in [
        (
            HudDeathScreenButton::Respawn,
            respawn,
            hud_coded_string_runs(&screen.respawn_label),
        ),
        (
            HudDeathScreenButton::TitleScreen,
            title,
            hud_coded_string_runs(&screen.title_screen_label),
        ),
    ] {
        push_button(
            vertices,
            commands,
            white_pixel,
            button_sprites,
            font_atlas,
            glyphs,
            obfuscated_pool,
            frame_index,
            surface_size,
            rect,
            &label,
            screen.buttons_active,
            screen.hovered == Some(button) || screen.focused == button,
        );
    }
    if let Some((x, y)) = screen.cursor_position {
        if let Some(tooltip) =
            cause_tooltip_at(screen, fonts, surface_size, (f64::from(x), f64::from(y)))
        {
            push_hud_component_tooltip(
                vertices,
                commands,
                white_pixel,
                tooltip_background,
                tooltip_frame,
                gui_sprites,
                font_atlas,
                fonts,
                frame_index,
                surface_size,
                tooltip,
                screen.advanced_item_tooltips,
                x,
                y,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn push_quit_confirmation<'a>(
    vertices: &mut Vec<HudVertex>,
    commands: &mut Vec<HudDrawCommand<'a>>,
    white_pixel: &'a HudSpriteGpu,
    button_sprites: HudDebugOptionsButtonSprites<'a>,
    font_atlas: &'a HudSpriteGpu,
    glyphs: &HudFontGlyphMap,
    obfuscated_pool: &HudObfuscatedGlyphPool,
    frame_index: u64,
    surface_size: PhysicalSize<u32>,
    screen: &HudDeathQuitConfirmationScreen,
) {
    let layout = quit_confirmation_layout(screen, glyphs, surface_size);
    push_confirmation_text(
        vertices,
        commands,
        white_pixel,
        font_atlas,
        glyphs,
        obfuscated_pool,
        frame_index,
        surface_size,
        &layout,
    );
    for (button, rect, label) in [
        (
            HudDeathScreenButton::QuitTitleScreen,
            layout.buttons[0],
            hud_coded_string_runs(&screen.title_screen_label),
        ),
        (
            HudDeathScreenButton::QuitRespawn,
            layout.buttons[1],
            hud_coded_string_runs(&screen.respawn_label),
        ),
    ] {
        push_button(
            vertices,
            commands,
            white_pixel,
            button_sprites,
            font_atlas,
            glyphs,
            obfuscated_pool,
            frame_index,
            surface_size,
            rect,
            &label,
            screen.buttons_active,
            screen.hovered == Some(button) || screen.focused == button,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn push_link_confirmation<'a>(
    vertices: &mut Vec<HudVertex>,
    commands: &mut Vec<HudDrawCommand<'a>>,
    white_pixel: &'a HudSpriteGpu,
    button_sprites: HudDebugOptionsButtonSprites<'a>,
    font_atlas: &'a HudSpriteGpu,
    glyphs: &HudFontGlyphMap,
    obfuscated_pool: &HudObfuscatedGlyphPool,
    frame_index: u64,
    surface_size: PhysicalSize<u32>,
    screen: &HudDeathLinkConfirmationScreen,
) {
    let layout = link_confirmation_layout(screen, glyphs, surface_size);
    push_confirmation_text(
        vertices,
        commands,
        white_pixel,
        font_atlas,
        glyphs,
        obfuscated_pool,
        frame_index,
        surface_size,
        &layout,
    );
    for (index, (button, label)) in [
        (
            HudDeathScreenButton::LinkOpen,
            hud_coded_string_runs(&screen.open_label),
        ),
        (
            HudDeathScreenButton::LinkCopy,
            hud_coded_string_runs(&screen.copy_label),
        ),
        (
            HudDeathScreenButton::LinkCancel,
            hud_coded_string_runs(&screen.cancel_label),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        push_button(
            vertices,
            commands,
            white_pixel,
            button_sprites,
            font_atlas,
            glyphs,
            obfuscated_pool,
            frame_index,
            surface_size,
            layout.buttons[index],
            &label,
            true,
            screen.hovered == Some(button) || screen.focused == button,
        );
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn push_confirmation_text<'a>(
    vertices: &mut Vec<HudVertex>,
    commands: &mut Vec<HudDrawCommand<'a>>,
    white_pixel: &'a HudSpriteGpu,
    font_atlas: &'a HudSpriteGpu,
    glyphs: &HudFontGlyphMap,
    obfuscated_pool: &HudObfuscatedGlyphPool,
    frame_index: u64,
    surface_size: PhysicalSize<u32>,
    layout: &ConfirmationLayout,
) {
    for (lines, top, title) in [
        (&layout.title_lines, layout.content_y, true),
        (
            &layout.message_lines,
            layout.content_y + FONT_LINE_HEIGHT + CONFIRM_CHILD_SPACING,
            false,
        ),
    ] {
        for (index, runs) in lines.iter().enumerate() {
            let width = hud_font_runs_width(runs, glyphs).unwrap_or(0);
            let x = if title {
                layout.title_x
            } else {
                layout.message_center_x - width / 2
            };
            push_hud_screen_text_draw(
                vertices,
                commands,
                white_pixel,
                font_atlas,
                glyphs,
                obfuscated_pool,
                frame_index,
                surface_size,
                &HudScreenTextDraw {
                    runs,
                    origin: (x as f32, (top + index as i32 * FONT_LINE_HEIGHT) as f32),
                    scale: 1.0,
                    tint: HUD_TINT_WHITE,
                    backdrop_opacity: 0.0,
                },
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn push_centered_runs<'a>(
    vertices: &mut Vec<HudVertex>,
    commands: &mut Vec<HudDrawCommand<'a>>,
    white_pixel: &'a HudSpriteGpu,
    font_atlas: &'a HudSpriteGpu,
    glyphs: &HudFontGlyphMap,
    obfuscated_pool: &HudObfuscatedGlyphPool,
    frame_index: u64,
    surface_size: PhysicalSize<u32>,
    runs: &[HudStyledTextRun],
    y: f32,
    scale: f32,
) {
    if runs.is_empty() {
        return;
    }
    let width = hud_font_runs_width(runs, glyphs).unwrap_or(0) as f32 * scale;
    let x = surface_size.width.max(1) as f32 * 0.5 - width * 0.5;
    push_hud_screen_text_draw(
        vertices,
        commands,
        white_pixel,
        font_atlas,
        glyphs,
        obfuscated_pool,
        frame_index,
        surface_size,
        &HudScreenTextDraw {
            runs,
            origin: (x, y),
            scale,
            tint: HUD_TINT_WHITE,
            backdrop_opacity: 0.0,
        },
    );
}

#[allow(clippy::too_many_arguments)]
fn push_centered_component_runs<'a>(
    vertices: &mut Vec<HudVertex>,
    commands: &mut Vec<HudDrawCommand<'a>>,
    white_pixel: &'a HudSpriteGpu,
    font_atlas: &'a HudSpriteGpu,
    fonts: &HudFontGlyphBook,
    frame_index: u64,
    surface_size: PhysicalSize<u32>,
    runs: &[HudComponentTextRun],
    y: f32,
    scale: f32,
) {
    if runs.is_empty() {
        return;
    }
    let width = hud_component_runs_width(runs, fonts).unwrap_or(0) as f32 * scale;
    let x = surface_size.width.max(1) as f32 * 0.5 - width * 0.5;
    push_hud_component_screen_text_draw(
        vertices,
        commands,
        white_pixel,
        font_atlas,
        fonts,
        frame_index,
        surface_size,
        &HudComponentScreenTextDraw {
            runs,
            origin: (x, y),
            scale,
            tint: HUD_TINT_WHITE,
            backdrop_opacity: 0.0,
        },
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn push_button<'a>(
    vertices: &mut Vec<HudVertex>,
    commands: &mut Vec<HudDrawCommand<'a>>,
    white_pixel: &'a HudSpriteGpu,
    button_sprites: HudDebugOptionsButtonSprites<'a>,
    font_atlas: &'a HudSpriteGpu,
    glyphs: &HudFontGlyphMap,
    obfuscated_pool: &HudObfuscatedGlyphPool,
    frame_index: u64,
    surface_size: PhysicalSize<u32>,
    rect: ButtonRect,
    label: &[HudStyledTextRun],
    active: bool,
    highlighted: bool,
) {
    push_hud_debug_options_button(
        vertices,
        commands,
        white_pixel,
        font_atlas,
        glyphs,
        obfuscated_pool,
        frame_index,
        surface_size,
        rect.x,
        rect.y,
        rect.width,
        rect.height,
        label,
        active,
        active && highlighted,
        if active {
            HUD_TINT_WHITE
        } else {
            DISABLED_TEXT_TINT
        },
        button_sprites,
    );
}

fn main_button_rects(surface_size: PhysicalSize<u32>) -> (ButtonRect, ButtonRect) {
    let width = i32::try_from(surface_size.width).unwrap_or(i32::MAX);
    let height = i32::try_from(surface_size.height).unwrap_or(i32::MAX);
    let x = width / 2 - MAIN_BUTTON_WIDTH / 2;
    let rect = |y_offset| ButtonRect {
        x,
        y: height / 4 + y_offset,
        width: MAIN_BUTTON_WIDTH,
        height: BUTTON_HEIGHT,
    };
    (rect(MAIN_RESPAWN_Y_OFFSET), rect(MAIN_TITLE_Y_OFFSET))
}

fn quit_confirmation_layout(
    screen: &HudDeathQuitConfirmationScreen,
    glyphs: &HudFontGlyphMap,
    surface_size: PhysicalSize<u32>,
) -> ConfirmationLayout {
    confirmation_layout(
        &screen.title,
        "",
        QUIT_BUTTON_WIDTH,
        2,
        glyphs,
        surface_size,
    )
}

fn link_confirmation_layout(
    screen: &HudDeathLinkConfirmationScreen,
    glyphs: &HudFontGlyphMap,
    surface_size: PhysicalSize<u32>,
) -> ConfirmationLayout {
    confirmation_layout(
        &screen.title,
        &screen.message,
        LINK_BUTTON_WIDTH,
        3,
        glyphs,
        surface_size,
    )
}

pub(super) fn confirmation_layout(
    title: &str,
    message: &str,
    button_width: i32,
    button_count: i32,
    glyphs: &HudFontGlyphMap,
    surface_size: PhysicalSize<u32>,
) -> ConfirmationLayout {
    let max_width = surface_size.width.saturating_sub(50).max(1);
    // ConfirmScreen uses an unbounded StringWidget title and a 15-row message.
    let title_lines = vec![vec![HudStyledTextRun {
        text: title.to_string(),
        style: HudTextStyle::default(),
        color: None,
        shadow_color: None,
    }]];
    let mut message_lines = wrap_text(message, max_width, glyphs, usize::MAX);
    if message_lines.len() > 15 {
        message_lines.truncate(15);
        let last = message_lines.last_mut().unwrap();
        // MultiLineLabel shortens the last visible line before appending an ellipsis.
        let available = hud_font_runs_width(last, glyphs).unwrap_or(0)
            - super::hud_raw_string_width("...", glyphs);
        let mut remaining = available as f32;
        let mut prefix = Vec::new();
        for run in last.iter() {
            let mut text = String::new();
            let mut stopped = false;
            for ch in run.text.chars() {
                remaining -= super::hud_font_glyph(ch, glyphs).styled_advance_f32(run.style);
                if remaining < 0.0 {
                    stopped = true;
                    break;
                }
                text.push(ch);
            }
            if !text.is_empty() {
                prefix.push(HudStyledTextRun {
                    text,
                    ..run.clone()
                });
            }
            if stopped {
                break;
            }
        }
        prefix.push(HudStyledTextRun {
            text: "...".into(),
            style: HudTextStyle::default(),
            color: None,
            shadow_color: None,
        });
        *last = prefix;
    }
    let ConfirmationGeometry {
        content_y,
        title_x,
        message_center_x,
        buttons,
    } = confirmation_geometry(
        hud_font_runs_width(&title_lines[0], glyphs).unwrap_or(0),
        message_lines
            .iter()
            .map(|runs| hud_font_runs_width(runs, glyphs).unwrap_or(0))
            .max()
            .unwrap_or(0),
        lines_height(&message_lines),
        button_width,
        button_count,
        surface_size,
    );
    ConfirmationLayout {
        title_lines,
        message_lines,
        content_y,
        title_x,
        message_center_x,
        buttons,
    }
}

pub(super) struct ConfirmationGeometry {
    pub(super) content_y: i32,
    pub(super) title_x: i32,
    pub(super) message_center_x: i32,
    pub(super) buttons: Vec<ButtonRect>,
}

pub(super) fn confirmation_geometry(
    title_width: i32,
    message_width: i32,
    message_height: i32,
    button_width: i32,
    button_count: i32,
    surface_size: PhysicalSize<u32>,
) -> ConfirmationGeometry {
    let content_height = FONT_LINE_HEIGHT
        .saturating_add(CONFIRM_CHILD_SPACING)
        .saturating_add(message_height)
        .saturating_add(CONFIRM_CHILD_SPACING)
        .saturating_add(CONFIRM_BUTTON_TOP_PADDING)
        .saturating_add(BUTTON_HEIGHT);
    let surface_width = i32::try_from(surface_size.width).unwrap_or(i32::MAX);
    let surface_height = i32::try_from(surface_size.height).unwrap_or(i32::MAX);
    let content_y = (surface_height - content_height) / 2;
    let buttons_width = button_width
        .saturating_mul(button_count)
        .saturating_add(CONFIRM_BUTTON_GAP.saturating_mul(button_count.saturating_sub(1)));
    // MultiLineLabel caps widget width even when an ellipsis exceeds it.
    let message_width = message_width.min(surface_width.saturating_sub(50));
    let content_width = title_width.max(message_width).max(buttons_width);
    let content_x = (surface_width - content_width) / 2;
    let title_x = content_x + (content_width - title_width) / 2;
    let message_center_x = content_x + (content_width - message_width) / 2 + message_width / 2;
    let button_x = content_x + (content_width - buttons_width) / 2;
    let button_y = content_y
        .saturating_add(content_height)
        .saturating_sub(BUTTON_HEIGHT);
    let buttons = (0..button_count)
        .map(|index| ButtonRect {
            x: button_x.saturating_add(
                index.saturating_mul(button_width.saturating_add(CONFIRM_BUTTON_GAP)),
            ),
            y: button_y,
            width: button_width,
            height: BUTTON_HEIGHT,
        })
        .collect();
    ConfirmationGeometry {
        content_y,
        title_x,
        message_center_x,
        buttons,
    }
}

fn wrap_text(
    text: &str,
    max_width: u32,
    glyphs: &HudFontGlyphMap,
    max_rows: usize,
) -> Vec<Vec<HudStyledTextRun>> {
    if text.is_empty() {
        return Vec::new();
    }
    let runs = [HudStyledTextRun {
        shadow_color: None,
        text: text.to_string(),
        style: HudTextStyle::default(),
        color: None,
    }];
    let mut lines = hud_wrap_chat_runs_with_interactions(&runs, &[], max_width.max(1), glyphs)
        .into_iter()
        .map(|line| line.runs)
        .collect::<Vec<_>>();
    lines.truncate(max_rows);
    lines
}

fn lines_height(lines: &[Vec<HudStyledTextRun>]) -> i32 {
    i32::try_from(lines.len())
        .unwrap_or(i32::MAX)
        .saturating_mul(FONT_LINE_HEIGHT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hud::HudAsciiGlyph;

    fn glyphs_for(text: &str) -> HudFontGlyphMap {
        let mut glyphs = HudFontGlyphMap::new();
        let glyph = HudAsciiGlyph {
            width: 5,
            height: 8,
            advance: 6.0,
            ..HudAsciiGlyph::default()
        };
        for ch in text.chars().chain(std::iter::once('?')) {
            glyphs.insert_first_wins(ch, glyph);
        }
        glyphs
    }

    fn main_screen(buttons_active: bool) -> HudDeathScreen {
        HudDeathScreen::Main(HudDeathMainScreen {
            generation: 7,
            title: "You Died!".to_string(),
            cause_runs: vec![
                HudComponentTextRun::plain("fell "),
                HudComponentTextRun::plain("here"),
            ],
            cause_link_run_indices: vec![None, Some(4)],
            cause_tooltips: vec![None, None],
            cursor_position: None,
            advanced_item_tooltips: false,
            score_runs: vec![HudComponentTextRun::plain("Score: 9")],
            respawn_label: "Respawn".to_string(),
            title_screen_label: "Title Screen".to_string(),
            buttons_active,
            focused: HudDeathScreenButton::Respawn,
            hovered: None,
        })
    }

    #[test]
    fn hud_death_screen_main_uses_vanilla_button_rects_and_activation_delay() {
        let size = PhysicalSize::new(320, 240);
        let fonts = HudFontGlyphBook::from(glyphs_for("fell here"));
        let inactive = main_screen(false);
        assert_eq!(
            hud_death_screen_hit_target_at(&inactive, &fonts, size, (160.0, 137.0)),
            None
        );
        let active = main_screen(true);
        assert_eq!(
            hud_death_screen_hit_target_at(&active, &fonts, size, (160.0, 137.0)),
            Some(HudDeathScreenHitTarget {
                generation: 7,
                kind: HudDeathScreenHitTargetKind::Button(HudDeathScreenButton::Respawn),
            })
        );
        assert_eq!(
            hud_death_screen_hit_target_at(&active, &fonts, size, (160.0, 161.0)),
            Some(HudDeathScreenHitTarget {
                generation: 7,
                kind: HudDeathScreenHitTargetKind::Button(HudDeathScreenButton::TitleScreen),
            })
        );
    }

    #[test]
    fn hud_death_screen_cause_link_uses_centered_visual_run_and_canonical_index() {
        let size = PhysicalSize::new(320, 240);
        let default = glyphs_for("fell here");
        let mut wide = HudFontGlyphMap::new();
        for ch in "here".chars() {
            wide.insert_first_wins(
                ch,
                HudAsciiGlyph {
                    width: 9,
                    height: 8,
                    advance: 10.0,
                    ..HudAsciiGlyph::default()
                },
            );
        }
        let fonts = HudFontGlyphBook::from_fonts(
            "minecraft:default",
            std::collections::BTreeMap::from([
                ("example:wide".to_string(), wide),
                ("minecraft:default".to_string(), default),
            ]),
        );
        let mut screen = main_screen(false);
        let HudDeathScreen::Main(main) = &mut screen else {
            unreachable!()
        };
        main.cause_runs[1].font = Some("example:wide".to_string());
        // Total width 70, first run 30: the custom-font linked run starts at x=155.
        assert_eq!(
            hud_death_screen_hit_target_at(&screen, &fonts, size, (158.0, 88.0)),
            Some(HudDeathScreenHitTarget {
                generation: 7,
                kind: HudDeathScreenHitTargetKind::CauseLink { run_index: 4 },
            })
        );
        assert_eq!(
            hud_death_screen_hit_target_at(&screen, &fonts, size, (150.0, 88.0)),
            None
        );
    }

    #[test]
    fn hud_death_screen_confirmation_layouts_use_vanilla_button_widths() {
        let size = PhysicalSize::new(400, 300);
        let glyphs = glyphs_for("Are you sure? open copy cancel");
        let quit = HudDeathQuitConfirmationScreen {
            generation: 1,
            title: "Are you sure?".to_string(),
            title_screen_label: "Title Screen".to_string(),
            respawn_label: "Respawn".to_string(),
            buttons_active: true,
            focused: HudDeathScreenButton::QuitTitleScreen,
            hovered: None,
        };
        let quit_layout = quit_confirmation_layout(&quit, &glyphs, size);
        assert_eq!(quit_layout.buttons.len(), 2);
        assert!(quit_layout.buttons.iter().all(|rect| rect.width == 150));
        assert_eq!(quit_layout.buttons[1].x - quit_layout.buttons[0].x, 154);

        let link = HudDeathLinkConfirmationScreen {
            generation: 2,
            title: "Open?".to_string(),
            message: "url".to_string(),
            open_label: "open".to_string(),
            copy_label: "copy".to_string(),
            cancel_label: "cancel".to_string(),
            focused: HudDeathScreenButton::LinkOpen,
            hovered: None,
        };
        let link_layout = link_confirmation_layout(&link, &glyphs, size);
        assert_eq!(link_layout.buttons.len(), 3);
        assert!(link_layout.buttons.iter().all(|rect| rect.width == 100));
        assert_eq!(link_layout.buttons[1].x - link_layout.buttons[0].x, 104);
    }
    #[test]
    fn shared_confirmation_keeps_full_title_and_centers_the_whole_layout() {
        let title = "A".repeat(101);
        let glyphs = glyphs_for("A.");
        let layout =
            confirmation_layout(&title, "AAA", 100, 3, &glyphs, PhysicalSize::new(401, 301));
        assert_eq!(
            layout.title_lines[0]
                .iter()
                .map(|run| run.text.as_str())
                .collect::<String>(),
            title
        );
        assert_eq!(layout.title_x, -102);
        assert_eq!(layout.message_center_x, 201);
        assert_eq!(layout.content_y, 115);
        assert_eq!(
            layout.buttons[0],
            ButtonRect {
                x: 47,
                y: 165,
                width: 100,
                height: 20
            }
        );
        assert_eq!(
            layout.buttons[2],
            ButtonRect {
                x: 255,
                y: 165,
                width: 100,
                height: 20
            }
        );
    }

    #[test]
    fn shared_confirmation_message_row_limit_uses_vanilla_ellipsis() {
        let glyphs = glyphs_for("A.");
        let message = std::iter::repeat_n("A", 20).collect::<Vec<_>>().join("\n");
        let layout =
            confirmation_layout("A", &message, 100, 3, &glyphs, PhysicalSize::new(400, 300));
        assert_eq!(layout.message_lines.len(), 15);
        assert_eq!(
            layout.message_lines[14]
                .iter()
                .map(|run| run.text.as_str())
                .collect::<String>(),
            "..."
        );
        assert_eq!(layout.buttons[0].y, 228);
    }
    #[test]
    fn shared_confirmation_caps_message_widget_but_keeps_ellipsis_width() {
        let glyphs = glyphs_for("A.");
        let message = std::iter::repeat_n("A", 20).collect::<Vec<_>>().join("\n");
        for width in [49, 50, 51] {
            let layout = confirmation_layout(
                "A",
                &message,
                100,
                3,
                &glyphs,
                PhysicalSize::new(width, 300),
            );
            assert_eq!(layout.message_center_x, 25, "surface {width}");
            assert_eq!(
                hud_font_runs_width(&layout.message_lines[14], &glyphs),
                Some(18)
            );
        }
    }

    #[test]
    fn cause_hover_tooltip_hits_matching_run_and_sanitizes() {
        let size = PhysicalSize::new(320, 240);
        let fonts = HudFontGlyphBook::from(glyphs_for("fell here"));
        let tooltip = HudRichTooltip {
            style: None,
            lines: vec![super::super::HudRichTooltipLine::plain("Sharp Blade")],
            advanced_lines: None,
            wrap_text: false,
        };
        let screen = HudDeathMainScreen {
            generation: 7,
            title: "You Died!".to_string(),
            cause_runs: vec![
                HudComponentTextRun::plain("fell "),
                HudComponentTextRun::plain("here"),
            ],
            cause_link_run_indices: vec![None, None],
            cause_tooltips: vec![None, Some(tooltip.clone())],
            cursor_position: Some((170, 86)),
            advanced_item_tooltips: false,
            score_runs: vec![HudComponentTextRun::plain("Score: 9")],
            respawn_label: "Respawn".to_string(),
            title_screen_label: "Title Screen".to_string(),
            buttons_active: true,
            focused: HudDeathScreenButton::Respawn,
            hovered: None,
        };
        let sanitized = match sanitize_hud_death_screen(HudDeathScreen::Main(screen)).unwrap() {
            HudDeathScreen::Main(main) => main,
            other => panic!("expected main death screen, got {other:?}"),
        };
        // "fell here" is 9 * 6 = 54px centered at x=160 -> [133, 187); "fell " is [133, 163), "here" is [163, 187).
        assert_eq!(
            cause_tooltip_at(&sanitized, &fonts, size, (140.0, 86.0)),
            None
        );
        assert_eq!(
            cause_tooltip_at(&sanitized, &fonts, size, (170.0, 86.0)),
            Some(&tooltip)
        );
        assert_eq!(
            cause_tooltip_at(&sanitized, &fonts, size, (170.0, 70.0)),
            None
        );
    }
}
