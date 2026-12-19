//! YouTube Downloader — программа для скачивания видео с YouTube на ПК.
//! Графический интерфейс: Rust + egui/eframe, стиль «жидкое стекло»:
//! живой переливающийся фон, полупрозрачные панели, градиентные блики.
//! Скачивание: yt-dlp + FFmpeg.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod backend;

use backend::*;
use eframe::egui;
use egui::epaint::Shadow;
use egui::{
    pos2, Align, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Frame, Label, Layout,
    Margin, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

const APP_TITLE: &str = "Скачать видео с YouTube";
const WIN_W: f32 = 860.0;
const WIN_H: f32 = 794.0;
const PAD_X: i8 = 24;
const PAD_TOP: f32 = 16.0;
const PAD_BOTTOM: f32 = 14.0;
const ANIM_FRAME_MS: u64 = 33; // ~30 кадров/с для плавной анимации фона

// Палитра «жидкое стекло»: глубокий фиолетово-синий фон, стеклянные панели, сиреневые акценты
const TEXT: Color32 = Color32::from_rgb(245, 242, 255);
const MUTED: Color32 = Color32::from_rgb(190, 184, 226);
const HINT: Color32 = Color32::from_rgba_premultiplied(116, 112, 136, 140);
const STATUS_OK: Color32 = Color32::from_rgb(142, 240, 184);
const STATUS_ERR: Color32 = Color32::from_rgb(255, 147, 166);
const STATUS_WARN: Color32 = Color32::from_rgb(255, 213, 138);
const LOG_TEXT: Color32 = Color32::from_rgb(214, 210, 240);

fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

fn font_regular(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}
fn font_bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}
fn font_mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

// ---------------------------------------------------------------------------
//  Параметры командной строки (используются для автотестов)
// ---------------------------------------------------------------------------

#[derive(Default, Clone)]
struct Cli {
    url: Option<String>,
    auto_download: bool,
    out_folder: Option<String>,
    quality: Option<usize>,
    playlist: bool,
    subtitles: bool,
    exit_after: Option<u64>,
    cancel_after: Option<u64>,
    result_file: Option<String>,
    screenshot: Option<String>,
    screenshot_delay_ms: Option<u64>,
    screenshot_exit: bool,
    queue_urls: Vec<String>,
}

impl Cli {
    fn parse() -> Self {
        let mut c = Cli::default();
        let args: Vec<String> = std::env::args().skip(1).collect();
        let mut i = 0;
        while i < args.len() {
            let take = |i: &mut usize| -> Option<String> {
                *i += 1;
                args.get(*i).cloned()
            };
            match args[i].as_str() {
                "--url" => c.url = take(&mut i),
                "--auto-download" => c.auto_download = true,
                "--out-folder" => c.out_folder = take(&mut i),
                "--quality" => c.quality = take(&mut i).and_then(|v| v.parse().ok()),
                "--playlist" => c.playlist = true,
                "--subtitles" => c.subtitles = true,
                "--exit-after" => c.exit_after = take(&mut i).and_then(|v| v.parse().ok()),
                "--cancel-after" => c.cancel_after = take(&mut i).and_then(|v| v.parse().ok()),
                "--result-file" => c.result_file = take(&mut i),
                "--screenshot" => c.screenshot = take(&mut i),
                "--screenshot-delay" => {
                    c.screenshot_delay_ms = take(&mut i).and_then(|v| v.parse().ok())
                }
                "--screenshot-exit" => c.screenshot_exit = true,
                "--queue-url" => {
                    if let Some(u) = take(&mut i) {
                        c.queue_urls.push(u);
                    }
                }
                _ => {}
            }
            i += 1;
        }
        c
    }
}

// ---------------------------------------------------------------------------
//  Состояния приложения
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum StatusKind {
    Normal,
    Ok,
    Error,
    Warn,
}

enum InfoState {
    Empty,
    Loading,
    Loaded(MediaInfo),
    Error(String),
}

enum Job {
    Deps {
        id: u64,
        only_ytdlp: bool,
        cancel: Arc<AtomicBool>,
        pid_slot: Arc<AtomicU32>,
    },
    Download {
        id: u64,
        pid: u32,
        state: DownloadState,
        /// Параметры запуска (нужны для автоматического повтора при сбое сети).
        req: DownloadRequest,
        /// Сколько автоматических повторов уже было.
        retries: u32,
        /// Если скачивание запущено из очереди — id элемента очереди.
        queue_item: Option<u64>,
    },
}

/// Сколько раз программа автоматически перезапускает загрузку при сетевых сбоях YouTube.
const MAX_AUTO_RETRIES: u32 = 2;

/// Похоже ли сообщение об ошибке на временный сетевой сбой YouTube (503, таймаут, обрыв).
fn is_transient_error(msg: &str) -> bool {
    let low = msg.to_lowercase();
    [
        "503",
        "service unavailable",
        "timed out",
        "timeout",
        "connection reset",
        "connection aborted",
        "remote end closed",
        "temporarily unavailable",
        "giving up after",
    ]
    .iter()
    .any(|p| low.contains(p))
}

impl Job {
    fn id(&self) -> u64 {
        match self {
            Job::Deps { id, .. } | Job::Download { id, .. } => *id,
        }
    }
}

/// Проверка ссылки идёт независимо от скачивания, чтобы можно было добавлять
/// новые видео в очередь, пока идёт загрузка.
struct InfoJob {
    id: u64,
    pid: u32,
    key: String,
    started: Instant,
    json: String,
    error: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum QueueStatus {
    Pending,
    Running,
    Done,
    Error,
    Cancelled,
}

#[derive(Clone)]
struct QueueItem {
    id: u64,
    url: String,
    title: String,
    quality: usize,
    playlist: bool,
    subtitles: bool,
    folder: String,
    status: QueueStatus,
    percent: f64,
    message: String,
    output_file: String,
}

/// Параметры одного скачивания (из полей интерфейса или из элемента очереди).
#[derive(Clone)]
struct DownloadRequest {
    url: String,
    folder: String,
    quality: usize,
    playlist: bool,
    subtitles: bool,
}

impl QueueItem {
    fn to_request(&self) -> DownloadRequest {
        DownloadRequest {
            url: self.url.clone(),
            folder: self.folder.clone(),
            quality: self.quality,
            playlist: self.playlist,
            subtitles: self.subtitles,
        }
    }
}

fn queue_quality_label(quality: usize) -> &'static str {
    match quality.min(qualities().len() - 1) {
        0 => "Лучшее",
        1 => "1080p",
        2 => "720p",
        3 => "480p",
        4 => "360p",
        5 => "MP3",
        _ => "M4A",
    }
}

struct App {
    paths: AppPaths,
    settings_path: PathBuf,
    result_file: Option<String>,

    // Поля ввода
    url: String,
    folder: String,
    quality: usize,
    playlist: bool,
    subtitles: bool,

    // Информация о видео
    info: InfoState,
    info_key: String,
    info_loaded: bool,
    is_live: bool,
    thumb_url: Option<String>,
    thumb_tex: Option<egui::TextureHandle>,
    thumb_pending: bool,
    logo_tex: egui::TextureHandle,

    // Статус и прогресс (для состояний без активной задачи)
    status: String,
    status_kind: StatusKind,
    status_tip: Option<String>,
    percent: f64,
    log: Vec<String>,

    // Задачи и каналы
    job: Option<Job>,
    info_job: Option<InfoJob>,
    next_job_id: u64,
    tx: Sender<Event>,
    rx: Receiver<Event>,
    deps_ready: bool,
    url_dirty_at: Option<Instant>,

    // Очередь скачивания
    queue: Vec<QueueItem>,
    next_queue_id: u64,
    /// На следующем кадре вернуть фокус в поле ссылки (после вставки/добавления в очередь)
    focus_url_next: bool,

    // Автоматизация / тесты
    pending_auto_download: bool,
    pending_close: bool,
    exit_at: Option<Instant>,
    cancel_at: Option<Instant>,
    allow_close: bool,
    show_close_confirm: bool,
    /// Диалог подтверждения загрузки компонентов при первом запуске
    show_deps_confirm: bool,
    last_output_file: String,

