use crate::core::asset_packs::{
    AssetPackManager, IconPackEntry, InstalledIconPack, InstalledWallpaperPack, WallpaperPackEntry,
};
use adw::prelude::*;
use adw::{HeaderBar, ToolbarView, Window};
use gtk::{
    Box, Button, FileDialog, FlowBox, Image, Label, Orientation, Overlay, Picture, ScrolledWindow,
    SearchEntry, Stack,
};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;

#[derive(Hash, PartialEq, Eq, Clone)]
struct AssetTexKey {
    path: PathBuf,
    stamp: Option<(u128, u64, u64)>,
    w: i32,
    h: i32,
}

struct AssetTexCache {
    map: HashMap<AssetTexKey, gtk::gdk::Texture>,
    order: VecDeque<AssetTexKey>,
    max_entries: usize,
}

impl AssetTexCache {
    fn new(max_entries: usize) -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
            max_entries,
        }
    }

    fn get(&self, key: &AssetTexKey) -> Option<gtk::gdk::Texture> {
        self.map.get(key).cloned()
    }

    fn insert(&mut self, key: AssetTexKey, tex: gtk::gdk::Texture) {
        if let std::collections::hash_map::Entry::Occupied(mut e) = self.map.entry(key.clone()) {
            e.insert(tex);
            return;
        }
        while self.map.len() >= self.max_entries {
            if let Some(oldest) = self.order.pop_front() {
                self.map.remove(&oldest);
            } else {
                break;
            }
        }
        self.order.push_back(key.clone());
        self.map.insert(key, tex);
    }
}

thread_local! {
    static ASSET_PICKER_TEX_CACHE: RefCell<AssetTexCache> = RefCell::new(AssetTexCache::new(256));
}

