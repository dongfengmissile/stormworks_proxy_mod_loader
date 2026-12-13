//! Replaces the Geometa logo and chime with a loading bar ("LOADING MODS" above it, the mod being
//! loaded below it) and holds the splash until the mods are loaded.
//! The splash state (`c_application_state_splash_screen`) shows the logo while its `timer1`
//! is <= 1.0, then the photosensitivity warning, which is left untouched.
//! All addresses and splash object offsets are resolved dynamically at startup from RTTI vtables,
//! masked AOB signatures, and call-site inspection; on any mismatch nothing is hooked and mods
//! still load.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Memory::{VirtualProtect, PAGE_READWRITE};

use crate::resolve::PeImage;

pub static LOADED: AtomicUsize = AtomicUsize::new(0);
pub static TOTAL: AtomicUsize = AtomicUsize::new(0);
/// File name of the mod being loaded, posted by the loader thread.
pub static CURRENT: Mutex<String> = Mutex::new(String::new());
/// Set once every mod is loaded (or loading was skipped); releases the splash.
pub static DONE: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy)]
pub(crate) struct Resolved {
    pub vt_update: usize,
    pub vt_render: usize,
    pub update: usize,
    pub render: usize,
    pub quad_begin: usize,
    pub quad_draw: usize,
    pub text_ctor: usize,
    pub text_init: usize,
    pub text_draw: usize,
    pub text_set: usize,
    pub layout: usize,
    pub gstring_reserve: usize,
    pub operator_new: usize,
    pub ui: usize,
    pub chime_pending: usize,
    pub timer1: usize,
}

static BASE: AtomicUsize = AtomicUsize::new(0);
static RESOLVED: OnceLock<Resolved> = OnceLock::new();

// Masked signatures (RIP-relative disp32 and call/jmp rel32 wildcarded).
const SIG_QUAD_DRAW: &[Option<u8>] = &[
    Some(0x48), Some(0x89), Some(0x5C), Some(0x24), Some(0x08), Some(0x44), Some(0x89), Some(0x44), Some(0x24), Some(0x18), Some(0x57), Some(0x48), Some(0x83), Some(0xEC), Some(0x40), Some(0x48), Some(0x8B), Some(0x41), Some(0x28),
];
const QUAD_BEGIN_HEAD: &[u8] = &[
    0x48, 0x89, 0x5C, 0x24, 0x08, 0x48, 0x89, 0x6C, 0x24, 0x10, 0x48, 0x89, 0x74, 0x24, 0x18, 0x57, 0x48, 0x83, 0xEC, 0x20, 0x48, 0x8B, 0x79, 0x08, 0x48, 0x8B, 0xF1, 0x48, 0x8B, 0xEA, 0x8B, 0x4F, 0x50,
];
// `c_ui_element_text` ctor prologue up to `lea rax, [rip+disp32]; mov [rcx], rax` (disp32 at +32).
const SIG_TEXT_CTOR: &[Option<u8>] = &[
    Some(0x4C), Some(0x8B), Some(0xDC), Some(0x49), Some(0x89), Some(0x5B), Some(0x18), Some(0x49), Some(0x89), Some(0x4B), Some(0x08), Some(0x55), Some(0x56), Some(0x57), Some(0x48), Some(0x83), Some(0xEC), Some(0x30), Some(0x48), Some(0x8B), Some(0xF9), Some(0xC7), Some(0x44), Some(0x24), Some(0x58), Some(0x00), Some(0x00), Some(0x00), Some(0x00), Some(0x48), Some(0x8D), Some(0x05), None, None, None, None, Some(0x48), Some(0x89), Some(0x01),
];
const SIG_TEXT_SET: &[Option<u8>] = &[
    Some(0x48), Some(0x89), Some(0x5C), Some(0x24), Some(0x08), Some(0x48), Some(0x89), Some(0x6C), Some(0x24), Some(0x10), Some(0x48), Some(0x89), Some(0x74), Some(0x24), Some(0x18), Some(0x57), Some(0x48), Some(0x83), Some(0xEC), Some(0x20), Some(0x8B), Some(0x41), Some(0x60),
];
const SIG_LAYOUT: &[Option<u8>] = &[
    Some(0x48), Some(0x89), Some(0x5C), Some(0x24), Some(0x10), Some(0x48), Some(0x89), Some(0x74), Some(0x24), Some(0x18), Some(0x57), Some(0x48), Some(0x83), Some(0xEC), Some(0x20), Some(0x48), Some(0x8B), Some(0x01),
];
const SIG_GSTRING_RESERVE: &[Option<u8>] = &[
    Some(0x48), Some(0x89), Some(0x5C), Some(0x24), Some(0x18), Some(0x56), Some(0x48), Some(0x83), Some(0xEC), Some(0x20), Some(0xBB), Some(0x20), Some(0x00), Some(0x00), Some(0x00), Some(0x48), Some(0x8B), Some(0xF1),
];
const SIG_OPERATOR_NEW: &[Option<u8>] = &[
    Some(0x40), Some(0x53), Some(0x48), Some(0x83), Some(0xEC), Some(0x20), Some(0x48), Some(0x8B), Some(0xD9), Some(0xEB), None, Some(0x48), Some(0x8B), Some(0xCB), Some(0xE8), None, None, None, None,
];