    // Снимок окна для автотестов (--screenshot)
    screenshot_path: Option<String>,
    screenshot_at: Option<Instant>,
    screenshot_requested: bool,
    screenshot_done: Arc<AtomicBool>,
    screenshot_exit: bool,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, paths: AppPaths) -> Self {
        let cli = Cli::parse();
        setup_fonts(&cc.egui_ctx);
        setup_style(&cc.egui_ctx);

        // Иконка-логотип (одна и та же для окна и для шапки)
        let logo_img =
            egui::ColorImage::from_rgba_unmultiplied([128, 128], &render_logo_rgba(128));
        let logo_tex = cc
            .egui_ctx
            .load_texture("logo", logo_img, egui::TextureOptions::LINEAR);

        let settings_path = appdata_dir().join("settings.json");
        let settings = Settings::load(&settings_path);
        let (tx, rx) = mpsc::channel();

        let quality = cli
            .quality
            .unwrap_or(settings.quality)
            .min(qualities().len() - 1);
        let mut subtitles = cli.subtitles || settings.subtitles;
        if qualities()[quality].kind != QualityKind::Video {
            subtitles = false;
        }

        let mut app = App {
            settings_path,
            result_file: cli.result_file.clone(),
            url: cli.url.clone().unwrap_or_default(),
            folder: cli.out_folder.clone().unwrap_or(settings.folder),
            quality,
            playlist: cli.playlist || settings.playlist,
            subtitles,
            info: InfoState::Empty,
            info_key: String::new(),
            info_loaded: false,
            is_live: false,
            thumb_url: None,
            thumb_tex: None,
            thumb_pending: false,
            logo_tex,
            status: "Подготовка…".into(),
            status_kind: StatusKind::Normal,
            status_tip: None,
            percent: 0.0,
            log: Vec::new(),
            job: None,
            info_job: None,
            next_job_id: 1,
            tx,
            rx,
            deps_ready: paths.deps_ready(),
            url_dirty_at: None,
            queue: Vec::new(),
            next_queue_id: 1,
            focus_url_next: false,
            pending_auto_download: cli.auto_download,
            pending_close: false,
            exit_at: cli.exit_after.map(|s| Instant::now() + Duration::from_secs(s)),
            cancel_at: cli.cancel_after.map(|s| Instant::now() + Duration::from_secs(s)),
            allow_close: false,
            show_close_confirm: false,
            show_deps_confirm: false,
            last_output_file: String::new(),
            screenshot_at: cli.screenshot.as_ref().map(|_| {
                Instant::now() + Duration::from_millis(cli.screenshot_delay_ms.unwrap_or(3000))
            }),
            screenshot_path: cli.screenshot.clone(),
            screenshot_requested: false,
            screenshot_done: Arc::new(AtomicBool::new(false)),
            screenshot_exit: cli.screenshot_exit && cli.screenshot.is_some(),
            paths,
        };

        // Элементы очереди из командной строки (--queue-url ...): ставим в очередь
        // с текущими параметрами (качество, папка, плейлист, субтитры).
        for u in &cli.queue_urls {
            if let Some(url) = extract_url(u) {
                let id = app.next_queue_id;
                app.next_queue_id += 1;
                let is_video = qualities()[app.quality.min(qualities().len() - 1)].kind
                    == QualityKind::Video;
                let mut folder = app.folder.trim().trim_matches('"').to_string();
                if folder.is_empty() {
                    folder = default_folder();
                }
                let abs = std::path::absolute(PathBuf::from(&folder))
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or(folder);
                app.queue.push(QueueItem {
                    id,
                    title: url.clone(),
                    url,
                    quality: app.quality.min(qualities().len() - 1),
                    playlist: app.playlist,
                    subtitles: app.subtitles && is_video,
                    folder: abs,
                    status: QueueStatus::Pending,
                    percent: 0.0,
                    message: String::new(),
                    output_file: String::new(),
                });
            }
        }

        if !app.url.is_empty() {
            let now = Instant::now();
            app.url_dirty_at = Some(now.checked_sub(Duration::from_secs(5)).unwrap_or(now));
        }
        if app.deps_ready {
            app.set_status("Готов к работе.", StatusKind::Normal);
        } else {
            // При обычном запуске (двойной щелчок по exe) ничего не скачиваем без
            // согласия пользователя — показываем диалог подтверждения. В режиме
            // командной строки (автоматизация/тесты) компоненты ставятся сразу.
            let automated = cli.url.is_some()
                || cli.auto_download
                || !cli.queue_urls.is_empty()
                || app.result_file.is_some();
            if automated {
                app.start_deps(false);
            } else {
                app.show_deps_confirm = true;
                app.set_status(
                    "Требуется загрузка компонентов (~150 МБ) — подтвердите в диалоге.",
                    StatusKind::Warn,
                );
            }
        }
        app
    }

    // ------------------------------------------------------------------ утилиты

    fn set_status(&mut self, text: impl Into<String>, kind: StatusKind) {
        self.status = text.into();
        self.status_kind = kind;
        if kind == StatusKind::Normal {
            self.status_tip = None;
        }
    }

    fn add_log(&mut self, line: impl Into<String>) {
        add_log(&mut self.log, line);
    }

    fn is_downloading(&self) -> bool {
        matches!(self.job, Some(Job::Download { .. }))
    }

    fn is_installing(&self) -> bool {
        matches!(self.job, Some(Job::Deps { .. }))
    }

    fn edit_enabled(&self) -> bool {
        // Поля ввода остаются доступными во время скачивания — можно сразу
        // добавлять следующие видео в очередь.
        !self.is_installing()
    }

    fn can_download(&self) -> bool {
        self.deps_ready
            && extract_url(&self.url).is_some()
            && !self.is_downloading()
            && !self.is_installing()
            && !self.is_live
    }

    fn can_enqueue(&self) -> bool {
        self.deps_ready
            && extract_url(&self.url).is_some()
            && !self.is_installing()
            && !self.is_live
    }

    fn queue_has_active(&self) -> bool {
        self.queue
            .iter()
            .any(|q| matches!(q.status, QueueStatus::Pending | QueueStatus::Running))
    }

    fn can_cancel(&self) -> bool {
        matches!(&self.job, Some(Job::Download { state, .. }) if !state.cancelled)
    }

    fn is_marquee(&self) -> bool {
        self.is_installing()
    }

    fn progress_fraction(&self) -> f32 {
        match &self.job {
            Some(Job::Download { state, .. }) => (state.percent / 100.0) as f32,
            _ => self.percent as f32,
        }
    }

    fn status_view(&self) -> (String, StatusKind, Option<String>) {
        match &self.job {
            Some(Job::Download { state, .. }) => {
                let kind = if state.cancelled {
                    StatusKind::Warn
                } else {
                    StatusKind::Normal
                };
                (state.status_text(), kind, None)
            }
            _ => (self.status.clone(), self.status_kind, self.status_tip.clone()),
        }
    }

    fn save_settings_if_user(&self) {
        if self.result_file.is_some() {
            return;
        }
        let q_index = self.quality.min(qualities().len() - 1);
        let is_video = qualities()[q_index].kind == QualityKind::Video;
        let s = Settings {
            folder: self.folder.clone(),
            quality: q_index,
            playlist: self.playlist,
            subtitles: self.subtitles && is_video,
        };
        s.save(&self.settings_path);
    }

    // ------------------------------------------------------------------ компоненты

    fn start_deps(&mut self, only_ytdlp: bool) {
        if self.job.is_some() {
            return;
        }
        let id = self.next_job_id;
        self.next_job_id += 1;
        let cancel = Arc::new(AtomicBool::new(false));
        let pid_slot = Arc::new(AtomicU32::new(0));
        self.job = Some(Job::Deps {
            id,
            only_ytdlp,
            cancel: cancel.clone(),
            pid_slot: pid_slot.clone(),
        });
        self.info_key.clear();
        self.info_loaded = false;
        self.percent = 0.0;
        if only_ytdlp {
            self.set_status("Обновление yt-dlp…", StatusKind::Normal);
            self.add_log("Обновление yt-dlp…");
        } else {
            self.set_status("Подготовка компонентов (первый запуск)…", StatusKind::Normal);
        }
        start_install_thread(
            id,
            self.tx.clone(),
            self.paths.clone(),
            only_ytdlp,
            cancel,
            pid_slot,
        );
    }

    // ------------------------------------------------------------------ информация о видео

    fn clear_info(&mut self) {
        self.info_key.clear();
        self.info_loaded = false;
        self.is_live = false;
        self.thumb_url = None;
        self.thumb_tex = None;
        self.thumb_pending = false;
        self.info = InfoState::Empty;
    }

    fn retry_info(&mut self) {
        if !self.deps_ready {
            return;
        }
        if extract_url(&self.url).is_none() {
            return;
        }
        self.info_key.clear();
        self.info_loaded = false;
        self.thumb_url = None;
        self.thumb_tex = None;
        self.thumb_pending = false;
        self.info = InfoState::Loading;
        let now = Instant::now();
        self.url_dirty_at = Some(now.checked_sub(Duration::from_secs(5)).unwrap_or(now));
    }

    fn start_info_fetch(&mut self) {
        if !self.deps_ready {
            return;
        }
        let Some(url) = extract_url(&self.url) else {
            return;
        };
        let key = format!("{url}|{}", self.playlist);
        if self.info_key == key && self.info_loaded {
            return;
        }
        if let Some(ij) = &self.info_job {
            if ij.key == key {
                return;
            }
        }
        // Прерываем устаревшую проверку ссылки (она не связана со скачиванием)
        if let Some(ij) = self.info_job.take() {
            kill_tree(ij.pid);
        }
        self.info_key = key.clone();
        self.info_loaded = false;
        self.is_live = false;
        self.thumb_url = None;
        self.thumb_tex = None;
        self.thumb_pending = false;
        let id = self.next_job_id;
        self.next_job_id += 1;
        let args = info_args(&url, self.playlist, &self.paths);
        let cmd = ytdlp_command(&self.paths, &args);
        match spawn_job(id, self.tx.clone(), cmd) {
            Ok(pid) => {
                self.info_job = Some(InfoJob {
                    id,
                    pid,
                    key,
                    started: Instant::now(),
                    json: String::new(),
                    error: String::new(),
                });
                self.info = InfoState::Loading;
            }
            Err(e) => {
                self.info_loaded = false;
                self.info = InfoState::Error(format!("Не удалось запустить yt-dlp: {e}"));
            }
        }
    }

    fn complete_info(&mut self, ctx: &egui::Context, code: i32, json: String, error: String, key: String) {
        // Пока шла проверка, ссылка в поле ввода могла измениться
        if key != self.info_key {
            return;
        }
        if code == 0 && !json.is_empty() {
            match parse_info(&json) {
                Ok(info) => {
                    self.is_live = info.is_live;
                    self.info_loaded = true;
                    self.thumb_url = None;
                    self.thumb_tex = None;
                    self.thumb_pending = false;
                    if let Some(u) = info.thumb_url.clone() {
                        self.thumb_url = Some(u.clone());
                        self.thumb_pending = true;
                        spawn_thumb_fetch(self.tx.clone(), u);
                    }
                    let _ = ctx;
                    self.info = InfoState::Loaded(info);
                    return;
                }
                Err(_) => {
                    self.info_loaded = false;
                    self.is_live = false;
                    self.info = InfoState::Error("Не удалось разобрать ответ YouTube".into());
                    return;
                }
            }
        }
        self.info_loaded = false;
        self.is_live = false;
        self.thumb_url = None;
        self.thumb_tex = None;
        self.thumb_pending = false;
        let msg = if error.trim().is_empty() {
            "Не удалось получить информацию о видео".to_string()
        } else {
            friendly_error(&error)
        };
        self.info = InfoState::Error(msg);
    }

    // ------------------------------------------------------------------ скачивание и очередь

    /// Запускает скачивание с заданными параметрами. Возвращает true, если процесс запущен.
    fn start_download_now(
        &mut self,
        req: DownloadRequest,
        queue_item: Option<u64>,
        retries: u32,
    ) -> bool {
        if self.job.is_some() {
            return false;
        }
        if !self.deps_ready {
            if queue_item.is_none() {
                self.pending_auto_download = true;
                self.start_deps(false);
            }
            return false;
        }
        let Some(url) = extract_url(&req.url) else {
            self.set_status("Вставьте корректную ссылку на видео.", StatusKind::Error);
            return false;
        };
        let mut folder = req.folder.trim().trim_matches('"').to_string();
        if folder.is_empty() {
            folder = default_folder();
        }
        let folder_path = PathBuf::from(&folder);
        if let Err(e) = std::fs::create_dir_all(&folder_path) {
            self.set_status(format!("Не удалось создать папку: {e}"), StatusKind::Error);
            return false;
        }
        let abs = std::path::absolute(&folder_path).unwrap_or(folder_path);
        let folder_s = abs.to_string_lossy().into_owned();
        if queue_item.is_none() {
            self.folder = folder_s.clone();
        }

        let q_index = req.quality.min(qualities().len() - 1);
        let subs = req.subtitles && qualities()[q_index].kind == QualityKind::Video;
        let playlist = req.playlist;
        let q_name = qualities()[q_index].name;

        let id = self.next_job_id;
        self.next_job_id += 1;
        let args = download_args(&url, q_index, &folder_s, playlist, subs, &self.paths);
        let cmd = ytdlp_command(&self.paths, &args);
        match spawn_job(id, self.tx.clone(), cmd) {
            Ok(pid) => {
                self.log.clear();
                self.add_log(format!("Ссылка:  {url}"));
                let mut q_line = format!("Качество:  {q_name}");
                if playlist {
                    q_line.push_str("  •  плейлист целиком");
                }
                if subs {
                    q_line.push_str("  •  субтитры");
                }
                self.add_log(q_line);
                self.add_log(format!("Папка:  {folder_s}"));
                self.add_log("");
                self.percent = 0.0;
                self.last_output_file.clear();
                self.status_tip = None;
                self.set_status("Подготовка…", StatusKind::Normal);
                if queue_item.is_none() {
                    self.save_settings_if_user();
                } else if let Some(qid) = queue_item {
                    if let Some(q) = self.queue.iter_mut().find(|q| q.id == qid) {
                        q.status = QueueStatus::Running;
                        q.percent = 0.0;
                        q.message.clear();
                    }
                }
                self.job = Some(Job::Download {
                    id,
                    pid,
                    state: DownloadState::new(abs),
                    req,
                    retries,
                    queue_item,
                });
                true
            }
            Err(e) => {
                self.set_status(format!("Не удалось запустить yt-dlp: {e}"), StatusKind::Error);
                false
            }
        }
    }

    /// Вставляет ссылку из буфера обмена в поле ввода (как кнопка «Вставить»).
    /// Если в буфере текст с ссылкой — извлекает её, иначе вставляет текст целиком.
    fn paste_from_clipboard(&mut self) {
        let Ok(mut cb) = arboard::Clipboard::new() else {
            return;
        };
        let Ok(text) = cb.get_text() else {
            return;
        };
        let text = text.trim().to_string();
        if text.is_empty() {
            return;
        }
        self.url = match extract_url(&text) {
            Some(u) => u,
            None => text,
        };
        let now = Instant::now();
        self.url_dirty_at = Some(now.checked_sub(Duration::from_secs(5)).unwrap_or(now));
        self.focus_url_next = true;
    }

    /// Кнопка «Скачать»: скачать текущую ссылку сразу.
    fn start_download(&mut self) {
        if self.job.is_some() {
            return;
        }
        if !self.deps_ready {
            self.pending_auto_download = true;
            self.start_deps(false);
            return;
        }
        let Some(url) = extract_url(&self.url) else {
            self.set_status("Вставьте корректную ссылку на видео.", StatusKind::Error);
            return;
        };
        let q_index = self.quality.min(qualities().len() - 1);
        let subs = self.subtitles && qualities()[q_index].kind == QualityKind::Video;
        let req = DownloadRequest {
            url,
            folder: self.folder.clone(),
            quality: q_index,
            playlist: self.playlist,
            subtitles: subs,
        };
        self.start_download_now(req, None, 0);
    }

    /// Кнопка «В очередь»: добавляет текущую ссылку с выбранными параметрами в очередь
    /// и очищает поле ссылки, чтобы можно было сразу вставить следующую.
    fn enqueue_current(&mut self) {
        if !self.deps_ready {
            return;
        }
        let Some(url) = extract_url(&self.url) else {
            self.set_status("Вставьте корректную ссылку на видео.", StatusKind::Error);
            return;
        };
        let q_index = self.quality.min(qualities().len() - 1);
        let is_video = qualities()[q_index].kind == QualityKind::Video;
        let key = format!("{url}|{}", self.playlist);
        let title = match &self.info {
            InfoState::Loaded(m) if self.info_loaded && self.info_key == key => m.title.clone(),
            _ => String::new(),
        };
        let mut folder = self.folder.trim().trim_matches('"').to_string();
        if folder.is_empty() {
            folder = default_folder();
        }
        let abs = std::path::absolute(PathBuf::from(&folder))
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or(folder);
        let id = self.next_queue_id;
        self.next_queue_id += 1;
        let display_title = if title.is_empty() {
            url.clone()
        } else {
            title.clone()
        };
        self.queue.push(QueueItem {
            id,
            url,
            title,
            quality: q_index,
            playlist: self.playlist,
            subtitles: self.subtitles && is_video,
            folder: abs,
            status: QueueStatus::Pending,
            percent: 0.0,
            message: String::new(),
            output_file: String::new(),
        });
        // Очищаем поле ссылки и карточку — готово для следующей ссылки
        if let Some(ij) = self.info_job.take() {
            kill_tree(ij.pid);
        }
        self.url.clear();
        self.url_dirty_at = None;
        self.clear_info();
        let pos = self.queue.len();
        self.set_status(format!("В очередь #{pos}: {display_title}"), StatusKind::Ok);
    }

    /// Запускает следующий элемент очереди, когда ничего не скачивается.
    fn process_queue(&mut self) {
        if self.job.is_some() || !self.deps_ready || self.pending_auto_download {
            return;
        }
        let Some(idx) = self
            .queue
            .iter()
            .position(|q| q.status == QueueStatus::Pending)
        else {
            return;
        };
        let item = self.queue[idx].clone();
        let ok = self.start_download_now(item.to_request(), Some(item.id), 0);
        if !ok {
            // Не удалось запустить (например, папка недоступна) — помечаем элемент
            // ошибкой, чтобы не зациклиться, и переходим к следующему.
            if let Some(q) = self.queue.iter_mut().find(|q| q.id == item.id) {
                if q.status == QueueStatus::Pending {
                    q.status = QueueStatus::Error;
                    q.message = self.status.clone();
                }
            }
        }
    }

    fn request_cancel(&mut self) {
        if let Some(Job::Download { state, pid, .. }) = &mut self.job {
            if !state.cancelled {
                state.cancelled = true;
                kill_tree(*pid);
            }
        }
    }

    fn complete_download(
        &mut self,
        state: DownloadState,
        code: i32,
        queue_item: Option<u64>,
        req: DownloadRequest,
        retries: u32,
    ) {
        let q_result: Option<(QueueStatus, String)>;
        if state.cancelled {
            self.percent = 0.0;
            self.set_status("Скачивание отменено.", StatusKind::Warn);
            self.add_log("— Скачивание отменено.");
            q_result = Some((QueueStatus::Cancelled, "Отменено".into()));
        } else if code == 0 {
            self.percent = 1.0;
            q_result = Some((QueueStatus::Done, "Готово".into()));
            if !state.last_file.is_empty() {
                let full = state.folder.join(&state.last_file);
                let full_s = full.to_string_lossy().into_owned();
                self.add_log("");
                self.add_log(format!("Готово. Файл сохранён: {full_s}"));
                self.status_tip = Some(full_s.clone());
                self.set_status(format!("Готово! {}", state.last_file), StatusKind::Ok);
                self.last_output_file = full_s;
                if state.item_count > 1 {
                    self.add_log(format!("Обработано видео: {}", state.item_count));
                }
            } else {
                self.add_log("");
                self.add_log("Готово.");
                self.set_status("Готово!", StatusKind::Ok);
            }
        } else {
            let msg = if !state.error.is_empty() {
                state.error.clone()
            } else {
                format!("yt-dlp завершился с кодом {code}")
            };
            let friendly = friendly_error(&msg);
            // Сбрасываем полосу прогресса, чтобы она не выглядела «зависшей» на месте ошибки
            self.percent = 0.0;
            // Временный сбой YouTube (503, таймаут, обрыв): перезапускаем загрузку заново —
            // при новой попытке yt-dlp получает свежие ссылки на потоки.
            if is_transient_error(&msg) && retries < MAX_AUTO_RETRIES {
                let next = retries + 1;
                if self.start_download_now(req.clone(), queue_item, next) {
                    self.add_log(format!("↻ {friendly}"));
                    self.add_log(format!(
                        "↻ Повтор загрузки: попытка {next} из {}…",
                        MAX_AUTO_RETRIES + 1
                    ));
                    return;
                }
            }
            q_result = Some((QueueStatus::Error, friendly.clone()));
            if !state.last_file.is_empty() {
                self.set_status(format!("Завершено с ошибками: {friendly}"), StatusKind::Warn);
                self.add_log(format!("Завершено с ошибками: {msg}"));
            } else {
                self.set_status(format!("Ошибка: {friendly}"), StatusKind::Error);
                self.add_log(format!("Ошибка: {msg}"));
                self.status_tip = Some(msg);
            }
        }

        // Обновляем элемент очереди (если скачивание было запущено из неё)
        if let (Some(qid), Some((qs, qm))) = (queue_item, q_result) {
            if let Some(q) = self.queue.iter_mut().find(|q| q.id == qid) {
                q.status = qs;
                q.message = qm;
                match qs {
                    QueueStatus::Done => {
                        q.percent = 100.0;
                        q.output_file = self.last_output_file.clone();
                        if (q.title.is_empty() || q.title == q.url) && !state.last_file.is_empty() {
                            q.title = state
                                .last_file
                                .rsplit_once('.')
                                .map(|(a, _)| a.to_string())
                                .unwrap_or_else(|| state.last_file.clone());
                        }
                    }
                    _ => q.percent = 0.0,
                }
            }
        }

        // В тестовом режиме итог пишем, когда очередь полностью отработана.
        if self.result_file.is_some() && !self.queue_has_active() {
            if let Some(rf) = &self.result_file {
                write_test_result(
                    rf,
                    code,
                    &self.status,
                    &state.error,
                    state.cancelled,
                    &self.last_output_file,
                    &self.log,
                );
                self.pending_close = true;
            }
        }
    }

    fn kill_current_job(&mut self) {
        if let Some(ij) = self.info_job.take() {
            kill_tree(ij.pid);
        }
        if let Some(job) = self.job.take() {
            match job {
                Job::Deps { cancel, pid_slot, .. } => {
                    cancel.store(true, Ordering::SeqCst);
                    kill_tree(pid_slot.load(Ordering::SeqCst));
                }
                Job::Download { pid, .. } => kill_tree(pid),
            }
        }
    }

    // ------------------------------------------------------------------ события

    fn process_events(&mut self, ctx: &egui::Context) {
        const MAX_EVENTS_PER_FRAME: usize = 800;
        for _ in 0..MAX_EVENTS_PER_FRAME {
            let Ok(ev) = self.rx.try_recv() else { break };
            match ev {
                Event::Line { job, err, text } => {
                    if let Some(j) = self.job.as_mut() {
                        if j.id() == job {
                            if let Job::Download { state, .. } = j {
                                if err {
                                    state.handle_stderr(&text, &mut self.log);
                                } else {
                                    state.handle_stdout(&text, &mut self.log);
                                }
                            }
                            continue;
                        }
                    }
                    if let Some(ij) = self.info_job.as_mut() {
                        if ij.id == job {
                            if err {
                                if text.contains("ERROR:") {
                                    ij.error = text.trim().to_string();
                                }
                            } else if text.starts_with('{') {
                                ij.json = text;
                            }
                        }
                    }
                }
                Event::Exit { job, code } => {
                    if self.job.as_ref().map(|j| j.id()) == Some(job) {
                        if let Some(j) = self.job.take() {
                            if let Job::Download {
                                state,
                                queue_item,
                                req,
                                retries,
                                ..
                            } = j
                            {
                                self.complete_download(state, code, queue_item, req, retries);
                            }
                        }
                        continue;
                    }
                    if self.info_job.as_ref().map(|ij| ij.id) == Some(job) {
                        if let Some(ij) = self.info_job.take() {
                            self.complete_info(ctx, code, ij.json, ij.error, ij.key);
                        }
                    }
                }
                Event::Thumb { url, data } => {
                    if self.thumb_url.as_deref() == Some(url.as_str()) {
                        self.thumb_pending = false;
                        if !data.is_empty() {
                            if let Some(tex) = make_thumb_texture(ctx, &data) {
                                self.thumb_tex = Some(tex);
                            }
                        }
                    }
                }
                Event::Deps { job, msg } => {
                    if self.job.as_ref().map(|j| j.id()) != Some(job) {
                        continue;
                    }
                    match msg {
                        DepsMsg::Status(t) => self.set_status(t, StatusKind::Normal),
                        DepsMsg::Log(t) => self.add_log(t),
                        DepsMsg::Done => {
                            let only = matches!(&self.job, Some(Job::Deps { only_ytdlp: true, .. }));
                            self.job = None;
                            self.deps_ready = self.paths.deps_ready();
                            if self.deps_ready {
                                if only {
                                    self.add_log("yt-dlp обновлён.");
                                    self.set_status("yt-dlp обновлён.", StatusKind::Ok);
                                } else {
                                    self.set_status("Готов к работе.", StatusKind::Normal);
                                }
                                let now = Instant::now();
                                self.url_dirty_at =
                                    Some(now.checked_sub(Duration::from_secs(5)).unwrap_or(now));
                            } else {
                                self.set_status(
                                    "Не удалось установить компоненты. Проверьте интернет и перезапустите программу.",
                                    StatusKind::Error,
                                );
                                self.pending_auto_download = false;
                            }
                        }
                        DepsMsg::Failed(m) => {
                            self.job = None;
                            self.add_log(format!("Ошибка: {m}"));
                            self.set_status(m, StatusKind::Error);
                            self.pending_auto_download = false;
                        }
                    }
                }
            }
        }
    }

    fn process_timers(&mut self, ctx: &egui::Context) {
        if let Some(t) = self.exit_at {
            if Instant::now() >= t {
                self.exit_at = None;
                self.allow_close = true;
                self.save_settings_if_user();
                self.kill_current_job();
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
        }
        if let Some(t) = self.cancel_at {
            if Instant::now() >= t {
                self.cancel_at = None;
                self.request_cancel();
            }
        }
        if self.pending_close {
            self.pending_close = false;
            self.allow_close = true;
            self.save_settings_if_user();
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        // Таймаут проверки ссылки
        let timed_out = self
            .info_job
            .as_ref()
            .map(|ij| ij.started.elapsed() > Duration::from_secs(45))
            .unwrap_or(false);
        if timed_out {
            if let Some(ij) = &mut self.info_job {
                ij.error = "Превышено время ожидания ответа от YouTube".into();
                kill_tree(ij.pid);
            }
        }
    }

    fn handle_close_request(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested()) {
            if !self.allow_close && self.is_downloading() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.show_close_confirm = true;
            } else {
                self.save_settings_if_user();
                self.kill_current_job();
            }
        }
    }

    fn process_auto(&mut self) {
        // Автопроверка ссылки (не зависит от того, идёт ли скачивание)
        if self.deps_ready && !self.pending_auto_download {
            if let Some(t) = self.url_dirty_at {
                if t.elapsed() >= Duration::from_millis(650) {
                    self.url_dirty_at = None;
                    if extract_url(&self.url).is_some() {
                        self.start_info_fetch();
                    } else {
                        self.clear_info();
                    }
                }
            } else if extract_url(&self.url).is_none()
                && (!self.info_key.is_empty() || !matches!(self.info, InfoState::Empty))
            {
                self.clear_info();
            }
        }
        // Отложенный запуск скачивания (после установки компонентов)
        if self.job.is_none() && self.deps_ready && self.pending_auto_download {
            self.pending_auto_download = false;
            self.start_download();
        }
        // Следующий элемент очереди
        self.process_queue();
    }

    // ------------------------------------------------------------------ отрисовка

    fn draw_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let edit = self.edit_enabled();
        let q_index = self.quality.min(qualities().len() - 1);
        let is_video_quality = qualities()[q_index].kind == QualityKind::Video;
        let mut retry_clicked = false;
        let time = ctx.input(|i| i.time) as f32;

        let input_frame = || {
            Frame::new()
                .fill(rgba(255, 255, 255, 13))
                .stroke(Stroke::new(1.0, rgba(255, 255, 255, 52)))
                .corner_radius(11)
                .inner_margin(Margin::symmetric(10, 6))
        };

        // ---- Шапка ----
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), 50.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                paint_logo(ui, &self.logo_tex, 46.0);
                ui.add_space(4.0);
                ui.vertical(|ui| {
                    ui.add_space(1.0);
                    ui.label(
                        RichText::new("Скачать видео с YouTube")
                            .font(font_bold(23.5))
                            .color(Color32::WHITE),
                    );
                    ui.label(
                        RichText::new("Вставьте ссылку (Ctrl+V), выберите качество и нажмите «Скачать»")
                            .font(font_regular(12.5))
                            .color(MUTED),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if refresh_button(ui, "Обновить yt-dlp", self.job.is_none()).clicked() {
                        self.start_deps(true);
                    }
                });
            },
        );
        ui.add_space(10.0);

        // ---- Строка ссылки (стеклянная «пилюля») ----
        glass_area(ui, 50.0, 25, Margin::symmetric(14, 7), |ui| {
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), ui.available_height()),
                Layout::left_to_right(Align::Center),
                |ui| {
                    paint_search_icon(ui, 18.0, edit);
                    ui.add_space(2.0);
                    let btn_w = 118.0;
                    let te_w = (ui.available_width() - btn_w - 10.0).max(120.0);
                    let te = egui::TextEdit::singleline(&mut self.url)
                        .id_salt("url")
                        .frame(
                            Frame::new()
                                .fill(Color32::TRANSPARENT)
                                .inner_margin(Margin::symmetric(4, 5)),
                        )
                        .desired_width(te_w)
                        .font(font_regular(15.5))
                        .text_color(if edit { TEXT } else { rgba(232, 228, 250, 140) })
                        .hint_text(
                            RichText::new("https://www.youtube.com/watch?v=...")
                                .font(font_regular(15.0))
                                .color(HINT),
                        );
                    let resp = ui.add_enabled(edit, te);
                    if self.focus_url_next {
                        self.focus_url_next = false;
                        resp.request_focus();
                    }
                    if resp.changed() {
                        self.url_dirty_at = Some(Instant::now());
                    }
                    if (resp.has_focus() || resp.lost_focus())
                        && ui.input(|i| i.key_pressed(egui::Key::Enter))
                        && self.can_download()
                    {
                        self.start_download();
                    }
                    if glass_button(ui, "Вставить", edit, btn_w, 32.0, 13.5, BtnIcon::Clipboard)
                        .clicked()
                    {
                        self.paste_from_clipboard();
                    }
                },
            );
        });
        ui.add_space(10.0);

        // ---- Карточка видео ----
        glass_area(ui, 120.0, 20, Margin::symmetric(10, 10), |ui| {
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), ui.available_height()),
                Layout::left_to_right(Align::Center),
                |ui| {
                    let (rect, pic_resp) =
                        ui.allocate_exact_size(Vec2::new(178.0, 100.0), Sense::click());
                    let pic_resp = pic_resp.on_hover_cursor(CursorIcon::PointingHand);
                    if pic_resp.clicked() {
                        retry_clicked = true;
                    }
                    let p = ui.painter_at(rect);
                    let cr = CornerRadius::same(13);
                    gradient_round_rect(
                        &p,
                        rect,
                        13.0,
                        Color32::from_rgb(40, 30, 78),
                        Color32::from_rgb(26, 24, 66),
                        Color32::from_rgb(24, 18, 52),
                        Color32::from_rgb(20, 26, 64),
                    );
                    if let Some(tex) = &self.thumb_tex {
                        p.image(
                            tex.id(),
                            rect.shrink(1.0),
                            Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    } else {
                        let c = rect.center();
                        p.circle_filled(c, 21.0, rgba(255, 255, 255, 22));
                        p.circle_stroke(c, 21.0, Stroke::new(1.2, rgba(255, 255, 255, 80)));
                        let pts = vec![
                            Pos2::new(c.x - 6.0, c.y - 10.0),
                            Pos2::new(c.x - 6.0, c.y + 10.0),
                            Pos2::new(c.x + 11.0, c.y),
                        ];
                        p.add(egui::Shape::convex_polygon(
                            pts,
                            rgba(255, 255, 255, 225),
                            Stroke::NONE,
                        ));
                    }
                    p.rect_stroke(
                        rect,
                        cr,
                        Stroke::new(1.0, rgba(255, 255, 255, 56)),
                        StrokeKind::Inside,
                    );

                    let (title, meta, title_color, tip): (String, String, Color32, Option<String>) =
                        match &self.info {
                            InfoState::Empty => (
                                "Информация о видео".into(),
                                "Вставьте ссылку — информация появится автоматически".into(),
                                MUTED,
                                None,
                            ),
                            InfoState::Loading => (
                                "Проверка ссылки…".into(),
                                "Получаем данные с YouTube".into(),
                                TEXT,
                                None,
                            ),
                            InfoState::Error(e) => (
                                "Не удалось получить информацию".into(),
                                e.clone(),
                                STATUS_ERR,
                                None,
                            ),
                            InfoState::Loaded(m) => {
                                (m.title.clone(), m.meta.clone(), Color32::WHITE, Some(m.title.clone()))
                            }
                        };

                    ui.add_space(14.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(ui.available_width(), 100.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.add_space(22.0);
                            let r = ui
                                .add(
                                    Label::new(
                                        RichText::new(&title).font(font_bold(18.0)).color(title_color),
                                    )
                                    .truncate()
                                    .sense(Sense::click()),
                                )
                                .on_hover_cursor(CursorIcon::PointingHand);
                            let r = match tip {
                                Some(t) => r.on_hover_text(t),
                                None => r,
                            };
                            if r.clicked() {
                                retry_clicked = true;
                            }
                            ui.add_space(7.0);
                            let r = ui
                                .add(
                                    Label::new(
                                        RichText::new(&meta).font(font_regular(12.5)).color(MUTED),
                                    )
                                    .truncate()
                                    .sense(Sense::click()),
                                )
                                .on_hover_cursor(CursorIcon::PointingHand);
                            if r.clicked() {
                                retry_clicked = true;
                            }
                        },
                    );
                },
            );
        });
        ui.add_space(10.0);

        // ---- Параметры ----
        glass_area(ui, 98.0, 20, Margin::symmetric(14, 11), |ui| {
            // Качество + переключатели
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), 32.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    field_label(ui, "Качество", 62.0);
                    let names: Vec<&'static str> = qualities().iter().map(|q| q.name).collect();
                    let mut new_quality = self.quality;
                    ui.add_enabled_ui(edit, |ui| {
                        egui::ComboBox::from_id_salt("quality")
                            .width(286.0)
                            .height(190.0)
                            .selected_text(
                                RichText::new(names[self.quality.min(names.len() - 1)])
                                    .font(font_regular(14.0))
                                    .color(if edit { TEXT } else { rgba(232, 228, 250, 140) }),
                            )
                            .show_ui(ui, |ui| {
                                for (i, n) in names.iter().enumerate() {
                                    ui.selectable_value(
                                        &mut new_quality,
                                        i,
                                        RichText::new(*n).font(font_regular(14.0)),
                                    );
                                }
                            });
                    });
                    if new_quality != self.quality {
                        self.quality = new_quality;
                        if qualities()[self.quality].kind != QualityKind::Video {
                            self.subtitles = false;
                        }
                        self.save_settings_if_user();
                    }
                    ui.add_space(8.0);
                    let old_playlist = self.playlist;
                    toggle_chip(ui, "Весь плейлист", &mut self.playlist, edit, time);
                    if self.playlist != old_playlist {
                        self.info_key.clear();
                        self.info_loaded = false;
                        self.url_dirty_at = Some(Instant::now());
                    }
                    ui.add_space(2.0);
                    toggle_chip(
                        ui,
                        "Субтитры (ru, en)",
                        &mut self.subtitles,
                        edit && is_video_quality,
                        time,
                    );
                },
            );
            ui.add_space(6.0);
            // Папка
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), 34.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    field_label(ui, "Папка", 62.0);
                    let bw = 104.0;
                    let te_w = (ui.available_width() - bw * 2.0 - 16.0).max(120.0);
                    let te = egui::TextEdit::singleline(&mut self.folder)
                        .id_salt("folder")
                        .frame(input_frame())
                        .desired_width(te_w)
                        .font(font_regular(14.0))
                        .text_color(if edit { TEXT } else { rgba(232, 228, 250, 140) });
                    ui.add_enabled(edit, te);
                    if glass_button(ui, "Обзор…", edit, bw, 32.0, 13.5, BtnIcon::Folder).clicked() {
                        let mut dlg =
                            rfd::FileDialog::new().set_title("Выберите папку для сохранения видео");
                        let cur = PathBuf::from(self.folder.trim());
                        if cur.is_dir() {
                            dlg = dlg.set_directory(&cur);
                        }
                        if let Some(dir) = dlg.pick_folder() {
                            self.folder = dir.to_string_lossy().into_owned();
                            self.save_settings_if_user();
                        }
                    }
                    if glass_button(
                        ui,
                        "Открыть",
                        !self.is_installing(),
                        bw,
                        32.0,
                        13.5,
                        BtnIcon::OpenExternal,
                    )
                    .clicked()
                    {
                        let f = self.folder.trim().trim_matches('"').to_string();
                        if !f.is_empty() {
                            let p = PathBuf::from(&f);
                            if !p.exists() {
                                let _ = std::fs::create_dir_all(&p);
                            }
                            let _ = std::process::Command::new("explorer.exe").arg(&p).spawn();
                        }
                    }
                },
            );
        });
        ui.add_space(10.0);

        // ---- Кнопки действий и статус ----
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), 46.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                if accent_button(ui, "Скачать", self.can_download(), 176.0, 46.0, 16.0, BtnIcon::Download)
                    .clicked()
                {
                    self.start_download();
                }
                ui.add_space(4.0);
                if glass_button(ui, "В очередь", self.can_enqueue(), 162.0, 46.0, 14.5, BtnIcon::Plus)
                    .clicked()
                {
                    self.enqueue_current();
                    // сразу возвращаем фокус в поле ссылки — можно вставлять следующую (Ctrl+V)
                    self.focus_url_next = true;
                }
                ui.add_space(4.0);
                if glass_button(ui, "Отмена", self.can_cancel(), 112.0, 46.0, 14.5, BtnIcon::Close)
                    .clicked()
                {
                    self.request_cancel();
                }
                ui.add_space(6.0);
                let (st, kind, tip) = self.status_view();
                let color = match kind {
                    StatusKind::Normal => TEXT,
                    StatusKind::Ok => STATUS_OK,
                    StatusKind::Error => STATUS_ERR,
                    StatusKind::Warn => STATUS_WARN,
                };
                let downloading = self.is_downloading() && kind == StatusKind::Normal;
                let dot_color = match kind {
                    StatusKind::Ok => STATUS_OK,
                    StatusKind::Error => STATUS_ERR,
                    StatusKind::Warn => STATUS_WARN,
                    StatusKind::Normal => {
                        if downloading {
                            Color32::from_rgb(150, 168, 255)
                        } else {
                            rgba(205, 200, 240, 200)
                        }
                    }
                };
                let pulse = if downloading {
                    0.5 + 0.5 * (time * 4.2).sin()
                } else {
                    0.0
                };
                paint_status_dot(ui, dot_color, pulse);
                ui.add_space(2.0);
                let w = ui.available_width();
                ui.allocate_ui_with_layout(
                    Vec2::new(w, 46.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        let r = ui.add(
                            Label::new(RichText::new(&st).font(font_regular(14.0)).color(color))
                                .truncate(),
                        );
                        match tip {
                            Some(t) => {
                                r.on_hover_text(t);
                            }
                            None => {
                                if kind == StatusKind::Error {
                                    r.on_hover_text(&st);
                                }
                            }
                        }
                    },
                );
            },
        );
        ui.add_space(10.0);

        // ---- Прогресс ----
        paint_progress(ui, self.progress_fraction(), self.is_marquee(), time);

        // ---- Очередь скачивания ----
        ui.add_space(10.0);
        self.draw_queue(ui, time);

        // ---- Журнал ----
        ui.add_space(10.0);
        glass_area(ui, 174.0, 20, Margin::symmetric(12, 10), |ui| {
            let h = ui.available_height();
            egui::ScrollArea::vertical()
                .id_salt("log")
                .max_height(h)
                .min_scrolled_height(h)
                .auto_shrink([false, false])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    if self.log.is_empty() {
                        ui.add(Label::new(
                            RichText::new("Здесь появится журнал скачивания.")
                                .font(font_mono(12.3))
                                .color(rgba(255, 255, 255, 95)),
                        ));
                    } else {
                        for line in &self.log {
                            ui.add(Label::new(
                                RichText::new(line).font(font_mono(12.3)).color(LOG_TEXT),
                            ));
                        }
                    }
                });
        });

        if retry_clicked {
            self.retry_info();
        }
    }

    /// Диалог первого запуска: спрашиваем разрешение, прежде чем что-либо скачивать.
    #[allow(deprecated)]
    fn draw_deps_modal(&mut self, ctx: &egui::Context) {
        if !self.show_deps_confirm {
            return;
        }
        let screen = ctx.viewport_rect();
        let layer = egui::LayerId::new(egui::Order::Middle, egui::Id::new("deps_modal_dim"));
        ctx.layer_painter(layer)
            .rect_filled(screen, CornerRadius::ZERO, Color32::from_black_alpha(130));

        let mut action: Option<bool> = None; // true — скачать, false — выйти
        egui::Window::new("deps_confirm")
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .frame(
                Frame::new()
                    .fill(Color32::from_rgba_unmultiplied(32, 26, 74, 252))
                    .stroke(Stroke::new(1.0, rgba(255, 255, 255, 78)))
                    .corner_radius(20)
                    .inner_margin(Margin::same(20))
                    .shadow(Shadow {
                        offset: [0, 12],
                        blur: 38,
                        spread: 0,
                        color: Color32::from_black_alpha(130),
                    }),
            )
            .show(ctx, |ui| {
                ui.set_width(430.0);
                ui.label(
                    RichText::new("Первый запуск")
                        .font(font_bold(18.0))
                        .color(Color32::WHITE),
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new(
                        "Для работы программе нужно скачать компоненты (около 150 МБ): yt-dlp, FFmpeg и Deno.",
                    )
                    .font(font_regular(14.0))
                    .color(TEXT),
                );
                ui.add_space(5.0);
                ui.label(
                    RichText::new(
                        "Они сохранятся в папку bin рядом с программой — в систему ничего не устанавливается. Нужен доступ в интернет.",
                    )
                    .font(font_regular(13.0))
                    .color(MUTED),
                );
                ui.add_space(12.0);
                ui.label(
                    RichText::new("Скачать компоненты и продолжить?")
                        .font(font_regular(14.0))
                        .color(TEXT),
                );
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if accent_button(
                        ui,
                        "Скачать и продолжить",
                        true,
                        214.0,
                        40.0,
                        14.0,
                        BtnIcon::Download,
                    )
                    .clicked()
                    {
                        action = Some(true);
                    }
                    ui.add_space(4.0);
                    if glass_button(ui, "Выход", true, 112.0, 40.0, 14.0, BtnIcon::None).clicked() {
                        action = Some(false);
                    }
                });
            });

        match action {
            Some(true) => {
                self.show_deps_confirm = false;
                self.start_deps(false);
            }
            Some(false) => {
                self.show_deps_confirm = false;
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            None => {}
        }
    }

    /// Панель очереди: список добавленных видео с прогрессом и управлением.
    fn draw_queue(&mut self, ui: &mut egui::Ui, time: f32) {
        // Живой прогресс активного элемента очереди
        let live = match &self.job {
            Some(Job::Download {
                state,
                queue_item: Some(qid),
                ..
            }) => Some((*qid, state.percent, state.cancelled)),
            _ => None,
        };
        let rows: Vec<QueueRow> = self
            .queue
            .iter()
            .map(|q| {
                let mine = live.filter(|(qid, _, _)| *qid == q.id);
                QueueRow {
                    id: q.id,
                    title: if q.title.is_empty() {
                        q.url.clone()
                    } else {
                        q.title.clone()
                    },
                    url: q.url.clone(),
                    qlabel: queue_quality_label(q.quality),
                    status: if mine.is_some() {
                        QueueStatus::Running
                    } else if q.status == QueueStatus::Running {
                        // защита от рассинхрона: «Running» без активной задачи = ожидает
                        QueueStatus::Pending
                    } else {
                        q.status
                    },
                    percent: mine.map(|(_, p, _)| p).unwrap_or(q.percent),
                    message: q.message.clone(),
                    output: q.output_file.clone(),
                    running: mine.is_some(),
                    cancelled_now: mine.map(|(_, _, c)| c).unwrap_or(false),
                }
            })
            .collect();
        let total = rows.len();
        let finished = rows
            .iter()
            .filter(|r| {
                matches!(
                    r.status,
                    QueueStatus::Done | QueueStatus::Error | QueueStatus::Cancelled
                )
            })
            .count();
        let pending = rows.iter().filter(|r| r.status == QueueStatus::Pending).count();
        let mut remove_id: Option<u64> = None;
        let mut clear_finished = false;

        glass_area(ui, 138.0, 20, Margin::symmetric(12, 9), |ui| {
            // Заголовок очереди
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), 22.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.label(
                        RichText::new("Очередь")
                            .font(font_bold(14.0))
                            .color(Color32::WHITE),
                    );
                    if total > 0 {
                        ui.add_space(2.0);
                        let mut info = format!("готово {finished} из {total}");
                        if pending > 0 {
                            info.push_str(&format!("  •  ожидает {pending}"));
                        }
                        ui.label(RichText::new(info).font(font_regular(12.0)).color(MUTED));
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if finished > 0 {
                            let l = ui.add(egui::Link::new(
                                RichText::new("Очистить завершённые")
                                    .font(font_regular(11.5))
                                    .color(MUTED),
                            ));
                            if l.hovered() {
                                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                            }
                            if l.clicked() {
                                clear_finished = true;
                            }
                        }
                    });
                },
            );
            ui.add_space(6.0);
            let list_h = ui.available_height();
            egui::ScrollArea::vertical()
                .id_salt("queue")
                .max_height(list_h)
                .min_scrolled_height(list_h)
                .auto_shrink([false, false])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    if rows.is_empty() {
                        ui.add_space(18.0);
                        ui.add(Label::new(
                            RichText::new("Очередь пуста — вставьте ссылку и нажмите «В очередь»")
                                .font(font_regular(12.5))
                                .color(rgba(255, 255, 255, 100)),
                        ));
                        return;
                    }
                    for (i, r) in rows.iter().enumerate() {
                        if i > 0 {
                            ui.add_space(4.0);
                        }
                        ui.allocate_ui_with_layout(
                            Vec2::new(ui.available_width(), 28.0),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                paint_queue_indicator(
                                    ui,
                                    r.status,
                                    r.percent as f32,
                                    r.cancelled_now,
                                    time,
                                );
                                ui.add_space(6.0);
                                let right_w = 92.0;
                                let title_w = (ui.available_width() - right_w).max(100.0);
                                let title_color = match r.status {
                                    QueueStatus::Pending => rgba(236, 232, 250, 215),
                                    QueueStatus::Running => Color32::WHITE,
                                    QueueStatus::Done => rgba(236, 242, 255, 235),
                                    QueueStatus::Error => Color32::from_rgb(255, 186, 198),
                                    QueueStatus::Cancelled => rgba(232, 226, 248, 165),
                                };
                                let mut tip = format!("{}\n{}", r.title, r.url);
                                if !r.message.is_empty() {
                                    tip.push('\n');
                                    tip.push_str(&r.message);
                                }
                                if !r.output.is_empty() {
                                    tip.push('\n');
                                    tip.push_str(&r.output);
                                }
                                ui.allocate_ui_with_layout(
                                    Vec2::new(title_w, 28.0),
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        let resp = ui.add(
                                            Label::new(
                                                RichText::new(r.title.as_str())
                                                    .font(font_regular(13.2))
                                                    .color(title_color),
                                            )
                                            .truncate(),
                                        );
                                        resp.on_hover_text(tip);
                                    },
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if r.status == QueueStatus::Running {
                                        ui.add_space(22.0);
                                    } else if mini_close_button(ui, 20.0).clicked() {
                                        remove_id = Some(r.id);
                                    }
                                    ui.add_space(6.0);
                                    if r.running {
                                        let txt = if r.cancelled_now {
                                            "отмена…".to_string()
                                        } else {
                                            format!("{}%", fmt_f(r.percent, 0))
                                        };
                                        ui.add(Label::new(
                                            RichText::new(txt).font(font_regular(12.0)).color(
                                                if r.cancelled_now {
                                                    STATUS_WARN
                                                } else {
                                                    Color32::from_rgb(204, 216, 255)
                                                },
                                            ),
                                        ));
                                    } else {
                                        ui.add(Label::new(
                                            RichText::new(r.qlabel)
                                                .font(font_regular(12.0))
                                                .color(MUTED),
                                        ));
                                    }
                                });
                            },
                        );
                    }
                });
        });

        if let Some(id) = remove_id {
            self.queue
                .retain(|q| q.id != id || q.status == QueueStatus::Running);
        }
        if clear_finished {
            self.queue
                .retain(|q| matches!(q.status, QueueStatus::Pending | QueueStatus::Running));
        }
    }

    #[allow(deprecated)]
    fn draw_close_modal(&mut self, ctx: &egui::Context) {
        if !self.show_close_confirm {
            return;
        }
        // Затемняем фон
        let screen = ctx.viewport_rect();
        let layer = egui::LayerId::new(egui::Order::Middle, egui::Id::new("modal_dim"));
        ctx.layer_painter(layer)
            .rect_filled(screen, CornerRadius::ZERO, Color32::from_black_alpha(130));

        egui::Window::new("close_confirm")
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .frame(
                Frame::new()
                    .fill(Color32::from_rgba_unmultiplied(32, 26, 74, 252))
                    .stroke(Stroke::new(1.0, rgba(255, 255, 255, 78)))
                    .corner_radius(20)
                    .inner_margin(Margin::same(20))
                    .shadow(Shadow {
                        offset: [0, 12],
                        blur: 38,
                        spread: 0,
                        color: Color32::from_black_alpha(130),
                    }),
            )
            .show(ctx, |ui| {
                ui.set_width(344.0);
                ui.label(
                    RichText::new("Идёт скачивание")
                        .font(font_bold(18.0))
                        .color(Color32::WHITE),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Прервать загрузку и закрыть программу?")
                        .font(font_regular(14.0))
                        .color(MUTED),
                );
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    if accent_button(
                        ui,
                        "Прервать и закрыть",
                        true,
                        190.0,
                        40.0,
                        14.0,
                        BtnIcon::None,
                    )
                    .clicked()
                    {
                        self.allow_close = true;
                        self.show_close_confirm = false;
                        self.save_settings_if_user();
                        self.kill_current_job();
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    ui.add_space(4.0);
                    if glass_button(ui, "Остаться", true, 114.0, 40.0, 14.0, BtnIcon::None).clicked()
                    {
                        self.show_close_confirm = false;
                    }
                });
            });
    }

    fn schedule_repaint(&self, ctx: &egui::Context) {
        // Фон анимирован постоянно — просим перерисовку ~30 раз в секунду.
        ctx.request_repaint_after(Duration::from_millis(ANIM_FRAME_MS));
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.process_events(&ctx);
        self.process_timers(&ctx);
        self.handle_close_request(&ctx);
        self.process_auto();

        // Ctrl+V в любом месте окна (когда ни одно поле ввода не в фокусе и нет
        // открытых диалогов) — вставить ссылку из буфера обмена в поле «Ссылка».
        let ctrl_v = ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::V));
        if ctrl_v
            && !self.show_close_confirm
            && !self.show_deps_confirm
            && ctx.memory(|m| m.focused().is_none())
        {
            self.paste_from_clipboard();
        }

        // Снимок окна для автотестов: --screenshot <файл> --screenshot-delay <мс>
        if !self.screenshot_requested {
            if let (Some(path), Some(t)) = (&self.screenshot_path, self.screenshot_at) {
                if Instant::now() >= t {
                    self.screenshot_requested = true;
                    let path = path.clone();
                    let done = self.screenshot_done.clone();
                    ctx.request_screenshot(move |img| {
                        let ok = save_color_image(&path, &img);
                        if ok {
                            done.store(true, Ordering::SeqCst);
                        }
                    });
                }
            }
        }
        if self.screenshot_exit && self.screenshot_done.load(Ordering::SeqCst) {
            self.screenshot_exit = false;
            self.allow_close = true;
            self.save_settings_if_user();
            self.kill_current_job();
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        let full = ui.max_rect();
        let time = ctx.input(|i| i.time) as f32;
        paint_background(ui.painter(), full, time);

        let content = Rect::from_min_max(
            Pos2::new(full.left() + PAD_X as f32, full.top() + PAD_TOP),
            Pos2::new(full.right() - PAD_X as f32, full.bottom() - PAD_BOTTOM),
        );
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(content)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_width(content.width());
                if let Some(Job::Download { state, .. }) = &self.job {
                    self.percent = state.percent / 100.0;
                }
                self.draw_ui(ui, &ctx);
            },
        );

        self.draw_close_modal(&ctx);
        self.draw_deps_modal(&ctx);
        self.schedule_repaint(&ctx);
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        let c = Color32::from_rgb(10, 9, 32);
        c.to_normalized_gamma_f32()
    }
}

