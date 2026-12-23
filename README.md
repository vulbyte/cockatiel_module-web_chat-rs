# web-chat

OBS browser-source chat overlay for Cockatiel. Replaces the laggy macOS window
capture of `term-chat` with a browser source: a Rust bridge connects to the
engine, and a single self-contained HTML page (`web/index.html`) renders the
feed. No HTTP server — OBS loads the page via `file://`.

> **\* Parity with term-chat.** This module is the browser-source counterpart of
> `term-chat`. Shared message data (username / name color / platform / rank +
> color / score / multiplier / merits / donation), mod actions
> (`mod_merit`, `mod_demerit`, `mod_timeout`, `mod_kick`, `mod_ban`), and
> login / role resolution (the 5-tier authority) must stay in parity. Browser-only
> presentation (avatars, head background colour, per-user idle animations,
> separate platform name/icon toggles) has no terminal equivalent, and web-chat
> intentionally does not render the demerit tag (demerits stay in the data).

## Command

`cargo run --release` (launched by the TUI supervisor; manifest:
`capabilities: postprocess`, `autostart: true`).

## Files

| File | Purpose |
|------|---------|
| `src/main.rs` | connects to the engine, runs the browser WebSocket server |
| `src/model.rs` | `MessagePostProcess` → JSON wire frames (`hello`/`message`/`status`) |
| `src/server.rs` | local WS listener; bidirectional commands (`login`/`logout`/`send`/`mod_*`/`user_meta`/`set_theme`/`set_theme_mode`) |
| `src/login.rs` | OAuth (Twitch/Kick/YouTube) + loopback redirect + platform checks |
| `src/auth.rs` | `Roles`/`AuthState` (5-tier authority), `can_send`/`can_moderate` |
| `src/themes.rs` | theme/font discovery (`web/themes/*.css`, `web/assets/fonts/fonts.json`) + live runtime state |
| `web/index.html` | the overlay (read-only, transparent) — load via `file://` in OBS |
| `web/style.css` | baseline styling + `--ck-*` theme contract (UA/SA/AV markers) |
| `web/themes/*.css` | selectable themes (each defines dark + light); `_template.css` is the author template |
| `web/assets/fonts/` | vendored fonts: `fonts.css`, `fonts.json`, `SOURCES.md`, submodules + bundled OFL files |
| `web/control.html` | operator control panel (login, send, mod actions) — NOT captured by OBS |
| `web-chat.json` | engine connection config |
| `web_chat_config.json` | runtime config (below) |
| `emoji_map.json` | token → emoji replacements |

## Config (`web_chat_config.json`)

| Key | Default | Meaning |
|-----|---------|---------|
| `ip` / `port` | `127.0.0.1` / `9735` | local WebSocket listener the browser connects to |
| `max_buffered` | `200` | history ring-buffer cap |
| `channel_allowlist` / `channel_denylist` | `[]` / `[]` | `platform:channel` / `platform:*` / `*`; deny wins |
| `emoji_enabled` / `emoji_map_path` | `true` / `emoji_map.json` | emoji token replacement |
| `image_enabled` | `true` | master toggle for embedding media/images; when off, image URLs stay inline in the message |
| `image_min_rank` | `0.5` | minimum 0–1 rank a user needs to embed images; set `null` for no gate; only checked when `image_enabled` is on. Canonical value lives in the module `config.json` `module_specific` (editable in the TUI); `web_chat_config.json` is the legacy fallback |
| `show_username`, `show_rank`, `show_rank_color`, `show_score`, `show_role_badges`, `show_color`, `show_status_color`, `abbreviate_numbers` | `true` | display toggles (forwarded to the overlay); `abbreviate_numbers` formats 1000+ values as `1k`/`170.5k` |
| `show_platform_name` / `show_platform_icon` | `false` / `false` | platform name / icon visibility (container shows if either is on) |
| `message_anim_intro` / `message_anim_outro` | `fade` / `fade` | per-message intro/outro animation (`none` disables) |
| `message_anim_intro_ms` / `message_anim_outro_ms` | `220` / `220` | intro/outro duration |
| `message_anim_settle_ms` | `0` | idle-animation settle time (`0` = never stop) |
| `message_anim_override` / `message_anim_override_type` | `false` / `drift` | force one idle animation for all users |
| `theme` | `default` | CSS theme slug (`web/themes/<slug>.css`); `default` keeps the baseline look |
| `theme_mode` | `dark` | `dark` or `light` variant; every theme defines both |
| `font_scale` | `1.0` | root font scale (clamped `0.5`–`3.0`); all sizes are `rem`, so the whole overlay scales |
| `message_fade_enabled` | `false` | fade out messages older than `message_fade_after_secs` using a theme-styled exit |
| `message_fade_after_secs` | `300` | age in seconds before a message fades/removes when `message_fade_enabled` is on |
| `user_refresh_secs` | `10` | how often the overlay re-queries per-user meta |
| `play_audio` | `true` | forward TTS audio clips to the overlay, which plays them in the browser source (capturable by OBS) |
| `max_audio_seconds` | `15` | hard cap on a clip's playback length (seconds); longer clips are skipped |
| `audio_volume` | `0.4` | playback volume (`0.0`–`1.0`) |
| `image_max_width` / `image_max_height` | `64` / `64` | pixel grid the source is downsampled to |
| `image_monochrome` | `false` | render images in grayscale |
| `image_ascii` | `false` | render images as monochrome ASCII art |
| `oauth_redirect_port` | `3000` | loopback OAuth callback port |
| `oauth_listener_attempts` / `login_http_timeout_secs` | `10` / `20` | OAuth retries / HTTP timeouts |
| `google_oauth_client_id` / `google_oauth_client_secret` | `""` | YouTube OAuth creds |

