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

    // 3チャンネル以上のサンプルは、先頭の2チャンネルだけが残る。
    #[test]
    fn only_the_first_two_channels_remain_for_three_or_more_channels() {
        let bytes = to_stereo_pcm16(&[1.0, -1.0, 0.5, 0.0, 0.0, 0.5], 3);

        assert_eq!(bytes, [0xFF, 0x7F, 0x01, 0x80, 0x00, 0x00, 0x00, 0x00]);
    }

    // モノラルのサンプルは、左右に同じ値が入る。
    #[test]
    fn a_mono_sample_goes_to_both_left_and_right() {
        let bytes = to_stereo_pcm16(&[1.0], 1);

        assert_eq!(bytes, [0xFF, 0x7F, 0xFF, 0x7F]);
    }

    // 範囲を超えたサンプルは、16ビットの上限と下限に丸められる。
    #[test]
    fn samples_out_of_range_are_clamped_to_the_16_bit_limits() {
        let bytes = to_stereo_pcm16(&[2.0, -2.0], 2);

        assert_eq!(bytes, [0xFF, 0x7F, 0x01, 0x80]);
    }
}
