// 別言語向けのC ABI（ADR-003、ADR-005）。ネイティブAPIを呼ぶ薄い翻訳層である。

use crate::Recording;
use crate::capture_primary_monitor;
use crate::crop::crop_video;
use crate::save_image;
use crate::save_mp3;
use crate::save_wav;
use crate::start_recording;
use crate::stop_recording;
use crate::video::Cursor;
use crate::video::VideoRecording;
use crate::video::capture_window;
use crate::video::list_windows;
use crate::video::start_video_recording;
use crate::video::start_window_video_recording;
use crate::video::stop_video_recording;
use std::collections::HashMap;
use std::ffi::CStr;
use std::ffi::c_char;
use std::path::Path;
use std::sync::LazyLock;
use std::sync::Mutex;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;

// 録音のレジストリ。所有権はここにあり、呼び出し側はIDの数値だけを持つ。
static RECORDINGS: LazyLock<Mutex<HashMap<u64, Recording>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

static VIDEO_RECORDINGS: LazyLock<Mutex<HashMap<u64, VideoRecording>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

// IDは1から単調増加で、再利用しない。0は失敗を表すために予約する。
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

// 戻り値のコード。0が成功で、それ以外は失敗の理由を表す。
pub const SSS_OK: i32 = 0;
pub const SSS_ERR_INVALID_ID: i32 = 1;
pub const SSS_ERR_INVALID_PATH: i32 = 2;
pub const SSS_ERR_INVALID_FORMAT: i32 = 3;
pub const SSS_ERR_SAVE_FAILED: i32 = 4;
pub const SSS_ERR_CAPTURE_FAILED: i32 = 5;
// Rust側のpanicを境界で止めたときのコード。panicがextern "C"を越えるのは未定義動作である。
pub const SSS_ERR_PANIC: i32 = 99;

// 保存形式のコード。
pub const SSS_FORMAT_WAV: i32 = 0;
pub const SSS_FORMAT_MP3: i32 = 1;

// カーソルのコード。
pub const SSS_CURSOR_HIDDEN: i32 = 0;
pub const SSS_CURSOR_SHOWN: i32 = 1;

// 録音を始め、IDを返す。失敗したら0を返す。
#[unsafe(no_mangle)]
pub extern "C" fn sss_start_recording() -> u64 {
    std::panic::catch_unwind(|| {
        let Ok(recording) = start_recording() else {
            return 0;
        };
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        RECORDINGS.lock().unwrap().insert(id, recording);
        id
    })
    .unwrap_or(0)
}

#[unsafe(no_mangle)]
pub extern "C" fn sss_start_video_recording(video_path: *const c_char, cursor: i32) -> u64 {
    std::panic::catch_unwind(|| {
        let Some(video_path) = path_from_c(video_path) else {
            return 0;
        };
        let Some(cursor) = cursor_from_code(cursor) else {
            return 0;
        };
        let Ok(recording) = start_video_recording(video_path, cursor) else {
            return 0;
        };
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        VIDEO_RECORDINGS.lock().unwrap().insert(id, recording);
        id
    })
    .unwrap_or(0)
}

// IDの録音を止め、formatの形式でpathに保存する。
#[unsafe(no_mangle)]
pub extern "C" fn sss_stop_recording(id: u64, format: i32, path: *const c_char) -> i32 {
    std::panic::catch_unwind(|| {
        // 引数の検査は録音を取り出す前に行う。不正な引数では録音を止めない。
        let Some(save) = save_fn(format) else {
            return SSS_ERR_INVALID_FORMAT;
        };
        let Some(path) = path_from_c(path) else {
            return SSS_ERR_INVALID_PATH;
        };
        let Some(recording) = RECORDINGS.lock().unwrap().remove(&id) else {
            return SSS_ERR_INVALID_ID;
        };
        let sample_rate = recording.sample_rate;
        let channels = recording.channels;
        let samples = stop_recording(recording);
        match save(&samples, sample_rate, channels, path) {
            Ok(()) => SSS_OK,
            Err(_) => SSS_ERR_SAVE_FAILED,
        }
    })
    .unwrap_or(SSS_ERR_PANIC)
}

