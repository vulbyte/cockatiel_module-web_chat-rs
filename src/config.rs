use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

const MODULE_CONFIG_FILE: &str = "config.json";

/// Runtime config for the web-chat bridge. `ip`/`port` are the LOCAL WebSocket
/// listener that browser overlays connect to; everything else shapes the
/// frames relayed to them and the engine reconnect behavior.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebChatConfig {
    // Local WebSocket listener (browsers connect here).
    #[serde(default = "default_ip")]
    pub ip: String,
    #[serde(default = "default_port")]
    pub port: u16,
    // History ring-buffer cap (also reported to the browser in the hello frame).
    #[serde(default = "default_max_buffered")]
    pub max_buffered: usize,
    // Channel filtering (same syntax as term-chat).
    #[serde(default)]
    pub channel_allowlist: Vec<String>,
    #[serde(default)]
    pub channel_denylist: Vec<String>,
    // Emoji token replacement.
    #[serde(default = "default_true")]
    pub emoji_enabled: bool,
    #[serde(default = "default_emoji_map_path")]
    pub emoji_map_path: String,
    // Embedded images. `image_enabled` is the master toggle (on by default);
    // when off, image URLs are left inline in the message. When on, the
    // optional `image_min_rank` gates embedding to users at or above that rank
    // (default 0.5 = silver, `None` = no rank requirement). `image_max_bytes` is a
    // disk-byte cap (the one field legitimately 64-bit per the project's
    // 32-bit convention).
    #[serde(default = "default_image_enabled")]
    pub image_enabled: bool,
    #[serde(default = "default_image_min_rank")]
    pub image_min_rank: Option<f32>,
    #[serde(default = "default_image_map_path")]
    pub image_map_path: String,
    #[serde(default = "default_image_max_bytes")]
    pub image_max_bytes: u64,
    #[serde(default = "default_image_max_dimension")]
    pub image_max_dimension: u32,
    #[serde(default = "default_image_filter")]
    pub image_filter: String,
    #[serde(default = "default_image_max_width")]
    pub image_max_width: u32,
    #[serde(default = "default_image_max_height")]
    pub image_max_height: u32,
    #[serde(default)]
    pub image_monochrome: bool,
    #[serde(default)]
    pub image_ascii: bool,
    // Avatar asset pipeline: download avatars once, cache on disk, serve from a
    // local HTTP listener (see assets.rs). The OBS overlay loads these stable
    // local URLs instead of hotlinking the platform CDN.
    #[serde(default = "default_avatar_server_port")]
    pub avatar_server_port: u16,
    #[serde(default = "default_avatar_cache_dir")]
    pub avatar_cache_dir: String,
    #[serde(default = "default_avatar_ttl_hours")]
    pub avatar_ttl_hours: u32,
    #[serde(default = "default_avatar_max_bytes")]
    pub avatar_max_bytes: u64,
    // Display toggles — forwarded to the browser in the hello frame; the
    // browser decides what to render, the bridge always relays every field.
    #[serde(default = "default_true")]
    pub show_username: bool,
    #[serde(default)]
    pub show_platform_name: bool,
    #[serde(default)]
    pub show_platform_icon: bool,
    #[serde(default = "default_true")]
    pub show_rank: bool,
    #[serde(default = "default_true")]
    pub show_rank_color: bool,
    #[serde(default = "default_true")]
    pub show_score: bool,
    #[serde(default = "default_true")]
    pub show_role_badges: bool,
    #[serde(default = "default_true")]
    pub show_color: bool,
    #[serde(default = "default_true")]
    pub show_status_color: bool,
    /// Abbreviate large score/merit numbers (170490 -> 170.5k).
    #[serde(default = "default_true")]
    pub abbreviate_numbers: bool,
    // Message motion: intro/outro on the chat-message root, idle on the
    // message-container, plus a global override (e.g. for a calm overlay).
    #[serde(default = "default_message_anim_intro")]
    pub message_anim_intro: String,
    #[serde(default = "default_message_anim_outro")]
    pub message_anim_outro: String,
    #[serde(default = "default_message_anim_intro_ms")]
    pub message_anim_intro_ms: u32,
    #[serde(default = "default_message_anim_outro_ms")]
    pub message_anim_outro_ms: u32,
    #[serde(default = "default_message_anim_settle_ms")]
    pub message_anim_settle_ms: u32,
    #[serde(default)]
    pub message_anim_override: bool,
    #[serde(default = "default_message_anim_override_type")]
    pub message_anim_override_type: String,
    /// How often the overlay polls the engine for per-user styling.
    #[serde(default = "default_user_refresh_secs")]
    pub user_refresh_secs: u32,
    // TTS audio playback: content-generating modules attach audio to the
    // post-process message; the bridge forwards it to the browser overlay,
    // which plays it so OBS browser-source audio capture picks it up.
    /// Whether the bridge forwards rendered TTS audio clips to the overlay.
    #[serde(default = "default_play_audio")]
    pub play_audio: bool,
    /// Hard cap on a clip's playback length (seconds); longer clips are skipped.
    #[serde(default = "default_max_audio_seconds")]
    pub max_audio_seconds: f32,
    /// Playback volume (0.0–1.0).
    #[serde(default = "default_audio_volume")]
    pub audio_volume: f32,
    // Engine reconnect backoff.
    #[serde(default = "default_reconnect_base_secs")]
    pub reconnect_base_secs: u32,
    #[serde(default = "default_reconnect_max_secs")]
    pub reconnect_max_secs: u32,
    // OAuth login (operator sign-in for send/mod actions).
    /// Loopback port for the OAuth redirect listener. Give each module a
    /// distinct port and register the matching redirect URI in the platform
    /// console.
    #[serde(default = "default_oauth_redirect_port")]
    pub oauth_redirect_port: u16,
    /// How many loopback redirect connections the OAuth listener accepts.
    #[serde(default = "default_oauth_listener_attempts")]
    pub oauth_listener_attempts: u32,
    /// HTTP timeout for login API calls (seconds).
    #[serde(default = "default_login_http_timeout_secs")]
    pub login_http_timeout_secs: u32,
    /// YouTube OAuth (optional; needed for the Google login flow).
    #[serde(default)]
    pub google_oauth_client_id: String,
    #[serde(default)]
    pub google_oauth_client_secret: String,
    // CSS theming. `theme` is a slug = filename stem in `web/themes/`,
    // `theme_mode` is `dark`/`light`, and `font_scale` is clamped to
    // `0.5..=3.0` where it is applied.
    #[serde(default = "default_theme")]
    pub theme: String,
    #[serde(default = "default_theme_mode")]
    pub theme_mode: String,
    #[serde(default = "default_font_scale")]
    pub font_scale: f32,
    // Aged-message fade: when enabled, messages older than
    // `message_fade_after_secs` fade out (theme-styled) and are removed.
    #[serde(default)]
    pub message_fade_enabled: bool,
    #[serde(default = "default_message_fade_after_secs")]
    pub message_fade_after_secs: u32,
}

