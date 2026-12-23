//! Local WebSocket listener that relays frames to browser overlays AND accepts
//! commands back from them (a `control.html` page: login, logout, send, mod).
//!
//! On accept we send the `hello` config frame, replay the message history, send
//! the current `auth` frame, then `select!` between live hub frames (outbound)
//! and inbound browser commands. No HTTP, no static serving — the HTML page is
//! opened by OBS via file://.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use cockatiel_client::proto::DatabaseQueryResult;
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::net::TcpListener;
use tokio::sync::{broadcast, Mutex, RwLock};
use tokio_tungstenite::tungstenite::protocol::Message as WsMessage;
use tracing::{info, warn};

use crate::auth::AuthState;
use crate::config::WebChatConfig;
use crate::engine::EngineHandle;
use crate::hub::Hub;
use crate::themes::{sanitize_theme, ThemeRuntime};
use crate::{login, model};

/// The browser overlay's sink (plain-TCP accept, no TLS — unlike the engine).
pub type BrowserSink = futures_util::stream::SplitSink<
    tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    WsMessage,
>;

type SharedSink = Arc<Mutex<BrowserSink>>;

/// Unique suffix per `user_meta` query so concurrent browsers do not consume
/// each other's `DatabaseQueryResult`s (the bridge matches results by id).
static META_QUERY_SEQ: AtomicU64 = AtomicU64::new(1);

/// Unique suffix per public-profile query (same rationale as META_QUERY_SEQ).
static PROFILE_QUERY_SEQ: AtomicU64 = AtomicU64::new(1);

/// A parsed, authorized browser command. Pure decision — no socket I/O.
#[derive(Debug, PartialEq)]
pub enum Command {
    Login { platform: String },
    Logout,
    Send {
        platform: String,
        text: String,
        allowed: bool,
    },
    Mod {
        query_id: String,
        target: Value,
        allowed: bool,
    },
    UserMeta {
        uuids: Vec<String>,
    },
    Profile {
        uuid7: String,
    },
    SetTheme {
        theme: String,
    },
    SetThemeMode {
        mode: String,
    },
    SetMessageFade {
        enabled: bool,
    },
}

/// Map a browser command JSON to a [`Command`], applying the auth gating and
/// building the mod target payload. `None` for unrecognized/malformed input.
pub fn dispatch_command(cmd: &Value, auth: &AuthState) -> Option<Command> {
    let ty = cmd.get("type").and_then(|v| v.as_str())?;
    match ty {
        "login" => {
            let platform = cmd
                .get("platform")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            Some(Command::Login { platform })
        }
        "logout" => Some(Command::Logout),
        "set_theme" => {
            let theme = cmd
                .get("theme")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            Some(Command::SetTheme { theme })
        }
        "set_theme_mode" => {
            let mode = cmd
                .get("mode")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            Some(Command::SetThemeMode { mode })
        }
        "set_message_fade" => {
            let enabled = cmd
                .get("enabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            Some(Command::SetMessageFade { enabled })
        }
        "user_meta" => {
            // No auth: the overlay only reads styling for users already on
            // screen. Gated by the engine's `userdb:read-meta` permission.
            let uuids: Vec<String> = cmd
                .get("uuids")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .take(200)
                        .map(|s| s.to_string())
                        .collect()
                })
                .unwrap_or_default();
            Some(Command::UserMeta { uuids })
        }
        "profile" => {
            // No auth: public profile lookup. Gated by the engine's
            // `userdb:read-profile` permission. Reject empty/garbage ids here
            // so the engine is never queried with an invalid reference.
            let uuid7 = cmd.get("uuid7").and_then(|v| v.as_str()).unwrap_or("");
            if !looks_like_uuid7(uuid7) {
                return None;
            }
            Some(Command::Profile {
                uuid7: uuid7.to_string(),
            })
        }
        "send" => {
            let platform = cmd
                .get("platform")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let text = cmd
                .get("text")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            Some(Command::Send {
                platform,
                text,
                allowed: auth.can_send(),
            })
        }
        "mod" => {
            let action = cmd.get("action").and_then(|v| v.as_str())?;
            let query_id = action_to_query_id(action)?;
            let platform = cmd
                .get("platform")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let handle = cmd
                .get("handle")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let mut target = serde_json::json!({ "platform": platform, "handle": handle });

            let uuid7 = cmd.get("uuid7").and_then(|v| v.as_str()).unwrap_or("");
            if looks_like_uuid7(uuid7) {
                target["uuid7"] = serde_json::json!(uuid7);
            }
            // duration_secs is only meaningful for mod_timeout.
            if query_id == "mod_timeout" {
                if let Some(secs) = cmd.get("duration_secs").and_then(|v| v.as_i64()) {
                    target["duration_secs"] = serde_json::json!(secs);
                }
            }

            Some(Command::Mod {
                query_id,
                target,
                allowed: auth.can_moderate(),
            })
        }
        _ => None,
    }
}

