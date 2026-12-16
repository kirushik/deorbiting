//! UI module providing egui-based interface.
//!
//! Redesigned for modeless, direct-manipulation interaction following
//! Raskin's principles and Apple HIG.

mod banners;
pub mod box_selection;
pub mod context_card;
pub mod deflection_helpers;
mod dock;
pub mod icons;
mod radial_menu;
mod scenario_drawer;
pub mod trajectory_markers;
pub mod velocity_handle;

// Keep asteroid_placement for click-to-spawn functionality
mod asteroid_placement;

use bevy::prelude::*;
use bevy_egui::EguiPrimaryContextPass;
use bevy_egui::egui;

/// Root `Ui` covering the whole viewport, for showing a `egui::Panel`.
///
/// egui 0.36 dropped context-level panels: `Panel::show` needs a parent `Ui`.
/// Each system builds its own, with a distinct `id` to avoid id clashes.
pub(crate) fn viewport_ui(ctx: &egui::Context, id: &'static str) -> egui::Ui {
    egui::Ui::new(
        ctx.clone(),
        id.into(),
        egui::UiBuilder::new()
            .layer_id(egui::LayerId::background())
            .max_rect(ctx.viewport_rect()),
    )
}

/// egui memory key for the screen rects that panels drawn through
/// [`viewport_ui`] cover.
fn blocker_key() -> egui::Id {
    egui::Id::new("deorbiting_pointer_blockers")
}

/// Record that the panel `id` covers `rect` this pass.
///
/// Panels shown through [`viewport_ui`] live on egui's background layer, which
/// egui does not count as "over egui": without this, clicks and scrolls on the
/// empty parts of the dock and banners would reach the world below them.
pub(crate) fn block_pointer(ctx: &egui::Context, id: &'static str, rect: egui::Rect) {
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<std::collections::HashMap<&'static str, (egui::Rect, u64)>>(
            blocker_key(),
        )
        .insert(id, (rect, pass));
    });
}

/// True if the pointer is over any egui UI, panels included, or egui is using it.
///
/// World input (selection, drags, pan, zoom) must use this rather than
/// `egui_wants_pointer_input`. Panel rects from the previous pass count too,
/// because world input systems may run before the panels are drawn.
pub fn pointer_over_ui(ctx: &egui::Context) -> bool {
    ctx.egui_wants_pointer_input() || pointer_over_panel(ctx)
}

/// True if the pointer is over one of the panels registered with
/// [`block_pointer`] (dock, card, banners), whether or not egui is using it.
pub fn pointer_over_panel(ctx: &egui::Context) -> bool {
    let Some(pos) = ctx.input(|i| i.pointer.latest_pos()) else {
        return false;
    };
    let pass = ctx.cumulative_pass_nr();
    ctx.data(|d| {
        d.get_temp::<std::collections::HashMap<&'static str, (egui::Rect, u64)>>(blocker_key())
            .is_some_and(|m| {
                m.values()
                    .any(|(rect, p)| *p + 1 >= pass && rect.contains(pos))
            })
    })
}

pub use banners::BannerState;
// context_card exports are used internally
pub use dock::HelpTooltipState;
pub use radial_menu::RadialMenuState;
pub use scenario_drawer::ScenarioDrawerState;

// Re-export asteroid placement for modeless spawning
pub use asteroid_placement::{handle_asteroid_placement, update_placement_cursor};

/// Plugin that adds all UI systems.
pub struct UiPlugin;

impl Plugin for UiPlugin {
    fn build(&self, app: &mut App) {
        app
            // Initialize resources
            .init_resource::<UiState>()
            .init_resource::<ScenarioDrawerState>()
            .init_resource::<HelpTooltipState>()
            .init_resource::<RadialMenuState>()
            .init_resource::<BannerState>()
            .init_resource::<AsteroidPlacementMode>()
            .init_resource::<ActiveNotification>()
            .init_resource::<icons::FontsInitialized>()
            .init_resource::<box_selection::BoxSelectionState>()
            .init_resource::<trajectory_markers::SelectedClosestApproach>()
            // Keyboard shortcuts don't need egui context - can stay in Update
            .add_systems(
                Update,
                scenario_drawer::scenario_drawer_keyboard
                    .run_if(not(bevy_egui::input::egui_wants_any_keyboard_input)),
            )
            // Font initialization MUST run before any UI systems that use icons
            .add_systems(EguiPrimaryContextPass, icons::setup_fonts)
            // UI systems run in EguiPrimaryContextPass AFTER fonts are initialized
            // Run condition ensures fonts are ready before any icon rendering
            .add_systems(
                EguiPrimaryContextPass,
                (
                    // Impact / closest-approach markers on predicted paths
                    (
                        trajectory_markers::update_selected_closest_approach,
                        trajectory_markers::draw_trajectory_markers,
                    )
                        .chain(),
                    // Dock (bottom bar with all controls)
                    dock::dock_system,
                    // Scenario drawer (slides up from dock)
                    scenario_drawer::scenario_drawer_system,
                    // Context card (floating info near selection)
                    context_card::context_card_system,
                    context_card::deflection_hotkeys,
                    // Radial deflection menu
                    radial_menu::radial_menu_system,
                    // Outcome banners
                    banners::update_banner_state,
                    banners::animate_banners,
                    banners::banner_system,
                )
                    .after(icons::setup_fonts)
                    .run_if(|init: Res<icons::FontsInitialized>| init.0 >= 2),
            )
            .add_systems(
                EguiPrimaryContextPass,
                (
                    // Asteroid placement (click-to-spawn)
                    handle_asteroid_placement,
                    update_placement_cursor,
                    // Box selection (drag to select)
                    box_selection::box_selection_input,
                    box_selection::render_box_selection,
                )
                    .after(icons::setup_fonts)
                    .after(crate::types::InputSystemSet::PositionDrag)
                    .after(crate::camera::CameraInputSet)
                    .run_if(|init: Res<icons::FontsInitialized>| init.0 >= 2),
            );
    }
}

/// Global UI state.
#[derive(Resource)]
pub struct UiState {
    /// Display units for position/velocity.
    pub display_units: DisplayUnits,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            display_units: DisplayUnits::Km,
        }
    }
}

/// Units for displaying position and velocity.
#[derive(Default, Clone, Copy, PartialEq)]
pub enum DisplayUnits {
    /// Kilometers / km/s
    #[default]
    Km,
    /// Astronomical Units / AU/day
    Au,
}

/// Resource tracking asteroid placement mode.
///
/// When active, the next click on the viewport will spawn an asteroid
/// at that location with a velocity calculated to intercept Earth.
#[derive(Resource, Default)]
pub struct AsteroidPlacementMode {
    /// Whether placement mode is active.
    pub active: bool,
    /// An asteroid is being dragged out of the dock's "Asteroid" button.
    pub dragging: bool,
    /// It was dropped on the map: place it under the cursor.
    pub drop_requested: bool,
}

/// Resource tracking the currently displayed collision notification.
///
/// Kept for compatibility with collision system.
#[derive(Resource, Default)]
pub struct ActiveNotification {
    /// The collision event currently being displayed, if any.
    pub current: Option<crate::collision::CollisionEvent>,
}
