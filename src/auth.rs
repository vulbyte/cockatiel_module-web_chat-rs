//! Shared operator login state for the web-chat bridge.
//!
//! One `AuthState` lives in the [`crate::hub::Hub`]; the browser server task
//! reads it to gate send/mod commands and the login callback writes it after a
//! successful OAuth flow. Every change is broadcast as an `auth` frame.

use serde::{Deserialize, Serialize};

/// Platform-verified roles, as reported by the platform OAuth token. Display
/// names come from `rank_chart.json`; these booleans are the logic surface.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Roles {
    pub is_sponsor: bool,
    pub is_moderator: bool,
    pub is_admin: bool,
    pub is_owner: bool,
}

impl Roles {
    pub fn can_moderate(&self) -> bool {
        self.is_moderator || self.is_admin || self.is_owner
    }
}

/// The operator's login state. `verified` is what the platform token proves;
/// `effective` is what the engine's user database says (write-through via
/// `chat_verify_identity`). `can_send`/`can_moderate` gate the bridge commands.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AuthState {
    pub platform: String,
    pub handle: String,
    pub token: String,
    pub send_scope: bool,
    pub verified: Roles,
    pub effective: Roles,
}

impl AuthState {
    #[allow(dead_code)]
    pub fn logged_in(&self) -> bool {
        !self.platform.is_empty()
    }

    pub fn can_send(&self) -> bool {
        self.send_scope || self.effective.can_moderate()
    }

    pub fn can_moderate(&self) -> bool {
        self.effective.can_moderate()
    }

    /// The `auth` frame relayed to browsers: the logged-in platform/handle plus
    /// the effective roles (all false when logged out) and the two capability
    /// flags.
    pub fn to_auth_frame(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "auth",
            "platform": self.platform,
            "handle": self.handle,
            "roles": {
                "owner": self.effective.is_owner,
                "admin": self.effective.is_admin,
                "moderator": self.effective.is_moderator,
                "sponsor": self.effective.is_sponsor,
            },
            "can_send": self.can_send(),
            "can_moderate": self.can_moderate(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roles(is_sponsor: bool, is_moderator: bool, is_admin: bool, is_owner: bool) -> Roles {
        Roles {
            is_sponsor,
            is_moderator,
            is_admin,
            is_owner,
        }
    }

    #[test]
    fn can_moderate_truth_table() {
        assert!(roles(false, false, false, true).can_moderate());
        assert!(roles(false, false, true, false).can_moderate());
        assert!(roles(false, true, false, false).can_moderate());
        assert!(!roles(false, false, false, false).can_moderate());
        assert!(!roles(true, false, false, false).can_moderate());
    }

    #[test]
    fn can_send_truth_table() {
        let mut auth = AuthState::default();
        // Logged out: cannot send.
        assert!(!auth.can_send());
        // send scope alone allows sending.
        auth.send_scope = true;
        assert!(auth.can_send());
        auth.send_scope = false;
        // moderation (via effective roles) allows sending.
        auth.effective = roles(false, true, false, false);
        assert!(auth.can_send());
        auth.effective = roles(false, false, false, false);
        assert!(!auth.can_send());
        // sponsor alone does not allow sending.
        auth.effective = roles(true, false, false, false);
        assert!(!auth.can_send());
    }

    #[test]
    fn can_moderate_uses_effective_not_verified() {
        let auth = AuthState {
            verified: roles(false, true, false, false),
            ..Default::default()
        };
        assert!(!auth.can_moderate());
        let auth = AuthState {
            verified: roles(false, true, false, false),
            effective: roles(false, false, true, false),
            ..Default::default()
        };
        assert!(auth.can_moderate());
    }

    #[test]
    fn to_auth_frame_logged_out_shape() {
        let frame = AuthState::default().to_auth_frame();
        assert_eq!(frame["type"], "auth");
        assert_eq!(frame["platform"], "");
        assert_eq!(frame["handle"], "");
        assert_eq!(frame["roles"]["owner"], false);
        assert_eq!(frame["roles"]["admin"], false);
        assert_eq!(frame["roles"]["moderator"], false);
        assert_eq!(frame["roles"]["sponsor"], false);
        assert_eq!(frame["can_send"], false);
        assert_eq!(frame["can_moderate"], false);
    }

    #[test]
    fn to_auth_frame_logged_in_shape() {
        let auth = AuthState {
            platform: "twitch".to_string(),
            handle: "somehandle".to_string(),
            token: "token".to_string(),
            send_scope: false,
            verified: roles(false, true, false, false),
            effective: roles(false, true, false, false),
        };
        let frame = auth.to_auth_frame();
        assert_eq!(frame["platform"], "twitch");
        assert_eq!(frame["handle"], "somehandle");
        assert_eq!(frame["roles"]["owner"], false);
        assert_eq!(frame["roles"]["admin"], false);
        assert_eq!(frame["roles"]["moderator"], true);
        assert_eq!(frame["roles"]["sponsor"], false);
        assert_eq!(frame["can_send"], true);
        assert_eq!(frame["can_moderate"], true);
        // The raw token is never leaked in the frame.
        assert!(frame.get("token").is_none());
    }

    #[test]
    fn logged_in_reflects_platform() {
        assert!(!AuthState::default().logged_in());
        let auth = AuthState {
            platform: "kick".to_string(),
            ..Default::default()
        };
        assert!(auth.logged_in());
    }
}