pub(crate) fn resolve_splash(pe: &PeImage) -> Result<Resolved, String> {
    let vt_splash = pe.find_vtable(b".?AUc_application_state_splash_screen@@", 0)?;
    let vt_update = vt_splash + 5 * 8;
    let vt_render = vt_splash + 7 * 8;
    let update = pe.read_ptr_rva(vt_update).filter(|&r| pe.in_section(b".text", r)).ok_or("invalid splash update slot")?;
    let render = pe.read_ptr_rva(vt_render).filter(|&r| pe.in_section(b".text", r)).ok_or("invalid splash render slot")?;

    // Extract `UI` (`add rcx, disp32; call`), `CHIME_PENDING` (`cmp byte [rsi+disp32], 0; je`),
    // and `TIMER1` (`mov byte [rsi+chime], 0; movss xmm0, [rsi+timer1]`) from `splash::update`.
    let ui_hits = pe.find_in_range(update, 0x80, &[Some(0x48), Some(0x81), Some(0xC1), None, None, None, None, Some(0xE8)]);
    let ui = match ui_hits.as_slice() {
        [at] => pe.read_u32(at + 3).ok_or("unreadable UI offset")? as usize,
        _ => return Err(format!("could not extract splash UI offset ({} matches)", ui_hits.len())),
    };
    let chime_hits = pe.find_in_range(update, 0x100, &[Some(0x80), Some(0xBE), None, None, None, None, Some(0x00), Some(0x0F), Some(0x84)]);
    let chime_pending = match chime_hits.as_slice() {
        [at] => pe.read_u32(at + 2).ok_or("unreadable chime offset")? as usize,
        _ => return Err(format!("could not extract splash chime offset ({} matches)", chime_hits.len())),
    };
    let cb = (chime_pending as u32).to_le_bytes();
    let timer_pat = [
        Some(0xC6), Some(0x86), Some(cb[0]), Some(cb[1]), Some(cb[2]), Some(cb[3]), Some(0x00),
        Some(0xF3), Some(0x0F), Some(0x10), Some(0x86), None, None, None, None,
    ];
    let timer_hits = pe.find_in_range(update, 0x280, &timer_pat);
    let timer1 = match timer_hits.as_slice() {
        [at] => pe.read_u32(at + 11).ok_or("unreadable timer1 offset")? as usize,
        _ => return Err(format!("could not extract splash timer1 offset ({} matches)", timer_hits.len())),
    };

    // Text element vtable + constructor.
    let vt_text = pe.find_vtable(b".?AUc_ui_element_text@@", 0)?;
    let text_init = pe.read_ptr_rva(vt_text + 1 * 8).filter(|&r| pe.in_section(b".text", r)).ok_or("invalid text_init slot")?;
    let text_draw = pe.read_ptr_rva(vt_text + 4 * 8).filter(|&r| pe.in_section(b".text", r)).ok_or("invalid text_draw slot")?;
    let text_ctors: Vec<usize> = pe
        .find_all_aob(SIG_TEXT_CTOR)
        .into_iter()
        .filter(|&r| {
            pe.find_in_range(r, 0x180, &[Some(0x48), Some(0x8D), Some(0x05), None, None, None, None])
                .into_iter()
                .any(|at| pe.rip_target(at + 3) == Some(vt_text))
        })
        .collect();
    let text_ctor = match text_ctors.as_slice() {
        [only] => *only,
        _ => return Err(format!("could not resolve text_ctor ({} matches)", text_ctors.len())),
    };

    // Rectangle element render calls `quad_begin` then `quad_draw`.
    let vt_rect = pe.find_vtable(b".?AUc_ui_element_rectangle@@", 0)?;
    let rect_render = pe.read_ptr_rva(vt_rect + 4 * 8).filter(|&r| pe.in_section(b".text", r)).ok_or("invalid rect_render slot")?;
    let quad_draw = pe.find_unique_aob("quad_draw", SIG_QUAD_DRAW)?;
    let rect_calls = pe.find_e8_calls(rect_render, 0x160);
    if !rect_calls.contains(&quad_draw) {
        return Err("c_ui_element_rectangle::render does not call quad_draw".into());
    }
    let quad_begins: Vec<usize> = rect_calls
        .into_iter()
        .filter(|&tgt| pe.rva_bytes(tgt, QUAD_BEGIN_HEAD.len()) == Some(QUAD_BEGIN_HEAD))
        .collect();
    let quad_begin = match quad_begins.as_slice() {
        [only] => *only,
        _ => return Err(format!("could not resolve quad_begin ({} matches)", quad_begins.len())),
    };

    let text_set = pe.find_unique_aob("text_set", SIG_TEXT_SET)?;
    let layout = pe.find_unique_aob("layout", SIG_LAYOUT)?;
    let gstring_reserve = pe.find_unique_aob("gstring_reserve", SIG_GSTRING_RESERVE)?;
    let operator_new = pe.find_unique_aob("operator_new", SIG_OPERATOR_NEW)?;

    Ok(Resolved {
        vt_update,
        vt_render,
        update,
        render,
        quad_begin,
        quad_draw,
        text_ctor,
        text_init,
        text_draw,
        text_set,
        layout,
        gstring_reserve,
        operator_new,
        ui,
        chime_pending,
        timer1,
    })
}

