use super::canvas::Canvas;
use super::inspector::PropertyInspector;
use super::sidebar::Sidebar;
use crate::models::{DockPlacement, Profile, WindowState};
use adw::prelude::*;
use gtk::Orientation;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

const DOCK_DRAG_PREFIX: &str = "__ballista_dock__:";
const COMPACT_INSPECTOR_THRESHOLD_PX: i32 = 540;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockPanelId {
    Sidebar,
    Inspector,
}

impl DockPanelId {
    pub fn title(self) -> &'static str {
        match self {
            Self::Sidebar => "Actions",
            Self::Inspector => "Button Settings",
        }
    }

    fn drag_payload(self) -> &'static str {
        match self {
            Self::Sidebar => "__ballista_dock__:sidebar",
            Self::Inspector => "__ballista_dock__:inspector",
        }
    }

    fn from_drag_payload(s: &str) -> Option<Self> {
        match s.strip_prefix(DOCK_DRAG_PREFIX)? {
            "sidebar" => Some(Self::Sidebar),
            "inspector" => Some(Self::Inspector),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct DockState {
    docks_locked: bool,
    full_height_docks: bool,
    sidebar_dock: DockPlacement,
    inspector_dock: DockPlacement,
    sidebar_last_dock: DockPlacement,
    inspector_last_dock: DockPlacement,
    sidebar_hidden: bool,
    inspector_hidden: bool,
    sidebar_width: i32,
    sidebar_height: i32,
    inspector_width: i32,
    inspector_height: i32,
    sidebar_floating_w: i32,
    sidebar_floating_h: i32,
    inspector_floating_w: i32,
    inspector_floating_h: i32,
}

impl DockState {
    fn from_window_state(s: &WindowState) -> Self {
        Self {
            docks_locked: s.docks_locked,
            full_height_docks: s.full_height_docks,
            sidebar_dock: s.sidebar_dock,
            inspector_dock: s.inspector_dock,
            sidebar_last_dock: s.resolved_sidebar_last_dock(),
            inspector_last_dock: s.resolved_inspector_last_dock(),
            sidebar_hidden: s.sidebar_hidden,
            inspector_hidden: s.inspector_hidden,
            sidebar_width: s.resolved_sidebar_width(),
            sidebar_height: s.resolved_sidebar_height(),
            inspector_width: s.resolved_inspector_width(),
            inspector_height: s.resolved_inspector_height(),
            sidebar_floating_w: s.sidebar_floating_width.clamp(240, 1200),
            sidebar_floating_h: s.sidebar_floating_height.clamp(260, 1200),
            inspector_floating_w: s.inspector_floating_width.clamp(320, 1400),
            inspector_floating_h: s.inspector_floating_height.clamp(240, 1200),
        }
    }

    fn placement(&self, panel: DockPanelId) -> DockPlacement {
        match panel {
            DockPanelId::Sidebar => self.sidebar_dock,
            DockPanelId::Inspector => self.inspector_dock,
        }
    }

    fn last_dock(&self, panel: DockPanelId) -> DockPlacement {
        let p = match panel {
            DockPanelId::Sidebar => self.sidebar_last_dock,
            DockPanelId::Inspector => self.inspector_last_dock,
        };
        if p == DockPlacement::Floating {
            match panel {
                DockPanelId::Sidebar => DockPlacement::Right,
                DockPanelId::Inspector => DockPlacement::Bottom,
            }
        } else {
            p
        }
    }

    fn is_hidden(&self, panel: DockPanelId) -> bool {
        match panel {
            DockPanelId::Sidebar => self.sidebar_hidden,
            DockPanelId::Inspector => self.inspector_hidden,
        }
    }

    fn set_hidden(&mut self, panel: DockPanelId, hidden: bool) {
        match panel {
            DockPanelId::Sidebar => self.sidebar_hidden = hidden,
            DockPanelId::Inspector => self.inspector_hidden = hidden,
        }
    }

    fn edge_size_for(&self, panel: DockPanelId, edge: DockPlacement) -> i32 {
        match (panel, edge.is_vertical_edge()) {
            (DockPanelId::Sidebar, true) => self.sidebar_width.clamp(220, 560),
            (DockPanelId::Sidebar, false) => self.sidebar_height.clamp(150, 520),
            (DockPanelId::Inspector, true) => self.inspector_width.clamp(280, 660),
            (DockPanelId::Inspector, false) => self.inspector_height.clamp(160, 620),
        }
    }

    fn set_edge_size_for(&mut self, panel: DockPanelId, edge: DockPlacement, sz: i32) {
        match (panel, edge.is_vertical_edge()) {
            (DockPanelId::Sidebar, true) => self.sidebar_width = sz.clamp(220, 560),
            (DockPanelId::Sidebar, false) => self.sidebar_height = sz.clamp(150, 520),
            (DockPanelId::Inspector, true) => self.inspector_width = sz.clamp(280, 660),
            (DockPanelId::Inspector, false) => self.inspector_height = sz.clamp(160, 620),
        }
    }

    fn default_edge_size_for(panel: DockPanelId, edge: DockPlacement) -> i32 {
        match (panel, edge.is_vertical_edge()) {
            (DockPanelId::Sidebar, true) => 320,
            (DockPanelId::Sidebar, false) => 240,
            (DockPanelId::Inspector, true) => 400,
            (DockPanelId::Inspector, false) => 300,
        }
    }

    fn min_max_for_edge(panels: &[DockPanelId], edge: DockPlacement) -> (i32, i32) {
        if edge.is_vertical_edge() {
            let min_w = if panels.contains(&DockPanelId::Inspector) {
                260
            } else {
                220
            };
            let max_w = if panels.contains(&DockPanelId::Inspector) {
                660
            } else {
                560
            };
            (min_w, max_w)
        } else {
            let min_h = if panels.contains(&DockPanelId::Inspector) {
                160
            } else {
                150
            };
            let max_h = if panels.contains(&DockPanelId::Inspector) {
                620
            } else {
                520
            };
            (min_h, max_h)
        }
    }

    fn panels_on_edge(&self, edge: DockPlacement) -> Vec<DockPanelId> {
        let mut out = Vec::with_capacity(2);
        // Deterministic ordering: Inspector first on Left/Top, Sidebar first on Right/Bottom
        let order = match edge {
            DockPlacement::Left | DockPlacement::Top => {
                [DockPanelId::Inspector, DockPanelId::Sidebar]
            }
            _ => [DockPanelId::Sidebar, DockPanelId::Inspector],
        };
        for p in order {
            if self.placement(p) == edge {
                out.push(p);
            }
        }
        out
    }
}

struct FloatingDockWindow {
    window: adw::Window,
    is_programmatic_close: Rc<Cell<bool>>,
}

struct DockPanelChrome {
    wrapper: gtk::Box,
    header: gtk::CenterBox,
}

struct EdgePlaceholder {
    revealer: gtk::Revealer,
    body: gtk::Box,
}

impl EdgePlaceholder {
    fn new(transition: gtk::RevealerTransitionType, vertical_edge: bool, edge_class: &str) -> Self {
        let revealer = gtk::Revealer::new();
        revealer.set_transition_type(transition);
        revealer.set_transition_duration(160);
        revealer.set_reveal_child(false);
        revealer.set_hexpand(!vertical_edge);
        revealer.set_vexpand(vertical_edge);

        let body = gtk::Box::new(Orientation::Vertical, 0);
        body.add_css_class("dock-placeholder-gap");
        body.add_css_class(edge_class);
        body.set_hexpand(true);
        body.set_vexpand(true);
        revealer.set_child(Some(&body));

        Self { revealer, body }
    }
}

struct DockPlaceholders {
    left: EdgePlaceholder,
    right: EdgePlaceholder,
    top: EdgePlaceholder,
    bottom: EdgePlaceholder,
}

impl DockPlaceholders {
    fn new() -> Self {
        Self {
            left: EdgePlaceholder::new(
                gtk::RevealerTransitionType::SlideRight,
                true,
                "dock-placeholder-left",
            ),
            right: EdgePlaceholder::new(
                gtk::RevealerTransitionType::SlideLeft,
                true,
                "dock-placeholder-right",
            ),
            top: EdgePlaceholder::new(
                gtk::RevealerTransitionType::SlideDown,
                false,
                "dock-placeholder-top",
            ),
            bottom: EdgePlaceholder::new(
                gtk::RevealerTransitionType::SlideUp,
                false,
                "dock-placeholder-bottom",
            ),
        }
    }

    fn detach_all(&self) {
        for ph in [&self.left, &self.right, &self.top, &self.bottom] {
            ph.revealer.set_reveal_child(false);
            detach_from_parent(&ph.revealer);
        }
    }

    fn set_active(&self, edge: Option<DockPlacement>) {
        self.left
            .revealer
            .set_reveal_child(edge == Some(DockPlacement::Left));
        self.right
            .revealer
            .set_reveal_child(edge == Some(DockPlacement::Right));
        self.top
            .revealer
            .set_reveal_child(edge == Some(DockPlacement::Top));
        self.bottom
            .revealer
            .set_reveal_child(edge == Some(DockPlacement::Bottom));
    }

    fn set_sizes(&self, left_w: i32, right_w: i32, top_h: i32, bottom_h: i32) {
        self.left.body.set_size_request(left_w, -1);
        self.right.body.set_size_request(right_w, -1);
        self.top.body.set_size_request(-1, top_h);
        self.bottom.body.set_size_request(-1, bottom_h);
    }
}

/// Manages OBS-style dockable panels (`Actions` and `Button Settings`) around the central `Canvas`.
/// Defaults to locked (`Actions = Right`, `Button Settings = Bottom`, `Full-Height Docks = ON`),
/// preserving Ballista's exact out-of-the-box layout while keeping resizing and collapse toggles active.
pub struct DockManager {
    pub root_overlay: gtk::Overlay,
    layout_host: gtk::Box,
    drop_overlay: gtk::Box,
    placeholders: DockPlaceholders,
    active_drag_panel: Rc<Cell<Option<DockPanelId>>>,
    hovered_drop_edge: Rc<Cell<Option<DockPlacement>>>,
    drag_edge_sizes: Rc<Cell<(i32, i32, i32, i32)>>,
    app: adw::Application,
    main_window: adw::ApplicationWindow,
    canvas: Rc<Canvas>,
    inspector: Rc<PropertyInspector>,
    sidebar: Rc<Sidebar>,
    insp_scroll: gtk::ScrolledWindow,
    profile: Rc<RefCell<Profile>>,
    state: Rc<RefCell<DockState>>,
    sidebar_chrome: DockPanelChrome,
    inspector_chrome: DockPanelChrome,
    divider_grips: RefCell<Vec<(gtk::Widget, bool)>>,
    expand_w_stack: RefCell<Vec<i32>>,
    expand_h_stack: RefCell<Vec<i32>>,
    suppress_resize_until: Cell<Option<std::time::Instant>>,
    last_known_win_size: Cell<(i32, i32)>,
    pending_win_size: Cell<Option<(i32, i32)>>,
    transition_gen: Cell<u64>,
    floating_sidebar: RefCell<Option<FloatingDockWindow>>,
    floating_inspector: RefCell<Option<FloatingDockWindow>>,
    is_quitting: Cell<bool>,
}

fn is_window_constrained(win: &adw::ApplicationWindow) -> bool {
    if win.is_maximized() || win.is_fullscreen() {
        return true;
    }
    if let Some(surface) = win.surface() {
        if let Ok(tl) = surface.downcast::<gtk::gdk::Toplevel>() {
            let st = tl.state();
            if st.intersects(
                gtk::gdk::ToplevelState::MAXIMIZED
                    | gtk::gdk::ToplevelState::FULLSCREEN
                    | gtk::gdk::ToplevelState::TILED
                    | gtk::gdk::ToplevelState::TOP_TILED
                    | gtk::gdk::ToplevelState::RIGHT_TILED
                    | gtk::gdk::ToplevelState::BOTTOM_TILED
                    | gtk::gdk::ToplevelState::LEFT_TILED,
            ) {
                return true;
            }
        }
    }
    false
}

/// Pure per-axis expand/collapse window-size restore tracker (tested independently of GTK).
fn update_axis_restore_stack(
    stack: &mut Vec<i32>,
    prev_visible_edges: usize,
    new_visible_edges: usize,
    current_window_dim: i32,
) -> Option<i32> {
    if new_visible_edges > prev_visible_edges {
        for _ in prev_visible_edges..new_visible_edges {
            stack.push(current_window_dim);
        }
        None
    } else if new_visible_edges < prev_visible_edges {
        let mut restored = None;
        for _ in new_visible_edges..prev_visible_edges {
            if let Some(saved) = stack.pop() {
                restored = Some(saved);
            }
        }
        restored.filter(|&saved| saved < current_window_dim)
    } else {
        None
    }
}

fn count_visible_axis_edges(st: &DockState, vertical_edges: bool) -> usize {
    let edges = if vertical_edges {
        [DockPlacement::Left, DockPlacement::Right]
    } else {
        [DockPlacement::Top, DockPlacement::Bottom]
    };
    edges
        .into_iter()
        .filter(|&e| st.panels_on_edge(e).iter().any(|p| !st.is_hidden(*p)))
        .count()
}

fn compute_max_fitting_dock_size(
    avail_total: i32,
    canvas_min: i32,
    reserved_other: i32,
    min_sz: i32,
    max_sz_cap: i32,
) -> i32 {
    // 4px safety slack ensures min-size rounding never forces the compositor to grow the outer window
    let max_fit = avail_total - canvas_min - reserved_other - 4;
    max_fit.clamp(min_sz, max_sz_cap)
}

/// Computes the safe target size when double-clicking an open dock divider rail to reset it
/// to its default size. Returns `None` if already at default or if growing toward default
/// cannot fit inside the current window without pushing the outer window wider.
fn compute_double_click_reset_size(
    current_sz: i32,
    default_sz: i32,
    max_fit: i32,
    min_sz: i32,
    max_sz_cap: i32,
) -> Option<i32> {
    if default_sz == current_sz {
        return None;
    }
    if default_sz > current_sz {
        let target = default_sz.clamp(min_sz, max_fit);
        if target > current_sz {
            Some(target)
        } else {
            None
        }
    } else {
        let target = default_sz.clamp(min_sz, max_sz_cap);
        if target != current_sz {
            Some(target)
        } else {
            None
        }
    }
}

/// Classifies a main-window size notification into `(should_rescale, w_changed, h_changed)`.
/// Compositors such as KWin on Wayland emit `xdg_toplevel.configure` when starting/finishing
/// a titlebar window move even though `(cur_w, cur_h)` did not change; returning
/// `should_rescale = false` prevents spurious canvas reflows and feedback window widening.
fn classify_window_size_change(
    prev_w: i32,
    prev_h: i32,
    cur_w: i32,
    cur_h: i32,
) -> (bool, bool, bool) {
    let w_changed = cur_w > 0 && prev_w > 0 && (cur_w - prev_w).abs() > 2;
    let h_changed = cur_h > 0 && prev_h > 0 && (cur_h - prev_h).abs() > 2;
    let should_rescale = prev_w <= 0 || prev_h <= 0 || w_changed || h_changed;
    (should_rescale, w_changed, h_changed)
}

/// Resolves effective `(host_w, host_h)` for `compute_canvas_bounds()`, falling back
/// to the window's configured `default_width`/`default_height` when GTK4 has not yet
/// allocated `layout_host` (e.g. during `--background` tray boot or early `connect_map`).
fn resolve_canvas_host_bounds(
    host_w: i32,
    host_h: i32,
    win_w: i32,
    win_h: i32,
    def_w: i32,
    def_h: i32,
) -> (i32, i32) {
    let total_w = if host_w > 200 {
        host_w
    } else {
        win_w.max(def_w).max(600)
    };
    let total_h = if host_h > 160 {
        host_h
    } else {
        (win_h.max(def_h).max(400) - 48).max(320)
    };
    (total_w, total_h)
}

fn detach_from_parent(widget: &impl IsA<gtk::Widget>) {
    if let Some(parent) = widget.parent() {
        if let Ok(b) = parent.clone().downcast::<gtk::Box>() {
            b.remove(widget);
        } else if let Ok(p) = parent.clone().downcast::<gtk::Paned>() {
            if p.start_child().as_ref() == Some(widget.upcast_ref()) {
                p.set_start_child(Option::<&gtk::Widget>::None);
            } else if p.end_child().as_ref() == Some(widget.upcast_ref()) {
                p.set_end_child(Option::<&gtk::Widget>::None);
            }
        } else if let Ok(ov) = parent.clone().downcast::<gtk::Overlay>() {
            if ov.child().as_ref() == Some(widget.upcast_ref()) {
                ov.set_child(Option::<&gtk::Widget>::None);
            } else {
                ov.remove_overlay(widget);
            }
        } else if let Ok(tv) = parent.clone().downcast::<adw::ToolbarView>() {
            if tv.content().as_ref() == Some(widget.upcast_ref()) {
                tv.set_content(Option::<&gtk::Widget>::None);
            }
        } else if let Ok(w) = parent.clone().downcast::<adw::Window>() {
            w.set_content(Option::<&gtk::Widget>::None);
        }
    }
}

fn clear_box_children(b: &gtk::Box) {
    while let Some(child) = b.first_child() {
        b.remove(&child);
    }
}

fn detect_edge_zone_with_sticky(
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    current_hover: Option<DockPlacement>,
    edge_sizes: (i32, i32, i32, i32),
) -> Option<DockPlacement> {
    if w <= 1.0 || h <= 1.0 {
        return None;
    }
    let base_x = (w * 0.20).clamp(90.0, 170.0);
    let base_y = (h * 0.20).clamp(80.0, 150.0);

    let (left_sz, right_sz, top_sz, bottom_sz) = edge_sizes;
    let left_band = if current_hover == Some(DockPlacement::Left) {
        (left_sz as f64).max(base_x)
    } else {
        base_x
    };
    let right_band = if current_hover == Some(DockPlacement::Right) {
        (right_sz as f64).max(base_x)
    } else {
        base_x
    };
    let top_band = if current_hover == Some(DockPlacement::Top) {
        (top_sz as f64).max(base_y)
    } else {
        base_y
    };
    let bottom_band = if current_hover == Some(DockPlacement::Bottom) {
        (bottom_sz as f64).max(base_y)
    } else {
        base_y
    };

    let candidates = [
        (DockPlacement::Left, x / left_band),
        (DockPlacement::Right, (w - x) / right_band),
        (DockPlacement::Top, y / top_band),
        (DockPlacement::Bottom, (h - y) / bottom_band),
    ];

    candidates
        .into_iter()
        .filter(|(_, ratio)| *ratio >= 0.0 && *ratio <= 1.0)
        .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
        .map(|(edge, _)| edge)
}

impl DockManager {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        app: &adw::Application,
        main_window: &adw::ApplicationWindow,
        canvas: Rc<Canvas>,
        inspector: Rc<PropertyInspector>,
        sidebar: Rc<Sidebar>,
        profile: Rc<RefCell<Profile>>,
        initial_state: &WindowState,
    ) -> Rc<Self> {
        let state = Rc::new(RefCell::new(DockState::from_window_state(initial_state)));

        let insp_scroll = gtk::ScrolledWindow::new();
        insp_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        insp_scroll.set_child(Some(&inspector.container));
        insp_scroll.set_hexpand(true);
        insp_scroll.set_vexpand(true);
        insp_scroll.set_min_content_height(140);

        sidebar.container.set_hexpand(true);
        sidebar.container.set_vexpand(true);
        sidebar.container.set_size_request(-1, -1);

        canvas.container.set_hexpand(true);
        canvas.container.set_vexpand(true);
        canvas.container.set_size_request(280, 260);

        let root_overlay = gtk::Overlay::new();
        root_overlay.set_hexpand(true);
        root_overlay.set_vexpand(true);

        let layout_host = gtk::Box::new(Orientation::Vertical, 0);
        layout_host.set_hexpand(true);
        layout_host.set_vexpand(true);
        root_overlay.set_child(Some(&layout_host));

        // Transparent fixed-coordinate drop catcher shown only while dragging a dock header
        let drop_overlay = gtk::Box::new(Orientation::Vertical, 0);
        drop_overlay.set_hexpand(true);
        drop_overlay.set_vexpand(true);
        drop_overlay.set_visible(false);
        root_overlay.add_overlay(&drop_overlay);

        let placeholders = DockPlaceholders::new();
        let active_drag_panel: Rc<Cell<Option<DockPanelId>>> = Rc::new(Cell::new(None));
        let hovered_drop_edge: Rc<Cell<Option<DockPlacement>>> = Rc::new(Cell::new(None));
        let drag_edge_sizes: Rc<Cell<(i32, i32, i32, i32)>> = Rc::new(Cell::new((320, 320, 240, 300)));

        let sidebar_chrome = Self::create_panel_chrome(DockPanelId::Sidebar);
        let inspector_chrome = Self::create_panel_chrome(DockPanelId::Inspector);

        let mgr = Rc::new(Self {
            root_overlay,
            layout_host,
            drop_overlay,
            placeholders,
            active_drag_panel,
            hovered_drop_edge,
            drag_edge_sizes,
            app: app.clone(),
            main_window: main_window.clone(),
            canvas,
            inspector,
            sidebar,
            insp_scroll,
            profile,
            state,
            sidebar_chrome,
            inspector_chrome,
            divider_grips: RefCell::new(Vec::new()),
            expand_w_stack: RefCell::new(Vec::new()),
            expand_h_stack: RefCell::new(Vec::new()),
            suppress_resize_until: Cell::new(None),
            last_known_win_size: Cell::new((initial_state.window_width, initial_state.window_height)),
            pending_win_size: Cell::new(None),
            transition_gen: Cell::new(0),
            floating_sidebar: RefCell::new(None),
            floating_inspector: RefCell::new(None),
            is_quitting: Cell::new(false),
        });

        mgr.wire_panel_chrome(DockPanelId::Sidebar);
        mgr.wire_panel_chrome(DockPanelId::Inspector);
        mgr.attach_docks_context_menu(&mgr.inspector.header_box);
        mgr.attach_docks_context_menu(&mgr.inspector.container);
        mgr.attach_docks_context_menu(&mgr.sidebar.container);
        mgr.build_drop_zones();
        mgr.rebuild_layout();

        mgr
    }

    /// Attaches an OBS-style right-click Docks context menu to a widget (works both locked and unlocked).
    /// Automatically yields to native text-entry context menus (Entry/TextView/SearchEntry).
    pub fn attach_docks_context_menu(self: &Rc<Self>, widget: &impl IsA<gtk::Widget>) {
        let right_click = gtk::GestureClick::new();
        right_click.set_button(3);
        let mgr = Rc::downgrade(self);
        let target_w = widget.as_ref().clone();
        right_click.connect_pressed(move |g, _, x, y| {
            // Preserve native Copy/Paste context menus on editable text inputs
            if let Some(picked) = target_w.pick(x, y, gtk::PickFlags::DEFAULT) {
                let mut cur = Some(picked);
                while let Some(w) = cur {
                    if w.is::<gtk::Text>()
                        || w.is::<gtk::Entry>()
                        || w.is::<gtk::TextView>()
                        || w.is::<gtk::SearchEntry>()
                        || w.is::<gtk::PasswordEntry>()
                        || w.is::<gtk::SpinButton>()
                    {
                        return;
                    }
                    if w == target_w {
                        break;
                    }
                    cur = w.parent();
                }
            }
            if let Some(m) = mgr.upgrade() {
                g.set_state(gtk::EventSequenceState::Claimed);
                let pop = m.build_docks_popover();
                pop.set_parent(&target_w);
                pop.set_pointing_to(Some(&gtk::gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
                let pop_unparent = pop.clone();
                pop.connect_closed(move |_| {
                    pop_unparent.unparent();
                });
                pop.popup();
            }
        });
        widget.add_controller(right_click);
    }

    fn create_panel_chrome(panel: DockPanelId) -> DockPanelChrome {
        let wrapper = gtk::Box::new(Orientation::Vertical, 0);
        wrapper.add_css_class("dock-panel-wrapper");
        wrapper.set_hexpand(true);
        wrapper.set_vexpand(true);

        let header = gtk::CenterBox::new();
        header.set_orientation(Orientation::Horizontal);
        header.add_css_class("dock-header-bar");
        header.set_hexpand(true);
        header.set_vexpand(false);
        header.set_cursor_from_name(Some("grab"));
        header.set_tooltip_text(Some("Drag to move · Right-click to lock"));

        let start_box = gtk::Box::new(Orientation::Horizontal, 6);
        start_box.set_valign(gtk::Align::Center);
        let grip = gtk::Image::from_icon_name("list-drag-handle-symbolic");
        grip.set_pixel_size(12);
        grip.add_css_class("dock-header-grip");
        let title = gtk::Label::new(Some(panel.title()));
        title.add_css_class("dock-header-title");
        title.set_xalign(0.0);
        start_box.append(&grip);
        start_box.append(&title);
        header.set_start_widget(Some(&start_box));

        wrapper.append(&header);

        DockPanelChrome { wrapper, header }
    }

    fn chrome(&self, panel: DockPanelId) -> &DockPanelChrome {
        match panel {
            DockPanelId::Sidebar => &self.sidebar_chrome,
            DockPanelId::Inspector => &self.inspector_chrome,
        }
    }

    fn content_widget(&self, panel: DockPanelId) -> gtk::Widget {
        match panel {
            DockPanelId::Sidebar => self.sidebar.container.clone().upcast(),
            DockPanelId::Inspector => self.insp_scroll.clone().upcast(),
        }
    }

    fn wire_panel_chrome(self: &Rc<Self>, panel: DockPanelId) {
        let chrome = self.chrome(panel);

        let end_box = gtk::Box::new(Orientation::Horizontal, 2);
        end_box.set_valign(gtk::Align::Center);

        let popout_btn = gtk::Button::from_icon_name("window-new-symbolic");
        popout_btn.add_css_class("flat");
        popout_btn.add_css_class("dock-header-btn");
        popout_btn.set_focus_on_click(false);
        popout_btn.set_cursor_from_name(Some("pointer"));
        popout_btn.set_tooltip_text(Some("Pop out into floating window"));
        {
            let mgr = Rc::downgrade(self);
            popout_btn.connect_clicked(move |_| {
                if let Some(m) = mgr.upgrade() {
                    if !m.is_locked() {
                        m.set_panel_placement(panel, DockPlacement::Floating);
                    }
                }
            });
        }

        let close_btn = gtk::Button::from_icon_name("window-close-symbolic");
        close_btn.add_css_class("flat");
        close_btn.add_css_class("dock-header-btn");
        close_btn.set_focus_on_click(false);
        close_btn.set_cursor_from_name(Some("pointer"));
        close_btn.set_tooltip_text(Some("Hide panel"));
        {
            let mgr = Rc::downgrade(self);
            close_btn.connect_clicked(move |_| {
                if let Some(m) = mgr.upgrade() {
                    m.set_panel_hidden(panel, true);
                }
            });
        }

        end_box.append(&popout_btn);
        end_box.append(&close_btn);
        chrome.header.set_end_widget(Some(&end_box));

        // DragSource on the unlocked dock header to move panel to any edge or float it
        let drag = gtk::DragSource::new();
        drag.set_actions(gtk::gdk::DragAction::MOVE);
        {
            let mgr = Rc::downgrade(self);
            drag.connect_prepare(move |_, _, _| {
                let m = mgr.upgrade()?;
                if m.is_locked() {
                    return None;
                }
                let payload = panel.drag_payload().to_string();
                Some(gtk::gdk::ContentProvider::for_value(&payload.to_value()))
            });
        }
        {
            let mgr = Rc::downgrade(self);
            let header_ref = chrome.header.clone();
            let wrapper_ref = chrome.wrapper.clone();
            drag.connect_drag_begin(move |src, _| {
                let paintable = gtk::WidgetPaintable::new(Some(&header_ref));
                src.set_icon(Some(&paintable), 24, 12);
                wrapper_ref.add_css_class("dock-dragging");
                if let Some(m) = mgr.upgrade() {
                    m.begin_dock_drag(panel);
                }
            });
        }
        {
            let mgr = Rc::downgrade(self);
            let wrapper_ref = chrome.wrapper.clone();
            drag.connect_drag_end(move |_, _, _| {
                wrapper_ref.remove_css_class("dock-dragging");
                if let Some(m) = mgr.upgrade() {
                    m.end_dock_drag();
                }
            });
        }
        {
            let mgr = Rc::downgrade(self);
            let wrapper_ref = chrome.wrapper.clone();
            drag.connect_drag_cancel(move |_, _, _| {
                wrapper_ref.remove_css_class("dock-dragging");
                if let Some(m) = mgr.upgrade() {
                    m.end_dock_drag();
                }
                false
            });
        }
        chrome.header.add_controller(drag);

        // Double-click on unlocked dock header pops panel out (just like OBS)
        let dbl_click = gtk::GestureClick::new();
        dbl_click.set_button(1);
        {
            let mgr = Rc::downgrade(self);
            dbl_click.connect_released(move |_, n_press, _, _| {
                if n_press == 2 {
                    if let Some(m) = mgr.upgrade() {
                        if !m.is_locked() {
                            m.set_panel_placement(panel, DockPlacement::Floating);
                        }
                    }
                }
            });
        }
        chrome.header.add_controller(dbl_click);

        // Right-click on dock header opens the OBS-style Docks context menu
        self.attach_docks_context_menu(&chrome.header);
    }

    fn begin_dock_drag(&self, panel: DockPanelId) {
        let st = *self.state.borrow();
        let host_w = self.layout_host.width().max(self.main_window.width()).max(640);
        let host_h = self
            .layout_host
            .height()
            .max(self.main_window.height() - 48)
            .max(460);

        let edge_used = |edge: DockPlacement| -> i32 {
            let panels = st.panels_on_edge(edge);
            if panels.is_empty() {
                return 0;
            }
            let max_vis = panels
                .iter()
                .filter(|p| !st.is_hidden(**p))
                .map(|p| st.edge_size_for(*p, edge))
                .max()
                .unwrap_or(0);
            if max_vis > 0 {
                max_vis + 14
            } else {
                14
            }
        };

        let used_lr = edge_used(DockPlacement::Left) + edge_used(DockPlacement::Right);
        let used_tb = edge_used(DockPlacement::Top) + edge_used(DockPlacement::Bottom);

        // Expand to the dragged panel's actual saved size for each edge, clamped safely so
        // previewing a drop never forces the main window to grow larger than its current size.
        let avail_side_w = (host_w - used_lr - 280).clamp(160, 660);
        let avail_tb_h = (host_h - used_tb - 260).clamp(120, 620);

        let left_w = st.edge_size_for(panel, DockPlacement::Left).min(avail_side_w);
        let right_w = st.edge_size_for(panel, DockPlacement::Right).min(avail_side_w);
        let top_h = st.edge_size_for(panel, DockPlacement::Top).min(avail_tb_h);
        let bottom_h = st.edge_size_for(panel, DockPlacement::Bottom).min(avail_tb_h);

        self.drag_edge_sizes.set((left_w, right_w, top_h, bottom_h));
        self.placeholders.set_sizes(left_w, right_w, top_h, bottom_h);
        self.placeholders.set_active(None);
        self.active_drag_panel.set(Some(panel));
        self.hovered_drop_edge.set(None);
        self.drop_overlay.set_visible(true);
    }

    fn end_dock_drag(&self) {
        self.placeholders.set_active(None);
        self.hovered_drop_edge.set(None);
        self.active_drag_panel.set(None);
        self.drop_overlay.set_visible(false);
    }

    fn build_drop_zones(self: &Rc<Self>) {
        let drop = gtk::DropTarget::new(glib::Type::STRING, gtk::gdk::DragAction::MOVE);
        {
            let mgr_m = Rc::downgrade(self);
            drop.connect_motion(move |_, x, y| {
                let Some(m) = mgr_m.upgrade() else {
                    return gtk::gdk::DragAction::empty();
                };
                let w = m.drop_overlay.width() as f64;
                let h = m.drop_overlay.height() as f64;
                let cur_hover = m.hovered_drop_edge.get();
                let mut next = detect_edge_zone_with_sticky(
                    x,
                    y,
                    w,
                    h,
                    cur_hover,
                    m.drag_edge_sizes.get(),
                );
                // Don't open a redundant placeholder gap on the edge the dragged panel already occupies
                if let (Some(edge), Some(panel)) = (next, m.active_drag_panel.get()) {
                    if m.state.borrow().placement(panel) == edge {
                        next = None;
                    }
                }
                if m.hovered_drop_edge.replace(next) != next {
                    m.placeholders.set_active(next);
                }
                if next.is_some() {
                    gtk::gdk::DragAction::MOVE
                } else {
                    gtk::gdk::DragAction::empty()
                }
            });
        }
        {
            let mgr_l = Rc::downgrade(self);
            drop.connect_leave(move |_| {
                if let Some(m) = mgr_l.upgrade() {
                    if m.hovered_drop_edge.replace(None).is_some() {
                        m.placeholders.set_active(None);
                    }
                }
            });
        }
        {
            let mgr_d = Rc::downgrade(self);
            drop.connect_drop(move |_, val, x, y| {
                let Some(m) = mgr_d.upgrade() else {
                    return false;
                };
                let w = m.drop_overlay.width() as f64;
                let h = m.drop_overlay.height() as f64;
                let target = m.hovered_drop_edge.get().or_else(|| {
                    detect_edge_zone_with_sticky(x, y, w, h, None, m.drag_edge_sizes.get())
                });
                m.end_dock_drag();

                let Ok(s) = val.get::<String>() else {
                    return false;
                };
                let Some(panel) = DockPanelId::from_drag_payload(&s) else {
                    return false;
                };
                let Some(edge) = target else {
                    return false;
                };
                if m.state.borrow().placement(panel) == edge {
                    return false;
                }
                m.set_panel_placement(panel, edge);
                true
            });
        }
        self.drop_overlay.add_controller(drop);
    }

    pub fn is_locked(&self) -> bool {
        self.state.borrow().docks_locked
    }

    pub fn panel_hidden(&self, panel: DockPanelId) -> bool {
        self.state.borrow().is_hidden(panel)
    }

    pub fn panel_placement(&self, panel: DockPanelId) -> DockPlacement {
        self.state.borrow().placement(panel)
    }

    pub fn set_docks_locked(self: &Rc<Self>, locked: bool) {
        {
            let mut st = self.state.borrow_mut();
            if st.docks_locked == locked {
                return;
            }
            st.docks_locked = locked;
        }
        self.drop_overlay.set_visible(false);
        self.update_dock_headers_visibility();
        self.update_divider_tooltips();
        self.persist_state_debounced();
    }

    pub fn set_full_height_docks(self: &Rc<Self>, full_height: bool) {
        let prev_st = {
            let mut st = self.state.borrow_mut();
            if st.full_height_docks == full_height {
                return;
            }
            let prev = *st;
            st.full_height_docks = full_height;
            prev
        };
        self.apply_layout_transition(prev_st);
        self.persist_state_debounced();
    }

    pub fn set_panel_hidden(self: &Rc<Self>, panel: DockPanelId, hidden: bool) {
        let (prev_st, placement) = {
            let mut st = self.state.borrow_mut();
            if st.is_hidden(panel) == hidden {
                return;
            }
            let prev = *st;
            st.set_hidden(panel, hidden);
            (prev, st.placement(panel))
        };

        if placement == DockPlacement::Floating {
            let slot = self.floating_slot(panel);
            if hidden {
                if let Some(ref fw) = *slot.borrow() {
                    self.capture_floating_size(panel, &fw.window);
                    fw.window.set_visible(false);
                }
            } else {
                let needs_create = slot.borrow().is_none();
                if needs_create {
                    self.open_floating_window(panel);
                } else if let Some(ref fw) = *slot.borrow() {
                    fw.window.set_visible(true);
                    fw.window.present();
                }
            }
        } else {
            self.apply_layout_transition(prev_st);
        }

        self.persist_state_debounced();
    }

    pub fn set_panel_placement(self: &Rc<Self>, panel: DockPanelId, target: DockPlacement) {
        let (prev_st, prev) = {
            let mut st = self.state.borrow_mut();
            let prev_st = *st;
            let prev = st.placement(panel);
            if prev == target {
                // If already floating/docked there and hidden, unhide it
                if st.is_hidden(panel) {
                    st.set_hidden(panel, false);
                } else {
                    return;
                }
            } else {
                if prev != DockPlacement::Floating {
                    match panel {
                        DockPanelId::Sidebar => st.sidebar_last_dock = prev,
                        DockPanelId::Inspector => st.inspector_last_dock = prev,
                    }
                }
                match panel {
                    DockPanelId::Sidebar => st.sidebar_dock = target,
                    DockPanelId::Inspector => st.inspector_dock = target,
                }
                if target != DockPlacement::Floating {
                    match panel {
                        DockPanelId::Sidebar => st.sidebar_last_dock = target,
                        DockPanelId::Inspector => st.inspector_last_dock = target,
                    }
                }
                st.set_hidden(panel, false);
            }
            (prev_st, prev)
        };

        if prev == DockPlacement::Floating && target != DockPlacement::Floating {
            self.close_floating_window(panel);
        }

        self.apply_layout_transition(prev_st);
        self.persist_state_debounced();
    }

    pub fn reset_layout(self: &Rc<Self>) {
        self.close_floating_window(DockPanelId::Sidebar);
        self.close_floating_window(DockPanelId::Inspector);
        self.expand_w_stack.borrow_mut().clear();
        self.expand_h_stack.borrow_mut().clear();
        self.pending_win_size.set(None);
        let prev_st = {
            let mut st = self.state.borrow_mut();
            let prev = *st;
            let mut tmp = WindowState::default();
            tmp.reset_dock_layout();
            *st = DockState::from_window_state(&tmp);
            prev
        };
        self.apply_layout_transition(prev_st);
        self.persist_state_debounced();
    }

    fn suppress_manual_resize_for_ms(&self, ms: u64) {
        self.suppress_resize_until
            .set(Some(std::time::Instant::now() + std::time::Duration::from_millis(ms)));
    }

    fn is_manual_resize_suppressed(&self) -> bool {
        self.suppress_resize_until
            .get()
            .map(|until| std::time::Instant::now() < until)
            .unwrap_or(false)
    }

    fn sync_known_window_size(&self) {
        let cur_w = self.main_window.width().max(self.main_window.default_width());
        let cur_h = self.main_window.height().max(self.main_window.default_height());
        if cur_w > 0 && cur_h > 0 {
            self.last_known_win_size.set((cur_w, cur_h));
        }
    }

    fn sync_known_window_size_after_settle(self: &Rc<Self>) {
        let tx_gen = self.transition_gen.get();
        let weak_idle = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(m) = weak_idle.upgrade() {
                if m.transition_gen.get() == tx_gen && m.pending_win_size.get().is_none() {
                    m.sync_known_window_size();
                }
            }
        });
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(std::time::Duration::from_millis(350), move || {
            if let Some(m) = weak.upgrade() {
                if m.transition_gen.get() == tx_gen && m.pending_win_size.get().is_none() {
                    m.sync_known_window_size();
                }
            }
        });
    }

    /// Forces GTK4 to commit a resize to `(restore_w, restore_h)` even when `default_width` /
    /// `default_height` already equal the target values (e.g. after KWin auto-expanded the live
    /// surface via `xdg_toplevel.set_min_size` without updating GTK4's stored `default_size`).
    fn force_default_size(&self, restore_w: i32, restore_h: i32) {
        if self.main_window.default_width() == restore_w
            && self.main_window.default_height() == restore_h
        {
            self.main_window.set_default_size(-1, -1);
        }
        self.main_window.set_default_size(restore_w, restore_h);
    }

    /// Called whenever the main window's width/height changes. Respects manual user resizes
    /// (clearing any pending pre-expansion restore on that axis) and rescales the Canvas.
    pub fn on_main_window_size_changed(&self) {
        // Ignore synchronous `notify::default-width/height` emitted while a programmatic
        // shrink restore is in flight and `width()/height()` still hold the old expanded size.
        if self.pending_win_size.get().is_some() {
            return;
        }

        let cur_w = self.main_window.width().max(self.main_window.default_width());
        let cur_h = self.main_window.height().max(self.main_window.default_height());
        let (prev_w, prev_h) = self.last_known_win_size.replace((cur_w, cur_h));

        let (should_rescale, w_changed, h_changed) =
            classify_window_size_change(prev_w, prev_h, cur_w, cur_h);
        if !should_rescale {
            return;
        }

        if !self.is_manual_resize_suppressed() && !is_window_constrained(&self.main_window) {
            if w_changed {
                self.expand_w_stack.borrow_mut().clear();
                self.pending_win_size.set(None);
            }
            if h_changed {
                self.expand_h_stack.borrow_mut().clear();
                self.pending_win_size.set(None);
            }
        }

        self.update_canvas_scale();
    }

    /// Unified layout transition handler used on every dock expand, collapse, move, or reset:
    /// 1. Tracks per-axis pre-expansion window size (skipping maximized/fullscreen/tiled windows).
    /// 2. Scales the Canvas *before* mounting expanded docks (stops ratcheting) and unmounts
    ///    collapsed docks *before* forcing the window resize back to compact dimensions.
    /// 3. Restores pre-expansion window size via `force_default_size` with generation-guarded settle timers.
    fn apply_layout_transition(self: &Rc<Self>, prev_st: DockState) {
        let tx_gen = self.transition_gen.get().wrapping_add(1);
        self.transition_gen.set(tx_gen);

        let new_st = *self.state.borrow();
        let cur_w = self.main_window.width();
        let cur_h = self.main_window.height();

        let prev_lr = count_visible_axis_edges(&prev_st, true);
        let new_lr = count_visible_axis_edges(&new_st, true);
        let prev_tb = count_visible_axis_edges(&prev_st, false);
        let new_tb = count_visible_axis_edges(&new_st, false);

        let mut target_win_w: Option<i32> = None;
        let mut target_win_h: Option<i32> = None;

        if self.main_window.is_visible()
            && cur_w > 200
            && cur_h > 200
            && !is_window_constrained(&self.main_window)
        {
            target_win_w = update_axis_restore_stack(
                &mut self.expand_w_stack.borrow_mut(),
                prev_lr,
                new_lr,
                cur_w,
            );
            target_win_h = update_axis_restore_stack(
                &mut self.expand_h_stack.borrow_mut(),
                prev_tb,
                new_tb,
                cur_h,
            );
        } else if is_window_constrained(&self.main_window) {
            self.expand_w_stack.borrow_mut().clear();
            self.expand_h_stack.borrow_mut().clear();
        }

        self.suppress_manual_resize_for_ms(600);

        let eff_w = target_win_w.unwrap_or_else(|| cur_w.max(600));
        let eff_h = target_win_h.unwrap_or_else(|| cur_h.max(400));
        let is_expanding_any = new_lr > prev_lr || new_tb > prev_tb;
        let has_restore_target = target_win_w.is_some() || target_win_h.is_some();

        if has_restore_target {
            let restore_w = target_win_w.unwrap_or(cur_w);
            let restore_h = target_win_h.unwrap_or(cur_h);
            self.pending_win_size.set(Some((restore_w, restore_h)));
            self.last_known_win_size.set((restore_w, restore_h));
        } else {
            self.pending_win_size.set(None);
        }

        // When expanding a dock, shrink/fit Canvas FIRST so mounting the new dock never ratchets
        // the outer window wider. When purely collapsing, unmount the collapsed dock first so
        // growing the Canvas back never spikes min_width while the old dock is still attached.
        if is_expanding_any || !has_restore_target {
            let (avail_w, avail_h) = self.compute_canvas_bounds_for_window(eff_w, eff_h);
            if self.canvas.update_scale_in_bounds(avail_w, avail_h) {
                self.canvas.render_profile_page(&self.profile.borrow());
            }
        }

        self.rebuild_layout();

        if let Some((restore_w, restore_h)) = self.pending_win_size.get() {
            self.force_default_size(restore_w, restore_h);
            let pending_clear = Rc::downgrade(self);
            glib::timeout_add_local_once(std::time::Duration::from_millis(350), move || {
                if let Some(m) = pending_clear.upgrade() {
                    if m.transition_gen.get() != tx_gen {
                        return;
                    }
                    m.pending_win_size.set(None);
                    m.sync_known_window_size();
                    m.update_canvas_scale();
                }
            });
        } else {
            // Record the compositor-settled expanded window size so later notifications
            // are never misclassified as a manual user resize that clears expand_*_stack.
            self.sync_known_window_size_after_settle();
        }
    }

    /// Presents the Actions sidebar (unhiding or raising its floating window) and focuses its search entry.
    pub fn focus_sidebar_search(self: &Rc<Self>) {
        if self.panel_hidden(DockPanelId::Sidebar) {
            self.set_panel_hidden(DockPanelId::Sidebar, false);
        }
        if self.panel_placement(DockPanelId::Sidebar) == DockPlacement::Floating {
            if let Some(ref fw) = *self.floating_sidebar.borrow() {
                fw.window.present();
            }
        }
        self.sidebar.search_entry.grab_focus();
        self.sidebar.search_entry.select_region(0, -1);
    }

    /// Mirrors main window tray hide/restore onto any active floating dock windows.
    pub fn set_floating_windows_visible(&self, visible: bool) {
        let st = *self.state.borrow();
        for panel in [DockPanelId::Sidebar, DockPanelId::Inspector] {
            if st.placement(panel) == DockPlacement::Floating && !st.is_hidden(panel) {
                if let Some(ref fw) = *self.floating_slot(panel).borrow() {
                    if visible {
                        fw.window.set_visible(true);
                        fw.window.present();
                    } else {
                        self.capture_floating_size(panel, &fw.window);
                        fw.window.set_visible(false);
                    }
                }
            }
        }
    }

    /// Captures live geometry into a `WindowState` snapshot (for graceful exit / close persistence).
    pub fn snapshot_into_window_state(&self, target: &mut WindowState) {
        for panel in [DockPanelId::Sidebar, DockPanelId::Inspector] {
            if let Some(ref fw) = *self.floating_slot(panel).borrow() {
                self.capture_floating_size(panel, &fw.window);
            }
        }
        let st = *self.state.borrow();
        let (w, h) = self.pending_win_size.get().unwrap_or_else(|| {
            (
                self.main_window.width().max(600),
                self.main_window.height().max(400),
            )
        });
        target.window_width = w;
        target.window_height = h;
        target.docks_locked = st.docks_locked;
        target.full_height_docks = st.full_height_docks;
        target.sidebar_dock = st.sidebar_dock;
        target.inspector_dock = st.inspector_dock;
        target.sidebar_last_dock = st.sidebar_last_dock;
        target.inspector_last_dock = st.inspector_last_dock;
        target.sidebar_hidden = st.sidebar_hidden;
        target.inspector_hidden = st.inspector_hidden;
        target.sidebar_width = st.sidebar_width;
        target.sidebar_height = st.sidebar_height;
        target.sidebar_position = (w - st.sidebar_width).max(320);
        target.inspector_width = st.inspector_width;
        target.inspector_height = st.inspector_height;
        let (_, avail_h) = self.compute_canvas_bounds();
        target.work_paned_position = avail_h;
        target.sidebar_floating_width = st.sidebar_floating_w;
        target.sidebar_floating_height = st.sidebar_floating_h;
        target.inspector_floating_width = st.inspector_floating_w;
        target.inspector_floating_height = st.inspector_floating_h;
    }

    /// Saves floating geometry and closes floating dock windows cleanly on application quit.
    pub fn prepare_for_quit(&self) {
        self.is_quitting.set(true);
        self.close_floating_window(DockPanelId::Sidebar);
        self.close_floating_window(DockPanelId::Inspector);
    }

    fn persist_state_debounced(&self) {
        for panel in [DockPanelId::Sidebar, DockPanelId::Inspector] {
            if let Some(ref fw) = *self.floating_slot(panel).borrow() {
                self.capture_floating_size(panel, &fw.window);
            }
        }
        let st = *self.state.borrow();
        let (w, h) = self.pending_win_size.get().unwrap_or_else(|| {
            (
                self.main_window.width().max(600),
                self.main_window.height().max(400),
            )
        });
        let (_, avail_h) = self.compute_canvas_bounds_for_window(w, h);
        WindowState::mutate_debounced(move |s| {
            s.window_width = w;
            s.window_height = h;
            s.docks_locked = st.docks_locked;
            s.full_height_docks = st.full_height_docks;
            s.sidebar_dock = st.sidebar_dock;
            s.inspector_dock = st.inspector_dock;
            s.sidebar_last_dock = st.sidebar_last_dock;
            s.inspector_last_dock = st.inspector_last_dock;
            s.sidebar_hidden = st.sidebar_hidden;
            s.inspector_hidden = st.inspector_hidden;
            s.sidebar_width = st.sidebar_width;
            s.sidebar_height = st.sidebar_height;
            s.sidebar_position = (w - st.sidebar_width).max(320);
            s.inspector_width = st.inspector_width;
            s.inspector_height = st.inspector_height;
            s.work_paned_position = avail_h;
            s.sidebar_floating_width = st.sidebar_floating_w;
            s.sidebar_floating_height = st.sidebar_floating_h;
            s.inspector_floating_width = st.inspector_floating_w;
            s.inspector_floating_height = st.inspector_floating_h;
        });
    }

    fn floating_slot(&self, panel: DockPanelId) -> &RefCell<Option<FloatingDockWindow>> {
        match panel {
            DockPanelId::Sidebar => &self.floating_sidebar,
            DockPanelId::Inspector => &self.floating_inspector,
        }
    }

    fn capture_floating_size(&self, panel: DockPanelId, win: &adw::Window) {
        let w = win.width();
        let h = win.height();
        if w > 120 && h > 120 {
            let mut st = self.state.borrow_mut();
            match panel {
                DockPanelId::Sidebar => {
                    st.sidebar_floating_w = w.clamp(240, 1200);
                    st.sidebar_floating_h = h.clamp(260, 1200);
                }
                DockPanelId::Inspector => {
                    st.inspector_floating_w = w.clamp(320, 1400);
                    st.inspector_floating_h = h.clamp(240, 1200);
                }
            }
        }
    }

    fn close_floating_window(&self, panel: DockPanelId) {
        let existing = self.floating_slot(panel).borrow_mut().take();
        if let Some(fw) = existing {
            self.capture_floating_size(panel, &fw.window);
            if panel == DockPanelId::Inspector {
                PropertyInspector::cancel_hotkey_capture();
            }
            let content = self.content_widget(panel);
            detach_from_parent(&content);
            fw.is_programmatic_close.set(true);
            fw.window.close();
        }
    }

    fn open_floating_window(self: &Rc<Self>, panel: DockPanelId) {
        if self.floating_slot(panel).borrow().is_some() {
            if let Some(ref fw) = *self.floating_slot(panel).borrow() {
                if !self.panel_hidden(panel) {
                    fw.window.set_visible(true);
                    fw.window.present();
                }
            }
            return;
        }

        if panel == DockPanelId::Inspector {
            PropertyInspector::cancel_hotkey_capture();
        }
        let content = self.content_widget(panel);
        detach_from_parent(&content);
        content.set_visible(true);
        content.set_size_request(-1, -1);

        let (def_w, def_h) = {
            let st = self.state.borrow();
            match panel {
                DockPanelId::Sidebar => (st.sidebar_floating_w, st.sidebar_floating_h),
                DockPanelId::Inspector => (st.inspector_floating_w, st.inspector_floating_h),
            }
        };

        if panel == DockPanelId::Inspector {
            let compact = def_w < COMPACT_INSPECTOR_THRESHOLD_PX;
            self.inspector.set_compact_layout(compact);
            self.insp_scroll
                .set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        }

        let float_win = adw::Window::builder()
            .application(&self.app)
            .title(format!("{} — Ballista", panel.title()))
            .default_width(def_w)
            .default_height(def_h)
            .build();
        float_win.add_css_class("ballista-floating-dock");

        let toolbar_view = adw::ToolbarView::new();
        let header_bar = adw::HeaderBar::new();
        header_bar.add_css_class("ballista-headerbar");
        header_bar.add_css_class("floating-dock-headerbar");

        let dock_controls = gtk::Box::new(Orientation::Horizontal, 2);
        dock_controls.add_css_class("linked");

        let redock_btn = gtk::Button::new();
        let redock_inner = gtk::Box::new(Orientation::Horizontal, 5);
        let redock_ico = gtk::Image::from_icon_name("view-restore-symbolic");
        redock_ico.set_pixel_size(14);
        let redock_lbl = gtk::Label::new(Some("Dock"));
        redock_inner.append(&redock_ico);
        redock_inner.append(&redock_lbl);
        redock_btn.set_child(Some(&redock_inner));
        redock_btn.add_css_class("flat");
        redock_btn.set_tooltip_text(Some("Snap panel back into main window"));
        {
            let mgr = Rc::downgrade(self);
            redock_btn.connect_clicked(move |_| {
                if let Some(m) = mgr.upgrade() {
                    let target = m.state.borrow().last_dock(panel);
                    m.set_panel_placement(panel, target);
                }
            });
        }

        let edge_menu_btn = gtk::MenuButton::new();
        edge_menu_btn.set_icon_name("pan-down-symbolic");
        edge_menu_btn.add_css_class("flat");
        edge_menu_btn.set_tooltip_text(Some("Choose dock edge"));
        {
            let pop = gtk::Popover::new();
            pop.add_css_class("menu");
            let pop_box = gtk::Box::new(Orientation::Vertical, 2);
            pop_box.set_margin_top(4);
            pop_box.set_margin_bottom(4);
            pop_box.set_margin_start(4);
            pop_box.set_margin_end(4);
            for (label, edge) in [
                ("Dock Left", DockPlacement::Left),
                ("Dock Right", DockPlacement::Right),
                ("Dock Top", DockPlacement::Top),
                ("Dock Bottom", DockPlacement::Bottom),
            ] {
                let item = gtk::Button::with_label(label);
                item.add_css_class("flat");
                if let Some(child) = item.child().and_downcast::<gtk::Label>() {
                    child.set_xalign(0.0);
                }
                let mgr = Rc::downgrade(self);
                let pop_ref = pop.clone();
                item.connect_clicked(move |_| {
                    pop_ref.popdown();
                    if let Some(m) = mgr.upgrade() {
                        m.set_panel_placement(panel, edge);
                    }
                });
                pop_box.append(&item);
            }
            pop.set_child(Some(&pop_box));
            edge_menu_btn.set_popover(Some(&pop));
        }

        dock_controls.append(&redock_btn);
        dock_controls.append(&edge_menu_btn);
        header_bar.pack_start(&dock_controls);

        // Double-click floating headerbar snaps back to previous dock edge
        let dbl = gtk::GestureClick::new();
        dbl.set_button(1);
        {
            let mgr = Rc::downgrade(self);
            dbl.connect_released(move |_, n_press, _, _| {
                if n_press == 2 {
                    if let Some(m) = mgr.upgrade() {
                        let target = m.state.borrow().last_dock(panel);
                        m.set_panel_placement(panel, target);
                    }
                }
            });
        }
        header_bar.add_controller(dbl);

        toolbar_view.add_top_bar(&header_bar);
        toolbar_view.set_content(Some(&content));
        float_win.set_content(Some(&toolbar_view));

        let is_prog_close = Rc::new(Cell::new(false));
        {
            let mgr = Rc::downgrade(self);
            let prog = is_prog_close.clone();
            float_win.connect_close_request(move |win| {
                if prog.get() {
                    return glib::Propagation::Proceed;
                }
                if let Some(m) = mgr.upgrade() {
                    m.capture_floating_size(panel, win);
                    if m.is_quitting.get() {
                        return glib::Propagation::Proceed;
                    }
                    // Closing a floating dock snaps it cleanly back into the main window so panels never get lost
                    let target = m.state.borrow().last_dock(panel);
                    let m_idle = m.clone();
                    glib::idle_add_local_once(move || {
                        m_idle.set_panel_placement(panel, target);
                    });
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
        }

        if panel == DockPanelId::Inspector {
            let insp = self.inspector.clone();
            float_win.connect_default_width_notify(move |w| {
                let width = w.width().max(w.default_width());
                if width > 0 {
                    let compact = width < COMPACT_INSPECTOR_THRESHOLD_PX;
                    insp.set_compact_layout(compact);
                }
            });
        }

        let should_show = !self.panel_hidden(panel) && self.main_window.is_visible();
        *self.floating_slot(panel).borrow_mut() = Some(FloatingDockWindow {
            window: float_win.clone(),
            is_programmatic_close: is_prog_close,
        });

        if should_show {
            float_win.present();
        }
    }

    fn update_dock_headers_visibility(&self) {
        let locked = self.is_locked();
        self.sidebar_chrome.header.set_visible(!locked);
        self.inspector_chrome.header.set_visible(!locked);
    }

    fn update_divider_tooltips(&self) {
        let locked = self.is_locked();
        for (grip, collapsed) in self.divider_grips.borrow().iter() {
            let tip = if *collapsed {
                "Right-click for dock options"
            } else if locked {
                "Right-click to unlock docks"
            } else {
                "Right-click to lock docks"
            };
            grip.set_tooltip_text(Some(tip));
        }
    }

    /// Computes the true pixels reserved by an edge, taking the maximum of the saved
    /// dock size and each visible panel wrapper's real GTK minimum size on that axis.
    /// This prevents overestimating available canvas space when a docked panel (e.g.
    /// Button Settings with wide action controls) has a content minimum wider than the
    /// saved `inspector_width`.
    fn actual_edge_reserved_px(&self, st: &DockState, edge: DockPlacement) -> i32 {
        let panels = st.panels_on_edge(edge);
        if panels.is_empty() {
            return 0;
        }
        let any_visible = panels.iter().any(|p| !st.is_hidden(*p));
        if !any_visible {
            return 14;
        }
        let orient = if edge.is_vertical_edge() {
            Orientation::Horizontal
        } else {
            Orientation::Vertical
        };
        let size = panels
            .iter()
            .filter(|p| !st.is_hidden(**p))
            .map(|p| {
                let saved = st.edge_size_for(*p, edge);
                let wrapper = &self.chrome(*p).wrapper;
                let content_min = if wrapper.is_visible() {
                    wrapper.measure(orient, -1).0
                } else {
                    0
                };
                saved.max(content_min)
            })
            .max()
            .unwrap_or(240);
        size + 14
    }

    fn compute_canvas_bounds_for_window(&self, win_w: i32, win_h: i32) -> (i32, i32) {
        let st = *self.state.borrow();
        let total_w = win_w.max(600);
        let total_h = (win_h.max(400) - 48).max(320);

        let avail_w = (total_w
            - self.actual_edge_reserved_px(&st, DockPlacement::Left)
            - self.actual_edge_reserved_px(&st, DockPlacement::Right))
        .max(240);
        let avail_h = (total_h
            - self.actual_edge_reserved_px(&st, DockPlacement::Top)
            - self.actual_edge_reserved_px(&st, DockPlacement::Bottom))
        .max(240);
        (avail_w, avail_h)
    }

    /// Computes available `(width, height)` for the central Canvas accounting for visible docked panels.
    pub fn compute_canvas_bounds(&self) -> (i32, i32) {
        if let Some((pw, ph)) = self.pending_win_size.get() {
            return self.compute_canvas_bounds_for_window(pw, ph);
        }
        let st = *self.state.borrow();
        let (total_w, total_h) = resolve_canvas_host_bounds(
            self.layout_host.width(),
            self.layout_host.height(),
            self.main_window.width(),
            self.main_window.height(),
            self.main_window.default_width(),
            self.main_window.default_height(),
        );

        let avail_w = (total_w
            - self.actual_edge_reserved_px(&st, DockPlacement::Left)
            - self.actual_edge_reserved_px(&st, DockPlacement::Right))
        .max(240);
        let avail_h = (total_h
            - self.actual_edge_reserved_px(&st, DockPlacement::Top)
            - self.actual_edge_reserved_px(&st, DockPlacement::Bottom))
        .max(240);
        (avail_w, avail_h)
    }

    pub fn update_canvas_scale(&self) {
        let (avail_w, avail_h) = self.compute_canvas_bounds();
        if self.canvas.update_scale_in_bounds(avail_w, avail_h) {
            self.canvas.render_profile_page(&self.profile.borrow());
        }
    }

    /// Rescales the canvas immediately on window map (using saved default bounds if
    /// unallocated) and once more on idle after GTK4 completes layout allocation,
    /// without disturbing `expand_*_stack`.
    pub fn on_window_mapped(self: &Rc<Self>) {
        self.update_canvas_scale();
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(m) = weak.upgrade() {
                m.sync_known_window_size();
                m.update_canvas_scale();
            }
        });
    }

    fn attach_panel_into_wrapper(&self, panel: DockPanelId, edge: DockPlacement) {
        if panel == DockPanelId::Inspector {
            PropertyInspector::cancel_hotkey_capture();
            let compact = edge.is_vertical_edge();
            self.inspector.set_compact_layout(compact);
            self.insp_scroll
                .set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        }

        let chrome = self.chrome(panel);
        let content = self.content_widget(panel);
        detach_from_parent(&content);
        content.set_visible(true);
        content.set_size_request(-1, -1);
        chrome.wrapper.append(&content);
        chrome.header.set_visible(!self.is_locked());
    }

    fn build_edge_slot(
        self: &Rc<Self>,
        edge: DockPlacement,
        panels: &[DockPanelId],
    ) -> (gtk::Widget, gtk::CenterBox) {
        let st = *self.state.borrow();
        let visible_panels: Vec<DockPanelId> = panels
            .iter()
            .copied()
            .filter(|p| !st.is_hidden(*p))
            .collect();
        let all_hidden = visible_panels.is_empty();

        for &p in panels {
            self.attach_panel_into_wrapper(p, edge);
            self.chrome(p).wrapper.set_visible(!st.is_hidden(p));
        }

        let slot_container = gtk::Box::new(Orientation::Vertical, 0);
        slot_container.add_css_class("dock-edge-slot");

        if panels.len() == 2 && visible_panels.len() == 2 {
            // Both panels docked on the same edge: allow live split-resizing between them!
            let paned_orient = if edge.is_vertical_edge() {
                Orientation::Vertical
            } else {
                Orientation::Horizontal
            };
            let paned = gtk::Paned::new(paned_orient);
            paned.set_hexpand(true);
            paned.set_vexpand(true);
            paned.set_shrink_start_child(false);
            paned.set_shrink_end_child(false);
            let w0 = &self.chrome(panels[0]).wrapper;
            let w1 = &self.chrome(panels[1]).wrapper;
            detach_from_parent(w0);
            detach_from_parent(w1);
            paned.set_start_child(Some(w0));
            paned.set_end_child(Some(w1));
            slot_container.append(&paned);
        } else {
            for &p in panels {
                let w = &self.chrome(p).wrapper;
                detach_from_parent(w);
                slot_container.append(w);
            }
        }

        let current_sz = if all_hidden {
            st.edge_size_for(panels[0], edge)
        } else {
            visible_panels
                .iter()
                .map(|p| st.edge_size_for(*p, edge))
                .max()
                .unwrap_or_else(|| DockState::default_edge_size_for(panels[0], edge))
        };

        if edge.is_vertical_edge() {
            slot_container.set_hexpand(false);
            slot_container.set_vexpand(true);
            slot_container.set_size_request(current_sz, -1);
        } else {
            slot_container.set_hexpand(true);
            slot_container.set_vexpand(false);
            slot_container.set_size_request(-1, current_sz);
        }
        slot_container.set_visible(!all_hidden);

        // Build integrated Ballista divider rail (resize + collapse works even when docks are locked!)
        let divider = gtk::CenterBox::new();
        let is_vert = edge.is_vertical_edge();
        divider.set_orientation(if is_vert {
            Orientation::Vertical
        } else {
            Orientation::Horizontal
        });
        divider.set_hexpand(!is_vert);
        divider.set_vexpand(is_vert);
        divider.add_css_class(if is_vert {
            "sidebar-divider-rail"
        } else {
            "inspector-divider-rail"
        });
        divider.add_css_class(match edge {
            DockPlacement::Left => "dock-divider-left",
            DockPlacement::Right => "dock-divider-right",
            DockPlacement::Top => "dock-divider-top",
            DockPlacement::Bottom => "dock-divider-bottom",
            DockPlacement::Floating => "",
        });
        if all_hidden {
            divider.add_css_class("collapsed");
        }

        let grip_orient = if is_vert {
            Orientation::Vertical
        } else {
            Orientation::Horizontal
        };
        let start_grip = gtk::Box::new(grip_orient, 0);
        start_grip.set_hexpand(true);
        start_grip.set_vexpand(true);
        let end_grip = gtk::Box::new(grip_orient, 0);
        end_grip.set_hexpand(true);
        end_grip.set_vexpand(true);

        let cursor_name = if all_hidden {
            "pointer"
        } else if is_vert {
            "col-resize"
        } else {
            "row-resize"
        };
        start_grip.set_cursor_from_name(Some(cursor_name));
        end_grip.set_cursor_from_name(Some(cursor_name));

        let chevron_name = match (edge, all_hidden) {
            (DockPlacement::Right, false) => "pan-end-symbolic",
            (DockPlacement::Right, true) => "pan-start-symbolic",
            (DockPlacement::Left, false) => "pan-start-symbolic",
            (DockPlacement::Left, true) => "pan-end-symbolic",
            (DockPlacement::Bottom, false) => "pan-down-symbolic",
            (DockPlacement::Bottom, true) => "pan-up-symbolic",
            (DockPlacement::Top, false) => "pan-up-symbolic",
            (DockPlacement::Top, true) => "pan-down-symbolic",
            (DockPlacement::Floating, _) => "pan-end-symbolic",
        };
        let toggle_icon = gtk::Image::from_icon_name(chevron_name);
        toggle_icon.set_pixel_size(12);

        let toggle_btn = gtk::Button::new();
        toggle_btn.set_child(Some(&toggle_icon));
        toggle_btn.add_css_class(if is_vert {
            "sidebar-divider-toggle"
        } else {
            "inspector-divider-toggle"
        });
        toggle_btn.set_halign(if is_vert {
            gtk::Align::Fill
        } else {
            gtk::Align::Center
        });
        toggle_btn.set_valign(if is_vert {
            gtk::Align::Center
        } else {
            gtk::Align::Fill
        });
        toggle_btn.set_focus_on_click(false);
        toggle_btn.set_cursor_from_name(Some("pointer"));

        let edge_label = if panels.len() == 2 {
            "Actions & Button Settings".to_string()
        } else if panels[0] == DockPanelId::Sidebar {
            "Actions Sidebar (Ctrl+\\)".to_string()
        } else {
            "Appearance & Action Settings (Ctrl+Shift+\\)".to_string()
        };
        let tooltip = if all_hidden {
            format!("Show {edge_label}")
        } else {
            format!("Hide {edge_label}")
        };
        toggle_btn.set_tooltip_text(Some(&tooltip));

        {
            let mgr = Rc::downgrade(self);
            let panels_vec = panels.to_vec();
            toggle_btn.connect_clicked(move |_| {
                if let Some(m) = mgr.upgrade() {
                    let target_hide = !all_hidden;
                    let prev_st = {
                        let mut st = m.state.borrow_mut();
                        let prev = *st;
                        for &p in &panels_vec {
                            st.set_hidden(p, target_hide);
                        }
                        prev
                    };
                    m.apply_layout_transition(prev_st);
                    m.persist_state_debounced();
                }
            });
        }

        // Wire resize drag + single-click-to-unhide / double-click-to-reset on both grips
        let live_sz = Rc::new(Cell::new(current_sz));
        let (min_sz, max_sz_cap) = DockState::min_max_for_edge(panels, edge);
        let opposite_edge = match edge {
            DockPlacement::Left => DockPlacement::Right,
            DockPlacement::Right => DockPlacement::Left,
            DockPlacement::Top => DockPlacement::Bottom,
            DockPlacement::Bottom => DockPlacement::Top,
            DockPlacement::Floating => DockPlacement::Floating,
        };

        for grip in [&start_grip, &end_grip] {
            self.divider_grips
                .borrow_mut()
                .push((grip.clone().upcast(), all_hidden));

            let drag = gtk::GestureDrag::new();
            drag.set_button(1);
            let drag_active = Rc::new(Cell::new(false));
            let drag_did_resize = Rc::new(Cell::new(false));
            let drag_start_coord = Rc::new(Cell::new(0.0f64));
            let drag_start_sz = Rc::new(Cell::new(current_sz));
            let drag_start_total = Rc::new(Cell::new(0i32));
            let drag_start_reserved = Rc::new(Cell::new(14i32));

            {
                let active_b = drag_active.clone();
                let did_resize_b = drag_did_resize.clone();
                let start_c_b = drag_start_coord.clone();
                let start_sz_b = drag_start_sz.clone();
                let start_tot_b = drag_start_total.clone();
                let start_res_b = drag_start_reserved.clone();
                let live_b = live_sz.clone();
                let grip_b = grip.clone();
                let div_b = divider.clone();
                let host_b = self.layout_host.clone();
                let mgr_b = Rc::downgrade(self);
                drag.connect_drag_begin(move |_, sx, sy| {
                    did_resize_b.set(false);
                    if all_hidden {
                        active_b.set(false);
                        return;
                    }
                    if let Some(pt) = grip_b
                        .compute_point(&host_b, &gtk::graphene::Point::new(sx as f32, sy as f32))
                    {
                        // Snapshot workspace bounds once at drag start so resizing a dock can never
                        // trigger a runaway window-growth feedback loop on KDE/Wayland.
                        let total = if is_vert {
                            host_b.width().max(480)
                        } else {
                            host_b.height().max(360)
                        };
                        let reserved_other = mgr_b
                            .upgrade()
                            .map(|m| {
                                let st = m.state.borrow();
                                14 + m.actual_edge_reserved_px(&st, opposite_edge)
                            })
                            .unwrap_or(14);
                        start_tot_b.set(total);
                        start_res_b.set(reserved_other);
                        start_c_b.set(if is_vert { pt.x() as f64 } else { pt.y() as f64 });
                        start_sz_b.set(live_b.get());
                        active_b.set(true);
                        div_b.add_css_class("dragging");
                    }
                });
            }

            {
                let active_u = drag_active.clone();
                let did_resize_u = drag_did_resize.clone();
                let start_c_u = drag_start_coord.clone();
                let start_sz_u = drag_start_sz.clone();
                let start_tot_u = drag_start_total.clone();
                let start_res_u = drag_start_reserved.clone();
                let live_u = live_sz.clone();
                let slot_u = slot_container.clone();
                let grip_u = grip.clone();
                let host_u = self.layout_host.clone();
                let mgr_u = Rc::downgrade(self);
                let panels_u = panels.to_vec();
                drag.connect_drag_update(move |gesture, ox, oy| {
                    if !active_u.get() || all_hidden {
                        return;
                    }
                    let (sx, sy) = gesture.start_point().unwrap_or((0.0, 0.0));
                    if let Some(pt) = grip_u.compute_point(
                        &host_u,
                        &gtk::graphene::Point::new((sx + ox) as f32, (sy + oy) as f32),
                    ) {
                        let Some(m) = mgr_u.upgrade() else {
                            return;
                        };
                        let cur_coord = if is_vert { pt.x() as f64 } else { pt.y() as f64 };
                        let delta = cur_coord - start_c_u.get();
                        let signed_delta = match edge {
                            DockPlacement::Left | DockPlacement::Top => delta,
                            DockPlacement::Right | DockPlacement::Bottom => -delta,
                            DockPlacement::Floating => 0.0,
                        };
                        let avail_total = start_tot_u.get();
                        let reserved_other = start_res_u.get();
                        let desired_sz = (start_sz_u.get() + signed_delta.round() as i32)
                            .clamp(min_sz, max_sz_cap);

                        // Ignore 0px / sub-pixel click jitter so clicking an open divider rail
                        // never spuriously rescales Canvas or widens a compact expanded window.
                        if desired_sz == live_u.get() {
                            return;
                        }

                        // 1. Shrink Canvas FIRST for prospective size so its minimum size drops
                        //    before the dock requests more space.
                        let (prosp_w, prosp_h) = if is_vert {
                            let avail_w = (avail_total - desired_sz - reserved_other).max(200);
                            let (_, cur_h) = m.compute_canvas_bounds();
                            (avail_w, cur_h)
                        } else {
                            let (cur_w, _) = m.compute_canvas_bounds();
                            let avail_h = (avail_total - desired_sz - reserved_other).max(200);
                            (cur_w, avail_h)
                        };
                        let mut scaled = m.canvas.update_scale_in_bounds(prosp_w, prosp_h);

                        // 2. Measure the Canvas's real GTK minimum size on this axis and clamp strictly
                        //    so dock + canvas_min + dividers never exceed the snapshotted window bounds.
                        let (canvas_min, _, _, _) = m.canvas.container.measure(
                            if is_vert {
                                Orientation::Horizontal
                            } else {
                                Orientation::Vertical
                            },
                            -1,
                        );
                        let dynamic_max = compute_max_fitting_dock_size(
                            avail_total,
                            canvas_min,
                            reserved_other,
                            min_sz,
                            max_sz_cap,
                        );
                        let new_sz = desired_sz.clamp(min_sz, dynamic_max);

                        if new_sz != live_u.get() {
                            did_resize_u.set(true);
                            m.suppress_manual_resize_for_ms(450);
                            live_u.set(new_sz);
                            {
                                let mut st = m.state.borrow_mut();
                                for &p in &panels_u {
                                    st.set_edge_size_for(p, edge, new_sz);
                                }
                            }
                            let (final_w, final_h) = if is_vert {
                                let avail_w = (avail_total - new_sz - reserved_other).max(200);
                                let (_, cur_h) = m.compute_canvas_bounds();
                                (avail_w, cur_h)
                            } else {
                                let (cur_w, _) = m.compute_canvas_bounds();
                                let avail_h = (avail_total - new_sz - reserved_other).max(200);
                                (cur_w, avail_h)
                            };
                            if m.canvas.update_scale_in_bounds(final_w, final_h) {
                                scaled = true;
                            }
                            if is_vert {
                                slot_u.set_size_request(new_sz, -1);
                            } else {
                                slot_u.set_size_request(-1, new_sz);
                            }
                        } else if scaled {
                            // Clamped back to live_u: restore Canvas scale to the unchanged slot size.
                            let unchanged_sz = live_u.get();
                            let (restore_w, restore_h) = if is_vert {
                                let avail_w = (avail_total - unchanged_sz - reserved_other).max(200);
                                let (_, cur_h) = m.compute_canvas_bounds();
                                (avail_w, cur_h)
                            } else {
                                let (cur_w, _) = m.compute_canvas_bounds();
                                let avail_h = (avail_total - unchanged_sz - reserved_other).max(200);
                                (cur_w, avail_h)
                            };
                            let _ = m.canvas.update_scale_in_bounds(restore_w, restore_h);
                            scaled = false;
                        }
                        if scaled {
                            m.canvas.render_profile_page(&m.profile.borrow());
                        }
                    }
                });
            }

            {
                let active_e = drag_active.clone();
                let did_resize_e = drag_did_resize.clone();
                let div_e = divider.clone();
                let mgr_e = Rc::downgrade(self);
                drag.connect_drag_end(move |_, _, _| {
                    div_e.remove_css_class("dragging");
                    let was_active = active_e.replace(false);
                    let did_resize = did_resize_e.replace(false);
                    if !was_active || !did_resize {
                        return;
                    }
                    if let Some(m) = mgr_e.upgrade() {
                        m.suppress_manual_resize_for_ms(450);
                        m.sync_known_window_size_after_settle();
                        m.persist_state_debounced();
                    }
                });
            }

            {
                let active_c = drag_active.clone();
                let did_resize_c = drag_did_resize.clone();
                let div_c = divider.clone();
                drag.connect_cancel(move |_, _| {
                    div_c.remove_css_class("dragging");
                    active_c.set(false);
                    did_resize_c.set(false);
                });
            }

            grip.add_controller(drag);

            let rail_click = gtk::GestureClick::new();
            rail_click.set_button(1);
            let mgr_rc = Rc::downgrade(self);
            let panels_rc = panels.to_vec();
            let slot_rc = slot_container.clone();
            let host_rc = self.layout_host.clone();
            let live_rc = live_sz.clone();
            rail_click.connect_released(move |_, n_press, _, _| {
                let Some(m) = mgr_rc.upgrade() else {
                    return;
                };
                if all_hidden {
                    if n_press == 1 {
                        let prev_st = {
                            let mut st = m.state.borrow_mut();
                            let prev = *st;
                            for &p in &panels_rc {
                                st.set_hidden(p, false);
                            }
                            prev
                        };
                        m.apply_layout_transition(prev_st);
                        m.persist_state_debounced();
                    }
                } else if n_press == 2 {
                    let current_live = live_rc.get();
                    let default_sz = panels_rc
                        .iter()
                        .map(|p| DockState::default_edge_size_for(*p, edge))
                        .max()
                        .unwrap_or(300);
                    if default_sz == current_live {
                        return;
                    }

                    let avail_total = if is_vert {
                        host_rc.width().max(480)
                    } else {
                        host_rc.height().max(360)
                    };
                    let reserved_other = {
                        let st = m.state.borrow();
                        14 + m.actual_edge_reserved_px(&st, opposite_edge)
                    };

                    // When growing back toward default, shrink Canvas first before measuring its real
                    // GTK minimum size so double-clicking can never widen the outer window or clear
                    // the pre-expansion restore stack.
                    let mut scaled = false;
                    let max_fit = if default_sz > current_live {
                        let (prosp_w, prosp_h) = if is_vert {
                            let avail_w = (avail_total - default_sz - reserved_other).max(200);
                            let (_, cur_h) = m.compute_canvas_bounds();
                            (avail_w, cur_h)
                        } else {
                            let (cur_w, _) = m.compute_canvas_bounds();
                            let avail_h = (avail_total - default_sz - reserved_other).max(200);
                            (cur_w, avail_h)
                        };
                        scaled = m.canvas.update_scale_in_bounds(prosp_w, prosp_h);
                        let (canvas_min, _, _, _) = m.canvas.container.measure(
                            if is_vert {
                                Orientation::Horizontal
                            } else {
                                Orientation::Vertical
                            },
                            -1,
                        );
                        compute_max_fitting_dock_size(
                            avail_total,
                            canvas_min,
                            reserved_other,
                            min_sz,
                            max_sz_cap,
                        )
                    } else {
                        max_sz_cap
                    };

                    let Some(clamped_default) = compute_double_click_reset_size(
                        current_live,
                        default_sz,
                        max_fit,
                        min_sz,
                        max_sz_cap,
                    ) else {
                        if scaled {
                            let (restore_w, restore_h) = if is_vert {
                                let avail_w = (avail_total - current_live - reserved_other).max(200);
                                let (_, cur_h) = m.compute_canvas_bounds();
                                (avail_w, cur_h)
                            } else {
                                let (cur_w, _) = m.compute_canvas_bounds();
                                let avail_h = (avail_total - current_live - reserved_other).max(200);
                                (cur_w, avail_h)
                            };
                            let _ = m.canvas.update_scale_in_bounds(restore_w, restore_h);
                        }
                        return;
                    };

                    m.suppress_manual_resize_for_ms(450);
                    live_rc.set(clamped_default);
                    {
                        let mut st = m.state.borrow_mut();
                        for &p in &panels_rc {
                            st.set_edge_size_for(p, edge, clamped_default);
                        }
                    }
                    let (final_w, final_h) = if is_vert {
                        let avail_w = (avail_total - clamped_default - reserved_other).max(200);
                        let (_, cur_h) = m.compute_canvas_bounds();
                        (avail_w, cur_h)
                    } else {
                        let (cur_w, _) = m.compute_canvas_bounds();
                        let avail_h = (avail_total - clamped_default - reserved_other).max(200);
                        (cur_w, avail_h)
                    };
                    if m.canvas.update_scale_in_bounds(final_w, final_h) {
                        scaled = true;
                    }
                    if is_vert {
                        slot_rc.set_size_request(clamped_default, -1);
                    } else {
                        slot_rc.set_size_request(-1, clamped_default);
                    }
                    if scaled {
                        m.canvas.render_profile_page(&m.profile.borrow());
                    }
                    m.sync_known_window_size_after_settle();
                    m.persist_state_debounced();
                }
            });
            grip.add_controller(rail_click);
        }

        divider.set_start_widget(Some(&start_grip));
        divider.set_center_widget(Some(&toggle_btn));
        divider.set_end_widget(Some(&end_grip));
        self.attach_docks_context_menu(&divider);

        (slot_container.upcast(), divider)
    }

    pub fn rebuild_layout(self: &Rc<Self>) {
        // Safely detach persistent widgets before clearing transient layout containers
        PropertyInspector::cancel_hotkey_capture();
        self.divider_grips.borrow_mut().clear();
        self.placeholders.detach_all();
        detach_from_parent(&self.canvas.container);
        detach_from_parent(&self.sidebar_chrome.wrapper);
        detach_from_parent(&self.inspector_chrome.wrapper);
        clear_box_children(&self.layout_host);

        let st = *self.state.borrow();

        // Sync floating windows for any panel currently in Floating placement
        for panel in [DockPanelId::Sidebar, DockPanelId::Inspector] {
            if st.placement(panel) == DockPlacement::Floating {
                self.open_floating_window(panel);
            } else {
                self.close_floating_window(panel);
            }
        }

        let left_panels = st.panels_on_edge(DockPlacement::Left);
        let right_panels = st.panels_on_edge(DockPlacement::Right);
        let top_panels = st.panels_on_edge(DockPlacement::Top);
        let bottom_panels = st.panels_on_edge(DockPlacement::Bottom);

        if st.full_height_docks {
            // Outer Horizontal Box: [Left Placeholder] [Left + Div] + Inner Vertical Box [Top Placeholder] [Top + Div] [Canvas] [Div + Bottom] [Bottom Placeholder] + [Div + Right] [Right Placeholder]
            let outer_h = gtk::Box::new(Orientation::Horizontal, 0);
            outer_h.set_hexpand(true);
            outer_h.set_vexpand(true);

            outer_h.append(&self.placeholders.left.revealer);
            if !left_panels.is_empty() {
                let (slot, div) = self.build_edge_slot(DockPlacement::Left, &left_panels);
                outer_h.append(&slot);
                outer_h.append(&div);
            }

            let inner_v = gtk::Box::new(Orientation::Vertical, 0);
            inner_v.set_hexpand(true);
            inner_v.set_vexpand(true);

            inner_v.append(&self.placeholders.top.revealer);
            if !top_panels.is_empty() {
                let (slot, div) = self.build_edge_slot(DockPlacement::Top, &top_panels);
                inner_v.append(&slot);
                inner_v.append(&div);
            }

            inner_v.append(&self.canvas.container);

            if !bottom_panels.is_empty() {
                let (slot, div) = self.build_edge_slot(DockPlacement::Bottom, &bottom_panels);
                inner_v.append(&div);
                inner_v.append(&slot);
            }
            inner_v.append(&self.placeholders.bottom.revealer);

            outer_h.append(&inner_v);

            if !right_panels.is_empty() {
                let (slot, div) = self.build_edge_slot(DockPlacement::Right, &right_panels);
                outer_h.append(&div);
                outer_h.append(&slot);
            }
            outer_h.append(&self.placeholders.right.revealer);

            self.layout_host.append(&outer_h);
        } else {
            // Outer Vertical Box: [Top Placeholder] [Top + Div] + Inner Horizontal Box [Left Placeholder] [Left + Div] [Canvas] [Div + Right] [Right Placeholder] + [Div + Bottom] [Bottom Placeholder]
            let outer_v = gtk::Box::new(Orientation::Vertical, 0);
            outer_v.set_hexpand(true);
            outer_v.set_vexpand(true);

            outer_v.append(&self.placeholders.top.revealer);
            if !top_panels.is_empty() {
                let (slot, div) = self.build_edge_slot(DockPlacement::Top, &top_panels);
                outer_v.append(&slot);
                outer_v.append(&div);
            }

            let inner_h = gtk::Box::new(Orientation::Horizontal, 0);
            inner_h.set_hexpand(true);
            inner_h.set_vexpand(true);

            inner_h.append(&self.placeholders.left.revealer);
            if !left_panels.is_empty() {
                let (slot, div) = self.build_edge_slot(DockPlacement::Left, &left_panels);
                inner_h.append(&slot);
                inner_h.append(&div);
            }

            inner_h.append(&self.canvas.container);

            if !right_panels.is_empty() {
                let (slot, div) = self.build_edge_slot(DockPlacement::Right, &right_panels);
                inner_h.append(&div);
                inner_h.append(&slot);
            }
            inner_h.append(&self.placeholders.right.revealer);

            outer_v.append(&inner_h);

            if !bottom_panels.is_empty() {
                let (slot, div) = self.build_edge_slot(DockPlacement::Bottom, &bottom_panels);
                outer_v.append(&div);
                outer_v.append(&slot);
            }
            outer_v.append(&self.placeholders.bottom.revealer);

            self.layout_host.append(&outer_v);
        }

        self.update_dock_headers_visibility();
        self.update_divider_tooltips();
        self.update_canvas_scale();
    }

    /// Builds a clean OBS-style Docks right-click context menu (`Lock Docks`, `Full-Height Docks`,
    /// `Reset Docks`, and per-panel visibility toggles).
    pub fn build_docks_popover(self: &Rc<Self>) -> gtk::Popover {
        let pop = gtk::Popover::new();
        pop.add_css_class("menu");
        pop.add_css_class("docks-menu-popover");

        let root = gtk::Box::new(Orientation::Vertical, 2);
        root.set_margin_top(6);
        root.set_margin_bottom(6);
        root.set_margin_start(6);
        root.set_margin_end(6);
        root.set_width_request(196);

        let st = *self.state.borrow();

        // 1. Lock Docks
        let lock_check = gtk::CheckButton::with_label("Lock Docks");
        lock_check.set_active(st.docks_locked);
        lock_check.add_css_class("docks-menu-check");
        lock_check.set_tooltip_text(Some(
            "Lock panel positions and prevent undocking (resizing and hiding still work)",
        ));
        {
            let mgr = Rc::downgrade(self);
            let pop_ref = pop.clone();
            lock_check.connect_toggled(move |cb| {
                pop_ref.popdown();
                if let Some(m) = mgr.upgrade() {
                    m.set_docks_locked(cb.is_active());
                }
            });
        }
        root.append(&lock_check);

        // 2. Full-Height Docks
        let fh_check = gtk::CheckButton::with_label("Full-Height Docks");
        fh_check.set_active(st.full_height_docks);
        fh_check.add_css_class("docks-menu-check");
        fh_check.set_tooltip_text(Some(
            "Left and right docks span the full height of the window",
        ));
        {
            let mgr = Rc::downgrade(self);
            let pop_ref = pop.clone();
            fh_check.connect_toggled(move |cb| {
                pop_ref.popdown();
                if let Some(m) = mgr.upgrade() {
                    m.set_full_height_docks(cb.is_active());
                }
            });
        }
        root.append(&fh_check);

        // 3. Reset Docks
        let reset_btn = gtk::Button::with_label("Reset Docks");
        reset_btn.add_css_class("flat");
        reset_btn.add_css_class("docks-reset-btn");
        if let Some(lbl) = reset_btn.child().and_downcast::<gtk::Label>() {
            lbl.set_xalign(0.0);
        }
        {
            let mgr = Rc::downgrade(self);
            let pop_ref = pop.clone();
            reset_btn.connect_clicked(move |_| {
                pop_ref.popdown();
                if let Some(m) = mgr.upgrade() {
                    m.reset_layout();
                }
            });
        }
        root.append(&reset_btn);

        let sep = gtk::Separator::new(Orientation::Horizontal);
        sep.set_margin_top(4);
        sep.set_margin_bottom(4);
        root.append(&sep);

        // 4. Individual dock visibility toggles
        for panel in [DockPanelId::Sidebar, DockPanelId::Inspector] {
            let vis_check = gtk::CheckButton::with_label(panel.title());
            vis_check.set_active(!st.is_hidden(panel));
            vis_check.add_css_class("docks-menu-check");
            let mgr = Rc::downgrade(self);
            let pop_ref = pop.clone();
            vis_check.connect_toggled(move |cb| {
                pop_ref.popdown();
                if let Some(m) = mgr.upgrade() {
                    m.set_panel_hidden(panel, !cb.is_active());
                }
            });
            root.append(&vis_check);
        }

        pop.set_child(Some(&root));
        pop
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_payload_roundtrips_and_rejects_unrelated_strings() {
        assert_eq!(
            DockPanelId::from_drag_payload(DockPanelId::Sidebar.drag_payload()),
            Some(DockPanelId::Sidebar)
        );
        assert_eq!(
            DockPanelId::from_drag_payload(DockPanelId::Inspector.drag_payload()),
            Some(DockPanelId::Inspector)
        );
        assert_eq!(DockPanelId::from_drag_payload("{\"plugin_id\":\"x\"}"), None);
        assert_eq!(DockPanelId::from_drag_payload("__ballista_dock__:unknown"), None);
    }

    #[test]
    fn dock_state_defaults_match_locked_right_sidebar_and_bottom_inspector() {
        let ws = WindowState::default();
        let ds = DockState::from_window_state(&ws);
        assert!(ds.docks_locked);
        assert!(ds.full_height_docks);
        assert_eq!(ds.panels_on_edge(DockPlacement::Right), vec![DockPanelId::Sidebar]);
        assert_eq!(ds.panels_on_edge(DockPlacement::Bottom), vec![DockPanelId::Inspector]);
        assert!(ds.panels_on_edge(DockPlacement::Left).is_empty());
        assert!(ds.panels_on_edge(DockPlacement::Top).is_empty());
    }

    #[test]
    fn same_edge_stacking_orders_panels_deterministically() {
        let mut ws = WindowState::default();
        ws.sidebar_dock = DockPlacement::Left;
        ws.inspector_dock = DockPlacement::Left;
        let ds = DockState::from_window_state(&ws);
        assert_eq!(
            ds.panels_on_edge(DockPlacement::Left),
            vec![DockPanelId::Inspector, DockPanelId::Sidebar]
        );
        let (min_w, max_w) = DockState::min_max_for_edge(
            &[DockPanelId::Inspector, DockPanelId::Sidebar],
            DockPlacement::Left,
        );
        assert_eq!((min_w, max_w), (260, 660));
    }

    #[test]
    fn detect_edge_zone_selects_closest_edge_and_honors_sticky_expanded_width() {
        let sizes = (400, 320, 240, 300);
        assert_eq!(
            detect_edge_zone_with_sticky(20.0, 400.0, 1200.0, 800.0, None, sizes),
            Some(DockPlacement::Left)
        );
        assert_eq!(
            detect_edge_zone_with_sticky(1180.0, 400.0, 1200.0, 800.0, None, sizes),
            Some(DockPlacement::Right)
        );
        assert_eq!(
            detect_edge_zone_with_sticky(600.0, 20.0, 1200.0, 800.0, None, sizes),
            Some(DockPlacement::Top)
        );
        assert_eq!(
            detect_edge_zone_with_sticky(600.0, 780.0, 1200.0, 800.0, None, sizes),
            Some(DockPlacement::Bottom)
        );
        assert_eq!(
            detect_edge_zone_with_sticky(600.0, 400.0, 1200.0, 800.0, None, sizes),
            None
        );
        // Once Left placeholder is expanded to 400px, hovering at x=320 stays locked to Left with zero flicker
        assert_eq!(
            detect_edge_zone_with_sticky(
                320.0,
                400.0,
                1200.0,
                800.0,
                Some(DockPlacement::Left),
                sizes
            ),
            Some(DockPlacement::Left)
        );
    }

    #[test]
    fn axis_restore_stack_restores_compact_window_size_across_multi_panel_toggles() {
        let mut w_stack = Vec::new();
        // Compact 700px window -> expand Right dock (grows to 960px) -> collapse -> restores 700px
        assert_eq!(update_axis_restore_stack(&mut w_stack, 0, 1, 700), None);
        assert_eq!(w_stack, vec![700]);
        assert_eq!(update_axis_restore_stack(&mut w_stack, 1, 0, 960), Some(700));
        assert!(w_stack.is_empty());

        // Multi-panel sequence (open Left, open Right, close Right, close Left)
        assert_eq!(update_axis_restore_stack(&mut w_stack, 0, 1, 700), None);
        assert_eq!(update_axis_restore_stack(&mut w_stack, 1, 2, 980), None);
        assert_eq!(update_axis_restore_stack(&mut w_stack, 2, 1, 1300), Some(980));
        assert_eq!(update_axis_restore_stack(&mut w_stack, 1, 0, 980), Some(700));

        // Wide window (1400px) that never needed to grow stays at 1400px on collapse
        assert_eq!(update_axis_restore_stack(&mut w_stack, 0, 1, 1400), None);
        assert_eq!(update_axis_restore_stack(&mut w_stack, 1, 0, 1400), None);
    }

    #[test]
    fn max_fitting_dock_size_never_exceeds_window_minus_real_canvas_min() {
        // 690px workspace height, 360px real Canvas min height, 14px divider -> max dock 312px
        let max_h = compute_max_fitting_dock_size(690, 360, 14, 160, 620);
        assert_eq!(max_h, 312);
        assert!(max_h + 360 + 14 < 690);

        // Very tight workspace clamps cleanly to min_sz without underflow
        let tight = compute_max_fitting_dock_size(450, 360, 14, 160, 620);
        assert_eq!(tight, 160);
    }

    #[test]
    fn double_click_reset_respects_compact_window_bounds_and_skips_noops() {
        // Already at default size -> no-op
        assert_eq!(compute_double_click_reset_size(400, 400, 400, 280, 660), None);
        // Compact window where max_fit (328) cannot grow past current_sz (340) -> no-op (never widens outer window)
        assert_eq!(compute_double_click_reset_size(340, 400, 328, 280, 660), None);
        // Shrunk dock (280) can safely grow up to max_fit (350) without pushing the outer window wider
        assert_eq!(compute_double_click_reset_size(280, 400, 350, 280, 660), Some(350));
        // Oversized dock (520) shrinks cleanly back to default (400)
        assert_eq!(compute_double_click_reset_size(520, 400, 520, 280, 660), Some(400));
    }

    #[test]
    fn classify_window_size_change_ignores_noop_move_configures() {
        // KWin titlebar move emits configure with identical dimensions -> no rescale, no stack clear
        assert_eq!(
            classify_window_size_change(1010, 540, 1010, 540),
            (false, false, false)
        );
        // Sub-2px compositor jitter also ignored
        assert_eq!(
            classify_window_size_change(1010, 540, 1011, 539),
            (false, false, false)
        );
        // Real manual width resize -> rescale + clear width restore stack
        assert_eq!(
            classify_window_size_change(1010, 540, 1120, 540),
            (true, true, false)
        );
        // Initial uninitialized size -> rescale allowed without claiming manual resize
        assert_eq!(
            classify_window_size_change(0, 0, 1010, 540),
            (true, false, false)
        );
    }

    #[test]
    fn resolve_canvas_host_bounds_uses_default_size_before_gtk_allocation() {
        // Background tray boot before first map: host=0x0, win=0x0, default=1100x980
        assert_eq!(
            resolve_canvas_host_bounds(0, 0, 0, 0, 1100, 980),
            (1100, 932)
        );
        // Live allocated layout_host wins over window/default sizes
        assert_eq!(
            resolve_canvas_host_bounds(1080, 910, 1100, 980, 1100, 980),
            (1080, 910)
        );
        // Zero defaults still clamp safely to minimum floor
        assert_eq!(resolve_canvas_host_bounds(0, 0, 0, 0, 0, 0), (600, 352));
    }
}
