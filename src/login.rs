//! Platform OAuth login for the web-chat bridge.
//!
//! Unlike term-chat (which opens the browser itself via `open`), the bridge
//! returns a `login_url` frame over the WebSocket so the requesting browser can
//! `window.open` it. The loopback redirect listener is bound first, the URL is
//! announced, then the listener captures the redirect and the platform role
//! checks run before the identity is written through to the engine.

use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use futures_util::SinkExt;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Mutex;

use crate::auth::{AuthState, Roles};
use crate::config::WebChatConfig;
use crate::engine::EngineHandle;
use crate::server::BrowserSink;

type SharedSink = Arc<Mutex<BrowserSink>>;

fn redirect_uri(port: u16) -> String {
    format!("http://localhost:{}", port)
}

// ── Sink + redirect capture ───────────────────────────────────────────

async fn send_frame(sink: &SharedSink, frame: Value) -> Result<(), String> {
    let text = frame.to_string();
    sink.lock()
        .await
        .send(tokio_tungstenite::tungstenite::protocol::Message::Text(text))
        .await
        .map_err(|e| format!("send error: {e}"))
}

async fn send_html(socket: &mut tokio::net::TcpStream, body: &str) -> std::io::Result<()> {
    let resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    socket.write_all(resp.as_bytes()).await
}

fn extract_value(request: &str, param: &str) -> Option<String> {
    let marker = format!("?{}", param);
    let pos = request.find(&marker)?;
    let rest = &request[pos + marker.len()..];
    let end = rest.find(' ').unwrap_or(rest.len());
    let mut val = rest[..end].to_string();
    if let Some(amp) = val.find('&') {
        val.truncate(amp);
    }
    if val.is_empty() {
        None
    } else {
        Some(val)
    }
}

/// Bind the loopback redirect listener and tell the browser where to go.
async fn bind_and_announce(
    platform: &str,
    auth_url: &str,
    port: u16,
    sink: &SharedSink,
) -> Result<TcpListener, String> {
    let listener = TcpListener::bind(format!("127.0.0.1:{}", port))
        .await
        .map_err(|e| format!("could not bind localhost:{}: {}", port, e))?;
    send_frame(
        sink,
        serde_json::json!({
            "type": "login_url",
            "platform": platform,
            "url": auth_url,
        }),
    )
    .await?;
    Ok(listener)
}

/// Wait for the OAuth redirect back to the loopback listener. Handles both
/// `?code=`/`?token=` query redirects and the `#access_token=` fragment (via a
/// JS forwarding page) used by Twitch's implicit flow.
async fn capture_redirect(listener: &TcpListener, attempts: u32) -> Result<String, String> {
    let ok_html = "<html><body style='background:#0e0e10;color:#efeff1;font-family:system-ui,sans-serif;text-align:center;padding-top:120px;'><h1 style='color:#a970ff;'>Authentication successful!</h1><p>You can close this window and return to your browser.</p></body></html>";
    let error_html = "<html><body style='background:#0e0e10;color:#efeff1;font-family:system-ui,sans-serif;text-align:center;padding-top:120px;'><h1 style='color:#ff4f4f;'>Authentication failed</h1><p>Return to your browser.</p></body></html>";
    let landing_html = "<html><script>if(window.location.hash){var h=new URLSearchParams(window.location.hash.substring(1));var t=h.get('access_token')||h.get('token');if(t){window.location.href='/callback?token='+encodeURIComponent(t);}}</script><body style='background:#0e0e10;color:#efeff1;font-family:system-ui,sans-serif;text-align:center;padding-top:120px;'><h1 style='color:#a970ff;'>Authenticating...</h1></body></html>";

    for _ in 0..attempts {
        let (mut socket, _) = listener.accept().await.map_err(|e| e.to_string())?;
        let mut buf = [0; 8192];
        let n = socket.read(&mut buf).await.map_err(|e| e.to_string())?;
        let request = String::from_utf8_lossy(&buf[..n]).to_string();

        if request.contains("error=") {
            let _ = send_html(&mut socket, error_html).await;
            return Err("OAuth redirect contained an error".to_string());
        }
        if let Some(val) = extract_value(&request, "token=") {
            let _ = send_html(&mut socket, ok_html).await;
            return Ok(val);
        }
        if let Some(val) = extract_value(&request, "code=") {
            let _ = send_html(&mut socket, ok_html).await;
            return Ok(val);
        }

        // Fragment-based flow: serve the JS forwarder, then wait for /callback?token=
        let _ = send_html(&mut socket, landing_html).await;
        let (mut socket2, _) = listener.accept().await.map_err(|e| e.to_string())?;
        let mut buf2 = [0; 8192];
        let n2 = socket2.read(&mut buf2).await.map_err(|e| e.to_string())?;
        let request2 = String::from_utf8_lossy(&buf2[..n2]).to_string();
        if let Some(val) = extract_value(&request2, "token=") {
            let _ = send_html(&mut socket2, ok_html).await;
            return Ok(val);
        }
    }
    Err("timed out waiting for the OAuth redirect".to_string())
}

