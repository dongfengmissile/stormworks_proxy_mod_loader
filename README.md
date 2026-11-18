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
  UserData/          for mods' logs and settings files
  log.txt            this file was always empty, so the loader logs into it now
```

To disable a mod, rename `mod.dll` to `mod.dll.disabled`. Launching the game with `--no-mods` will disable all mods.

For Linux users, you will need to run the game with this launch option:

```
WINEDLLOVERRIDES="dbghelp=n,b" %command%
```
