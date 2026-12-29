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
