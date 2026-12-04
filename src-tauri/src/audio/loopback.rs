//! WASAPI shared-mode output and microphone capture. All Windows calls belong to the capture
//! thread, which owns the COM apartment and releases the audio client before returning.
use crate::audio::{convert, devices, resample, AudioSource};
use anyhow::{bail, Context, Result};
use std::{
    slice,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;
use windows::{
    core::GUID,
    Win32::{
        Media::{
            Audio::{
                IAudioCaptureClient, IAudioClient, AUDCLNT_BUFFERFLAGS_SILENT,
                AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR, AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVE_FORMAT_PCM,
            },
            KernelStreaming::{KSDATAFORMAT_SUBTYPE_PCM, WAVE_FORMAT_EXTENSIBLE},
        },
        System::{
            Com::{CoTaskMemFree, CLSCTX_ALL},
            Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
        },
    },
};

#[derive(Debug, Clone)]
pub struct CaptureFormat {
    pub sample_rate: u32,
    pub channels: usize,
    pub bits_per_sample: u16,
    pub is_float: bool,
}

pub struct CaptureTiming {
    pub captured_at: Instant,
    pub resampling: Duration,
    pub device_clock: bool,
}

struct PacketClock {
    origin: Instant,
    qpc_100ns: u64,
}

impl PacketClock {
    fn new() -> Option<Self> {
        let mut frequency = 0;
        let mut counter = 0;
        // Both APIs write a single i64 to a live out pointer.
        unsafe { QueryPerformanceFrequency(&mut frequency) }.ok()?;
        let before = Instant::now();
        unsafe { QueryPerformanceCounter(&mut counter) }.ok()?;
        let after = Instant::now();
        (frequency > 0 && counter >= 0).then(|| Self {
            origin: before + after.duration_since(before) / 2,
            qpc_100ns: (counter as u128 * 10_000_000 / frequency as u128) as u64,
        })
    }

    fn packet_end(&self, first_sample_100ns: u64, frames: u32, rate: u32) -> Option<Instant> {
        let end_100ns =
            first_sample_100ns.checked_add(u64::from(frames) * 10_000_000 / u64::from(rate))?;
        let distance = Duration::from_nanos(end_100ns.abs_diff(self.qpc_100ns).checked_mul(100)?);
        if end_100ns >= self.qpc_100ns {
            self.origin.checked_add(distance)
        } else {
            self.origin.checked_sub(distance)
        }
    }
}
impl std::fmt::Display for CaptureFormat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} Hz · {} channel{} · {}-bit {} → 16 kHz mono PCM",
            self.sample_rate,
            self.channels,
            if self.channels == 1 { "" } else { "s" },
            self.bits_per_sample,
            if self.is_float { "float" } else { "PCM" }
        )
    }
}

pub fn run_capture(
    source: AudioSource,
    device_id: &str,
    cancel: CancellationToken,
    max_duration: Option<Duration>,
    output_frame_samples: usize,
    on_started: impl FnOnce(&CaptureFormat),
    mut on_frame: impl FnMut(Vec<u8>, f32, CaptureTiming),
) -> Result<()> {
    if cancel.is_cancelled() {
        return Ok(());
    }
    tracing::info!(?source, "WASAPI capture thread started");
    let _com = devices::initialize_com()?;
    unsafe {
        let device = devices::open_device(device_id, source)?;
        let client: IAudioClient = device
            .Activate(CLSCTX_ALL, None)
            .context("WASAPI could not activate the selected audio device")?;
        let mix = client
            .GetMixFormat()
            .context("WASAPI could not get the device mix format")?;
        // GetMixFormat allocates this structure with the COM task allocator. Free it
        // before returning a parse error, then after Initialize has copied it.
        let format = match parse_format(mix) {
            Ok(format) => format,
            Err(error) => {
                CoTaskMemFree(Some(mix.cast()));
                return Err(error);
            }
        };
        tracing::info!(
            sample_rate = format.sample_rate,
            channels = format.channels,
            bits = format.bits_per_sample,
            is_float = format.is_float,
            ?source,
            "selected WASAPI capture format"
        );
        let initialize = client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            capture_flags(source),
            0,
            0,
            mix,
            None,
        );
        CoTaskMemFree(Some(mix.cast()));
        initialize.context("WASAPI shared-mode capture initialization failed")?;
        let capture: IAudioCaptureClient = client
            .GetService()
            .context("WASAPI could not obtain the capture client")?;
        client.Start().context("WASAPI capture could not start")?;
        on_started(&format);
        let started = Instant::now();
        let clock = PacketClock::new();
        let mut pending = Vec::<f32>::new();
        while !cancel.is_cancelled()
            && max_duration.is_none_or(|duration| started.elapsed() < duration)
        {
            let packets = capture
                .GetNextPacketSize()
                .context("WASAPI capture device disappeared")?;
            if packets == 0 {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }
            let mut data = std::ptr::null_mut();
            let mut frames = 0_u32;
            let mut flags = 0_u32;
            let mut packet_qpc = 0_u64;
            capture
                .GetBuffer(
                    &mut data,
                    &mut frames,
                    &mut flags,
                    None,
                    Some(&mut packet_qpc),
                )
                .context("WASAPI could not read an audio packet")?;
            let packet_read = Instant::now();
            let device_end = clock
                .as_ref()
                .filter(|_| {
                    packet_qpc != 0 && flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 == 0
                })
                .and_then(|clock| clock.packet_end(packet_qpc, frames, format.sample_rate))
                .filter(|end| *end <= packet_read + Duration::from_millis(5));
            let decoded = if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || frames == 0 {
                Ok(vec![0.0; frames as usize])
            } else {
                let byte_count =
                    frames as usize * format.channels * (format.bits_per_sample as usize / 8);
                let bytes = slice::from_raw_parts(data, byte_count);
                decode(bytes, &format)
            };
            capture
                .ReleaseBuffer(frames)
                .context("WASAPI could not release an audio packet")?;
            let resample_started = Instant::now();
            let converted = resample::resample_mono(&decoded?, format.sample_rate, 16_000);
            let resampling = resample_started.elapsed();
            pending.extend(converted);
            while pending.len() >= output_frame_samples {
                let frame: Vec<f32> = pending.drain(..output_frame_samples).collect();
                let level = (frame.iter().map(|value| value * value).sum::<f32>()
                    / output_frame_samples as f32)
                    .sqrt();
                let tail = Duration::from_secs_f64(pending.len() as f64 / 16_000.0);
                let captured_at = device_end
                    .unwrap_or(packet_read)
                    .min(packet_read)
                    .checked_sub(tail)
                    .unwrap_or(packet_read);
                on_frame(
                    convert::f32_to_pcm16(&frame),
                    level,
                    CaptureTiming {
                        captured_at,
                        resampling,
                        device_clock: device_end.is_some(),
                    },
                );
            }
        }
        let _ = client.Stop();
        Ok(())
    }
}

