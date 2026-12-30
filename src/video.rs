use crate::Recording;
use crate::start_recording_with_tap;
use crate::stop_recording;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::mpsc::Receiver;
use std::sync::mpsc::Sender;
use std::sync::mpsc::channel;
use std::time::Duration;
use windows_capture::capture::CaptureControl;
use windows_capture::capture::Context;
use windows_capture::capture::GraphicsCaptureApiHandler;
use windows_capture::encoder::AudioSettingsBuilder;
use windows_capture::encoder::ContainerSettingsBuilder;
use windows_capture::encoder::VideoEncoder;
use windows_capture::encoder::VideoSettingsBuilder;
use windows_capture::encoder::VideoSettingsSubType;
use windows_capture::frame::Frame;
use windows_capture::graphics_capture_api::InternalCaptureControl;
use windows_capture::monitor::Monitor;
use windows_capture::settings::ColorFormat;
use windows_capture::settings::CursorCaptureSettings;
use windows_capture::settings::DirtyRegionSettings;
use windows_capture::settings::DrawBorderSettings;
use windows_capture::settings::GraphicsCaptureItemType;
use windows_capture::settings::MinimumUpdateIntervalSettings;
use windows_capture::settings::SecondaryWindowSettings;
use windows_capture::settings::Settings;
use windows_capture::window::Window;
use xcap::image::RgbaImage;

const FRAME_RATE: u32 = 60;
const VIDEO_BITRATE: u32 = 30_000_000;
const PCM_CHANNELS: usize = 2;
const PCM_BITS: u32 = 16;
const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(5);
const AAC_SAMPLE_RATES: [u32; 2] = [44_100, 48_000];

type HandlerError = Box<dyn std::error::Error + Send + Sync>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Cursor {
    Shown,
    Hidden,
}

impl From<Cursor> for CursorCaptureSettings {
    fn from(cursor: Cursor) -> Self {
        match cursor {
            Cursor::Shown => Self::WithCursor,
            Cursor::Hidden => Self::WithoutCursor,
        }
    }
}

pub struct VideoRecording {
    pub sample_rate: u32,
    pub channels: u16,
    recording: Recording,
    control: CaptureControl<VideoHandler, HandlerError>,
}

struct VideoFlags {
    path: PathBuf,
    sample_rate: u32,
    channels: u16,
    audio: Receiver<Vec<f32>>,
    samples: Arc<Mutex<Vec<f32>>>,
    ready: Sender<()>,
}

struct VideoHandler {
    flags: VideoFlags,
    encoder: Option<VideoEncoder>,
    started: bool,
}

impl VideoHandler {
    fn start(&mut self, frame: &Frame) -> Result<(), HandlerError> {
        self.encoder = Some(VideoEncoder::new(
            VideoSettingsBuilder::new(frame.width() & !1, frame.height() & !1)
                .sub_type(VideoSettingsSubType::H264)
                .frame_rate(FRAME_RATE)
                .bitrate(VIDEO_BITRATE),
            AudioSettingsBuilder::new()
                .sample_rate(self.flags.sample_rate)
                .channel_count(PCM_CHANNELS as u32)
                .bit_per_sample(PCM_BITS),
            ContainerSettingsBuilder::new(),
            &self.flags.path,
        )?);
        self.flags.audio.try_iter().for_each(drop);
        self.flags.samples.lock().unwrap().clear();
        self.started = true;
        let _ = self.flags.ready.send(());
        Ok(())
    }

    fn send_queued_audio(&mut self) -> Result<(), HandlerError> {
        let Some(encoder) = self.encoder.as_mut() else {
            return Ok(());
        };
        for samples in self.flags.audio.try_iter() {
            encoder.send_audio_buffer(&to_stereo_pcm16(&samples, self.flags.channels), 0)?;
        }
        Ok(())
    }

    fn finish(&mut self) -> Result<(), HandlerError> {
        self.send_queued_audio()?;
        if let Some(encoder) = self.encoder.take() {
            encoder.finish()?;
        }
        Ok(())
    }
}

impl GraphicsCaptureApiHandler for VideoHandler {
    type Flags = VideoFlags;
    type Error = HandlerError;

    fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
        Ok(Self {
            flags: ctx.flags,
            encoder: None,
            started: false,
        })
    }

    fn on_frame_arrived(
        &mut self,
        frame: &mut Frame,
        _capture_control: InternalCaptureControl,
    ) -> Result<(), Self::Error> {
        if self.started {
            self.send_queued_audio()?;
        } else {
            self.start(frame)?;
        }
        if let Some(encoder) = self.encoder.as_mut() {
            encoder.send_frame(frame)?;
        }
        Ok(())
    }
}

pub fn start_video_recording(
    path: &Path,
    cursor: Cursor,
) -> Result<VideoRecording, Box<dyn std::error::Error>> {
    start(Monitor::primary()?, path, cursor)
}

pub fn start_window_video_recording(
    handle: isize,
    path: &Path,
    cursor: Cursor,
) -> Result<VideoRecording, Box<dyn std::error::Error>> {
    start(window(handle)?, path, cursor)
}

