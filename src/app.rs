use crate::playlist::{PlayMode, Playlist};
use crate::video_player::{PlaybackState, PlayerSnapshot, VideoPlayer};
use eframe::egui;
use std::path::PathBuf;
use std::time::Duration;

const VLC_ORANGE: egui::Color32 = egui::Color32::from_rgb(255, 136, 0);

pub struct VideoPlayerApp {
    playlist: Playlist,
    player: VideoPlayer,
    last_finished_counter: u64,
    last_frame_id: u64,
    video_texture: Option<egui::TextureHandle>,
    show_playlist: bool,
    volume_percent: f32,
    seeking_seconds: Option<f32>,
    status_message: Option<String>,
}

impl VideoPlayerApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        configure_fonts(&cc.egui_ctx);
        configure_style(&cc.egui_ctx);

        Self {
            playlist: Playlist::new(),
            player: VideoPlayer::new(),
            last_finished_counter: 0,
            last_frame_id: 0,
            video_texture: None,
            show_playlist: true,
            volume_percent: 100.0,
            seeking_seconds: None,
            status_message: None,
        }
    }

    fn play_current(&mut self) {
        if let Some(track) = self.playlist.current_track().cloned() {
            self.player.play_file(track.path);
            self.status_message = None;
        }
    }

    fn play_index(&mut self, index: usize) {
        if let Some(track) = self.playlist.select(index).cloned() {
            self.player.play_file(track.path);
            self.status_message = None;
        }
    }

    fn play_next(&mut self) {
        if let Some(track) = self.playlist.next_track().cloned() {
            self.player.play_file(track.path);
            self.status_message = None;
        }
    }

    fn play_prev(&mut self) {
        if let Some(track) = self.playlist.prev_track().cloned() {
            self.player.play_file(track.path);
            self.status_message = None;
        }
    }

    fn add_paths(&mut self, paths: Vec<PathBuf>) {
        let was_empty = self.playlist.is_empty();
        let mut added = 0;
        let mut files = Vec::new();
        for p in paths {
            if p.is_dir() {
                added += self.playlist.add_folder(&p);
            } else {
                files.push(p);
            }
        }
        if !files.is_empty() {
            added += self.playlist.add_files(files);
        }

        if added > 0 {
            self.status_message = Some(format!("{added} 本の動画を追加しました"));
            if was_empty {
                self.play_current();
            }
        } else {
            self.status_message = Some("追加できる新しい動画が見つかりませんでした".to_string());
        }
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        if !dropped.is_empty() {
            self.add_paths(dropped);
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context, snap: &PlayerSnapshot) {
        if ctx.input(|i| i.key_pressed(egui::Key::Space)) {
            match snap.state {
                PlaybackState::Playing => self.player.pause(),
                PlaybackState::Paused => self.player.resume(),
                PlaybackState::Stopped => self.play_current(),
            }
        }
        if ctx.input(|i| i.key_pressed(egui::Key::N)) {
            self.play_next();
        }
        if ctx.input(|i| i.key_pressed(egui::Key::P)) {
            self.play_prev();
        }
    }
}

impl eframe::App for VideoPlayerApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let snap = self.player.snapshot();

        if snap.finished_counter > self.last_finished_counter {
            self.last_finished_counter = snap.finished_counter;
            self.play_next();
        }

        if let Some(frame) = self.player.take_latest_frame() {
            if frame.id != self.last_frame_id {
                self.last_frame_id = frame.id;
                let img = std::sync::Arc::try_unwrap(frame.image)
                    .unwrap_or_else(|arc| (*arc).clone());
                match &mut self.video_texture {
                    Some(tex) => tex.set(img, egui::TextureOptions::LINEAR),
                    None => {
                        self.video_texture = Some(ctx.load_texture(
                            "video_frame",
                            img,
                            egui::TextureOptions::LINEAR,
                        ));
                    }
                }
            }
        }

        if !self.playlist.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(16));
        }

        self.handle_dropped_files(ctx);
        self.handle_shortcuts(ctx, &snap);

        self.render_top_bar(ctx);
        self.render_bottom_controls(ctx, &snap);
        if self.show_playlist {
            self.render_playlist_side_panel(ctx, &snap);
        }
        self.render_video_viewport(ctx, &snap);
    }
}