fn default_true() -> bool {
    true
}

fn default_ip() -> String {
    "127.0.0.1".to_string()
}

fn default_port() -> u16 {
    9735
}

fn default_max_buffered() -> usize {
    200
}

fn default_emoji_map_path() -> String {
    "emoji_map.json".to_string()
}

fn default_image_enabled() -> bool {
    true
}

fn default_image_min_rank() -> Option<f32> {
    // Silver (0.5) gate for media embedding; None removes the rank requirement.
    Some(0.5)
}

fn default_image_map_path() -> String {
    "image_map.json".to_string()
}

fn default_image_max_bytes() -> u64 {
    20 * 1024 * 1024
}

fn default_avatar_server_port() -> u16 {
    9740
}

fn default_avatar_cache_dir() -> String {
    "avatar_cache".to_string()
}

fn default_avatar_ttl_hours() -> u32 {
    24
}

fn default_avatar_max_bytes() -> u64 {
    2 * 1024 * 1024
}

fn default_image_max_dimension() -> u32 {
    256
}

fn default_image_filter() -> String {
    "none".to_string()
}

fn default_image_max_width() -> u32 {
    64
}

fn default_image_max_height() -> u32 {
    64
}

fn default_message_anim_intro() -> String {
    "fade".to_string()
}

fn default_message_anim_outro() -> String {
    "fade".to_string()
}

