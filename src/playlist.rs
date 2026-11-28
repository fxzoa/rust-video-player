use rand::seq::SliceRandom;
use std::path::{Path, PathBuf};

const VIDEO_EXTENSIONS: &[&str] = &["mp4", "m4v", "mov", "wmv", "avi", "mkv", "webm"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayMode {
    SequentialLoop,
    RandomLoop,
    SingleLoop,
}

impl PlayMode {
    pub fn label(self) -> &'static str {
        match self {
            PlayMode::SequentialLoop => "連続循環",
            PlayMode::RandomLoop => "ランダム循環",
            PlayMode::SingleLoop => "1本リピート",
        }
    }

    pub fn next_mode(self) -> Self {
        match self {
            PlayMode::SequentialLoop => PlayMode::RandomLoop,
            PlayMode::RandomLoop => PlayMode::SingleLoop,
            PlayMode::SingleLoop => PlayMode::SequentialLoop,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoTrack {
    pub path: PathBuf,
    pub title: String,
}

impl VideoTrack {
    pub fn from_path(path: PathBuf) -> Self {
        let title = path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        Self { path, title }
    }
}

pub struct Playlist {
    tracks: Vec<VideoTrack>,
    current_index: Option<usize>,
    mode: PlayMode,
    shuffle_queue: Vec<usize>,
    history: Vec<usize>,
}

impl Default for Playlist {
    fn default() -> Self {
        Self::new()
    }
}

impl Playlist {
    pub fn new() -> Self {
        Self {
            tracks: Vec::new(),
            current_index: None,
            mode: PlayMode::SequentialLoop,
            shuffle_queue: Vec::new(),
            history: Vec::new(),
        }
    }

    pub fn tracks(&self) -> &[VideoTrack] {
        &self.tracks
    }

    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty()
    }

    pub fn len(&self) -> usize {
        self.tracks.len()
    }

    pub fn current_index(&self) -> Option<usize> {
        self.current_index
    }

    pub fn current_track(&self) -> Option<&VideoTrack> {
        self.current_index.and_then(|idx| self.tracks.get(idx))
    }

    pub fn mode(&self) -> PlayMode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: PlayMode) {
        if self.mode != mode {
            self.mode = mode;
            self.rebuild_shuffle_queue();
        }
    }

    pub fn cycle_mode(&mut self) -> PlayMode {
        let next = self.mode.next_mode();
        self.set_mode(next);
        next
    }

    pub fn add_files<I>(&mut self, paths: I) -> usize
    where
        I: IntoIterator<Item = PathBuf>,
    {
        let mut added = 0;
        for path in paths {
            if !is_video_file(&path) {
                continue;
            }
            if self.tracks.iter().any(|t| t.path == path) {
                continue;
            }
            self.tracks.push(VideoTrack::from_path(path));
            added += 1;
        }
        if added > 0 {
            if self.current_index.is_none() && !self.tracks.is_empty() {
                self.current_index = Some(0);
            }
            self.rebuild_shuffle_queue();
        }
        added
    }

    pub fn add_folder(&mut self, dir: &Path) -> usize {
        let mut collected = Vec::new();
        collect_videos_recursive(dir, &mut collected);
        collected.sort();
        self.add_files(collected)
    }

    pub fn remove(&mut self, index: usize) {
        if index >= self.tracks.len() {
            return;
        }
        self.tracks.remove(index);
        self.history.retain(|&i| i != index);
        for h in &mut self.history {
            if *h > index {
                *h -= 1;
            }
        }

        self.current_index = match self.current_index {
            None => None,
            Some(_) if self.tracks.is_empty() => None,
            Some(cur) if cur == index => Some(cur.min(self.tracks.len() - 1)),
            Some(cur) if cur > index => Some(cur - 1),
            Some(cur) => Some(cur),
        };
        self.rebuild_shuffle_queue();
    }

    pub fn clear(&mut self) {
        self.tracks.clear();
        self.current_index = None;
        self.shuffle_queue.clear();
        self.history.clear();
    }

    pub fn move_up(&mut self, index: usize) {
        if index == 0 || index >= self.tracks.len() {
            return;
        }
        self.tracks.swap(index, index - 1);
        self.current_index = match self.current_index {
            Some(cur) if cur == index => Some(index - 1),
            Some(cur) if cur == index - 1 => Some(index),
            other => other,
        };
        self.rebuild_shuffle_queue();
    }

    pub fn move_down(&mut self, index: usize) {
        if index + 1 >= self.tracks.len() {
            return;
        }
        self.tracks.swap(index, index + 1);
        self.current_index = match self.current_index {
            Some(cur) if cur == index => Some(index + 1),
            Some(cur) if cur == index + 1 => Some(index),
            other => other,
        };
        self.rebuild_shuffle_queue();
    }

    pub fn select(&mut self, index: usize) -> Option<&VideoTrack> {
        if index >= self.tracks.len() {
            return None;
        }
        if let Some(cur) = self.current_index {
            if cur != index {
                self.push_history(cur);
            }
        }
        self.current_index = Some(index);
        self.shuffle_queue.retain(|&i| i != index);
        self.tracks.get(index)
    }

    pub fn next_track(&mut self) -> Option<&VideoTrack> {
        let len = self.tracks.len();
        if len == 0 {
            self.current_index = None;
            return None;
        }

        let next_idx = match self.mode {
            PlayMode::SingleLoop => self.current_index.unwrap_or(0).min(len - 1),
            PlayMode::SequentialLoop => match self.current_index {
                Some(cur) => {
                    self.push_history(cur);
                    (cur + 1) % len
                }
                None => 0,
            },
            PlayMode::RandomLoop => {
                if let Some(cur) = self.current_index {
                    self.push_history(cur);
                }
                if self.shuffle_queue.is_empty() {
                    self.refill_shuffle_queue(self.current_index);
                }
                self.shuffle_queue.pop().unwrap_or(0)
            }
        };

        self.current_index = Some(next_idx);
        self.tracks.get(next_idx)
    }

    pub fn prev_track(&mut self) -> Option<&VideoTrack> {
        let len = self.tracks.len();
        if len == 0 {
            self.current_index = None;
            return None;
        }

        let prev_idx = match self.mode {
            PlayMode::SingleLoop => self.current_index.unwrap_or(0).min(len - 1),
            PlayMode::SequentialLoop => match self.current_index {
                Some(0) | None => len - 1,
                Some(cur) => cur - 1,
            },
            PlayMode::RandomLoop => {
                if let Some(prev) = self.history.pop() {
                    prev.min(len - 1)
                } else {
                    match self.current_index {
                        Some(0) | None => len - 1,
                        Some(cur) => cur - 1,
                    }
                }
            }
        };

        self.current_index = Some(prev_idx);
        self.tracks.get(prev_idx)
    }

    fn push_history(&mut self, index: usize) {
        const MAX_HISTORY: usize = 256;
        if self.history.len() >= MAX_HISTORY {
            self.history.remove(0);
        }
        self.history.push(index);
    }

    fn rebuild_shuffle_queue(&mut self) {
        if self.mode == PlayMode::RandomLoop {
            self.refill_shuffle_queue(self.current_index);
        } else {
            self.shuffle_queue.clear();
        }
    }

    fn refill_shuffle_queue(&mut self, exclude: Option<usize>) {
        let len = self.tracks.len();
        self.shuffle_queue.clear();
        if len == 0 {
            return;
        }
        let mut indices: Vec<usize> = (0..len).collect();
        let mut rng = rand::thread_rng();
        indices.shuffle(&mut rng);

        if len > 1 {
            if let Some(ex) = exclude {
                if indices.last() == Some(&ex) {
                    indices.swap(0, len - 1);
                }
            }
        }
        self.shuffle_queue = indices;
    }
}

pub fn is_video_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| {
            VIDEO_EXTENSIONS
                .iter()
                .any(|allowed| ext.eq_ignore_ascii_case(allowed))
        })
        .unwrap_or(false)
}

fn collect_videos_recursive(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_videos_recursive(&path, out);
        } else if is_video_file(&path) {
            out.push(path);
        }
    }
}