impl VideoPlayerApp {
    fn render_top_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("top_toolbar").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(
                    VLC_ORANGE,
                    egui::RichText::new("🎬 VLC風 動画プレイヤー").strong(),
                );
                ui.separator();

                if ui.button("📄 動画追加").clicked() {
                    if let Some(files) = rfd::FileDialog::new()
                        .add_filter(
                            "Video Files",
                            &["mp4", "m4v", "mov", "wmv", "avi", "mkv", "webm"],
                        )
                        .pick_files()
                    {
                        self.add_paths(files);
                    }
                }

                if ui.button("📁 フォルダ追加").clicked() {
                    if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                        self.add_paths(vec![folder]);
                    }
                }

                if ui
                    .add_enabled(!self.playlist.is_empty(), egui::Button::new("🗑 リスト消去"))
                    .clicked()
                {
                    self.player.stop();
                    self.playlist.clear();
                    self.video_texture = None;
                    self.status_message = Some("プレイリストを消去しました".to_string());
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let pl_btn = if self.show_playlist {
                        "📋 プレイリスト隠す"
                    } else {
                        "📋 プレイリスト表示"
                    };
                    if ui.button(pl_btn).clicked() {
                        self.show_playlist = !self.show_playlist;
                    }

                    ui.separator();
                    ui.label(format!("全 {} 本", self.playlist.len()));
                    ui.separator();

                    let mode_label = match self.playlist.mode() {
                        PlayMode::SequentialLoop => "🔁 連続循環",
                        PlayMode::RandomLoop => "🔀 ランダム循環",
                        PlayMode::SingleLoop => "🔂 1本リピート",
                    };
                    if ui
                        .button(egui::RichText::new(mode_label).color(VLC_ORANGE))
                        .on_hover_text("クリックで再生モードを切替")
                        .clicked()
                    {
                        let next = self.playlist.cycle_mode();
                        self.status_message = Some(format!("モード: {}", next.label()));
                    }
                });
            });
            ui.add_space(4.0);
        });
    }

    fn render_bottom_controls(&mut self, ctx: &egui::Context, snap: &PlayerSnapshot) {
        egui::TopBottomPanel::bottom("player_controls").show(ctx, |ui| {
            ui.add_space(6.0);

            let now_playing = self
                .playlist
                .current_track()
                .map(|t| t.title.as_str())
                .unwrap_or("再生中の動画はありません（動画ファイルをドラッグ＆ドロップまたは追加）");

            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(now_playing).strong());
            });

            let total_secs = snap
                .duration
                .map(|d| d.as_secs_f32().max(1.0))
                .unwrap_or(1.0);
            let current_secs = self
                .seeking_seconds
                .unwrap_or_else(|| snap.position.as_secs_f32())
                .clamp(0.0, total_secs);

            ui.horizontal(|ui| {
                ui.monospace(format_duration(Duration::from_secs_f32(current_secs)));

                let mut slider_val = current_secs;
                let can_seek = snap.duration.is_some() && snap.state != PlaybackState::Stopped;
                let available_w = (ui.available_width() - 64.0).max(80.0);
                ui.spacing_mut().slider_width = available_w;

                let slider = egui::Slider::new(&mut slider_val, 0.0..=total_secs)
                    .show_value(false)
                    .trailing_fill(true);

                let resp = ui.add_enabled(can_seek, slider);

                if resp.dragged() {
                    self.seeking_seconds = Some(slider_val);
                } else if resp.drag_stopped() {
                    self.player.seek(Duration::from_secs_f32(slider_val));
                    self.seeking_seconds = None;
                }

                let total_label = snap
                    .duration
                    .map(format_duration)
                    .unwrap_or_else(|| "--:--".to_string());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.monospace(total_label);
                });
            });

            ui.horizontal(|ui| {
                if ui.button("⏮ 前へ").clicked() {
                    self.play_prev();
                }

                match snap.state {
                    PlaybackState::Playing => {
                        if ui.button("⏸ 一時停止").clicked() {
                            self.player.pause();
                        }
                    }
                    PlaybackState::Paused => {
                        if ui.button("▶ 再開").clicked() {
                            self.player.resume();
                        }
                    }
                    PlaybackState::Stopped => {
                        if ui
                            .add_enabled(!self.playlist.is_empty(), egui::Button::new("▶ 再生"))
                            .clicked()
                        {
                            self.play_current();
                        }
                    }
                }

                if ui
                    .add_enabled(snap.state != PlaybackState::Stopped, egui::Button::new("⏹ 停止"))
                    .clicked()
                {
                    self.player.stop();
                }

                if ui.button("⏭ 次へ").clicked() {
                    self.play_next();
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().slider_width = 110.0;
                    let mut vol = self.volume_percent;
                    if ui
                        .add(egui::Slider::new(&mut vol, 0.0..=150.0).suffix("%"))
                        .changed()
                    {
                        self.volume_percent = vol;
                        self.player.set_volume(vol / 100.0);
                    }
                    ui.label("🔊");
                });
            });

            if let Some(err) = &snap.last_error {
                ui.colored_label(egui::Color32::LIGHT_RED, format!("⚠ {err}"));
            } else if let Some(msg) = &self.status_message {
                ui.small(msg);
            }

            ui.add_space(4.0);
        });
    }

    fn render_playlist_side_panel(&mut self, ctx: &egui::Context, snap: &PlayerSnapshot) {
        egui::SidePanel::right("playlist_panel")
            .default_width(270.0)
            .min_width(200.0)
            .show(ctx, |ui| {
                ui.add_space(4.0);
                ui.heading("プレイリスト");
                ui.separator();

                if self.playlist.is_empty() {
                    ui.label(
                        egui::RichText::new("動画ファイルをドラッグ＆ドロップまたは「📄 動画追加」から追加")
                            .weak(),
                    );
                    return;
                }

                let mut action_play: Option<usize> = None;
                let mut action_remove: Option<usize> = None;
                let mut action_up: Option<usize> = None;
                let mut action_down: Option<usize> = None;

                let current_idx = self.playlist.current_index();
                let track_count = self.playlist.len();

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for (idx, track) in self.playlist.tracks().iter().enumerate() {
                            let is_current = current_idx == Some(idx);

                            let frame = if is_current {
                                egui::Frame::none()
                                    .fill(egui::Color32::from_rgb(48, 42, 34))
                                    .inner_margin(egui::Margin::symmetric(6.0, 4.0))
                                    .rounding(4.0)
                            } else {
                                egui::Frame::none()
                                    .inner_margin(egui::Margin::symmetric(6.0, 4.0))
                            };

                            frame.show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    let prefix = if is_current {
                                        match snap.state {
                                            PlaybackState::Playing => "▶",
                                            PlaybackState::Paused => "⏸",
                                            PlaybackState::Stopped => "•",
                                        }
                                    } else {
                                        " "
                                    };

                                    ui.colored_label(
                                        if is_current {
                                            VLC_ORANGE
                                        } else {
                                            egui::Color32::GRAY
                                        },
                                        format!("{prefix}{:>2}.", idx + 1),
                                    );

                                    let title_text = if is_current {
                                        egui::RichText::new(&track.title).strong().color(VLC_ORANGE)
                                    } else {
                                        egui::RichText::new(&track.title)
                                    };

                                    let label_resp = ui.add(
                                        egui::Label::new(title_text)
                                            .truncate()
                                            .sense(egui::Sense::click()),
                                    );
                                    if label_resp.double_clicked() {
                                        action_play = Some(idx);
                                    }

                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if ui.small_button("✕").clicked() {
                                                action_remove = Some(idx);
                                            }
                                            if ui
                                                .add_enabled(
                                                    idx + 1 < track_count,
                                                    egui::Button::new("↓").small(),
                                                )
                                                .clicked()
                                            {
                                                action_down = Some(idx);
                                            }
                                            if ui
                                                .add_enabled(idx > 0, egui::Button::new("↑").small())
                                                .clicked()
                                            {
                                                action_up = Some(idx);
                                            }
                                        },
                                    );
                                });
                            });
                        }
                    });

                if let Some(idx) = action_play {
                    self.play_index(idx);
                } else if let Some(idx) = action_remove {
                    let was_current = self.playlist.current_index() == Some(idx);
                    self.playlist.remove(idx);
                    if was_current {
                        if self.playlist.is_empty() {
                            self.player.stop();
                            self.video_texture = None;
                        } else if snap.state == PlaybackState::Playing {
                            self.play_current();
                        }
                    }
                } else if let Some(idx) = action_up {
                    self.playlist.move_up(idx);
                } else if let Some(idx) = action_down {
                    self.playlist.move_down(idx);
                }
            });
    }

    fn render_video_viewport(&self, ctx: &egui::Context, snap: &PlayerSnapshot) {
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(egui::Color32::BLACK))
            .show(ctx, |ui| {
                if let Some(tex) = &self.video_texture {
                    let avail = ui.available_size();
                    let tex_size = tex.size_vec2();
                    if tex_size.x > 0.0 && tex_size.y > 0.0 && avail.x > 0.0 && avail.y > 0.0 {
                        let scale = (avail.x / tex_size.x).min(avail.y / tex_size.y);
                        let draw_size = tex_size * scale;
                        ui.centered_and_justified(|ui| {
                            ui.image((tex.id(), draw_size));
                        });
                        return;
                    }
                }

                ui.centered_and_justified(|ui| {
                    if let Some(err) = &snap.last_error {
                        ui.colored_label(
                            egui::Color32::LIGHT_RED,
                            egui::RichText::new(format!("⚠ 再生エラー\n\n{err}")).size(15.0),
                        );
                    } else {
                        ui.label(
                            egui::RichText::new(
                                "🎬 動画プレイヤー\n\nMP4 / MOV / WMV / AVI 等をドラッグ＆ドロップしてください",
                            )
                            .size(16.0)
                            .weak(),
                        );
                    }
                });
            });
    }
}