pub struct WindowInfo {
    pub handle: isize,
    pub title: String,
}

pub fn list_windows() -> Result<Vec<WindowInfo>, Box<dyn std::error::Error>> {
    let windows = Window::enumerate()?
        .into_iter()
        .filter_map(|window| {
            let title = window.title().ok()?;
            (!title.is_empty()).then(|| WindowInfo {
                handle: window.as_raw_hwnd() as isize,
                title,
            })
        })
        .collect();
    Ok(windows)
}

pub fn capture_window(handle: isize) -> Result<RgbaImage, Box<dyn std::error::Error>> {
    let (image, captured) = channel();
    let settings = Settings::new(
        window(handle)?,
        CursorCaptureSettings::WithoutCursor,
        DrawBorderSettings::WithoutBorder,
        SecondaryWindowSettings::Default,
        MinimumUpdateIntervalSettings::Default,
        DirtyRegionSettings::Default,
        ColorFormat::Rgba8,
        image,
    );
    let control = ScreenshotHandler::start_free_threaded(settings).map_err(|e| e.to_string())?;
    let image = captured.recv_timeout(FIRST_FRAME_TIMEOUT);
    control.stop().map_err(|e| e.to_string())?;
    Ok(image.map_err(|_| "no frame arrived from the window")?)
}

struct ScreenshotHandler {
    image: Option<Sender<RgbaImage>>,
}

impl GraphicsCaptureApiHandler for ScreenshotHandler {
    type Flags = Sender<RgbaImage>;
    type Error = HandlerError;

    fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
        Ok(Self {
            image: Some(ctx.flags),
        })
    }

    fn on_frame_arrived(
        &mut self,
        frame: &mut Frame,
        _capture_control: InternalCaptureControl,
    ) -> Result<(), Self::Error> {
        let Some(image) = self.image.take() else {
            return Ok(());
        };
        let buffer = frame.buffer()?;
        let mut pixels = Vec::new();
        let pixels = buffer.as_nopadding_buffer(&mut pixels).to_vec();
        let captured = RgbaImage::from_raw(buffer.width(), buffer.height(), pixels)
            .ok_or("the frame has an unexpected size")?;
        let _ = image.send(captured);
        Ok(())
    }
}

fn window(handle: isize) -> Result<Window, Box<dyn std::error::Error>> {
    let window = Window::from_raw_hwnd(handle as *mut std::ffi::c_void);
    if !window.is_valid() {
        return Err("window not found".into());
    }
    Ok(window)
}

fn start<T>(
    item: T,
    path: &Path,
    cursor: Cursor,
) -> Result<VideoRecording, Box<dyn std::error::Error>>
where
    T: TryInto<GraphicsCaptureItemType> + Send + 'static,
{
    let (tap, audio) = channel();
    let (ready, started) = channel();
    let recording = start_recording_with_tap(Some(tap))?;
    let sample_rate = recording.sample_rate;
    let channels = recording.channels;
    if !AAC_SAMPLE_RATES.contains(&sample_rate) {
        stop_recording(recording);
        return Err(format!("the sample rate {sample_rate}Hz cannot be encoded to AAC").into());
    }
    let flags = VideoFlags {
        path: path.to_path_buf(),
        sample_rate,
        channels,
        audio,
        samples: Arc::clone(&recording.samples),
        ready,
    };
    let settings = Settings::new(
        item,
        cursor.into(),
        DrawBorderSettings::WithoutBorder,
        SecondaryWindowSettings::Default,
        MinimumUpdateIntervalSettings::Custom(Duration::from_secs(1) / FRAME_RATE),
        DirtyRegionSettings::Default,
        ColorFormat::Bgra8,
        flags,
    );
    let control = match VideoHandler::start_free_threaded(settings) {
        Ok(control) => control,
        Err(e) => {
            stop_recording(recording);
            return Err(e.to_string().into());
        }
    };
    if started.recv_timeout(FIRST_FRAME_TIMEOUT).is_err() {
        stop_recording(recording);
        let reason = match control.stop() {
            Err(e) => e.to_string(),
            Ok(()) => "no frame arrived from the capture target".to_string(),
        };
        return Err(reason.into());
    }
    Ok(VideoRecording {
        sample_rate,
        channels,
        recording,
        control,
    })
}

