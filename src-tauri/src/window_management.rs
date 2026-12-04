use crate::{app_state::AppState, audio::AudioSource, commands, openai::models::UserSettings};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tauri::{
    image::Image,
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent},
    App, AppHandle, Manager, Window, WindowEvent,
};
use uuid::Uuid;

const MAIN_WINDOW: &str = "main";
const TRAY: &str = "call-assistant";
const SCREEN_STATUS: &str = "Screen capture off";

#[derive(Clone, Copy)]
struct WindowPreferences {
    always_on_top: bool,
    show_in_taskbar: bool,
    minimize_to_tray: bool,
}

impl From<&UserSettings> for WindowPreferences {
    fn from(settings: &UserSettings) -> Self {
        Self {
            always_on_top: settings.always_on_top,
            show_in_taskbar: settings.show_in_taskbar,
            minimize_to_tray: settings.minimize_to_tray,
        }
    }
}

impl WindowPreferences {
    fn use_tray_on_minimize(self) -> bool {
        self.minimize_to_tray || !self.show_in_taskbar
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum SourceActivity {
    #[default]
    Off,
    Starting,
    Active,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AudioStatus {
    Off,
    Starting,
    Active,
    Stopping,
}

impl AudioStatus {
    fn label(self) -> &'static str {
        match self {
            Self::Off => "Audio capture off",
            Self::Starting => "Audio capture starting",
            Self::Active => "Audio capture active",
            Self::Stopping => "Audio capture stopping",
        }
    }
}

#[derive(Default)]
struct CaptureDisplay {
    id: Option<Uuid>,
    sources: [SourceActivity; 2],
    stopping: bool,
}

impl CaptureDisplay {
    fn status(&self) -> (AudioStatus, bool) {
        let audio = if self.sources == [SourceActivity::Off; 2] {
            AudioStatus::Off
        } else if self.stopping {
            AudioStatus::Stopping
        } else if self.sources.contains(&SourceActivity::Active) {
            AudioStatus::Active
        } else {
            AudioStatus::Starting
        };
        (audio, self.id.is_some() && !self.stopping)
    }

    fn source_changed(&mut self, id: Uuid, source: AudioSource, activity: SourceActivity) {
        if self.id == Some(id) {
            let index = match source {
                AudioSource::System => 0,
                AudioSource::Microphone => 1,
            };
            self.sources[index] = activity;
        }
    }
}

struct Desktop {
    preferences: Mutex<WindowPreferences>,
    restoring: AtomicBool,
    capture: Mutex<CaptureDisplay>,
    tray: TrayIcon,
    audio_status: MenuItem<tauri::Wry>,
    stop: MenuItem<tauri::Wry>,
    idle_icon: Image<'static>,
    capture_icon: Image<'static>,
}

pub(crate) fn setup(app: &App) -> anyhow::Result<()> {
    let settings = commands::settings_path(app.handle())
        .ok()
        .map(|path| read_startup_settings(&path))
        .unwrap_or_default();
    let idle_icon = app
        .default_window_icon()
        .map(|icon| icon.clone().to_owned())
        .ok_or_else(|| anyhow::anyhow!("The application icon is unavailable."))?;
    let capture_icon = with_capture_badge(&idle_icon);
    let audio_status = MenuItem::new(app, AudioStatus::Off.label(), false, None::<&str>)?;
    let screen_status = MenuItem::new(app, SCREEN_STATUS, false, None::<&str>)?;
    let show = MenuItem::with_id(app, "show", "Show", true, None::<&str>)?;
    let hide = MenuItem::with_id(app, "hide", "Hide", true, None::<&str>)?;
    let stop = MenuItem::with_id(app, "stop_capture", "Stop Capture", false, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[
            &audio_status,
            &screen_status,
            &show,
            &hide,
            &stop,
            &quit_item,
        ],
    )?;
    let tray = TrayIconBuilder::with_id(TRAY)
        .icon(idle_icon.clone())
        .tooltip(tray_tooltip(AudioStatus::Off))
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "show" => report(show_main(app)),
            "hide" => report(main_window(app).and_then(|window| window.hide())),
            "stop_capture" => {
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = commands::stop_listening(app.clone(), app.state(), app.state()).await;
                });
            }
            "quit" => quit(app),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
            ) {
                report(show_main(tray.app_handle()));
            }
        })
        .build(app)?;

    app.manage(Desktop {
        preferences: Mutex::new(WindowPreferences::from(&settings)),
        restoring: AtomicBool::new(false),
        capture: Mutex::default(),
        tray,
        audio_status,
        stop,
        idle_icon,
        capture_icon,
    });
    apply_preferences(app.handle(), &settings)?;
    tracing::info!("Windows tray and window preferences initialized");
    Ok(())
}

