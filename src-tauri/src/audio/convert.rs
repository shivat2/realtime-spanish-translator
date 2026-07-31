//! PCM conversion helpers. The capture thread is the only caller of the unsafe WASAPI buffer reader.

pub fn float32_to_mono(samples: &[f32], channels: usize) -> Vec<f32> {
    if channels == 0 {
        return Vec::new();
    }
    samples
        .chunks_exact(channels)
        .map(|frame| frame.iter().copied().sum::<f32>() / channels as f32)
        .collect()
}

pub fn pcm16_to_mono(bytes: &[u8], channels: usize) -> Vec<f32> {
    if channels == 0 {
        return Vec::new();
    }
    let samples: Vec<f32> = bytes
        .chunks_exact(2)
        .map(|sample| i16::from_le_bytes([sample[0], sample[1]]) as f32 / i16::MAX as f32)
        .collect();
    float32_to_mono(&samples, channels)
}

pub fn pcm24_to_mono(bytes: &[u8], channels: usize) -> Vec<f32> {
    if channels == 0 {
        return Vec::new();
    }
    let samples: Vec<f32> = bytes
        .chunks_exact(3)
        .map(|b| {
            let value = ((b[2] as i32) << 24 | (b[1] as i32) << 16 | (b[0] as i32) << 8) >> 8;
            value as f32 / 8_388_607.0
        })
        .collect();
    float32_to_mono(&samples, channels)
}

pub fn pcm32_to_mono(bytes: &[u8], channels: usize) -> Vec<f32> {
    if channels == 0 {
        return Vec::new();
    }
    let samples: Vec<f32> = bytes
        .chunks_exact(4)
        .map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / i32::MAX as f32)
        .collect();
    float32_to_mono(&samples, channels)
}

pub fn f32_to_pcm16(samples: &[f32]) -> Vec<u8> {
    samples
        .iter()
        .flat_map(|v| ((v.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16).to_le_bytes())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn float_stereo_downmixes() {
        assert_eq!(float32_to_mono(&[1.0, -1.0, 0.5, 0.5], 2), vec![0.0, 0.5]);
    }
    #[test]
    fn pcm16_converts() {
        let bytes = [0_u8, 0, 255, 127, 0, 128, 0, 0];
        let out = pcm16_to_mono(&bytes, 2);
        assert!(out[0] > 0.49 && out[0] < 0.51);
        assert!(out[1] < -0.49 && out[1] > -0.51);
    }
}
