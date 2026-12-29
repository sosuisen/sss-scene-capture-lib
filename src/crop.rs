use std::path::Path;
use std::time::Duration;
use windows::Foundation::TimeSpan;
use windows::Media::Editing::MediaClip;
use windows::Media::Editing::MediaComposition;
use windows::Media::Editing::MediaTrimmingPreference;
use windows::Media::MediaProperties::AudioEncodingQuality;
use windows::Media::MediaProperties::MediaEncodingProfile;
use windows::Media::Transcoding::TranscodeFailureReason;
use windows::Storage::CreationCollisionOption;
use windows::Storage::StorageFile;
use windows::Storage::StorageFolder;
use windows::core::HSTRING;

type CropResult<T> = Result<T, Box<dyn std::error::Error>>;

const TICKS_PER_SECOND: u128 = 10_000_000;

pub fn crop_video(
    source: &Path,
    start: Duration,
    end: Duration,
    video_out: &Path,
    sound_out: &Path,
) -> CropResult<()> {
    let clip = open_clip(source)?;
    let total = from_time_span(clip.OriginalDuration()?);
    let end = end.min(total);
    if end <= start {
        return Err("the end of the range must be after its start".into());
    }
    clip.SetTrimTimeFromStart(to_time_span(start))?;
    clip.SetTrimTimeFromEnd(to_time_span(total - end))?;
    let composition = MediaComposition::new()?;
    composition.Clips()?.Append(&clip)?;

    let video = create_file(video_out)?;
    let rendered = composition
        .RenderToFileWithTrimmingPreferenceAsync(&video, MediaTrimmingPreference::Precise)?
        .join()?;
    require_rendered(rendered, "video")?;

    let sound = create_file(sound_out)?;
    let profile = MediaEncodingProfile::CreateMp3(AudioEncodingQuality::High)?;
    let rendered = composition
        .RenderToFileWithProfileAsync(&sound, MediaTrimmingPreference::Precise, &profile)?
        .join()?;
    require_rendered(rendered, "sound")
}

pub fn video_duration(path: &Path) -> CropResult<Duration> {
    Ok(from_time_span(open_clip(path)?.OriginalDuration()?))
}

pub(crate) fn open_clip(path: &Path) -> CropResult<MediaClip> {
    let file = StorageFile::GetFileFromPathAsync(&absolute(path)?)?.join()?;
    Ok(MediaClip::CreateFromFileAsync(&file)?.join()?)
}

fn create_file(path: &Path) -> CropResult<StorageFile> {
    let folder = path.parent().ok_or("the output path has no folder")?;
    let name = path.file_name().ok_or("the output path has no file name")?;
    let folder = StorageFolder::GetFolderFromPathAsync(&absolute(folder)?)?.join()?;
    Ok(folder
        .CreateFileAsync(
            &HSTRING::from(name),
            CreationCollisionOption::ReplaceExisting,
        )?
        .join()?)
}

fn absolute(path: &Path) -> CropResult<HSTRING> {
    Ok(HSTRING::from(std::path::absolute(path)?.as_os_str()))
}

fn require_rendered(reason: TranscodeFailureReason, what: &str) -> CropResult<()> {
    if reason == TranscodeFailureReason::None {
        return Ok(());
    }
    Err(format!("the {what} could not be rendered: reason {}", reason.0).into())
}

fn to_time_span(duration: Duration) -> TimeSpan {
    TimeSpan {
        Duration: (duration.as_nanos() / 100) as i64,
    }
}

fn from_time_span(span: TimeSpan) -> Duration {
    let ticks = span.Duration.max(0) as u128;
    Duration::new(
        (ticks / TICKS_PER_SECOND) as u64,
        (ticks % TICKS_PER_SECOND) as u32 * 100,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::AUDIO_DEVICE;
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

    // 開始位置は手前のキーフレームで、終了位置は後ろのキーフレームで切られる。録画のキーフレームは0.5秒ごとにある。
    #[test]
    fn the_range_grows_to_the_key_frame_before_the_start_and_after_the_end() {
        let dir = std::env::temp_dir().join("sss_crop_grows_to_key_frames");
        let source = record(&dir, 4);
        let video = dir.join("cropped.mp4");
        let sound = dir.join("cropped.mp3");

        crop_video(
            &source,
            Duration::from_millis(1300),
            Duration::from_millis(2600),
            &video,
            &sound,
        )
        .unwrap();

        let length = video_duration(&video).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(
            length.abs_diff(Duration::from_secs(2)) < Duration::from_millis(100),
            "the cropped video is {length:?} long"
        );
    }

    // MP3の長さは、切り出した動画の長さと同じである。
    #[test]
    fn the_mp3_is_as_long_as_the_cropped_video() {
        let dir = std::env::temp_dir().join("sss_crop_mp3_matches_the_video");
        let source = record(&dir, 4);
        let video = dir.join("cropped.mp4");
        let sound = dir.join("cropped.mp3");

        crop_video(
            &source,
            Duration::from_millis(1300),
            Duration::from_millis(2600),
            &video,
            &sound,
        )
        .unwrap();

        let video_length = video_duration(&video).unwrap();
        let sound_length = video_duration(&sound).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(
            sound_length.abs_diff(video_length) < Duration::from_millis(150),
            "the MP3 is {sound_length:?} long, the video is {video_length:?} long"
        );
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
