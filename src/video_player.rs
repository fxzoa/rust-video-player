use egui::{Color32, ColorImage};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackState {
    Stopped,
    Playing,
    Paused,
}

#[derive(Clone)]
pub struct VideoFrame {
    pub id: u64,
    pub image: Arc<ColorImage>,
}

#[derive(Clone)]
pub struct PlayerSnapshot {
    pub state: PlaybackState,
    pub position: Duration,
    pub duration: Option<Duration>,
    pub volume: f32,
    pub finished_counter: u64,
    pub last_error: Option<String>,
}

impl Default for PlayerSnapshot {
    fn default() -> Self {
        Self {
            state: PlaybackState::Stopped,
            position: Duration::ZERO,
            duration: None,
            volume: 1.0,
            finished_counter: 0,
            last_error: None,
        }
    }
}

enum PlayerCommand {
    PlayFile(PathBuf),
    Pause,
    Resume,
    Stop,
    SetVolume(f32),
    Seek(Duration),
}

pub struct VideoPlayer {
    tx: Sender<PlayerCommand>,
    snapshot: Arc<Mutex<PlayerSnapshot>>,
    latest_frame: Arc<Mutex<Option<VideoFrame>>>,
}

impl Default for VideoPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl VideoPlayer {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        let snapshot = Arc::new(Mutex::new(PlayerSnapshot::default()));
        let latest_frame = Arc::new(Mutex::new(None));
        let worker_snapshot = Arc::clone(&snapshot);
        let worker_frame = Arc::clone(&latest_frame);

        thread::spawn(move || video_worker(rx, worker_snapshot, worker_frame));

        Self {
            tx,
            snapshot,
            latest_frame,
        }
    }

    pub fn snapshot(&self) -> PlayerSnapshot {
        self.snapshot
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default()
    }

    pub fn take_latest_frame(&self) -> Option<VideoFrame> {
        self.latest_frame.lock().ok().and_then(|mut f| f.take())
    }

    pub fn play_file(&self, path: PathBuf) {
        let _ = self.tx.send(PlayerCommand::PlayFile(path));
    }

    pub fn pause(&self) {
        let _ = self.tx.send(PlayerCommand::Pause);
    }

    pub fn resume(&self) {
        let _ = self.tx.send(PlayerCommand::Resume);
    }

    pub fn stop(&self) {
        let _ = self.tx.send(PlayerCommand::Stop);
    }

    pub fn set_volume(&self, volume: f32) {
        let _ = self.tx.send(PlayerCommand::SetVolume(volume.clamp(0.0, 1.5)));
    }

    pub fn seek(&self, pos: Duration) {
        let _ = self.tx.send(PlayerCommand::Seek(pos));
    }
}