fn attach_picker_shortcuts(window: &Window, search: &SearchEntry) {
    let key_ctrl = gtk::EventControllerKey::new();
    let win_k = window.clone();
    let search_k = search.clone();
    key_ctrl.connect_key_pressed(move |_, key, _, mods| {
        if key == gtk::gdk::Key::Escape {
            if !search_k.text().is_empty() {
                search_k.set_text("");
                return glib::Propagation::Stop;
            }
            win_k.close();
            return glib::Propagation::Stop;
        }
        if mods.contains(gtk::gdk::ModifierType::CONTROL_MASK)
            && matches!(key, gtk::gdk::Key::f | gtk::gdk::Key::F)
        {
            search_k.grab_focus();
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    window.add_controller(key_ctrl);
}

fn decode_tile_texture(path: &Path, w: i32, h: i32) -> Option<gtk::gdk::Texture> {
    let key = AssetTexKey {
        path: path.to_path_buf(),
        stamp: path
            .to_str()
            .and_then(crate::ui::canvas::file_content_stamp),
        w,
        h,
    };
    if let Some(cached) = ASSET_PICKER_TEX_CACHE.with(|c| c.borrow().get(&key)) {
        return Some(cached);
    }

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    // Load crisp native/HiDPI textures directly (avoids gdk-pixbuf bilinear downscale blur!)
    let tex_opt: Option<gtk::gdk::Texture> = if matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "bmp") {
        gtk::gdk::Texture::from_file(&gio::File::for_path(path)).ok()
    } else if ext == "svg" {
        gdk_pixbuf::Pixbuf::from_file_at_scale(path, w * 2, h * 2, true)
            .ok()
            .map(|pb| gtk::gdk::Texture::for_pixbuf(&pb))
    } else if let Ok(img) = image::open(path) {
        // Crisp Lanczos3 decode for animated WebP/APNG/GIF or fallback formats (full 2x HiDPI resolution)
        let max_w = (w * 2).max(144) as u32;
        let max_h = (h * 2).max(144) as u32;
        let rgba = if img.width() > max_w || img.height() > max_h {
            img.resize(max_w, max_h, image::imageops::FilterType::Lanczos3)
                .to_rgba8()
        } else {
            img.to_rgba8()
        };
        let (rw, rh) = rgba.dimensions();
        let bytes = glib::Bytes::from_owned(rgba.into_raw());
        Some(
            gtk::gdk::MemoryTexture::new(
                rw as i32,
                rh as i32,
                gtk::gdk::MemoryFormat::R8g8b8a8,
                &bytes,
                (rw * 4) as usize,
            )
            .upcast(),
        )
    } else {
        gdk_pixbuf::Pixbuf::from_file_at_scale(path, w * 2, h * 2, true)
            .ok()
            .map(|pb| gtk::gdk::Texture::for_pixbuf(&pb))
    };

    if let Some(ref tex) = tex_opt {
        ASSET_PICKER_TEX_CACHE.with(|c| c.borrow_mut().insert(key, tex.clone()));
    }
    tex_opt
}

fn load_tile_picture(path: &Path, w: i32, h: i32, fit: gtk::ContentFit) -> Picture {
    let pic = Picture::new();
    pic.set_can_shrink(true);
    pic.set_content_fit(fit);
    pic.set_size_request(w, h);
    if let Some(tex) = decode_tile_texture(path, w, h) {
        pic.set_paintable(Some(&tex));
    }
    pic
}

fn open_local_image_file_dialog(
    parent: &impl IsA<gtk::Window>,
    title: &str,
    on_selected: Rc<dyn Fn(String)>,
) {
    let dialog = FileDialog::builder().title(title).build();
    let filter = gtk::FileFilter::new();
    filter.set_name(Some(
        "Image & Animation Files (*.png, *.apng, *.svg, *.jpg, *.gif, *.webp, *.bmp)",
    ));
    for mime in [
        "image/png",
        "image/apng",
        "image/svg+xml",
        "image/jpeg",
        "image/gif",
        "image/webp",
        "image/bmp",
    ] {
        filter.add_mime_type(mime);
    }
    for pat in [
        "*.png", "*.apng", "*.svg", "*.jpg", "*.jpeg", "*.gif", "*.webp", "*.bmp",
    ] {
        filter.add_pattern(pat);
    }
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&filter);
    dialog.set_filters(Some(&filters));

    dialog.open(Some(parent), gio::Cancellable::NONE, move |res| {
        if let Ok(file) = res {
            if let Some(path) = file.path() {
                on_selected(path.to_string_lossy().to_string());
            }
        }
    });
}

fn build_icon_tile_button(
    pack: &InstalledIconPack,
    entry: &IconPackEntry,
    on_pick: Rc<dyn Fn(String)>,
    close_win: Window,
) -> Button {
    let full_path = pack.resolve_icon_path(entry);
    let btn = Button::new();
    btn.add_css_class("flat");
    btn.set_tooltip_text(Some(&format!("{} ({})", entry.name, pack.name)));

    let vbox = Box::new(Orientation::Vertical, 4);
    vbox.set_halign(gtk::Align::Center);
    vbox.set_margin_top(6);
    vbox.set_margin_bottom(6);
    vbox.set_margin_start(6);
    vbox.set_margin_end(6);

    let ov = Overlay::new();
    let pic = load_tile_picture(&full_path, 68, 68, gtk::ContentFit::Contain);
    ov.set_child(Some(&pic));

    if entry.animated {
        let badge = Label::new(Some("ANIM"));
        badge.add_css_class("caption");
        badge.add_css_class("accent");
        badge.set_halign(gtk::Align::End);
        badge.set_valign(gtk::Align::Start);
        badge.set_margin_top(2);
        badge.set_margin_end(2);
        ov.add_overlay(&badge);
    }

    let lbl = Label::new(Some(&entry.name));
    lbl.add_css_class("caption");
    lbl.set_ellipsize(pango::EllipsizeMode::End);
    lbl.set_max_width_chars(12);
    lbl.set_xalign(0.5);

    vbox.append(&ov);
    vbox.append(&lbl);
    btn.set_child(Some(&vbox));

    let path_str = full_path.to_string_lossy().to_string();
    btn.connect_clicked(move |_| {
        on_pick(path_str.clone());
        close_win.close();
    });
    btn
}

/// Opens the unified Ballista Icon Picker modal supporting:
/// - Plugin-Exclusive Icon Packs (auto-shown when the selected action belongs to a plugin, e.g. OBS Studio,
///   with one-click whole-plugin Theme application + per-key icon selection)
/// - Global Icon Packs (Elgato-style searchable library always available on every key, including plugin keys)
/// - "Browse Local Icons..." for custom files on disk
/// - "Get More in Store" shortcut straight to Ballista Store -> Icons & Wallpapers
pub fn open_icon_picker_dialog(
    parent: &impl IsA<gtk::Window>,
    title: &str,
    context_plugin_id: Option<String>,
    context_plugin_name: Option<String>,
    on_pick_file: Rc<dyn Fn(String)>,
    on_apply_plugin_theme: Rc<dyn Fn(String, Option<String>)>,
    on_open_store_assets: Rc<dyn Fn()>,
) {
    let window = Window::builder()
        .title(title)
        .transient_for(parent)
        .modal(true)
        .default_width(780)
        .default_height(640)
        .build();
    window.add_css_class("ballista-modal");
    window.add_css_class("ballista-midnight-window");

    let toolbar = ToolbarView::new();
    let header = HeaderBar::new();
    header.add_css_class("ballista-headerbar");

    let browse_local_btn = Button::with_label("Browse Local Icons…");
    browse_local_btn.add_css_class("flat");
    browse_local_btn.set_tooltip_text(Some("Pick an icon file (.png, .svg, .webp, .gif) from your computer"));
    header.pack_start(&browse_local_btn);

    let store_btn = Button::with_label("Get More in Store");
    store_btn.add_css_class("suggested-action");
    header.pack_end(&store_btn);
    toolbar.add_top_bar(&header);

    let root = Box::new(Orientation::Vertical, 12);
    root.set_margin_top(14);
    root.set_margin_bottom(14);
    root.set_margin_start(16);
    root.set_margin_end(16);

    let has_plugin_ctx = context_plugin_id
        .as_deref()
        .map(|s| !s.is_empty() && s != "system" && s != "ballista")
        .unwrap_or(false);
    let plugin_id_owned = context_plugin_id.unwrap_or_default();
    let plugin_label = context_plugin_name
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Plugin".to_string());

    // Top controls: Tabs (Plugin Packs / Global Packs) + Search Entry
    let top_row = Box::new(Orientation::Horizontal, 10);
    let tab_bar = Box::new(Orientation::Horizontal, 6);
    let plugin_tab_btn = Button::with_label(&format!("{plugin_label} Packs"));
    plugin_tab_btn.add_css_class("pill");
    let global_tab_btn = Button::with_label("Global Packs");
    global_tab_btn.add_css_class("pill");

    if has_plugin_ctx {
        plugin_tab_btn.add_css_class("suggested-action");
        tab_bar.append(&plugin_tab_btn);
    } else {
        global_tab_btn.add_css_class("suggested-action");
    }
    tab_bar.append(&global_tab_btn);
    top_row.append(&tab_bar);

    let search = SearchEntry::new();
    search.set_placeholder_text(Some("Search icons by name or tag…"));
    search.set_hexpand(true);
    top_row.append(&search);
    root.append(&top_row);

    let stack = Stack::new();
    stack.set_vexpand(true);

    // ---- Tab 1: Plugin-Exclusive Icon Packs ----
    let plugin_scroll = ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .vexpand(true)
        .build();
    let plugin_box = Box::new(Orientation::Vertical, 14);
    plugin_scroll.set_child(Some(&plugin_box));

    // ---- Tab 2: Global Icon Packs ----
    let global_scroll = ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .vexpand(true)
        .build();
    let global_box = Box::new(Orientation::Vertical, 12);
    global_scroll.set_child(Some(&global_box));

    if has_plugin_ctx {
        stack.add_named(&plugin_scroll, Some("plugin"));
    }
    stack.add_named(&global_scroll, Some("global"));
    stack.set_visible_child_name(if has_plugin_ctx { "plugin" } else { "global" });
    root.append(&stack);

    let plugin_packs = if has_plugin_ctx {
        AssetPackManager::list_plugin_icon_packs(&plugin_id_owned)
    } else {
        Vec::new()
    };
    let global_packs = AssetPackManager::list_global_icon_packs();
    let active_theme_id: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(
        if has_plugin_ctx {
            AssetPackManager::active_theme_for_plugin(&plugin_id_owned).map(|p| p.id)
        } else {
            None
        },
    ));
    let selected_global_pack: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));

    // Render helper for Plugin-Exclusive Packs tab
    let render_plugin_tab: Rc<dyn Fn(&str)> = {
        let pbox = plugin_box.clone();
        let packs = plugin_packs.clone();
        let pid_c = plugin_id_owned.clone();
        let pname_c = plugin_label.clone();
        let active_id_c = active_theme_id.clone();
        let on_pick_c = on_pick_file.clone();
        let on_theme_c = on_apply_plugin_theme.clone();
        let on_store_c = on_open_store_assets.clone();
        let win_c = window.clone();

        let self_ref: Rc<RefCell<Option<Rc<dyn Fn(&str)>>>> = Rc::new(RefCell::new(None));
        let self_ref_inner = self_ref.clone();
        let search_c = search.clone();

        let f: Rc<dyn Fn(&str)> = Rc::new(move |query: &str| {
            while let Some(c) = pbox.first_child() {
                pbox.remove(&c);
            }
            let q = query.trim().to_lowercase();

            if packs.is_empty() {
                let empty = Box::new(Orientation::Vertical, 10);
                empty.set_halign(gtk::Align::Center);
                empty.set_valign(gtk::Align::Center);
                empty.set_margin_top(60);

                let ico = Image::from_icon_name("applications-graphics-symbolic");
                ico.set_pixel_size(48);
                ico.add_css_class("dim-label");
                let lbl = Label::new(Some(&format!(
                    "No {pname_c}-exclusive icon themes installed yet."
                )));
                lbl.add_css_class("title-4");
                let sub = Label::new(Some(
                    "Download official themes in Ballista Store → Icons & Wallpapers, or switch to Global Packs / Browse Local Icons.",
                ));
                sub.add_css_class("dim-label");
                sub.set_wrap(true);
                sub.set_justify(gtk::Justification::Center);

                let go_btn = Button::with_label("Open Icons & Wallpapers in Store");
                go_btn.add_css_class("suggested-action");
                go_btn.set_halign(gtk::Align::Center);
                let st_go = on_store_c.clone();
                let w_go = win_c.clone();
                go_btn.connect_clicked(move |_| {
                    w_go.close();
                    st_go();
                });

                empty.append(&ico);
                empty.append(&lbl);
                empty.append(&sub);
                empty.append(&go_btn);
                pbox.append(&empty);
                return;
            }

            // Active Theme Reset Bar if a theme is currently active
            if active_id_c.borrow().is_some() {
                let bar = Box::new(Orientation::Horizontal, 8);
                bar.add_css_class("card");
                bar.set_margin_bottom(4);
                let info = Label::new(Some(&format!(
                    "Live {pname_c} Icon Theme active — all {pname_c} actions automatically swap themed states."
                )));
                info.set_xalign(0.0);
                info.set_hexpand(true);
                info.set_margin_start(12);
                info.set_margin_top(8);
                info.set_margin_bottom(8);
                let reset_btn = Button::with_label("Reset to Default Theme");
                reset_btn.set_margin_end(10);
                reset_btn.set_valign(gtk::Align::Center);
                let pid_r = pid_c.clone();
                let aid_r = active_id_c.clone();
                let on_th_r = on_theme_c.clone();
                let self_r = self_ref_inner.clone();
                let srch_r = search_c.clone();
                reset_btn.connect_clicked(move |_| {
                    *aid_r.borrow_mut() = None;
                    on_th_r(pid_r.clone(), None);
                    if let Some(ref rf) = *self_r.borrow() {
                        rf(&srch_r.text());
                    }
                });
                bar.append(&info);
                bar.append(&reset_btn);
                pbox.append(&bar);
            }

            for pack in &packs {
                let matched: Vec<&IconPackEntry> = pack
                    .icons
                    .iter()
                    .filter(|e| {
                        if q.is_empty() {
                            return true;
                        }
                        e.name.to_lowercase().contains(&q)
                            || e.id.to_lowercase().contains(&q)
                            || e.tags.iter().any(|t| t.to_lowercase().contains(&q))
                            || pack.name.to_lowercase().contains(&q)
                    })
                    .collect();
                if matched.is_empty() && !q.is_empty() {
                    continue;
                }

                let card = Box::new(Orientation::Vertical, 8);
                card.add_css_class("card");
                card.set_margin_bottom(4);

                let hdr = Box::new(Orientation::Horizontal, 10);
                hdr.set_margin_top(10);
                hdr.set_margin_start(12);
                hdr.set_margin_end(12);

                let title_box = Box::new(Orientation::Vertical, 2);
                title_box.set_hexpand(true);
                let t_lbl = Label::new(Some(&pack.name));
                t_lbl.add_css_class("heading");
                t_lbl.set_xalign(0.0);
                let s_lbl = Label::new(Some(&format!(
                    "v{} • by {} • {} icons{}",
                    pack.version,
                    pack.author,
                    pack.icons.len(),
                    if pack.animated { " • Animated" } else { "" }
                )));
                s_lbl.add_css_class("dim-label");
                s_lbl.add_css_class("caption");
                s_lbl.set_xalign(0.0);
                title_box.append(&t_lbl);
                title_box.append(&s_lbl);
                hdr.append(&title_box);

                let is_active = active_id_c.borrow().as_deref() == Some(pack.id.as_str());
                let apply_btn = Button::with_label(if is_active {
                    "Active Theme ✓"
                } else {
                    "Apply as Theme"
                });
                apply_btn.set_valign(gtk::Align::Center);
                if is_active {
                    apply_btn.add_css_class("btn-installed");
                    apply_btn.set_sensitive(false);
                } else {
                    apply_btn.add_css_class("suggested-action");
                    let pid_a = pid_c.clone();
                    let pack_id_a = pack.id.clone();
                    let aid_a = active_id_c.clone();
                    let on_th_a = on_theme_c.clone();
                    let self_a = self_ref_inner.clone();
                    let srch_a = search_c.clone();
                    apply_btn.connect_clicked(move |_| {
                        *aid_a.borrow_mut() = Some(pack_id_a.clone());
                        on_th_a(pid_a.clone(), Some(pack_id_a.clone()));
                        if let Some(ref rf) = *self_a.borrow() {
                            rf(&srch_a.text());
                        }
                    });
                }
                hdr.append(&apply_btn);
                card.append(&hdr);

                let flow = FlowBox::new();
                flow.set_selection_mode(gtk::SelectionMode::None);
                flow.set_column_spacing(6);
                flow.set_row_spacing(6);
                flow.set_max_children_per_line(8);
                flow.set_min_children_per_line(4);
                flow.set_margin_start(10);
                flow.set_margin_end(10);
                flow.set_margin_bottom(10);

                for entry in matched {
                    let tile = build_icon_tile_button(pack, entry, on_pick_c.clone(), win_c.clone());
                    flow.insert(&tile, -1);
                }
                card.append(&flow);
                pbox.append(&card);
            }
        });
        *self_ref.borrow_mut() = Some(f.clone());
        f
    };

    // Render helper for Global Icon Packs tab
    let render_global_tab: Rc<dyn Fn(&str)> = {
        let gbox = global_box.clone();
        let packs = global_packs.clone();
        let sel_pack = selected_global_pack.clone();
        let on_pick_c = on_pick_file.clone();
        let on_store_c = on_open_store_assets.clone();
        let win_c = window.clone();
        let search_c = search.clone();

        let self_ref: Rc<RefCell<Option<Rc<dyn Fn(&str)>>>> = Rc::new(RefCell::new(None));
        let self_ref_inner = self_ref.clone();

        let f: Rc<dyn Fn(&str)> = Rc::new(move |query: &str| {
            while let Some(c) = gbox.first_child() {
                gbox.remove(&c);
            }
            let q = query.trim().to_lowercase();

            if packs.is_empty() {
                let empty = Box::new(Orientation::Vertical, 10);
                empty.set_halign(gtk::Align::Center);
                empty.set_valign(gtk::Align::Center);
                empty.set_margin_top(60);

                let ico = Image::from_icon_name("image-x-generic-symbolic");
                ico.set_pixel_size(48);
                ico.add_css_class("dim-label");
                let lbl = Label::new(Some("No Global Icon Packs installed yet."));
                lbl.add_css_class("title-4");
                let sub = Label::new(Some(
                    "Install icon packs from Ballista Store → Icons & Wallpapers, or click Browse Local Icons… above.",
                ));
                sub.add_css_class("dim-label");
                sub.set_wrap(true);
                sub.set_justify(gtk::Justification::Center);

                let go_btn = Button::with_label("Open Icons & Wallpapers in Store");
                go_btn.add_css_class("suggested-action");
                go_btn.set_halign(gtk::Align::Center);
                let st_go = on_store_c.clone();
                let w_go = win_c.clone();
                go_btn.connect_clicked(move |_| {
                    w_go.close();
                    st_go();
                });

                empty.append(&ico);
                empty.append(&lbl);
                empty.append(&sub);
                empty.append(&go_btn);
                gbox.append(&empty);
                return;
            }

            // Pack filter pills row
            let pills = Box::new(Orientation::Horizontal, 6);
            let cur_sel = sel_pack.borrow().clone();
            let all_btn = Button::with_label("All Packs");
            all_btn.add_css_class("pill");
            if cur_sel.is_none() {
                all_btn.add_css_class("suggested-action");
            }
            {
                let sp = sel_pack.clone();
                let sr = self_ref_inner.clone();
                let sc = search_c.clone();
                all_btn.connect_clicked(move |_| {
                    *sp.borrow_mut() = None;
                    if let Some(ref rf) = *sr.borrow() {
                        rf(&sc.text());
                    }
                });
            }
            pills.append(&all_btn);

            for pack in &packs {
                let pb = Button::with_label(&pack.name);
                pb.add_css_class("pill");
                if cur_sel.as_deref() == Some(pack.id.as_str()) {
                    pb.add_css_class("suggested-action");
                }
                let sp = sel_pack.clone();
                let pid = pack.id.clone();
                let sr = self_ref_inner.clone();
                let sc = search_c.clone();
                pb.connect_clicked(move |_| {
                    *sp.borrow_mut() = Some(pid.clone());
                    if let Some(ref rf) = *sr.borrow() {
                        rf(&sc.text());
                    }
                });
                pills.append(&pb);
            }
            gbox.append(&pills);

            let flow = FlowBox::new();
            flow.set_selection_mode(gtk::SelectionMode::None);
            flow.set_column_spacing(6);
            flow.set_row_spacing(6);
            flow.set_max_children_per_line(8);
            flow.set_min_children_per_line(4);

            let mut count = 0usize;
            for pack in &packs {
                if let Some(ref only_id) = cur_sel {
                    if &pack.id != only_id {
                        continue;
                    }
                }
                for entry in &pack.icons {
                    if !q.is_empty()
                        && !entry.name.to_lowercase().contains(&q)
                        && !entry.id.to_lowercase().contains(&q)
                        && !entry.tags.iter().any(|t| t.to_lowercase().contains(&q))
                        && !pack.name.to_lowercase().contains(&q)
                    {
                        continue;
                    }
                    let tile = build_icon_tile_button(pack, entry, on_pick_c.clone(), win_c.clone());
                    flow.insert(&tile, -1);
                    count += 1;
                }
            }
            if count == 0 {
                let none_lbl = Label::new(Some("No icons matched your search."));
                none_lbl.add_css_class("dim-label");
                none_lbl.set_margin_top(24);
                gbox.append(&none_lbl);
            } else {
                gbox.append(&flow);
            }
        });
        *self_ref.borrow_mut() = Some(f.clone());
        f
    };

    if has_plugin_ctx {
        render_plugin_tab("");
    }
    render_global_tab("");

    // Tab switching
    {
        let st = stack.clone();
        let pb = plugin_tab_btn.clone();
        let gb = global_tab_btn.clone();
        plugin_tab_btn.connect_clicked(move |_| {
            st.set_visible_child_name("plugin");
            pb.add_css_class("suggested-action");
            gb.remove_css_class("suggested-action");
        });
    }
    {
        let st = stack.clone();
        let pb = plugin_tab_btn.clone();
        let gb = global_tab_btn.clone();
        global_tab_btn.connect_clicked(move |_| {
            st.set_visible_child_name("global");
            gb.add_css_class("suggested-action");
            pb.remove_css_class("suggested-action");
        });
    }

    // Live search across both tabs
    {
        let rp = render_plugin_tab.clone();
        let rg = render_global_tab.clone();
        search.connect_search_changed(move |entry| {
            let txt = entry.text();
            if has_plugin_ctx {
                rp(&txt);
            }
            rg(&txt);
        });
    }

    // Browse Local Icons… button
    {
        let win_l = window.clone();
        let on_pick_l = on_pick_file.clone();
        let title_l = title.to_string();
        browse_local_btn.connect_clicked(move |_| {
            let w_close = win_l.clone();
            let cb = on_pick_l.clone();
            open_local_image_file_dialog(
                &win_l,
                &title_l,
                Rc::new(move |path| {
                    cb(path);
                    w_close.close();
                }),
            );
        });
    }

    // Get More in Store button
    {
        let win_s = window.clone();
        let on_st = on_open_store_assets.clone();
        store_btn.connect_clicked(move |_| {
            win_s.close();
            on_st();
        });
    }

    attach_picker_shortcuts(&window, &search);
    toolbar.set_content(Some(&root));
    window.set_content(Some(&toolbar));
    window.present();
}

