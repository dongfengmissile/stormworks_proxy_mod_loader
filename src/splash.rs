//! Replaces the Geometa logo and chime with a loading bar ("LOADING MODS" above it, the mod being
//! loaded below it) and holds the splash until the mods are loaded.
//! The splash state (`c_application_state_splash_screen`) shows the logo while its `timer1`
//! is <= 1.0, then the photosensitivity warning, which is left untouched.
//! Addresses: build `22e792753489`, see `knowledge/startup.md`. Every function is checked against
//! its prologue first; on any mismatch (a game update) nothing is hooked and mods still load.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Memory::{VirtualProtect, PAGE_READWRITE};

pub static LOADED: AtomicUsize = AtomicUsize::new(0);
pub static TOTAL: AtomicUsize = AtomicUsize::new(0);
/// File name of the mod being loaded, posted by the loader thread.
pub static CURRENT: Mutex<String> = Mutex::new(String::new());
/// Set once every mod is loaded (or loading was skipped); releases the splash.
pub static DONE: AtomicBool = AtomicBool::new(false);

const VT_UPDATE: usize = 0xc21048; // splash vtable slot 5
const VT_RENDER: usize = 0xc21058; // splash vtable slot 7
const UPDATE: usize = 0x89b230;
const RENDER: usize = 0x89b5f0;
const QUAD_BEGIN: usize = 0x219610;
const QUAD_DRAW: usize = 0x22f7a0;
const TEXT_CTOR: usize = 0x2a6850;
const TEXT_INIT: usize = 0x2a6a30;
const TEXT_DRAW: usize = 0x2a6b40;
const TEXT_SET: usize = 0x2a6ca0;
const LAYOUT: usize = 0x23e2b0;
const GSTRING_RESERVE: usize = 0x184cc0;
const OPERATOR_NEW: usize = 0x9bab58;
/// `cmp byte [rsi+0xA40], 0` in the update: the chime-pending flag test.
const CHIME_TEST: usize = 0x89b276;
const PROLOGUES: [(usize, &[u8]); 12] = [
    (UPDATE, &[0x48, 0x8b, 0xc4, 0x48, 0x89, 0x58, 0x10, 0x48, 0x89, 0x70, 0x18, 0x55, 0x57, 0x41, 0x54, 0x41]),
    (RENDER, &[0x48, 0x89, 0x5c, 0x24, 0x10, 0x48, 0x89, 0x74, 0x24, 0x18, 0x57, 0x48, 0x83, 0xec, 0x30, 0x44]),
    (QUAD_BEGIN, &[0x48, 0x89, 0x5c, 0x24, 0x08, 0x48, 0x89, 0x6c, 0x24, 0x10, 0x48, 0x89, 0x74, 0x24, 0x18, 0x57]),
    (QUAD_DRAW, &[0x48, 0x89, 0x5c, 0x24, 0x08, 0x44, 0x89, 0x44, 0x24, 0x18, 0x57, 0x48, 0x83, 0xec, 0x40, 0x48]),
    (TEXT_CTOR, &[0x4c, 0x8b, 0xdc, 0x49, 0x89, 0x5b, 0x18, 0x49, 0x89, 0x4b, 0x08, 0x55, 0x56, 0x57, 0x48, 0x83]),
    (TEXT_INIT, &[0x48, 0x89, 0x5c, 0x24, 0x08, 0x48, 0x89, 0x6c, 0x24, 0x10, 0x48, 0x89, 0x74, 0x24, 0x18, 0x48]),
    (TEXT_DRAW, &[0x40, 0x56, 0x57, 0x48, 0x81, 0xec, 0x98, 0x00, 0x00, 0x00, 0x48, 0x8b, 0x05]),
    (TEXT_SET, &[0x48, 0x89, 0x5c, 0x24, 0x08, 0x48, 0x89, 0x6c, 0x24, 0x10, 0x48, 0x89, 0x74, 0x24, 0x18, 0x57]),
    (LAYOUT, &[0x48, 0x89, 0x5c, 0x24, 0x10, 0x48, 0x89, 0x74, 0x24, 0x18, 0x57, 0x48, 0x83, 0xec, 0x20, 0x48]),
    (GSTRING_RESERVE, &[0x48, 0x89, 0x5c, 0x24, 0x18, 0x56, 0x48, 0x83, 0xec, 0x20, 0xbb, 0x20, 0x00, 0x00, 0x00, 0x48]),
    (OPERATOR_NEW, &[0x40, 0x53, 0x48, 0x83, 0xec, 0x20, 0x48, 0x8b, 0xd9, 0xeb, 0x0f, 0x48, 0x8b, 0xcb]),
    (CHIME_TEST, &[0x80, 0xbe, 0xe0, 0x09, 0x00, 0x00, 0x00, 0x0f, 0x84]),
];
/// Splash object fields.
const CHIME_PENDING: usize = 0x9e0;
const UI: usize = 0x290;
/// `float` on the splash object: logo phase while <= 1.0, +0.008 per 16 ms tick.
const TIMER1: usize = 0xa90;