fn capture_flags(source: AudioSource) -> u32 {
    match source {
        AudioSource::System => AUDCLNT_STREAMFLAGS_LOOPBACK,
        AudioSource::Microphone => 0,
    }
}

unsafe fn parse_format(format: *mut WAVEFORMATEX) -> Result<CaptureFormat> {
    let tag = std::ptr::addr_of!((*format).wFormatTag).read_unaligned();
    let channels = std::ptr::addr_of!((*format).nChannels).read_unaligned();
    let sample_rate = std::ptr::addr_of!((*format).nSamplesPerSec).read_unaligned();
    let bits = std::ptr::addr_of!((*format).wBitsPerSample).read_unaligned();
    let subformat = if tag as u32 == WAVE_FORMAT_EXTENSIBLE {
        Some(
            std::ptr::addr_of!((*format.cast::<WAVEFORMATEXTENSIBLE>()).SubFormat).read_unaligned(),
        )
    } else {
        None
    };
    let is_float =
        tag == 3 || subformat == Some(GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71));
    let pcm = tag as u32 == WAVE_FORMAT_PCM || subformat == Some(KSDATAFORMAT_SUBTYPE_PCM);
    if !is_float && !pcm {
        bail!("Unsupported Windows output sample format (tag {tag})");
    }
    if channels == 0 || sample_rate == 0 {
        bail!("Windows output device reported an invalid audio format");
    }
    if !(is_float && bits == 32 || pcm && matches!(bits, 16 | 24 | 32)) {
        bail!("Unsupported Windows output bit depth: {bits}");
    }
    Ok(CaptureFormat {
        sample_rate,
        channels: channels as usize,
        bits_per_sample: bits,
        is_float,
    })
}

fn decode(bytes: &[u8], format: &CaptureFormat) -> Result<Vec<f32>> {
    match (format.is_float, format.bits_per_sample) {
        (true, 32) => {
            let values: Vec<f32> = bytes
                .chunks_exact(4)
                .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                .collect();
            Ok(convert::float32_to_mono(&values, format.channels))
        }
        (false, 16) => Ok(convert::pcm16_to_mono(bytes, format.channels)),
        (false, 24) => Ok(convert::pcm24_to_mono(bytes, format.channels)),
        (false, 32) => Ok(convert::pcm32_to_mono(bytes, format.channels)),
        _ => bail!("Unsupported Windows output sample format"),
    }
}

pub fn wav_bytes(pcm: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(44 + pcm.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36_u32 + pcm.len() as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes());
    out.extend_from_slice(&16_000_u32.to_le_bytes());
    out.extend_from_slice(&32_000_u32.to_le_bytes());
    out.extend_from_slice(&2_u16.to_le_bytes());
    out.extend_from_slice(&16_u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
    out.extend_from_slice(pcm);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qpc_packet_clock_anchors_the_last_native_sample() {
        let origin = Instant::now();
        let clock = PacketClock {
            origin,
            qpc_100ns: 10_000_000,
        };
        // The first 48 kHz sample predates the anchor by 20 ms, and the
        // 480-sample packet spans 10 ms.
        let end = clock.packet_end(9_800_000, 480, 48_000).unwrap();
        assert_eq!(origin.duration_since(end), Duration::from_millis(10));
    }

    #[test]
    fn loopback_flag_is_only_used_for_system_audio() {
        assert_eq!(
            capture_flags(AudioSource::System),
            AUDCLNT_STREAMFLAGS_LOOPBACK
        );
        assert_eq!(capture_flags(AudioSource::Microphone), 0);
    }

    #[test]
    fn generated_wav_has_pcm_header() {
        let wav = wav_bytes(&vec![0_u8; 1_600]);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 16_000);
        assert_eq!(wav.len(), 1_644);
    }
}
