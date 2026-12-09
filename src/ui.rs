//! The mod manager window (F6 by default): per mod, load at startup, loaded now, load order,
//! settings and key bindings. Its own hudhook overlay, next to the mods' own.

use hudhook::imgui::{Condition, Context, Direction, Io, ItemHoveredFlags, Key, TableFlags, TreeNodeFlags, Ui};
use hudhook::{ImguiRenderLoop, MessageFilter, RenderContext};

use crate::config::{self, Kind};
use crate::mods::{self, reg};

const RED: [f32; 4] = [1.0, 0.4, 0.3, 1.0];

/// The binding being captured: (mod index or None for the manager key, item index).
type Capture = (Option<usize>, usize, Kind);

#[derive(Default)]
pub struct Manager {
    open: bool,
    capture: Option<Capture>,
    frame: u64,
    error: String,
    /// The list's generation the capture's mod index belongs to.
    generation: u64,
}

fn is_modifier(k: Key) -> bool {
    use Key::*;
    matches!(k, LeftCtrl | RightCtrl | LeftShift | RightShift | LeftAlt | RightAlt | LeftSuper | RightSuper | ReservedForModCtrl | ReservedForModShift | ReservedForModAlt | ReservedForModSuper)
}

fn is_mouse(k: Key) -> bool {
    use Key::*;
    matches!(k, MouseLeft | MouseRight | MouseMiddle | MouseX1 | MouseX2 | MouseWheelX | MouseWheelY)
}

fn key_named(name: &str) -> Option<Key> {
    Key::VARIANTS.into_iter().find(|k| format!("{k:?}") == name)
}

/// The last item's tooltip, wrapped; nothing for an empty one.
fn tooltip(ui: &Ui, tip: &str) {
    if !tip.is_empty() && ui.is_item_hovered() {
        ui.tooltip(|| {
            let _wrap = ui.push_text_wrap_pos_with_pos(ui.current_font_size() * 30.0);
            ui.text(tip);
        });
    }
}

/// Exact modifiers, so `Z` and `Ctrl+Z` can be bound to different things.
fn pressed(ui: &Ui, binding: &str) -> bool {
    let io = ui.io();
    config::split_binding(binding)
        .and_then(|(c, s, a, k)| Some((c, s, a, key_named(k)?)))
        .is_some_and(|(c, s, a, k)| (c, s, a) == (io.key_ctrl, io.key_shift, io.key_alt) && ui.is_key_pressed_no_repeat(k))
}

/// The key pressed this frame as a binding, for the capture.
fn captured(ui: &Ui, kind: Kind) -> Option<String> {
    let io = ui.io();
    let key = Key::VARIANTS.into_iter().filter(|k| !is_mouse(*k) && !is_modifier(*k)).find(|k| ui.is_key_pressed_no_repeat(*k));
    match (kind, key) {
        (Kind::Hold, Some(k)) => Some(format!("{k:?}")),
        (Kind::Hold, None) => {
            let m = [(Key::LeftCtrl, Key::RightCtrl, "Ctrl"), (Key::LeftShift, Key::RightShift, "Shift"), (Key::LeftAlt, Key::RightAlt, "Alt")];
            m.iter().find(|(l, r, _)| ui.is_key_pressed_no_repeat(*l) || ui.is_key_pressed_no_repeat(*r)).map(|m| m.2.to_string())
        }
        (_, Some(k)) => Some(config::binding(io.key_ctrl, io.key_shift, io.key_alt, &format!("{k:?}"))),
        _ => None,
    }
}

impl Manager {
    /// One binding row: the button starts a capture, the next key pressed is the new binding.
    /// `others`: what else uses the same binding, shown under it.
    fn binding_row(&mut self, ui: &Ui, at: Capture, label: &str, tip: &str, value: &str, default: &str, others: &[String]) -> Option<String> {
        let capturing = self.capture.is_some_and(|c| (c.0, c.1) == (at.0, at.1));
        let mut new = None;
        let id = format!("{}_{}", at.0.map_or(-1, |m| m as i64), at.1);
        let shown = if capturing { "press a key..." } else { value };
        ui.text(label);
        tooltip(ui, tip);
        if ui.button_with_size(format!("{shown}##b{id}"), [130.0, 0.0]) {
            self.capture = Some(at);
        }
        tooltip(ui, tip);
        ui.same_line();
        ui.disabled(value == default, || {
            if ui.small_button(format!("Default##d{id}")) {
                new = Some(default.to_string());
                self.capture = None;
            }
        });
        if value != default && ui.is_item_hovered() {
            ui.tooltip_text(format!("Back to {default}"));
        }
        ui.same_line();
        ui.disabled(value == "None", || {
            if ui.small_button(format!("Clear##c{id}")) {
                new = Some("None".to_string());
                self.capture = None;
            }
        });
        if capturing {
            ui.same_line();
            if ui.small_button(format!("Cancel##x{id}")) {
                self.capture = None;
            }
            if let Some(b) = captured(ui, at.2) {
                new = Some(b);
                self.capture = None;
            }
        }
        if !others.is_empty() {
            ui.text_colored(RED, format!("conflicts with {}", others.join(", ")));
        }
        new
    }

