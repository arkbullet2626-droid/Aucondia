//! Preset storage in %APPDATA%\Opifex\Aucondia\presets (one JSON file per preset).

use aucondia_dsp::{builtin_presets, preset_from_json, Preset};
use std::path::PathBuf;

/// %APPDATA%\Opifex\Aucondia on Windows (~/.config/Opifex/Aucondia elsewhere, for development).
pub fn app_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("Opifex").join("Aucondia")
}

pub fn presets_dir() -> PathBuf {
    app_dir().join("presets")
}

fn file_name(name: &str) -> String {
    let slug: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let slug = slug
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    format!("{slug}.json")
}

/// Loads every preset in the folder. If the folder has no presets yet, writes the built-ins first.
/// Returns the presets ("Flat" first, then alphabetical) and readable warnings for bad files.
pub fn load_all() -> anyhow::Result<(Vec<Preset>, Vec<String>)> {
    let dir = presets_dir();
    std::fs::create_dir_all(&dir)?;

    let has_json = std::fs::read_dir(&dir)?.filter_map(Result::ok).any(|e| {
        e.path()
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("json"))
    });
    if !has_json {
        for p in builtin_presets() {
            std::fs::write(
                dir.join(file_name(&p.name)),
                serde_json::to_string_pretty(&p)?,
            )?;
        }
    }

    let mut presets = Vec::new();
    let mut warnings = Vec::new();
    for entry in std::fs::read_dir(&dir)?.filter_map(Result::ok) {
        let path = entry.path();
        if !path
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("json"))
        {
            continue;
        }
        let shown = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        match std::fs::read_to_string(&path) {
            Ok(text) => match preset_from_json(&text) {
                Ok(p) => {
                    if presets
                        .iter()
                        .any(|q: &Preset| q.name.eq_ignore_ascii_case(&p.name))
                    {
                        warnings.push(format!(
                            "{shown}: skipped, another preset is already named \"{}\"",
                            p.name
                        ));
                    } else {
                        presets.push(p);
                    }
                }
                Err(e) => warnings.push(format!("{shown}: skipped ({e})")),
            },
            Err(e) => warnings.push(format!("{shown}: could not read ({e})")),
        }
    }

    if presets.is_empty() {
        warnings.push("no valid presets found, using built-in Flat".into());
        presets.push(builtin_presets().remove(0));
    }
    presets.sort_by(|a, b| {
        let fa = !a.name.eq_ignore_ascii_case("flat");
        let fb = !b.name.eq_ignore_ascii_case("flat");
        fa.cmp(&fb)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok((presets, warnings))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_are_safe() {
        assert_eq!(file_name("Telephone (test)"), "telephone-test.json");
        assert_eq!(file_name("FPS Footsteps"), "fps-footsteps.json");
    }
}