static BASE: AtomicUsize = AtomicUsize::new(0);

type Update = unsafe extern "C" fn(*mut u8, usize, usize);
type Render = unsafe extern "C" fn(*mut u8, usize);
type QuadBegin = unsafe extern "C" fn(*mut u8, *mut u8);
type QuadDraw = unsafe extern "C" fn(*mut u8, *const f32, u32, f32);
type TextCtor = unsafe extern "C" fn(*mut u8, f32, f32, f32, f32, i32, *mut GString, i32, u32, f32, f32, u8) -> *mut u8;
type TextInit = unsafe extern "C" fn(*mut u8, *mut u8);
type TextSet = unsafe extern "C" fn(*mut u8, *mut u8, *const GString);
type TextDraw = unsafe extern "C" fn(*mut u8, usize, *mut u8, *mut u8, f32, f32);
type Layout = unsafe extern "C" fn(*mut u8, *mut u8, *mut f32, *mut f32, f32, f32);
type Reserve = unsafe extern "C" fn(*mut GString, u32);
type OperatorNew = unsafe extern "C" fn(usize) -> *mut u8;

/// The game's string: narrow, NUL-terminated.
#[repr(C)]
struct GString {
    p: *mut u8,
    len: u32,
    cap: u32,
}

/// The two `c_ui_element_text`s, created on the main thread and never freed.
static TITLE: AtomicUsize = AtomicUsize::new(0);
static NAME: AtomicUsize = AtomicUsize::new(0);
static SHOWN: Mutex<String> = Mutex::new(String::new());

/// A text element like the warning lines: centred, `y` up from the screen centre.
unsafe fn new_text(this: *mut u8, y: f32, text: &str) -> *mut u8 {
    let mem = game::<OperatorNew>(OPERATOR_NEW)(0xc8);
    std::ptr::write_bytes(mem, 0, 0xc8);
    // The constructor frees this string with the game's allocator, so it must come from it.
    let mut g = GString { p: std::ptr::null_mut(), len: 0, cap: 0 };
    game::<Reserve>(GSTRING_RESERVE)(&mut g, text.len() as u32 + 1);
    std::ptr::copy_nonoverlapping(text.as_ptr(), g.p, text.len());
    *g.p.add(text.len()) = 0;
    g.len = text.len() as u32;
    game::<TextCtor>(TEXT_CTOR)(mem, 0.0, y, 1.0, 0.1, 4, &mut g, 4, 0xffe6e6e6, 0.0005, 0.8, 0);
    game::<TextInit>(TEXT_INIT)(mem, this.add(UI + 0x50));
    mem
}