// ---------------------------------------------------------------------------
//  Цветовые утилиты и градиентные формы
// ---------------------------------------------------------------------------

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let r = a.r() as f32 + (b.r() as f32 - a.r() as f32) * t;
    let g = a.g() as f32 + (b.g() as f32 - a.g() as f32) * t;
    let bl = a.b() as f32 + (b.b() as f32 - a.b() as f32) * t;
    let al = a.a() as f32 + (b.a() as f32 - a.a() as f32) * t;
    Color32::from_rgba_unmultiplied(
        r.round().clamp(0.0, 255.0) as u8,
        g.round().clamp(0.0, 255.0) as u8,
        bl.round().clamp(0.0, 255.0) as u8,
        al.round().clamp(0.0, 255.0) as u8,
    )
}

fn rounded_rect_points(rect: Rect, radius: f32, segs: usize) -> Vec<Pos2> {
    let r = radius.min(rect.width() * 0.5).min(rect.height() * 0.5).max(0.0);
    if r <= 0.05 {
        return vec![
            rect.left_top(),
            rect.right_top(),
            rect.right_bottom(),
            rect.left_bottom(),
        ];
    }
    use std::f32::consts::PI;
    let mut pts = Vec::with_capacity((segs + 1) * 4);
    let corners = [
        (pos2(rect.left() + r, rect.top() + r), PI, 1.5 * PI),
        (pos2(rect.right() - r, rect.top() + r), 1.5 * PI, 2.0 * PI),
        (pos2(rect.right() - r, rect.bottom() - r), 0.0, 0.5 * PI),
        (pos2(rect.left() + r, rect.bottom() - r), 0.5 * PI, PI),
    ];
    for (c, a0, a1) in corners {
        for i in 0..=segs {
            let a = a0 + (a1 - a0) * i as f32 / segs as f32;
            pts.push(pos2(c.x + r * a.cos(), c.y + r * a.sin()));
        }
    }
    pts
}