fn default_message_anim_intro_ms() -> u32 {
    220
}

fn default_message_anim_outro_ms() -> u32 {
    220
}

fn default_message_anim_settle_ms() -> u32 {
    0
}

fn default_message_anim_override_type() -> String {
    "drift".to_string()
}

fn default_user_refresh_secs() -> u32 {
    10
}

fn default_play_audio() -> bool {
    true
}

fn default_max_audio_seconds() -> f32 {
    15.0
}

fn default_audio_volume() -> f32 {
    0.4
}

fn default_reconnect_base_secs() -> u32 {
    1
}

fn default_reconnect_max_secs() -> u32 {
    30
}

fn default_oauth_redirect_port() -> u16 {
    3000
}

fn default_oauth_listener_attempts() -> u32 {
    10
}

fn default_login_http_timeout_secs() -> u32 {
    20
}

fn default_theme() -> String {
    "default".to_string()
}

fn default_theme_mode() -> String {
    "dark".to_string()
}

fn default_font_scale() -> f32 {
    1.0
}

fn default_message_fade_after_secs() -> u32 {
    300
}

impl Default for WebChatConfig {
    fn default() -> Self {
        Self {
            ip: default_ip(),
            port: default_port(),
            max_buffered: default_max_buffered(),
            channel_allowlist: Vec::new(),
            channel_denylist: Vec::new(),
            emoji_enabled: true,
            emoji_map_path: default_emoji_map_path(),
            image_enabled: default_image_enabled(),
            image_min_rank: default_image_min_rank(),
            image_map_path: default_image_map_path(),
            image_max_bytes: default_image_max_bytes(),
            image_max_dimension: default_image_max_dimension(),
            image_filter: default_image_filter(),
            image_max_width: default_image_max_width(),
            image_max_height: default_image_max_height(),
            image_monochrome: false,
            image_ascii: false,
            avatar_server_port: default_avatar_server_port(),
            avatar_cache_dir: default_avatar_cache_dir(),
            avatar_ttl_hours: default_avatar_ttl_hours(),
            avatar_max_bytes: default_avatar_max_bytes(),
            show_username: true,
            show_platform_name: false,
            show_platform_icon: false,
            show_rank: true,
            show_rank_color: true,
            show_score: true,
            show_role_badges: true,
            show_color: true,
            show_status_color: true,
            abbreviate_numbers: true,
            message_anim_intro: default_message_anim_intro(),
            message_anim_outro: default_message_anim_outro(),
            message_anim_intro_ms: default_message_anim_intro_ms(),
            message_anim_outro_ms: default_message_anim_outro_ms(),
            message_anim_settle_ms: default_message_anim_settle_ms(),
            message_anim_override: false,
            message_anim_override_type: default_message_anim_override_type(),
            user_refresh_secs: default_user_refresh_secs(),
            play_audio: default_play_audio(),
            max_audio_seconds: default_max_audio_seconds(),
            audio_volume: default_audio_volume(),
            reconnect_base_secs: default_reconnect_base_secs(),
            reconnect_max_secs: default_reconnect_max_secs(),
            oauth_redirect_port: default_oauth_redirect_port(),
            oauth_listener_attempts: default_oauth_listener_attempts(),
            login_http_timeout_secs: default_login_http_timeout_secs(),
            google_oauth_client_id: String::new(),
            google_oauth_client_secret: String::new(),
            theme: default_theme(),
            theme_mode: default_theme_mode(),
            font_scale: default_font_scale(),
            message_fade_enabled: false,
            message_fade_after_secs: default_message_fade_after_secs(),
        }
    }
}

