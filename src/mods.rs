//! The mods in `Mods/`, their settings and the optional C ABI a mod exports for the manager:
//!
//! ```text
//! swml_describe() -> *const c_char      settings, one `<bool|key|hold> <id> <default> <label>` per line
//! swml_set(id: *const c_char, value: *const c_char)   a value, at load and on every change
//! swml_get(id: *const c_char) -> *const c_char        current value (null: unknown), for settings
//!                                                     the mod's own UI changes too
//! swml_unload() -> bool                 hooks removed, threads stopped: true = safe to FreeLibrary
//! swml_ready() -> bool                  hooks in: the next mod may load (waited for, up to 15 s)
//! ```
//!
//! The registry lock is held every frame, so a thread other than the render thread never holds
//! it while a mod's code runs: that code may wait for a frame.
//!
//! Mods hook the same game functions on top of each other, so they come out newest first: taking
//! one out first takes out (and afterwards reloads) every mod loaded after it.
//!
//! Values live in `UserData/<mod>.ini`; the load order and the manager key in
//! `UserData/modloader.ini`. A mod that is not loaded shows the settings it described last time
//! (`UserData/describe/<mod>.txt`).

use std::ffi::{c_char, CStr, CString};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

use crate::config::{self, Item};

type Describe = unsafe extern "C" fn() -> *const c_char;
type Set = unsafe extern "C" fn(*const c_char, *const c_char);
type Get = unsafe extern "C" fn(*const c_char) -> *const c_char;
type Unload = unsafe extern "C" fn() -> bool;
type Ready = unsafe extern "C" fn() -> bool;

pub struct Mod {
    /// File name without `.dll` / `.dll.disabled`.
    pub name: String,
    /// Loads at game start (the file ends in `.dll`).
    pub startup: bool,
    pub handle: usize,
    /// When it was loaded, of the mods loaded now: they come out newest first.
    pub seq: u64,
    pub status: String,
    pub items: Vec<Item>,
    /// Everything in its ini, values for settings it no longer describes included.
    pub saved: Vec<(String, String)>,
    set: Option<Set>,
    get: Option<Get>,
    unload: Option<Unload>,
}

impl Mod {
    pub fn value(&self, item: &Item) -> String {
        config::get(&self.saved, &item.id).unwrap_or(&item.default).to_string()
    }
}

pub struct Registry {
    pub game: PathBuf,
    pub mods: Vec<Mod>,
    pub settings: Vec<(String, String)>,
    /// A load or unload is running on its own thread.
    pub busy: bool,
    /// Bumped by every refresh: mod indices held across frames are stale.
    pub generation: u64,
    next_seq: u64,
}

pub static REG: Mutex<Option<Registry>> = Mutex::new(None);

pub fn set_busy(on: bool) {
    if let Some(r) = reg().as_mut() {
        r.busy = on;
    }
}

pub fn reg() -> MutexGuard<'static, Option<Registry>> {
    REG.lock().unwrap_or_else(|e| e.into_inner())
}

fn mod_path(game: &Path, name: &str, startup: bool) -> PathBuf {
    game.join("Mods").join(format!("{name}{}", if startup { ".dll" } else { ".dll.disabled" }))
}

/// The settings list a mod described when it was last loaded.
fn described(game: &Path, name: &str) -> PathBuf {
    game.join("UserData").join("describe").join(format!("{name}.txt"))
}

fn user(game: &Path, file: &str) -> PathBuf {
    game.join("UserData").join(file)
}

fn read_ini(path: &Path) -> Vec<(String, String)> {
    fs::read_to_string(path).map(|t| config::parse_ini(&t)).unwrap_or_default()
}

/// Whole to a temporary file, then renamed over the old one: a crash mid-write keeps the old file.
fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, text).and_then(|_| fs::rename(&tmp, path))
}

fn c(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap_or_default()
}

pub const MANAGER_KEY: &str = "manager_key";

