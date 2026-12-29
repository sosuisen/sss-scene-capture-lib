const PCM_CHANNELS: usize = 2;

fn to_stereo_pcm16(samples: &[f32], channels: u16) -> Vec<u8> {
    let channels = usize::from(channels);
    let mut bytes = Vec::with_capacity(samples.len() / channels * PCM_CHANNELS * 2);
    for frame in samples.chunks_exact(channels) {
        let left = frame[0];
        let right = frame.get(1).copied().unwrap_or(left);
        for sample in [left, right] {
            let value = (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16;
            bytes.extend_from_slice(&value.to_le_bytes());
        }
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    // ステレオのf32サンプルは、16ビットPCMのリトルエンディアンのバイト列になる。
    #[test]
    fn stereo_f32_samples_become_16_bit_little_endian_pcm_bytes() {
        let bytes = to_stereo_pcm16(&[0.0, 1.0, -1.0, 0.5], 2);

        assert_eq!(bytes, [0x00, 0x00, 0xFF, 0x7F, 0x01, 0x80, 0x00, 0x40]);
    }
}