fn res() -> &'static Resolved {
    RESOLVED.get().expect("splash not resolved")
}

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
    let r = res();
    let mem = game::<OperatorNew>(r.operator_new)(0xc8);
    std::ptr::write_bytes(mem, 0, 0xc8);
    // The constructor frees this string with the game's allocator, so it must come from it.
    let mut g = GString { p: std::ptr::null_mut(), len: 0, cap: 0 };
    game::<Reserve>(r.gstring_reserve)(&mut g, text.len() as u32 + 1);
    std::ptr::copy_nonoverlapping(text.as_ptr(), g.p, text.len());
    *g.p.add(text.len()) = 0;
    g.len = text.len() as u32;
    game::<TextCtor>(r.text_ctor)(mem, 0.0, y, 1.0, 0.1, 4, &mut g, 4, 0xffe6e6e6, 0.0005, 0.8, 0);
    game::<TextInit>(r.text_init)(mem, this.add(r.ui + 0x50));
    mem
}

/// Main thread only: baking text meshes is not thread-safe.
unsafe fn update_texts(this: *mut u8) {
    let r = res();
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
        game::<TextSet>(r.text_set)(NAME.load(Ordering::Relaxed) as *mut u8, this.add(r.ui + 0x50), &g);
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
    let r = res();
    let ui = this.add(r.ui);
    let (w, h) = (*(ui.add(16) as *const f32), *(ui.add(20) as *const f32));
    let (mut ox, mut oy) = (-w / 2.0, -h / 2.0);
    game::<Layout>(r.layout)(ui, elem, &mut ox, &mut oy, w, h);
    game::<TextDraw>(r.text_draw)(elem, gl_ctx, ui.add(0x50), ui.add(0x200), ox, oy);
}

unsafe fn game<T>(rva: usize) -> T {
    std::mem::transmute_copy(&(BASE.load(Ordering::Relaxed) + rva))
}

unsafe extern "C" fn update(this: *mut u8, root: usize, data: usize) {
    let r = res();
    *this.add(r.chime_pending) = 0;
    let timer = this.add(r.timer1) as *mut f32;
    if !DONE.load(Ordering::Acquire) {
        *timer = 0.0;
        update_texts(this);
    } else if *timer < 0.995 {
        // The next tick passes 1.0: the warning fades in and the game moves on as usual.
        *timer = 0.995;
    }
    game::<Update>(r.update)(this, root, data)
}

unsafe extern "C" fn render(this: *mut u8, gl: usize) {
    let r = res();
    // The original draws the logo only while timer1 <= 1.0; everything else ignores timer1.
    let timer = this.add(r.timer1) as *mut f32;
    let saved = *timer;
    *timer = 2.0;
    game::<Render>(r.render)(this, gl);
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
    let r = res();
    let ui = this.add(r.ui);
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
    game::<QuadBegin>(r.quad_begin)(drawer, camera);
    let rect = |x: f32, y: f32, w: f32, h: f32, abgr: u32| {
        let m = [w, 0., 0., 0., 0., h, 0., 0., 0., 0., 1., 0., x, y, 0., 1.];
        game::<QuadDraw>(r.quad_draw)(drawer, m.as_ptr(), abgr, 1.0);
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
        let pe = PeImage::from_loaded(base).ok_or("failed to parse game PE headers")?;
        let r = resolve_splash(&pe)?;
        let slots = [(r.vt_update, r.update, update as *const () as usize), (r.vt_render, r.render, render as *const () as usize)];
        for (slot, original, _) in slots {
            if *((base + slot) as *const usize) != base + original {
                return Err(format!("vtable slot {slot:#x} differs"));
            }
        }
        let _ = RESOLVED.set(r);
        let start = (base + r.vt_update) as *mut c_void;
        let len = r.vt_render + 8 - r.vt_update;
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
