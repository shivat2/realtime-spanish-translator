use super::{devices, loopback, AudioSource, ListeningMode};
use crate::window_management::{self, SourceActivity};
use serde::Serialize;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};
use tokio::sync::mpsc;
use tokio_util::{sync::CancellationToken, task::task_tracker::TaskTrackerToken};
use uuid::Uuid;

const FRAME_QUEUE_CAPACITY: usize = 32;

pub struct AudioFrame {
    pub bytes: Vec<u8>,
    pub captured_at: Instant,
    pub queued_at: Instant,
    pub resampling: Duration,
    pub device_clock: bool,
    pub level: f32,
}

#[derive(Clone)]
pub struct AudioStream {
    pub capture_id: Uuid,
    pub source: AudioSource,
    pub mode: ListeningMode,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct CaptureEvent<'a> {
    capture_id: Uuid,
    source: AudioSource,
    #[serde(flatten)]
    state: CaptureState<'a>,
}

#[derive(Clone, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum CaptureState<'a> {
    Capturing { format: &'a str },
    Stopped,
    Error { message: &'a str },
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct AudioLevel {
    capture_id: Uuid,
    source: AudioSource,
    level: f32,
}

impl AudioStream {
    pub fn frame_samples(&self) -> usize {
        match self.mode {
            ListeningMode::Technical => 320,
            ListeningMode::Spanish => 800,
        }
    }

    pub fn start_capture(
        &self,
        app: AppHandle,
        device_id: String,
        cancel: CancellationToken,
        task: TaskTrackerToken,
    ) -> mpsc::Receiver<AudioFrame> {
        let (frames, receiver) = mpsc::channel(FRAME_QUEUE_CAPACITY);
        let stream = self.clone();
        let capture_app = app.clone();
        let spawn = std::thread::Builder::new()
            .name(format!("wasapi-{:?}", self.source))
            .spawn(move || {
                let _task = task;
                let mut last_level = Instant::now();
                let mut dropped = 0_u64;
                let result = loopback::run_capture(
                    stream.source,
                    &device_id,
                    cancel.clone(),
                    None,
                    stream.frame_samples(),
                    |format| {
                        if !cancel.is_cancelled() {
                            stream.emit_capture(&capture_app, CaptureState::Capturing {
                                format: &format.to_string(),
                            });
                        }
                    },
                    |frame, level, timing| {
                        if cancel.is_cancelled() {
                            return;
                        }
                        if last_level.elapsed() >= Duration::from_millis(50) {
                            let _ = capture_app.emit("audio-level", AudioLevel {
                                capture_id: stream.capture_id,
                                source: stream.source,
                                level,
                            });
                            last_level = Instant::now();
                        }
                        // Each source has its own bounded queue. Keep capture moving
                        // if the provider cannot accept frames as fast as we produce them.
                        if let Err(mpsc::error::TrySendError::Full(_)) =
                            frames.try_send(AudioFrame {
                                bytes: frame, captured_at: timing.captured_at, queued_at: Instant::now(),
                                resampling: timing.resampling, device_clock: timing.device_clock,
                                level,
                            })
                        {
                            dropped += 1;
                            if dropped == 1 || dropped.is_multiple_of(100) {
                                tracing::warn!(source = ?stream.source, dropped, "Audio queue full; dropping incoming frame");
                            }
                        }
                    },
                );
                if let Err(error) = result {
                    let message = devices::describe_error(&error);
                    tracing::warn!(source = ?stream.source, %message, "WASAPI capture failed");
                    if !cancel.is_cancelled() {
                        stream.emit_capture(&capture_app, CaptureState::Error { message: &message });
                    } else {
                        stream.emit_capture(&capture_app, CaptureState::Stopped);
                    }
                } else {
                    stream.emit_capture(&capture_app, CaptureState::Stopped);
                }
            });
        if let Err(error) = spawn {
            self.emit_capture(
                &app,
                CaptureState::Error {
                    message: &format!("Could not start WASAPI capture thread: {error}"),
                },
            );
        }
        receiver
    }

    fn emit_capture(&self, app: &AppHandle, state: CaptureState<'_>) {
        let activity = if matches!(state, CaptureState::Capturing { .. }) {
            SourceActivity::Active
        } else {
            SourceActivity::Off
        };
        window_management::audio_source_changed(app, self.capture_id, self.source, activity);
        let _ = app.emit(
            "capture-state",
            CaptureEvent {
                capture_id: self.capture_id,
                source: self.source,
                state,
            },
        );
    }
}
