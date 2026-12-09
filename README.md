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

For Linux users, you will need to run the game with this launch option:

```
WINEDLLOVERRIDES="dbghelp=n,b" %command%
```

## Mod manager

Press **F6** in game. The list follows DLLs added to, removed from or renamed in `Mods/` while the game runs (or press **Refresh mod list**). Per mod:

- **Load at startup**: renames the DLL to / from `.dll.disabled`; takes effect at the next launch.
- **Activated**: loads the mod now, or unloads it if the mod says it can (`swml_unload`), together with the mods loaded after it; greyed out otherwise.
- **Load order**: the arrows; kept in `UserData/modloader.ini`.
- **Settings and key bindings**: kept in `UserData/<mod>.ini` and sent to the mod at load and on every change.

### For mod authors

All exports are optional; a mod without them still gets the startup checkbox and load order.
A mod cannot be named `modloader`: `UserData/modloader.ini` is the manager's own file.

```rust
#[no_mangle] extern "C" fn swml_describe() -> *const c_char;
// A value: all of them right after the mod loads, then each change.
#[no_mangle] unsafe extern "C" fn swml_set(id: *const c_char, value: *const c_char);
// Optional: a value the mod's own UI changed (null: no change), polled about twice a second.
#[no_mangle] unsafe extern "C" fn swml_get(id: *const c_char) -> *const c_char;
// Optional: remove hooks, stop threads; true = safe to FreeLibrary now.
#[no_mangle] extern "C" fn swml_unload() -> bool;
// Optional: hooks in. The next mod loads only after this (up to 15 s), so hooks on the same game
// function stack in load order.
#[no_mangle] extern "C" fn swml_ready() -> bool;
```

After the first values at load, `swml_set` and `swml_get` run on the game's render thread, inside a frame. Return at once: do not
wait for a frame, or for a lock that one of your threads holds while it waits for a frame. Either
one freezes the game.

Mods come out newest first: unloading one first unloads every mod loaded after it, then loads those
again. Unload a mod, replace its DLL, tick **Activated** again: a new build without restarting.
A `note - - <text>` line in `swml_describe` is shown with the mod (e.g. when unloading is safe).

`examples/test_mod.rs` implements all of them (`cargo build --example test_mod`).