impl WebChatConfig {
    pub fn load_or_default() -> Self {
        let base = "web_chat_config.json";
        cockatiel_client::devcfg::reset_if_dev(base);
        let path = cockatiel_client::devcfg::resolve(base);
        let mut cfg = Self::load_or_default_from(&path);
        Self::apply_module_specific_at(&mut cfg, Path::new(MODULE_CONFIG_FILE));
        if let Ok(pretty) = serde_json::to_string_pretty(&cfg) {
            cockatiel_client::devcfg::ensure_factory_default(base, &pretty);
        }
        cfg
    }

    /// Overlay score/rank management settings from the module's own
    /// `config.json` (`module_specific`), backfilling missing keys with the
    /// current values so they are editable in the TUI config editor. Keeps the
    /// legacy values in `web_chat_config.json` as the fallback when config.json
    /// is absent or the keys are not present yet.
    pub fn apply_module_specific_at(cfg: &mut Self, path: &Path) {
        let Ok(data) = fs::read_to_string(path) else {
            return;
        };
        let Ok(mut root) = serde_json::from_str::<serde_json::Value>(&data) else {
            return;
        };
        let Some(obj) = root.as_object_mut() else {
            return;
        };
        let Some(ms) = obj
            .entry("module_specific".to_string())
            .or_insert_with(|| serde_json::json!({}))
            .as_object_mut()
        else {
            return;
        };
        let mut changed = false;

        match ms.get("image_min_rank") {
            Some(serde_json::Value::Null) => cfg.image_min_rank = None,
            Some(v) => {
                if let Some(r) = v
                    .as_f64()
                    .map(|f| f as f32)
                    .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f32>().ok()))
                {
                    cfg.image_min_rank = Some(r.clamp(0.0, 1.0));
                }
            }
            None => {
                ms.insert(
                    "image_min_rank".to_string(),
                    match cfg.image_min_rank {
                        Some(r) => serde_json::json!(
                            ((r as f64) * 10000.0).round() / 10000.0
                        ),
                        None => serde_json::Value::Null,
                    },
                );
                changed = true;
            }
        }
        match ms.get("image_enabled") {
            Some(v) => {
                if let Some(b) = v.as_bool() {
                    cfg.image_enabled = b;
                }
            }
            None => {
                ms.insert(
                    "image_enabled".to_string(),
                    serde_json::json!(cfg.image_enabled),
                );
                changed = true;
            }
        }
        if changed {
            if let Ok(pretty) = serde_json::to_string_pretty(&root) {
                let _ = fs::write(path, pretty);
            }
        }
    }

    /// Load config, backfilling any missing keys with their defaults and
    /// writing them back so every setting always exists on disk.
    pub fn load_or_default_from<P: AsRef<Path>>(path: P) -> Self {
        let path = path.as_ref();
        if let Ok(data) = fs::read_to_string(path) {
            if let Ok(mut cfg) = serde_json::from_str::<Self>(&data) {
                if let Ok(mut root) = serde_json::from_str::<serde_json::Value>(&data) {
                    let mut changed = false;
                    if let Some(obj) = root.as_object_mut() {
                        // Legacy configs from before the `image_enabled` master
                        // toggle used `images_mode` ("all" | "none"). Migrate it
                        // once and drop the dead key so saved configs keep the
                        // same image behaviour across the upgrade.
                        if let Some(mode) = obj.remove("images_mode") {
                            let enabled = mode
                                .as_str()
                                .map(|m| m.eq_ignore_ascii_case("all"))
                                .unwrap_or(false);
                            obj.insert("image_enabled".to_string(), serde_json::json!(enabled));
                            changed = true;
                        }
                        let defaults = serde_json::json!({
                            "ip": default_ip(),
                            "port": default_port(),
                            "max_buffered": default_max_buffered(),
                            "channel_allowlist": [],
                            "channel_denylist": [],
                            "emoji_enabled": true,
                            "emoji_map_path": default_emoji_map_path(),
                            "image_enabled": default_image_enabled(),
                            "image_min_rank": 0.5,
                            "image_map_path": default_image_map_path(),
                            "image_max_bytes": default_image_max_bytes(),
                            "image_max_dimension": default_image_max_dimension(),
                            "image_filter": default_image_filter(),
                            "image_max_width": default_image_max_width(),
                            "image_max_height": default_image_max_height(),
                            "image_monochrome": false,
                            "image_ascii": false,
                            "show_username": true,
                            "show_platform_name": false,
                            "show_platform_icon": false,
                            "show_rank": true,
                            "show_rank_color": true,
                            "show_score": true,
                            "show_role_badges": true,
                            "show_color": true,
                            "show_status_color": true,
                            "abbreviate_numbers": true,
                            "message_anim_intro": default_message_anim_intro(),
                            "message_anim_outro": default_message_anim_outro(),
                            "message_anim_intro_ms": default_message_anim_intro_ms(),
                            "message_anim_outro_ms": default_message_anim_outro_ms(),
                            "message_anim_settle_ms": default_message_anim_settle_ms(),
                            "message_anim_override": false,
                            "message_anim_override_type": default_message_anim_override_type(),
                            "user_refresh_secs": default_user_refresh_secs(),
                            "play_audio": default_play_audio(),
                            "max_audio_seconds": default_max_audio_seconds(),
                            "audio_volume": default_audio_volume(),
                            "reconnect_base_secs": default_reconnect_base_secs(),
                            "reconnect_max_secs": default_reconnect_max_secs(),
                            "oauth_redirect_port": default_oauth_redirect_port(),
                            "oauth_listener_attempts": default_oauth_listener_attempts(),
                            "login_http_timeout_secs": default_login_http_timeout_secs(),
                            "google_oauth_client_id": "",
                            "google_oauth_client_secret": "",
                            "theme": default_theme(),
                            "theme_mode": default_theme_mode(),
                            "font_scale": default_font_scale(),
                            "message_fade_enabled": false,
                            "message_fade_after_secs": default_message_fade_after_secs(),
                        });
                        if let Some(d) = defaults.as_object() {
                            for (key, value) in d {
                                if !obj.contains_key(key) {
                                    obj.insert(key.clone(), value.clone());
                                    changed = true;
                                }
                            }
                        }
                    }
                    if changed {
                        let _ = fs::write(path, serde_json::to_string_pretty(&root).unwrap());
                        if let Ok(updated) = serde_json::from_value::<Self>(root) {
                            cfg = updated;
                        }
                    }
                }
                return cfg;
            }
        }
        let cfg = Self::default();
        let _ = fs::write(path, serde_json::to_string_pretty(&cfg).unwrap());
        cfg
    }

    /// Whether a user at `rank_value` may embed images. The master toggle must
    /// be on; when `image_min_rank` is set the user must meet it, otherwise any
    /// enabled user qualifies. Numbers gate, never the display name.
    pub fn image_allowed(&self, rank_value: f32) -> bool {
        self.image_enabled
            && self
                .image_min_rank
                .map(|min| rank_value >= min)
                .unwrap_or(true)
    }

    /// Whether a message from `platform`/`channel_id` may be relayed. Allowlist
    /// empty = allow all; denylist always wins.
    pub fn channel_allowed(&self, platform: &str, channel_id: &str) -> bool {
        fn matches(pattern: &str, platform: &str, channel_id: &str) -> bool {
            let p = pattern.trim();
            if p.is_empty() {
                return false;
            }
            if p == "*" {
                return true;
            }
            if let Some((pp, cc)) = p.split_once(':') {
                let platform_ok = pp == "*" || pp.eq_ignore_ascii_case(platform);
                let channel_ok = cc == "*" || cc.eq_ignore_ascii_case(channel_id);
                platform_ok && channel_ok
            } else {
                p.eq_ignore_ascii_case(platform)
            }
        }
        if self
            .channel_denylist
            .iter()
            .any(|p| matches(p, platform, channel_id))
        {
            return false;
        }
        self.channel_allowlist.is_empty()
            || self
                .channel_allowlist
                .iter()
                .any(|p| matches(p, platform, channel_id))
    }
}