fn format_duration(dur: Duration) -> String {
    let total_secs = dur.as_secs();
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{mins:02}:{secs:02}")
}

fn configure_style(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.selection.bg_fill = VLC_ORANGE;
    ctx.set_visuals(visuals);
}

fn configure_fonts(ctx: &egui::Context) {
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".to_string());
    let win_fonts = std::path::PathBuf::from(windir).join("Fonts");

    let primary_jp_candidates = [
        win_fonts.join("meiryo.ttc"),
        win_fonts.join("YuGothM.ttc"),
        win_fonts.join("YuGothR.ttc"),
        win_fonts.join("msgothic.ttc"),
        std::path::PathBuf::from("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc"),
        std::path::PathBuf::from("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc"),
    ];

    let fallback_candidates = [
        ("win_sym", win_fonts.join("seguisym.ttf")),
        ("win_kr", win_fonts.join("malgun.ttf")),
        ("win_sc", win_fonts.join("msyh.ttc")),
    ];

    let mut fonts = egui::FontDefinitions::default();
    let mut loaded_names: Vec<String> = Vec::new();

    for path in primary_jp_candidates {
        if let Ok(bytes) = std::fs::read(&path) {
            let name = "jp_primary".to_owned();
            fonts.font_data.insert(name.clone(), egui::FontData::from_owned(bytes));
            loaded_names.push(name);
            break;
        }
    }

    for (name, path) in fallback_candidates {
        if let Ok(bytes) = std::fs::read(&path) {
            fonts
                .font_data
                .insert(name.to_owned(), egui::FontData::from_owned(bytes));
            loaded_names.push(name.to_owned());
        }
    }

    if !loaded_names.is_empty() {
        let prop = fonts
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default();
        for (i, name) in loaded_names.iter().enumerate() {
            prop.insert(i, name.clone());
        }

        let mono = fonts
            .families
            .entry(egui::FontFamily::Monospace)
            .or_default();
        for name in &loaded_names {
            mono.push(name.clone());
        }

        ctx.set_fonts(fonts);
    }
}