fn read_startup_settings(path: &Path) -> UserSettings {
    std::fs::read(path)
        .ok()
        .and_then(|content| serde_json::from_slice(&content).ok())
        .unwrap_or_default()
}

pub(crate) fn apply_preferences(app: &AppHandle, settings: &UserSettings) -> tauri::Result<()> {
    let preferences = WindowPreferences::from(settings);
    let window = main_window(app)?;
    window.set_always_on_top(preferences.always_on_top)?;
    window.set_skip_taskbar(!preferences.show_in_taskbar)?;
    *app.state::<Desktop>().preferences.lock().unwrap() = preferences;
    Ok(())
}

fn main_window(app: &AppHandle) -> tauri::Result<tauri::WebviewWindow> {
    app.get_webview_window(MAIN_WINDOW)
        .ok_or(tauri::Error::WindowNotFound)
}

fn show_main(app: &AppHandle) -> tauri::Result<()> {
    let window = main_window(app)?;
    let desktop = app.state::<Desktop>();
    let show_in_taskbar = desktop.preferences.lock().unwrap().show_in_taskbar;
    // Show can dispatch a resize while the native window is still minimized.
    desktop.restoring.store(true, Ordering::Relaxed);
    let result = (|| {
        window.show()?;
        if window.is_minimized()? {
            window.unminimize()?;
        }
        window.set_skip_taskbar(!show_in_taskbar)?;
        window.set_focus()
    })();
    desktop.restoring.store(false, Ordering::Relaxed);
    result
}

pub(crate) fn on_window_event(window: &Window, event: &WindowEvent) {
    if window.label() != MAIN_WINDOW {
        return;
    }
    let Some(desktop) = window.try_state::<Desktop>() else {
        return;
    };
    match event {
        WindowEvent::CloseRequested { api, .. } => {
            api.prevent_close();
            quit(window.app_handle());
        }
        WindowEvent::Resized(_)
            if !desktop.restoring.load(Ordering::Relaxed)
                && desktop.preferences.lock().unwrap().use_tray_on_minimize() =>
        {
            // Tauri reports the native minimize as a resize on Windows.
            // Recheck in the event loop in case the user has already restored it.
            let target = window.clone();
            report(window.run_on_main_thread(move || {
                if target.is_minimized().unwrap_or(false) && target.is_visible().unwrap_or(false) {
                    report(target.hide());
                }
            }));
        }
        _ => {}
    }
}

fn quit(app: &AppHandle) {
    let state = app.state::<Arc<AppState>>().inner().clone();
    if state.quitting.swap(true, Ordering::AcqRel) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let _ = commands::stop_listening(app.clone(), app.state(), app.state()).await;
        commands::advance_display_generation(&state, "application quit").await;
        if wait_for_capture_shutdown(&state).await {
            tracing::info!("Audio workers stopped before application exit");
        } else {
            tracing::warn!("Timed out waiting for audio workers to stop");
        }
        report(app.state::<Desktop>().tray.set_visible(false));
        app.exit(0);
    });
}

async fn wait_for_capture_shutdown(state: &AppState) -> bool {
    state.capture_tasks.close();
    tokio::time::timeout(Duration::from_secs(2), state.capture_tasks.wait())
        .await
        .is_ok()
}

pub(crate) fn capture_starting(app: &AppHandle, id: Uuid, microphone: bool) {
    update_capture(app, |display| {
        *display = CaptureDisplay {
            id: Some(id),
            sources: [
                SourceActivity::Starting,
                if microphone {
                    SourceActivity::Starting
                } else {
                    SourceActivity::Off
                },
            ],
            stopping: false,
        };
    });
}

pub(crate) fn capture_ended(app: &AppHandle, id: Uuid) {
    update_capture(app, |display| {
        if display.id == Some(id) {
            *display = CaptureDisplay::default();
        }
    });
}

pub(crate) fn capture_stopping(app: &AppHandle, id: Uuid) {
    update_capture(app, |display| {
        if display.id == Some(id) {
            display.stopping = true;
        }
    });
}

pub(crate) fn audio_source_changed(
    app: &AppHandle,
    id: Uuid,
    source: AudioSource,
    activity: SourceActivity,
) {
    update_capture(app, |display| display.source_changed(id, source, activity));
}

