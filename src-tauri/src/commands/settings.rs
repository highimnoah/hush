use super::*;

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> PublicSettings {
    PublicSettings::from_settings(&state.config.get())
}

#[tauri::command]
pub async fn update_settings(
    state: State<'_, AppState>,
    settings: SettingsUpdate,
) -> Result<PublicSettings> {
    let config = state.config.clone();
    let session_store = state.session_store.clone();
    let catalog = state.catalog.clone();
    let saved = tauri::async_runtime::spawn_blocking(move || -> Result<Settings> {
        let previous = config.get();
        let next = settings.into_settings(previous.clone());
        let saved = config.set(next)?;
        // A different source set means the catalog cache describes a different
        // set of tracks.
        if previous.server_fingerprint() != saved.server_fingerprint() {
            let _ = catalog.clear();
        }
        // Only drop the saved queue when ids it may contain stopped resolving:
        // adding or disabling a source keeps every existing id valid.
        if !previous.sources_removed_or_moved(&saved).is_empty() {
            let _ = session_store.clear();
        }
        Ok(saved)
    })
    .await
    .map_err(|err| HushError::Other(err.to_string()))??;
    state.player.send(Command::SetReplayGain(saved.replaygain));
    state
        .player
        .send(Command::SetPreamp(saved.replaygain_preamp));
    state.player.send(Command::SetTransition(
        saved.transition_mode,
        saved.fade_seconds as f64,
    ));
    state
        .player
        .send(Command::SetAudioDevice(saved.audio_device.clone()));
    state.player.send(Command::SetEq(saved.eq.clone()));
    state.discord.configure(DiscordConfig::from(&saved));
    state.session.refresh_config();
    Ok(PublicSettings::from_settings(&saved))
}

#[tauri::command]
pub async fn test_connection(
    state: State<'_, AppState>,
    settings: SettingsUpdate,
) -> Result<ServerInfo> {
    let merged = settings.into_settings(state.config.get());
    let http = state.http.clone();
    let client = server::build(&merged, http)?;
    let mut info = client.ping().await?;
    info.name = Some(merged.display_server_name());
    Ok(info)
}

/// Test one additional source before it is saved. Credentials that the user
/// left blank are filled in from the stored source with the same id — but only
/// while the submitted URL still points at that stored server, so a stored
/// secret is never replayed against a different host.
#[tauri::command]
pub async fn test_server_source(
    state: State<'_, AppState>,
    server: crate::config::PublicExtraServer,
) -> Result<ServerInfo> {
    let settings = state.config.get();
    let url = server.url.trim().to_string();
    let stored = settings
        .extra_servers
        .iter()
        .find(|stored| stored.id == server.id.trim())
        .filter(|stored| crate::config::same_server_url(&stored.url, &url));
    let password = server
        .password
        .clone()
        .or_else(|| stored.map(|stored| stored.password.clone()))
        .unwrap_or_default();
    let token = server
        .token
        .clone()
        .or_else(|| stored.map(|stored| stored.token.clone()))
        .unwrap_or_default();
    let salt = server.salt.trim().to_string();
    if password.is_empty() && token.trim().is_empty() {
        return Err(HushError::Config(
            "Enter this source's password or API token. Stored credentials are only reused for the URL they were saved for."
                .into(),
        ));
    }
    if !token.trim().is_empty() && salt.is_empty() {
        return Err(HushError::Config(
            "Enter the salt that matches this source's API token.".into(),
        ));
    }
    let extra = crate::config::ExtraServer {
        id: server.id.trim().to_string(),
        name: server.name.trim().to_string(),
        url,
        username: server.username.trim().to_string(),
        salt,
        password,
        token,
        enabled: true,
    };
    let source = settings.extra_source(&extra);
    let client = crate::server::subsonic::SubsonicClient::new_for(&source, state.http.clone())?;
    let mut info = client.ping().await?;
    info.name = Some(source.display_name());
    Ok(info)
}
