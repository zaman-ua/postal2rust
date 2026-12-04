//! Game mods (`P2GameMod` subclasses, the Workshop's single-player mods such as HD texture packs):
//! which ones a level starts with.
//!
//! The original game loads them from the `?Mutator=A.B,C.D` URL option (GameInfo.InitGame). Its
//! travel URLs inherit options from the previous one, so a Workshop game's mods stay through
//! level changes; menu URLs reset them with `?Mutator=`. The port adds a switch the handhelds
//! need (the Workshop menu is a mouse-driven list): `P2GAME_MODS=all` starts every installed mod
//! with every level, `P2GAME_MODS=A.B,C.D` the named ones; unset keeps the original behaviour.
//! A mod is installed when its `.u` and `.int` are in `System` (the `.int` has a line
//! `Object=(Name=Pkg.Class,Class=Class,MetaClass=Postal2Game.P2GameMod)`) and its packages are
//! in the game folders.

use std::cell::RefCell;
use std::path::Path;

thread_local! {
    /// The `Mutator` option of the running level (inherited by URLs that do not set one).
    static CURRENT: RefCell<String> = const { RefCell::new(String::new()) };
}

/// Every game mod an `.int` file in `system` declares, sorted by name.
pub fn installed(system: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let Ok(dir) = std::fs::read_dir(system) else { return out };
    for e in dir.flatten() {
        let p = e.path();
        if !p.extension().is_some_and(|x| x.eq_ignore_ascii_case("int")) {
            continue;
        }
        let Ok(bytes) = std::fs::read(&p) else { continue };
        for line in String::from_utf8_lossy(&bytes).lines() {
            let l = line.trim();
            if !l.to_ascii_lowercase().replace(' ', "").contains("metaclass=postal2game.p2gamemod") {
                continue;
            }
            let Some(name) = l.split(['(', ',']).find_map(|f| f.trim().strip_prefix("Name=").or_else(|| f.trim().strip_prefix("name="))) else { continue };
            let name = name.trim().trim_end_matches(')').to_string();
            if !name.is_empty() && !out.iter().any(|n: &String| n.eq_ignore_ascii_case(&name)) {
                out.push(name);
            }
        }
    }
    out.sort_by_key(|n| n.to_ascii_lowercase());
    out
}

/// The mods `P2GAME_MODS` asks for (empty when unset).
fn forced(system: &Path) -> String {
    match std::env::var("P2GAME_MODS").map(|s| s.trim().to_string()) {
        Ok(s) if s.eq_ignore_ascii_case("all") => installed(system).join(","),
        Ok(s) if !s.eq_ignore_ascii_case("none") && !s.is_empty() => s,
        _ => String::new(),
    }
}

/// `options` with the `Mutator` option the level starts with: the URL's own if it names mods,
/// else the forced ones if any, else (no `Mutator` option at all) the previous level's.
pub fn level_options(options: &str, system: &Path) -> String {
    let own = crate::boot::url_option(options, "Mutator");
    let forced = forced(system);
    let chosen = match own.as_deref() {
        Some(m) if !m.is_empty() => m.to_string(),
        _ if !forced.is_empty() => forced,
        Some(_) => String::new(),
        None => CURRENT.with(|c| c.borrow().clone()),
    };
    CURRENT.with(|c| *c.borrow_mut() = chosen.clone());
    if own.as_deref() == Some(chosen.as_str()) || (own.is_none() && chosen.is_empty()) {
        return options.to_string();
    }
    // Every `?Key=Value` part but the old Mutator, in order (a leading map name stays first).
    let mut parts = options.split('?');
    let mut out = parts.next().unwrap_or("").to_string();
    for p in parts.filter(|p| !p.is_empty()) {
        if !p.split('=').next().is_some_and(|k| k.trim().eq_ignore_ascii_case("Mutator")) {
            out.push('?');
            out.push_str(p);
        }
    }
    if !chosen.is_empty() {
        out.push_str(&format!("?Mutator={chosen}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_installed_mods() {
        let d = std::env::temp_dir().join(format!("p2mods-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("HDss.int"), "[Public]\r\nObject=(Name=HDss.HDss,Class=Class,MetaClass=Postal2Game.P2GameMod)\r\n").unwrap();
        std::fs::write(d.join("Other.int"), "[Public]\r\nObject=(Name=X.Y,Class=Class,MetaClass=Engine.Mutator)\r\n").unwrap();
        assert_eq!(installed(&d), vec!["HDss.HDss".to_string()]);
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn mutator_option_is_inherited_and_reset() {
        let none = Path::new("/nonexistent");
        assert_eq!(level_options("?Game=G?Mutator=A.B", none), "?Game=G?Mutator=A.B");
        // Travel without the option keeps the mods.
        assert_eq!(level_options("?Game=G", none), "?Game=G?Mutator=A.B");
        // The menus reset them.
        assert_eq!(level_options("?Mutator=?Workshop=0", none), "?Mutator=?Workshop=0");
        assert_eq!(level_options("?Game=G", none), "?Game=G");
    }
}
