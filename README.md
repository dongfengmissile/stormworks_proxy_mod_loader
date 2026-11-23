# stormworks proxy mod loader

This uses a proxy DLL to trick the game into loading itself on startup, so as bare as it gets. Loads all DLL files in `<Stormworks>/Mods`.

## Build

```
rustup target add x86_64-pc-windows-gnu
cargo build --release
```

## Install

Copy `dbghelp.dll` into the Stormworks folder, next to `stormworks64.exe`. At the next launch it
creates:

```
Stormworks/
  dbghelp.dll        the loader
  Mods/              mod DLLs
  UserData/          mods' settings files, logs in UserData/logs/
  log.txt            this file was always empty, so the loader logs into it now
```

To disable a mod, rename `mod.dll` to `mod.dll.disabled` (or untick it in the mod manager). Launching the game with `--no-mods` will disable all mods.

## Mod manager

Press **F6** in game (rebindable in the window itself). The list follows DLLs added to, removed from or renamed in `Mods/` while the game runs (or press **Refresh mod list**). Per mod:

- **Load at startup**: renames the DLL to / from `.dll.disabled`; takes effect at the next launch.
- **Activated**: loads the mod now, or unloads it if the mod says it can (`swml_unload`); greyed out otherwise.
- **Load order**: the arrows; kept in `UserData/modloader.ini`.
- **Settings and key bindings** the mod describes, kept in `UserData/<mod>.ini` and sent to the mod at load and on every change. Click a binding, then press the key (with Ctrl / Shift / Alt for a combination); **Default** and **Clear** per binding, or for all of a mod's bindings next to its name. Bindings used twice are flagged with what they clash with. Hover a setting for its description; drag the line between the two columns to resize them.

### For mod authors

All exports are optional; a mod without them still gets the startup checkbox and load order.

```rust
// One `<bool|key|hold> <id> <default> <label> | <tooltip>` per line (the tooltip is optional). Key names are imgui's (F7, Z, Alpha1, Space),
// with Ctrl+ / Shift+ / Alt+ in front; `hold` is a key held down (Ctrl, Shift, Alt or any key). None = unbound.
#[no_mangle] extern "C" fn swml_describe() -> *const c_char;
// A value: all of them right after the mod loads, then each change.
#[no_mangle] unsafe extern "C" fn swml_set(id: *const c_char, value: *const c_char);
// Optional: a value the mod's own UI changed (null: no change), polled about twice a second.
#[no_mangle] unsafe extern "C" fn swml_get(id: *const c_char) -> *const c_char;
// Optional: remove hooks, stop threads; true = safe to FreeLibrary now.
#[no_mangle] extern "C" fn swml_unload() -> bool;
```

`examples/test_mod.rs` implements all of them (`cargo build --example test_mod`).

For Linux users, you will need to run the game with this launch option:

```
WINEDLLOVERRIDES="dbghelp=n,b" %command%
```