fn update_capture(app: &AppHandle, update: impl FnOnce(&mut CaptureDisplay)) {
    let desktop = app.state::<Desktop>();
    let changed = {
        let mut capture = desktop.capture.lock().unwrap();
        let previous = capture.status();
        update(&mut capture);
        previous != capture.status()
    };
    if changed {
        let app = app.clone();
        report(app.clone().run_on_main_thread(move || {
            let desktop = app.state::<Desktop>();
            let (audio, stop_enabled) = desktop.capture.lock().unwrap().status();
            report(desktop.audio_status.set_text(audio.label()));
            report(desktop.stop.set_enabled(stop_enabled));
            report(desktop.tray.set_tooltip(Some(tray_tooltip(audio))));
            let icon = if audio == AudioStatus::Off {
                &desktop.idle_icon
            } else {
                &desktop.capture_icon
            };
            report(desktop.tray.set_icon(Some(icon.clone())));
        }));
    }
}

fn tray_tooltip(status: AudioStatus) -> String {
    format!(
        "Technical Call Assistant\n{}\n{SCREEN_STATUS}",
        status.label()
    )
}

fn report(result: tauri::Result<()>) {
    if let Err(error) = result {
        tracing::warn!(%error, "Window management operation failed");
    }
}

fn with_capture_badge(icon: &Image<'_>) -> Image<'static> {
    let mut rgba = icon.rgba().to_vec();
    let (width, height) = (icon.width() as usize, icon.height() as usize);
    let radius = (width.min(height) / 4).max(1);
    let (cx, cy) = (
        width.saturating_sub(radius + 1),
        height.saturating_sub(radius + 1),
    );
    for (index, pixel) in rgba.chunks_exact_mut(4).enumerate() {
        let distance = (index % width).abs_diff(cx).pow(2) + (index / width).abs_diff(cy).pow(2);
        if distance <= radius.pow(2) {
            let color = if distance <= radius.saturating_sub((radius / 4).max(1)).pow(2) {
                [230, 50, 66, 255]
            } else {
                [255, 255, 255, 255]
            };
            pixel.copy_from_slice(&color);
        }
    }
    Image::new_owned(rgba, icon.width(), icon.height())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_restore_window_preferences_and_default_for_older_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let first = read_startup_settings(&path);
        assert!(first.show_in_taskbar && first.minimize_to_tray && first.always_on_top);
        std::fs::write(
            &path,
            r#"{"tone":"neutral","spanishVariant":"neutral_latam","alwaysOnTop":false}"#,
        )
        .unwrap();
        let legacy = read_startup_settings(&path);
        assert!(legacy.show_in_taskbar && legacy.minimize_to_tray && !legacy.always_on_top);

        let saved = UserSettings {
            show_in_taskbar: false,
            minimize_to_tray: false,
            ..legacy
        };
        std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
        let restored = read_startup_settings(&path);
        assert!(!restored.show_in_taskbar && !restored.minimize_to_tray && !restored.always_on_top);
        assert!(WindowPreferences::from(&restored).use_tray_on_minimize());
        let ordinary = UserSettings {
            show_in_taskbar: true,
            ..restored
        };
        assert!(!WindowPreferences::from(&ordinary).use_tray_on_minimize());
    }

    #[test]
    fn tray_status_tracks_both_sources_and_ignores_stale_capture_events() {
        use SourceActivity::{Active, Off, Starting};
        let id = Uuid::new_v4();
        let mut display = CaptureDisplay {
            id: Some(id),
            sources: [Starting; 2],
            stopping: false,
        };
        assert_eq!(display.status(), (AudioStatus::Starting, true));
        display.source_changed(id, AudioSource::System, Active);
        display.source_changed(id, AudioSource::Microphone, Active);
        display.source_changed(Uuid::new_v4(), AudioSource::System, Off);
        display.source_changed(id, AudioSource::Microphone, Off);
        assert_eq!(display.status(), (AudioStatus::Active, true));
        display.stopping = true;
        assert_eq!(display.status(), (AudioStatus::Stopping, false));
        display.source_changed(id, AudioSource::System, Off);
        assert_eq!(display.status(), (AudioStatus::Off, false));
    }

    #[tokio::test]
    async fn quit_waits_for_native_capture_and_async_workers() {
        let state = AppState::new();
        let native = state.capture_tasks.token();
        let (finish, finished) = tokio::sync::oneshot::channel();
        state.capture_tasks.spawn(async {
            let _ = finished.await;
        });
        let waiter = tokio::spawn({
            let state = state.clone();
            async move { wait_for_capture_shutdown(&state).await }
        });
        tokio::task::yield_now().await;
        assert!(!waiter.is_finished());
        drop(native);
        tokio::task::yield_now().await;
        assert!(!waiter.is_finished());
        finish.send(()).unwrap();
        assert!(waiter.await.unwrap());
    }
}
