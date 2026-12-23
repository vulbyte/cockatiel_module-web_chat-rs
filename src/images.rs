use std::collections::HashMap;
use std::time::Duration;

use regex::Regex;

/// The raw media-URL pattern is fixed; compile it once instead of per message.
/// The first alternative matches direct image/video extensions (`.mp4`/`.webm`
/// included); the second matches klipy/tenor media explicitly (any subdomain),
/// covering extension-less share URLs; the third matches giphy share pages.
/// Query strings and fragments are both accepted.
fn image_url_regex() -> &'static Regex {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)(?:https?://(?:[^\s<>]+?\.(?:png|apng|jpe?g|gifv?|webp|avif|mp4|webm)(?:[?#][^\s<>]*)?|(?:[a-z0-9-]+\.)*(?:klipy|tenor)\.com/[^\s<>]*|(?:[a-z0-9-]+\.)*giphy\.com/gifs/[^\s<>]*|(?:[a-z0-9-]+\.)*static-cdn\.jtvnw\.net/[^\s<>]*|(?:[a-z0-9-]+\.)*files\.kick\.com/[^\s<>]*|(?:[a-z0-9-]+\.)*(?:cdn\.discordapp\.com|(?:media|images-ext-[0-9]+)\.discordapp\.net)/[^\s<>]*)|file://[^\s<>]+?\.(?:png|apng|jpe?g|gifv?|webp|avif|mp4|webm)(?:[?#][^\s<>]*)?)",
        )
        .expect("image URL regex must compile")
    })
}

/// Extract candidate image/gif URLs from a chat message's text.
pub fn extract_image_urls(text: &str) -> Vec<String> {
    image_url_regex()
        .find_iter(text)
        .map(|m| m.as_str().to_string())
        .collect()
}

/// Apply `f` to the spans of `text` outside image URLs, leaving already-detected
/// URLs verbatim. Emoji substitution uses this so a word token (e.g. `cat`)
/// can't rewrite an image URL path.
pub fn apply_outside_image_urls<F>(text: &str, f: F) -> String
where
    F: Fn(&str) -> String,
{
    let re = image_url_regex();
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for m in re.find_iter(text) {
        out.push_str(&f(&text[last..m.start()]));
        out.push_str(m.as_str());
        last = m.end();
    }
    out.push_str(&f(&text[last..]));
    out
}

/// Load a string → URL map from a JSON file: `{ "token": "url", ... }`.
/// Regex matching native-emote CDN URLs (Twitch/Kick/Discord). Used to hide
/// emote URLs from the visible text when images are not being embedded, so they
/// never render as raw links.
fn emote_url_regex() -> &'static Regex {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)https?://(?:[a-z0-9-]+\.)*static-cdn\.jtvnw\.net/[^\s<>]*|https?://(?:[a-z0-9-]+\.)*files\.kick\.com/[^\s<>]*|https?://(?:[a-z0-9-]+\.)*cdn\.discordapp\.com/[^\s<>]*",
        )
        .expect("emote URL regex must compile")
    })
}

/// Remove native-emote CDN URLs (and tidy leftover whitespace). Used when
/// images are disabled or rank-gated, so emotes are hidden rather than shown as
/// raw URLs.
pub fn strip_emote_urls(text: &str) -> String {
    let stripped = emote_url_regex().replace_all(text, "").to_string();
    let mut out = String::with_capacity(stripped.len());
    for (i, line) in stripped.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let mut prev_space = false;
        for ch in line.trim().chars() {
            let is_space = ch == ' ' || ch == '\t';
            if is_space && prev_space {
                continue;
            }
            out.push(ch);
            prev_space = is_space;
        }
    }
    out
}

pub fn load_map(path: &str) -> HashMap<String, String> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|data| serde_json::from_str(&data).ok())
        .unwrap_or_default()
}