fn grad_color_at(rect: Rect, p: Pos2, tl: Color32, tr: Color32, bl: Color32, br: Color32) -> Color32 {
    let u = ((p.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0);
    let v = ((p.y - rect.top()) / rect.height().max(1.0)).clamp(0.0, 1.0);
    lerp_color(lerp_color(tl, tr, u), lerp_color(bl, br, u), v)
}

/// Заливает скруглённый прямоугольник плавным градиентом по четырём углам.
fn gradient_round_rect(
    painter: &egui::Painter,
    rect: Rect,
    radius: f32,
    tl: Color32,
    tr: Color32,
    bl: Color32,
    br: Color32,
) {
    if rect.width() <= 0.5 || rect.height() <= 0.5 {
        return;
    }
    let pts = rounded_rect_points(rect, radius, 6);
    let mut mesh = egui::Mesh::default();
    let c = rect.center();
    mesh.colored_vertex(c, grad_color_at(rect, c, tl, tr, bl, br));
    for p in &pts {
        mesh.colored_vertex(*p, grad_color_at(rect, *p, tl, tr, bl, br));
    }
    let n = pts.len() as u32;
    for i in 0..n {
        let j = (i + 1) % n;
        mesh.add_triangle(0, 1 + i, 1 + j);
    }
    painter.add(egui::Shape::mesh(mesh));
}

// ---------------------------------------------------------------------------
//  Анимированный «жидкий» фон
// ---------------------------------------------------------------------------

fn paint_background(painter: &egui::Painter, rect: Rect, t: f32) {
    // Базовый градиент медленно перетекает между фиолетовой и сине-синей палитрами
    let purple = [
        Color32::from_rgb(18, 11, 48),   // TL
        Color32::from_rgb(76, 32, 158),  // TR — насыщенный фиолетовый
        Color32::from_rgb(28, 15, 80),   // BL
        Color32::from_rgb(54, 22, 128),  // BR
    ];
    let blue = [
        Color32::from_rgb(5, 18, 58),
        Color32::from_rgb(16, 66, 170),
        Color32::from_rgb(8, 36, 112),
        Color32::from_rgb(20, 58, 152),
    ];
    let phases = [0.0f32, 1.9, 3.4, 4.9];
    let mut cc = [Color32::BLACK; 4];
    for i in 0..4 {
        let k = 0.5 + 0.5 * (t * 0.20 + phases[i]).sin();
        cc[i] = lerp_color(purple[i], blue[i], k);
    }
    gradient_round_rect(painter, rect, 0.0, cc[0], cc[1], cc[2], cc[3]);

    let w = rect.width();
    let h = rect.height();
    let violet = Color32::from_rgb(152, 94, 255);
    let indigo = Color32::from_rgb(104, 114, 255);
    let blue_c = Color32::from_rgb(50, 130, 255);
    let sky = Color32::from_rgb(72, 198, 255);
    let magenta = Color32::from_rgb(206, 88, 255);

    // Две «авроральные» ленты, медленно плывущие по фону
    paint_ribbon(painter, rect, t, 0.0, violet, sky, 0.32, 0.15, -0.16, 0.115, 0.056);
    paint_ribbon(painter, rect, t, 2.3, magenta, blue_c, 0.68, 0.13, 0.14, 0.105, 0.048);

    // Большие дышащие световые пятна, переливающиеся между оттенками
    let b1 = pos2(
        rect.left() + w * (0.80 + 0.10 * (t * 0.27).sin()),
        rect.top() + h * (0.05 + 0.11 * (t * 0.21).cos()),
    );
    let c1 = lerp_color(violet, sky, 0.5 + 0.5 * (t * 0.24 + 0.6).sin());
    soft_glow(painter, b1, w * 0.52, c1, 0.58 + 0.10 * (t * 0.41).sin(), rect, 30);

    let b2 = pos2(
        rect.left() + w * (0.06 + 0.10 * (t * 0.20 + 1.2).sin()),
        rect.top() + h * (0.44 + 0.18 * (t * 0.17 + 0.5).cos()),
    );
    let c2 = lerp_color(blue_c, magenta, 0.5 + 0.5 * (t * 0.20 + 2.2).sin());
    soft_glow(painter, b2, w * 0.44, c2, 0.40, rect, 30);

    let b3 = pos2(
        rect.left() + w * (0.78 + 0.12 * (t * 0.16 + 0.7).cos()),
        rect.top() + h * (0.98 + 0.05 * (t * 0.25).sin()),
    );
    let c3 = lerp_color(magenta, indigo, 0.5 + 0.5 * (t * 0.19 + 4.0).sin());
    soft_glow(painter, b3, w * 0.48, c3, 0.36, rect, 30);

    let b4 = pos2(
        rect.left() + w * (0.03 + 0.08 * (t * 0.22 + 2.4).sin()),
        rect.top() + h * (1.0 + 0.02 * (t * 0.19).cos()),
    );
    let c4 = lerp_color(sky, indigo, 0.5 + 0.5 * (t * 0.21 + 1.0).sin());
    soft_glow(painter, b4, w * 0.40, c4, 0.36, rect, 30);

    // Блуждающий мягкий блик
    let b5 = pos2(
        rect.left() + w * (0.52 + 0.24 * (t * 0.11).sin()),
        rect.top() + h * (0.34 + 0.20 * (t * 0.13 + 1.3).sin()),
    );
    let c5 = lerp_color(
        Color32::from_rgb(190, 200, 255),
        Color32::from_rgb(150, 230, 255),
        0.5 + 0.5 * (t * 0.18).sin(),
    );
    soft_glow(painter, b5, w * 0.18, c5, 0.12, rect, 22);

    // Мелкие мерцающие «искры»
    paint_particles(painter, rect, t);

    // Лёгкое затемнение к низу — для контраста журнала
    let mut shade = egui::Mesh::default();
    shade.colored_vertex(rect.left_top(), rgba(6, 6, 24, 0));
    shade.colored_vertex(rect.right_top(), rgba(6, 6, 24, 0));
    shade.colored_vertex(rect.left_bottom(), rgba(4, 6, 26, 64));
    shade.colored_vertex(rect.right_bottom(), rgba(4, 6, 26, 64));
    shade.add_triangle(0, 1, 2);
    shade.add_triangle(2, 1, 3);
    painter.add(egui::Shape::mesh(shade));
}

/// Мягкое круглое свечение: много полупрозрачных кругов от внешнего к центру.
fn soft_glow(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    color: Color32,
    strength: f32,
    clip: Rect,
    steps: usize,
) {
    if radius <= 1.0 || strength <= 0.0 {
        return;
    }
    let p = painter.with_clip_rect(clip);
    let k = strength * 3.0 / steps as f32 * 255.0;
    for i in (1..=steps).rev() {
        let tt = i as f32 / steps as f32;
        let a = k * (1.0 - tt).powi(2);
        if a < 0.6 {
            continue;
        }
        let c = rgba(color.r(), color.g(), color.b(), a.min(60.0) as u8);
        p.circle_filled(center, radius * tt, c);
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_ribbon(
    painter: &egui::Painter,
    rect: Rect,
    t: f32,
    phase: f32,
    col_a: Color32,
    col_b: Color32,
    base_y: f32,
    amp: f32,
    tilt: f32,
    radius: f32,
    strength: f32,
) {
    let segs = 14usize;
    for i in 0..segs {
        let u = i as f32 / (segs - 1) as f32;
        let drift = (t * 0.15 + phase).sin();
        let x = rect.left() + rect.width() * (-0.14 + 1.28 * u + 0.06 * drift);
        let wave = (u * 3.3 + phase + t * 0.125).sin()
            + 0.45 * (u * 6.8 - t * 0.075 + phase * 2.1).sin();
        let y = rect.top() + rect.height() * (base_y + tilt * (u - 0.5) + amp * wave);
        let r = rect.width()
            * radius
            * (0.70 + 0.30 * (u * 5.2 + t * 0.11 + phase).sin().abs());
        let col_t = 0.5 + 0.5 * (u * 2.2 - 0.6 + 0.35 * (t * 0.15 + phase).sin()).sin();
        let col = lerp_color(col_a, col_b, col_t);
        soft_glow(painter, pos2(x, y), r, col, strength, rect, 14);
    }
}

fn paint_particles(painter: &egui::Painter, rect: Rect, t: f32) {
    for i in 0..16 {
        let fi = i as f32;
        let fx = (fi * 0.618_034 + 0.045 * (t * 0.14 + fi * 1.3).sin()).rem_euclid(1.0);
        let fy = (fi * 0.754_878 + 0.055 * (t * 0.10 + fi * 1.9).cos()).rem_euclid(1.0);
        let r = 1.2 + (fi * 3.71).sin().abs() * 2.0;
        let tw = 0.5 + 0.5 * (t * 0.65 + fi * 2.1).sin();
        let a = (14.0 + 54.0 * tw * tw) as u8;
        painter.circle_filled(
            pos2(rect.left() + fx * rect.width(), rect.top() + fy * rect.height()),
            r,
            rgba(222, 226, 255, a),
        );
    }
}

// ---------------------------------------------------------------------------
//  «Жидкое стекло»: панели, кнопки, переключатели
// ---------------------------------------------------------------------------

/// Стеклянная панель с фиксированной высотой; содержимое рисуется ПОВЕРХ стекла.
fn glass_area<R>(
    ui: &mut egui::Ui,
    height: f32,
    radius: u8,
    margin: Margin,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, height), Sense::hover());
    paint_glass(ui.painter(), rect, radius);
    let inner = Rect::from_min_max(
        pos2(rect.left() + margin.left as f32, rect.top() + margin.top as f32),
        pos2(rect.right() - margin.right as f32, rect.bottom() - margin.bottom as f32),
    );
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::top_down(Align::Min)),
    );
    child.set_clip_rect(inner.intersect(ui.clip_rect()));
    add(&mut child)
}

