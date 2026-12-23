//! Shared state between the engine read task and the browser WebSocket server.
//!
//! A capped ring buffer holds the recent message history (replayed to each
//! newly-connected browser), and a broadcast channel carries live JSON frames
//! (messages and status) to every connected browser.

use std::collections::VecDeque;
use std::sync::Arc;

use serde_json::Value;
use tokio::sync::{broadcast, Mutex, RwLock};

use crate::auth::AuthState;

pub struct Hub {
    buffer: Mutex<VecDeque<Value>>,
    max_buffered: usize,
    tx: broadcast::Sender<String>,
    auth: RwLock<AuthState>,
}

impl Hub {
    pub fn new(max_buffered: usize) -> Arc<Self> {
        let (tx, _) = broadcast::channel(256);
        Arc::new(Self {
            buffer: Mutex::new(VecDeque::new()),
            max_buffered: max_buffered.max(1),
            tx,
            auth: RwLock::new(AuthState::default()),
        })
    }

    /// Current operator login state.
    pub async fn auth(&self) -> AuthState {
        self.auth.read().await.clone()
    }

    /// Replace the operator login state (login/logout callback).
    pub async fn set_auth(&self, auth: AuthState) {
        *self.auth.write().await = auth;
    }

    /// Subscribe to the live frame stream.
    pub fn subscribe(&self) -> broadcast::Receiver<String> {
        self.tx.subscribe()
    }

    /// Copy of the message history, oldest -> newest.
    pub async fn snapshot(&self) -> Vec<Value> {
        self.buffer.lock().await.iter().cloned().collect()
    }

    /// Publish a message frame: append to the capped history and broadcast it
    /// live to connected browsers.
    pub async fn publish_message(&self, msg: Value) {
        {
            let mut buf = self.buffer.lock().await;
            buf.push_back(msg.clone());
            while buf.len() > self.max_buffered {
                buf.pop_front();
            }
        }
        if let Ok(s) = serde_json::to_string(&msg) {
            let _ = self.tx.send(s);
        }
    }

    /// Broadcast a non-history frame (status) to connected browsers only.
    pub fn broadcast_frame(&self, frame: Value) {
        if let Ok(s) = serde_json::to_string(&frame) {
            let _ = self.tx.send(s);
        }
    }
}
