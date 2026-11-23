//! A mod that only exercises the manager's C ABI: copy `test_mod.dll` into `Mods/`, open the
//! manager (F6), change its values, untick "Activated". Each call is appended to
//! `UserData/logs/test_mod.log`.
use std::ffi::{c_char, CStr};
use std::io::Write;

fn note(line: &str) {
    let _ = std::fs::create_dir_all("UserData/logs");
    if let Ok(mut f) = std::fs::OpenOptions::new().append(true).create(true).open("UserData/logs/test_mod.log") {
        let _ = writeln!(f, "{line}");
    }
}

#[no_mangle]
pub extern "C" fn swml_describe() -> *const c_char {
    c"bool enabled true Enabled\nkey action F11 Do something\nhold modifier Shift Modifier\n".as_ptr()
}

#[no_mangle]
pub unsafe extern "C" fn swml_set(id: *const c_char, value: *const c_char) {
    note(&format!("set {:?} = {:?}", CStr::from_ptr(id), CStr::from_ptr(value)));
}

#[no_mangle]
pub extern "C" fn swml_unload() -> bool {
    note("unload");
    true
}