fn paint_glass(painter: &egui::Painter, rect: Rect, radius: u8) {
    let cr = CornerRadius::same(radius);
    let rad = radius as f32;
    // Глубокая мягкая тень под панелью
    painter.add(
        Shadow {
            offset: [0, 12],
            blur: 30,
            spread: 0,
            color: Color32::from_black_alpha(82),
        }
        .as_shape(rect, cr),
    );
    // Полупрозрачная стеклянная основа
    painter.rect_filled(rect, cr, rgba(255, 255, 255, 12));
    // Объёмный градиентный блик строго по форме панели
    let inner = rect.shrink(0.5);
    gradient_round_rect(
        painter,
        inner,
        (rad - 0.5).max(0.0),
        rgba(255, 255, 255, 34),
        rgba(255, 255, 255, 8),
        rgba(255, 255, 255, 10),
        rgba(160, 190, 255, 0),
    );
    // Тонкая светлая окантовка
    painter.rect_stroke(
        rect,
        cr,
        Stroke::new(1.0, rgba(255, 255, 255, 58)),
        StrokeKind::Inside,
    );
    // Яркий блик по верхней кромке (слева ярче, справа растворяется)
    let hl = Rect::from_min_max(
        pos2(rect.left() + rad, rect.top() + 1.0),
        pos2(rect.right() - rad, rect.top() + 2.4),
    );
    if hl.width() > 8.0 {
        gradient_round_rect(
            painter,
            hl,
            0.7,
            rgba(255, 255, 255, 112),
            rgba(255, 255, 255, 8),
            rgba(255, 255, 255, 56),
            rgba(255, 255, 255, 0),
        );
    }
}