/// The runtime config path used by the bridge (dev-aware via `devcfg`).
pub fn config_path() -> std::path::PathBuf {
    cockatiel_client::devcfg::resolve("web_chat_config.json")
}

/// Persist a live theme choice back to the config file without touching any
/// other keys. Read errors fall back to an empty object; write errors are
/// logged, never fatal.
pub fn persist_theme_choice(theme: &str, mode: &str) {
    let path = config_path();
    let mut root = fs::read_to_string(&path)
        .ok()
        .and_then(|data| serde_json::from_str::<serde_json::Value>(&data).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    set_theme_keys(&mut root, theme, mode);
    if let Ok(pretty) = serde_json::to_string_pretty(&root) {
        if let Err(e) = fs::write(&path, pretty) {
            tracing::warn!("[theme] failed to persist config: {e}");
        }
    }
}

/// Pure mutation used by [`persist_theme_choice`] and its test.
fn set_theme_keys(root: &mut serde_json::Value, theme: &str, mode: &str) {
    if let Some(obj) = root.as_object_mut() {
        obj.insert("theme".to_string(), serde_json::json!(theme));
        obj.insert("theme_mode".to_string(), serde_json::json!(mode));
    }
}

/// Persist the live aged-message fade toggle back to the config file.
pub fn persist_message_fade(enabled: bool) {
    let path = config_path();
    let mut root = fs::read_to_string(&path)
        .ok()
        .and_then(|data| serde_json::from_str::<serde_json::Value>(&data).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    set_message_fade_key(&mut root, enabled);
    if let Ok(pretty) = serde_json::to_string_pretty(&root) {
        if let Err(e) = fs::write(&path, pretty) {
            tracing::warn!("[theme] failed to persist config: {e}");
        }
    }
}

/// Pure mutation used by [`persist_message_fade`] and its test.
fn set_message_fade_key(root: &mut serde_json::Value, enabled: bool) {
    if let Some(obj) = root.as_object_mut() {
        obj.insert("message_fade_enabled".to_string(), serde_json::json!(enabled));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_as_documented() {
        let cfg = WebChatConfig::default();
        assert_eq!(cfg.ip, "127.0.0.1");
        assert_eq!(cfg.port, 9735);
        assert_eq!(cfg.max_buffered, 200);
        assert!(cfg.emoji_enabled);
        assert_eq!(cfg.emoji_map_path, "emoji_map.json");
        assert!(cfg.image_enabled);
        assert_eq!(cfg.image_min_rank, Some(0.5));
        assert_eq!(cfg.image_map_path, "image_map.json");
        assert_eq!(cfg.image_max_bytes, 20971520);
        assert_eq!(cfg.image_max_dimension, 256);
        assert_eq!(cfg.image_filter, "none");
        assert_eq!(cfg.image_max_width, 64);
        assert_eq!(cfg.image_max_height, 64);
        assert!(!cfg.image_monochrome);
        assert!(!cfg.image_ascii);
        assert!(cfg.show_username);
        assert!(!cfg.show_platform_name);
        assert!(!cfg.show_platform_icon);
        assert!(cfg.show_rank);
        assert!(cfg.show_rank_color);
        assert!(cfg.show_score);
        assert!(cfg.show_role_badges);
        assert!(cfg.show_color);
        assert!(cfg.show_status_color);
        assert!(cfg.abbreviate_numbers);
        assert_eq!(cfg.message_anim_intro, "fade");
        assert_eq!(cfg.message_anim_outro, "fade");
        assert_eq!(cfg.message_anim_intro_ms, 220);
        assert_eq!(cfg.message_anim_outro_ms, 220);
        assert_eq!(cfg.message_anim_settle_ms, 0);
        assert!(!cfg.message_anim_override);
        assert_eq!(cfg.message_anim_override_type, "drift");
        assert_eq!(cfg.user_refresh_secs, 10);
        assert!(cfg.play_audio);
        assert_eq!(cfg.max_audio_seconds, 15.0);
        assert_eq!(cfg.audio_volume, 0.4);
        assert_eq!(cfg.reconnect_base_secs, 1);
        assert_eq!(cfg.reconnect_max_secs, 30);
        assert_eq!(cfg.oauth_redirect_port, 3000);
        assert_eq!(cfg.oauth_listener_attempts, 10);
        assert_eq!(cfg.login_http_timeout_secs, 20);
        assert_eq!(cfg.google_oauth_client_id, "");
        assert_eq!(cfg.google_oauth_client_secret, "");
        assert_eq!(cfg.theme, "default");
        assert_eq!(cfg.theme_mode, "dark");
        assert_eq!(cfg.font_scale, 1.0);
        assert!(!cfg.message_fade_enabled);
        assert_eq!(cfg.message_fade_after_secs, 300);
        assert!(cfg.channel_allowlist.is_empty());
        assert!(cfg.channel_denylist.is_empty());
    }

    #[test]
    fn minimal_config_backfills_missing_keys() {
        let dir = tempdir();
        let path = dir.join("cfg.json");
        fs::write(&path, r#"{ "ip": "0.0.0.0" }"#).unwrap();
        let cfg = WebChatConfig::load_or_default_from(&path);
        // Present key is preserved, missing keys take defaults.
        assert_eq!(cfg.ip, "0.0.0.0");
        assert_eq!(cfg.port, 9735);
        assert!(cfg.show_rank);
        assert_eq!(cfg.reconnect_max_secs, 30);
        // The missing keys were written back.
        let written = fs::read_to_string(&path).unwrap();
        let json: serde_json::Value = serde_json::from_str(&written).unwrap();
        assert_eq!(json["port"], 9735);
        assert_eq!(json["show_rank"], true);
        assert_eq!(json["image_enabled"], true);
        assert_eq!(json["image_min_rank"], 0.5);
        assert_eq!(json["image_max_bytes"], 20971520);
        assert_eq!(json["show_platform_name"], false);
        assert_eq!(json["message_anim_settle_ms"], 0);
        assert_eq!(json["user_refresh_secs"], 10);
        assert_eq!(json["theme"], "default");
        assert_eq!(json["theme_mode"], "dark");
        assert_eq!(json["font_scale"], 1.0);
        assert_eq!(json["message_fade_enabled"], false);
        assert_eq!(json["message_fade_after_secs"], 300);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn legacy_images_mode_migrates_to_image_enabled() {
        let dir = tempdir();
        let path = dir.join("cfg.json");
        fs::write(
            &path,
            r#"{ "images_mode": "all", "image_enabled": false, "image_min_rank": 0.0 }"#,
        )
        .unwrap();
        let cfg = WebChatConfig::load_or_default_from(&path);
        assert!(cfg.image_enabled);
        assert_eq!(cfg.image_min_rank, Some(0.0));
        let json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert!(json.get("images_mode").is_none());
        assert_eq!(json["image_enabled"], true);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn missing_file_creates_default_config() {
        let dir = tempdir();
        let path = dir.join("nonexistent.json");
        let cfg = WebChatConfig::load_or_default_from(&path);
        assert_eq!(cfg.port, 9735);
        assert!(path.exists());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn channel_filter_allows_all_by_default_and_honors_allow_and_deny() {
        let mut cfg = WebChatConfig::default();
        assert!(cfg.channel_allowed("discord", "123"));
        cfg.channel_allowlist = vec!["discord:123".into(), "twitch:*".into()];
        assert!(cfg.channel_allowed("discord", "123"));
        assert!(!cfg.channel_allowed("discord", "999"));
        assert!(cfg.channel_allowed("twitch", "vulbyte"));
        assert!(!cfg.channel_allowed("youtube", "live-chat"));
        cfg.channel_denylist = vec!["twitch:vulbyte".into()];
        assert!(!cfg.channel_allowed("twitch", "vulbyte"));
        assert!(!cfg.channel_allowed("twitch", "VULBYTE"));
        cfg.channel_allowlist.clear();
        cfg.channel_denylist = vec!["*".into()];
        assert!(!cfg.channel_allowed("kick", "anything"));
    }

    #[test]
    fn image_allowed_requires_toggle_and_rank_gate() {
        let mut cfg = WebChatConfig::default();
        // On by default with a 0.5 (silver) rank gate.
        assert!(!cfg.image_allowed(0.49));
        assert!(cfg.image_allowed(0.5));
        assert!(cfg.image_allowed(1.0));
        // Master toggle off: nobody embeds, regardless of rank.
        cfg.image_enabled = false;
        assert!(!cfg.image_allowed(1.0));
        cfg.image_enabled = true;
        // Explicit None removes the rank requirement: everyone embeds.
        cfg.image_min_rank = None;
        assert!(cfg.image_allowed(0.0));
        assert!(cfg.image_allowed(1.0));
        // A custom rank gate: only users at or above it embed.
        cfg.image_min_rank = Some(0.5);
        assert!(!cfg.image_allowed(0.49));
        assert!(cfg.image_allowed(0.5));
        assert!(cfg.image_allowed(0.8));
    }

    #[test]
    fn set_theme_keys_updates_only_theme_fields() {
        let mut root = serde_json::json!({ "ip": "0.0.0.0", "theme": "old" });
        set_theme_keys(&mut root, "neon-rust", "light");
        assert_eq!(root["ip"], "0.0.0.0");
        assert_eq!(root["theme"], "neon-rust");
        assert_eq!(root["theme_mode"], "light");
        // A non-object root is left untouched (no panic).
        let mut not_obj = serde_json::json!(42);
        set_theme_keys(&mut not_obj, "x", "dark");
        assert_eq!(not_obj, serde_json::json!(42));
    }

    #[test]
    fn set_message_fade_key_updates_only_that_field() {
        let mut root = serde_json::json!({ "theme": "cardstock", "message_fade_enabled": false });
        set_message_fade_key(&mut root, true);
        assert_eq!(root["theme"], "cardstock");
        assert_eq!(root["message_fade_enabled"], true);
        let mut not_obj = serde_json::json!("nope");
        set_message_fade_key(&mut not_obj, true);
        assert_eq!(not_obj, serde_json::json!("nope"));
    }

    #[test]
    fn module_specific_rank_config_overrides_and_backfills() {
        let dir = tempdir();
        let path = dir.join("config.json");
        fs::write(&path, r#"{"ip":"127.0.0.1","module_specific":{"image_min_rank":0.25}}"#).unwrap();
        let mut cfg = WebChatConfig::default();
        WebChatConfig::apply_module_specific_at(&mut cfg, &path);
        assert_eq!(cfg.image_min_rank, Some(0.25));
        let written: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written["module_specific"]["image_min_rank"], 0.25);
        assert_eq!(written["module_specific"]["image_enabled"], true);

        // null removes the rank gate; missing keys get backfilled.
        fs::write(&path, r#"{"module_specific":{"image_min_rank":null}}"#).unwrap();
        let mut cfg = WebChatConfig::default();
        WebChatConfig::apply_module_specific_at(&mut cfg, &path);
        assert_eq!(cfg.image_min_rank, None);

        fs::write(&path, r#"{"module_specific":{}}"#).unwrap();
        let mut cfg = WebChatConfig::default();
        WebChatConfig::apply_module_specific_at(&mut cfg, &path);
        let written: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written["module_specific"]["image_min_rank"], 0.5);
        fs::remove_dir_all(&dir).ok();
    }

    // Minimal temp-dir helper so the config tests never touch the repo's own
    // config file.
    fn tempdir() -> std::path::PathBuf {        let dir = std::env::temp_dir().join(format!(
            "web_chat_rs_test_{}_{}",
            std::process::id(),
            uuid::Uuid::now_v7()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }
}