/// Validate a mod action string and return its engine query id.
fn action_to_query_id(action: &str) -> Option<String> {
    match action {
        "mod_merit" | "mod_demerit" | "mod_timeout" | "mod_kick" | "mod_ban" => {
            Some(action.to_string())
        }
        _ => None,
    }
}

/// A string looks like a uuid7 when it is 36 chars with 4 dashes.
fn looks_like_uuid7(s: &str) -> bool {
    s.len() == 36 && s.chars().filter(|c| *c == '-').count() == 4
}

/// Build a `{"type":"query_result",...}` frame.
fn query_result_frame(query_id: &str, success: bool, error: &str) -> Value {
    serde_json::json!({
        "type": "query_result",
        "query_id": query_id,
        "success": success,
        "error": error,
    })
}

/// Accept browser WebSocket connections forever. Binds `addr` (the local
/// `ip:port` the overlays dial); only the bind can fail.
pub async fn run(
    addr: &str,
    hub: Arc<Hub>,
    config: Arc<WebChatConfig>,
    engine_state: Arc<RwLock<EngineHandle>>,
    assets: Arc<crate::assets::AssetCache>,
    theme_runtime: Arc<RwLock<ThemeRuntime>>,
) -> std::io::Result<()> {
    let listener = TcpListener::bind(addr).await?;
    info!("[web] browser overlay listener on {addr}");

    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(pair) => pair,
            Err(e) => {
                warn!("[web] accept error: {e}");
                continue;
            }
        };
        let hub = Arc::clone(&hub);
        let config = Arc::clone(&config);
        let engine_state = Arc::clone(&engine_state);
        let assets = Arc::clone(&assets);
        let theme_runtime = Arc::clone(&theme_runtime);
        tokio::spawn(async move {
            if let Err(e) = serve_client(
                stream,
                peer,
                hub,
                config,
                engine_state,
                assets,
                theme_runtime,
            )
            .await
            {
                warn!("[web] client disconnected: {e}");
            }
        });
    }
}