impl Registry {
    /// Every `Mods/*.dll` and `*.dll.disabled`, in the saved load order.
    pub fn scan(game: &Path) -> Registry {
        let settings = read_ini(&user(game, "modloader.ini"));
        let mut startup = std::collections::HashMap::new();
        for e in fs::read_dir(game.join("Mods")).into_iter().flatten().flatten() {
            if let Some((name, on)) = config::mod_file(&e.file_name().to_string_lossy()) {
                // Both files present: the enabled one wins.
                *startup.entry(name).or_insert(false) |= on;
            }
        }
        let saved: Vec<String> = settings.iter().filter(|(k, _)| k == "mod").map(|(_, v)| v.clone()).collect();
        let mods = config::ordered(startup.keys().cloned().collect(), &saved)
            .into_iter()
            .map(|name| Mod {
                startup: startup[&name],
                handle: 0,
                seq: 0,
                status: "not loaded".into(),
                items: fs::read_to_string(described(game, &name)).map(|t| config::parse_describe(&t)).unwrap_or_default(),
                saved: read_ini(&user(game, &format!("{name}.ini"))),
                set: None,
                get: None,
                unload: None,
                name,
            })
            .collect();
        Registry { game: game.to_path_buf(), mods, settings, busy: false, generation: 0, next_seq: 0 }
    }

    /// Reads `Mods/` again (new files, removed ones, renames done outside the game). Loaded mods
    /// keep their state; one whose file is gone stays listed while it is loaded.
    pub fn refresh(&mut self) {
        let mut new = Registry::scan(&self.game);
        let mut old = std::mem::take(&mut self.mods);
        for m in &mut new.mods {
            if let Some(o) = old.iter().position(|o| o.name == m.name && o.handle != 0) {
                let o = old.remove(o);
                m.saved = o.saved;
                (m.handle, m.seq, m.status, m.items, m.set, m.get, m.unload) = (o.handle, o.seq, o.status, o.items, o.set, o.get, o.unload);
            }
        }
        new.mods.extend(old.into_iter().filter(|o| o.handle != 0));
        self.mods = new.mods;
        self.generation += 1;
        self.save_settings();
    }

    /// The loaded mods loaded after mod `i`, newest first: they come out before it.
    pub fn later(&self, i: usize) -> Vec<usize> {
        let mut later: Vec<usize> = (0..self.mods.len()).filter(|&j| self.mods[j].handle != 0 && self.mods[j].seq > self.mods[i].seq).collect();
        later.sort_by_key(|&j| std::cmp::Reverse(self.mods[j].seq));
        later
    }

    /// Mod `i` and every mod loaded after it can be unloaded.
    pub fn can_unload(&self, i: usize) -> bool {
        self.mods[i].unload.is_some() && self.later(i).iter().all(|&j| self.mods[j].unload.is_some())
    }

    pub fn manager_key(&self) -> String {
        config::get(&self.settings, MANAGER_KEY).unwrap_or("F6").to_string()
    }

    pub fn set_manager_key(&mut self, key: &str) {
        config::put(&mut self.settings, MANAGER_KEY, key);
        self.save_settings();
    }

    pub fn save_settings(&mut self) {
        self.settings.retain(|(k, _)| k != "mod");
        self.settings.extend(self.mods.iter().map(|m| ("mod".to_string(), m.name.clone())));
        let _ = write_atomic(&user(&self.game, "modloader.ini"), &config::encode_ini(&self.settings));
    }

    pub fn save_mod(&self, i: usize) {
        let m = &self.mods[i];
        let _ = write_atomic(&user(&self.game, &format!("{}.ini", m.name)), &config::encode_ini(&m.saved));
    }

    /// A new value from the manager: stored, saved and sent to the mod if it is loaded.
    pub fn set_value(&mut self, i: usize, id: &str, value: &str) {
        let m = &mut self.mods[i];
        config::put(&mut m.saved, id, value);
        if let Some(set) = m.set.filter(|_| m.handle != 0) {
            unsafe { set(c(id).as_ptr(), c(value).as_ptr()) };
        }
        self.save_mod(i);
    }

