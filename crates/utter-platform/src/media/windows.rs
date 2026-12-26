//! Windows media control through media sessions
//! (`GlobalSystemMediaTransportControlsSessionManager`), the ones the volume flyout shows.

use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession, GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};

/// Each session with its app id, or none when Windows cannot list them.
fn sessions() -> Vec<(String, GlobalSystemMediaTransportControlsSession)> {
    let listed = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
        .and_then(|asked| asked.join())
        .and_then(|manager| manager.GetSessions());
    match listed {
        Ok(sessions) => sessions
            .into_iter()
            .filter_map(|session| {
                let app = session.SourceAppUserModelId().ok()?.to_string_lossy();
                Some((app, session))
            })
            .collect(),
        Err(error) => {
            tracing::warn!(%error, "Windows' media sessions could not be read");
            Vec::new()
        }
    }
}

fn status(session: &GlobalSystemMediaTransportControlsSession) -> Option<Status> {
    session
        .GetPlaybackInfo()
        .and_then(|info| info.PlaybackStatus())
        .ok()
}

pub(super) fn playing() -> Vec<String> {
    sessions()
        .into_iter()
        .filter(|(_, session)| status(session) == Some(Status::Playing))
        .map(|(app, _)| app)
        .collect()
}

pub(super) fn pause(apps: &[String]) -> bool {
    let mut paused = false;
    for (app, session) in sessions() {
        if apps.contains(&app) && status(&session) == Some(Status::Playing) {
            paused |= session
                .TryPauseAsync()
                .and_then(|asked| asked.join())
                .unwrap_or(false);
        }
    }
    paused
}

pub(super) fn play(apps: &[String]) {
    for (app, session) in sessions() {
        if apps.contains(&app) && status(&session) == Some(Status::Paused) {
            let _ = session.TryPlayAsync().and_then(|asked| asked.join());
        }
    }
}
