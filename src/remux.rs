use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;
use windows::Win32::Media::MediaFoundation::IMFSample;
use windows::Win32::Media::MediaFoundation::IMFSinkWriter;
use windows::Win32::Media::MediaFoundation::IMFSourceReader;
use windows::Win32::Media::MediaFoundation::MF_SINK_WRITER_DISABLE_THROTTLING;
use windows::Win32::Media::MediaFoundation::MF_SOURCE_READER_ALL_STREAMS;
use windows::Win32::Media::MediaFoundation::MF_SOURCE_READER_FIRST_AUDIO_STREAM;
use windows::Win32::Media::MediaFoundation::MF_SOURCE_READER_FIRST_VIDEO_STREAM;
use windows::Win32::Media::MediaFoundation::MF_SOURCE_READERF_ENDOFSTREAM;
use windows::Win32::Media::MediaFoundation::MF_VERSION;
use windows::Win32::Media::MediaFoundation::MFCreateAttributes;
use windows::Win32::Media::MediaFoundation::MFCreateSinkWriterFromURL;
use windows::Win32::Media::MediaFoundation::MFCreateSourceReaderFromURL;
use windows::Win32::Media::MediaFoundation::MFSTARTUP_FULL;
use windows::Win32::Media::MediaFoundation::MFSampleExtension_CleanPoint;
use windows::Win32::Media::MediaFoundation::MFSampleExtension_DecodeTimestamp;
use windows::Win32::Media::MediaFoundation::MFStartup;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::core::GUID;
use windows::core::HSTRING;

type RemuxResult<T> = Result<T, Box<dyn std::error::Error>>;

const TICKS_PER_MILLI: i64 = 10_000;
const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
const AUDIO: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;

pub(crate) struct CopiedRange {
    pub(crate) start: Duration,
    pub(crate) end: Duration,
}

static MEDIA_FOUNDATION: OnceLock<Result<(), String>> = OnceLock::new();

fn start_media_foundation() -> RemuxResult<()> {
    let started = MEDIA_FOUNDATION.get_or_init(|| {
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }.map_err(|e| e.to_string())
    });
    Ok(started.clone()?)
}

struct Track {
    source: u32,
    target: u32,
    pending: Option<(i64, IMFSample)>,
    finished: bool,
}

pub(crate) fn copy_range(
    source: &Path,
    start: Duration,
    end: Duration,
    target: &Path,
) -> RemuxResult<CopiedRange> {
    start_media_foundation()?;
    let reader = open_reader(source)?;
    let writer = create_writer(target)?;
    let mut video = add_track(&reader, &writer, VIDEO)?;
    let mut audio = add_track(&reader, &writer, AUDIO).ok();
    let first = key_frame_at_or_before(&reader, to_ticks(start))?;
    seek(&reader, first)?;
    unsafe { writer.BeginWriting()? };

    let end_ticks = to_ticks(end);
    let mut last = first;
    // When the video track ends before the range does, the sound goes on
    // up to the end of the range.
    let mut sound_limit = end_ticks;
    while let Some((time, sample)) = next(&reader, &mut video)? {
        if time >= end_ticks && is_key_frame(&sample) {
            last = time;
            sound_limit = time;
            break;
        }
        last = time + unsafe { sample.GetSampleDuration() }.unwrap_or(0);
        if let Some(audio) = audio.as_mut() {
            copy_audio_before(&reader, &writer, audio, time, first)?;
        }
        write(&writer, &video, time, &sample, first)?;
    }
    if let Some(audio) = audio.as_mut() {
        let sound_end = copy_audio_before(&reader, &writer, audio, sound_limit.max(last), first)?;
        last = last.max(sound_end);
    }
    unsafe { writer.Finalize()? };
    Ok(CopiedRange {
        start: from_ticks(first),
        end: from_ticks(last),
    })
}