#[unsafe(no_mangle)]
pub extern "C" fn sss_start_window_video_recording(
    window: i64,
    video_path: *const c_char,
    cursor: i32,
) -> u64 {
    std::panic::catch_unwind(|| {
        let Some(video_path) = path_from_c(video_path) else {
            return 0;
        };
        let Some(cursor) = cursor_from_code(cursor) else {
            return 0;
        };
        let Ok(recording) = start_window_video_recording(window as isize, video_path, cursor)
        else {
            return 0;
        };
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        VIDEO_RECORDINGS.lock().unwrap().insert(id, recording);
        id
    })
    .unwrap_or(0)
}

#[unsafe(no_mangle)]
pub extern "C" fn sss_capture_window(window: i64, path: *const c_char) -> i32 {
    std::panic::catch_unwind(|| {
        let Some(path) = path_from_c(path) else {
            return SSS_ERR_INVALID_PATH;
        };
        let Ok(image) = capture_window(window as isize) else {
            return SSS_ERR_CAPTURE_FAILED;
        };
        match save_image(&image, path) {
            Ok(()) => SSS_OK,
            Err(_) => SSS_ERR_SAVE_FAILED,
        }
    })
    .unwrap_or(SSS_ERR_PANIC)
}

#[unsafe(no_mangle)]
pub extern "C" fn sss_crop_video(
    source_path: *const c_char,
    start_ms: u64,
    end_ms: u64,
    video_path: *const c_char,
    sound_path: *const c_char,
) -> i32 {
    std::panic::catch_unwind(|| {
        let (Some(source), Some(video), Some(sound)) = (
            path_from_c(source_path),
            path_from_c(video_path),
            path_from_c(sound_path),
        ) else {
            return SSS_ERR_INVALID_PATH;
        };
        let start = Duration::from_millis(start_ms);
        let end = Duration::from_millis(end_ms);
        match crop_video(source, start, end, video, sound) {
            Ok(()) => SSS_OK,
            Err(_) => SSS_ERR_SAVE_FAILED,
        }
    })
    .unwrap_or(SSS_ERR_PANIC)
}

#[unsafe(no_mangle)]
pub extern "C" fn sss_list_windows(buffer: *mut c_char, capacity: usize) -> usize {
    std::panic::catch_unwind(|| {
        let text = window_lines();
        let needed = text.len() + 1;
        if buffer.is_null() || capacity < needed {
            return needed;
        }
        write_c_string(&text, buffer);
        needed
    })
    .unwrap_or(0)
}

// 呼び出し側が、textの長さ＋1バイト以上のバッファを渡している契約で書く。
fn write_c_string(text: &str, buffer: *mut c_char) {
    unsafe {
        std::ptr::copy_nonoverlapping(text.as_ptr(), buffer.cast::<u8>(), text.len());
        *buffer.add(text.len()) = 0;
    }
}

fn window_lines() -> String {
    list_windows()
        .unwrap_or_default()
        .iter()
        .map(|window| {
            let title = window.title.replace(['\t', '\n', '\r', '\0'], " ");
            format!("{}\t{}\n", window.handle, title)
        })
        .collect()
}

#[unsafe(no_mangle)]
pub extern "C" fn sss_stop_video_recording(id: u64, format: i32, sound_path: *const c_char) -> i32 {
    std::panic::catch_unwind(|| {
        let Some(save) = save_fn(format) else {
            return SSS_ERR_INVALID_FORMAT;
        };
        let Some(sound_path) = path_from_c(sound_path) else {
            return SSS_ERR_INVALID_PATH;
        };
        let Some(recording) = VIDEO_RECORDINGS.lock().unwrap().remove(&id) else {
            return SSS_ERR_INVALID_ID;
        };
        let sample_rate = recording.sample_rate;
        let channels = recording.channels;
        let Ok(samples) = stop_video_recording(recording) else {
            return SSS_ERR_CAPTURE_FAILED;
        };
        match save(&samples, sample_rate, channels, sound_path) {
            Ok(()) => SSS_OK,
            Err(_) => SSS_ERR_SAVE_FAILED,
        }
    })
    .unwrap_or(SSS_ERR_PANIC)
}

