pub mod service;

use std::sync::{Arc, Mutex};

use hush_session_protocol::Member;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionRole {
    #[default]
    None,
    Host,
    Guest,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SyncStatus {
    #[default]
    Idle,
    Synced,
    Drifting,
    Disconnected,
}

/// Deterministic, privacy-preserving identifier for a music server URL so the
/// relay groups listeners on the same server without ever seeing raw URLs.
pub fn server_id_for_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let normalized = match url::Url::parse(trimmed) {
        Ok(u) => {
            let scheme = u.scheme().to_ascii_lowercase();
            let host = u.host_str().unwrap_or_default().to_ascii_lowercase();
            let port = u.port().map(|p| format!(":{p}")).unwrap_or_default();
            let path = u.path().trim_end_matches('/');
            format!("{scheme}://{host}{port}{path}")
        }
        Err(_) => trimmed.trim_end_matches('/').to_ascii_lowercase(),
    };
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0x8422_2325_cbf2_9ce4;
    for &b in normalized.as_bytes() {
        h1 ^= u64::from(b);
        h1 = h1.wrapping_mul(0x0100_0000_01b3);
        h2 ^= u64::from(b).wrapping_add(0x9e);
        h2 = h2.wrapping_mul(0x0100_0000_01b3);
    }
    Some(format!("{h1:016x}{h2:016x}"))
}

/// Identity used to group Listen Together participants on the same library.
/// The primary account wins (so friends on the same main server stay grouped);
/// a library backed only by additional sources uses its first enabled one.
/// Returns `None` only when no music server is configured at all.
pub fn server_id_for_settings(settings: &crate::config::Settings) -> Option<String> {
    let sources = settings.server_sources();
    let chosen = sources
        .iter()
        .find(|source| source.is_primary && !source.url.trim().is_empty())
        .or_else(|| {
            sources
                .iter()
                .find(|source| source.enabled && !source.url.trim().is_empty())
        });
    chosen.and_then(|source| server_id_for_url(&source.url))
}

/// Translate a track id received from another hush instance into a local id.
///
/// The sender also includes the (hashed) identity of the music server that owns
/// the track, both for the primary account and for merged additional sources.
/// We look for a local source pointing at the same server and re-apply *our*
/// namespace for it; the raw item id is shared between instances because it
/// comes from the same music server.
///
/// Returns `None` when the id cannot be translated (no matching local source),
/// so callers can keep the original id and let `route()` produce an explicit
/// "server no longer configured" error instead of hitting the wrong server.
pub fn local_track_id(
    settings: &crate::config::Settings,
    id: &str,
    source_id: Option<&str>,
) -> Option<String> {
    let source_id = source_id?;
    let raw = crate::config::split_server_namespace(id)
        .map(|(_, raw)| raw)
        .unwrap_or(id);
    let source = settings.server_sources().into_iter().find(|source| {
        !source.url.trim().is_empty()
            && server_id_for_url(&source.url).as_deref() == Some(source_id)
    })?;
    if source.is_primary {
        Some(raw.to_string())
    } else {
        Some(crate::config::namespace_server_id(&source.id, raw))
    }
}

