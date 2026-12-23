#![recursion_limit = "256"]

mod assets;
mod auth;
mod config;
mod engine;
mod hub;
mod images;
mod login;
mod model;
mod rank_chart;
mod server;
mod themes;

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::RwLock;
use tracing::{info, warn, Level};
use tracing_subscriber::FmtSubscriber;

use cockatiel_client::proto::container_for_engine::Payload as EnginePayload;
use cockatiel_client::proto::container_for_module::Payload as ModulePayload;
use cockatiel_client::proto::*;
use futures_util::StreamExt;
use prost::Message as ProstMessage;
use tokio_tungstenite::tungstenite::protocol::Message as WsMessage;

use config::WebChatConfig;
use engine::EngineHandle;
use hub::Hub;

async fn connect_engine() -> Result<cockatiel_client::CockatielClient, String> {
    cockatiel_client::CockatielClient::connect("web-chat.json").await
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let subscriber = FmtSubscriber::builder()
        .with_max_level(Level::WARN)
        .with_ansi(false)
        .with_writer(std::io::stderr)
        .finish();
    tracing::subscriber::set_global_default(subscriber).unwrap();

    let config = WebChatConfig::load_or_default();
    let theme_runtime = Arc::new(RwLock::new(themes::ThemeRuntime::load(&config)));
    let emoji_map = if config.emoji_enabled {
        model::load_emoji_map(&config.emoji_map_path)
    } else {
        std::collections::HashMap::new()
    };
    let image_map = images::load_map(&config.image_map_path);
    let image_regexes = images::compile_map_regexes(&image_map);

    // Avatar asset pipeline: disk cache + local HTTP server. Rewrites frames'
    // avatar_url to local URLs and serves/fetches lazily, with TTL eviction.
    let assets = assets::AssetCache::new(&config);
    {
        let a = std::sync::Arc::clone(&assets);
        tokio::spawn(async move {
            if let Err(e) = a.run_server().await {
                tracing::warn!("avatar asset server failed: {e}");
            }
        });
    }
    {
        let a = std::sync::Arc::clone(&assets);
        tokio::spawn(async move {
            loop {
                a.evict().await;
                tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
            }
        });
    }

    let hub = Hub::new(config.max_buffered);

    // Config watcher: pick up theme/theme_mode edits from disk and broadcast a
    // live `theme` frame. Never writes the config back (no feedback loop).
    {
        let hub = Arc::clone(&hub);
        let theme_runtime = Arc::clone(&theme_runtime);
        tokio::spawn(async move {
            let path = config::config_path();
            let mut last = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
                if mtime == last {
                    continue;
                }
                last = mtime;
                let Ok(data) = std::fs::read_to_string(&path) else {
                    continue;
                };
                let Ok(json) = serde_json::from_str::<serde_json::Value>(&data) else {
                    continue;
                };
                let raw_theme = json
                    .get("theme")
                    .and_then(|v| v.as_str())
                    .unwrap_or("default");
                let raw_mode = json
                    .get("theme_mode")
                    .and_then(|v| v.as_str())
                    .unwrap_or("dark");
                let raw_fade = json
                    .get("message_fade_enabled")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let mode = themes::ThemeRuntime::normalize_mode(raw_mode);
                let mut rt = theme_runtime.write().await;
                let theme = if rt.themes.iter().any(|t| t == raw_theme) {
                    raw_theme.to_string()
                } else {
                    "default".to_string()
                };
                if rt.theme != theme || rt.theme_mode != mode || rt.message_fade_enabled != raw_fade {
                    rt.theme = theme.clone();
                    rt.theme_mode = mode.clone();
                    rt.message_fade_enabled = raw_fade;
                    drop(rt);
                    hub.broadcast_frame(model::theme_frame(&theme, &mode, raw_fade));
                }
            }
        });
    }

    // Connect to the engine and split the stream so we can both send and
    // receive.
    let cockatiel = connect_engine().await?;
    let (write, read) = cockatiel.stream.split();
    let engine = EngineHandle::new(
        cockatiel.auth_token,
        cockatiel.config.module_name.clone(),
        cockatiel.instance_uuid7,
        write,
    );
    let engine_state: Arc<RwLock<EngineHandle>> = Arc::new(RwLock::new(engine));

    // Read task: engine -> browsers, with automatic reconnect (exponential
    // backoff). Also broadcasts connection status frames to browsers.
    {
        let hub = Arc::clone(&hub);
        let config = config.clone();
        let emoji_map = emoji_map.clone();
        let image_map = image_map.clone();
        let image_regexes = image_regexes.clone();
        let engine_state = Arc::clone(&engine_state);
        let reconnect_base = Duration::from_secs(config.reconnect_base_secs as u64);
        let reconnect_max = Duration::from_secs(config.reconnect_max_secs as u64);
        let assets_loop = Arc::clone(&assets);
        tokio::spawn(async move {
            let mut read: Option<_> = Some(read);
            let mut backoff = reconnect_base;
            // The initial connection is already established.
            hub.broadcast_frame(model::status_frame(true, "connected", ""));

            loop {
                let Some(stream) = read.as_mut() else {
                    // Disconnected — reconnect with exponential backoff.
                    hub.broadcast_frame(model::status_frame(
                        false,
                        &format!("reconnecting in {}s...", backoff.as_secs()),
                        "",
                    ));
                    tokio::time::sleep(backoff).await;
                    match connect_engine().await {
                        Ok(client) => {
                            let (write, new_read) = client.stream.split();
                            let new_engine = EngineHandle::new(
                                client.auth_token,
                                client.config.module_name.clone(),
                                client.instance_uuid7,
                                write,
                            );
                            *engine_state.write().await = new_engine;
                            read = Some(new_read);
                            backoff = reconnect_base;
                            hub.broadcast_frame(model::status_frame(true, "connected", ""));
                        }
                        Err(e) => {
                            warn!("[engine] reconnect failed: {}", e);
                            backoff = (backoff * 2).min(reconnect_max);
                        }
                    }
                    continue;
                };

                let engine = engine_state.read().await.clone();

                match stream.next().await {
                    None => {
                        hub.broadcast_frame(model::status_frame(false, "disconnected", ""));
                        read = None;
                    }
                    Some(Err(e)) => {
                        warn!("[engine] read error: {}", e);
                        hub.broadcast_frame(model::status_frame(false, "disconnected", ""));
                        read = None;
                    }
                    Some(Ok(WsMessage::Binary(data))) => {
                        let Ok(container) = ContainerForModule::decode(data.as_ref()) else {
                            continue;
                        };
                        let Some(payload) = container.payload else {
                            continue;
                        };

                        // Answer the engine's liveness probe with our auth token.
                        if let ModulePayload::AuthVerify(_) = &payload {
                            let _ = engine
                                .send_payload(EnginePayload::AuthVerify(AuthVerify {
                                    cur_auth: engine.auth_token.clone(),
                                }))
                                .await;
                            continue;
                        }

                        // Ack the pipeline stage (echo + receipt ping) as early
                        // as possible, before any frame work.
                        match &payload {
                            ModulePayload::MessagePostProcess(m) => {
                                let _ = engine.echo_post_process(m).await;
                                let _ = engine.ack_message(&m.message_uuid7).await;
                            }
                            ModulePayload::Shutdown(_) => {
                                info!("Engine requested shutdown — exiting");
                                std::process::exit(0);
                            }
                            _ => {}
                        }

                        // Convert + broadcast. Prompt is display-only and
                        // deliberately ignored. DatabaseQueryResult payloads are
                        // fed to any pending `db_query` waiters.
                        match payload {
                            ModulePayload::DatabaseQueryResult(qr) => {
                                let _ = engine.result_sender().send(qr);
                            }
                            ModulePayload::MessagePostProcess(pp) => {
                                if let Some(mut frame) =
                                    model::message_frame(&pp, &config, &emoji_map, &image_map, &image_regexes)
                                {
                                    assets_loop.localize(&mut frame);
                                    // Size-gate embedded images with a HEAD check
                                    // (the ack already happened, so this never
                                    // stalls the engine). Unknown sizes stay.
                                    if let Some(images) =
                                        frame.get_mut("images").and_then(|v| v.as_array_mut())
                                    {
                                        if !images.is_empty() {
                                            let urls: Vec<String> = images
                                                .iter()
                                                .filter_map(|v| v.as_str().map(str::to_string))
                                                .collect();
                                            let kept = images::size_gate(
                                                urls.clone(),
                                                config.image_max_bytes,
                                                Duration::from_secs(3),
                                            )
                                            .await;
                                            // Dropped images were already stripped
                                            // from the content in model.rs; put
                                            // their URLs back so the link is not lost.
                                            let mut dropped: Vec<String> = Vec::new();
                                            for url in urls {
                                                if !kept.contains(&url)
                                                    && !dropped.contains(&url)
                                                {
                                                    dropped.push(url);
                                                }
                                            }
                                            *images = kept
                                                .into_iter()
                                                .map(serde_json::Value::String)
                                                .collect();
                                            if !dropped.is_empty() {
                                                if let Some(content) = frame
                                                    .get_mut("content")
                                                    .and_then(|v| v.as_str())
                                                    .map(str::to_string)
                                                {
                                                    let mut restored = content;
                                                    for url in dropped {
                                                        if !restored.is_empty()
                                                            && !restored.ends_with(char::is_whitespace)
                                                        {
                                                            restored.push(' ');
                                                        }
                                                        restored.push_str(&url);
                                                    }
                                                    frame["content"] =
                                                        serde_json::Value::String(restored);
                                                }
                                            }
                                        }
                                    }
                                    hub.publish_message(frame).await;
                                    // TTS audio rides with the message but is
                                    // broadcast-only (never stored in history)
                                    // so reconnects don't replay old speech.
                                    // The browser plays it, so OBS browser-source
                                    // capture picks it up.
                                    if config.play_audio {
                                        if let Some(audio) = model::audio_frame(&pp) {
                                            hub.broadcast_frame(audio);
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    Some(Ok(WsMessage::Close(_))) => {
                        hub.broadcast_frame(model::status_frame(false, "disconnected", ""));
                        read = None;
                    }
                    Some(Ok(_)) => {}
                }
            }
        });
    }

    // Browser WebSocket server (local overlay). Runs until the process exits.
    let bind_addr = format!("{}:{}", config.ip, config.port);
    let config = Arc::new(config);
    server::run(
        &bind_addr,
        Arc::clone(&hub),
        config,
        engine_state,
        Arc::clone(&assets),
        Arc::clone(&theme_runtime),
    )
    .await?;

    Ok(())
}