// ── PKCE helpers ───────────────────────────────────────────────────────

fn random_string(len: usize) -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let mut seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut out = String::new();
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-._~";
    while out.len() < len {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let idx = (seed >> 33) as usize % CHARS.len();
        out.push(CHARS[idx] as char);
    }
    out
}

fn pkce_pair() -> (String, String) {
    let verifier = random_string(64);
    let digest = Sha256::digest(verifier.as_bytes());
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest);
    (verifier, challenge)
}

// ── Twitch ─────────────────────────────────────────────────────────────

/// Twitch login: browser implicit-grant OAuth. Owner if the operator's user id
/// is the monitored channel's broadcaster id; mod if the channel appears in the
/// operator's moderated-channels list; send if the token has chat:edit.
async fn login_twitch(
    eng: &EngineHandle,
    cfg: &WebChatConfig,
    sink: &SharedSink,
) -> Result<AuthState, String> {
    let creds = eng.adapter_credentials("twitch-adapter").await?;
    let client_id = creds.get("client_id").cloned().unwrap_or_default();
    if client_id.is_empty() {
        return Err(
            "twitch-adapter has no client_id configured — set it via the TUI credential form"
                .to_string(),
        );
    }
    let channel = creds.get("channel").cloned().unwrap_or_default();

    let auth_url = format!(
        "https://id.twitch.tv/oauth2/authorize?client_id={}&redirect_uri={}&response_type=token&scope={}",
        client_id, redirect_uri(cfg.oauth_redirect_port), "user:read+chat:read+chat:edit"
    );
    let listener = bind_and_announce("twitch", &auth_url, cfg.oauth_redirect_port, sink).await?;
    let raw = capture_redirect(&listener, cfg.oauth_listener_attempts).await?;
    let token = raw.trim_start_matches("oauth:").to_string();

    let client = reqwest::Client::new();
    let val: serde_json::Value = client
        .get("https://id.twitch.tv/oauth2/validate")
        .header("Authorization", format!("OAuth {}", token))
        .timeout(Duration::from_secs(cfg.login_http_timeout_secs as u64))
        .send()
        .await
        .map_err(|e| format!("twitch validate failed: {}", e))?
        .json()
        .await
        .map_err(|e| format!("twitch validate parse failed: {}", e))?;

    let login = val
        .get("login")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let user_id = val
        .get("user_id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let scopes: Vec<String> = val
        .get("scopes")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|s| s.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();

    // Resolve the monitored channel -> broadcaster id.
    let mut broadcaster_id = String::new();
    if !channel.is_empty() {
        let users: serde_json::Value = client
            .get("https://api.twitch.tv/helix/users")
            .query(&[("login", channel.as_str())])
            .header("Authorization", format!("Bearer {}", token))
            .header("Client-Id", &client_id)
            .timeout(Duration::from_secs(cfg.login_http_timeout_secs as u64))
            .send()
            .await
            .map_err(|e| format!("twitch users failed: {}", e))?
            .json()
            .await
            .map_err(|e| format!("twitch users parse failed: {}", e))?;
        broadcaster_id = users
            .pointer("/data/0/id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
    }

    let mut verified = Roles::default();
    if !broadcaster_id.is_empty() && user_id == broadcaster_id {
        verified.is_owner = true;
    }
    let modch: serde_json::Value = client
        .get("https://api.twitch.tv/helix/moderation/channels")
        .header("Authorization", format!("Bearer {}", token))
        .header("Client-Id", &client_id)
        .timeout(Duration::from_secs(cfg.login_http_timeout_secs as u64))
        .send()
        .await
        .map_err(|e| format!("twitch moderated channels failed: {}", e))?
        .json()
        .await
        .map_err(|e| format!("twitch moderated channels parse failed: {}", e))?;
    if let Some(data) = modch.get("data").and_then(|v| v.as_array()) {
        for ch in data {
            if ch.get("broadcaster_id").and_then(|v| v.as_str()) == Some(broadcaster_id.as_str()) {
                verified.is_moderator = true;
            }
        }
    }

    Ok(AuthState {
        platform: "twitch".to_string(),
        handle: login,
        token,
        send_scope: scopes.iter().any(|s| s == "chat:edit"),
        verified,
        effective: Roles::default(),
    })
}

// ── Kick ───────────────────────────────────────────────────────────────

/// Kick login: OAuth authorization-code + PKCE. Mod-level if the token has
/// moderation:ban; send if it has chat:write. The OAuth token is the source of
/// truth for identity (resolved via the public API self-check).
async fn login_kick(
    eng: &EngineHandle,
    cfg: &WebChatConfig,
    sink: &SharedSink,
) -> Result<AuthState, String> {
    let creds = eng.adapter_credentials("kick-adapter").await?;
    let client_id = creds.get("client_id").cloned().unwrap_or_default();
    let client_secret = creds.get("client_secret").cloned().unwrap_or_default();
    if client_id.is_empty() || client_secret.is_empty() {
        return Err(
            "kick-adapter needs client_id + client_secret — set them via the TUI credential form"
                .to_string(),
        );
    }

    let (verifier, challenge) = pkce_pair();
    let auth_url = format!(
        "https://id.kick.com/oauth/authorize?response_type=code&client_id={}&redirect_uri={}&scope={}&code_challenge={}&code_challenge_method=S256&state={}",
        client_id, redirect_uri(cfg.oauth_redirect_port), "user:read+chat:write+moderation:ban", challenge, random_string(16)
    );
    let listener = bind_and_announce("kick", &auth_url, cfg.oauth_redirect_port, sink).await?;
    let code = capture_redirect(&listener, cfg.oauth_listener_attempts).await?;

    let client = reqwest::Client::new();
    let tok: serde_json::Value = client
        .post("https://id.kick.com/oauth/token")
        .form(&[
            ("grant_type", "authorization_code"),
            ("client_id", client_id.as_str()),
            ("client_secret", client_secret.as_str()),
            ("code", code.as_str()),
            (
                "redirect_uri",
                redirect_uri(cfg.oauth_redirect_port).as_str(),
            ),
            ("code_verifier", verifier.as_str()),
        ])
        .timeout(Duration::from_secs(cfg.login_http_timeout_secs as u64))
        .send()
        .await
        .map_err(|e| format!("kick token failed: {}", e))?
        .json()
        .await
        .map_err(|e| format!("kick token parse failed: {}", e))?;

    let access = tok
        .get("access_token")
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("kick token response missing access_token: {:?}", tok))?
        .to_string();
    let scopes: Vec<String> = tok
        .get("scope")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .split_whitespace()
        .map(String::from)
        .collect();

    let mut verified = Roles::default();
    if scopes.iter().any(|s| s == "moderation:ban") {
        verified.is_moderator = true;
    }
    let send_scope = scopes.iter().any(|s| s == "chat:write");

    // The OAuth token is the source of truth: resolve the channel it belongs to
    // via the public API self-check.
    let mut token_username = String::new();
    if let Ok(resp) = client
        .get("https://api.kick.com/public/v1/users")
        .header("Authorization", format!("Bearer {}", access))
        .timeout(Duration::from_secs(cfg.login_http_timeout_secs as u64))
        .send()
        .await
    {
        if let Ok(json) = resp.json::<serde_json::Value>().await {
            token_username = json
                .pointer("/data/0/username")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
        }
    }

    Ok(AuthState {
        platform: "kick".to_string(),
        handle: token_username,
        token: access,
        send_scope,
        verified,
        effective: Roles::default(),
    })
}

// ── YouTube ────────────────────────────────────────────────────────────

/// YouTube login: Google OAuth code flow. Owner if the operator's channel id
/// matches the monitored channel. Needs google_oauth_client_id/secret in
/// web_chat_config.json; mod/send perms fall back to the user database.
async fn login_youtube(
    eng: &EngineHandle,
    cfg: &WebChatConfig,
    sink: &SharedSink,
) -> Result<AuthState, String> {
    if cfg.google_oauth_client_id.is_empty() || cfg.google_oauth_client_secret.is_empty() {
        return Err("YouTube login requires google_oauth_client_id + google_oauth_client_secret in web_chat_config.json".to_string());
    }
    let scope = "https://www.googleapis.com/auth/youtube.force-ssl";
    let auth_url = format!(
        "https://accounts.google.com/o/oauth2/v2/auth?client_id={}&redirect_uri={}&response_type=code&scope={}&access_type=offline",
        cfg.google_oauth_client_id, redirect_uri(cfg.oauth_redirect_port), scope
    );
    let listener = bind_and_announce("youtube", &auth_url, cfg.oauth_redirect_port, sink).await?;
    let code = capture_redirect(&listener, cfg.oauth_listener_attempts).await?;

    let client = reqwest::Client::new();
    let tok: serde_json::Value = client
        .post("https://oauth2.googleapis.com/token")
        .form(&[
            ("code", code.as_str()),
            ("client_id", cfg.google_oauth_client_id.as_str()),
            ("client_secret", cfg.google_oauth_client_secret.as_str()),
            (
                "redirect_uri",
                redirect_uri(cfg.oauth_redirect_port).as_str(),
            ),
            ("grant_type", "authorization_code"),
        ])
        .timeout(Duration::from_secs(cfg.login_http_timeout_secs as u64))
        .send()
        .await
        .map_err(|e| format!("google token failed: {}", e))?
        .json()
        .await
        .map_err(|e| format!("google token parse failed: {}", e))?;

    let access = tok
        .get("access_token")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "google token response missing access_token".to_string())?
        .to_string();

    let me: serde_json::Value = client
        .get("https://www.googleapis.com/youtube/v3/channels")
        .query(&[("part", "id,snippet"), ("mine", "true")])
        .header("Authorization", format!("Bearer {}", access))
        .timeout(Duration::from_secs(cfg.login_http_timeout_secs as u64))
        .send()
        .await
        .map_err(|e| format!("youtube channels failed: {}", e))?
        .json()
        .await
        .map_err(|e| format!("youtube channels parse failed: {}", e))?;

    let my_channel = me
        .pointer("/items/0/id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let mut handle = me
        .pointer("/items/0/snippet/customUrl")
        .and_then(|v| v.as_str())
        .map(|s| s.trim_start_matches('@').to_string())
        .unwrap_or_else(|| {
            me.pointer("/items/0/snippet/title")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        });

    let mut verified = Roles::default();
    let creds = eng.adapter_credentials("youtube-adapter").await?;
    let monitored = creds.get("channel_id").cloned().unwrap_or_default();
    if !monitored.is_empty() && my_channel == monitored {
        verified.is_owner = true;
    }
    if handle.is_empty() {
        handle = my_channel;
    }

    Ok(AuthState {
        platform: "youtube".to_string(),
        handle,
        token: access,
        send_scope: false,
        verified,
        effective: Roles::default(),
    })
}

/// Perform a login for the given platform, then sync identity with the engine
/// (write-through) to get the effective roles.
pub async fn login_and_verify(
    eng: &EngineHandle,
    platform: &str,
    cfg: &WebChatConfig,
    sink: &SharedSink,
) -> Result<AuthState, String> {
    let mut state = match platform {
        "twitch" => login_twitch(eng, cfg, sink).await?,
        "kick" => login_kick(eng, cfg, sink).await?,
        "youtube" => login_youtube(eng, cfg, sink).await?,
        _ => return Err(format!("unknown platform '{}'", platform)),
    };
    if state.handle.is_empty() {
        return Err(format!(
            "could not determine your {} handle — log in again",
            platform
        ));
    }
    state.effective = eng
        .verify_identity(&state.platform, &state.handle, &state.verified)
        .await?;
    Ok(state)
}
