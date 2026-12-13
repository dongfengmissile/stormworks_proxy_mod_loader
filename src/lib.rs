//! `dbghelp.dll`: a stand-in for the system DLL that `stormworks64.exe` imports (only for crash
//! dumps), so the game loads it from its own folder on every launch. Every export forwards to
//! the real `dbghelp.dll` in System32. Once the game has a window, the loader thread loads every
//! `<game>/Mods/*.dll` (rename to `.dll.disabled` to skip one) and logs to the game's `log.txt`.
//! It also creates `Mods/` and `UserData/` (for mods' logs and settings). Launching the game with
//! `--no-mods` skips loading. Nothing in the game's files is modified.
//! While mods load, `splash.rs` shows a loading bar in place of the Geometa logo and chime.
//! Then `ui.rs` adds the mod manager window (F6): load at startup, load / unload now, load order,
//! and each mod's settings and key bindings (`mods.rs` has the C ABI a mod exports for it).

mod config;
mod mods;
mod resolve;
mod splash;
mod ui;

use std::ffi::c_void;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::sync::OnceLock;
use std::thread;
use std::time::Duration;

use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM};
use windows_sys::Win32::System::LibraryLoader::{DisableThreadLibraryCalls, GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::SystemInformation::{GetLocalTime, GetSystemDirectoryW};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId, IsWindowVisible};

include!(concat!(env!("OUT_DIR"), "/stubs.rs"));

/// Address of each real export, same order as `NAMES`; the stubs jump through it.
static REAL: [AtomicUsize; NAMES.len()] = [const { AtomicUsize::new(0) }; NAMES.len()];

extern "C" fn missing() -> usize {
    0
}

/// Loads System32's dbghelp by full path (a bare name would find this DLL again).
fn load_real() {
    let mut dir = [0u16; 260];
    let len = unsafe { GetSystemDirectoryW(dir.as_mut_ptr(), dir.len() as u32) } as usize;
    let path: Vec<u16> = dir[..len].iter().copied().chain("\\dbghelp.dll\0".encode_utf16()).collect();
    let real = unsafe { LoadLibraryW(path.as_ptr()) };
    for (slot, name) in REAL.iter().zip(NAMES) {
        let f = if real.is_null() { None } else { unsafe { GetProcAddress(real, name.as_ptr().cast()) } };
        slot.store(f.map_or(missing as *const () as usize, |f| f as *const () as usize), Ordering::Relaxed);
    }
}

unsafe extern "system" fn is_game_window(hwnd: HWND, found: LPARAM) -> BOOL {
    let mut pid = 0;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pid == GetCurrentProcessId() && IsWindowVisible(hwnd) != 0 {
        *(found as *mut bool) = true;
        return 0;
    }
    1
}

/// The game's own `log.txt`: `WinMain` truncates it (`fopen "w"`) at every launch and never
/// writes to it, so it is ours once the game window is open. std opens it sharing read/write,
/// which the game's still-open handle allows.
static LOG: Mutex<Option<fs::File>> = Mutex::new(None);

fn open_log(game: &Path) {
    *LOG.lock().unwrap_or_else(|e| e.into_inner()) = fs::OpenOptions::new().append(true).create(true).open(game.join("log.txt")).ok();
}

pub(crate) fn log(message: &str) {
    let mut t = unsafe { std::mem::zeroed() };
    unsafe { GetLocalTime(&mut t) };
    if let Some(file) = LOG.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        let _ = writeln!(file, "[{:02}:{:02}:{:02}.{:03}] {message}", t.wHour, t.wMinute, t.wSecond, t.wMilliseconds);
    }
}