/// Main thread only: baking text meshes is not thread-safe.
unsafe fn update_texts(this: *mut u8) {
    if TITLE.load(Ordering::Relaxed) == 0 {
        TITLE.store(new_text(this, 0.12, "LOADING MODS") as usize, Ordering::Relaxed);
        NAME.store(new_text(this, -0.12, "") as usize, Ordering::Relaxed);
    }
    let current = CURRENT.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
    if *shown != current {
        let mut text = current.clone().into_bytes();
        text.push(0);
        let g = GString { p: text.as_mut_ptr(), len: current.len() as u32, cap: text.len() as u32 };
        game::<TextSet>(TEXT_SET)(NAME.load(Ordering::Relaxed) as *mut u8, this.add(UI + 0x50), &g);
        *shown = current;
    }
}

unsafe fn draw_text(this: *mut u8, gl_ctx: usize, elem: *mut u8) {
    // A mesh baked this frame is uploaded at the next frame's resource flush.
    if elem.is_null() {
        return;
    }
    let mesh = *(elem.add(168) as *const *const u8);
    if mesh.is_null() || [92, 96, 100].iter().any(|&o| *(mesh.add(o) as *const u32) == 0) {
        return;
    }
    let ui = this.add(UI);
    let (w, h) = (*(ui.add(16) as *const f32), *(ui.add(20) as *const f32));
    let (mut ox, mut oy) = (-w / 2.0, -h / 2.0);
    game::<Layout>(LAYOUT)(ui, elem, &mut ox, &mut oy, w, h);
    game::<TextDraw>(TEXT_DRAW)(elem, gl_ctx, ui.add(0x50), ui.add(0x200), ox, oy);
}

unsafe fn game<T>(rva: usize) -> T {
    std::mem::transmute_copy(&(BASE.load(Ordering::Relaxed) + rva))
}

unsafe extern "C" fn update(this: *mut u8, root: usize, data: usize) {
    *this.add(CHIME_PENDING) = 0;
    let timer = this.add(TIMER1) as *mut f32;
    if !DONE.load(Ordering::Acquire) {
        *timer = 0.0;
        update_texts(this);
    } else if *timer < 0.995 {
        // The next tick passes 1.0: the warning fades in and the game moves on as usual.
        *timer = 0.995;
    }
    game::<Update>(UPDATE)(this, root, data)
}

unsafe extern "C" fn render(this: *mut u8, gl: usize) {
    // The original draws the logo only while timer1 <= 1.0; everything else ignores timer1.
    let timer = this.add(TIMER1) as *mut f32;
    let saved = *timer;
    *timer = 2.0;
    game::<Render>(RENDER)(this, gl);
    *timer = saved;
    if !DONE.load(Ordering::Acquire) {
        draw_bar(this, gl);
    }
}

struct Gl {
    enable: unsafe extern "system" fn(u32),
    disable: unsafe extern "system" fn(u32),
    depth_mask: unsafe extern "system" fn(u8),
    use_program: unsafe extern "system" fn(u32),
    disable_attrib: unsafe extern "system" fn(u32),
    is_enabled: unsafe extern "system" fn(u32) -> u8,
    blend_func: unsafe extern "system" fn(u32, u32),
}

/// Resolved on the render thread, where the game's GL context is current.
unsafe fn gl() -> Option<&'static Gl> {
    static GL: OnceLock<Option<Gl>> = OnceLock::new();
    GL.get_or_init(|| {
        let module = GetModuleHandleA(c"opengl32.dll".as_ptr().cast());
        let export = |name: &std::ffi::CStr| GetProcAddress(module, name.as_ptr().cast()).map(|f| f as usize);
        let wgl: unsafe extern "system" fn(*const u8) -> usize = std::mem::transmute(export(c"wglGetProcAddress")?);
        let ext = |name: &std::ffi::CStr| Some(wgl(name.as_ptr().cast())).filter(|&f| f > 3);
        Some(Gl {
            enable: std::mem::transmute(export(c"glEnable")?),
            disable: std::mem::transmute(export(c"glDisable")?),
            depth_mask: std::mem::transmute(export(c"glDepthMask")?),
            is_enabled: std::mem::transmute(export(c"glIsEnabled")?),
            blend_func: std::mem::transmute(export(c"glBlendFunc")?),
            use_program: std::mem::transmute(ext(c"glUseProgram")?),
            disable_attrib: std::mem::transmute(ext(c"glDisableVertexAttribArray")?),
        })
    })
    .as_ref()
}