#[derive(Clone, Copy, PartialEq)]
enum BtnStyle {
    Primary,
    Glass,
}

#[derive(Clone, Copy, PartialEq)]
enum BtnIcon {
    None,
    Refresh,
    Download,
    Clipboard,
    Close,
    Folder,
    OpenExternal,
    Plus,
}

#[allow(clippy::too_many_arguments)]
fn pill_button(
    ui: &mut egui::Ui,
    text: &str,
    style: BtnStyle,
    enabled: bool,
    width: f32,
    height: f32,
    font_size: f32,
    bold: bool,
    icon: BtnIcon,
) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let id = ui.scope_id().with(("pill_btn", text, rect.min.x.to_bits(), rect.min.y.to_bits()));
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let resp = ui.interact(rect, id, sense);
    let hovered = enabled && resp.hovered();
    let pressed = enabled && resp.is_pointer_button_down_on();
    let rad = height / 2.0;
    let cr = CornerRadius::same(rad.round() as u8);
    let painter = ui.painter();
    let fg;

    if style == BtnStyle::Primary && enabled {
        // Сияние вокруг кнопки
        let glow_a = if hovered { 190 } else { 132 };
        painter.add(
            Shadow {
                offset: [0, 6],
                blur: if hovered { 30 } else { 24 },
                spread: 1,
                color: rgba(104, 104, 255, glow_a),
            }
            .as_shape(rect, cr),
        );
        // Градиент: сиренево-фиолетовый → синий
        let (tl, tr, bl, br) = if pressed {
            (
                Color32::from_rgb(112, 90, 232),
                Color32::from_rgb(86, 96, 236),
                Color32::from_rgb(88, 64, 208),
                Color32::from_rgb(52, 104, 224),
            )
        } else if hovered {
            (
                Color32::from_rgb(176, 144, 255),
                Color32::from_rgb(138, 128, 255),
                Color32::from_rgb(126, 96, 255),
                Color32::from_rgb(82, 158, 255),
            )
        } else {
            (
                Color32::from_rgb(160, 126, 255),
                Color32::from_rgb(124, 108, 255),
                Color32::from_rgb(110, 80, 250),
                Color32::from_rgb(66, 138, 255),
            )
        };
        gradient_round_rect(painter, rect, rad, tl, tr, bl, br);
        // Верхний глянцевый блик
        let gloss = Rect::from_min_max(
            pos2(rect.left() + rad * 0.55, rect.top() + 2.0),
            pos2(rect.right() - rad * 0.55, rect.top() + height * 0.47),
        );
        gradient_round_rect(
            painter,
            gloss,
            gloss.height() / 2.0,
            rgba(255, 255, 255, 92),
            rgba(255, 255, 255, 18),
            rgba(255, 255, 255, 10),
            rgba(255, 255, 255, 0),
        );
        painter.rect_stroke(
            rect,
            cr,
            Stroke::new(1.0, rgba(255, 255, 255, 118)),
            StrokeKind::Inside,
        );
        fg = Color32::WHITE;
    } else if !enabled {
        painter.rect_filled(rect, cr, rgba(255, 255, 255, 10));
        painter.rect_stroke(
            rect,
            cr,
            Stroke::new(1.0, rgba(255, 255, 255, 30)),
            StrokeKind::Inside,
        );
        fg = rgba(255, 255, 255, 100);
    } else {
        // Стеклянная кнопка
        if hovered && !pressed {
            painter.add(
                Shadow {
                    offset: [0, 3],
                    blur: 16,
                    spread: 0,
                    color: rgba(126, 132, 255, 88),
                }
                .as_shape(rect, cr),
            );
        }
        let (tl, tr, bl, br) = if pressed {
            (
                rgba(255, 255, 255, 20),
                rgba(255, 255, 255, 12),
                rgba(255, 255, 255, 16),
                rgba(255, 255, 255, 8),
            )
        } else if hovered {
            (
                rgba(255, 255, 255, 50),
                rgba(255, 255, 255, 24),
                rgba(255, 255, 255, 38),
                rgba(170, 195, 255, 16),
            )
        } else {
            (
                rgba(255, 255, 255, 32),
                rgba(255, 255, 255, 12),
                rgba(255, 255, 255, 22),
                rgba(160, 190, 255, 8),
            )
        };
        gradient_round_rect(painter, rect, rad, tl, tr, bl, br);
        painter.rect_stroke(
            rect,
            cr,
            Stroke::new(1.0, rgba(255, 255, 255, if hovered { 112 } else { 62 })),
            StrokeKind::Inside,
        );
        let gloss = Rect::from_min_max(
            pos2(rect.left() + rad * 0.6, rect.top() + 1.3),
            pos2(rect.right() - rad * 0.6, rect.top() + height * 0.44),
        );
        gradient_round_rect(
            painter,
            gloss,
            (gloss.height() / 2.0).max(0.5),
            rgba(255, 255, 255, if hovered { 74 } else { 48 }),
            rgba(255, 255, 255, 6),
            rgba(255, 255, 255, 20),
            rgba(255, 255, 255, 0),
        );
        fg = Color32::WHITE;
    }

    // Содержимое: [иконка] + текст
    let font = if bold {
        font_bold(font_size)
    } else {
        font_regular(font_size)
    };
    let galley = painter.layout_no_wrap(text.to_owned(), font, fg);
    let has_icon = icon != BtnIcon::None;
    let icon_w = if has_icon { 17.0 } else { 0.0 };
    let gap = if has_icon { 7.0 } else { 0.0 };
    let total = icon_w + gap + galley.size().x;
    let start_x = rect.center().x - total / 2.0;
    if has_icon {
        draw_btn_icon(painter, icon, pos2(start_x + 8.5, rect.center().y), fg);
    }
    let pos = pos2(
        start_x + icon_w + gap,
        rect.center().y - galley.size().y / 2.0,
    );
    painter.galley(pos.round(), galley, fg);

    if enabled {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    }
}

#[allow(clippy::too_many_arguments)]
fn accent_button(
    ui: &mut egui::Ui,
    text: &str,
    enabled: bool,
    width: f32,
    height: f32,
    font_size: f32,
    icon: BtnIcon,
) -> egui::Response {
    pill_button(ui, text, BtnStyle::Primary, enabled, width, height, font_size, true, icon)
}

#[allow(clippy::too_many_arguments)]
fn glass_button(
    ui: &mut egui::Ui,
    text: &str,
    enabled: bool,
    width: f32,
    height: f32,
    font_size: f32,
    icon: BtnIcon,
) -> egui::Response {
    pill_button(ui, text, BtnStyle::Glass, enabled, width, height, font_size, false, icon)
}

/// Стеклянная кнопка-пилюля с иконкой обновления и автоматической шириной.
fn refresh_button(ui: &mut egui::Ui, text: &str, enabled: bool) -> egui::Response {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font_regular(13.0), Color32::WHITE);
    let width = 15.0 + 17.0 + 7.0 + galley.size().x + 15.0;
    pill_button(
        ui,
        text,
        BtnStyle::Glass,
        enabled,
        width,
        34.0,
        13.0,
        false,
        BtnIcon::Refresh,
    )
}

/// Стеклянный переключатель-«чип» с круглым индикатором.
fn toggle_chip(
    ui: &mut egui::Ui,
    text: &str,
    on: &mut bool,
    enabled: bool,
    time: f32,
) -> egui::Response {
    let h = 30.0;
    let dot = 16.0;
    let pad_l = 10.0;
    let gap = 7.0;
    let pad_r = 13.0;
    let measure = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font_regular(13.5), Color32::WHITE);
    let w = pad_l + dot + gap + measure.size().x + pad_r;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    let id = ui.scope_id().with(("chip", text, rect.min.x.to_bits(), rect.min.y.to_bits()));
    let resp = ui.interact(rect, id, if enabled { Sense::click() } else { Sense::hover() });
    if enabled && resp.clicked() {
        *on = !*on;
    }
    let hovered = enabled && resp.hovered();
    let pressed = enabled && resp.is_pointer_button_down_on();
    let active = *on && enabled;
    let rad = h / 2.0;
    let cr = CornerRadius::same(rad.round() as u8);
    let p = ui.painter();

    if active {
        let glow_a = if hovered { 150 } else { 112 } + (8.0 * (time * 2.0).sin()) as u8;
        p.add(
            Shadow {
                offset: [0, 3],
                blur: 16,
                spread: 0,
                color: rgba(114, 112, 255, glow_a),
            }
            .as_shape(rect, cr),
        );
        let (tl, tr, bl, br) = if pressed {
            (
                Color32::from_rgb(110, 88, 228),
                Color32::from_rgb(86, 94, 230),
                Color32::from_rgb(88, 64, 210),
                Color32::from_rgb(54, 106, 226),
            )
        } else if hovered {
            (
                Color32::from_rgb(156, 124, 255),
                Color32::from_rgb(122, 108, 255),
                Color32::from_rgb(114, 84, 252),
                Color32::from_rgb(70, 144, 255),
            )
        } else {
            (
                Color32::from_rgb(142, 110, 252),
                Color32::from_rgb(108, 96, 246),
                Color32::from_rgb(100, 72, 238),
                Color32::from_rgb(60, 128, 250),
            )
        };
        gradient_round_rect(p, rect, rad, tl, tr, bl, br);
        let gloss = Rect::from_min_max(
            pos2(rect.left() + 7.0, rect.top() + 1.5),
            pos2(rect.right() - 7.0, rect.top() + h * 0.46),
        );
        gradient_round_rect(
            p,
            gloss,
            gloss.height() / 2.0,
            rgba(255, 255, 255, 88),
            rgba(255, 255, 255, 16),
            rgba(255, 255, 255, 10),
            rgba(255, 255, 255, 0),
        );
        p.rect_stroke(
            rect,
            cr,
            Stroke::new(1.0, rgba(255, 255, 255, 132)),
            StrokeKind::Inside,
        );
    } else if !enabled {
        p.rect_filled(rect, cr, rgba(255, 255, 255, 7));
        p.rect_stroke(
            rect,
            cr,
            Stroke::new(1.0, rgba(255, 255, 255, 28)),
            StrokeKind::Inside,
        );
    } else {
        let (tl, tr, bl, br) = if pressed {
            (
                rgba(255, 255, 255, 18),
                rgba(255, 255, 255, 10),
                rgba(255, 255, 255, 14),
                rgba(255, 255, 255, 8),
            )
        } else if hovered {
            (
                rgba(255, 255, 255, 46),
                rgba(255, 255, 255, 22),
                rgba(255, 255, 255, 34),
                rgba(170, 195, 255, 14),
            )
        } else {
            (
                rgba(255, 255, 255, 26),
                rgba(255, 255, 255, 10),
                rgba(255, 255, 255, 18),
                rgba(160, 190, 255, 6),
            )
        };
        gradient_round_rect(p, rect, rad, tl, tr, bl, br);
        p.rect_stroke(
            rect,
            cr,
            Stroke::new(1.0, rgba(255, 255, 255, if hovered { 104 } else { 54 })),
            StrokeKind::Inside,
        );
        let gloss = Rect::from_min_max(
            pos2(rect.left() + 8.0, rect.top() + 1.3),
            pos2(rect.right() - 8.0, rect.top() + h * 0.42),
        );
        gradient_round_rect(
            p,
            gloss,
            (gloss.height() / 2.0).max(0.5),
            rgba(255, 255, 255, if hovered { 60 } else { 38 }),
            rgba(255, 255, 255, 4),
            rgba(255, 255, 255, 16),
            rgba(255, 255, 255, 0),
        );
    }

    // Круглый индикатор
    let c = pos2(rect.left() + pad_l + dot / 2.0, rect.center().y);
    let ring = if enabled {
        rgba(255, 255, 255, 185)
    } else {
        rgba(255, 255, 255, 70)
    };
    p.circle_stroke(c, dot / 2.0 - 0.7, Stroke::new(1.4, ring));
    if active {
        p.circle_filled(c, dot / 2.0 - 2.5, Color32::WHITE);
    }

    // Текст
    let text_col = if !enabled {
        rgba(255, 255, 255, 95)
    } else {
        Color32::from_rgb(246, 243, 255)
    };
    let galley = p.layout_no_wrap(text.to_owned(), font_regular(13.5), text_col);
    let tx = rect.left() + pad_l + dot + gap;
    let ty = rect.center().y - galley.size().y / 2.0;
    p.galley(pos2(tx, ty).round(), galley, text_col);

    if enabled {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    }
}