// プライマリーモニターのスクリーンショットを撮り、PNGとしてpathに保存する。
#[unsafe(no_mangle)]
pub extern "C" fn sss_capture_primary_monitor(path: *const c_char) -> i32 {
    std::panic::catch_unwind(|| {
        let Some(path) = path_from_c(path) else {
            return SSS_ERR_INVALID_PATH;
        };
        let Ok(image) = capture_primary_monitor() else {
            return SSS_ERR_CAPTURE_FAILED;
        };
        match save_image(&image, path) {
            Ok(()) => SSS_OK,
            Err(_) => SSS_ERR_SAVE_FAILED,
        }
    })
    .unwrap_or(SSS_ERR_PANIC)
}

type SaveFn = fn(&[f32], u32, u16, &Path) -> Result<(), Box<dyn std::error::Error>>;

fn cursor_from_code(code: i32) -> Option<Cursor> {
    match code {
        SSS_CURSOR_HIDDEN => Some(Cursor::Hidden),
        SSS_CURSOR_SHOWN => Some(Cursor::Shown),
        _ => None,
    }
}

fn save_fn(format: i32) -> Option<SaveFn> {
    match format {
        SSS_FORMAT_WAV => Some(save_wav),
        SSS_FORMAT_MP3 => Some(save_mp3),
        _ => None,
    }
}