    /// Settings a loaded mod changed itself (its own UI): picked up and saved.
    pub fn poll_values(&mut self) {
        for i in 0..self.mods.len() {
            let m = &mut self.mods[i];
            let Some(get) = m.get.filter(|_| m.handle != 0) else { continue };
            let mut changed = false;
            for item in &m.items {
                let p = unsafe { get(c(&item.id).as_ptr()) };
                if p.is_null() {
                    continue;
                }
                let v = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
                if config::get(&m.saved, &item.id) != Some(v.as_str()) {
                    config::put(&mut m.saved, &item.id, &v);
                    changed = true;
                }
            }
            if changed {
                self.save_mod(i);
            }
        }
    }

    /// Renames the file: takes effect at the next game start.
    pub fn set_startup(&mut self, i: usize, on: bool) -> Result<(), String> {
        let m = &self.mods[i];
        let (from, to) = (mod_path(&self.game, &m.name, m.startup), mod_path(&self.game, &m.name, on));
        // The rename would replace it.
        if to.exists() {
            return Err(format!("{} also exists: remove one of the two", to.display()));
        }
        fs::rename(&from, &to).map_err(|e| format!("rename {} failed: {e}", from.display()))?;
        self.mods[i].startup = on;
        Ok(())
    }

    pub fn swap(&mut self, a: usize, b: usize) {
        self.mods.swap(a, b);
        self.save_settings();
    }

    pub fn path(&self, i: usize) -> PathBuf {
        mod_path(&self.game, &self.mods[i].name, self.mods[i].startup)
    }

    /// After `LoadLibraryW` returned `handle`: records the mod and returns the values to send it.
    /// `set` and `get` are recorded only after those are sent.
    fn loaded(&mut self, i: usize, handle: usize, unload: Option<Unload>, text: Option<String>) -> Vec<(CString, CString)> {
        self.next_seq += 1;
        let m = &mut self.mods[i];
        (m.handle, m.seq, m.unload) = (handle, self.next_seq, unload);
        m.status = "loaded".into();
        m.items = Vec::new();
        if let Some(text) = text {
            m.items = config::parse_describe(&text);
            let path = described(&self.game, &m.name);
            let _ = fs::create_dir_all(path.parent().unwrap_or(&self.game)).and_then(|_| fs::write(path, text));
        }
        m.items.iter().map(|item| (c(&item.id), c(&m.value(item)))).collect()
    }

    fn unloaded(&mut self, i: usize, status: &str) {
        let m = &mut self.mods[i];
        (m.handle, m.set, m.get, m.unload, m.status) = (0, None, None, None, status.into());
    }
}

/// Loads mod `i` now and logs the result.
pub fn load(i: usize) {
    let Some((path, name)) = reg().as_ref().map(|r| (r.path(i), r.mods[i].name.clone())) else { return };
    let status = load_from(i, &path);
    crate::log(&format!("{name}: {status}"));
}