/// Draws with the game's solid UI quad, as `c_ui_element_rectangle` does. UI coordinates:
/// origin at the centre, y up, the smaller screen side spans 2.0.
unsafe fn draw_bar(this: *mut u8, gl_ctx: usize) {
    const DEPTH_TEST: u32 = 0xb71;
    const CULL_FACE: u32 = 0xb44;
    const BLEND: u32 = 0xbe2;
    let ui = this.add(UI);
    let drawer = ui.add(80 + 160);
    let camera = ui.add(512);
    let Some(gl) = gl() else { return };
    if *(drawer.add(8) as *const usize) == 0 {
        return; // shader not created yet
    }
    let total = TOTAL.load(Ordering::Relaxed);
    let progress = if total == 0 { 0.0 } else { LOADED.load(Ordering::Relaxed) as f32 / total as f32 };

    (gl.disable)(DEPTH_TEST);
    (gl.disable)(CULL_FACE);
    (gl.depth_mask)(0);
    game::<QuadBegin>(QUAD_BEGIN)(drawer, camera);
    let rect = |x: f32, y: f32, w: f32, h: f32, abgr: u32| {
        let m = [w, 0., 0., 0., 0., h, 0., 0., 0., 0., 1., 0., x, y, 0., 1.];
        game::<QuadDraw>(QUAD_DRAW)(drawer, m.as_ptr(), abgr, 1.0);
    };
    rect(-0.5, -0.03, 1.0, 0.06, 0xff808080);
    rect(-0.495, -0.025, 0.99, 0.05, 0xff000000);
    rect(-0.49, -0.02, 0.98 * progress, 0.04, 0xffffffff);
    for i in 0..16 {
        (gl.disable_attrib)(i);
    }
    (gl.use_program)(0);

    // Text is alpha-blended glyphs.
    let blend = (gl.is_enabled)(BLEND) != 0;
    (gl.enable)(BLEND);
    (gl.blend_func)(0x302, 0x303); // SRC_ALPHA, ONE_MINUS_SRC_ALPHA
    for elem in [&TITLE, &NAME] {
        draw_text(this, gl_ctx, elem.load(Ordering::Relaxed) as *mut u8);
    }
    if !blend {
        (gl.disable)(BLEND);
    }
    (gl.enable)(DEPTH_TEST);
    (gl.enable)(CULL_FACE);
    (gl.depth_mask)(1);
}

/// Swaps the splash vtable's update and render slots. Runs in `DllMain`, before `WinMain`.
pub fn install() -> Result<(), String> {
    unsafe {
        let base = GetModuleHandleW(std::ptr::null()) as usize;
        BASE.store(base, Ordering::Relaxed);
        for (rva, bytes) in PROLOGUES {
            if std::slice::from_raw_parts((base + rva) as *const u8, bytes.len()) != bytes {
                return Err(format!("unknown game build (code at {rva:#x} differs)"));
            }
        }
        let slots = [(VT_UPDATE, UPDATE, update as *const () as usize), (VT_RENDER, RENDER, render as *const () as usize)];
        for (slot, original, _) in slots {
            if *((base + slot) as *const usize) != base + original {
                return Err(format!("unknown game build (vtable slot {slot:#x} differs)"));
            }
        }
        let start = (base + VT_UPDATE) as *mut c_void;
        let len = VT_RENDER + 8 - VT_UPDATE;
        let mut old = 0;
        if VirtualProtect(start, len, PAGE_READWRITE, &mut old) == 0 {
            return Err(format!("VirtualProtect failed: {}", std::io::Error::last_os_error()));
        }
        for (slot, _, hook) in slots {
            *((base + slot) as *mut usize) = hook;
        }
        VirtualProtect(start, len, old, &mut old);
    }
    Ok(())
}