fn draw_btn_icon(painter: &egui::Painter, icon: BtnIcon, c: Pos2, color: Color32) {
    let s = Stroke::new(1.7, color);
    match icon {
        BtnIcon::None => {}
        BtnIcon::Refresh => draw_refresh_icon(painter, c, 5.6, color),
        BtnIcon::Download => {
            painter.line_segment([pos2(c.x, c.y - 6.6), pos2(c.x, c.y + 2.6)], s);
            painter.add(egui::Shape::line(
                vec![
                    pos2(c.x - 3.9, c.y - 1.3),
                    pos2(c.x, c.y + 2.7),
                    pos2(c.x + 3.9, c.y - 1.3),
                ],
                s,
            ));
            painter.add(egui::Shape::line(
                vec![
                    pos2(c.x - 6.3, c.y + 4.2),
                    pos2(c.x - 6.3, c.y + 6.2),
                    pos2(c.x + 6.3, c.y + 6.2),
                    pos2(c.x + 6.3, c.y + 4.2),
                ],
                s,
            ));
        }
        BtnIcon::Clipboard => {
            let body = Rect::from_min_max(pos2(c.x - 5.0, c.y - 4.6), pos2(c.x + 5.0, c.y + 6.8));
            painter.rect_stroke(body, CornerRadius::same(2), s, StrokeKind::Middle);
            let clip = Rect::from_min_max(pos2(c.x - 2.6, c.y - 7.0), pos2(c.x + 2.6, c.y - 3.4));
            painter.rect_filled(clip, CornerRadius::same(1), color);
        }
        BtnIcon::Close => {
            painter.line_segment([pos2(c.x - 4.6, c.y - 4.6), pos2(c.x + 4.6, c.y + 4.6)], s);
            painter.line_segment([pos2(c.x + 4.6, c.y - 4.6), pos2(c.x - 4.6, c.y + 4.6)], s);
        }
        BtnIcon::Folder => {
            let pts = vec![
                pos2(c.x - 6.8, c.y - 3.8),
                pos2(c.x - 2.2, c.y - 3.8),
                pos2(c.x - 0.4, c.y - 1.8),
                pos2(c.x + 6.8, c.y - 1.8),
                pos2(c.x + 6.8, c.y + 5.4),
                pos2(c.x - 6.8, c.y + 5.4),
            ];
            painter.add(egui::Shape::closed_line(pts, s));
        }
        BtnIcon::OpenExternal => {
            painter.add(egui::Shape::line(
                vec![
                    pos2(c.x + 0.6, c.y - 5.4),
                    pos2(c.x - 5.4, c.y - 5.4),
                    pos2(c.x - 5.4, c.y + 5.6),
                    pos2(c.x + 5.4, c.y + 5.6),
                    pos2(c.x + 5.4, c.y - 0.6),
                ],
                s,
            ));
            painter.line_segment([pos2(c.x - 1.6, c.y + 1.8), pos2(c.x + 5.6, c.y - 5.4)], s);
            painter.add(egui::Shape::line(
                vec![
                    pos2(c.x + 0.8, c.y - 5.4),
                    pos2(c.x + 5.6, c.y - 5.4),
                    pos2(c.x + 5.6, c.y - 0.6),
                ],
                s,
            ));
        }
        BtnIcon::Plus => {
            painter.line_segment([pos2(c.x - 5.2, c.y), pos2(c.x + 5.2, c.y)], s);
            painter.line_segment([pos2(c.x, c.y - 5.2), pos2(c.x, c.y + 5.2)], s);
        }
    }
}

/// Строка очереди для отрисовки (снимок данных элемента + живой прогресс).
struct QueueRow {
    id: u64,
    title: String,
    url: String,
    qlabel: &'static str,
    status: QueueStatus,
    percent: f64,
    message: String,
    output: String,
    running: bool,
    cancelled_now: bool,
}

/// Круговой индикатор состояния элемента очереди.
fn paint_queue_indicator(
    ui: &mut egui::Ui,
    status: QueueStatus,
    percent: f32,
    cancelled_now: bool,
    time: f32,
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
    let p = ui.painter_at(rect);
    let c = rect.center();
    match status {
        QueueStatus::Pending => {
            let col = rgba(222, 216, 250, 165);
            p.circle_stroke(c, 5.6, Stroke::new(1.6, col));
            p.circle_filled(c, 1.9, col);
        }
        QueueStatus::Running => {
            let col = if cancelled_now {
                STATUS_WARN
            } else {
                Color32::from_rgb(160, 186, 255)
            };
            let glow = if cancelled_now {
                0.0
            } else {
                0.5 + 0.5 * (time * 4.2).sin()
            };
            p.add(
                Shadow {
                    offset: [0, 0],
                    blur: 8,
                    spread: 0,
                    color: rgba(col.r(), col.g(), col.b(), (110.0 + 80.0 * glow) as u8),
                }
                .as_shape(
                    Rect::from_center_size(c, Vec2::splat(12.0)),
                    CornerRadius::same(6),
                ),
            );
            p.circle_stroke(c, 6.0, Stroke::new(2.0, rgba(255, 255, 255, 46)));
            let start = -std::f32::consts::FRAC_PI_2;
            let frac = if cancelled_now {
                0.25
            } else {
                (percent / 100.0).clamp(0.0, 1.0)
            };
            if frac > 0.02 {
                let n = ((frac * 28.0).ceil() as usize).max(2);
                let pts: Vec<Pos2> = (0..=n)
                    .map(|i| {
                        let a = start + std::f32::consts::TAU * frac * i as f32 / n as f32;
                        pos2(c.x + 6.0 * a.cos(), c.y + 6.0 * a.sin())
                    })
                    .collect();
                p.add(egui::Shape::line(pts, Stroke::new(2.0, col)));
            }
            p.circle_filled(c, 2.2, col);
        }
        QueueStatus::Done => {
            p.circle_filled(c, 7.0, Color32::from_rgb(62, 196, 128));
            let s = Stroke::new(1.7, Color32::WHITE);
            p.add(egui::Shape::line(
                vec![
                    pos2(c.x - 3.2, c.y + 0.2),
                    pos2(c.x - 0.8, c.y + 2.6),
                    pos2(c.x + 3.4, c.y - 1.8),
                ],
                s,
            ));
        }
        QueueStatus::Error => {
            p.circle_filled(c, 7.0, Color32::from_rgb(226, 74, 96));
            let s = Stroke::new(1.7, Color32::WHITE);
            p.line_segment([pos2(c.x, c.y - 3.4), pos2(c.x, c.y + 0.5)], s);
            p.circle_filled(pos2(c.x, c.y + 3.0), 1.0, Color32::WHITE);
        }
        QueueStatus::Cancelled => {
            let col = Color32::from_rgb(238, 180, 90);
            p.circle_stroke(c, 6.2, Stroke::new(1.6, col));
            p.line_segment([pos2(c.x - 3.0, c.y), pos2(c.x + 3.0, c.y)], Stroke::new(1.7, col));
        }
    }
}

/// Маленькая круглая кнопка «×» для удаления элемента из очереди.
fn mini_close_button(ui: &mut egui::Ui, size: f32) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let id = ui.scope_id().with(("queue_rm", rect.min.x.to_bits(), rect.min.y.to_bits()));
    let resp = ui.interact(rect, id, Sense::click());
    let hovered = resp.hovered();
    let p = ui.painter_at(rect);
    let c = rect.center();
    if hovered {
        p.circle_filled(c, size * 0.5, Color32::from_rgb(150, 52, 76));
        p.circle_stroke(
            c,
            size * 0.5 - 0.5,
            Stroke::new(1.0, rgba(255, 190, 200, 170)),
        );
    }
    let col = if hovered {
        Color32::from_rgb(255, 205, 212)
    } else {
        rgba(226, 220, 248, 170)
    };
    let d = size * 0.19;
    let s = Stroke::new(1.6, col);
    p.line_segment([pos2(c.x - d, c.y - d), pos2(c.x + d, c.y + d)], s);
    p.line_segment([pos2(c.x + d, c.y - d), pos2(c.x - d, c.y + d)], s);
    resp.on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text("Убрать из очереди")
}

fn paint_status_dot(ui: &mut egui::Ui, color: Color32, pulse: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
    let p = ui.painter_at(rect);
    let c = rect.center();
    let r = 3.1 + 0.6 * pulse;
    let glow_a = (150.0 + 80.0 * pulse) as u8;
    p.add(
        Shadow {
            offset: [0, 0],
            blur: 9,
            spread: 0,
            color: rgba(color.r(), color.g(), color.b(), glow_a),
        }
        .as_shape(Rect::from_center_size(c, Vec2::splat(r * 2.0)), CornerRadius::same(4)),
    );
    p.circle_filled(c, r, color);
    p.circle_filled(
        pos2(c.x - r * 0.28, c.y - r * 0.3),
        r * 0.32,
        rgba(255, 255, 255, 130),
    );
}

fn field_label(ui: &mut egui::Ui, text: &str, width: f32) {
    ui.allocate_ui_with_layout(Vec2::new(width, 30.0), Layout::left_to_right(Align::Center), |ui| {
        ui.add(Label::new(RichText::new(text).font(font_regular(14.0)).color(MUTED)));
    });
}

fn draw_refresh_icon(painter: &egui::Painter, c: Pos2, r: f32, color: Color32) {
    let stroke = Stroke::new(1.7, color);
    let start = -0.45f32;
    let sweep = 4.75f32;
    let n = 22usize;
    let pts: Vec<Pos2> = (0..=n)
        .map(|i| {
            let a = start + sweep * i as f32 / n as f32;
            pos2(c.x + r * a.cos(), c.y + r * a.sin())
        })
        .collect();
    let end_a = start + sweep;
    let end = pos2(c.x + r * end_a.cos(), c.y + r * end_a.sin());
    let ux = -end_a.sin();
    let uy = end_a.cos();
    let px = -uy;
    let py = ux;
    let tip = pos2(end.x + ux * 2.6, end.y + uy * 2.6);
    let b1 = pos2(end.x - ux * 4.2 + px * 4.0, end.y - uy * 4.2 + py * 4.0);
    let b2 = pos2(end.x - ux * 4.2 - px * 4.0, end.y - uy * 4.2 - py * 4.0);
    painter.add(egui::Shape::line(pts, stroke));
    painter.add(egui::Shape::convex_polygon(vec![tip, b1, b2], color, Stroke::NONE));
}

fn paint_search_icon(ui: &mut egui::Ui, size: f32, bright: bool) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let p = ui.painter_at(rect);
    let c = pos2(rect.left() + size * 0.42, rect.center().y - size * 0.06);
    let col = if bright {
        rgba(222, 216, 250, 230)
    } else {
        rgba(222, 216, 250, 130)
    };
    p.circle_stroke(c, size * 0.28, Stroke::new(1.6, col));
    p.line_segment(
        [
            pos2(c.x + size * 0.21, c.y + size * 0.21),
            pos2(rect.left() + size * 0.88, rect.center().y + size * 0.36),
        ],
        Stroke::new(1.8, col),
    );
}

fn paint_logo(ui: &mut egui::Ui, tex: &egui::TextureHandle, size: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let painter = ui.painter();
    // Мягкое цветное свечение позади иконки
    let core = rect.shrink(size * 0.06);
    painter.add(
        Shadow {
            offset: [0, 4],
            blur: 22,
            spread: 2,
            color: rgba(104, 116, 255, 140),
        }
        .as_shape(core, CornerRadius::same((size * 0.30).round() as u8)),
    );
    painter.image(
        tex.id(),
        rect,
        Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0)),
        Color32::WHITE,
    );
}

fn paint_progress(ui: &mut egui::Ui, fraction: f32, marquee: bool, time: f32) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 14.0), Sense::hover());
    let p = ui.painter();
    let cr = CornerRadius::same(7);
    p.rect_filled(rect, cr, rgba(255, 255, 255, 16));
    p.rect_stroke(
        rect,
        cr,
        Stroke::new(1.0, rgba(255, 255, 255, 42)),
        StrokeKind::Inside,
    );

    let draw_fill = |r: Rect| {
        if r.width() <= 1.0 {
            return;
        }
        let rad = r.height() / 2.0;
        let c = CornerRadius::same(rad.round() as u8);
        p.add(
            Shadow {
                offset: [0, 0],
                blur: 16,
                spread: 1,
                color: rgba(106, 124, 255, 170),
            }
            .as_shape(r, c),
        );
        // Переливающийся градиент: сирень → лазурь
        gradient_round_rect(
            p,
            r,
            rad,
            Color32::from_rgb(172, 134, 255),
            Color32::from_rgb(74, 194, 255),
            Color32::from_rgb(126, 88, 250),
            Color32::from_rgb(56, 152, 255),
        );
        // Верхняя «жидкая» полоска блика
        let gloss = Rect::from_min_max(
            pos2(r.left() + 2.5, r.top() + 1.2),
            pos2(r.right() - 2.5, r.top() + r.height() * 0.52),
        );
        if gloss.width() > 3.0 {
            gradient_round_rect(
                p,
                gloss,
                gloss.height() / 2.0,
                rgba(255, 255, 255, 100),
                rgba(255, 255, 255, 44),
                rgba(255, 255, 255, 18),
                rgba(255, 255, 255, 0),
            );
        }
    };

    if marquee {
        let seg_w = rect.width() * 0.30;
        let phase = ((time * 0.5) % 1.0) as f32;
        let x = rect.left() + phase * (rect.width() + seg_w) - seg_w;
        let x0 = x.max(rect.left() + 1.5);
        let x1 = (x + seg_w).min(rect.right() - 1.5);
        if x1 > x0 + 2.0 {
            let inner = Rect::from_min_max(pos2(x0, rect.top() + 1.5), pos2(x1, rect.bottom() - 1.5));
            draw_fill(inner);
        }
    } else if fraction > 0.0 {
        let w = ((rect.width() - 3.0) * fraction.clamp(0.0, 1.0)).max(12.0);
        let inner = Rect::from_min_size(
            pos2(rect.left() + 1.5, rect.top() + 1.5),
            Vec2::new(w, rect.height() - 3.0),
        );
        draw_fill(inner);
    }
}

fn save_color_image(path: &str, img: &egui::ColorImage) -> bool {
    let [w, h] = img.resolution();
    let mut buf = Vec::with_capacity(w * h * 4);
    for p in img.pixels() {
        buf.extend_from_slice(&[p.r(), p.g(), p.b(), p.a()]);
    }
    match image::RgbaImage::from_raw(w as u32, h as u32, buf) {
        Some(rgba) => rgba.save(path).is_ok(),
        None => false,
    }
}

fn make_thumb_texture(ctx: &egui::Context, data: &[u8]) -> Option<egui::TextureHandle> {
    let img = image::load_from_memory(data).ok()?;
    let small = img.resize_exact(356, 200, image::imageops::FilterType::Triangle).to_rgba8();
    let size = [small.width() as usize, small.height() as usize];
    let color = egui::ColorImage::from_rgba_unmultiplied(size, small.as_raw());
    Some(ctx.load_texture("thumb", color, egui::TextureOptions::LINEAR))
}

// ---------------------------------------------------------------------------
//  Иконка приложения в стиле Liquid Glass
// ---------------------------------------------------------------------------

fn mix3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    let t = t.clamp(0.0, 1.0);
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

fn add_light(col: &mut [f32; 3], light: [f32; 3], w: f32) {
    let w = w.clamp(0.0, 1.0);
    for i in 0..3 {
        col[i] = (col[i] + light[i] * w).min(255.0);
    }
}

