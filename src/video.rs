use crate::Recording;
use crate::start_recording_with_tap;
use crate::stop_recording;
use std::path::Path;
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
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
use windows_capture::settings::MinimumUpdateIntervalSettings;
use windows_capture::settings::SecondaryWindowSettings;
use windows_capture::settings::Settings;

const FRAME_RATE: u32 = 30;
const VIDEO_BITRATE: u32 = 15_000_000;
const PCM_CHANNELS: usize = 2;
const PCM_BITS: u32 = 16;
const AAC_SAMPLE_RATES: [u32; 2] = [44_100, 48_000];

type HandlerError = Box<dyn std::error::Error + Send + Sync>;

pub struct VideoRecording {
    pub sample_rate: u32,
    pub channels: u16,
    recording: Recording,
    control: CaptureControl<VideoHandler, HandlerError>,
}

struct VideoFlags {
    path: PathBuf,
    width: u32,
    height: u32,
    sample_rate: u32,
    channels: u16,
    audio: Receiver<Vec<f32>>,
}

struct VideoHandler {
    encoder: Option<VideoEncoder>,
    audio: Receiver<Vec<f32>>,
    channels: u16,
    started: bool,
}

impl VideoHandler {
    fn send_queued_audio(&mut self) -> Result<(), HandlerError> {
        let Some(encoder) = self.encoder.as_mut() else {
            return Ok(());
        };
        for samples in self.audio.try_iter() {
            encoder.send_audio_buffer(&to_stereo_pcm16(&samples, self.channels), 0)?;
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
        let flags = ctx.flags;
        let encoder = VideoEncoder::new(
            VideoSettingsBuilder::new(flags.width, flags.height)
                .sub_type(VideoSettingsSubType::H264)
                .frame_rate(FRAME_RATE)
                .bitrate(VIDEO_BITRATE),
            AudioSettingsBuilder::new()
                .sample_rate(flags.sample_rate)
                .channel_count(PCM_CHANNELS as u32)
                .bit_per_sample(PCM_BITS),
            ContainerSettingsBuilder::new(),
            &flags.path,
        )?;
        Ok(Self {
            encoder: Some(encoder),
            audio: flags.audio,
            channels: flags.channels,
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
            self.audio.try_iter().for_each(drop);
            self.started = true;
        }
        if let Some(encoder) = self.encoder.as_mut() {
            encoder.send_frame(frame)?;
        }
        Ok(())
    }
}

pub fn start_video_recording(path: &Path) -> Result<VideoRecording, Box<dyn std::error::Error>> {
    let monitor = Monitor::primary()?;
    let (tap, audio) = channel();
    let recording = start_recording_with_tap(Some(tap))?;
    let sample_rate = recording.sample_rate;
    let channels = recording.channels;
    if !AAC_SAMPLE_RATES.contains(&sample_rate) {
        stop_recording(recording);
        return Err(format!("the sample rate {sample_rate}Hz cannot be encoded to AAC").into());
    }
    let flags = VideoFlags {
        path: path.to_path_buf(),
        width: monitor.width()? & !1,
        height: monitor.height()? & !1,
        sample_rate,
        channels,
        audio,
    };
    let settings = Settings::new(
        monitor,
        CursorCaptureSettings::Default,
        DrawBorderSettings::WithoutBorder,
        SecondaryWindowSettings::Default,
        MinimumUpdateIntervalSettings::Custom(Duration::from_secs(1) / FRAME_RATE),
        DirtyRegionSettings::Default,
        ColorFormat::Bgra8,
        flags,
    );
    match VideoHandler::start_free_threaded(settings) {
        Ok(control) => {
            recording.samples.lock().unwrap().clear();
            Ok(VideoRecording {
                sample_rate,
                channels,
                recording,
                control,
            })
        }
        Err(e) => {
            stop_recording(recording);
            Err(e.to_string().into())
        }
    }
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

        let recording = start_video_recording(&path).unwrap();
        std::thread::sleep(Duration::from_secs(1));
        stop_video_recording(recording).unwrap();

        let bytes = std::fs::read(&path).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(&bytes[4..8], b"ftyp", "not an MP4 file");
        assert!(contains(&bytes, b"avc1"), "no H.264 track");
        assert!(contains(&bytes, b"mp4a"), "no AAC track");
    }

    // 録画を止めると、録音したサンプル列が返る。
    #[test]
    fn stopping_the_video_recording_returns_the_recorded_samples() {
        let _audio = AUDIO_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join("sss_video_returns_samples");
        std::fs::create_dir_all(&dir).unwrap();
        let _tone = play_test_tone().unwrap();

        let recording = start_video_recording(&dir.join("video.mp4")).unwrap();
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