#[cfg(windows)]
fn video_worker(
    rx: Receiver<PlayerCommand>,
    snapshot: Arc<Mutex<PlayerSnapshot>>,
    latest_frame: Arc<Mutex<Option<VideoFrame>>>,
) {
    use rodio::{buffer::SamplesBuffer, OutputStream, OutputStreamHandle, Sink};
    use std::collections::VecDeque;
    use std::time::Instant;
    use windows::core::{GUID, HSTRING, PROPVARIANT};
    use windows::Win32::Media::MediaFoundation::{
        IMFMediaType, IMFSample, IMFSourceReader, MFCreateAttributes, MFCreateMediaType,
        MFCreateSourceReaderFromURL, MFMediaType_Audio, MFMediaType_Video, MFShutdown, MFStartup,
        MFAudioFormat_Float, MFAudioFormat_PCM, MFSTARTUP_NOSOCKET, MFVideoFormat_ARGB32,
        MFVideoFormat_NV12, MFVideoFormat_RGB32, MF_MT_AUDIO_BITS_PER_SAMPLE,
        MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_FRAME_SIZE,
        MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_PD_DURATION, MF_SOURCE_READER_ANY_STREAM,
        MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, MF_SOURCE_READER_MEDIASOURCE,
        MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED, MF_SOURCE_READERF_ENDOFSTREAM,
    };
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

    fn log_diag(msg: &str) {
        let log_path = std::env::temp_dir().join("rust-video-player.log");
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_path)
        {
            use std::io::Write;
            let _ = writeln!(f, "{msg}");
        }
    }

    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        if let Err(e) = MFStartup(MF_VERSION_CONST, MFSTARTUP_NOSOCKET) {
            log_diag(&format!("MFStartup failed: {e}"));
        }
    }

    let mut audio_out: Result<(OutputStream, OutputStreamHandle), String> =
        OutputStream::try_default().map_err(|e| format!("オーディオ初期化失敗: {e}"));

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum AudioFormatKind {
        Float32,
        Pcm16,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum VideoPixelFormat {
        Rgb32,
        Nv12,
    }

    struct ActiveMedia {
        reader: IMFSourceReader,
        video_stream_idx: u32,
        audio_stream_idx: Option<u32>,
        width: usize,
        height: usize,
        pixel_format: VideoPixelFormat,
        audio_channels: u16,
        audio_sample_rate: u32,
        audio_format: AudioFormatKind,
        sink: Option<Sink>,
        video_queue: VecDeque<(Duration, ColorImage)>,
        eof_reached: bool,
        base_pos: Duration,
        clock_start: Instant,
        paused_pos: Duration,
    }

    let mut active: Option<ActiveMedia> = None;
    let mut current_volume: f32 = 1.0;
    let mut frame_counter: u64 = 0;

    let open_media = |path: &PathBuf,
                      audio_handle: Option<&OutputStreamHandle>,
                      vol: f32|
     -> Result<(ActiveMedia, Option<Duration>), String> {
        unsafe {
            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 1)
                .map_err(|e| format!("MFCreateAttributes 失敗: {e}"))?;
            let attrs = attrs.ok_or("MFCreateAttributes returned None")?;
            attrs
                .SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)
                .map_err(|e| format!("VideoProcessing 設定失敗: {e}"))?;

            let url = HSTRING::from(path.as_os_str());
            let reader = MFCreateSourceReaderFromURL(&url, &attrs)
                .map_err(|e| format!("動画ファイルを開けません ({}): {e}", path.display()))?;

            // Discover exact 0-based stream indices for video and audio
            let mut found_video_idx: Option<u32> = None;
            let mut found_audio_idx: Option<u32> = None;
            for idx in 0u32..16 {
                let Ok(native_type) = reader.GetNativeMediaType(idx, 0) else {
                    break;
                };
                if let Ok(major) = native_type.GetGUID(&MF_MT_MAJOR_TYPE) {
                    if major == MFMediaType_Video && found_video_idx.is_none() {
                        found_video_idx = Some(idx);
                    } else if major == MFMediaType_Audio && found_audio_idx.is_none() {
                        found_audio_idx = Some(idx);
                    }
                }
            }

            let v_idx = found_video_idx
                .ok_or_else(|| "映像ストリームが見つかりませんでした".to_string())?;

            // Configure video stream: try RGB32 -> ARGB32 -> NV12
            let video_type: IMFMediaType =
                MFCreateMediaType().map_err(|e| format!("MFCreateMediaType 失敗: {e}"))?;
            video_type
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| format!("Video MajorType 失敗: {e}"))?;

            let mut pixel_format = VideoPixelFormat::Rgb32;
            video_type
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
                .map_err(|e| format!("Video Subtype 失敗: {e}"))?;

            if reader.SetCurrentMediaType(v_idx, None, &video_type).is_err() {
                let _ = video_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_ARGB32);
                if reader.SetCurrentMediaType(v_idx, None, &video_type).is_err() {
                    let _ = video_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12);
                    reader
                        .SetCurrentMediaType(v_idx, None, &video_type)
                        .map_err(|e| format!("映像デコーダ初期化失敗 (RGB32/ARGB32/NV12): {e}"))?;
                    pixel_format = VideoPixelFormat::Nv12;
                }
            }

            let actual_v_type = reader
                .GetCurrentMediaType(v_idx)
                .map_err(|e| format!("映像型取得失敗: {e}"))?;
            if let Ok(sub) = actual_v_type.GetGUID(&MF_MT_SUBTYPE) {
                if sub == MFVideoFormat_NV12 {
                    pixel_format = VideoPixelFormat::Nv12;
                }
            }
            let frame_size = actual_v_type
                .GetUINT64(&MF_MT_FRAME_SIZE)
                .map_err(|e| format!("解像度取得失敗: {e}"))?;
            let width = (frame_size >> 32) as usize;
            let height = (frame_size & 0xFFFF_FFFF) as usize;

            let duration = reader
                .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
                .ok()
                .and_then(|pv| u64::try_from(&pv).ok())
                .map(|d100ns| Duration::from_nanos(d100ns.saturating_mul(100)));

            // Configure optional audio stream (try IEEE Float first, fallback to 16-bit PCM)
            let mut audio_stream_idx = None;
            let mut audio_channels = 2u16;
            let mut audio_sample_rate = 44100u32;
            let mut audio_format = AudioFormatKind::Float32;
            let mut sink = None;

            if let Some(a_idx) = found_audio_idx {
                if let Ok(audio_type) = MFCreateMediaType() {
                    let _ = audio_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio);
                    let _ = audio_type.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float);
                    let mut configured = reader.SetCurrentMediaType(a_idx, None, &audio_type).is_ok();
                    if !configured {
                        let _ = audio_type.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM);
                        let _ = audio_type.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16);
                        configured = reader.SetCurrentMediaType(a_idx, None, &audio_type).is_ok();
                        if configured {
                            audio_format = AudioFormatKind::Pcm16;
                        }
                    }

                    if configured {
                        if let Ok(actual_a) = reader.GetCurrentMediaType(a_idx) {
                            audio_channels = actual_a
                                .GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)
                                .unwrap_or(2) as u16;
                            audio_sample_rate = actual_a
                                .GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)
                                .unwrap_or(44100);
                            if let Ok(sub) = actual_a.GetGUID(&MF_MT_SUBTYPE) {
                                if sub == MFAudioFormat_PCM {
                                    audio_format = AudioFormatKind::Pcm16;
                                }
                            }
                            audio_stream_idx = Some(a_idx);
                            if let Some(h) = audio_handle {
                                if let Ok(s) = Sink::try_new(h) {
                                    s.set_volume(vol);
                                    s.play();
                                    sink = Some(s);
                                }
                            }
                        }
                    }
                }
            }

            Ok((
                ActiveMedia {
                    reader,
                    video_stream_idx: v_idx,
                    audio_stream_idx,
                    width,
                    height,
                    pixel_format,
                    audio_channels,
                    audio_sample_rate,
                    audio_format,
                    sink,
                    video_queue: VecDeque::new(),
                    eof_reached: false,
                    base_pos: Duration::ZERO,
                    clock_start: Instant::now(),
                    paused_pos: Duration::ZERO,
                },
                duration,
            ))
        }
    };

    loop {
        let is_currently_playing = active.is_some()
            && snapshot
                .lock()
                .map(|s| s.state == PlaybackState::Playing)
                .unwrap_or(false);

        let recv_res = if is_currently_playing {
            rx.try_recv().map_err(|e| match e {
                mpsc::TryRecvError::Empty => mpsc::RecvTimeoutError::Timeout,
                mpsc::TryRecvError::Disconnected => mpsc::RecvTimeoutError::Disconnected,
            })
        } else {
            rx.recv_timeout(Duration::from_millis(30))
        };

        match recv_res {
            Ok(cmd) => match cmd {
                PlayerCommand::PlayFile(path) => {
                    if audio_out.is_err() {
                        audio_out =
                            OutputStream::try_default().map_err(|e| format!("オーディオ初期化失敗: {e}"));
                    }
                    if let Some(old) = active.take() {
                        if let Some(s) = old.sink {
                            s.stop();
                        }
                    }

                    let handle_ref = audio_out.as_ref().ok().map(|(_, h)| h);
                    log_diag(&format!("PlayFile: {}", path.display()));
                    match open_media(&path, handle_ref, current_volume) {
                        Ok((media, dur)) => {
                            log_diag(&format!(
                                "open_media OK: {}x{}, v_idx={}, a_idx={:?}, dur={:?}",
                                media.width, media.height, media.video_stream_idx, media.audio_stream_idx, dur
                            ));
                            active = Some(media);
                            if let Ok(mut s) = snapshot.lock() {
                                s.state = PlaybackState::Playing;
                                s.position = Duration::ZERO;
                                s.duration = dur;
                                s.last_error = None;
                            }
                        }
                        Err(err) => {
                            log_diag(&format!("open_media error: {err}"));
                            if let Ok(mut s) = snapshot.lock() {
                                s.state = PlaybackState::Stopped;
                                s.position = Duration::ZERO;
                                s.duration = None;
                                s.last_error = Some(err);
                            }
                        }
                    }
                }
                PlayerCommand::Pause => {
                    if let Some(m) = &mut active {
                        if let Some(s) = &m.sink {
                            s.pause();
                        }
                        m.paused_pos = m.base_pos + m.clock_start.elapsed();
                        if let Ok(mut snap) = snapshot.lock() {
                            if snap.state == PlaybackState::Playing {
                                snap.state = PlaybackState::Paused;
                            }
                        }
                    }
                }
                PlayerCommand::Resume => {
                    if let Some(m) = &mut active {
                        if let Some(s) = &m.sink {
                            s.play();
                        }
                        m.base_pos = m.paused_pos;
                        m.clock_start = Instant::now();
                        if let Ok(mut snap) = snapshot.lock() {
                            if snap.state == PlaybackState::Paused {
                                snap.state = PlaybackState::Playing;
                            }
                        }
                    }
                }
                PlayerCommand::Stop => {
                    if let Some(old) = active.take() {
                        if let Some(s) = old.sink {
                            s.stop();
                        }
                    }
                    if let Ok(mut snap) = snapshot.lock() {
                        snap.state = PlaybackState::Stopped;
                        snap.position = Duration::ZERO;
                    }
                }
                PlayerCommand::SetVolume(vol) => {
                    current_volume = vol.clamp(0.0, 1.5);
                    if let Some(m) = &active {
                        if let Some(s) = &m.sink {
                            s.set_volume(current_volume);
                        }
                    }
                    if let Ok(mut snap) = snapshot.lock() {
                        snap.volume = current_volume;
                    }
                }
                PlayerCommand::Seek(pos) => {
                    if let Some(m) = &mut active {
                        let pos_100ns = (pos.as_nanos() / 100) as i64;
                        let prop = PROPVARIANT::from(pos_100ns);
                        let seek_res = unsafe { m.reader.SetCurrentPosition(&GUID::zeroed(), &prop) };
                        if seek_res.is_ok() {
                            m.video_queue.clear();
                            m.eof_reached = false;
                            if let Some(old_sink) = m.sink.take() {
                                old_sink.stop();
                            }
                            if m.audio_stream_idx.is_some() {
                                if let Ok((_, h)) = &audio_out {
                                    if let Ok(new_sink) = Sink::try_new(h) {
                                        new_sink.set_volume(current_volume);
                                        let is_paused = snapshot
                                            .lock()
                                            .map(|s| s.state == PlaybackState::Paused)
                                            .unwrap_or(false);
                                        if is_paused {
                                            new_sink.pause();
                                        } else {
                                            new_sink.play();
                                        }
                                        m.sink = Some(new_sink);
                                    }
                                }
                            }
                            m.base_pos = pos;
                            m.paused_pos = pos;
                            m.clock_start = Instant::now();
                            if let Ok(mut snap) = snapshot.lock() {
                                snap.position = pos;
                            }
                        }
                    }
                }
            },
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }

        let is_playing = snapshot
            .lock()
            .map(|s| s.state == PlaybackState::Playing)
            .unwrap_or(false);

        if let Some(m) = &mut active {
            if !is_playing {
                continue;
            }

            let playback_pos = m.base_pos + m.clock_start.elapsed();

            let mut read_error: Option<String> = None;

            let need_audio = m
                .sink
                .as_ref()
                .map(|s| m.audio_stream_idx.is_some() && s.len() < 8)
                .unwrap_or(false);

            while !m.eof_reached && (m.video_queue.len() < 4 || (need_audio && m.video_queue.len() < 24)) {
                let mut stream_idx = 0u32;
                let mut flags = 0u32;
                let mut timestamp_100ns = 0i64;
                let mut sample: Option<IMFSample> = None;

                let res = unsafe {
                    m.reader.ReadSample(
                        MF_SOURCE_READER_ANY_STREAM.0 as u32,
                        0,
                        Some(&mut stream_idx),
                        Some(&mut flags),
                        Some(&mut timestamp_100ns),
                        Some(&mut sample),
                    )
                };

                if let Err(e) = res {
                    let msg = format!("ReadSample 失敗: {e}");
                    log_diag(&msg);
                    read_error = Some(msg);
                    m.eof_reached = true;
                    break;
                }

                if (flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32) != 0 {
                    if stream_idx == m.video_stream_idx {
                        if let Ok(actual_v) = unsafe { m.reader.GetCurrentMediaType(m.video_stream_idx) } {
                            if let Ok(sz) = unsafe { actual_v.GetUINT64(&MF_MT_FRAME_SIZE) } {
                                m.width = (sz >> 32) as usize;
                                m.height = (sz & 0xFFFF_FFFF) as usize;
                            }
                        }
                    }
                }

                if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                    m.eof_reached = true;
                    break;
                }

                let Some(sample) = sample else {
                    continue;
                };

                let pts = Duration::from_nanos((timestamp_100ns.max(0) as u64).saturating_mul(100));

                if Some(stream_idx) == m.audio_stream_idx {
                    if let Some(sink) = &m.sink {
                        if let Ok(buf) = unsafe { sample.ConvertToContiguousBuffer() } {
                            let mut ptr = std::ptr::null_mut();
                            let mut cur_len = 0u32;
                            if unsafe { buf.Lock(&mut ptr, None, Some(&mut cur_len)) }.is_ok() {
                                let bytes = unsafe {
                                    std::slice::from_raw_parts(ptr as *const u8, cur_len as usize)
                                };
                                let samples: Vec<f32> = match m.audio_format {
                                    AudioFormatKind::Float32 => bytes
                                        .chunks_exact(4)
                                        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                                        .collect(),
                                    AudioFormatKind::Pcm16 => bytes
                                        .chunks_exact(2)
                                        .map(|c| {
                                            i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0
                                        })
                                        .collect(),
                                };
                                unsafe {
                                    let _ = buf.Unlock();
                                }
                                if !samples.is_empty() {
                                    sink.append(SamplesBuffer::new(
                                        m.audio_channels,
                                        m.audio_sample_rate,
                                        samples,
                                    ));
                                }
                            }
                        }
                    }
                } else if stream_idx == m.video_stream_idx {
                    if let Ok(buf) = unsafe { sample.ConvertToContiguousBuffer() } {
                        let mut ptr = std::ptr::null_mut();
                        let mut cur_len = 0u32;
                        if unsafe { buf.Lock(&mut ptr, None, Some(&mut cur_len)) }.is_ok() {
                            let bytes = unsafe {
                                std::slice::from_raw_parts(ptr as *const u8, cur_len as usize)
                            };
                            if m.width > 0 && m.height > 0 {
                                match m.pixel_format {
                                    VideoPixelFormat::Rgb32 => {
                                        let expected = m.width * m.height * 4;
                                        if bytes.len() >= expected {
                                            let pixels: Vec<Color32> = bytes[..expected]
                                                .chunks_exact(4)
                                                .map(|px| Color32::from_rgb(px[2], px[1], px[0]))
                                                .collect();
                                            let img = ColorImage {
                                                size: [m.width, m.height],
                                                pixels,
                                            };
                                            m.video_queue.push_back((pts, img));
                                        }
                                    }
                                    VideoPixelFormat::Nv12 => {
                                        let y_size = m.width * m.height;
                                        let expected = y_size + y_size / 2;
                                        if bytes.len() >= expected {
                                            let pixels =
                                                nv12_to_color32(bytes, m.width, m.height);
                                            let img = ColorImage {
                                                size: [m.width, m.height],
                                                pixels,
                                            };
                                            m.video_queue.push_back((pts, img));
                                        }
                                    }
                                }
                            }
                            unsafe {
                                let _ = buf.Unlock();
                            }
                        }
                    }
                }
            }

            let mut latest_img: Option<ColorImage> = None;
            while let Some((pts, _)) = m.video_queue.front() {
                if *pts <= playback_pos + Duration::from_millis(16) {
                    if let Some((_, img)) = m.video_queue.pop_front() {
                        latest_img = Some(img);
                    }
                } else {
                    break;
                }
            }

            let audio_done = m.sink.as_ref().map(|s| s.empty()).unwrap_or(true);
            let finished = (m.eof_reached && m.video_queue.is_empty() && audio_done) || read_error.is_some();

            if let Some(img) = latest_img {
                frame_counter = frame_counter.saturating_add(1);
                if let Ok(mut f) = latest_frame.lock() {
                    *f = Some(VideoFrame {
                        id: frame_counter,
                        image: Arc::new(img),
                    });
                }
            }

            if let Ok(mut snap) = snapshot.lock() {
                snap.position = playback_pos;
                if let Some(err) = &read_error {
                    snap.last_error = Some(err.clone());
                }
                if finished {
                    log_diag(&format!(
                        "Playback finished: eof={}, vq={}, audio_done={}, err={:?}",
                        m.eof_reached,
                        m.video_queue.len(),
                        audio_done,
                        read_error
                    ));
                    snap.state = PlaybackState::Stopped;
                    snap.position = Duration::ZERO;
                    if read_error.is_none() {
                        snap.finished_counter = snap.finished_counter.saturating_add(1);
                    }
                    active = None;
                }
            } else {
                // Avoid busy-spinning when video queue is full and waiting for PTS
            }

            if active.is_some() {
                thread::sleep(Duration::from_millis(4));
            }
        }
    }

    unsafe {
        let _ = MFShutdown();
        CoUninitialize();
    }
}

