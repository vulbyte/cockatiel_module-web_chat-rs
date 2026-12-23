//! CSS theme + font discovery for the browser overlay.
//!
//! Themes are `.css` files under `web/themes/` (the slug is the filename stem);
//! files whose stem starts with `_` are templates and are not offered. Fonts are
//! read from `web/assets/fonts/fonts.json`. Both are read fresh each time so a
//! restart picks up new files; the runtime choice itself lives in the config.

use std::collections::BTreeSet;
use std::path::PathBuf;

use crate::config::WebChatConfig;

/// Resolve a web asset path relative to the process CWD when it exists there
/// (the normal `cargo run` case), else fall back to the crate source dir baked
/// in at compile time.
pub fn resolve_web_path(rel: &str) -> PathBuf {
    let rel_path = PathBuf::from(rel);
    if rel_path.is_dir() || rel_path.is_file() {
        return rel_path;
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel)
}

/// Validate a theme slug. Trims, drops a trailing `.css`, rejects empty names,
/// names longer than 64 chars, and anything outside `[A-Za-z0-9_-]`.
pub fn sanitize_theme(name: &str) -> Option<String> {
    let trimmed = name.trim();
    let stem = trimmed.strip_suffix(".css").unwrap_or(trimmed);
    if stem.is_empty() || stem.len() > 64 {
        return None;
    }
    if !stem
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return None;
    }
    Some(stem.to_string())
}

/// Discover available theme slugs, always including `"default"`.
pub fn list_themes() -> Vec<String> {
    let mut themes = BTreeSet::new();
    if let Ok(entries) = std::fs::read_dir(resolve_web_path("web/themes")) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("css") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if stem.starts_with('_') {
                continue;
            }
            if let Some(name) = sanitize_theme(stem) {
                themes.insert(name);
            }
        }
    }
    themes.insert("default".to_string());
    themes.into_iter().collect()
}

/// Discover font display labels from `web/assets/fonts/fonts.json`. Accepts
/// `{"fonts":[{"family":..,"label":..}]}` and `{"fonts":["Geist"]}`. Missing or
/// malformed files yield an empty list.
pub fn list_fonts() -> Vec<String> {
    let Ok(data) = std::fs::read_to_string(resolve_web_path("web/assets/fonts/fonts.json")) else {
        return Vec::new();
    };
    let Ok(root) = serde_json::from_str::<serde_json::Value>(&data) else {
        return Vec::new();
    };
    parse_fonts(&root)
}

fn parse_fonts(root: &serde_json::Value) -> Vec<String> {
    let mut fonts = BTreeSet::new();
    if let Some(arr) = root.get("fonts").and_then(|v| v.as_array()) {
        for item in arr {
            let (family, label) = if let Some(s) = item.as_str() {
                (s, "")
            } else {
                (
                    item.get("family").and_then(|v| v.as_str()).unwrap_or(""),
                    item.get("label").and_then(|v| v.as_str()).unwrap_or(""),
                )
            };
            let display = if !label.trim().is_empty() { label } else { family };
            let display = display.trim();
            if !display.is_empty() {
                fonts.insert(display.to_string());
            }
        }
    }
    fonts.into_iter().collect()
}

/// The live theme state shared between the WebSocket handler, the config
/// watcher and the initial `hello` frame.
#[derive(Debug, Clone)]
pub struct ThemeRuntime {
    pub theme: String,
    pub theme_mode: String,
    pub message_fade_enabled: bool,
    pub themes: Vec<String>,
    pub fonts: Vec<String>,
}

impl ThemeRuntime {
    /// Build the runtime from config: fall back to `"default"` if the configured
    /// theme is not a discovered member.
    pub fn load(config: &WebChatConfig) -> Self {
        let themes = list_themes();
        let theme = if themes.iter().any(|t| t == &config.theme) {
            config.theme.clone()
        } else {
            "default".to_string()
        };
        Self {
            theme,
            theme_mode: Self::normalize_mode(&config.theme_mode),
            message_fade_enabled: config.message_fade_enabled,
            themes,
            fonts: list_fonts(),
        }
    }

    /// Lowercase and clamp the mode to `light`/`dark` (anything else -> `dark`).
    pub fn normalize_mode(s: &str) -> String {
        match s.trim().to_ascii_lowercase().as_str() {
            "light" => "light".to_string(),
            _ => "dark".to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_accepts_simple_slugs_and_strips_css() {
        assert_eq!(sanitize_theme("neon-rust").as_deref(), Some("neon-rust"));
        assert_eq!(sanitize_theme("  dark_theme  ").as_deref(), Some("dark_theme"));
        assert_eq!(sanitize_theme("default.css").as_deref(), Some("default"));
    }

    #[test]
    fn sanitize_rejects_traversal_empty_and_garbage() {
        assert_eq!(sanitize_theme("../x"), None);
        assert_eq!(sanitize_theme(""), None);
        assert_eq!(sanitize_theme("   "), None);
        assert_eq!(sanitize_theme("a/b"), None);
        assert_eq!(sanitize_theme("bad name"), None);
        assert_eq!(sanitize_theme(&"x".repeat(65)), None);
    }

    #[test]
    fn theme_discovery_sorts_filters_and_keeps_default() {
        let themes = list_themes();
        assert!(themes.contains(&"default".to_string()));
        assert!(themes.iter().all(|t| !t.starts_with('_')), "templates excluded");
        let mut sorted = themes.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(themes, sorted);
    }

    #[test]
    fn fonts_json_parsing_covers_both_shapes() {
        let objects = serde_json::json!({
            "fonts": [
                {"family": "Geist", "label": "Geist"},
                {"family": "Inter", "label": ""},
            ]
        });
        assert_eq!(
            parse_fonts(&objects),
            vec!["Geist".to_string(), "Inter".to_string()]
        );
        let strings = serde_json::json!({ "fonts": ["Mono", "Geist"] });
        assert_eq!(
            parse_fonts(&strings),
            vec!["Geist".to_string(), "Mono".to_string()]
        );
        // Missing/bad input is empty.
        assert!(parse_fonts(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn mode_normalization_clamps_unknown_to_dark() {
        assert_eq!(ThemeRuntime::normalize_mode("LIGHT"), "light");
        assert_eq!(ThemeRuntime::normalize_mode(" light "), "light");
        assert_eq!(ThemeRuntime::normalize_mode("dark"), "dark");
        assert_eq!(ThemeRuntime::normalize_mode("sepia"), "dark");
        assert_eq!(ThemeRuntime::normalize_mode(""), "dark");
    }
}