/// Рисует иконку «жидкое стекло»: переливающийся сквиркл с бликами и символом «play».
/// Возвращает RGBA (непредумноженный альфа), размер size×size.
fn render_logo_rgba(size: usize) -> Vec<u8> {
    let s = size as f32;
    let mut out = vec![0u8; size * size * 4];
    let sub = 4usize;
    let c0 = s * 0.5;
    let half = s * 0.448;
    let corner = s * 0.300;

    // Треугольник «play» со скруглёнными углами.
    // Скруглённый треугольник = сумма внутреннего треугольника (стороны сдвинуты
    // внутрь на радиус) и круга радиуса tri_r — так углы получаются дугами без «шишек».
    let tri = [
        (s * 0.390, s * 0.292),
        (s * 0.390, s * 0.708),
        (s * 0.726, s * 0.500),
    ];
    let tri_r = s * 0.036;
    let centroid = (
        (tri[0].0 + tri[1].0 + tri[2].0) / 3.0,
        (tri[0].1 + tri[1].1 + tri[2].1) / 3.0,
    );
    let inward_normal = |p: (f32, f32), q: (f32, f32)| -> (f32, f32) {
        let ex = q.0 - p.0;
        let ey = q.1 - p.1;
        let len = (ex * ex + ey * ey).sqrt();
        let mut n = (-ey / len, ex / len);
        let mx = (p.0 + q.0) * 0.5;
        let my = (p.1 + q.1) * 0.5;
        if n.0 * (centroid.0 - mx) + n.1 * (centroid.1 - my) < 0.0 {
            n = (-n.0, -n.1);
        }
        n
    };
    let mut inner = [(0.0f32, 0.0f32); 3];
    for i in 0..3 {
        let p_prev = tri[(i + 2) % 3];
        let p_cur = tri[i];
        let p_next = tri[(i + 1) % 3];
        let n1 = inward_normal(p_prev, p_cur);
        let n2 = inward_normal(p_cur, p_next);
        let c1 = n1.0 * p_cur.0 + n1.1 * p_cur.1 + tri_r;
        let c2 = n2.0 * p_cur.0 + n2.1 * p_cur.1 + tri_r;
        let det = n1.0 * n2.1 - n1.1 * n2.0;
        if det.abs() < 1e-6 {
            inner[i] = p_cur;
        } else {
            inner[i] = ((c1 * n2.1 - c2 * n1.1) / det, (n1.0 * c2 - n2.0 * c1) / det);
        }
    }
    let dist_to_segment = |p: (f32, f32), v0: (f32, f32), v1: (f32, f32)| -> f32 {
        let abx = v1.0 - v0.0;
        let aby = v1.1 - v0.1;
        let t = (((p.0 - v0.0) * abx + (p.1 - v0.1) * aby) / (abx * abx + aby * aby)).clamp(0.0, 1.0);
        let cx = v0.0 + abx * t;
        let cy = v0.1 + aby * t;
        ((p.0 - cx).powi(2) + (p.1 - cy).powi(2)).sqrt()
    };
    let inside_tri = |px: f32, py: f32| -> bool {
        let side = |p1: (f32, f32), p2: (f32, f32), p3: (f32, f32)| {
            (p1.0 - p3.0) * (p2.1 - p3.1) - (p2.0 - p3.0) * (p1.1 - p3.1)
        };
        let p = (px, py);
        let d1 = side(p, inner[0], inner[1]);
        let d2 = side(p, inner[1], inner[2]);
        let d3 = side(p, inner[2], inner[0]);
        let has_neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
        let has_pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
        if !(has_neg && has_pos) {
            return true;
        }
        let d = dist_to_segment(p, inner[0], inner[1])
            .min(dist_to_segment(p, inner[1], inner[2]))
            .min(dist_to_segment(p, inner[2], inner[0]));
        d <= tri_r
    };

    // Палитра стекла
    let violet = [140.0f32, 100.0, 255.0];
    let blue = [56.0, 140.0, 255.0];
    let pink = [196.0, 86.0, 255.0];
    let cyan = [70.0, 196.0, 255.0];
    let white = [255.0f32, 255.0, 255.0];

    for y in 0..size {
        for x in 0..size {
            let mut r_sum = 0.0f32;
            let mut g_sum = 0.0f32;
            let mut b_sum = 0.0f32;
            let mut a_sum = 0.0f32;
            for sy in 0..sub {
                for sx in 0..sub {
                    let px = x as f32 + (sx as f32 + 0.5) / sub as f32;
                    let py = y as f32 + (sy as f32 + 0.5) / sub as f32;

                    // SDF скруглённого квадрата
                    let qx = (px - c0).abs() - (half - corner);
                    let qy = (py - c0).abs() - (half - corner);
                    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
                    let dist = outside + qx.max(qy).min(0.0) - corner;
                    if dist > 0.8 {
                        continue;
                    }
                    let cov = ((0.8 - dist) / 1.6).clamp(0.0, 1.0);

                    let u = (px / s).clamp(0.0, 1.0);
                    let v = (py / s).clamp(0.0, 1.0);

                    // Диагональный градиент: сиренево-фиолетовый → синий, с розовым и голубым по углам
                    let mut col = mix3(violet, blue, u * 0.55 + v * 0.45);
                    col = mix3(col, pink, (1.0 - v) * u * 0.55);
                    col = mix3(col, cyan, v * (1.0 - u) * 0.45);

                    // «Жидкие» блики внутри стекла
                    let blob = |cx: f32, cy: f32, rad: f32| -> f32 {
                        let d = (((px - cx * s).powi(2) + (py - cy * s).powi(2)).sqrt()) / (rad * s);
                        (1.0 - d).clamp(0.0, 1.0).powf(2.0)
                    };
                    add_light(&mut col, white, blob(0.26, 0.19, 0.44) * 0.50);
                    add_light(&mut col, white, blob(0.75, 0.81, 0.34) * 0.14);
                    add_light(&mut col, [86.0, 214.0, 255.0], blob(0.15, 0.87, 0.48) * 0.42);
                    add_light(&mut col, [216.0, 112.0, 255.0], blob(0.87, 0.60, 0.44) * 0.36);
                    add_light(&mut col, white, blob(0.72, 0.14, 0.17) * 0.32);

                    // Светящийся ободок по кромке (ярче сверху-слева)
                    let edge = (-dist).max(0.0);
                    let rim = (1.0 - edge / (s * 0.030)).clamp(0.0, 1.0);
                    if rim > 0.0 {
                        let dir = (((c0 - px) + (c0 - py)) / (s * 1.414)).clamp(-1.0, 1.0);
                        let rim_a = rim * (0.34 + 0.48 * (dir * 0.5 + 0.5));
                        add_light(&mut col, white, rim_a);
                    }
                    // Внутренняя тень снизу-справа — объём
                    let dir_br = (((px - c0) + (py - c0)) / (s * 1.414)).clamp(0.0, 1.0);
                    let shade = (1.0 - edge / (s * 0.105)).clamp(0.0, 1.0) * dir_br * 0.30;
                    col[0] *= 1.0 - shade;
                    col[1] *= 1.0 - shade;
                    col[2] *= 1.0 - shade;

                    // Символ «play» с мягкой тенью и лёгким градиентом
                    let glyph = inside_tri(px, py);
                    let shadow = inside_tri(px - s * 0.012, py - s * 0.020);
                    let mut pr = col[0];
                    let mut pg = col[1];
                    let mut pb = col[2];
                    if shadow && !glyph {
                        pr *= 0.76;
                        pg *= 0.76;
                        pb *= 0.84;
                    }
                    if glyph {
                        let gt = ((py - tri[0].1) / (tri[1].1 - tri[0].1)).clamp(0.0, 1.0);
                        pr = 246.0 + 9.0 * gt;
                        pg = 242.0 + 13.0 * gt;
                        pb = 255.0;
                    }

                    r_sum += pr * cov;
                    g_sum += pg * cov;
                    b_sum += pb * cov;
                    a_sum += cov;
                }
            }
            let cov = a_sum / (sub * sub) as f32;
            if cov > 0.0 {
                let i = (y * size + x) * 4;
                out[i] = (r_sum / a_sum).clamp(0.0, 255.0) as u8;
                out[i + 1] = (g_sum / a_sum).clamp(0.0, 255.0) as u8;
                out[i + 2] = (b_sum / a_sum).clamp(0.0, 255.0) as u8;
                out[i + 3] = (cov * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

fn make_icon() -> egui::IconData {
    let size = 128usize;
    egui::IconData {
        rgba: render_logo_rgba(size),
        width: size as u32,
        height: size as u32,
    }
}

// ---------------------------------------------------------------------------
//  Шрифты и стиль
// ---------------------------------------------------------------------------

fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let windir = std::env::var_os("WINDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let dir = windir.join("Fonts");

    if let Ok(bytes) = std::fs::read(dir.join("segoeui.ttf")) {
        fonts
            .font_data
            .insert("segoe".into(), Arc::new(egui::FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "segoe".into());
    }

    let mut bold_family: Vec<String> = Vec::new();
    if let Ok(bytes) = std::fs::read(dir.join("segoeuib.ttf")) {
        fonts
            .font_data
            .insert("segoe-bold".into(), Arc::new(egui::FontData::from_owned(bytes)));
        bold_family.push("segoe-bold".into());
    } else if let Some(list) = fonts.families.get(&FontFamily::Proportional) {
        bold_family = list.clone();
    }
    fonts.families.insert(FontFamily::Name("bold".into()), bold_family);

    if let Ok(bytes) = std::fs::read(dir.join("consola.ttf")) {
        fonts
            .font_data
            .insert("consolas".into(), Arc::new(egui::FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .insert(0, "consolas".into());
    }

    ctx.set_fonts(fonts);
}

fn setup_style(ctx: &egui::Context) {
    ctx.set_theme(egui::ThemePreference::Dark);

    let mut style = (*ctx.style_of(egui::Theme::Dark)).clone();
    style.text_styles = [
        (egui::TextStyle::Heading, font_bold(24.0)),
        (egui::TextStyle::Body, font_regular(15.0)),
        (egui::TextStyle::Button, font_regular(15.0)),
        (egui::TextStyle::Small, font_regular(12.5)),
        (egui::TextStyle::Monospace, font_mono(12.3)),
    ]
    .into_iter()
    .collect();
    style.spacing.item_spacing = Vec2::new(8.0, 0.0);
    style.spacing.button_padding = Vec2::new(12.0, 6.0);
    style.spacing.interact_size = Vec2::new(40.0, 30.0);
    style.spacing.combo_width = 286.0;
    style.spacing.menu_margin = Margin::same(6);
    style.spacing.window_margin = Margin::same(18);

    let mut v = egui::Visuals::dark();
    v.panel_fill = Color32::from_rgb(13, 11, 40);
    v.window_fill = rgba(28, 22, 68, 250);
    v.extreme_bg_color = rgba(255, 255, 255, 12);
    v.faint_bg_color = rgba(255, 255, 255, 8);
    v.override_text_color = Some(TEXT);
    v.hyperlink_color = MUTED;
    v.selection.bg_fill = rgba(120, 96, 255, 130);
    v.selection.stroke = Stroke::new(1.0, Color32::from_rgb(206, 190, 255));
    v.window_corner_radius = CornerRadius::same(18);
    v.window_stroke = Stroke::new(1.0, rgba(255, 255, 255, 66));
    v.window_shadow = Shadow {
        offset: [0, 10],
        blur: 32,
        spread: 0,
        color: Color32::from_black_alpha(120),
    };
    v.menu_corner_radius = CornerRadius::same(11);

    let r = CornerRadius::same(10);
    let w = &mut v.widgets;
    w.noninteractive.corner_radius = r;
    w.inactive.corner_radius = r;
    w.hovered.corner_radius = r;
    w.active.corner_radius = r;
    w.open.corner_radius = r;

    w.noninteractive.bg_fill = rgba(255, 255, 255, 12);
    w.noninteractive.weak_bg_fill = rgba(255, 255, 255, 12);
    w.noninteractive.bg_stroke = Stroke::new(1.0, rgba(255, 255, 255, 42));
    w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);

    w.inactive.bg_fill = rgba(255, 255, 255, 18);
    w.inactive.weak_bg_fill = rgba(255, 255, 255, 18);
    w.inactive.bg_stroke = Stroke::new(1.0, rgba(255, 255, 255, 62));
    w.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    w.inactive.expansion = 0.0;

    w.hovered.bg_fill = rgba(255, 255, 255, 36);
    w.hovered.weak_bg_fill = rgba(255, 255, 255, 36);
    w.hovered.bg_stroke = Stroke::new(1.0, rgba(255, 255, 255, 120));
    w.hovered.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    w.hovered.expansion = 0.0;

    w.active.bg_fill = rgba(255, 255, 255, 14);
    w.active.weak_bg_fill = rgba(255, 255, 255, 14);
    w.active.bg_stroke = Stroke::new(1.0, rgba(255, 255, 255, 130));
    w.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    w.active.expansion = 0.0;

    w.open.bg_fill = rgba(255, 255, 255, 34);
    w.open.weak_bg_fill = rgba(255, 255, 255, 34);
    w.open.bg_stroke = Stroke::new(1.0, rgba(255, 255, 255, 110));
    w.open.fg_stroke = Stroke::new(1.0, Color32::WHITE);

    style.visuals = v.clone();
    ctx.set_visuals_of(egui::Theme::Dark, v.clone());
    ctx.set_visuals_of(egui::Theme::Light, v);
    ctx.set_style_of(egui::Theme::Dark, style.clone());
    ctx.set_style_of(egui::Theme::Light, style);
}

// ---------------------------------------------------------------------------
//  Точка входа
// ---------------------------------------------------------------------------

fn main() -> eframe::Result {
    // Служебный режим: экспорт иконки приложения в PNG без запуска окна
    // (используется для README и материалов релиза).
    let raw_args: Vec<String> = std::env::args().collect();
    if let Some(i) = raw_args.iter().position(|a| a == "--export-icon") {
        if let Some(path) = raw_args.get(i + 1) {
            let size = 256usize;
            let rgba = render_logo_rgba(size);
            if let Some(img) = image::RgbaImage::from_raw(size as u32, size as u32, rgba) {
                let _ = img.save(path);
            }
            return Ok(());
        }
    }

    let paths = AppPaths::detect();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([WIN_W, WIN_H])
            .with_min_inner_size([WIN_W, WIN_H])
            .with_max_inner_size([WIN_W, WIN_H])
            .with_resizable(false)
            .with_maximize_button(false)
            .with_title(APP_TITLE)
            .with_icon(make_icon()),
        centered: true,
        // Частота кадров и так ограничена нашим таймером (~30 к/с). Отключаем vsync,
        // чтобы окно не подвисало в swap_buffers, если оно открылось позади других окон.
        glow_options: eframe::egui_glow::GlowConfiguration {
            vsync: false,
            ..Default::default()
        },
        ..Default::default()
    };
    eframe::run_native(
        APP_TITLE,
        options,
        Box::new(move |cc| Ok(Box::new(App::new(cc, paths)))),
    )
}