// C文字列をパスにする。NULLかUTF-8でなければNoneを返す。
// NULLでないポインタは、呼び出し側がNUL終端の文字列を渡している契約で読む。
fn path_from_c<'a>(path: *const c_char) -> Option<&'a Path> {
    if path.is_null() {
        return None;
    }
    let path = unsafe { CStr::from_ptr(path) }.to_str().ok()?;
    Some(Path::new(path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::AUDIO_DEVICE;
    use crate::tests::play_test_tone;
    use std::ffi::CString;
    use std::time::Duration;

    // sss_start_recordingは、0以外のIDを返す。
    #[test]
    fn sss_start_recording_returns_non_zero_id() {
        let _audio = AUDIO_DEVICE.lock().unwrap_or_else(|e| e.into_inner());

        let id = sss_start_recording();

        assert_ne!(id, 0);
        // 後片付け。録音を止めてデバイスを返す。
        let recording = RECORDINGS.lock().unwrap().remove(&id).unwrap();
        stop_recording(recording);
    }

    // 無効なIDでsss_stop_recordingを呼ぶと、SSS_ERR_INVALID_IDを返す。
    #[test]
    fn sss_stop_recording_returns_invalid_id_error_for_unknown_id() {
        let path = CString::new("unused.wav").unwrap();
        let code = sss_stop_recording(u64::MAX, SSS_FORMAT_WAV, path.as_ptr());
        assert_eq!(code, SSS_ERR_INVALID_ID);
    }

    // sss_stop_recordingは、形式コードWAVで指定パスにファイルを書き、SSS_OKを返す。
    #[test]
    fn sss_stop_recording_writes_wav_to_the_given_path() {
        let path = std::env::temp_dir().join("sss_ffi_test_stop.wav");
        let c_path = CString::new(path.to_str().unwrap()).unwrap();
        let _audio = AUDIO_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let id = sss_start_recording();

        let code = sss_stop_recording(id, SSS_FORMAT_WAV, c_path.as_ptr());

        assert_eq!(code, SSS_OK);
        assert!(path.is_file(), "{} was not written", path.display());
        std::fs::remove_file(&path).unwrap();
    }

    // sss_stop_recordingは、形式コードMP3で指定パスにファイルを書き、SSS_OKを返す。
    #[test]
    fn sss_stop_recording_writes_mp3_to_the_given_path() {
        let path = std::env::temp_dir().join("sss_ffi_test_stop.mp3");
        let c_path = CString::new(path.to_str().unwrap()).unwrap();
        let _audio = AUDIO_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let _tone = play_test_tone().unwrap();
        let id = sss_start_recording();
        std::thread::sleep(Duration::from_millis(500));

        let code = sss_stop_recording(id, SSS_FORMAT_MP3, c_path.as_ptr());

        assert_eq!(code, SSS_OK);
        let bytes = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        // MP3フレームはFF Fx（同期ワード）で始まる。WAVならRIFFで始まる。
        assert_eq!(
            bytes[0],
            0xFF,
            "not an MP3 frame: {:02X?}",
            &bytes[..4.min(bytes.len())]
        );
    }

    // 同じIDで2回目のsss_stop_recordingを呼ぶと、SSS_ERR_INVALID_IDを返す。
    #[test]
    fn sss_stop_recording_returns_invalid_id_error_on_second_call() {
        let path = std::env::temp_dir().join("sss_ffi_test_stop_twice.wav");
        let c_path = CString::new(path.to_str().unwrap()).unwrap();
        let _audio = AUDIO_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let id = sss_start_recording();
        assert_eq!(
            sss_stop_recording(id, SSS_FORMAT_WAV, c_path.as_ptr()),
            SSS_OK
        );
        std::fs::remove_file(&path).unwrap();

        let code = sss_stop_recording(id, SSS_FORMAT_WAV, c_path.as_ptr());

        assert_eq!(code, SSS_ERR_INVALID_ID);
        assert!(!path.exists(), "second call must not write a file");
    }

    // 不正な形式コードを渡すと、SSS_ERR_INVALID_FORMATを返す。録音は止めない。
    #[test]
    fn sss_stop_recording_returns_invalid_format_error_and_keeps_recording() {
        let path = std::env::temp_dir().join("sss_ffi_test_bad_format.wav");
        let c_path = CString::new(path.to_str().unwrap()).unwrap();
        let _audio = AUDIO_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let id = sss_start_recording();

        let code = sss_stop_recording(id, 99, c_path.as_ptr());

        assert_eq!(code, SSS_ERR_INVALID_FORMAT);
        assert!(!path.exists(), "invalid format must not write a file");
        // 録音は生きているので、正しい形式で止められる。
        assert_eq!(
            sss_stop_recording(id, SSS_FORMAT_WAV, c_path.as_ptr()),
            SSS_OK
        );
        std::fs::remove_file(&path).unwrap();
    }

    // パスがNULLのとき、SSS_ERR_INVALID_PATHを返す。録音は止めない。
    #[test]
    fn sss_stop_recording_returns_invalid_path_error_for_null_path() {
        let _audio = AUDIO_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let id = sss_start_recording();

        let code = sss_stop_recording(id, SSS_FORMAT_WAV, std::ptr::null());

        assert_eq!(code, SSS_ERR_INVALID_PATH);
        let path = std::env::temp_dir().join("sss_ffi_test_null_path.wav");
        let c_path = CString::new(path.to_str().unwrap()).unwrap();
        assert_eq!(
            sss_stop_recording(id, SSS_FORMAT_WAV, c_path.as_ptr()),
            SSS_OK
        );
        std::fs::remove_file(&path).unwrap();
    }

    // sss_capture_primary_monitorは、指定パスにPNGを書き、SSS_OKを返す。
    #[test]
    fn sss_capture_primary_monitor_writes_png_to_the_given_path() {
        let path = std::env::temp_dir().join("sss_ffi_test_screen.png");
        let c_path = CString::new(path.to_str().unwrap()).unwrap();

        let code = sss_capture_primary_monitor(c_path.as_ptr());

        assert_eq!(code, SSS_OK);
        let bytes = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(&bytes[..4], [0x89, b'P', b'N', b'G'], "not a PNG file");
    }

    // sss_capture_primary_monitorは、パスがNULLのときSSS_ERR_INVALID_PATHを返す。
    #[test]
    fn sss_capture_primary_monitor_returns_invalid_path_error_for_null_path() {
        assert_eq!(
            sss_capture_primary_monitor(std::ptr::null()),
            SSS_ERR_INVALID_PATH
        );
    }

    // sss_start_video_recordingは、0以外のIDを返す。
    #[test]
    fn sss_start_video_recording_returns_non_zero_id() {
        let _audio = AUDIO_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let video = std::env::temp_dir().join("sss_ffi_test_start_video.mp4");
        let c_video = CString::new(video.to_str().unwrap()).unwrap();

        let id = sss_start_video_recording(c_video.as_ptr(), SSS_CURSOR_HIDDEN);

        assert_ne!(id, 0);
        let recording = VIDEO_RECORDINGS.lock().unwrap().remove(&id).unwrap();
        stop_video_recording(recording).unwrap();
        std::fs::remove_file(&video).unwrap();
    }

    // sss_stop_video_recordingは、動画を閉じ、サウンドを指定パスに書き、SSS_OKを返す。
    #[test]
    fn sss_stop_video_recording_closes_the_video_and_writes_the_sound() {
        let _audio = AUDIO_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let video = std::env::temp_dir().join("sss_ffi_test_stop_video.mp4");
        let sound = std::env::temp_dir().join("sss_ffi_test_stop_video.mp3");
        let c_video = CString::new(video.to_str().unwrap()).unwrap();
        let c_sound = CString::new(sound.to_str().unwrap()).unwrap();
        let _tone = play_test_tone().unwrap();
        let id = sss_start_video_recording(c_video.as_ptr(), SSS_CURSOR_SHOWN);
        std::thread::sleep(Duration::from_millis(500));

        let code = sss_stop_video_recording(id, SSS_FORMAT_MP3, c_sound.as_ptr());

        assert_eq!(code, SSS_OK);
        let video_bytes = std::fs::read(&video).unwrap();
        let sound_bytes = std::fs::read(&sound).unwrap();
        std::fs::remove_file(&video).unwrap();
        std::fs::remove_file(&sound).unwrap();
        assert_eq!(&video_bytes[4..8], b"ftyp", "not an MP4 file");
        assert_eq!(sound_bytes[0], 0xFF, "not an MP3 frame");
    }

    // sss_start_video_recordingは、パスがNULLのとき0を返す。
    #[test]
    fn sss_start_video_recording_returns_zero_for_null_path() {
        assert_eq!(
            sss_start_video_recording(std::ptr::null(), SSS_CURSOR_SHOWN),
            0
        );
    }

    // sss_start_video_recordingは、カーソルのコードが不正なとき0を返し、動画を書かない。
    #[test]
    fn sss_start_video_recording_returns_zero_for_an_invalid_cursor_code() {
        let _audio = AUDIO_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let video = std::env::temp_dir().join("sss_ffi_test_bad_cursor.mp4");
        let c_video = CString::new(video.to_str().unwrap()).unwrap();

        let id = sss_start_video_recording(c_video.as_ptr(), 99);

        assert_eq!(id, 0);
        assert!(
            !video.exists(),
            "an invalid cursor code must not write a file"
        );
    }

    // 無効なIDでsss_stop_video_recordingを呼ぶと、SSS_ERR_INVALID_IDを返す。
    #[test]
    fn sss_stop_video_recording_returns_invalid_id_error_for_unknown_id() {
        let sound = CString::new("unused.mp3").unwrap();

        let code = sss_stop_video_recording(u64::MAX, SSS_FORMAT_MP3, sound.as_ptr());

        assert_eq!(code, SSS_ERR_INVALID_ID);
    }

    // 不正な形式コードやNULLのパスを渡すと、エラーコードを返す。録画は止めない。
    #[test]
    fn sss_stop_video_recording_returns_an_error_for_bad_arguments_and_keeps_recording() {
        let _audio = AUDIO_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let video = std::env::temp_dir().join("sss_ffi_test_bad_arguments.mp4");
        let sound = std::env::temp_dir().join("sss_ffi_test_bad_arguments.wav");
        let c_video = CString::new(video.to_str().unwrap()).unwrap();
        let c_sound = CString::new(sound.to_str().unwrap()).unwrap();
        let id = sss_start_video_recording(c_video.as_ptr(), SSS_CURSOR_SHOWN);

        let bad_format = sss_stop_video_recording(id, 99, c_sound.as_ptr());
        let null_path = sss_stop_video_recording(id, SSS_FORMAT_WAV, std::ptr::null());

        assert_eq!(bad_format, SSS_ERR_INVALID_FORMAT);
        assert_eq!(null_path, SSS_ERR_INVALID_PATH);
        assert!(!sound.exists(), "bad arguments must not write a file");
        assert_eq!(
            sss_stop_video_recording(id, SSS_FORMAT_WAV, c_sound.as_ptr()),
            SSS_OK
        );
        std::fs::remove_file(&video).unwrap();
        std::fs::remove_file(&sound).unwrap();
    }

    fn foreground_window() -> i64 {
        windows_capture::window::Window::foreground()
            .unwrap()
            .as_raw_hwnd() as i64
    }

    const NO_SUCH_WINDOW: i64 = 1;

    // sss_list_windowsは、必要なバイト数を返し、足りるバッファには「ハンドル、タブ、タイトル、改行」の行を書く。
    #[test]
    fn sss_list_windows_returns_the_needed_size_and_writes_one_line_per_window() {
        let needed = sss_list_windows(std::ptr::null_mut(), 0);
        let mut buffer = vec![0u8; needed + 4096];

        let written = sss_list_windows(buffer.as_mut_ptr().cast(), buffer.len());

        assert!(needed > 1);
        let text = CStr::from_bytes_until_nul(&buffer[..written])
            .unwrap()
            .to_str()
            .unwrap();
        let foreground = foreground_window().to_string();
        let line = text
            .lines()
            .find(|line| line.split('\t').next() == Some(foreground.as_str()))
            .unwrap();
        assert!(!line.split_once('\t').unwrap().1.is_empty());
    }

    // sss_list_windowsは、バッファが足りないとき、何も書かずに必要なバイト数を返す。
    #[test]
    fn sss_list_windows_writes_nothing_into_a_buffer_that_is_too_small() {
        let mut buffer = [0x55u8; 2];

        let needed = sss_list_windows(buffer.as_mut_ptr().cast(), buffer.len());

        assert!(needed > buffer.len());
        assert_eq!(buffer, [0x55, 0x55]);
    }

    // sss_capture_windowは、指定パスにPNGを書き、SSS_OKを返す。
    #[test]
    fn sss_capture_window_writes_png_to_the_given_path() {
        let path = std::env::temp_dir().join("sss_ffi_test_window.png");
        let c_path = CString::new(path.to_str().unwrap()).unwrap();

        let code = sss_capture_window(foreground_window(), c_path.as_ptr());

        assert_eq!(code, SSS_OK);
        let bytes = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(&bytes[..4], [0x89, b'P', b'N', b'G'], "not a PNG file");
    }

    // sss_capture_windowは、存在しないウィンドウではSSS_ERR_CAPTURE_FAILEDを、NULLのパスではSSS_ERR_INVALID_PATHを返す。
    #[test]
    fn sss_capture_window_returns_an_error_for_a_missing_window_or_a_null_path() {
        let path = CString::new("unused.png").unwrap();

        let missing = sss_capture_window(NO_SUCH_WINDOW, path.as_ptr());
        let null_path = sss_capture_window(foreground_window(), std::ptr::null());

        assert_eq!(missing, SSS_ERR_CAPTURE_FAILED);
        assert_eq!(null_path, SSS_ERR_INVALID_PATH);
    }

    // sss_start_window_video_recordingは、0以外のIDを返し、sss_stop_video_recordingで止められる。
    #[test]
    fn sss_start_window_video_recording_returns_an_id_that_can_be_stopped() {
        let _audio = AUDIO_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let video = std::env::temp_dir().join("sss_ffi_test_window_video.mp4");
        let sound = std::env::temp_dir().join("sss_ffi_test_window_video.wav");
        let c_video = CString::new(video.to_str().unwrap()).unwrap();
        let c_sound = CString::new(sound.to_str().unwrap()).unwrap();

        let id = sss_start_window_video_recording(
            foreground_window(),
            c_video.as_ptr(),
            SSS_CURSOR_HIDDEN,
        );

        assert_ne!(id, 0);
        assert_eq!(
            sss_stop_video_recording(id, SSS_FORMAT_WAV, c_sound.as_ptr()),
            SSS_OK
        );
        std::fs::remove_file(&video).unwrap();
        std::fs::remove_file(&sound).unwrap();
    }

    // sss_start_window_video_recordingは、存在しないウィンドウやNULLのパスでは0を返す。
    #[test]
    fn sss_start_window_video_recording_returns_zero_for_a_missing_window_or_a_null_path() {
        let _audio = AUDIO_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let video = CString::new("unused.mp4").unwrap();

        let missing =
            sss_start_window_video_recording(NO_SUCH_WINDOW, video.as_ptr(), SSS_CURSOR_SHOWN);
        let null_path = sss_start_window_video_recording(
            foreground_window(),
            std::ptr::null(),
            SSS_CURSOR_SHOWN,
        );

        assert_eq!(missing, 0);
        assert_eq!(null_path, 0);
    }

    // sss_start_window_video_recordingは、カーソルのコードが不正なとき0を返し、動画を書かない。
    #[test]
    fn sss_start_window_video_recording_returns_zero_for_an_invalid_cursor_code() {
        let _audio = AUDIO_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
        let video = std::env::temp_dir().join("sss_ffi_test_window_bad_cursor.mp4");
        let c_video = CString::new(video.to_str().unwrap()).unwrap();

        let id = sss_start_window_video_recording(foreground_window(), c_video.as_ptr(), 99);

        assert_eq!(id, 0);
        assert!(
            !video.exists(),
            "an invalid cursor code must not write a file"
        );
    }

    // sss_crop_videoは、動画とMP3を指定パスに書き、SSS_OKを返す。
    #[test]
    fn sss_crop_video_writes_the_video_and_the_sound() {
        let dir = std::env::temp_dir().join("sss_ffi_test_crop");
        std::fs::create_dir_all(&dir).unwrap();
        let source = CString::new(dir.join("source.mp4").to_str().unwrap()).unwrap();
        let sound = CString::new(dir.join("source.wav").to_str().unwrap()).unwrap();
        let video_out = CString::new(dir.join("cropped.mp4").to_str().unwrap()).unwrap();
        let sound_out = CString::new(dir.join("cropped.mp3").to_str().unwrap()).unwrap();
        {
            let _audio = AUDIO_DEVICE.lock().unwrap_or_else(|e| e.into_inner());
            let id = sss_start_video_recording(source.as_ptr(), SSS_CURSOR_SHOWN);
            std::thread::sleep(std::time::Duration::from_secs(2));
            sss_stop_video_recording(id, SSS_FORMAT_WAV, sound.as_ptr());
        }

        let code = sss_crop_video(
            source.as_ptr(),
            500,
            1500,
            video_out.as_ptr(),
            sound_out.as_ptr(),
        );

        let video_size = std::fs::metadata(dir.join("cropped.mp4")).map(|m| m.len());
        let sound_size = std::fs::metadata(dir.join("cropped.mp3")).map(|m| m.len());
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(code, SSS_OK);
        assert!(video_size.unwrap() > 0);
        assert!(sound_size.unwrap() > 0);
    }

    // sss_crop_videoは、NULLのパスではSSS_ERR_INVALID_PATHを、切り出せないときはSSS_ERR_SAVE_FAILEDを返す。
    #[test]
    fn sss_crop_video_returns_an_error_for_a_null_path_or_a_missing_video() {
        let dir = std::env::temp_dir();
        let missing = CString::new(dir.join("sss_ffi_no_such.mp4").to_str().unwrap()).unwrap();
        let video_out = CString::new(dir.join("sss_ffi_unused.mp4").to_str().unwrap()).unwrap();
        let sound_out = CString::new(dir.join("sss_ffi_unused.mp3").to_str().unwrap()).unwrap();

        let null_path = sss_crop_video(
            std::ptr::null(),
            0,
            1000,
            video_out.as_ptr(),
            sound_out.as_ptr(),
        );
        let no_video = sss_crop_video(
            missing.as_ptr(),
            0,
            1000,
            video_out.as_ptr(),
            sound_out.as_ptr(),
        );

        assert_eq!(null_path, SSS_ERR_INVALID_PATH);
        assert_eq!(no_video, SSS_ERR_SAVE_FAILED);
    }
}