/// Rewrite a track received from another instance onto local ids. Leaves the
/// track untouched when it cannot be translated, so the eventual playback
/// error is explicit rather than silent.
pub fn relocate_track(
    settings: &crate::config::Settings,
    mut track: hush_session_protocol::SessionTrack,
) -> hush_session_protocol::SessionTrack {
    let source_id = track.source_id.clone();
    if let Some(id) = local_track_id(settings, &track.id, source_id.as_deref()) {
        track.id = id;
    }
    if let Some(cover) = track.cover_art.clone() {
        if let Some(local) = local_track_id(settings, &cover, source_id.as_deref()) {
            track.cover_art = Some(local);
        }
    }
    track
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSnapshot {
    pub role: SessionRole,
    pub self_id: Option<String>,
    pub code: Option<String>,
    pub name: String,
    pub relay_url: String,
    pub host_id: Option<String>,
    pub members: Vec<Member>,
    pub connected: bool,
    pub sync: SyncStatus,
    pub drift_ms: Option<f64>,
    pub now_playing: Option<hush_session_protocol::SessionTrack>,
    pub playing: bool,
    pub guest_queue_enabled: bool,
    pub reactions_enabled: bool,
    pub is_private: bool,
    pub local_paused: bool,
    pub error: Option<String>,
}

pub enum SessionCommand {
    Create {
        is_private: bool,
    },
    Join {
        code: String,
    },
    JoinUser {
        target_id: String,
    },
    Leave,
    RefreshConfig,
    QueueAdd {
        track: hush_session_protocol::SessionTrack,
        play_next: bool,
    },
    SetGuestQueue {
        enabled: bool,
    },
    SetReactionsEnabled {
        enabled: bool,
    },
    SetPrivate {
        is_private: bool,
    },
    Kick {
        id: String,
    },
    TransferHost {
        to: String,
    },
    React {
        emoji: String,
    },
    SetLocalPaused {
        paused: bool,
    },
}

#[derive(Clone)]
pub struct SessionHandle {
    commands: tokio::sync::mpsc::UnboundedSender<SessionCommand>,
    snapshot: Arc<Mutex<SessionSnapshot>>,
}

impl SessionHandle {
    pub fn spawn(
        app: tauri::AppHandle,
        player: crate::player::PlayerHandle,
        config: Arc<crate::config::ConfigStore>,
        http: reqwest::Client,
    ) -> Self {
        let (commands, command_rx) = tokio::sync::mpsc::unbounded_channel();
        let snapshot = Arc::new(Mutex::new(SessionSnapshot::default()));
        let snapshot_for_task = snapshot.clone();

        tauri::async_runtime::spawn(service::run(
            app,
            player,
            config,
            http,
            command_rx,
            snapshot_for_task,
        ));

        Self { commands, snapshot }
    }

    pub fn create(&self, is_private: bool) {
        let _ = self.commands.send(SessionCommand::Create { is_private });
    }

    pub fn join(&self, code: String) {
        let _ = self.commands.send(SessionCommand::Join { code });
    }

    pub fn join_user(&self, target_id: String) {
        let _ = self.commands.send(SessionCommand::JoinUser { target_id });
    }

    pub fn leave(&self) {
        let _ = self.commands.send(SessionCommand::Leave);
    }

    pub fn refresh_config(&self) {
        let _ = self.commands.send(SessionCommand::RefreshConfig);
    }

    pub fn queue_add(&self, track: hush_session_protocol::SessionTrack, play_next: bool) {
        let _ = self
            .commands
            .send(SessionCommand::QueueAdd { track, play_next });
    }

    pub fn set_guest_queue(&self, enabled: bool) {
        let _ = self
            .commands
            .send(SessionCommand::SetGuestQueue { enabled });
    }

    pub fn set_reactions_enabled(&self, enabled: bool) {
        let _ = self
            .commands
            .send(SessionCommand::SetReactionsEnabled { enabled });
    }

    pub fn set_private(&self, is_private: bool) {
        let _ = self
            .commands
            .send(SessionCommand::SetPrivate { is_private });
    }

    pub fn kick(&self, id: String) {
        let _ = self.commands.send(SessionCommand::Kick { id });
    }

    pub fn transfer_host(&self, to: String) {
        let _ = self.commands.send(SessionCommand::TransferHost { to });
    }

    pub fn react(&self, emoji: String) {
        let _ = self.commands.send(SessionCommand::React { emoji });
    }

    pub fn set_local_paused(&self, paused: bool) {
        let _ = self
            .commands
            .send(SessionCommand::SetLocalPaused { paused });
    }

    pub fn snapshot(&self) -> SessionSnapshot {
        self.snapshot
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ExtraServer, Settings};
    use hush_session_protocol::SessionTrack;

    fn settings() -> Settings {
        Settings {
            server_url: "https://music.example.com".into(),
            username: "alice".into(),
            token: "t".into(),
            salt: "s".into(),
            extra_servers: vec![ExtraServer {
                id: "comics".into(),
                url: "https://comics.example.com".into(),
                username: "alice".into(),
                token: "t".into(),
                salt: "s".into(),
                enabled: true,
                ..ExtraServer::default()
            }],
            ..Settings::default()
        }
    }

    fn track(id: &str, source_url: &str) -> SessionTrack {
        SessionTrack {
            id: id.into(),
            source_id: server_id_for_url(source_url),
            ..SessionTrack::default()
        }
    }

    #[test]
    fn relocates_peer_ids_onto_local_source_ids() {
        let settings = settings();

        // The peer's primary is our primary: raw ids are shared.
        let local = relocate_track(&settings, track("raw-id", "https://music.example.com"));
        assert_eq!(local.id, "raw-id");

        // The peer's primary is our additional source: re-apply our namespace.
        let local = relocate_track(&settings, track("raw-id", "https://comics.example.com"));
        assert_eq!(local.id, "@hush/comics/raw-id");

        // The peer's namespaced id carries our unknown source id; strip it and
        // re-tag with the source that shares the server URL.
        let local = relocate_track(
            &settings,
            track("@hush/host-side/raw-id", "https://comics.example.com"),
        );
        assert_eq!(local.id, "@hush/comics/raw-id");

        // Cover art from the same source is relocated too.
        let mut host_track = track("raw-id", "https://comics.example.com");
        host_track.cover_art = Some("@hush/host-side/cover".into());
        let local = relocate_track(&settings, host_track);
        assert_eq!(local.cover_art.as_deref(), Some("@hush/comics/cover"));

        // Unknown servers are left untouched so playback reports them clearly.
        let local = relocate_track(
            &settings,
            track("@hush/gone/raw-id", "https://gone.example.com"),
        );
        assert_eq!(local.id, "@hush/gone/raw-id");

        // Older peers omit the source identity.
        let mut legacy = track("@hush/host-side/raw-id", "https://comics.example.com");
        legacy.source_id = None;
        assert_eq!(
            relocate_track(&settings, legacy).id,
            "@hush/host-side/raw-id"
        );
    }

    #[test]
    fn session_identity_falls_back_to_an_additional_source() {
        let settings = settings();
        assert_eq!(
            server_id_for_settings(&settings),
            server_id_for_url("https://music.example.com")
        );

        // A library backed only by an additional source still gets an identity.
        let extras_only = Settings {
            extra_servers: settings.extra_servers.clone(),
            ..Settings::default()
        };
        assert_eq!(
            server_id_for_settings(&extras_only),
            server_id_for_url("https://comics.example.com")
        );
        assert!(server_id_for_settings(&Settings::default()).is_none());
    }
}
