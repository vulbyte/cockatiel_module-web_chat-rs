//! Wire-frame construction: protobuf `MessagePostProcess` -> browser JSON.
//!
//! This module is the single source of truth for the bridge->browser schema.
//! Every frame is a `serde_json::Value` with a `"type"` discriminator:
//! `"hello"` (config), `"message"` (a relayed chat message), `"audio"` (a live
//! TTS clip for the overlay to play), and `"status"` (engine connection state).

use std::collections::HashMap;
use std::fs;

use cockatiel_client::proto::*;
use regex::Regex;

use crate::config::WebChatConfig;
use crate::themes::ThemeRuntime;

/// Epoch milliseconds now (u64).
pub fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Round an f32 for clean JSON display (the browser shows values, and a raw
/// f32-as-f64 conversion prints `0.6000000238418579` instead of `0.6`).
fn round_display(v: f32) -> f64 {
    ((v as f64) * 10000.0).round() / 10000.0
}

// ── Emoji token replacement ──────────────────────────────────────────

/// Load an emoji map from a JSON file: `{ "token": "replacement", ... }`.
pub fn load_emoji_map(path: &str) -> HashMap<String, String> {
    fs::read_to_string(path)
        .ok()
        .and_then(|data| serde_json::from_str(&data).ok())
        .unwrap_or_default()
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Replace a standalone occurrence of `key` (surrounded by non-word bytes or
/// string bounds) with `val`, mirroring a `\bkey\b` word-boundary regex.
fn replace_standalone(text: &str, key: &str, val: &str) -> String {
    if key.is_empty() {
        return text.to_string();
    }
    let bytes = text.as_bytes();
    let key_bytes = key.as_bytes();
    let first_word = is_word_byte(key_bytes[0]);
    let last_word = is_word_byte(key_bytes[key_bytes.len() - 1]);

    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(key_bytes) {
            let end = i + key_bytes.len();
            // Emulate the two word boundaries of `\bkey\b`.
            let before = if i == 0 { 0 } else { bytes[i - 1] };
            let after = if end >= bytes.len() { 0 } else { bytes[end] };
            let start_boundary = is_word_byte(before) != first_word;
            let end_boundary = last_word != is_word_byte(after);
            if start_boundary && end_boundary {
                out.push_str(val);
                i = end;
                continue;
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Replace `:token:` and standalone `token` occurrences with their mapped value.
pub fn apply_emoji(map: &HashMap<String, String>, text: &str) -> String {
    let mut out = text.to_string();
    // Pass 1: colon-wrapped tokens (`:token:`).
    for (key, val) in map {
        let colon = format!(":{}:", key);
        out = out.replace(&colon, val);
    }
    // Pass 2: standalone-word tokens.
    for (key, val) in map {
        out = replace_standalone(&out, key, val);
    }
    out
}

// ── Donation resolution ──────────────────────────────────────────────

#[derive(serde::Deserialize)]
struct RawDonationEnvelope {
    donation: Option<RawDonation>,
}

#[derive(serde::Deserialize)]
struct RawDonation {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    display: String,
}

/// Parse `{"donation":{"kind":...,"display":...}}` from raw bytes.
fn parse_raw_donation(raw: &[u8]) -> Option<(String, String)> {
    let envelope: RawDonationEnvelope = serde_json::from_slice(raw).ok()?;
    let donation = envelope.donation?;
    Some((donation.kind, donation.display))
}

/// Resolve the donation object. The css map is authoritative when it carries an
/// `is_donation` key; otherwise fall back to the adapter's raw JSON, and then
/// to an all-empty object.
fn donation_json(css: Option<&HashMap<String, String>>, raw_data: Option<&[u8]>) -> serde_json::Value {
    let get = |key: &str| css.and_then(|m| m.get(key)).cloned().unwrap_or_default();

    if let Some(m) = css {
        if m.contains_key("is_donation") {
            let is_donation = m
                .get("is_donation")
                .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                .unwrap_or(false);
            return serde_json::json!({
                "is_donation": is_donation,
                "kind": get("donation_kind"),
                "amount": get("donation_amount"),
                "currency": get("donation_currency"),
            });
        }
    }

    if let Some((kind, amount)) = raw_data.and_then(parse_raw_donation) {
        return serde_json::json!({
            "is_donation": true,
            "kind": kind,
            "amount": amount,
            "currency": "",
        });
    }

    serde_json::json!({
        "is_donation": false,
        "kind": "",
        "amount": "",
        "currency": "",
    })
}

/// Parse a `badge_shelf` CSS value defensively. The engine exposes it as a JSON
/// string, but accept an already-array value too; anything else defaults to `[]`.
fn parse_badge_shelf(raw: Option<&serde_json::Value>) -> serde_json::Value {
    match raw {
        Some(serde_json::Value::Array(arr)) => serde_json::Value::Array(arr.clone()),
        Some(serde_json::Value::String(s)) => match serde_json::from_str::<serde_json::Value>(s) {
            Ok(serde_json::Value::Array(arr)) => serde_json::Value::Array(arr),
            _ => serde_json::json!([]),
        },
        _ => serde_json::json!([]),
    }
}

// ── Frame construction ───────────────────────────────────────────────

/// Build a `{"type":"message", ...}` frame from a post-process stage message.
/// Returns `None` when the channel filter drops the message.
pub fn message_frame(
    pp: &MessagePostProcess,
    config: &WebChatConfig,
    emoji_map: &HashMap<String, String>,
    image_map: &HashMap<String, String>,
    image_regexes: &HashMap<String, Regex>,
) -> Option<serde_json::Value> {
    let raw = pp.raw_message.as_ref();
    let user_data = raw.and_then(|cm| cm.user_data.as_ref());
    let styling = user_data.and_then(|ud| ud.styling.as_ref());
    let css = styling.map(|st| &st.css_properties);

    let platform = raw.map(|cm| cm.platform.clone()).unwrap_or_default();
    let channel_id = raw.map(|cm| cm.channel_id.clone()).unwrap_or_default();

    if !config.channel_allowed(&platform, &channel_id) {
        return None;
    }

    let username = user_data
        .map(|ud| ud.username.clone())
        .filter(|u| !u.is_empty())
        .or_else(|| raw.map(|cm| cm.user_uuid7.clone()))
        .unwrap_or_default();

    let get = |key: &str| css.and_then(|m| m.get(key)).cloned().unwrap_or_default();
    let parse_f32 = |key: &str| {
        css.and_then(|m| m.get(key))
            .and_then(|s| s.parse::<f32>().ok())
    };
    let parse_i32 = |key: &str| {
        css.and_then(|m| m.get(key))
            .and_then(|s| s.parse::<i32>().ok())
    };

    let name_color = get("color");
    let accent_color = get("accent_color");
    let head_background_color = get("head_background_color");
    let avatar_url = get("avatar_url");
    let message_animation = {
        let anim = get("message_animation");
        if anim.is_empty() {
            "drift".to_string()
        } else {
            anim
        }
    };
    let user_uuid7 = raw.map(|cm| cm.user_uuid7.clone()).unwrap_or_default();
    let raw_rank = get("rank");
    let rank_value = parse_f32("rank_value").unwrap_or(0.0);
    // Older engines put the role name (admin/mod/owner/sponsor) in `rank`; the
    // rank display must always be the mineral tier for the numeric rank.
    let rank = if matches!(raw_rank.as_str(), "owner" | "admin" | "mod" | "sponsor") {
        crate::rank_chart::name_for_rank(rank_value).unwrap_or(raw_rank)
    } else {
        raw_rank
    };
    let rank_color = crate::rank_chart::color_for_rank(rank_value).unwrap_or_default();
    let score = parse_i32("score").unwrap_or(0);
    let achievement_count = parse_i32("achievement_count").unwrap_or(0);
    let badge_count = parse_i32("badge_count").unwrap_or(0);
    let badge_shelf = parse_badge_shelf(
        css.and_then(|m| m.get("badge_shelf"))
            .map(|s| serde_json::Value::String(s.clone()))
            .as_ref(),
    );
    let merits = parse_i32("merits").unwrap_or(0);
    let demerits = parse_i32("demerits").unwrap_or(0);
    let streak = parse_i32("streak").unwrap_or(0);
    let multiplier = parse_f32("multiplier").unwrap_or(1.0);
    let demerited = demerits > 0;

    let roles = user_data
        .map(|ud| {
            serde_json::json!({
                "owner": ud.is_owner,
                "admin": ud.is_admin,
                "moderator": ud.is_moderator,
                "sponsor": ud.is_sponsor,
            })
        })
        .unwrap_or_else(|| {
            serde_json::json!({
                "owner": false,
                "admin": false,
                "moderator": false,
                "sponsor": false,
            })
        });

    // Chart-driven badge colors, keyed like `roles` for direct browser use. The
    // chart uses `mod` for the moderator role. Empty means "use the CSS default".
    let role_color = |role: &str| crate::rank_chart::role_color(role).unwrap_or_default();
    let role_colors = serde_json::json!({
        "owner": if user_data.map(|ud| ud.is_owner).unwrap_or(false) { role_color("owner") } else { String::new() },
        "admin": if user_data.map(|ud| ud.is_admin).unwrap_or(false) { role_color("admin") } else { String::new() },
        "moderator": if user_data.map(|ud| ud.is_moderator).unwrap_or(false) { role_color("mod") } else { String::new() },
        "sponsor": if user_data.map(|ud| ud.is_sponsor).unwrap_or(false) { role_color("sponsor") } else { String::new() },
    });
    let platform_color = crate::rank_chart::platform_color(&platform).unwrap_or_default();

    let donation = donation_json(css, raw.map(|cm| cm.raw_data.as_slice()));

    let mut content = if !pp.processed_message.is_empty() {
        pp.processed_message.clone()
    } else {
        raw.map(|cm| cm.raw_message.clone()).unwrap_or_default()
    };

    // Embedded images: the master toggle must be on and, when a minimum rank is
    // configured, the user must meet it. Extract image URLs (raw + mapped
    // tokens) and strip them from the content BEFORE emoji substitution so a
    // word token can't rewrite a URL path or a mapped token. Numbers gate
    // (`rank_value`), never the display name.
    let image_allowed = config.image_allowed(rank_value);
    let images = if image_allowed {
        crate::images::collect_image_urls(&content, image_map, image_regexes)
    } else {
        Vec::new()
    };
    if !images.is_empty() {
        content = crate::images::strip_image_urls(&content, image_map, image_regexes);
    } else if !image_allowed {
        // Images disabled or rank-gated: hide native-emote CDN URLs so they do
        // not render as raw links in the overlay.
        content = crate::images::strip_emote_urls(&content);
    }
    // Emoji substitution skips any remaining URL spans (e.g. when images are
    // not allowed and the link stays visible).
    content = crate::images::apply_outside_image_urls(&content, |segment| {
        if config.emoji_enabled {
            apply_emoji(emoji_map, segment)
        } else {
            segment.to_string()
        }
    });

    let message_uuid7 = pp.message_uuid7.clone();
    let id = if message_uuid7.is_empty() {
        format!("post:{}", uuid::Uuid::now_v7())
    } else {
        format!("post:{}", message_uuid7)
    };

    Some(serde_json::json!({
        "type": "message",
        "id": id,
        "message_uuid7": message_uuid7,
        "user_uuid7": user_uuid7,
        "platform": platform,
        "platform_color": platform_color,
        "channel_id": channel_id,
        "username": username,
        "name_color": name_color,
        "accent_color": accent_color,
        "head_background_color": head_background_color,
        "avatar_url": avatar_url,
        "message_animation": message_animation,
        "rank": rank,
        "rank_value": round_display(rank_value),
        "rank_color": rank_color,
        "score": score,
        "achievement_count": achievement_count,
        "badge_count": badge_count,
        "badge_shelf": badge_shelf,
        "multiplier": round_display(multiplier),
        "merits": merits,
        "demerits": demerits,
        "streak": streak,
        "demerited": demerited,
        "roles": roles,
        "role_colors": role_colors,
        "donation": donation,
        "content": content,
        "images": images,
        "command": null,
        "added_at_ms": now_millis(),
    }))
}

/// Build an `{"type":"audio", ...}` frame carrying a rendered TTS clip as a
/// base64 data URI for the browser overlay to play (so OBS browser-source
/// audio capture picks it up). Returns `None` when the message has no audio.
pub fn audio_frame(pp: &MessagePostProcess) -> Option<serde_json::Value> {
    if pp.audio.is_empty() {
        return None;
    }
    use base64::Engine as _;
    let audio_type = if pp.audio_type.is_empty() {
        "audio/wav"
    } else {
        pp.audio_type.as_str()
    };
    let data = format!(
        "data:{};base64,{}",
        audio_type,
        base64::engine::general_purpose::STANDARD.encode(&pp.audio)
    );
    Some(serde_json::json!({
        "type": "audio",
        "message_uuid7": pp.message_uuid7,
        "audio_type": audio_type,
        "data": data,
    }))
}

/// Build the `hello` frame sent to a browser on connect, carrying the display
/// toggles the overlay should honor plus the history buffer cap and theme state.
pub fn hello_frame(config: &WebChatConfig, runtime: &ThemeRuntime) -> serde_json::Value {
    serde_json::json!({
        "type": "hello",
        "config": {
            "show_username": config.show_username,
            "show_platform_name": config.show_platform_name,
            "show_platform_icon": config.show_platform_icon,
            "show_rank": config.show_rank,
            "show_rank_color": config.show_rank_color,
            "show_score": config.show_score,
            "show_role_badges": config.show_role_badges,
            "show_color": config.show_color,
            "show_status_color": config.show_status_color,
            "abbreviate_numbers": config.abbreviate_numbers,
            "message_anim_intro": config.message_anim_intro,
            "message_anim_outro": config.message_anim_outro,
            "message_anim_intro_ms": config.message_anim_intro_ms,
            "message_anim_outro_ms": config.message_anim_outro_ms,
            "message_anim_settle_ms": config.message_anim_settle_ms,
            "message_anim_override": config.message_anim_override,
            "message_anim_override_type": config.message_anim_override_type,
            "user_refresh_secs": config.user_refresh_secs,
            "play_audio": config.play_audio,
            "max_audio_seconds": round_display(config.max_audio_seconds),
            "audio_volume": round_display(config.audio_volume),
            "max_buffered": config.max_buffered,
            "image_max_dimension": config.image_max_dimension,
            "image_filter": config.image_filter,
            "image_max_width": config.image_max_width,
            "image_max_height": config.image_max_height,
            "image_monochrome": config.image_monochrome,
            "image_ascii": config.image_ascii,
            "theme": runtime.theme,
            "theme_mode": runtime.theme_mode,
            "themes": runtime.themes,
            "fonts": runtime.fonts,
            "font_scale": config.font_scale as f64,
            "message_fade_enabled": runtime.message_fade_enabled,
            "message_fade_after_secs": config.message_fade_after_secs,
        }
    })
}

/// Build a `theme` frame announcing a live theme/mode/fade change.
pub fn theme_frame(theme: &str, mode: &str, message_fade_enabled: bool) -> serde_json::Value {
    serde_json::json!({
        "type": "theme",
        "theme": theme,
        "theme_mode": mode,
        "message_fade_enabled": message_fade_enabled,
    })
}

/// Build a `status` frame describing the engine connection state.
pub fn status_frame(connected: bool, detail: &str, notice: &str) -> serde_json::Value {
    serde_json::json!({
        "type": "status",
        "connected": connected,
        "detail": detail,
        "notice": notice,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
use crate::config::WebChatConfig;
use crate::themes::ThemeRuntime;

    fn styled_post_process() -> MessagePostProcess {
        let mut css = HashMap::new();
        css.insert("color".to_string(), "#ff0000".to_string());
        css.insert("accent_color".to_string(), "#00ff88".to_string());
        css.insert("head_background_color".to_string(), "#123456".to_string());
        css.insert("message_animation".to_string(), "pop".to_string());
        css.insert("avatar_url".to_string(), "https://example.com/a.png".to_string());
        css.insert("rank".to_string(), "gold".to_string());
        css.insert("rank_value".to_string(), "0.6".to_string());
        css.insert("score".to_string(), "143925".to_string());
        css.insert("merits".to_string(), "4132".to_string());
        css.insert("demerits".to_string(), "0".to_string());
        css.insert("streak".to_string(), "5".to_string());
        css.insert("multiplier".to_string(), "1.4".to_string());

        let user_data = UserData {
            username: "vulbyte".to_string(),
            is_owner: false,
            is_admin: false,
            is_moderator: true,
            is_sponsor: false,
            styling: Some(UserStylingTemplate {
                css_properties: css,
            }),
            ..Default::default()
        };

        let raw = ChatMessage {
            platform: "twitch".to_string(),
            raw_message: "hello world".to_string(),
            user_uuid7: "user-123".to_string(),
            user_data: Some(user_data),
            channel_id: String::new(),
            ..Default::default()
        };

        MessagePostProcess {
            message_uuid7: "msg-123".to_string(),
            raw_message: Some(raw),
            processed_message: "hello world".to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn message_frame_builds_expected_fields() {
        let pp = styled_post_process();
        let config = WebChatConfig::default();
        let json = message_frame(&pp, &config, &HashMap::new(), &HashMap::new(), &HashMap::new()).unwrap();

        assert_eq!(json["type"], "message");
        assert_eq!(json["id"], "post:msg-123");
        assert_eq!(json["message_uuid7"], "msg-123");
        assert_eq!(json["user_uuid7"], "user-123");
        assert_eq!(json["platform"], "twitch");
        assert_eq!(json["platform_color"], "");
        assert_eq!(json["username"], "vulbyte");
        assert_eq!(json["name_color"], "#ff0000");
        assert_eq!(json["accent_color"], "#00ff88");
        assert_eq!(json["head_background_color"], "#123456");
        assert_eq!(json["message_animation"], "pop");
        assert_eq!(json["avatar_url"], "https://example.com/a.png");
        assert_eq!(json["rank"], "gold");
        assert_eq!(json["rank_value"].as_f64(), Some(0.6));
        assert_eq!(json["score"].as_i64(), Some(143925));
        assert_eq!(json["multiplier"].as_f64(), Some(1.4));
        assert_eq!(json["merits"].as_i64(), Some(4132));
        assert_eq!(json["demerits"].as_i64(), Some(0));
        assert_eq!(json["streak"].as_i64(), Some(5));
        assert_eq!(json["demerited"], false);
        assert_eq!(json["roles"]["owner"], false);
        assert_eq!(json["roles"]["admin"], false);
        assert_eq!(json["roles"]["moderator"], true);
        assert_eq!(json["roles"]["sponsor"], false);
        assert_eq!(json["role_colors"]["owner"], "");
        assert_eq!(json["role_colors"]["moderator"], "");
        assert_eq!(json["donation"]["is_donation"], false);
        assert_eq!(json["donation"]["kind"], "");
        assert_eq!(json["content"], "hello world");
        assert_eq!(json["images"].as_array().unwrap().len(), 0);
        assert!(json["command"].is_null());
        assert!(json["added_at_ms"].as_u64().unwrap() > 0);
    }

    #[test]
    fn donation_from_css_properties() {
        let pp = styled_post_process();
        let mut raw = pp.raw_message.clone().unwrap();
        let mut css = HashMap::new();
        css.insert("is_donation".to_string(), "true".to_string());
        css.insert("donation_kind".to_string(), "sub".to_string());
        css.insert("donation_amount".to_string(), "100".to_string());
        css.insert("donation_currency".to_string(), "USD".to_string());
        raw.user_data = Some(UserData {
            username: "vulbyte".to_string(),
            styling: Some(UserStylingTemplate {
                css_properties: css,
            }),
            ..Default::default()
        });
        let pp = MessagePostProcess {
            raw_message: Some(raw),
            ..pp
        };
        let json = message_frame(&pp, &WebChatConfig::default(), &HashMap::new(), &HashMap::new(), &HashMap::new()).unwrap();
        let d = &json["donation"];
        assert_eq!(d["is_donation"], true);
        assert_eq!(d["kind"], "sub");
        assert_eq!(d["amount"], "100");
        assert_eq!(d["currency"], "USD");
    }

    #[test]
    fn donation_falls_back_to_raw_data_json() {
        let pp = styled_post_process();
        let mut raw = pp.raw_message.clone().unwrap();
        // No is_donation css key; provide the adapter's raw_data envelope.
        raw.user_data = None;
        raw.raw_data = br#"{"donation":{"kind":"bits","display":"500"}}"#.to_vec();
        let pp = MessagePostProcess {
            raw_message: Some(raw),
            ..pp
        };
        let json = message_frame(&pp, &WebChatConfig::default(), &HashMap::new(), &HashMap::new(), &HashMap::new()).unwrap();
        let d = &json["donation"];
        assert_eq!(d["is_donation"], true);
        assert_eq!(d["kind"], "bits");
        assert_eq!(d["amount"], "500");
        assert_eq!(d["currency"], "");
    }

    #[test]
    fn empty_fields_fall_back_to_defaults() {
        let pp = MessagePostProcess {
            message_uuid7: String::new(),
            raw_message: Some(ChatMessage {
                platform: "twitch".to_string(),
                ..Default::default()
            }),
            processed_message: String::new(),
            ..Default::default()
        };
        let json = message_frame(&pp, &WebChatConfig::default(), &HashMap::new(), &HashMap::new(), &HashMap::new()).unwrap();
        assert!(json["id"].as_str().unwrap().starts_with("post:"));
        assert_eq!(json["message_uuid7"], "");
        assert_eq!(json["username"], "");
        assert_eq!(json["name_color"], "");
        assert_eq!(json["accent_color"], "");
        assert_eq!(json["head_background_color"], "");
        assert_eq!(json["avatar_url"], "");
        assert_eq!(json["message_animation"], "drift");
        assert_eq!(json["user_uuid7"], "");
        assert_eq!(json["rank"], "");
        assert_eq!(json["rank_value"].as_f64(), Some(0.0));
        assert_eq!(json["score"].as_i64(), Some(0));
        assert_eq!(json["multiplier"].as_f64(), Some(1.0));
        assert_eq!(json["demerited"], false);
        assert_eq!(json["roles"]["owner"], false);
        assert_eq!(json["donation"]["is_donation"], false);
        assert_eq!(json["content"], "");
    }

    #[test]
    fn username_falls_back_to_user_uuid7() {
        let pp = MessagePostProcess {
            message_uuid7: "m".to_string(),
            raw_message: Some(ChatMessage {
                platform: "twitch".to_string(),
                user_uuid7: "user-fallback".to_string(),
                user_data: Some(UserData {
                    username: String::new(),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        };
        let json = message_frame(&pp, &WebChatConfig::default(), &HashMap::new(), &HashMap::new(), &HashMap::new()).unwrap();
        assert_eq!(json["username"], "user-fallback");
    }

    #[test]
    fn channel_filter_drops_message() {
        let pp = styled_post_process();
        let config = WebChatConfig {
            channel_allowlist: vec!["discord:*".to_string()],
            ..Default::default()
        };
        assert!(message_frame(&pp, &config, &HashMap::new(), &HashMap::new(), &HashMap::new()).is_none());
    }

    #[test]
    fn emoji_replacement_applied_to_content() {
        let pp = styled_post_process();
        let map = HashMap::from([("Kappa".to_string(), "😄".to_string())]);
        let json = message_frame(&pp, &WebChatConfig::default(), &map, &HashMap::new(), &HashMap::new()).unwrap();
        assert_eq!(json["content"], "hello world");
        // A message with a token gets replaced.
        let mut raw = pp.raw_message.clone().unwrap();
        raw.raw_message = ":Kappa: LUL".to_string();
        let pp = MessagePostProcess {
            processed_message: ":Kappa: LUL".to_string(),
            raw_message: Some(raw),
            ..pp
        };
        let map = HashMap::from([
            ("Kappa".to_string(), "😄".to_string()),
            ("LUL".to_string(), "😂".to_string()),
        ]);
        let json = message_frame(&pp, &WebChatConfig::default(), &map, &HashMap::new(), &HashMap::new()).unwrap();
        assert_eq!(json["content"], "😄 😂");
    }

    #[test]
    fn emoji_disabled_leaves_content_untouched() {
        let map = HashMap::from([("Kappa".to_string(), "😄".to_string())]);
        let config = WebChatConfig {
            emoji_enabled: false,
            ..Default::default()
        };
        let pp = MessagePostProcess {
            message_uuid7: "m".to_string(),
            raw_message: Some(ChatMessage {
                platform: "twitch".to_string(),
                ..Default::default()
            }),
            processed_message: ":Kappa:".to_string(),
            ..Default::default()
        };
        let json = message_frame(&pp, &config, &map, &HashMap::new(), &HashMap::new()).unwrap();
        assert_eq!(json["content"], ":Kappa:");
    }

    fn with_content(content: &str) -> MessagePostProcess {
        let pp = styled_post_process();
        let mut raw = pp.raw_message.clone().unwrap();
        raw.raw_message = content.to_string();
        MessagePostProcess {
            processed_message: content.to_string(),
            raw_message: Some(raw),
            ..pp
        }
    }

    #[test]
    fn image_urls_are_extracted_and_added_to_frame() {
        let pp = with_content("check https://example.com/a.png and http://x/b.gif");
        let config = WebChatConfig {
            image_enabled: true,
            image_min_rank: None,
            ..Default::default()
        };
        let json = message_frame(
            &pp,
            &config,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
        )
        .unwrap();
        let images = json["images"].as_array().unwrap();
        assert_eq!(images.len(), 2);
        assert_eq!(images[0], "https://example.com/a.png");
        assert_eq!(images[1], "http://x/b.gif");
        // Raw image URLs are stripped from the content so they aren't doubled.
        assert_eq!(json["content"], "check and");
    }

    #[test]
    fn image_map_token_resolves_to_url() {
        let map = HashMap::from([("kek".to_string(), "http://x/kek.png".to_string())]);
        let regexes = crate::images::compile_map_regexes(&map);
        let pp = with_content("check this :kek: out");
        let config = WebChatConfig {
            image_enabled: true,
            image_min_rank: None,
            ..Default::default()
        };
        let json = message_frame(
            &pp,
            &config,
            &HashMap::new(),
            &map,
            &regexes,
        )
        .unwrap();
        let images = json["images"].as_array().unwrap();
        assert_eq!(images.len(), 1);
        assert_eq!(images[0], "http://x/kek.png");
        // The mapped token is stripped too.
        assert_eq!(json["content"], "check this out");
    }

    #[test]
    fn rank_gate_blocks_images_below_min() {
        // styled_post_process has rank_value 0.6
        let config = WebChatConfig {
            image_enabled: true,
            image_min_rank: Some(0.8),
            ..Default::default()
        };
        let pp = with_content("check https://example.com/a.png");
        let json = message_frame(
            &pp,
            &config,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
        )
        .unwrap();
        assert!(json["images"].as_array().unwrap().is_empty());
        // Content is left untouched when the rank gate blocks images.
        assert_eq!(json["content"], "check https://example.com/a.png");
    }

    #[test]
    fn rank_gate_allows_images_at_or_above_min() {
        // styled_post_process has rank_value 0.6
        let config = WebChatConfig {
            image_enabled: true,
            image_min_rank: Some(0.5),
            ..Default::default()
        };
        let pp = with_content("check https://example.com/a.png");
        let json = message_frame(
            &pp,
            &config,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
        )
        .unwrap();
        assert_eq!(json["images"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn images_disabled_leaves_urls_inline() {
        let pp = with_content("check https://example.com/a.png");
        let config = WebChatConfig {
            image_enabled: false,
            ..Default::default()
        };
        let json = message_frame(
            &pp,
            &config,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
        )
        .unwrap();
        assert!(json["images"].as_array().unwrap().is_empty());
        assert_eq!(json["content"], "check https://example.com/a.png");
    }

    #[test]
    fn default_config_embeds_images_at_or_above_silver_rank_05() {
        // styled_post_process has rank_value 0.6, above the default 0.5 gate.
        let pp = with_content("check https://example.com/a.png");
        let json = message_frame(
            &pp,
            &WebChatConfig::default(),
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
        )
        .unwrap();
        assert_eq!(json["images"].as_array().unwrap().len(), 1);

        // Below the 0.5 (silver) default gate the image is not embedded.
        let mut low = with_content("check https://example.com/a.png");
        if let Some(raw) = low.raw_message.as_mut() {
            if let Some(styling) = raw.user_data.as_mut().and_then(|u| u.styling.as_mut()) {
                styling
                    .css_properties
                    .insert("rank_value".to_string(), "0.49".to_string());
            }
        }
        let json = message_frame(
            &low,
            &WebChatConfig::default(),
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
        )
        .unwrap();
        assert!(json["images"].as_array().unwrap().is_empty());
        assert_eq!(json["content"], "check https://example.com/a.png");
    }

    #[test]
    fn image_urls_are_stripped_from_content() {
        let pp = with_content("http://x/a.png is cool");
        let config = WebChatConfig {
            image_enabled: true,
            image_min_rank: None,
            ..Default::default()
        };
        let json = message_frame(
            &pp,
            &config,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
        )
        .unwrap();
        assert_eq!(json["images"].as_array().unwrap().len(), 1);
        assert_eq!(json["content"], "is cool");
    }

    #[test]
    fn word_boundary_prevents_substring_matches() {
        let map = HashMap::from([("cat".to_string(), "🐱".to_string())]);
        // "cat" inside "scatter" must NOT be replaced.
        assert_eq!(apply_emoji(&map, "scatter is a cat"), "scatter is a 🐱");
    }

    #[test]
    fn hello_and_status_frames_match_schema() {
        let runtime = ThemeRuntime {
            theme: "neon-rust".to_string(),
            theme_mode: "dark".to_string(),
            message_fade_enabled: true,
            themes: vec!["default".to_string(), "neon-rust".to_string()],
            fonts: vec!["Geist".to_string()],
        };
        let config = WebChatConfig {
            font_scale: 1.25,
            message_fade_after_secs: 300,
            ..Default::default()
        };
        let hello = hello_frame(&config, &runtime);
        assert_eq!(hello["type"], "hello");
        assert_eq!(hello["config"]["show_username"], true);
        assert_eq!(hello["config"]["show_platform_name"], false);
        assert_eq!(hello["config"]["show_platform_icon"], false);
        assert_eq!(hello["config"]["abbreviate_numbers"], true);
        assert_eq!(hello["config"]["message_anim_intro"], "fade");
        assert_eq!(hello["config"]["message_anim_outro_ms"], 220);
        assert_eq!(hello["config"]["message_anim_settle_ms"], 0);
        assert_eq!(hello["config"]["message_anim_override"], false);
        assert_eq!(hello["config"]["message_anim_override_type"], "drift");
        assert_eq!(hello["config"]["user_refresh_secs"], 10);
        assert_eq!(hello["config"]["play_audio"], true);
        assert_eq!(hello["config"]["audio_volume"].as_f64(), Some(0.4));
        assert_eq!(hello["config"]["max_audio_seconds"].as_f64(), Some(15.0));
        assert_eq!(hello["config"]["max_buffered"], 200);
        assert_eq!(hello["config"]["image_max_dimension"], 256);
        assert_eq!(hello["config"]["image_filter"], "none");
        assert_eq!(hello["config"]["image_max_width"], 64);
        assert_eq!(hello["config"]["image_max_height"], 64);
        assert_eq!(hello["config"]["image_monochrome"], false);
        assert_eq!(hello["config"]["image_ascii"], false);
        assert_eq!(hello["config"]["theme"], "neon-rust");
        assert_eq!(hello["config"]["theme_mode"], "dark");
        assert_eq!(
            hello["config"]["themes"],
            serde_json::json!(["default", "neon-rust"])
        );
        assert_eq!(hello["config"]["fonts"], serde_json::json!(["Geist"]));
        assert_eq!(hello["config"]["font_scale"].as_f64(), Some(1.25));
        assert_eq!(hello["config"]["message_fade_enabled"], true);
        assert_eq!(hello["config"]["message_fade_after_secs"], 300);

        let status = status_frame(true, "connected", "");
        assert_eq!(status["type"], "status");
        assert_eq!(status["connected"], true);
        assert_eq!(status["detail"], "connected");
        assert_eq!(status["notice"], "");
    }

    #[test]
    fn audio_frame_encodes_clip_as_data_uri() {
        let mut pp = styled_post_process();
        pp.audio = vec![1, 2, 3];
        pp.audio_type = "audio/wav".to_string();
        let frame = audio_frame(&pp).expect("audio frame");
        assert_eq!(frame["type"], "audio");
        assert_eq!(frame["audio_type"], "audio/wav");
        assert_eq!(frame["message_uuid7"], pp.message_uuid7);
        assert_eq!(frame["data"], "data:audio/wav;base64,AQID");

        pp.audio.clear();
        assert!(audio_frame(&pp).is_none(), "empty audio -> no frame");
    }

    #[test]
    fn theme_frame_shape() {
        let f = theme_frame("neon-rust", "light", true);
        assert_eq!(f["type"], "theme");
        assert_eq!(f["theme"], "neon-rust");
        assert_eq!(f["theme_mode"], "light");
        assert_eq!(f["message_fade_enabled"], true);
    }

    #[test]
    fn badge_fields_parse_from_css_string() {
        let pp = styled_post_process();
        let mut raw = pp.raw_message.clone().unwrap();
        let mut css = HashMap::new();
        css.insert("achievement_count".to_string(), "7".to_string());
        css.insert("badge_count".to_string(), "3".to_string());
        css.insert(
            "badge_shelf".to_string(),
            r#"[{"slot":"badge_2","unlock_id":"u-1","name":"First Light"},{"slot":"badge_1","unlock_id":"u-2","name":"OG"}]"#.to_string(),
        );
        raw.user_data = Some(UserData {
            username: "vulbyte".to_string(),
            styling: Some(UserStylingTemplate {
                css_properties: css,
            }),
            ..Default::default()
        });
        let pp = MessagePostProcess {
            raw_message: Some(raw),
            ..pp
        };
        let json = message_frame(&pp, &WebChatConfig::default(), &HashMap::new(), &HashMap::new(), &HashMap::new()).unwrap();
        assert_eq!(json["achievement_count"].as_i64(), Some(7));
        assert_eq!(json["badge_count"].as_i64(), Some(3));
        let shelf = json["badge_shelf"].as_array().unwrap();
        assert_eq!(shelf.len(), 2);
        assert_eq!(shelf[0]["slot"], "badge_2");
        assert_eq!(shelf[0]["unlock_id"], "u-1");
        assert_eq!(shelf[0]["name"], "First Light");
    }

    #[test]
    fn badge_shelf_accepts_array_and_defaults_on_garbage() {
        let arr = serde_json::json!([{"slot":"badge_1","unlock_id":"u","name":"N"}]);
        assert_eq!(parse_badge_shelf(Some(&arr)), arr);
        let as_string = serde_json::Value::String(arr.to_string());
        assert_eq!(parse_badge_shelf(Some(&as_string)), arr);
        assert_eq!(
            parse_badge_shelf(Some(&serde_json::json!("not json"))),
            serde_json::json!([])
        );
        assert_eq!(
            parse_badge_shelf(Some(&serde_json::json!({"not": "array"}))),
            serde_json::json!([])
        );
        assert_eq!(parse_badge_shelf(None), serde_json::json!([]));
    }

    #[test]
    fn empty_fields_badge_defaults() {
        let json = message_frame(
            &MessagePostProcess::default(),
            &WebChatConfig::default(),
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
        )
        .unwrap();
        assert_eq!(json["achievement_count"].as_i64(), Some(0));
        assert_eq!(json["badge_count"].as_i64(), Some(0));
        assert_eq!(json["badge_shelf"], serde_json::json!([]));
    }
}