    fn window(&mut self, ui: &Ui) {
        let mut g = reg();
        let Some(r) = g.as_mut() else { return };
        // The list changed, or a load / unload runs (mods' settings are greyed out): no mod capture.
        if r.generation != self.generation || r.busy {
            self.generation = r.generation;
            self.capture = self.capture.filter(|c| c.0.is_none());
        }
        let mut open = self.open;
        ui.window("Mod manager##swml").size([820.0, 520.0], Condition::FirstUseEver).opened(&mut open).build(|| {
            ui.disabled(r.busy, || {
                if ui.button("Refresh mod list") {
                    r.refresh();
                    self.capture = None;
                    self.error.clear();
                }
            });
            if !self.error.is_empty() {
                ui.same_line();
                ui.text_colored(RED, &self.error);
            }
            // Two columns, the line between them dragged to resize; each scrolls on its own.
            let height = ui.content_region_avail()[1];
            let flags = TableFlags::RESIZABLE | TableFlags::BORDERS_INNER_V | TableFlags::SIZING_STRETCH_PROP;
            let Some(_table) = ui.begin_table_with_flags("##columns", 2, flags) else { return };
            ui.table_setup_column("Mods");
            ui.table_setup_column("Key bindings");
            ui.table_next_row();
            ui.table_next_column();
            ui.child_window("##mods").size([0.0, height]).build(|| self.mods_column(ui, r));
            ui.table_next_column();
            ui.child_window("##keys").size([0.0, height]).build(|| self.keys_column(ui, r));
        });
        self.open = open;
    }

    /// Per mod: startup, activated, load order, status and its on/off settings.
    fn mods_column(&mut self, ui: &Ui, r: &mut mods::Registry) {
        ui.text("Mods");
        ui.separator();
        let n = r.mods.len();
        let busy = r.busy;
        if n == 0 {
            ui.text_disabled("no mods in Mods/");
        }
        for i in 0..n {
            let _id = ui.push_id_usize(i);
            let m = &r.mods[i];
            if !ui.collapsing_header(format!("{}  [{}]###mod", m.name, m.status), TreeNodeFlags::DEFAULT_OPEN) {
                continue;
            }
            let mut startup = m.startup;
            if ui.checkbox("Load at startup", &mut startup) {
                self.error = r.set_startup(i, startup).err().unwrap_or_default();
            }
            ui.same_line();
            let m = &r.mods[i];
            let loaded = m.handle != 0;
            let mut active = loaded;
            let can_unload = r.can_unload(i);
            let later: Vec<String> = r.later(i).iter().map(|&j| r.mods[j].name.clone()).collect();
            let can = !busy && (!loaded || can_unload);
            ui.disabled(!can, || {
                if ui.checkbox("Activated", &mut active) && active != loaded {
                    r.busy = true;
                    // Not on the render thread: a mod's DllMain or unload may wait for a frame.
                    std::thread::spawn(move || {
                        if active { mods::load(i) } else { mods::unload(i) }
                        mods::set_busy(false);
                    });
                }
            });
            if loaded && ui.is_item_hovered_with_flags(ItemHoveredFlags::ALLOW_WHEN_DISABLED) {
                if !can_unload {
                    ui.tooltip_text("Cannot be unloaded while the game runs (it, or a mod loaded after it, has no unload): untick \"Load at startup\" and restart.");
                } else if !later.is_empty() {
                    ui.tooltip_text(format!("Also unloads and reloads, newer first: {}", later.join(", ")));
                }
            }
            ui.same_line();
            ui.disabled(busy, || {
                if ui.arrow_button("##up", Direction::Up) && i > 0 {
                    r.swap(i, i - 1);
                }
                ui.same_line();
                if ui.arrow_button("##down", Direction::Down) && i + 1 < n {
                    r.swap(i, i + 1);
                }
            });
            let items = r.mods[i].items.clone();
            // A load sends the values unlocked: a change now could be overwritten or not sent.
            let _off = ui.begin_disabled(busy);
            for it in items.iter().filter(|it| it.kind == Kind::Note) {
                ui.text_colored([1.0, 0.8, 0.3, 1.0], &it.label);
            }
            if items.is_empty() {
                ui.text_disabled(if loaded { "no settings" } else { "settings show once the mod has been loaded" });
            }
            for (j, it) in items.iter().enumerate().filter(|(_, it)| it.kind == Kind::Bool) {
                let mut v = r.mods[i].value(it) == "true";
                if ui.checkbox(format!("{}##{j}", it.label), &mut v) {
                    r.set_value(i, &it.id, if v { "true" } else { "false" });
                }
                tooltip(ui, &it.tip);
            }
            if !loaded && !items.is_empty() {
                ui.text_disabled("not loaded: changes apply when it loads");
            }
        }
    }