Images are downsampled to the `image_max_width` × `image_max_height` grid and can
optionally be rendered monochrome or ASCII-ified. Local `file://` image URLs
(including percent-encoded paths) are supported alongside http/https; local
files are size-checked via filesystem metadata and rendered directly as `<img>`
in the overlay. Animated GIF/APNG/WebP render natively in the browser.

Rank color comes from `rank_chart.json` (path injected via `COCKATIEL_RANK_CHART`).

## Per-user presentation

The user DB assigns every user a `head_background_color` (from a legible palette)
and a `message_animation` (`drift|slide-left|slide-right|slide-up|fade|pop`) at
creation, plus optional `avatar_url` and `accent_color`. The engine forwards them
per message and in `userdb_get_user_meta`; the overlay caches them and re-queries
`userdb_get_user_meta` every `user_refresh_secs` for on-screen users (permission
`userdb:read-meta`) so colour, avatar, accent, and animation changes apply without
waiting for a new message. Empty `avatar_url` falls back to the coloured initial;
an unset `accent_color` falls back to the complementary user colour.

## Themes

Themes are full stylesheets under `web/themes/` loaded after `style.css`. Each
theme defines both a dark and a light variant and overrides the `--ck-*` tokens
(plus custom tags directly for shapes/effects). Files are discovered at module
startup; `_template.css` documents the contract for new themes.

Bundled themes: `cardstock` (Deadlock/papercraft), `neon-rust` (Cyberpunk
terminal grunge), `ink-and-ember` (Hobbit ink & paper), `runestone` (D&D carved
stone), `cryo-terminal` (Alien Isolation CRT), `neon-rain`, `ashen-gold`,
`ink-hollow`, `phantom-red`, `abyss-bloom`, `miami-static`, `pixelvale`,
`flatline`, `margin`, `halftone`, `concrete-pop`, `aqua-gloss`, `blue-bubble`,
`thought-bubble` (cloud bubbles with a curved left tail), `meltdown`, `frosted-glass`, `engraved-steel`, `win11`, `os2027`, `kde6`,
`gnome50`, `cinnamon6`, `lazer`, `phantom-opal`, `abyss-explosion` (user-colour
abyss variant), `tombstone` (runestone marble/rough-stone variant), plus
`default` (baseline).

Numbered seasonal/game/pride themes: `02-gta`, `03-red-dead`, `05-halloween`,
`06-fireworks`, `07-winter`, `09-chinese-new-year`, `10-american-new-year`,
`11-valentines-day`, `12-earth-day`, `13-thanksgiving`, `14-holi`, `15-diwali`,
`16-pride-rainbow`, `17-pride-progress`, `18-pride-intersex`,
`19-pride-nonbinary`, `20-pride-lesbian`, `21-pride-bisexual`,
`22-pride-trans`, `23-pride-pansexual`, `24-pride-asexual`, `25-pride-gay`.
Pride flags use a slowly left-to-right scrolling, user-uuid7-tilted gradient on
the header and a plain black/white message body.