async fn serve_client(
    stream: tokio::net::TcpStream,
    peer: std::net::SocketAddr,
    hub: Arc<Hub>,
    config: Arc<WebChatConfig>,
    engine_state: Arc<RwLock<EngineHandle>>,
    assets: Arc<crate::assets::AssetCache>,
    theme_runtime: Arc<RwLock<ThemeRuntime>>,
) -> Result<(), String> {
    let ws = tokio_tungstenite::accept_async(stream)
        .await
        .map_err(|e| format!("{peer}: ws handshake failed: {e}"))?;
    info!("[web] browser connected: {peer}");

    let (sink, mut read_half) = ws.split();
    let sink: SharedSink = Arc::new(Mutex::new(sink));

    // 1. Hello frame (config). Refresh discovered themes/fonts so files added
    // while the bridge is running show up on the next overlay connect/reload.
    let runtime = {
        let mut rt = theme_runtime.write().await;
        rt.themes = crate::themes::list_themes();
        rt.fonts = crate::themes::list_fonts();
        if !rt.themes.iter().any(|t| t == &rt.theme) {
            rt.theme = "default".to_string();
        }
        rt.clone()
    };
    send_text(&sink, model::hello_frame(&config, &runtime).to_string())
        .await
        .map_err(|e| format!("{peer}: {e}"))?;

    // 2. Replay history, oldest -> newest.
    for msg in hub.snapshot().await {
        send_text(&sink, msg.to_string())
            .await
            .map_err(|e| format!("{peer}: {e}"))?;
    }

    // 3. Current auth state.
    let auth_frame = hub.auth().await.to_auth_frame();
    send_text(&sink, auth_frame.to_string())
        .await
        .map_err(|e| format!("{peer}: {e}"))?;

    // 4. Live frames <-> inbound commands.
    let mut rx = hub.subscribe();
    loop {
        tokio::select! {
            frame = rx.recv() => {
                match frame {
                    Ok(f) => send_text(&sink, f)
                        .await
                        .map_err(|e| format!("{peer}: {e}"))?,
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            inbound = read_half.next() => {
                match inbound {
                    Some(Ok(WsMessage::Text(text))) => {
                        handle_command(
                            &text,
                            &sink,
                            peer,
                            &hub,
                            &config,
                            &engine_state,
                            &assets,
                            &theme_runtime,
                        )
                        .await
                        .map_err(|e| format!("{peer}: {e}"))?;
                    }
                    Some(Ok(WsMessage::Close(_))) | None => break,
                    Some(Ok(_)) => {}
                    Some(Err(_)) => break,
                }
            }
        }
    }

    Ok(())
}

async fn send_text(sink: &SharedSink, text: String) -> Result<(), String> {
    let mut s = sink.lock().await;
    s.send(WsMessage::Text(text))
        .await
        .map_err(|e| format!("send: {e}"))
}

/// Turn an engine profile query result into a browser `profile` frame. The
/// engine payload is `{ success, user, achievements, unlocks, equipped }`;
/// forward those fields defensively and normalize errors to `success: false`.
fn profile_result_frame(result: Result<DatabaseQueryResult, String>) -> Value {
    let error_frame = |error: String| {
        serde_json::json!({
            "type": "profile",
            "success": false,
            "user": null,
            "achievements": [],
            "unlocks": [],
            "equipped": [],
            "error": error,
        })
    };
    match result {
        Ok(resp) if !resp.success => error_frame(resp.error),
        Ok(resp) => match serde_json::from_slice::<Value>(&resp.result_blob) {
            Ok(json) => serde_json::json!({
                "type": "profile",
                "success": json.get("success").and_then(|v| v.as_bool()).unwrap_or(true),
                "user": json.get("user").cloned().unwrap_or(Value::Null),
                "achievements": json
                    .get("achievements")
                    .cloned()
                    .unwrap_or_else(|| serde_json::json!([])),
                "unlocks": json
                    .get("unlocks")
                    .cloned()
                    .unwrap_or_else(|| serde_json::json!([])),
                "equipped": json
                    .get("equipped")
                    .cloned()
                    .unwrap_or_else(|| serde_json::json!([])),
                "error": json
                    .get("error")
                    .cloned()
                    .unwrap_or_else(|| serde_json::json!("")),
            }),
            Err(e) => error_frame(format!("bad profile response: {e}")),
        },
        Err(e) => error_frame(e),
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_command(
    text: &str,
    sink: &SharedSink,
    peer: std::net::SocketAddr,
    hub: &Arc<Hub>,
    config: &Arc<WebChatConfig>,
    engine_state: &Arc<RwLock<EngineHandle>>,
    assets: &Arc<crate::assets::AssetCache>,
    theme_runtime: &Arc<RwLock<ThemeRuntime>>,
) -> Result<(), String> {
    let cmd: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(_) => return Ok(()),
    };
    let auth = hub.auth().await;
    let Some(command) = dispatch_command(&cmd, &auth) else {
        return Ok(());
    };

    match command {
        Command::Login { platform } => {
            let engine = engine_state.read().await.clone();
            let hub = Arc::clone(hub);
            let config = Arc::clone(config);
            let sink = Arc::clone(sink);
            tokio::spawn(async move {
                match login::login_and_verify(&engine, &platform, &config, &sink).await {
                    Ok(state) => {
                        hub.set_auth(state.clone()).await;
                        hub.broadcast_frame(state.to_auth_frame());
                    }
                    Err(e) => {
                        warn!("[web] login failed: {e}");
                        let _ = send_text(&sink, query_result_frame("login", false, &e).to_string())
                            .await;
                    }
                }
            });
        }
        Command::Logout => {
            hub.set_auth(AuthState::default()).await;
            let frame = hub.auth().await.to_auth_frame();
            hub.broadcast_frame(frame.clone());
            send_text(sink, frame.to_string())
                .await
                .map_err(|e| format!("{peer}: {e}"))?;
        }
        Command::SetTheme { theme } => {
            let Some(name) = sanitize_theme(&theme) else {
                return Ok(());
            };
            let (chosen, mode, fade) = {
                let mut rt = theme_runtime.write().await;
                if !rt.themes.iter().any(|t| t == &name) {
                    return Ok(());
                }
                rt.theme = name;
                (rt.theme.clone(), rt.theme_mode.clone(), rt.message_fade_enabled)
            };
            crate::config::persist_theme_choice(&chosen, &mode);
            hub.broadcast_frame(model::theme_frame(&chosen, &mode, fade));
        }
        Command::SetThemeMode { mode } => {
            let normalized = ThemeRuntime::normalize_mode(&mode);
            let (theme, mode, fade) = {
                let mut rt = theme_runtime.write().await;
                rt.theme_mode = normalized;
                (rt.theme.clone(), rt.theme_mode.clone(), rt.message_fade_enabled)
            };
            crate::config::persist_theme_choice(&theme, &mode);
            hub.broadcast_frame(model::theme_frame(&theme, &mode, fade));
        }
        Command::SetMessageFade { enabled } => {
            let (theme, mode, fade) = {
                let mut rt = theme_runtime.write().await;
                rt.message_fade_enabled = enabled;
                (rt.theme.clone(), rt.theme_mode.clone(), rt.message_fade_enabled)
            };
            crate::config::persist_message_fade(fade);
            hub.broadcast_frame(model::theme_frame(&theme, &mode, fade));
        }
        Command::UserMeta { uuids } => {
            // Query off the select loop so a slow engine never stalls frames.
            let engine = engine_state.read().await.clone();
            let sink = Arc::clone(sink);
            let assets = Arc::clone(assets);
            tokio::spawn(async move {
                let payload = serde_json::json!({ "uuids": uuids }).to_string();
                let query_id = format!(
                    "userdb_get_user_meta:{}",
                    META_QUERY_SEQ.fetch_add(1, Ordering::Relaxed)
                );
                let mut frame = match engine.db_query(&query_id, &payload).await {
                    Ok(resp) => match serde_json::from_slice::<Value>(&resp.result_blob) {
                        Ok(json) => {
                            let users = json
                                .get("users")
                                .cloned()
                                .unwrap_or_else(|| serde_json::json!([]));
                            serde_json::json!({ "type": "user_meta", "users": users })
                        }
                        Err(e) => serde_json::json!({
                            "type": "user_meta",
                            "users": [],
                            "error": format!("bad user_meta response: {e}"),
                        }),
                    },
                    Err(e) => serde_json::json!({
                        "type": "user_meta",
                        "users": [],
                        "error": e,
                    }),
                };
                assets.localize_users(&mut frame);
                let _ = send_text(&sink, frame.to_string()).await;
            });
        }
        Command::Profile { uuid7 } => {
            // Query off the select loop so a slow engine never stalls frames.
            let engine = engine_state.read().await.clone();
            let sink = Arc::clone(sink);
            let assets = Arc::clone(assets);
            tokio::spawn(async move {
                let payload = serde_json::json!({ "uuid7": uuid7 }).to_string();
                let query_id = format!(
                    "userdb_get_profile:{}",
                    PROFILE_QUERY_SEQ.fetch_add(1, Ordering::Relaxed)
                );
                let mut frame = profile_result_frame(engine.db_query(&query_id, &payload).await);
                if frame["success"].as_bool() == Some(true) {
                    if let Some(user) = frame.get_mut("user") {
                        assets.localize(user);
                    }
                }
                let _ = send_text(&sink, frame.to_string()).await;
            });
        }
        Command::Send {
            platform,
            text: body,
            allowed,
        } => {
            if !allowed {
                let frame = query_result_frame("send", false, "not allowed to send — log in");
                send_text(sink, frame.to_string())
                    .await
                    .map_err(|e| format!("{peer}: {e}"))?;
                return Ok(());
            }
            let engine = engine_state.read().await.clone();
            let actor = Some((auth.platform.as_str(), auth.handle.as_str()));
            let frame = match engine.send_message(&platform, &body, actor).await {
                Ok(()) => query_result_frame("send", true, ""),
                Err(e) => query_result_frame("send", false, &e),
            };
            send_text(sink, frame.to_string())
                .await
                .map_err(|e| format!("{peer}: {e}"))?;
        }
        Command::Mod {
            query_id,
            target,
            allowed,
        } => {
            if !allowed {
                let frame = query_result_frame(&query_id, false, "not allowed to moderate — log in");
                send_text(sink, frame.to_string())
                    .await
                    .map_err(|e| format!("{peer}: {e}"))?;
                return Ok(());
            }
            let engine = engine_state.read().await.clone();
            let actor = Some((auth.platform.as_str(), auth.handle.as_str()));
            let frame = match engine.mod_action(&query_id, &target, actor).await {
                Ok(resp) => query_result_frame(&query_id, resp.success, &resp.error),
                Err(e) => query_result_frame(&query_id, false, &e),
            };
            send_text(sink, frame.to_string())
                .await
                .map_err(|e| format!("{peer}: {e}"))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::Roles;

    async fn recv_until<S>(
        ws: &mut tokio_tungstenite::WebSocketStream<S>,
        pred: impl Fn(&Value) -> bool,
    ) -> Value
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    {
        use futures_util::StreamExt;
        loop {
            let msg = tokio::time::timeout(std::time::Duration::from_secs(3), ws.next())
                .await
                .expect("timed out waiting for browser frame")
                .expect("browser ws ended")
                .expect("browser ws error");
            if let WsMessage::Text(text) = msg {
                if let Ok(v) = serde_json::from_str::<Value>(&text) {
                    if pred(&v) {
                        return v;
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn hub_buffers_and_broadcasts_message_frames() {
        let hub = Hub::new(2);
        let mut rx = hub.subscribe();
        hub.publish_message(serde_json::json!({"type":"message","id":"a"}))
            .await;
        let got = tokio::time::timeout(std::time::Duration::from_secs(1), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(got.contains("\"id\":\"a\""), "live subscriber got {got}");
        hub.publish_message(serde_json::json!({"type":"message","id":"b"}))
            .await;
        hub.publish_message(serde_json::json!({"type":"message","id":"c"}))
            .await;
        let snap = hub.snapshot().await;
        assert_eq!(snap.len(), 2, "history is capped at max_buffered");
        assert_eq!(snap[0]["id"], "b");
        assert_eq!(snap[1]["id"], "c");
        // A status frame is broadcast but NOT added to message history.
        hub.broadcast_frame(serde_json::json!({"type":"status"}));
        assert_eq!(hub.snapshot().await.len(), 2);
    }

    #[tokio::test]
    async fn browser_client_receives_history_and_live_messages() {
        use crate::assets::AssetCache;
        use crate::engine::EngineHandle;

        // A dummy engine socket backs EngineHandle::new (the browser test does
        // not issue engine commands).
        let engine_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap();
        let engine_addr = engine_listener.local_addr().unwrap();
        let engine_accept = tokio::spawn(async move {
            let (stream, _) = engine_listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            use futures_util::StreamExt;
            while let Some(Ok(_)) = ws.next().await {}
        });
        let (engine_ws, _) = tokio_tungstenite::connect_async(format!("ws://{engine_addr}"))
            .await
            .unwrap();
        let (engine_sink, mut engine_read) = engine_ws.split();
        use futures_util::StreamExt;
        tokio::spawn(async move {
            while let Some(Ok(_)) = engine_read.next().await {}
        });
        let engine_state = Arc::new(RwLock::new(EngineHandle::new(
            String::new(),
            String::new(),
            String::new(),
            engine_sink,
        )));

        let config = Arc::new(WebChatConfig {
            ip: "127.0.0.1".to_string(),
            avatar_cache_dir: std::env::temp_dir()
                .join(format!("ckt-wc-assets-{}", uuid::Uuid::now_v7()))
                .to_string_lossy()
                .to_string(),
            ..Default::default()
        });
        let hub = Hub::new(16);
        let assets = AssetCache::new(&config);
        let theme_runtime = Arc::new(RwLock::new(ThemeRuntime::load(&config)));

        // Publish a message BEFORE any browser connects: it must be replayed
        // from history when the overlay connects.
        hub.publish_message(serde_json::json!({
            "type": "message", "id": "hist-1", "content": "from history"
        }))
        .await;

        // Free port for the browser listener.
        let probe = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap();
        let addr = probe.local_addr().unwrap();
        drop(probe);
        let spawn_hub = Arc::clone(&hub);
        let spawn_cfg = Arc::clone(&config);
        let spawn_engine = Arc::clone(&engine_state);
        let spawn_assets = Arc::clone(&assets);
        let spawn_themes = Arc::clone(&theme_runtime);
        let server = tokio::spawn(async move {
            let _ = run(
                &addr.to_string(),
                spawn_hub,
                spawn_cfg,
                spawn_engine,
                spawn_assets,
                spawn_themes,
            )
            .await;
        });

        // Connect a browser client (retry until the listener is accepting).
        let url = format!("ws://{addr}");
        let mut browser = None;
        for _ in 0..50 {
            if let Ok((ws, _)) = tokio_tungstenite::connect_async(url.as_str()).await {
                browser = Some(ws);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let mut browser = browser.expect("browser could not connect to web-chat server");

        // 1. The overlay receives the hello config frame.
        let hello = recv_until(&mut browser, |v| v["type"] == "hello").await;
        assert!(hello["config"]["theme"].is_string(), "hello carries theme config");

        // 2. The message published before connect is replayed from history.
        let hist = recv_until(
            &mut browser,
            |v| v["type"] == "message" && v["id"] == "hist-1",
        )
        .await;
        assert_eq!(hist["content"], "from history");

        // 3. A message published AFTER connect is delivered live.
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        hub.publish_message(serde_json::json!({
            "type": "message", "id": "live-1", "content": "live message"
        }))
        .await;
        let live = recv_until(
            &mut browser,
            |v| v["type"] == "message" && v["id"] == "live-1",
        )
        .await;
        assert_eq!(live["content"], "live message");

        server.abort();
        engine_accept.abort();
        let _ = std::fs::remove_dir_all(&config.avatar_cache_dir);
    }

    fn moderator_auth() -> AuthState {
        AuthState {
            platform: "twitch".to_string(),
            handle: "somehandle".to_string(),
            token: "token".to_string(),
            send_scope: false,
            verified: Roles::default(),
            effective: Roles {
                is_sponsor: false,
                is_moderator: true,
                is_admin: false,
                is_owner: false,
            },
        }
    }

    #[test]
    fn action_mapping_is_exact() {
        assert_eq!(action_to_query_id("mod_ban").as_deref(), Some("mod_ban"));
        assert_eq!(
            action_to_query_id("mod_merit").as_deref(),
            Some("mod_merit")
        );
        assert_eq!(
            action_to_query_id("mod_demerit").as_deref(),
            Some("mod_demerit")
        );
        assert_eq!(
            action_to_query_id("mod_timeout").as_deref(),
            Some("mod_timeout")
        );
        assert_eq!(action_to_query_id("mod_kick").as_deref(), Some("mod_kick"));
        assert_eq!(action_to_query_id("mod_unban"), None);
        assert_eq!(action_to_query_id(""), None);
    }

    #[test]
    fn uuid7_filter_rejects_garbage_and_accepts_shape() {
        assert!(looks_like_uuid7(
            "018f0000-0000-7000-8000-000000000000"
        ));
        assert!(!looks_like_uuid7("not-a-uuid"));
        assert!(!looks_like_uuid7("018f0000-0000-7000-8000"));
        assert!(!looks_like_uuid7(""));
    }

    #[test]
    fn login_command_parses_platform() {
        let cmd = serde_json::json!({ "type": "login", "platform": "twitch" });
        assert_eq!(
            dispatch_command(&cmd, &AuthState::default()),
            Some(Command::Login {
                platform: "twitch".to_string()
            })
        );
    }

    #[test]
    fn logout_parses() {
        let cmd = serde_json::json!({ "type": "logout" });
        assert_eq!(
            dispatch_command(&cmd, &AuthState::default()),
            Some(Command::Logout)
        );
    }

    #[test]
    fn unknown_type_is_none() {
        let cmd = serde_json::json!({ "type": "bogus" });
        assert_eq!(dispatch_command(&cmd, &AuthState::default()), None);
    }

    #[test]
    fn send_is_gated_by_can_send() {
        let cmd = serde_json::json!({ "type": "send", "platform": "twitch", "text": "hi" });
        // Logged out: denied.
        assert_eq!(
            dispatch_command(&cmd, &AuthState::default()),
            Some(Command::Send {
                platform: "twitch".to_string(),
                text: "hi".to_string(),
                allowed: false,
            })
        );
        // Moderator: allowed.
        assert_eq!(
            dispatch_command(&cmd, &moderator_auth()),
            Some(Command::Send {
                platform: "twitch".to_string(),
                text: "hi".to_string(),
                allowed: true,
            })
        );
    }

    #[test]
    fn mod_builds_target_with_uuid7() {
        let cmd = serde_json::json!({
            "type": "mod",
            "action": "mod_ban",
            "platform": "twitch",
            "handle": "someuser",
            "uuid7": "018f0000-0000-7000-8000-000000000000",
        });
        match dispatch_command(&cmd, &moderator_auth()) {
            Some(Command::Mod {
                query_id,
                target,
                allowed,
            }) => {
                assert_eq!(query_id, "mod_ban");
                assert!(allowed);
                assert_eq!(target["platform"], "twitch");
                assert_eq!(target["handle"], "someuser");
                assert_eq!(target["uuid7"], "018f0000-0000-7000-8000-000000000000");
                assert!(target.get("duration_secs").is_none());
            }
            other => panic!("expected Mod, got {other:?}"),
        }
    }

    #[test]
    fn mod_ignores_non_uuid7_and_drops_duration_for_non_timeout() {
        let cmd = serde_json::json!({
            "type": "mod",
            "action": "mod_ban",
            "platform": "twitch",
            "handle": "someuser",
            "uuid7": "not-a-uuid",
            "duration_secs": 600,
        });
        match dispatch_command(&cmd, &moderator_auth()) {
            Some(Command::Mod { target, .. }) => {
                assert!(target.get("uuid7").is_none());
                // duration_secs dropped for mod_ban.
                assert!(target.get("duration_secs").is_none());
            }
            other => panic!("expected Mod, got {other:?}"),
        }
    }

    #[test]
    fn mod_timeout_keeps_duration_secs() {
        let cmd = serde_json::json!({
            "type": "mod",
            "action": "mod_timeout",
            "platform": "twitch",
            "handle": "someuser",
            "duration_secs": 600,
        });
        match dispatch_command(&cmd, &moderator_auth()) {
            Some(Command::Mod {
                query_id, target, ..
            }) => {
                assert_eq!(query_id, "mod_timeout");
                assert_eq!(target["duration_secs"], 600);
            }
            other => panic!("expected Mod, got {other:?}"),
        }
    }

    #[test]
    fn mod_is_gated_by_can_moderate() {
        let cmd = serde_json::json!({
            "type": "mod",
            "action": "mod_kick",
            "platform": "twitch",
            "handle": "someuser",
        });
        // Logged out: denied but target still built.
        match dispatch_command(&cmd, &AuthState::default()) {
            Some(Command::Mod {
                query_id, allowed, ..
            }) => {
                assert_eq!(query_id, "mod_kick");
                assert!(!allowed);
            }
            other => panic!("expected Mod, got {other:?}"),
        }
        // Moderator: allowed.
        match dispatch_command(&cmd, &moderator_auth()) {
            Some(Command::Mod { allowed, .. }) => assert!(allowed),
            other => panic!("expected Mod, got {other:?}"),
        }
    }

    #[test]
    fn unknown_mod_action_is_none() {
        let cmd = serde_json::json!({
            "type": "mod",
            "action": "mod_nuke",
            "platform": "twitch",
            "handle": "someuser",
        });
        assert_eq!(dispatch_command(&cmd, &moderator_auth()), None);
    }

    #[test]
    fn user_meta_parses_without_auth_and_drops_malformed() {
        let cmd = serde_json::json!({
            "type": "user_meta",
            "uuids": ["u1", "", 42, "u2"],
        });
        assert_eq!(
            dispatch_command(&cmd, &AuthState::default()),
            Some(Command::UserMeta {
                uuids: vec!["u1".to_string(), "u2".to_string()]
            })
        );
        // Missing / non-array uuids -> empty list.
        let cmd = serde_json::json!({ "type": "user_meta" });
        assert_eq!(
            dispatch_command(&cmd, &AuthState::default()),
            Some(Command::UserMeta { uuids: Vec::new() })
        );
    }

    #[test]
    fn user_meta_caps_at_200() {
        let uuids: Vec<String> = (0..250).map(|i| format!("u{i}")).collect();
        let cmd = serde_json::json!({ "type": "user_meta", "uuids": uuids });
        match dispatch_command(&cmd, &AuthState::default()) {
            Some(Command::UserMeta { uuids }) => assert_eq!(uuids.len(), 200),
            other => panic!("expected UserMeta, got {other:?}"),
        }
    }

    #[test]
    fn set_theme_parses_raw_string() {
        let cmd = serde_json::json!({ "type": "set_theme", "theme": "neon-rust" });
        assert_eq!(
            dispatch_command(&cmd, &AuthState::default()),
            Some(Command::SetTheme {
                theme: "neon-rust".to_string()
            })
        );
        // Missing theme -> empty string (sanitized later in the handler).
        let cmd = serde_json::json!({ "type": "set_theme" });
        assert_eq!(
            dispatch_command(&cmd, &AuthState::default()),
            Some(Command::SetTheme {
                theme: String::new()
            })
        );
    }

    #[test]
    fn set_theme_mode_parses_raw_string() {
        let cmd = serde_json::json!({ "type": "set_theme_mode", "mode": "light" });
        assert_eq!(
            dispatch_command(&cmd, &AuthState::default()),
            Some(Command::SetThemeMode {
                mode: "light".to_string()
            })
        );
        let cmd = serde_json::json!({ "type": "set_theme_mode" });
        assert_eq!(
            dispatch_command(&cmd, &AuthState::default()),
            Some(Command::SetThemeMode {
                mode: String::new()
            })
        );
    }

    #[test]
    fn set_message_fade_parses_bool() {
        let cmd = serde_json::json!({ "type": "set_message_fade", "enabled": true });
        assert_eq!(
            dispatch_command(&cmd, &AuthState::default()),
            Some(Command::SetMessageFade { enabled: true })
        );
        let cmd = serde_json::json!({ "type": "set_message_fade", "enabled": false });
        assert_eq!(
            dispatch_command(&cmd, &AuthState::default()),
            Some(Command::SetMessageFade { enabled: false })
        );
        let cmd = serde_json::json!({ "type": "set_message_fade" });
        assert_eq!(
            dispatch_command(&cmd, &AuthState::default()),
            Some(Command::SetMessageFade { enabled: false })
        );
    }

    #[test]
    fn query_result_frame_shape() {
        let f = query_result_frame("mod_ban", true, "");
        assert_eq!(f["type"], "query_result");
        assert_eq!(f["query_id"], "mod_ban");
        assert_eq!(f["success"], true);
        assert_eq!(f["error"], "");
    }

    #[test]
    fn profile_command_requires_uuid7_shape() {
        let cmd = serde_json::json!({
            "type": "profile",
            "uuid7": "018f0000-0000-7000-8000-000000000000",
            "extra": "ignored",
        });
        assert_eq!(
            dispatch_command(&cmd, &AuthState::default()),
            Some(Command::Profile {
                uuid7: "018f0000-0000-7000-8000-000000000000".to_string()
            })
        );
        for bad in [
            serde_json::json!({ "type": "profile" }),
            serde_json::json!({ "type": "profile", "uuid7": "" }),
            serde_json::json!({ "type": "profile", "uuid7": "nope" }),
            serde_json::json!({ "type": "profile", "uuid7": 42 }),
        ] {
            assert_eq!(dispatch_command(&bad, &AuthState::default()), None);
        }
    }

    #[test]
    fn profile_result_frame_forwards_engine_payload() {
        let blob = serde_json::json!({
            "success": true,
            "user": { "uuid7": "u", "username": "vulbyte" },
            "achievements": [{ "achievement_id": "a1" }],
            "unlocks": [{ "unlock_id": "k1" }],
            "equipped": [{ "slot": "badge_1", "unlock_id": "k1" }],
        });
        let frame = profile_result_frame(Ok(DatabaseQueryResult {
            query_id: "userdb_get_profile:1".to_string(),
            success: true,
            error: String::new(),
            result_blob: serde_json::to_vec(&blob).unwrap(),
        }));
        assert_eq!(frame["type"], "profile");
        assert_eq!(frame["success"], true);
        assert_eq!(frame["user"]["username"], "vulbyte");
        assert_eq!(frame["achievements"][0]["achievement_id"], "a1");
        assert_eq!(frame["unlocks"][0]["unlock_id"], "k1");
        assert_eq!(frame["equipped"][0]["slot"], "badge_1");
        assert_eq!(frame["error"], "");

        let failed = profile_result_frame(Ok(DatabaseQueryResult {
            query_id: "userdb_get_profile:2".to_string(),
            success: false,
            error: "User not found".to_string(),
            result_blob: Vec::new(),
        }));
        assert_eq!(failed["type"], "profile");
        assert_eq!(failed["success"], false);
        assert!(failed["user"].is_null());
        assert_eq!(failed["error"], "User not found");

        let transport = profile_result_frame(Err("timed out".to_string()));
        assert_eq!(transport["success"], false);
        assert_eq!(transport["error"], "timed out");

        let bad = profile_result_frame(Ok(DatabaseQueryResult {
            query_id: "userdb_get_profile:3".to_string(),
            success: true,
            error: String::new(),
            result_blob: b"not json".to_vec(),
        }));
        assert_eq!(bad["success"], false);
        assert!(bad["error"].as_str().unwrap().contains("bad profile response"));
    }
}
