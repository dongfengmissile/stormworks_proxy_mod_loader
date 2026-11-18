//! Generates one forwarding stub per export of the real dbghelp.dll (`src/dbghelp_exports.txt`).
use std::fmt::Write;

fn main() {
    let list = std::fs::read_to_string("src/dbghelp_exports.txt").unwrap();
    let names: Vec<&str> = list.lines().filter(|l| !l.is_empty()).collect();
    let mut out = format!("pub const NAMES: [&std::ffi::CStr; {}] = [\n", names.len());
    for n in &names {
        writeln!(out, "    c\"{n}\",").unwrap();
    }
    out += "];\n";
    for (i, n) in names.iter().enumerate() {
        // The table is filled in DllMain; a stub is one jump through its slot.
        writeln!(
            out,
            "#[unsafe(naked)] #[no_mangle] pub extern \"C\" fn {n}() {{ std::arch::naked_asm!(\"jmp *{{t}}+{off}(%rip)\", t = sym REAL, options(att_syntax)) }}",
            off = i * 8
        )
        .unwrap();
    }
    std::fs::write(std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("stubs.rs"), out).unwrap();
    println!("cargo::rerun-if-changed=src/dbghelp_exports.txt");
}