fn build_wallpaper_tile_button(
    pack: &InstalledWallpaperPack,
    entry: &WallpaperPackEntry,
    on_pick: Rc<dyn Fn(String, Option<String>)>,
    close_win: Window,
) -> Button {
    let full_path = pack.resolve_wallpaper_path(entry);
    let thumb_path = pack.resolve_thumbnail_path(entry);
    let btn = Button::new();
    btn.add_css_class("flat");
    btn.set_tooltip_text(Some(&format!("{} ({})", entry.name, pack.name)));

    let vbox = Box::new(Orientation::Vertical, 5);
    vbox.set_margin_top(6);
    vbox.set_margin_bottom(6);
    vbox.set_margin_start(6);
    vbox.set_margin_end(6);

    let ov = Overlay::new();
    let is_strip = entry.target == "touch_strip";
    let (pw, ph, fit) = if is_strip {
        // Exact 8:1 panoramic aspect ratio matching 800x100 Stream Deck + Touch Strip (zero vertical stretch or cropping!)
        (344, 43, gtk::ContentFit::Contain)
    } else {
        (320, 160, gtk::ContentFit::Cover)
    };
    let pic = load_tile_picture(&thumb_path, pw, ph, fit);
    ov.set_child(Some(&pic));

    if entry.animated {
        let badge = Label::new(Some("ANIMATED"));
        badge.add_css_class("caption");
        badge.add_css_class("accent");
        badge.set_halign(gtk::Align::End);
        badge.set_valign(gtk::Align::Start);
        badge.set_margin_top(4);
        badge.set_margin_end(6);
        ov.add_overlay(&badge);
    }

    let lbl = Label::new(Some(&entry.name));
    lbl.add_css_class("heading");
    lbl.set_ellipsize(pango::EllipsizeMode::End);
    lbl.set_max_width_chars(20);
    lbl.set_xalign(0.0);

    let target_pretty = match entry.target.as_str() {
        "keys_only" => "Keys Only",
        "touch_strip" => "Touch Strip",
        _ => "Full Deck",
    };
    let sub = Label::new(Some(&format!("{} • {}", pack.name, target_pretty)));
    sub.add_css_class("dim-label");
    sub.add_css_class("caption");
    sub.set_ellipsize(pango::EllipsizeMode::End);
    sub.set_xalign(0.0);

    vbox.append(&ov);
    vbox.append(&lbl);
    vbox.append(&sub);
    btn.set_child(Some(&vbox));

    let path_str = full_path.to_string_lossy().to_string();
    let target_hint = Some(entry.target.clone());
    btn.connect_clicked(move |_| {
        on_pick(path_str.clone(), target_hint.clone());
        close_win.close();
    });
    btn
}