/// Precompile the word-boundary regex for every map key ONCE (this runs per
/// message on the relay hot path). Rebuild whenever the map changes.
pub fn compile_map_regexes(map: &HashMap<String, String>) -> HashMap<String, Regex> {
    let mut out = HashMap::with_capacity(map.len());
    for key in map.keys() {
        if key.is_empty() {
            continue;
        }
        let pattern = format!(r"\b{}\b", regex::escape(key));
        if let Ok(re) = Regex::new(&pattern) {
            out.insert(key.clone(), re);
        }
    }
    out
}

/// Resolve `:token:` / standalone `token` occurrences to their mapped URLs.
fn mapped_urls(
    text: &str,
    map: &HashMap<String, String>,
    regexes: &HashMap<String, Regex>,
) -> Vec<String> {
    let mut out = Vec::new();
    for (key, val) in map {
        if val.is_empty() {
            continue;
        }
        let colon = format!(":{}:", key);
        let colon_hit = text.contains(&colon);
        let word_hit = regexes
            .get(key)
            .map(|re| re.is_match(text))
            .unwrap_or(false);
        if colon_hit || word_hit {
            out.push(val.clone());
        }
    }
    out
}

/// Whether `url` points at a GIF-provider share page (HTML) rather than a
/// direct media file. Share pages must not be handed to an `<img>`/`<video>`
/// loader: they are not media and the request 403s/fails. They stay in the
/// message text as ordinary links unless the same message also carries a
/// direct media URL (in which case the link is stripped with the rest).
fn is_share_page_url(url: &str) -> bool {
    let Some((_, rest)) = url.split_once("://") else {
        return false;
    };
    let (host, path) = match rest.split_once('/') {
        Some((host, path)) => (host, path),
        None => (rest, ""),
    };
    let host = host.to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let path = path.to_ascii_lowercase();
    (host == "klipy.com" && path.starts_with("gifs/"))
        || host == "tenor.com"
        || (host == "giphy.com" && path.starts_with("gifs/"))
}

/// If `url` is a Discord media proxy wrapping another URL
/// (`images-ext-N.discordapp.net/external/<token>/https/<origin>`), return the
/// original URL it proxies.
fn proxied_discord_origin(url: &str) -> Option<String> {
    let (_, rest) = url.split_once("://")?;
    let (host, path) = rest.split_once('/')?;
    let host = host.to_ascii_lowercase();
    if !host.starts_with("images-ext-") || !host.ends_with(".discordapp.net") {
        return None;
    }
    let tail = path.strip_prefix("external/")?;
    let mut parts = tail.splitn(3, '/');
    let _token = parts.next()?;
    let scheme = parts.next()?;
    let origin = parts.next()?;
    if origin.is_empty() {
        return None;
    }
    match scheme.to_ascii_lowercase().as_str() {
        "https" => Some(format!("https://{origin}")),
        "http" => Some(format!("http://{origin}")),
        _ => None,
    }
}

fn is_klipy_or_tenor_host(url: &str) -> bool {
    let Some((_, rest)) = url.split_once("://") else {
        return false;
    };
    let host = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    host == "klipy.com"
        || host.ends_with(".klipy.com")
        || host == "tenor.com"
        || host.ends_with(".tenor.com")
}

fn has_video_extension(url: &str) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or(url).to_ascii_lowercase();
    path.ends_with(".mp4") || path.ends_with(".webm")
}