**Badge shelf.** Every message header shows a six-slot badge shelf
(`badge_1`…`badge_6`) even when the user has no badges equipped: empty slots
render as dashed placeholders in a fixed grid, so assigning a badge to a slot
keeps its position stable. The profile card shows the same six slots. Badge
cells and any badge images are enforced as fixed 1:1 squares (`aspect-ratio:
1 / 1`, equal rem width/height, `box-sizing: border-box` via the
`--ck-badge-cell-size`, `--ck-badge-slot-size`, and
`--ck-profile-badge-slot-size` tokens); themes restyle backgrounds and borders
without changing cell geometry.

**Live switching.** Moving the mouse over the overlay reveals a top bar with
previous/next theme (alphabetical), the theme name (click for the full list),
a dark/light toggle, a font picker, an animation on/off toggle (stored in
localStorage), and a Fade toggle for aged-message fade-out (off by default;
persisted via config). The bar uses fixed-width slots so selecting a theme never
shifts it. The bar hides 7 s after the last mouse interaction, fading over 3 s. Switching applies immediately, updates
`web_chat_config.json`, and broadcasts to every open overlay (no restart). A
manual edit to `web_chat_config.json` is also picked up by a 1 s mtime watcher.
In OBS this needs **Interact** mode; viewers never see the bar.

**Safe user colours (OKLab).** `style.css` derives per-message colours from the
user's raw colour with `color-mix(in oklab, …)`: backgrounds blend toward black
in dark mode / white in light mode (`--ck-user-bg`, `--ck-head-bg-actual`), while
texts blend toward white (dark) / black (light) (`--ck-user-fg`, username,
rank, permission pills). Rank/perm backgrounds follow the rank/role colours
safely, and `--ck-user-accent` provides the user's accent colour (or the
complementary colour as a fallback) for theme details such as borders, stripes,
pill outlines and header accents. The engine always reports the mineral rank
tier; roles are separate permission badges.

**Per-user seeding.** Each message gets deterministic seeded custom properties
derived from the user's UUID7: `--ck-seed`, `--ck-hue`, `--ck-rot`, `--ck-skew`,
`--ck-ox`, `--ck-oy`, `--ck-speed`, `--ck-delay`, `--ck-pattern`, and a cached
SVG-grain `--ck-grain`. Themes use these for unique per-user shapes, textures,
colours, and animation timing.

**Scaling.** `style.css` and every theme use `rem` only. `font_scale` (or any
root font-size change) scales the entire overlay proportionally. JS image
display sizes are converted to `rem`; the pixel buffer stays in device pixels.

**Fonts** live in `web/assets/fonts/` and are offline-only. Families with a
reasonable public repo are git submodules; the rest are bundled OFL files.
See `web/assets/fonts/SOURCES.md` for per-family sources and licenses. The
font picker sets a session/global `--ck-font` override over the theme default.

To add a theme: copy `web/themes/_template.css` to `web/themes/<slug>.css`,
restart the module so it is discovered, then select it from the hover bar or
set `"theme": "<slug>"`.

## OBS setup

1. Add a **Browser** source → `file:///…/web/index.html` (or the served URL),
   with "Local file" checked. The feed is bottom-pinned with no scrollbar and no
   user scrolling; overflow is clipped at the top (oldest messages).
2. Login: open `web/control.html` in your browser, click a platform login.
   Requires adapter client ids/secrets (Twitch/Kick) or Google OAuth creds
   (YouTube), and `http://localhost:3000` registered as a redirect URI.

## User accent color

The user profile's primary color is `head_background_color` (set via
`!user set color`): it drives the user-info/header background, avatar fallback
and `--ck-user-color`. The optional `accent_color` field (set via
`!user set accent`) drives the username text (`--ck-name-color`) and
`--ck-user-accent` accents. Unset accent falls back to the complementary user
colour. Both are exposed in enriched user CSS, message frames and
`userdb_get_user_meta`, and web-chat updates them live through `user_meta`.