fn run() {
    // The game folder: the exe that loaded us.
    let Some(game) = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.to_path_buf())) else { return };
    for dir in ["Mods", "UserData"] {
        let _ = fs::create_dir_all(game.join(dir));
    }
    let no_mods = std::env::args().any(|a| a == "--no-mods");

    // Mods are written to be injected into a running game, so wait until it has a window.
    // That is also after WinMain truncated log.txt.
    // shortcut: "has a visible window" is the readiness signal; hook a game init function if a mod needs later.
    loop {
        let mut found = false;
        unsafe { EnumWindows(Some(is_game_window), &mut found as *mut bool as LPARAM) };
        if found {
            break;
        }
        thread::sleep(Duration::from_millis(250));
    }
    open_log(&game);
    log(&format!("mod loader {} in {}", env!("CARGO_PKG_VERSION"), game.display()));
    *mods::reg() = Some(mods::Registry::scan(&game));
    // Until the startup loads are done: holds off the watcher's refresh (it moves the indices)
    // and the manager's own loads / unloads.
    mods::set_busy(true);
    {
        let game = game.clone();
        let _ = thread::Builder::new().name("mods-watch".into()).spawn(move || mods::watch(&game));
    }
    // Before any mod: its wglSwapBuffers hook and window procedure stay at the bottom of the
    // chains, under every mod (they come out newest first).
    let manager = start_manager();
    // Its window procedure first too: overlays subclass the window on their first frame, and the
    // newest hook draws first, so a mod's would otherwise go in under the manager's.
    let until = std::time::Instant::now() + Duration::from_secs(10);
    while manager && !MANAGER_UP.load(Ordering::SeqCst) && std::time::Instant::now() < until {
        thread::sleep(Duration::from_millis(20));
    }
    if no_mods {
        log("--no-mods: loading nothing");
    } else {
        match SPLASH.get() {
            Some(Ok(())) => log("loading bar in place of the splash logo"),
            Some(Err(e)) => log(&format!("no loading bar: {e}")),
            None => {}
        }
        log("game window open, loading mods");
        let startup: Vec<(usize, String)> =
            mods::reg().as_ref().map(|r| r.mods.iter().enumerate().filter(|(_, m)| m.startup).map(|(i, m)| (i, m.name.clone())).collect()).unwrap_or_default();
        splash::TOTAL.store(startup.len(), Ordering::Relaxed);
        // One at a time, in load order.
        for (i, name) in startup {
            *splash::CURRENT.lock().unwrap_or_else(|e| e.into_inner()) = format!("{name}.dll");
            mods::load(i);
            splash::LOADED.fetch_add(1, Ordering::Relaxed);
        }
    }
    mods::set_busy(false);
    splash::DONE.store(true, Ordering::Release);
}

/// True if the overlay is in.
fn start_manager() -> bool {
    use hudhook::hooks::opengl3::ImguiOpenGl3Hooks;
    use hudhook::{windows, Hudhook};
    let module = SELF.load(Ordering::Relaxed);
    let apply = move || {
        Hudhook::builder()
            .with::<ImguiOpenGl3Hooks>(ui::Manager::default())
            .with_hmodule(windows::Win32::Foundation::HINSTANCE(module as isize))
            .build()
            .apply()
            .map_err(|status| format!("{status:?}"))
    };
    match std::panic::catch_unwind(apply) {
        Ok(Ok(())) => {
            log("mod manager ready");
            return true;
        }
        Ok(Err(e)) => log(&format!("mod manager overlay failed: {e}")),
        Err(_) => log("mod manager overlay setup panicked"),
    }
    false
}

static SELF: AtomicUsize = AtomicUsize::new(0);

static SPLASH: OnceLock<Result<(), String>> = OnceLock::new();
/// The manager's overlay drew its first frame: its window procedure is in.
pub(crate) static MANAGER_UP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[no_mangle]
pub extern "system" fn DllMain(module: HINSTANCE, reason: u32, _reserved: *mut c_void) -> i32 {
    const DLL_PROCESS_ATTACH: u32 = 1;
    if reason == DLL_PROCESS_ATTACH {
        unsafe { DisableThreadLibraryCalls(module) };
        SELF.store(module as usize, Ordering::Relaxed);
        load_real();
        let _ = SPLASH.set(splash::install());
        // Loading mods under the loader lock deadlocks; the thread runs after it is released.
        let _ = thread::Builder::new().name("mod-loader".into()).spawn(|| {
            run();
            splash::DONE.store(true, Ordering::Release);
        });
    }
    1
}