/// Collect every image URL to embed: raw image/gif URLs in the text PLUS any
/// URLs a mapped token resolves to, excluding HTML share pages and dropping a
/// Discord proxy when the same message already carries the proxied original.
pub fn collect_image_urls(
    text: &str,
    map: &HashMap<String, String>,
    regexes: &HashMap<String, Regex>,
) -> Vec<String> {
    let mut urls = extract_image_urls(text);
    urls.extend(mapped_urls(text, map, regexes));
    let mut dedup: Vec<String> = Vec::new();
    for u in urls {
        if is_share_page_url(&u) {
            continue;
        }
        if !dedup.contains(&u) {
            dedup.push(u);
        }
    }
    // Discord's unfurl can return the same attachment twice: the unsigned path
    // pasted in the message and the signed `?ex=&is=&hm=` URL from the embed.
    // They share the same path; keep the signed one (the unsigned 404s).
    let mut both: Vec<String> = Vec::new();
    for u in dedup {
        let base = u.split(['?', '#']).next().unwrap_or(&u);
        if let Some(pos) = both
            .iter()
            .position(|x| x.split(['?', '#']).next() == Some(base))
        {
            if !both[pos].contains('?') && u.contains('?') {
                both[pos] = u;
            }
        } else {
            both.push(u);
        }
    }
    let originals: Vec<String> = both.clone();
    let mut urls: Vec<String> = both
        .into_iter()
        .filter(|u| match proxied_discord_origin(u) {
            Some(origin) => !originals.contains(&origin),
            None => true,
        })
        .collect();
    // Klipy/Tenor messages ship a companion still preview (`.webp`/`.png`) next
    // to the real animated `.mp4`/`.webm`. Embedding both double-renders the
    // same GIF; when the video is present, drop the still previews.
    let has_klipy_video = urls
        .iter()
        .any(|u| is_klipy_or_tenor_host(u) && has_video_extension(u));
    if has_klipy_video {
        urls.retain(|u| !(is_klipy_or_tenor_host(u) && !has_video_extension(u)));
    }
    urls
}

/// Remove raw image URLs and mapped image tokens from `text`, then tidy the
/// leftover whitespace: each line is trimmed and runs of spaces/tabs collapse
/// to one, preserving line breaks. Non-image links are left untouched.
pub fn strip_image_urls(
    text: &str,
    map: &HashMap<String, String>,
    regexes: &HashMap<String, Regex>,
) -> String {
    let mut stripped = image_url_regex().replace_all(text, "").to_string();
    for (key, val) in map {
        if val.is_empty() {
            continue;
        }
        let colon = format!(":{}:", key);
        stripped = stripped.replace(&colon, "");
        if let Some(re) = regexes.get(key) {
            stripped = re.replace_all(&stripped, "").to_string();
        }
    }
    let mut out = String::with_capacity(stripped.len());
    for (i, line) in stripped.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let mut prev_space = false;
        for ch in line.trim().chars() {
            let is_space = ch == ' ' || ch == '\t';
            if is_space && prev_space {
                continue;
            }
            out.push(ch);
            prev_space = is_space;
        }
    }
    out
}

