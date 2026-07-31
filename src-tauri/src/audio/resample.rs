/// Lightweight frame-local linear resampler. WASAPI delivers a continuous stream and frames are
/// short; this preserves low latency without allocating an unbounded intermediate buffer.
pub fn resample_mono(input: &[f32], input_rate: u32, output_rate: u32) -> Vec<f32> {
    if input_rate == output_rate || input.is_empty() {
        return input.to_vec();
    }
    let length = (input.len() as u64 * output_rate as u64 / input_rate as u64) as usize;
    (0..length)
        .map(|i| {
            let position = i as f64 * input_rate as f64 / output_rate as f64;
            let left = position.floor() as usize;
            let right = (left + 1).min(input.len() - 1);
            let fraction = (position - left as f64) as f32;
            input[left] + (input[right] - input[left]) * fraction
        })
        .collect()
}