#[cfg(windows)]
const MF_VERSION_CONST: u32 = 0x0002_0070;

#[cfg(windows)]
fn nv12_to_color32(nv12: &[u8], width: usize, height: usize) -> Vec<Color32> {
    let y_plane = &nv12[..width * height];
    let uv_plane = &nv12[width * height..];
    let mut pixels = Vec::with_capacity(width * height);

    for y in 0..height {
        let uv_row = (y / 2) * width;
        let y_row = y * width;
        for x in 0..width {
            let y_val = y_plane[y_row + x] as i32;
            let uv_idx = uv_row + (x & !1);
            let u_val = uv_plane.get(uv_idx).copied().unwrap_or(128) as i32 - 128;
            let v_val = uv_plane.get(uv_idx + 1).copied().unwrap_or(128) as i32 - 128;

            let r = (y_val + ((359 * v_val) >> 8)).clamp(0, 255) as u8;
            let g = (y_val - ((88 * u_val + 183 * v_val) >> 8)).clamp(0, 255) as u8;
            let b = (y_val + ((454 * u_val) >> 8)).clamp(0, 255) as u8;

            pixels.push(Color32::from_rgb(r, g, b));
        }
    }
    pixels
}

#[cfg(not(windows))]
fn video_worker(
    _rx: Receiver<PlayerCommand>,
    snapshot: Arc<Mutex<PlayerSnapshot>>,
    _latest_frame: Arc<Mutex<Option<VideoFrame>>>,
) {
    if let Ok(mut snap) = snapshot.lock() {
        snap.last_error = Some("このビルドは Windows 環境専用です".to_string());
    }
}
