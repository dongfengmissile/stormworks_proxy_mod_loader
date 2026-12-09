//! Text formats of the mod manager: the `key=value` files in `UserData/` and the settings list a
//! mod returns from `swml_describe`. Pure, tested on the host.

/// `key=value` lines, in file order (a key may repeat). Blank lines, `#` / `;` comments and lines
/// without `=` are skipped.
pub fn parse_ini(text: &str) -> Vec<(String, String)> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.starts_with(['#', ';']))
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .filter(|(k, _)| !k.is_empty())
        .collect()
}

pub fn encode_ini(pairs: &[(String, String)]) -> String {
    pairs.iter().map(|(k, v)| format!("{k}={v}\n")).collect()
}

pub fn get<'a>(pairs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

pub fn put(pairs: &mut Vec<(String, String)>, key: &str, value: &str) {
    match pairs.iter_mut().find(|(k, _)| k == key) {
        Some(p) => p.1 = value.to_string(),
        None => pairs.push((key.to_string(), value.to_string())),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// `true` / `false`.
    Bool,
    /// A key pressed with exact modifiers: `F7`, `Ctrl+Z`, or `None`.
    Key,
    /// A key held down: `Ctrl`, `Shift`, `Alt`, a key name, or `None`.
    Hold,
    /// Text shown with the mod (`note - - <text>`), e.g. when unloading it is safe.
    Note,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub kind: Kind,
    pub id: String,
    pub default: String,
    pub label: String,
    /// Tooltip; empty if the mod gave none.
    pub tip: String,
}

/// `swml_describe` text: one `<bool|key|hold> <id> <default> <label…>[ | <tooltip…>]` per line.
/// Lines of an unknown kind (a newer mod) are skipped.
pub fn parse_describe(text: &str) -> Vec<Item> {
    text.lines()
        .filter_map(|l| {
            let mut w = l.trim().splitn(4, ' ');
            let kind = match w.next()? {
                "bool" => Kind::Bool,
                "key" => Kind::Key,
                "hold" => Kind::Hold,
                "note" => Kind::Note,
                _ => return None,
            };
            let (id, default) = (w.next()?.to_string(), w.next()?.to_string());
            let rest = w.next().unwrap_or_default();
            let (label, tip) = rest.split_once(" | ").unwrap_or((rest, ""));
            let label = if label.trim().is_empty() { id.clone() } else { label.trim().to_string() };
            Some(Item { kind, id, default, label, tip: tip.trim().to_string() })
        })
        .collect()
}

/// A key binding from its parts. Key names are imgui's (`F7`, `Z`, `Alpha1`, `Space`).
pub fn binding(ctrl: bool, shift: bool, alt: bool, key: &str) -> String {
    let mods = [(ctrl, "Ctrl+"), (shift, "Shift+"), (alt, "Alt+")];
    mods.iter().filter(|m| m.0).map(|m| m.1).collect::<String>() + key
}

/// (ctrl, shift, alt, key name) of a binding. None for `None` or an empty one.
pub fn split_binding(b: &str) -> Option<(bool, bool, bool, &str)> {
    let mut parts: Vec<&str> = b.split('+').map(str::trim).collect();
    let key = parts.pop().filter(|k| !k.is_empty() && *k != "None")?;
    let has = |m: &str| parts.iter().any(|p| p.eq_ignore_ascii_case(m));
    Some((has("Ctrl"), has("Shift"), has("Alt"), key))
}

/// Mods in load order: the saved order first (mods since removed dropped), then new ones by name.
pub fn ordered(mut found: Vec<String>, saved: &[String]) -> Vec<String> {
    found.sort_by_key(|n| n.to_lowercase());
    let mut out: Vec<String> = saved.iter().filter(|s| found.contains(s)).cloned().collect();
    out.dedup();
    out.extend(found.into_iter().filter(|f| !saved.contains(f)));
    out
}

/// A mod's name and whether it loads at startup, from its file name in `Mods/`. `modloader` is
/// not a mod: its `UserData/modloader.ini` is the manager's own.
pub fn mod_file(file: &str) -> Option<(String, bool)> {
    let lower = file.to_ascii_lowercase();
    if lower.starts_with("modloader.dll") {
        None
    } else if lower.ends_with(".dll") {
        Some((file[..file.len() - 4].to_string(), true))
    } else if lower.ends_with(".dll.disabled") {
        Some((file[..file.len() - 13].to_string(), false))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ini_round_trip_and_junk() {
        let text = "# c\n; c\n\nflight_model = false\nkey=Ctrl+Z\nmod=A\nmod=B\njunk\n=x\n";
        let p = parse_ini(text);
        assert_eq!(get(&p, "flight_model"), Some("false"));
        assert_eq!(get(&p, "key"), Some("Ctrl+Z"));
        assert_eq!(p.iter().filter(|(k, _)| k == "mod").count(), 2);
        assert_eq!(parse_ini(&encode_ini(&p)), p);
        let mut p = p;
        put(&mut p, "key", "F7");
        put(&mut p, "new", "1");
        assert_eq!((get(&p, "key"), get(&p, "new")), (Some("F7"), Some("1")));
    }

    #[test]
    fn describe_lines() {
        let items = parse_describe("bool flight_model true Plugin flight model | Replaces the game's air forces.\nkey undo Ctrl+Z\nslider x 1 2\nhold pick Ctrl Wing pick\n\n");
        assert_eq!(items.len(), 3);
        let tip = "Replaces the game's air forces.".to_string();
        assert_eq!(items[0], Item { kind: Kind::Bool, id: "flight_model".into(), default: "true".into(), label: "Plugin flight model".into(), tip });
        assert_eq!(items[2].tip, "");
        let note = parse_describe("note - - Unload with no vehicles spawned.");
        assert_eq!((note[0].kind, note[0].label.as_str()), (Kind::Note, "Unload with no vehicles spawned."));
        assert_eq!((items[1].kind, items[1].label.as_str()), (Kind::Key, "undo"));
        assert_eq!((items[2].kind, items[2].default.as_str()), (Kind::Hold, "Ctrl"));
    }

    #[test]
    fn bindings() {
        assert_eq!(binding(true, false, true, "Z"), "Ctrl+Alt+Z");
        assert_eq!(split_binding("Ctrl+Alt+Z"), Some((true, false, true, "Z")));
        assert_eq!(split_binding("F7"), Some((false, false, false, "F7")));
        assert_eq!(split_binding("None"), None);
        assert_eq!(split_binding(""), None);
    }

    #[test]
    fn load_order_and_files() {
        let found = vec!["c".to_string(), "B".into(), "a".into()];
        assert_eq!(ordered(found.clone(), &["c".into(), "gone".into()]), ["c", "a", "B"]);
        assert_eq!(ordered(found, &[]), ["a", "B", "c"]);
        assert_eq!(mod_file("Aero.DLL"), Some(("Aero".into(), true)));
        assert_eq!(mod_file("Aero.dll.disabled"), Some(("Aero".into(), false)));
        assert_eq!(mod_file("notes.txt"), None);
        assert_eq!(mod_file("ModLoader.dll"), None);
        assert_eq!(mod_file("modloader.dll.disabled"), None);
        assert_eq!(mod_file("modloader2.dll"), Some(("modloader2".into(), true)));
    }
}