/// Opens the unified Ballista Wallpaper Picker modal supporting:
/// - Installed Static & Animated Wallpaper Packs with target filtering (All / Full Deck / Keys Only / Touch Strip)
/// - "Browse Local Wallpaper…" for custom local images & GIFs/WebP/APNG
/// - "Get More in Store" shortcut straight to Ballista Store -> Icons & Wallpapers
pub fn open_wallpaper_picker_dialog(
    parent: &impl IsA<gtk::Window>,
    title: &str,
    default_target_filter: Option<&'static str>,
    on_pick_wallpaper: Rc<dyn Fn(String, Option<String>)>,
    on_open_store_assets: Rc<dyn Fn()>,
) {
    let window = Window::builder()
        .title(title)
        .transient_for(parent)
        .modal(true)
        .default_width(780)
        .default_height(600)
        .build();
    window.add_css_class("ballista-modal");
    window.add_css_class("ballista-midnight-window");

    let toolbar = ToolbarView::new();
    let header = HeaderBar::new();
    header.add_css_class("ballista-headerbar");

    let browse_local_btn = Button::with_label("Browse Local Wallpaper…");
    browse_local_btn.add_css_class("flat");
    header.pack_start(&browse_local_btn);

    let store_btn = Button::with_label("Get More in Store");
    store_btn.add_css_class("suggested-action");
    header.pack_end(&store_btn);
    toolbar.add_top_bar(&header);

    let root = Box::new(Orientation::Vertical, 12);
    root.set_margin_top(14);
    root.set_margin_bottom(14);
    root.set_margin_start(16);
    root.set_margin_end(16);

    let filter_row = Box::new(Orientation::Horizontal, 8);
    let active_filter: Rc<Cell<&'static str>> =
        Rc::new(Cell::new(default_target_filter.unwrap_or("all")));
    let defs = [
        ("all", "All"),
        ("full_deck", "Full Deck"),
        ("keys_only", "Keys Only"),
        ("touch_strip", "Touch Strip"),
    ];
    let mut fbtns: Vec<(&'static str, Button)> = Vec::new();
    for (id, lbl) in defs {
        let b = Button::with_label(lbl);
        b.add_css_class("pill");
        if id == active_filter.get() {
            b.add_css_class("suggested-action");
        }
        filter_row.append(&b);
        fbtns.push((id, b));
    }
    let fbtns_rc = Rc::new(fbtns);
    let wp_search = SearchEntry::new();
    wp_search.set_placeholder_text(Some("Search wallpapers…"));
    wp_search.set_hexpand(true);
    filter_row.append(&wp_search);
    root.append(&filter_row);

    let scroll = ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vscrollbar_policy(gtk::PolicyType::Automatic)
        .vexpand(true)
        .build();
    let content_box = Box::new(Orientation::Vertical, 12);
    scroll.set_child(Some(&content_box));
    root.append(&scroll);

    let packs = AssetPackManager::list_wallpaper_packs();

    let render_grid: Rc<dyn Fn(&str, &str)> = {
        let cbox = content_box.clone();
        let packs_c = packs.clone();
        let on_pick_c = on_pick_wallpaper.clone();
        let on_store_c = on_open_store_assets.clone();
        let win_c = window.clone();

        Rc::new(move |target_filter: &str, query: &str| {
            while let Some(c) = cbox.first_child() {
                cbox.remove(&c);
            }
            let q = query.trim().to_lowercase();
            if packs_c.is_empty() {
                let empty = Box::new(Orientation::Vertical, 10);
                empty.set_halign(gtk::Align::Center);
                empty.set_valign(gtk::Align::Center);
                empty.set_margin_top(60);

                let ico = Image::from_icon_name("image-x-generic-symbolic");
                ico.set_pixel_size(48);
                ico.add_css_class("dim-label");
                let lbl = Label::new(Some("No Wallpaper Packs installed yet."));
                lbl.add_css_class("title-4");
                let sub = Label::new(Some(
                    "Download static & animated Wallpaper Packs in Ballista Store → Icons & Wallpapers, or click Browse Local Wallpaper… above.",
                ));
                sub.add_css_class("dim-label");
                sub.set_wrap(true);
                sub.set_justify(gtk::Justification::Center);

                let go_btn = Button::with_label("Open Icons & Wallpapers in Store");
                go_btn.add_css_class("suggested-action");
                go_btn.set_halign(gtk::Align::Center);
                let st_go = on_store_c.clone();
                let w_go = win_c.clone();
                go_btn.connect_clicked(move |_| {
                    w_go.close();
                    st_go();
                });

                empty.append(&ico);
                empty.append(&lbl);
                empty.append(&sub);
                empty.append(&go_btn);
                cbox.append(&empty);
                return;
            }

            let flow = FlowBox::new();
            flow.set_selection_mode(gtk::SelectionMode::None);
            flow.set_column_spacing(12);
            flow.set_row_spacing(12);
            flow.set_max_children_per_line(2);
            flow.set_min_children_per_line(2);
            flow.set_homogeneous(true);

            let mut count = 0usize;
            for pack in &packs_c {
                for entry in &pack.wallpapers {
                    if target_filter != "all" && entry.target != target_filter {
                        continue;
                    }
                    if !q.is_empty() {
                        let anim_word = if entry.animated { "animated" } else { "static" };
                        let matches_q = entry.name.to_lowercase().contains(&q)
                            || entry.id.to_lowercase().contains(&q)
                            || pack.name.to_lowercase().contains(&q)
                            || entry.target.to_lowercase().contains(&q)
                            || anim_word.contains(&q);
                        if !matches_q {
                            continue;
                        }
                    }
                    let tile =
                        build_wallpaper_tile_button(pack, entry, on_pick_c.clone(), win_c.clone());
                    flow.insert(&tile, -1);
                    count += 1;
                }
            }
            if count == 0 {
                let msg = if q.is_empty() {
                    "No wallpapers in this layout category."
                } else {
                    "No wallpapers matched your search."
                };
                let none_lbl = Label::new(Some(msg));
                none_lbl.add_css_class("dim-label");
                none_lbl.set_margin_top(24);
                cbox.append(&none_lbl);
            } else {
                cbox.append(&flow);
            }
        })
    };

    render_grid(active_filter.get(), "");

    for (fid, b) in fbtns_rc.iter() {
        let fid_c = *fid;
        let af = active_filter.clone();
        let all_b = fbtns_rc.clone();
        let rg = render_grid.clone();
        let ws = wp_search.clone();
        b.connect_clicked(move |_| {
            af.set(fid_c);
            for (oid, ob) in all_b.iter() {
                if *oid == fid_c {
                    ob.add_css_class("suggested-action");
                } else {
                    ob.remove_css_class("suggested-action");
                }
            }
            rg(fid_c, &ws.text());
        });
    }

    {
        let af = active_filter.clone();
        let rg = render_grid.clone();
        wp_search.connect_search_changed(move |entry| {
            rg(af.get(), &entry.text());
        });
    }

    {
        let win_l = window.clone();
        let on_pick_l = on_pick_wallpaper.clone();
        let title_l = title.to_string();
        browse_local_btn.connect_clicked(move |_| {
            let w_close = win_l.clone();
            let cb = on_pick_l.clone();
            open_local_image_file_dialog(
                &win_l,
                &title_l,
                Rc::new(move |path| {
                    cb(path, None);
                    w_close.close();
                }),
            );
        });
    }

    {
        let win_s = window.clone();
        let on_st = on_open_store_assets.clone();
        store_btn.connect_clicked(move |_| {
            win_s.close();
            on_st();
        });
    }

    attach_picker_shortcuts(&window, &wp_search);
    toolbar.set_content(Some(&root));
    window.set_content(Some(&toolbar));
    window.present();
}