fn open_reader(source: &Path) -> RemuxResult<IMFSourceReader> {
    let url = HSTRING::from(std::path::absolute(source)?.as_os_str());
    let reader = unsafe { MFCreateSourceReaderFromURL(&url, None)? };
    unsafe {
        reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
        reader.SetStreamSelection(VIDEO, true)?;
    }
    Ok(reader)
}

fn create_writer(target: &Path) -> RemuxResult<IMFSinkWriter> {
    let url = HSTRING::from(std::path::absolute(target)?.as_os_str());
    let mut attributes = None;
    unsafe { MFCreateAttributes(&mut attributes, 1)? };
    let attributes = attributes.ok_or("no attributes")?;
    unsafe { attributes.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)? };
    Ok(unsafe { MFCreateSinkWriterFromURL(&url, None, &attributes)? })
}

fn add_track(reader: &IMFSourceReader, writer: &IMFSinkWriter, source: u32) -> RemuxResult<Track> {
    let media_type = unsafe { reader.GetNativeMediaType(source, 0)? };
    unsafe { reader.SetStreamSelection(source, true)? };
    let target = unsafe { writer.AddStream(&media_type)? };
    unsafe { writer.SetInputMediaType(target, &media_type, None)? };
    Ok(Track {
        source,
        target,
        pending: None,
        finished: false,
    })
}

fn key_frame_at_or_before(reader: &IMFSourceReader, position: i64) -> RemuxResult<i64> {
    seek(reader, position)?;
    let mut probe = Track {
        source: VIDEO,
        target: 0,
        pending: None,
        finished: false,
    };
    let (time, _) = next(reader, &mut probe)?.ok_or("the start is after the last frame")?;
    Ok(time)
}

fn seek(reader: &IMFSourceReader, position: i64) -> RemuxResult<()> {
    unsafe { reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(position))? };
    Ok(())
}

fn next(reader: &IMFSourceReader, track: &mut Track) -> RemuxResult<Option<(i64, IMFSample)>> {
    if let Some(pending) = track.pending.take() {
        return Ok(Some(pending));
    }
    while !track.finished {
        let mut flags = 0u32;
        let mut time = 0i64;
        let mut sample = None;
        unsafe {
            reader.ReadSample(
                track.source,
                0,
                None,
                Some(&mut flags),
                Some(&mut time),
                Some(&mut sample),
            )?
        };
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            track.finished = true;
        }
        if let Some(sample) = sample {
            return Ok(Some((time, sample)));
        }
    }
    Ok(None)
}

fn copy_audio_before(
    reader: &IMFSourceReader,
    writer: &IMFSinkWriter,
    audio: &mut Track,
    limit: i64,
    origin: i64,
) -> RemuxResult<i64> {
    let mut written_up_to = origin;
    while let Some((time, sample)) = next(reader, audio)? {
        if time >= limit {
            audio.pending = Some((time, sample));
            break;
        }
        if time >= origin {
            written_up_to = time + unsafe { sample.GetSampleDuration() }.unwrap_or(0);
            write(writer, audio, time, &sample, origin)?;
        }
    }
    Ok(written_up_to)
}

fn write(
    writer: &IMFSinkWriter,
    track: &Track,
    time: i64,
    sample: &IMFSample,
    origin: i64,
) -> RemuxResult<()> {
    unsafe {
        sample.SetSampleTime(time - origin)?;
        if let Ok(decode) = sample.GetUINT64(&MFSampleExtension_DecodeTimestamp) {
            sample.SetUINT64(
                &MFSampleExtension_DecodeTimestamp,
                (decode as i64 - origin) as u64,
            )?;
        }
        writer.WriteSample(track.target, sample)?;
    }
    Ok(())
}

fn is_key_frame(sample: &IMFSample) -> bool {
    unsafe { sample.GetUINT32(&MFSampleExtension_CleanPoint) }.unwrap_or(0) != 0
}

fn to_ticks(duration: Duration) -> i64 {
    duration.as_millis() as i64 * TICKS_PER_MILLI
}

fn from_ticks(ticks: i64) -> Duration {
    Duration::from_nanos(ticks.max(0) as u64 * 100)
}
