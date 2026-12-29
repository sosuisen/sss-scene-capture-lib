#[cfg(test)]
mod tests {
    use super::*;
    use crate::AUDIO_DEVICE;
    use crate::video::start_video_recording;
    use crate::video::stop_video_recording;
    use std::path::Path;
    use std::path::PathBuf;
    use std::time::Duration;

    fn record(dir: &Path, seconds: u64) -> PathBuf {
        let _audio = AUDIO_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join("source.mp4");
        let recording = start_video_recording(&path).unwrap();
        std::thread::sleep(Duration::from_secs(seconds));
        stop_video_recording(recording).unwrap();
        path
    }

    fn contains(haystack: &[u8], needle: &[u8]) -> bool {
        haystack.windows(needle.len()).any(|w| w == needle)
    }

    // 3秒の録画を1秒から2秒で切り出すと、約1秒のH.264のMP4と、MP3が書かれる。
    #[test]
    fn cropping_one_second_out_of_a_recording_writes_a_short_mp4_and_an_mp3() {
        let dir = std::env::temp_dir().join("sss_crop_writes_a_short_mp4");
        let source = record(&dir, 3);
        let video = dir.join("cropped.mp4");
        let sound = dir.join("cropped.mp3");

        crop_video(
            &source,
            Duration::from_secs(1),
            Duration::from_secs(2),
            &video,
            &sound,
        )
        .unwrap();

        let length = video_duration(&video).unwrap();
        let bytes = std::fs::read(&video).unwrap();
        let sound_size = std::fs::metadata(&sound).unwrap().len();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(contains(&bytes, b"avc1"), "no H.264 track");
        assert!(
            (800..=1300).contains(&length.as_millis()),
            "the cropped video is {length:?} long"
        );
        assert!(sound_size > 0, "the MP3 is empty");
    }

    // 終了位置が開始位置以下のとき、エラーになり、何も書かれない。
    #[test]
    fn an_end_that_is_not_after_the_start_is_an_error() {
        let dir = std::env::temp_dir().join("sss_crop_rejects_an_empty_range");
        let source = record(&dir, 1);
        let video = dir.join("cropped.mp4");
        let sound = dir.join("cropped.mp3");

        let result = crop_video(
            &source,
            Duration::from_millis(500),
            Duration::from_millis(500),
            &video,
            &sound,
        );

        let written = video.exists() || sound.exists();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(result.is_err());
        assert!(!written, "no file must be written");
    }

    // 終了位置が動画の長さを超えるとき、動画のラストまでが切り出される。
    #[test]
    fn an_end_past_the_length_crops_up_to_the_end_of_the_video() {
        let dir = std::env::temp_dir().join("sss_crop_clamps_the_end");
        let source = record(&dir, 2);
        let video = dir.join("cropped.mp4");
        let sound = dir.join("cropped.mp3");
        let total = video_duration(&source).unwrap();

        crop_video(
            &source,
            Duration::from_secs(1),
            Duration::from_secs(60),
            &video,
            &sound,
        )
        .unwrap();

        let length = video_duration(&video).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        let expected = total - Duration::from_secs(1);
        assert!(
            length.abs_diff(expected) < Duration::from_millis(300),
            "the cropped video is {length:?} long, expected about {expected:?}"
        );
    }

    // 存在しない動画では、エラーになる。
    #[test]
    fn cropping_a_video_that_does_not_exist_is_an_error() {
        let dir = std::env::temp_dir();

        let result = crop_video(
            &dir.join("sss_crop_no_such_video.mp4"),
            Duration::ZERO,
            Duration::from_secs(1),
            &dir.join("sss_crop_unused.mp4"),
            &dir.join("sss_crop_unused.mp3"),
        );

        assert!(result.is_err());
    }
}