/// The registry is unlocked while the mod's code runs (`DllMain`, `swml_describe`, the first
/// `swml_set`s, `swml_ready`): it may wait for a frame, and every frame takes the registry.
fn load_from(i: usize, path: &Path) -> String {
    let wide: Vec<u16> = std::os::windows::ffi::OsStrExt::encode_wide(path.as_os_str()).chain([0]).collect();
    let handle = unsafe { LoadLibraryW(wide.as_ptr()) } as usize;
    if handle == 0 {
        let e = format!("failed: {}", std::io::Error::last_os_error());
        if let Some(r) = reg().as_mut() {
            r.mods[i].status = e.clone();
        }
        return e;
    }
    let export = |name: &CStr| unsafe { GetProcAddress(handle as HMODULE, name.as_ptr().cast()) }.map(|f| f as usize);
    let (set, get, unload, ready, describe) = unsafe {
        (
            export(c"swml_set").map(|f| std::mem::transmute::<usize, Set>(f)),
            export(c"swml_get").map(|f| std::mem::transmute::<usize, Get>(f)),
            export(c"swml_unload").map(|f| std::mem::transmute::<usize, Unload>(f)),
            export(c"swml_ready").map(|f| std::mem::transmute::<usize, Ready>(f)),
            export(c"swml_describe").map(|f| std::mem::transmute::<usize, Describe>(f)),
        )
    };
    let text = describe.map(|d| unsafe {
        let p = d();
        if p.is_null() { String::new() } else { CStr::from_ptr(p).to_string_lossy().into_owned() }
    });
    let Some(values) = reg().as_mut().map(|r| r.loaded(i, handle, unload, text)) else { return String::new() };
    // The manager greys out settings while busy, so none change before `set` is recorded.
    if let Some(set) = set {
        for (id, value) in &values {
            unsafe { set(id.as_ptr(), value.as_ptr()) };
        }
    }
    if let Some(r) = reg().as_mut() {
        (r.mods[i].set, r.mods[i].get) = (set, get);
    }
    // The mod's bootstrap and first overlay frame run while we wait.
    if let Some(ready) = ready {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !unsafe { ready() } {
            if std::time::Instant::now() >= until {
                return "loaded (not ready after 15 s)".into();
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
    "loaded".into()
}

/// Unloads mod `i`: first every mod loaded after it (newest first), then `i`, then those again.
/// If one of them refuses, `i` stays loaded and the ones already out are loaded again.
pub fn unload(i: usize) {
    let later = reg().as_ref().map(|r| r.later(i)).unwrap_or_default();
    let out: Vec<usize> = later.iter().copied().take_while(|&j| unload_one(j)).collect();
    if out.len() == later.len() {
        unload_one(i);
    }
    for &j in out.iter().rev() {
        load(j);
    }
}

/// Unloads mod `i` if it says it is safe (`swml_unload` returned true), and logs the result.
fn unload_one(i: usize) -> bool {
    let Some((name, handle, f)) = reg().as_ref().map(|r| (r.mods[i].name.clone(), r.mods[i].handle, r.mods[i].unload)) else { return false };
    let Some(f) = f else {
        crate::log(&format!("{name}: no swml_unload, restart required"));
        return false;
    };
    // Unlocked: the mod may be waiting for its own render hook, which may need the registry.
    let ok = unsafe { f() };
    let status = if ok { "unloaded" } else { "refused to unload" };
    if let Some(r) = reg().as_mut() {
        if ok {
            r.unloaded(i, status);
        } else {
            r.mods[i].status = status.into();
        }
    }
    // Only after its functions are cleared: the render thread calls them under the registry lock.
    if ok {
        unsafe { FreeLibrary(handle as HMODULE) };
    }
    crate::log(&format!("{name}: {status}"));
    ok
}

/// Refreshes the list whenever a file in `Mods/` is added, removed or renamed. The thread sleeps
/// in the wait: no cost while nothing changes. Subfolders (mods' `logs/`) are not watched.
pub fn watch(game: &Path) {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{FindFirstChangeNotificationW, FindNextChangeNotification, FILE_NOTIFY_CHANGE_FILE_NAME};
    use windows_sys::Win32::System::Threading::{WaitForSingleObject, INFINITE};
    let dir: Vec<u16> = std::os::windows::ffi::OsStrExt::encode_wide(game.join("Mods").as_os_str()).chain([0]).collect();
    let handle = unsafe { FindFirstChangeNotificationW(dir.as_ptr(), 0, FILE_NOTIFY_CHANGE_FILE_NAME) };
    if handle == INVALID_HANDLE_VALUE {
        return crate::log(&format!("Mods/ not watched: {}", std::io::Error::last_os_error()));
    }
    while unsafe { WaitForSingleObject(handle, INFINITE) } == 0 {
        // A copy is several events; one refresh after they settle covers them all.
        std::thread::sleep(std::time::Duration::from_millis(500));
        if unsafe { FindNextChangeNotification(handle) } == 0 {
            break;
        }
        // Not during a load / unload: it holds a mod index.
        loop {
            let mut g = reg();
            match g.as_mut() {
                Some(r) if r.busy => {}
                Some(r) => break r.refresh(),
                None => break,
            }
            drop(g);
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    }
}