pub fn stop_video_recording(video: VideoRecording) -> Result<Vec<f32>, Box<dyn std::error::Error>> {
    let samples = stop_recording(video.recording);
    let finished = video.control.callback().lock().finish();
    let stopped = video.control.stop();
    finished.map_err(|e| e.to_string())?;
    stopped.map_err(|e| e.to_string())?;
    Ok(samples)
}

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
    use crate::tests::AUDIO_DEVICE;
    use crate::tests::play_test_tone;
    use std::time::Duration;

    const NO_SUCH_WINDOW: isize = 1;

    fn contains(bytes: &[u8], needle: &[u8]) -> bool {
        bytes.windows(needle.len()).any(|window| window == needle)
    }

    // 録画を1秒間実行して止めると、指定パスにH.264とAACのMP4が書かれる。
    #[test]
    fn recording_for_one_second_writes_an_mp4_with_h264_and_aac_to_the_given_path() {
        let _audio = AUDIO_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join("sss_video_writes_an_mp4");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("video.mp4");
        let _tone = play_test_tone().unwrap();

        let recording = start_video_recording(&path, Cursor::Shown).unwrap();
        std::thread::sleep(Duration::from_secs(1));
        stop_video_recording(recording).unwrap();

        let bytes = std::fs::read(&path).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(&bytes[4..8], b"ftyp", "not an MP4 file");
        assert!(contains(&bytes, b"avc1"), "no H.264 track");
        assert!(contains(&bytes, b"mp4a"), "no AAC track");
    }

    // 録画した動画は60fpsである。
    #[test]
    fn a_recorded_video_has_sixty_frames_per_second() {
        let _audio = AUDIO_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join("sss_video_has_sixty_frames");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("video.mp4");

        let recording = start_video_recording(&path, Cursor::Shown).unwrap();
        std::thread::sleep(Duration::from_secs(2));
        stop_video_recording(recording).unwrap();

        let rate = crate::crop::open_clip(&path)
            .unwrap()
            .GetVideoEncodingProperties()
            .unwrap()
            .FrameRate()
            .unwrap();
        let frames_per_second =
            f64::from(rate.Numerator().unwrap()) / f64::from(rate.Denominator().unwrap());
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(
            (frames_per_second - 60.0).abs() < 1.0,
            "the video has {frames_per_second} frames per second"
        );
    }

    fn foreground_window() -> isize {
        Window::foreground().unwrap().as_raw_hwnd() as isize
    }

    // ウィンドウを指定して録画を1秒間実行して止めると、指定パスにH.264のMP4が書かれる。
    #[test]
    fn recording_a_window_for_one_second_writes_an_mp4_to_the_given_path() {
        let _audio = AUDIO_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join("sss_video_window_writes_an_mp4");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("video.mp4");

        let recording =
            start_window_video_recording(foreground_window(), &path, Cursor::Shown).unwrap();
        std::thread::sleep(Duration::from_secs(1));
        stop_video_recording(recording).unwrap();

        let bytes = std::fs::read(&path).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(&bytes[4..8], b"ftyp", "not an MP4 file");
        assert!(contains(&bytes, b"avc1"), "no H.264 track");
    }

    // 存在しないウィンドウでは、録画を始められない。
    #[test]
    fn recording_cannot_start_for_a_window_that_does_not_exist() {
        let _audio = AUDIO_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let path = std::env::temp_dir().join("sss_video_no_such_window.mp4");

        let result = start_window_video_recording(NO_SUCH_WINDOW, &path, Cursor::Shown);

        assert!(result.is_err());
        assert!(!path.exists(), "no file must be written");
    }

    // ウィンドウの一覧に、最前面のウィンドウがタイトルつきで入っている。
    #[test]
    fn the_window_list_has_the_foreground_window_with_its_title() {
        let foreground = foreground_window();

        let windows = list_windows().unwrap();

        let found = windows.iter().find(|w| w.handle == foreground).unwrap();
        assert!(!found.title.is_empty());
    }

    // 指定したウィンドウのスクリーンショットが撮れる。
    #[test]
    fn captures_a_screenshot_of_the_given_window() {
        let image = capture_window(foreground_window()).unwrap();

        assert!(image.width() > 0);
        assert!(image.height() > 0);
    }

    // 存在しないウィンドウのスクリーンショットは、エラーになる。
    #[test]
    fn capturing_a_window_that_does_not_exist_is_an_error() {
        assert!(capture_window(NO_SUCH_WINDOW).is_err());
    }

    // 録画を止めると、録音したサンプル列が返る。
    #[test]
    fn stopping_the_video_recording_returns_the_recorded_samples() {
        let _audio = AUDIO_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join("sss_video_returns_samples");
        std::fs::create_dir_all(&dir).unwrap();
        let _tone = play_test_tone().unwrap();

        let recording = start_video_recording(&dir.join("video.mp4"), Cursor::Shown).unwrap();
        let expected = recording.sample_rate as usize * usize::from(recording.channels);
        std::thread::sleep(Duration::from_secs(1));
        let samples = stop_video_recording(recording).unwrap();

        std::fs::remove_dir_all(&dir).unwrap();
        assert!(
            samples.len().abs_diff(expected) <= expected / 5,
            "Expected about {expected} samples, but got {}",
            samples.len()
        );
    }

    // カーソルを映さない指定は、キャプチャの設定でカーソルなしになる。映す指定は、カーソルありになる。
    #[test]
    fn a_hidden_cursor_becomes_the_setting_without_the_cursor_and_a_shown_one_with_it() {
        assert_eq!(
            CursorCaptureSettings::from(Cursor::Hidden),
            CursorCaptureSettings::WithoutCursor
        );
        assert_eq!(
            CursorCaptureSettings::from(Cursor::Shown),
            CursorCaptureSettings::WithCursor
        );
    }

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
