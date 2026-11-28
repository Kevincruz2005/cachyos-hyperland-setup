// SPDX-License-Identifier: MIT
use std::{
    collections::BTreeMap,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};
pub type Palette = BTreeMap<String, String>;
const DEFAULTS: [(&str, &str); 11] = [
    ("primary", "#dddddd"),
    ("on_primary", "#202020"),
    ("secondary", "#c6c6c6"),
    ("on_secondary", "#202020"),
    ("surface", "#202020"),
    ("on_surface", "#eeeeee"),
    ("surface_variant", "#303030"),
    ("on_surface_variant", "#bcbcbc"),
    ("outline", "#757575"),
    ("hover", "#363636"),
    ("on_hover", "#eeeeee"),
];
pub fn path() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config")
        })
        .join("noctalia/palette.json")
}
pub fn load(path: &Path) -> Palette {
    let default: Palette = DEFAULTS
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let attempt = (|| -> Option<Palette> {
        let mut text = String::new();
        File::open(path)
            .ok()?
            .take(8193)
            .read_to_string(&mut text)
            .ok()?;
        if text.len() > 8192 {
            return None;
        }
        let values: Palette = serde_json::from_str(&text).ok()?;
        for (key, _) in DEFAULTS {
            let v = values.get(key)?;
            if v.len() != 7
                || !v.starts_with('#')
                || !v.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit)
            {
                return None;
            }
        }
        Some(
            default
                .keys()
                .map(|k| (k.clone(), values[k].clone()))
                .collect(),
        )
    })();
    attempt.unwrap_or(default)
}
pub fn rgb(p: &Palette, key: &str) -> (f64, f64, f64) {
    let s = &p[key];
    let part = |i| u8::from_str_radix(&s[i..i + 2], 16).unwrap_or(0) as f64 / 255.;
    (part(1), part(3), part(5))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_neutral() {
        assert_eq!(
            load(Path::new("/nonexistent-palette-fixture"))["primary"],
            "#dddddd"
        )
    }
    #[test]
    fn safe_reload_and_validation() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("palette.json");
        let mut p = load(&f);
        p.insert("primary".into(), "#abcdef".into());
        std::fs::write(&f, serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(load(&f)["primary"], "#abcdef");
        p.insert("primary".into(), "#bad;css".into());
        std::fs::write(&f, serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(load(&f)["primary"], "#dddddd");
        std::fs::write(&f, "x".repeat(8193)).unwrap();
        assert_eq!(load(&f)["primary"], "#dddddd")
    }
}