    /// Every key binding, the manager's first, then by mod; conflicts name the other binding.
    fn keys_column(&mut self, ui: &Ui, r: &mut mods::Registry) {
        ui.text("Key bindings");
        ui.separator();
        // (binding, "mod: label") of every binding in use.
        let mut all: Vec<(String, String)> = vec![(r.manager_key(), "Mod manager: open".into())];
        for m in &r.mods {
            let keys = m.items.iter().filter(|it| matches!(it.kind, Kind::Key | Kind::Hold));
            all.extend(keys.map(|it| (m.value(it), format!("{}: {}", m.name, it.label))).filter(|(v, _)| v != "None"));
        }
        let others = |value: &str, me: &str| -> Vec<String> { all.iter().filter(|(v, w)| v == value && w != me).map(|(_, w)| w.clone()).collect() };

        let key = r.manager_key();
        let me = "Mod manager: open";
        let tip = "Open / close this window.";
        if let Some(b) = self.binding_row(ui, (None, 0, Kind::Key), "Open the mod manager", tip, &key, "F6", &others(&key, me)) {
            r.set_manager_key(&b);
        }
        for i in 0..r.mods.len() {
            let items = r.mods[i].items.clone();
            if !items.iter().any(|it| matches!(it.kind, Kind::Key | Kind::Hold)) {
                continue;
            }
            let _id = ui.push_id_usize(i);
            let _off = ui.begin_disabled(r.busy);
            ui.spacing();
            ui.separator();
            ui.text_colored([0.6, 0.8, 1.0, 1.0], &r.mods[i].name);
            // All of this mod's bindings at once.
            let keys: Vec<&config::Item> = items.iter().filter(|it| matches!(it.kind, Kind::Key | Kind::Hold)).collect();
            let all_default = keys.iter().all(|it| r.mods[i].value(it) == it.default);
            let all_clear = keys.iter().all(|it| r.mods[i].value(it) == "None");
            ui.same_line();
            ui.disabled(all_default, || {
                if ui.small_button("Default all") {
                    keys.iter().for_each(|it| r.set_value(i, &it.id, &it.default));
                    self.capture = None;
                }
            });
            ui.same_line();
            ui.disabled(all_clear, || {
                if ui.small_button("Clear all") {
                    keys.iter().for_each(|it| r.set_value(i, &it.id, "None"));
                    self.capture = None;
                }
            });
            for (j, it) in items.iter().enumerate().filter(|(_, it)| matches!(it.kind, Kind::Key | Kind::Hold)) {
                let value = r.mods[i].value(it);
                let label = if it.kind == Kind::Hold { format!("{} (hold)", it.label) } else { it.label.clone() };
                let clash = if value == "None" { Vec::new() } else { others(&value, &format!("{}: {}", r.mods[i].name, it.label)) };
                if let Some(b) = self.binding_row(ui, (Some(i), j, it.kind), &label, &it.tip, &value, &it.default, &clash) {
                    r.set_value(i, &it.id, &b);
                }
            }
        }
    }
}

impl ImguiRenderLoop for Manager {
    fn initialize<'a>(&'a mut self, ctx: &mut Context, _render_context: &'a mut dyn RenderContext) {
        // hudhook subclasses the window right after this, in the same frame.
        crate::MANAGER_UP.store(true, std::sync::atomic::Ordering::SeqCst);
        ctx.set_ini_filename(None);
    }

    fn render(&mut self, ui: &mut Ui) {
        // A panic here would unwind into the game's wglSwapBuffers and abort it.
        // imgui-rs builds the draw-list slice from a null pointer when a frame draws nothing, which
        // aborts the game under debug assertions (and is UB anyway): always draw one invisible quad.
        ui.get_foreground_draw_list().add_rect([-4.0, -4.0], [-3.0, -3.0], [0.0, 0.0, 0.0, 0.01]).filled(true).build();
        let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.frame += 1;
            let key = reg().as_ref().map(|r| r.manager_key()).unwrap_or_default();
            if self.capture.is_none() && pressed(ui, &key) {
                self.open = !self.open;
            }
            if self.open {
                self.window(ui);
            } else {
                self.capture = None;
            }
            // About twice a second: settings a mod's own UI changed.
            if self.frame % 30 == 0 {
                if let Some(r) = reg().as_mut() {
                    r.poll_values();
                }
            }
        }))
        .is_ok();
        if !ok {
            self.open = false;
            self.capture = None;
            crate::log("mod manager frame panicked; window closed");
        }
    }

    fn message_filter(&self, io: &Io) -> MessageFilter {
        let mut f = MessageFilter::empty();
        if !self.open {
            return f;
        }
        if io.want_capture_mouse {
            f |= MessageFilter::InputMouse | MessageFilter::InputRaw;
        }
        // Keys typed into the window (or captured as a binding) must not reach the game.
        if io.want_capture_keyboard || self.capture.is_some() {
            f |= MessageFilter::InputKeyboard | MessageFilter::InputRaw;
        }
        f
    }
}