/// True when a reported content length exceeds the byte cap. `None` (unknown
/// size) is never over the limit — uncertainty allows the URL through.
pub fn over_limit(content_length: Option<u64>, max_bytes: u64) -> bool {
    match content_length {
        Some(len) => len > max_bytes,
        None => false,
    }
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Convert a local `file://` URL (with optional query/fragment and percent
/// encoding) to a filesystem path. Returns `None` for non-file URLs.
fn file_url_path(url: &str) -> Option<std::path::PathBuf> {
    let prefix = url.get(..7)?;
    if !prefix.eq_ignore_ascii_case("file://") {
        return None;
    }
    let rest = &url[7..];
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let decoded = percent_decode(rest);
    let decoded = if let Some(local) = decoded.strip_prefix("localhost") {
        if local.starts_with('/') {
            local.to_string()
        } else {
            format!("/{local}")
        }
    } else {
        decoded
    };
    let path = if let Some(stripped) = decoded.strip_prefix('/') {
        let b = stripped.as_bytes();
        if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
            stripped.to_string()
        } else {
            decoded.clone()
        }
    } else {
        decoded.clone()
    };
    if path.is_empty() {
        None
    } else {
        Some(std::path::PathBuf::from(path))
    }
}

/// Best-effort local file length for `file://` URLs. `None` for non-file or
/// missing/unreadable files (callers treat `None` as "allow").
fn local_file_length(url: &str) -> Option<u64> {
    let path = file_url_path(url)?;
    std::fs::metadata(path).ok().map(|m| m.len())
}

/// Read a URL's `Content-Length` via a HEAD request. `None` on any error or a
/// missing header (best-effort; callers treat `None` as "allow").
async fn head_content_length(client: &reqwest::Client, url: &str) -> Option<u64> {
    client.head(url).send().await.ok()?.content_length()
}

/// Filter a URL list by byte size, one HEAD request per URL with a per-request
/// timeout. On any HEAD error/timeout/unknown length the URL is kept — this is
/// best-effort and never silently drops on uncertainty.
pub async fn size_gate(urls: Vec<String>, max_bytes: u64, timeout: Duration) -> Vec<String> {
    let client = reqwest::Client::builder()
        .user_agent(
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120 Safari/537.36",
        )
        .build()
        .unwrap_or_default();
    let mut kept = Vec::with_capacity(urls.len());
    for url in urls {
        // Local files skip HTTP entirely: check their size via metadata. A
        // missing file has unknown size and stays (the overlay hides it if it
        // fails to load), same best-effort policy as a failed HEAD.
        let length = if url.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("file://")) {
            local_file_length(&url)
        } else {
            match tokio::time::timeout(timeout, head_content_length(&client, &url)).await {
                Ok(Some(len)) => Some(len),
                _ => None,
            }
        };
        if !over_limit(length, max_bytes) {
            kept.push(url);
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_url_regex_is_case_insensitive_and_matches_apng() {
        let re = image_url_regex();
        for u in [
            "http://x/a.PNG",
            "http://x/a.apng",
            "http://x/a.GIF",
            "https://gifconvert.vxtwitter.com/tweet_video/x.avif?name=orig",
            "http://x/a.jpeg?q=1",
        ] {
            assert!(re.is_match(u), "should match {u}");
        }
        assert!(!re.is_match("http://x/a.txt"));
        assert!(!re.is_match("a.png"));
    }

    #[test]
    fn image_url_regex_matches_klipy_and_tenor() {
        let re = image_url_regex();
        for u in [
            "https://static.klipy.com/abc/def/x.mp4",
            "https://media.tenor.com/abc/x.webm",
            "https://klipy.com/gifs/funny-cat",
            "https://tenor.com/view/funny-cat-123",
            "https://images-ext-1.discordapp.net/external/SYOGhrKG9PWBEP1NfbnjpICn7bCJXrzDQVj-znB2Ws8/https/static.klipy.com/ii/4493325008d34b7bf8cd6813cd5c1619/eb/26/B27ptFCtmJ2us.mp4",
        ] {
            assert!(re.is_match(u), "should match {u}");
        }
        assert!(!re.is_match("https://random.example.com/page"));
        assert!(!re.is_match("https://random.example.com/x.txt"));
    }

    #[test]
    fn image_url_regex_matches_generic_video_urls() {
        let re = image_url_regex();
        for u in [
            "https://host/clip.mp4",
            "https://host/clip.webm",
            "https://host/clip.mp4?token=abc",
            "https://host/clip.webm#frag",
            "https://cdn.example.com/video.webm",
            "https://media.discordapp.net/attachments/1/2/clip.mp4?ex=1&is=2",
            "https://media.discordapp.net/attachments/1/2/pic.png",
            "https://cdn.discordapp.com/attachments/1/2/clip.webm",
        ] {
            assert!(re.is_match(u), "should match {u}");
        }
        for u in [
            "https://random.example.com/page",
            "https://random.example.com/x.txt",
        ] {
            assert!(!re.is_match(u), "should not match {u}");
        }
    }

    #[test]
    fn extract_and_strip_handle_video_and_discord_media_urls() {
        let video = "https://media.discordapp.net/attachments/1/2/clip.mp4?ex=1";
        let generic = "https://host/clip.webm";
        let text = format!("watch {video} and {generic} now");
        assert_eq!(
            extract_image_urls(&text),
            vec![video.to_string(), generic.to_string()]
        );
        assert_eq!(
            strip_image_urls(&text, &HashMap::new(), &HashMap::new()),
            "watch and now"
        );
        let untouched = "see https://random.example.com/page and https://random.example.com/x.txt";
        assert_eq!(
            strip_image_urls(untouched, &HashMap::new(), &HashMap::new()),
            untouched
        );
        assert!(extract_image_urls(untouched).is_empty());
    }

    #[test]
    fn image_url_regex_matches_giphy_gifv_and_fragments() {
        let re = image_url_regex();
        for u in [
            "https://giphy.com/gifs/funny-cat-abc123",
            "https://i.imgur.com/abc.gifv",
            "https://x/a.png#frag",
            "https://media.tenor.com/a/x.gif?x=1#frag",
        ] {
            assert!(re.is_match(u), "should match {u}");
        }
        // Not a giphy share page -> not an image.
        assert!(!re.is_match("https://giphy.com/channel/funny"));
    }

    #[test]
    fn strip_emote_urls_hides_native_emote_cdns() {
        let text = "gg https://static-cdn.jtvnw.net/emoticons/v2/25/default/dark/2.0 nice https://files.kick.com/emotes/1/fullsize";
        assert_eq!(strip_emote_urls(text), "gg nice");
        assert_eq!(
            strip_emote_urls("see https://example.com/x"),
            "see https://example.com/x"
        );
    }

    #[test]
    fn image_url_regex_matches_native_emote_cdns() {
        let re = image_url_regex();
        for u in [
            "https://static-cdn.jtvnw.net/emoticons/v2/25/default/dark/2.0",
            "https://files.kick.com/emotes/37226/fullsize",
            "https://cdn.discordapp.com/emojis/123.gif",
            "https://media.discordapp.net/attachments/1/2/clip.mp4",
        ] {
            assert!(re.is_match(u), "should match {u}");
        }
    }

    #[test]
    fn apply_outside_image_urls_leaves_urls_verbatim() {
        let out = apply_outside_image_urls("cat http://x/cat.gif cat", |s| s.replace("cat", "🐱"));
        assert_eq!(out, "🐱 http://x/cat.gif 🐱");
        let out = apply_outside_image_urls(
            "cat https://host/clip.mp4 cat",
            |s| s.replace("cat", "🐱"),
        );
        assert_eq!(out, "🐱 https://host/clip.mp4 🐱");
        let out = apply_outside_image_urls(
            "cat https://media.discordapp.net/attachments/1/2/clip.webm cat",
            |s| s.replace("cat", "🐱"),
        );
        assert_eq!(
            out,
            "🐱 https://media.discordapp.net/attachments/1/2/clip.webm 🐱"
        );
    }

    #[test]
    fn collect_includes_raw_and_mapped_urls() {
        let map = HashMap::from([("kek".to_string(), "http://x/kek.png".to_string())]);
        let regexes = compile_map_regexes(&map);
        let urls = collect_image_urls("check this :kek: http://a/b.png", &map, &regexes);
        assert!(urls.contains(&"http://x/kek.png".to_string()));
        assert!(urls.contains(&"http://a/b.png".to_string()));
    }

    #[test]
    fn mapped_url_is_word_boundary_aware() {
        let map = HashMap::from([("cat".to_string(), "http://x/cat.gif".to_string())]);
        let regexes = compile_map_regexes(&map);
        // "cat" inside "scatter" must NOT match — only the standalone token.
        let urls = collect_image_urls("scatter is not a cat", &map, &regexes);
        assert_eq!(urls, vec!["http://x/cat.gif".to_string()]);
    }

    #[test]
    fn strip_image_urls_keeps_surrounding_text() {
        assert_eq!(
            strip_image_urls(
                "look http://x/a.png nice",
                &HashMap::new(),
                &HashMap::new()
            ),
            "look nice"
        );
        assert_eq!(
            strip_image_urls("http://x/a.png is cool", &HashMap::new(), &HashMap::new()),
            "is cool"
        );
    }

    #[test]
    fn strip_image_urls_only_message_is_empty() {
        assert_eq!(
            strip_image_urls("http://x/a.png", &HashMap::new(), &HashMap::new()),
            ""
        );
        assert_eq!(
            strip_image_urls("  http://x/a.gif  ", &HashMap::new(), &HashMap::new()),
            ""
        );
    }

    #[test]
    fn strip_image_urls_leaves_non_image_links() {
        let text = "see https://example.com/page for details";
        assert_eq!(strip_image_urls(text, &HashMap::new(), &HashMap::new()), text);
    }

    #[test]
    fn strip_image_urls_removes_all_matches() {
        assert_eq!(
            strip_image_urls(
                "a http://x/a.png b https://media.tenor.com/c/d.gif?x=1 c",
                &HashMap::new(),
                &HashMap::new()
            ),
            "a b c"
        );
        assert_eq!(
            strip_image_urls(
                "x\nhttp://x/a.png\nhttp://x/b.jpg\ny",
                &HashMap::new(),
                &HashMap::new()
            ),
            "x\n\n\ny"
        );
    }

    #[test]
    fn strip_image_urls_removes_mapped_tokens() {
        let map = HashMap::from([("kek".to_string(), "http://x/kek.png".to_string())]);
        let regexes = compile_map_regexes(&map);
        assert_eq!(
            strip_image_urls("check this :kek: out", &map, &regexes),
            "check this out"
        );
    }

    #[test]
    fn over_limit_unknown_length_is_allowed() {
        assert!(!over_limit(None, 100));
        assert!(!over_limit(Some(100), 100));
        assert!(!over_limit(Some(99), 100));
        assert!(over_limit(Some(101), 100));
        assert!(!over_limit(Some(0), 0));
        assert!(!over_limit(Some(0), 1));
    }

    #[test]
    fn load_map_returns_empty_on_missing_file() {
        let map = load_map("/nonexistent/definitely/missing-map.json");
        assert!(map.is_empty());
    }
    #[test]
    fn collect_skips_share_pages_and_dedupes_discord_proxy() {
        let text = "https://klipy.com/gifs/rat-cute-cry https://static.klipy.com/ii/35ccce3d852f7995dd2da910f2abd795/12/4f/tsHVy4Ii.webp https://static.klipy.com/ii/35ccce3d852f7995dd2da910f2abd795/12/4f/KAtMi8BE.mp4 https://images-ext-1.discordapp.net/external/CgvnxTidgJMo0nJyuoDJ8bVAl0pNoPkUu9cvj6NdtLQ/https/static.klipy.com/ii/35ccce3d852f7995dd2da910f2abd795/12/4f/KAtMi8BE.mp4";
        let urls = collect_image_urls(text, &HashMap::new(), &HashMap::new());
        assert_eq!(
            urls,
            vec![
                "https://static.klipy.com/ii/35ccce3d852f7995dd2da910f2abd795/12/4f/KAtMi8BE.mp4".to_string(),
            ]
        );
    }

    #[test]
    fn collect_keeps_share_only_url_as_link_and_proxy_without_original() {
        let share = "https://klipy.com/gifs/yoshi-nuclear-bomb";
        assert!(collect_image_urls(share, &HashMap::new(), &HashMap::new()).is_empty());
        let share2 = "https://tenor.com/view/goober-opossum-possum-cute-animal-gif-27043288";
        assert!(collect_image_urls(share2, &HashMap::new(), &HashMap::new()).is_empty());
        let proxy = "https://images-ext-1.discordapp.net/external/xyz/https/static.klipy.com/a/b.mp4";
        assert_eq!(
            collect_image_urls(proxy, &HashMap::new(), &HashMap::new()),
            vec![proxy.to_string()]
        );
    }

    #[test]
    fn collect_keeps_still_preview_when_no_video_is_present() {
        let text = "https://static.klipy.com/ii/4493325008d34b7bf8cd6813cd5c1619/8a/48/lXzfpUROP3eFVSVdh.webp";
        assert_eq!(
            collect_image_urls(text, &HashMap::new(), &HashMap::new()),
            vec![text.to_string()]
        );
    }

    #[test]
    fn collect_prefers_the_signed_url_when_the_unsigned_duplicate_is_present() {
        let unsigned = "https://cdn.discordapp.com/attachments/1/2/3dgifmaker.gif";
        let signed = "https://cdn.discordapp.com/attachments/1/2/3dgifmaker.gif?ex=1&is=2&hm=3&";
        let text = format!("{unsigned} {signed}");
        assert_eq!(
            collect_image_urls(&text, &HashMap::new(), &HashMap::new()),
            vec![signed.to_string()]
        );
    }


    #[test]
    fn image_url_regex_matches_file_urls_with_media_extensions() {
        let re = image_url_regex();
        for u in [
            "file:///Users/me/My%20Images/fish_yank.webp",
            "file:///Users/me/catch.PNG",
            "file:///Users/me/catch.apng?cache=1",
            "file:///Users/me/catch.gif#frag",
            "file:///C:/Users/me/catch.jpg",
            "FILE:///tmp/catch.avif",
        ] {
            assert!(re.is_match(u), "should match {u}");
        }
        for u in [
            "file:///Users/me/notes.txt",
            "file:///Users/me/folder",
            "a.png",
        ] {
            assert!(!re.is_match(u), "should reject {u}");
        }
    }

    #[test]
    fn file_urls_extract_strip_and_apply_like_http_urls() {
        let file = "file:///Users/me/My%20Images/fish_yank.webp";
        let http = "https://host/catch.png";
        let text = format!("catch {file} and {http} now");
        assert_eq!(
            extract_image_urls(&text),
            vec![file.to_string(), http.to_string()]
        );
        assert_eq!(
            strip_image_urls(&text, &HashMap::new(), &HashMap::new()),
            "catch and now"
        );
        let out = apply_outside_image_urls(&text, |s| s.replace("catch", "fish"));
        assert_eq!(out, format!("fish {file} and {http} now"));
        let urls = collect_image_urls(&text, &HashMap::new(), &HashMap::new());
        assert!(urls.contains(&file.to_string()));
        assert!(urls.contains(&http.to_string()));
    }

    #[test]
    fn file_url_path_decodes_unix_windows_and_spaces() {
        assert_eq!(
            file_url_path("file:///Users/me/My%20Images/fish_yank.webp?x=1#frag")
                .unwrap()
                .to_string_lossy(),
            "/Users/me/My Images/fish_yank.webp"
        );
        assert_eq!(
            file_url_path("file:///C:/Users/me/My%20Images/fish_yank.webp")
                .unwrap()
                .to_string_lossy(),
            "C:/Users/me/My Images/fish_yank.webp"
        );
        assert!(file_url_path("https://host/a.png").is_none());
    }

    #[test]
    fn local_file_length_checks_metadata_only_for_file_urls() {
        let dir = std::env::temp_dir().join(format!(
            "cockatiel-web-file-gate-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("fish yank.webp");
        std::fs::write(&path, b"1234567890").unwrap();
        let url = format!("file://{}", path.to_string_lossy().replace(' ', "%20"));
        assert_eq!(local_file_length(&url), Some(10));
        assert_eq!(local_file_length("https://host/a.webp"), None);
        assert_eq!(
            local_file_length("file:///definitely/missing/cockatiel.png"),
            None
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn size_gate_handles_file_urls_without_http() {
        let dir = std::env::temp_dir().join(format!(
            "cockatiel-web-file-gate-async-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("catch.webp");
        std::fs::write(&path, b"1234567890").unwrap();
        let url = format!("file://{}", path.to_string_lossy());
        let missing = "file:///definitely/missing/cockatiel.png".to_string();

        let kept = size_gate(vec![url.clone(), missing.clone()], 100, Duration::from_millis(50)).await;
        assert_eq!(kept, vec![url.clone(), missing.clone()]);

        let dropped = size_gate(vec![url.clone(), missing], 5, Duration::from_millis(50)).await;
        assert_eq!(dropped, vec!["file:///definitely/missing/cockatiel.png".to_string()]);

        let _ = std::fs::remove_dir_all(&dir);
    }

}
