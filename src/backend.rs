//! Вспомогательная логика без привязки к GUI: пути, запуск процессов,
//! аргументы yt-dlp, установка компонентов, разбор вывода и ошибок.

use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub const URL_YTDLP: &str =
    "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe";
pub const URL_FFMPEG: &str = "https://github.com/yt-dlp/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl-shared.zip";
pub const URL_DENO: &str = "https://github.com/denoland/deno/releases/latest/download/deno-x86_64-pc-windows-msvc.zip";

// ---------------------------------------------------------------------------
//  События от фоновых потоков в GUI
// ---------------------------------------------------------------------------

pub enum DepsMsg {
    Status(String),
    Log(String),
    Done,
    Failed(String),
}

pub enum Event {
    Line { job: u64, err: bool, text: String },
    Exit { job: u64, code: i32 },
    Thumb { url: String, data: Vec<u8> },
    Deps { job: u64, msg: DepsMsg },
}

// ---------------------------------------------------------------------------
//  Пути
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct AppPaths {
    #[allow(dead_code)]
    pub root: PathBuf,
    pub bin: PathBuf,
    pub ytdlp: PathBuf,
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
    pub deno: PathBuf,
}

impl AppPaths {
    pub fn detect() -> Self {
        let exe_path = std::env::current_exe().ok();
        let exe_parent = exe_path.as_deref().and_then(|p| p.parent());
        let mut candidates = vec![exe_parent
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."))];
        if let Some(p) = exe_parent.and_then(|d| d.ancestors().nth(3)).map(Path::to_path_buf) {
            candidates.push(p);
        }
        if let Ok(cwd) = std::env::current_dir() {
            candidates.push(cwd.clone());
            if let Some(p) = cwd.parent() {
                candidates.push(p.to_path_buf());
            }
        }
        // 1) Переносной вариант — папка bin рядом с exe (или с папкой проекта).
        // 2) Общая папка компонентов в %LOCALAPPDATA%\YouTubeDownloader\bin: одна на
        //    компьютер, поэтому новые копии и версии exe не скачивают всё заново.
        // 3) Если компонентов ещё нет — ставим их сразу в общую папку.
        let shared = local_appdata_dir();
        let root = candidates
            .into_iter()
            .find(|c| c.join("bin").join("yt-dlp.exe").is_file())
            .or_else(|| {
                if shared.join("bin").join("yt-dlp.exe").is_file() {
                    Some(shared.clone())
                } else {
                    None
                }
            })
            .unwrap_or(shared);
        let bin = root.join("bin");
        Self {
            ytdlp: bin.join("yt-dlp.exe"),
            ffmpeg: bin.join("ffmpeg.exe"),
            ffprobe: bin.join("ffprobe.exe"),
            deno: bin.join("deno.exe"),
            bin,
            root,
        }
    }

    pub fn deps_ready(&self) -> bool {
        self.ytdlp.is_file() && self.ffmpeg.is_file() && self.ffprobe.is_file()
    }
}

pub fn system32(name: &str) -> PathBuf {
    let root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    root.join("System32").join(name)
}

pub fn appdata_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("AppData\\Roaming")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("YouTubeDownloader")
}

/// Общая папка программы в %LOCALAPPDATA% (здесь же хранятся компоненты bin).
pub fn local_appdata_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("AppData\\Local")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("YouTubeDownloader")
}

pub fn default_folder() -> String {
    let base = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("Videos").join("YouTube").to_string_lossy().into_owned()
}

pub fn hidden_command(exe: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut cmd = Command::new(exe);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

// ---------------------------------------------------------------------------
//  Запуск процессов и чтение вывода в фоновых потоках
// ---------------------------------------------------------------------------

pub fn spawn_job(job: u64, tx: Sender<Event>, mut cmd: Command) -> std::io::Result<u32> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let mut child: Child = cmd.spawn()?;
    let pid = child.id();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let tx_out = tx.clone();
    let h_out = thread::spawn(move || {
        if let Some(s) = stdout {
            read_lines(s, |line| {
                let _ = tx_out.send(Event::Line { job, err: false, text: line });
            });
        }
    });
    let tx_err = tx.clone();
    let h_err = thread::spawn(move || {
        if let Some(s) = stderr {
            read_lines(s, |line| {
                let _ = tx_err.send(Event::Line { job, err: true, text: line });
            });
        }
    });
    let tx_wait = tx;
    thread::spawn(move || {
        let code = child.wait().map(|s| s.code().unwrap_or(-1)).unwrap_or(-1);
        let _ = h_out.join();
        let _ = h_err.join();
        let _ = tx_wait.send(Event::Exit { job, code });
    });
    Ok(pid)
}

fn read_lines<R: Read>(r: R, mut f: impl FnMut(String)) {
    let mut reader = BufReader::new(r);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) => break,
            Ok(_) => {
                while matches!(buf.last(), Some(b'\n') | Some(b'\r')) {
                    buf.pop();
                }
                f(String::from_utf8_lossy(&buf).into_owned());
            }
            Err(_) => break,
        }
    }
}

/// Принудительно завершает процесс и все его дочерние процессы (yt-dlp/ffmpeg/curl...).
pub fn kill_tree(pid: u32) {
    if pid == 0 {
        return;
    }
    let mut cmd = hidden_command(system32("taskkill.exe"));
    cmd.args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Ok(mut child) = cmd.spawn() {
        let _ = child.wait();
    }
}

/// Фоновое скачивание превью (через curl, без лишних зависимостей).
pub fn spawn_thumb_fetch(tx: Sender<Event>, url: String) {
    thread::spawn(move || {
        let mut cmd = hidden_command(system32("curl.exe"));
        cmd.args([
            "-L",
            "-s",
            "--fail",
            "--max-time",
            "20",
            "-A",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64)",
            &url,
        ]);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let data = match cmd.output() {
            Ok(out) if out.status.success() => out.stdout,
            _ => Vec::new(),
        };
        let _ = tx.send(Event::Thumb { url, data });
    });
}

// ---------------------------------------------------------------------------
//  Настройки
// ---------------------------------------------------------------------------

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Settings {
    pub folder: String,
    pub quality: usize,
    pub playlist: bool,
    pub subtitles: bool,
    /// Выбранная цветовая тема (индекс в списке тем)
    pub theme: usize,
    /// Анимированный (переливающийся) фон
    pub animate_bg: bool,
    /// Стеклянные (полупрозрачные) панели
    pub glass: bool,
    /// Стиль градиента фона (0 — Аврора, 1 — Линейный, 2 — Радиальный, 3 — Волны)
    pub gradient: usize,
    /// Анимация фона (0 — Статичный, 1 — Переливание, 2 — Волны, 3 — Пульс, 4 — Частицы).
    /// None — старый файл настроек без этого поля (берётся из animate_bg).
    pub animation: Option<usize>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            folder: default_folder(),
            quality: 0,
            playlist: false,
            subtitles: false,
            theme: 0,
            animate_bg: true,
            glass: true,
            gradient: 0,
            animation: None,
        }
    }
}

impl Settings {
    pub fn load(path: &Path) -> Self {
        fs::read_to_string(path)
            .ok()
            // На случай файла с BOM (например, отредактированного в Блокноте)
            .and_then(|s| serde_json::from_str::<Settings>(s.trim_start_matches('\u{feff}')).ok())
            .map(|mut s| {
                if s.folder.trim().is_empty() {
                    s.folder = default_folder();
                }
                // Старые файлы настроек могли не содержать новых полей — сработали
                // значения по умолчанию (тема 0, анимация и стекло включены).
                s
            })
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) {
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(path, json);
        }
    }
}

// ---------------------------------------------------------------------------
//  Качества и аргументы yt-dlp
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum QualityKind {
    Video,
    Mp3,
    M4a,
}

pub struct Quality {
    pub name: &'static str,
    pub kind: QualityKind,
    pub format: &'static str,
}

pub fn qualities() -> &'static [Quality] {
    // В селекторах форматов звук выбираем только AAC (acodec^=mp4a): YouTube
    // для части роликов отдаёт в m4a-контейнере Opus/IAMF или объёмный AC-3/E-AC-3,
    // которые Premiere Pro и другие редакторы не читают. H.264 (avc1) в пресетах
    // «1080p/720p/... (MP4)» — самый совместимый вариант для монтажа.
    &[
        // «Лучшее» — самое высокое H.264-видео (до 1080p, включая 60 fps): его
        // понимают Premiere Pro и любые другие редакторы. Приоритет у HLS-потоков
        // (m3u8): они качаются мелкими фрагментами в несколько соединений и не
        // обрываются на середине большого файла, как одиночный HTTPS-поток.
        Quality { name: "Лучшее качество (H.264, до 1080p)", kind: QualityKind::Video, format: "(bv*[vcodec^=avc1][protocol^=m3u8]+ba[acodec^=mp4a])/(bv*[vcodec^=avc1]+ba[acodec^=mp4a])/(bv*[vcodec^=avc1]+ba)/(bv*+ba[acodec^=mp4a])/(bv*+ba)/b" },
        Quality { name: "1080p (MP4)", kind: QualityKind::Video, format: "(bv*[height<=1080][vcodec^=avc1][protocol^=m3u8]+ba[acodec^=mp4a])/bv*[height<=1080][vcodec^=avc1]+ba[acodec^=mp4a]/bv*[height<=1080][ext=mp4]+ba[acodec^=mp4a]/b[height<=1080][ext=mp4]/bv*[height<=1080]+ba/b[height<=1080]" },
        Quality { name: "720p (MP4)", kind: QualityKind::Video, format: "(bv*[height<=720][vcodec^=avc1][protocol^=m3u8]+ba[acodec^=mp4a])/bv*[height<=720][vcodec^=avc1]+ba[acodec^=mp4a]/bv*[height<=720][ext=mp4]+ba[acodec^=mp4a]/b[height<=720][ext=mp4]/bv*[height<=720]+ba/b[height<=720]" },
        Quality { name: "480p (MP4)", kind: QualityKind::Video, format: "(bv*[height<=480][vcodec^=avc1][protocol^=m3u8]+ba[acodec^=mp4a])/bv*[height<=480][vcodec^=avc1]+ba[acodec^=mp4a]/bv*[height<=480][ext=mp4]+ba[acodec^=mp4a]/b[height<=480][ext=mp4]/bv*[height<=480]+ba/b[height<=480]" },
        Quality { name: "360p (MP4)", kind: QualityKind::Video, format: "(bv*[height<=360][vcodec^=avc1][protocol^=m3u8]+ba[acodec^=mp4a])/bv*[height<=360][vcodec^=avc1]+ba[acodec^=mp4a]/bv*[height<=360][ext=mp4]+ba[acodec^=mp4a]/b[height<=360][ext=mp4]/bv*[height<=360]+ba/b[height<=360]" },
        Quality { name: "Аудио — MP3 (лучшее качество)", kind: QualityKind::Mp3, format: "ba/b" },
        Quality { name: "Аудио — оригинал (M4A)", kind: QualityKind::M4a, format: "ba[acodec^=mp4a]/ba/b" },
        // Максимальное разрешение (1440p/4K и выше) — YouTube отдаёт его только в AV1/VP9.
        Quality { name: "Максимум — 4K/1440p (AV1/VP9)", kind: QualityKind::Video, format: "(bv*[protocol^=m3u8]+ba[acodec^=mp4a])/(bv*+ba[acodec^=mp4a])/(bv*+ba)/b" },
    ]
}

fn deno_args(paths: &AppPaths, args: &mut Vec<OsString>) {
    if paths.deno.is_file() {
        args.push("--js-runtimes".into());
        args.push(format!("deno:{}", paths.deno.display()).into());
    }
}

pub fn info_args(url: &str, playlist: bool, paths: &AppPaths) -> Vec<OsString> {
    let mut a: Vec<OsString> = vec![
        "--ignore-config".into(),
        "--encoding".into(),
        "utf-8".into(),
        "--no-warnings".into(),
        "--skip-download".into(),
        "--dump-single-json".into(),
        "--socket-timeout".into(),
        "15".into(),
    ];
    deno_args(paths, &mut a);
    if playlist {
        a.push("--yes-playlist".into());
        a.push("--flat-playlist".into());
    } else {
        a.push("--no-playlist".into());
    }
    a.push("--".into());
    a.push(url.into());
    a
}

pub fn download_args(
    url: &str,
    q_index: usize,
    folder: &str,
    playlist: bool,
    subs: bool,
    paths: &AppPaths,
) -> Vec<OsString> {
    let q = &qualities()[q_index.min(qualities().len() - 1)];
    let mut a: Vec<OsString> = vec![
        "--ignore-config".into(),
        "--encoding".into(),
        "utf-8".into(),
        "--newline".into(),
        "--ffmpeg-location".into(),
        paths.bin.clone().into_os_string(),
        "--windows-filenames".into(),
        "--socket-timeout".into(),
        "20".into(),
        // Скачивание частями по 10 МБ и повторы: помогает обходить сбои CDN YouTube
        // (HTTP 503 / обрывы длинных соединений) — неудачная часть перекачивается заново.
        "--http-chunk-size".into(),
        "10M".into(),
        "--retries".into(),
        "10".into(),
        // Фрагментированные (HLS/m3u8) потоки качаем в 4 соединения и с запасом
        // повторов на фрагмент — обрывы связи на середине файла не страшны.
        "--fragment-retries".into(),
        "20".into(),
        "--concurrent-fragments".into(),
        "4".into(),
    ];
    deno_args(paths, &mut a);
    if playlist {
        a.push("--yes-playlist".into());
        a.push("--ignore-errors".into());
        a.push("-o".into());
        a.push("%(playlist_index&{:03d} - |)s%(title).110B [%(id)s].%(ext)s".into());
    } else {
        a.push("--no-playlist".into());
        a.push("-o".into());
        a.push("%(title).120B [%(id)s].%(ext)s".into());
    }
    a.push("-P".into());
    a.push(folder.into());
    a.push("-f".into());
    a.push(q.format.into());
    match q.kind {
        QualityKind::Video => {
            a.push("--merge-output-format".into());
            a.push("mp4".into());
            // При объединении звук всегда перекодируется в стерео AAC: так файл
            // открывается в Premiere Pro и других редакторах, даже если YouTube
            // отдал Opus, IAMF или многоканальный AC-3/E-AC-3.
            a.push("--postprocessor-args".into());
            a.push("Merger+ffmpeg:-c:a aac -b:a 256k -ac 2".into());
            if subs {
                for s in [
                    "--write-subs",
                    "--write-auto-subs",
                    "--sub-langs",
                    "ru,en,ru-orig,en-orig",
                    "--embed-subs",
                ] {
                    a.push(s.into());
                }
            }
        }
        QualityKind::Mp3 => {
            for s in [
                "-x",
                "--audio-format",
                "mp3",
                "--audio-quality",
                "0",
                "--embed-thumbnail",
            ] {
                a.push(s.into());
            }
        }
        QualityKind::M4a => {
            // Всегда сохраняем настоящий M4A с AAC (и обложкой), даже если у ролика
            // нет готовой m4a-дорожки и скачался Opus/другой формат.
            for s in [
                "-x",
                "--audio-format",
                "m4a",
                "--audio-quality",
                "0",
                "--embed-thumbnail",
            ] {
                a.push(s.into());
            }
        }
    }
    a.push("--progress-template".into());
    a.push(
        "download:@@PROG@@%(progress.downloaded_bytes)s|%(progress.total_bytes)s|%(progress.total_bytes_estimate)s|%(progress.speed)s|%(progress.eta)s"
            .into(),
    );
    a.push("--".into());
    a.push(url.into());
    a
}

pub fn ytdlp_command(paths: &AppPaths, args: &[OsString]) -> Command {
    let mut cmd = hidden_command(&paths.ytdlp);
    cmd.args(args)
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1")
        .env("NO_COLOR", "1");
    cmd
}

// ---------------------------------------------------------------------------
//  Форматирование
// ---------------------------------------------------------------------------

pub fn fmt_f(v: f64, decimals: usize) -> String {
    format!("{:.*}", decimals, v).replace('.', ",")
}

pub fn format_duration(sec: f64) -> String {
    if !sec.is_finite() || sec < 0.0 {
        return String::new();
    }
    let t = sec.round() as i64;
    let h = t / 3600;
    let m = (t % 3600) / 60;
    let s = t % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

pub fn format_views(n: i64) -> String {
    if n <= 0 {
        return String::new();
    }
    if n >= 1_000_000 {
        let num = fmt_f(n as f64 / 1_000_000.0, 1);
        let num = num.trim_end_matches(",0").to_string();
        return format!("{num} млн просмотров");
    }
    if n >= 1_000 {
        let num = fmt_f(n as f64 / 1_000.0, 1);
        let num = num.trim_end_matches(",0").to_string();
        return format!("{num} тыс. просмотров");
    }
    let m10 = n % 10;
    let m100 = n % 100;
    let word = if m10 == 1 && m100 != 11 {
        "просмотр"
    } else if (2..=4).contains(&m10) && !(12..=14).contains(&m100) {
        "просмотра"
    } else {
        "просмотров"
    };
    format!("{n} {word}")
}

pub fn format_bytes(b: f64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    if b >= GB {
        format!("{} ГБ", fmt_f(b / GB, 2))
    } else if b >= MB {
        format!("{} МБ", fmt_f(b / MB, 1))
    } else if b >= KB {
        format!("{} КБ", fmt_f(b / KB, 0))
    } else {
        format!("{} Б", b as i64)
    }
}

/// Перевод типичных ошибок yt-dlp на понятный русский.
pub fn friendly_error(msg: &str) -> String {
    let raw = msg.trim();
    if raw.is_empty() {
        return "Неизвестная ошибка".to_string();
    }
    let mut m = raw.strip_prefix("ERROR:").unwrap_or(raw).trim().to_string();
    // Убираем префикс вида "[youtube] dQw4w9WgXcQ: "
    if m.starts_with('[') {
        if let Some(close) = m.find(']') {
            let rest = &m[close + 1..];
            if let Some(colon) = rest.find(':') {
                if colon <= 80 {
                    m = rest[colon + 1..].trim().to_string();
                }
            }
        }
    }
    let low = m.to_lowercase();
    let has = |pat: &str| low.contains(pat);
    if has("video unavailable") {
        return "Видео недоступно (удалено, приватное или заблокировано)".into();
    }
    if has("private video") {
        return "Это приватное видео".into();
    }
    if has("members-only") || has("join this channel") {
        return "Видео доступно только участникам канала".into();
    }
    if has("sign in to confirm your age") || has("age-restricted") || has("inappropriate for some users") {
        return "Видео с возрастным ограничением — требуется вход в аккаунт".into();
    }
    if has("not available in your country") || has("blocked it in your country") || has("blocked it from your country") {
        return "Видео заблокировано в вашем регионе".into();
    }
    if has("not a bot") {
        return "YouTube требует подтвердить, что вы не робот. Попробуйте позже или обновите yt-dlp.".into();
    }
    if has("unsupported url") {
        return "Неподдерживаемая ссылка".into();
    }
    if has("is not a valid url") {
        return "Некорректная ссылка".into();
    }
    if has("requested format is not available") {
        return "Выбранное качество недоступно для этого видео — выберите другое".into();
    }
    if has("http error 429") || has("too many requests") {
        return "YouTube временно ограничил запросы (429). Попробуйте через несколько минут.".into();
    }
    if has("http error 503") || has("service unavailable") {
        return "YouTube временно недоступен (ошибка 503). Подождите пару минут и нажмите «Скачать» ещё раз.".into();
    }
    if has("timed out") || has("giving up after") || has("connection reset") || has("connection aborted") {
        return "Соединение с YouTube прервалось во время загрузки. Попробуйте ещё раз.".into();
    }
    if has("unable to download video subtitles") {
        return "Не удалось скачать субтитры. Попробуйте без субтитров.".into();
    }
    m
}

/// Достаёт первую http(s)-ссылку из текста (например, из скопированного сообщения).
pub fn extract_url(text: &str) -> Option<String> {
    let mut best: Option<usize> = None;
    for pat in ["https://", "http://"] {
        if let Some(i) = text.find(pat) {
            best = Some(best.map_or(i, |b| b.min(i)));
        }
    }
    let start = best?;
    let url: String = text[start..]
        .chars()
        .take_while(|c| !c.is_whitespace() && !matches!(c, '<' | '>' | '"' | '\'' | '«' | '»'))
        .collect();
    let url = url
        .trim_end_matches(|c: char| matches!(c, '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}' | '»'))
        .to_string();
    if url.len() > "https://".len() + 3 {
        Some(url)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
//  Разбор информации о видео (JSON от yt-dlp --dump-single-json)
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
pub struct MediaInfo {
    pub title: String,
    pub meta: String,
    pub thumb_url: Option<String>,
    pub is_live: bool,
}

fn str_field(v: &serde_json::Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(|x| x.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn normalize_thumb(url: &str) -> String {
    if url.contains("/hqdefault.") {
        let base = url.split('?').next().unwrap_or(url);
        return base.replace("/hqdefault.", "/mqdefault.");
    }
    url.to_string()
}

fn pick_thumb(v: &serde_json::Value) -> Option<String> {
    if let Some(u) = str_field(v, "thumbnail") {
        return Some(normalize_thumb(&u));
    }
    if let Some(arr) = v.get("thumbnails").and_then(|t| t.as_array()) {
        if let Some(last) = arr.last() {
            if let Some(u) = str_field(last, "url") {
                return Some(normalize_thumb(&u));
            }
        }
    }
    None
}

pub fn parse_info(json_line: &str) -> Result<MediaInfo, String> {
    let v: serde_json::Value =
        serde_json::from_str(json_line).map_err(|_| "Не удалось разобрать ответ YouTube".to_string())?;
    let is_playlist = v.get("_type").and_then(|x| x.as_str()) == Some("playlist");
    let mut info = MediaInfo::default();

    if is_playlist {
        info.title = str_field(&v, "title").unwrap_or_else(|| "Плейлист".into());
        let mut cnt = v
            .get("entries")
            .and_then(|e| e.as_array())
            .map(|a| a.len())
            .unwrap_or(0);
        if let Some(c) = v.get("playlist_count").and_then(|x| x.as_u64()) {
            if c > 0 {
                cnt = c as usize;
            }
        }
        let mut meta = format!("Плейлист  •  {cnt} видео");
        if let Some(up) = str_field(&v, "uploader").or_else(|| str_field(&v, "channel")) {
            meta.push_str("  •  ");
            meta.push_str(&up);
        }
        info.meta = meta;
        let mut thumb = pick_thumb(&v);
        if thumb.is_none() {
            if let Some(e0) = v.get("entries").and_then(|e| e.as_array()).and_then(|a| a.first()) {
                thumb = pick_thumb(e0);
            }
        }
        info.thumb_url = thumb;
        info.is_live = false;
        return Ok(info);
    }

    info.title = str_field(&v, "title").unwrap_or_else(|| "Без названия".into());
    let mut parts: Vec<String> = Vec::new();
    if let Some(up) = str_field(&v, "uploader").or_else(|| str_field(&v, "channel")) {
        parts.push(up);
    }
    if let Some(d) = v.get("duration").and_then(|x| x.as_f64()) {
        let ds = format_duration(d);
        if !ds.is_empty() {
            parts.push(ds);
        }
    }
    if let Some(n) = v.get("view_count").and_then(|x| x.as_i64()) {
        let vs = format_views(n);
        if !vs.is_empty() {
            parts.push(vs);
        }
    }
    let live = str_field(&v, "live_status").unwrap_or_default();
    if v.get("is_live").and_then(|x| x.as_bool()) == Some(true) || live == "is_live" {
        info.is_live = true;
        parts.push("Прямой эфир — скачивание недоступно".into());
    } else if live == "is_upcoming" {
        info.is_live = true;
        parts.push("Премьера ещё не началась".into());
    }
    info.meta = parts.join("  •  ");
    info.thumb_url = pick_thumb(&v);
    Ok(info)
}

// ---------------------------------------------------------------------------
//  Состояние скачивания и разбор строк yt-dlp
// ---------------------------------------------------------------------------

pub fn add_log(log: &mut Vec<String>, line: impl Into<String>) {
    let mut s = line.into();
    if s.chars().count() > 600 {
        s = s.chars().take(600).collect::<String>() + "…";
    }
    log.push(s.replace('\r', ""));
}

fn file_name_of(path: &str) -> String {
    path.rsplit(['\\', '/']).next().unwrap_or(path).trim().to_string()
}

/// Промежуточные файлы yt-dlp вида «Название [id].f137.mp4».
fn is_format_intermediate(name: &str) -> bool {
    let Some(dot) = name.rfind('.') else { return false };
    let stem = &name[..dot];
    let Some(pos) = stem.rfind('.') else { return false };
    let suffix = &stem[pos + 1..];
    suffix.len() >= 2 && suffix.starts_with('f') && suffix[1..].chars().all(|c| c.is_ascii_digit())
}

fn is_auxiliary_file(name: &str) -> bool {
    let ext = match name.rfind('.') {
        Some(dot) => name[dot + 1..].to_ascii_lowercase(),
        None => return false,
    };
    matches!(
        ext.as_str(),
        "vtt" | "srt" | "ass" | "lrc" | "json" | "description" | "jpg" | "jpeg" | "png" | "webp"
    )
}

fn parse_item_of(line: &str) -> Option<(usize, usize)> {
    // "[download] Downloading item 1 of 2"
    let rest = line.strip_prefix("[download] Downloading item ")?;
    let (a, b) = rest.split_once(" of ")?;
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
}

/// Расширение готового файла для каждого типа качества.
pub fn final_ext_for(kind: QualityKind) -> &'static str {
    match kind {
        QualityKind::Video => "mp4",
        QualityKind::Mp3 => "mp3",
        QualityKind::M4a => "m4a",
    }
}

/// Основа имени файла ролика без расширения и без суффикса формата `.fNNN`:
/// «Название [id].f299.mp4» → «Название [id]».
fn youtube_stem(file_name: &str) -> Option<String> {
    let mut name = file_name.trim();
    loop {
        let low = name.to_ascii_lowercase();
        if low.ends_with(".part") || low.ends_with(".ytdl") {
            name = &name[..name.len() - 5];
        } else {
            break;
        }
    }
    let dot = name.rfind('.')?;
    let ext = &name[dot + 1..];
    if ext.is_empty() || !ext.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    let mut base = &name[..dot];
    if let Some(d) = base.rfind('.') {
        let suf = &base[d + 1..];
        if suf.len() >= 2 && suf.starts_with('f') && suf[1..].chars().all(|c| c.is_ascii_digit()) {
            base = &base[..d];
        }
    }
    if base.to_ascii_lowercase().ends_with(".temp") {
        base = &base[..base.len() - 5];
    }
    if base.is_empty() {
        None
    } else {
        Some(base.to_string())
    }
}

fn is_format_tail(tail: &str) -> bool {
    let first = tail.split('.').next().unwrap_or("");
    first.len() >= 2 && first.starts_with('f') && first[1..].chars().all(|c| c.is_ascii_digit())
}

/// Убирает всё, что осталось в папке от неудачной или отменённой загрузки:
/// `.part`/`.ytdl`/фрагменты HLS, промежуточные `.fNNN.*`, недокачанные
/// исходники аудио и временные файлы объединения. Готовый итоговый файл
/// (и любые старые файлы, созданные до начала загрузки) не трогает.
pub fn cleanup_download_artifacts(folder: &Path, touched: &[String], final_ext: &str, started: SystemTime) {
    let mut stems: Vec<String> = Vec::new();
    for t in touched {
        if let Some(s) = youtube_stem(t) {
            if !stems.iter().any(|x| x.eq_ignore_ascii_case(&s)) {
                stems.push(s);
            }
        }
    }
    if stems.is_empty() {
        return;
    }
    let cutoff = started.checked_sub(Duration::from_secs(2));
    let Ok(rd) = fs::read_dir(folder) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(meta) = e.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let Some(stem_len) = stems
            .iter()
            .find(|stem| {
                name.len() > stem.len() + 1
                    && name.as_bytes().get(stem.len()) == Some(&b'.')
                    && name[..stem.len()].eq_ignore_ascii_case(stem)
            })
            .map(|s| s.len() + 1)
        else {
            continue;
        };
        if stem_len > name.len() {
            continue;
        }
        let tail = &name[stem_len..];
        let tail_low = tail.to_ascii_lowercase();
        // Готовый итоговый файл не трогаем
        if tail_low == final_ext.to_ascii_lowercase() {
            continue;
        }
        let is_temp = tail_low.ends_with(".part")
            || tail_low.contains(".part-")
            || tail_low.ends_with(".ytdl")
            || tail_low.ends_with(".tmp")
            || tail_low.starts_with("temp.")
            || tail_low.contains(".temp.")
            || is_format_tail(&tail_low);
        let created_now = match (meta.modified(), cutoff) {
            (Ok(m), Some(c)) => m >= c,
            _ => true,
        };
        if is_temp || created_now {
            let _ = fs::remove_file(&p);
        }
    }
}

pub struct DownloadState {
    pub folder: PathBuf,
    pub error: String,
    pub cancelled: bool,
    pub item_index: usize,
    pub item_count: usize,
    pub percent: f64,
    pub has_progress: bool,
    pub speed: f64,
    pub eta: f64,
    pub last_file: String,
    pub post: bool,
    pub phase: String,
    /// Имена файлов, которые yt-dlp создаёт для этого видео (нужны для уборки после ошибки).
    pub touched: Vec<String>,
    /// Когда начата эта попытка загрузки (чтобы не удалить старые чужие файлы).
    pub started: SystemTime,
}

impl DownloadState {
    pub fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            error: String::new(),
            cancelled: false,
            item_index: 0,
            item_count: 0,
            percent: 0.0,
            has_progress: false,
            speed: 0.0,
            eta: 0.0,
            last_file: String::new(),
            post: false,
            phase: "Подготовка…".into(),
            touched: Vec::new(),
            started: SystemTime::now(),
        }
    }

    fn touch(&mut self, name: &str) {
        if !name.is_empty() && !self.touched.iter().any(|n| n == name) {
            self.touched.push(name.to_string());
        }
    }

    /// Строка для отображения в интерфейсе во время скачивания.
    pub fn status_text(&self) -> String {
        if self.cancelled {
            return "Отмена…".into();
        }
        let mut parts: Vec<String> = Vec::new();
        if self.item_count > 1 {
            let idx = if self.item_index > 0 { self.item_index } else { 1 };
            parts.push(format!("Видео {idx} из {}", self.item_count));
            if self.post {
                parts.push(self.phase.clone());
            } else if self.has_progress {
                parts.push(format!("{}%", fmt_f(self.percent, 1)));
                if self.speed > 0.0 {
                    parts.push(format!("{}/с", format_bytes(self.speed)));
                }
                if self.eta > 0.0 {
                    parts.push(format!("осталось {}", format_duration(self.eta)));
                }
            } else {
                parts.push(self.phase.clone());
            }
        } else if self.post {
            parts.push(self.phase.clone());
        } else if self.has_progress {
            parts.push(format!("Скачивание… {}%", fmt_f(self.percent, 1)));
            if self.speed > 0.0 {
                parts.push(format!("{}/с", format_bytes(self.speed)));
            }
            if self.eta > 0.0 {
                parts.push(format!("осталось {}", format_duration(self.eta)));
            }
        } else {
            parts.push(self.phase.clone());
        }
        parts.join(" • ")
    }

    pub fn handle_stdout(&mut self, line: &str, log: &mut Vec<String>) {
        if let Some(rest) = line.strip_prefix("@@PROG@@") {
            let p: Vec<&str> = rest.split('|').collect();
            let num = |i: usize| -> Option<f64> { p.get(i).and_then(|s| s.trim().parse::<f64>().ok()) };
            let d = num(0).unwrap_or(0.0);
            let mut total = num(1).filter(|t| *t > 0.0);
            if total.is_none() {
                total = num(2).filter(|t| *t > 0.0);
            }
            if let Some(t) = total {
                let file_pct = (d / t * 100.0).clamp(0.0, 100.0);
                let (idx, cnt) = if self.item_count > 0 {
                    (if self.item_index > 0 { self.item_index } else { 1 }, self.item_count)
                } else {
                    (1, 1)
                };
                self.percent = ((idx as f64 - 1.0) + file_pct / 100.0) / cnt as f64 * 100.0;
                self.has_progress = true;
                self.post = false;
            }
            if let Some(s) = num(3) {
                if s > 0.0 {
                    self.speed = s;
                }
            }
            if let Some(e) = num(4) {
                if e >= 0.0 {
                    self.eta = e;
                }
            }
            return;
        }
        let trim = line.trim();
        if trim.is_empty() {
            return;
        }
        if let Some(rest) = trim.strip_prefix("ERROR:") {
            let msg = rest.trim().to_string();
            self.error = msg.clone();
            add_log(log, format!("Ошибка: {msg}"));
            return;
        }
        if let Some(rest) = trim.strip_prefix("WARNING:") {
            if !trim.contains("Unknown codec") {
                add_log(log, format!("Предупреждение: {}", rest.trim()));
            }
            return;
        }
        if trim.starts_with("[download] Downloading item ") {
            if let Some((a, b)) = parse_item_of(trim) {
                self.item_index = a;
                self.item_count = b;
                self.percent = 0.0;
                self.post = false;
                add_log(log, format!("Плейлист: видео {a} из {b}"));
                return;
            }
        }
        if let Some(rest) = trim.strip_prefix("[download] Downloading playlist: ") {
            add_log(log, format!("Плейлист: {}", rest.trim()));
            return;
        }
        if let Some(rest) = trim.strip_prefix("[download] Destination: ") {
            let name = file_name_of(rest);
            self.touch(&name);
            add_log(log, format!("Скачивание: {name}"));
            self.phase = "Скачивание…".into();
            // Если файл скачивается одним потоком (без объединения/конвертации),
            // он и есть итоговый результат. Промежуточные .fNNN и субтитры пропускаем.
            if !is_format_intermediate(&name) && !is_auxiliary_file(&name) {
                self.last_file = name;
            }
            return;
        }
        if let Some(rest) = trim.strip_prefix("[Merger] Merging formats into \"") {
            let path = rest.trim_end_matches('"');
            let name = file_name_of(path);
            self.touch(&name);
            self.last_file = name.clone();
            self.post = true;
            self.percent = 100.0;
            self.phase = "Объединение видео и звука…".into();
            add_log(log, format!("Объединение видео и звука: {name}"));
            return;
        }
        if let Some(rest) = trim.strip_prefix("[ExtractAudio] Destination: ") {
            let name = file_name_of(rest.trim_end_matches('"'));
            self.touch(&name);
            self.last_file = name.clone();
            self.post = true;
            self.percent = 100.0;
            self.phase = "Извлечение аудио…".into();
            add_log(log, format!("Аудио сохранено: {name}"));
            return;
        }
        if trim.starts_with("[EmbedSubtitle]") {
            self.post = true;
            self.percent = 100.0;
            self.phase = "Встраивание субтитров…".into();
            add_log(log, "Встраивание субтитров…");
            return;
        }
        if trim.starts_with("[EmbedThumbnail]") {
            self.post = true;
            self.phase = "Встраивание обложки…".into();
            add_log(log, "Встраивание обложки…");
            return;
        }
        if trim.starts_with("[ExtractAudio]") {
            self.post = true;
            self.phase = "Конвертация аудио…".into();
            add_log(log, "Конвертация аудио…");
            return;
        }
        if trim.starts_with("[VideoRemuxer]")
            || trim.starts_with("[VideoConvertor]")
            || trim.starts_with("[Fixup")
            || trim.starts_with("[SubtitlesConvertor]")
            || trim.starts_with("[ThumbnailsConvertor]")
            || trim.starts_with("[Metadata]")
        {
            return;
        }
        if let Some(idx) = trim.find(" has already been downloaded") {
            let path = trim[..idx].trim();
            let path = path.strip_prefix("[download] ").unwrap_or(path);
            let name = file_name_of(path);
            self.last_file = name.clone();
            self.post = true;
            self.percent = 100.0;
            self.has_progress = true;
            self.phase = "Файл уже скачан".into();
            add_log(log, format!("Уже скачано ранее: {name}"));
            return;
        }
        if trim.starts_with("Deleting original file") {
            return;
        }
        if trim.starts_with('[') {
            return;
        }
        add_log(log, trim.to_string());
    }

    pub fn handle_stderr(&mut self, line: &str, log: &mut Vec<String>) {
        let t = line.trim();
        if t.is_empty() {
            return;
        }
        if let Some(rest) = t.strip_prefix("ERROR:") {
            let msg = rest.trim().to_string();
            self.error = msg.clone();
            add_log(log, format!("Ошибка: {msg}"));
        } else if let Some(rest) = t.strip_prefix("WARNING:") {
            if !t.contains("Unknown codec") {
                add_log(log, format!("Предупреждение: {}", rest.trim()));
            }
        } else {
            add_log(log, t.to_string());
        }
    }
}

pub fn write_test_result(
    path: &str,
    exit_code: i32,
    status: &str,
    error: &str,
    cancelled: bool,
    file: &str,
    log: &[String],
) {
    let mut out = String::new();
    out.push_str(&format!("EXIT={exit_code}\n"));
    out.push_str(&format!("STATUS={status}\n"));
    out.push_str(&format!("ERROR={error}\n"));
    out.push_str(&format!("CANCELLED={cancelled}\n"));
    out.push_str(&format!("FILE={file}\n"));
    out.push_str("--- LOG ---\n");
    for l in log {
        out.push_str(l);
        out.push('\n');
    }
    let _ = fs::write(path, out);
}

// ---------------------------------------------------------------------------
//  Установка / обновление компонентов (yt-dlp, FFmpeg, Deno) в фоновом потоке
// ---------------------------------------------------------------------------

enum InstError {
    Cancelled,
    Failed(String),
}

fn run_capture(
    cmd: &mut Command,
    cancel: &AtomicBool,
    pid_slot: &AtomicU32,
) -> Result<(i32, String, String), String> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let child = cmd.spawn().map_err(|e| format!("не удалось запустить программу: {e}"))?;
    pid_slot.store(child.id(), Ordering::SeqCst);
    let out = child
        .wait_with_output()
        .map_err(|e| format!("ошибка ожидания процесса: {e}"))?;
    pid_slot.store(0, Ordering::SeqCst);
    if cancel.load(Ordering::SeqCst) {
        return Err("cancelled".into());
    }
    Ok((
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    ))
}

fn curl_cmd(url: &str, out: &Path) -> Command {
    let mut c = hidden_command(system32("curl.exe"));
    c.args(["-L", "--fail", "--retry", "3", "--retry-delay", "2", "--connect-timeout", "20", "-s", "-S", "-o"])
        .arg(out)
        .arg(url);
    c
}

fn tar_cmd(zip: &Path, dir: &Path) -> Command {
    let mut c = hidden_command(system32("tar.exe"));
    c.arg("-xf").arg(zip).arg("-C").arg(dir);
    c
}

fn find_file_recursive(dir: &Path, name: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    for e in entries.flatten() {
        let p = e.path();
        if p.is_file() {
            if let Some(n) = p.file_name().and_then(|x| x.to_str()) {
                if n.eq_ignore_ascii_case(name) {
                    return Some(p);
                }
            }
        } else if p.is_dir() {
            if let Some(found) = find_file_recursive(&p, name) {
                return Some(found);
            }
        }
    }
    None
}

fn looks_like_version(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 10
        && b[..4].iter().all(|c| c.is_ascii_digit())
        && b[4] == b'.'
        && b[5..7].iter().all(|c| c.is_ascii_digit())
        && b[7] == b'.'
        && b[8..10].iter().all(|c| c.is_ascii_digit())
}

pub fn start_install_thread(
    job: u64,
    tx: Sender<Event>,
    paths: AppPaths,
    only_ytdlp: bool,
    cancel: Arc<AtomicBool>,
    pid_slot: Arc<AtomicU32>,
) {
    thread::spawn(move || {
        let result = run_installer(job, &tx, &paths, only_ytdlp, &cancel, &pid_slot);
        pid_slot.store(0, Ordering::SeqCst);
        if cancel.load(Ordering::SeqCst) {
            return;
        }
        match result {
            Ok(()) => {
                let _ = tx.send(Event::Deps { job, msg: DepsMsg::Done });
            }
            Err(InstError::Failed(m)) => {
                let _ = tx.send(Event::Deps { job, msg: DepsMsg::Failed(m) });
            }
            Err(InstError::Cancelled) => {}
        }
    });
}

fn run_installer(
    job: u64,
    tx: &Sender<Event>,
    paths: &AppPaths,
    only_ytdlp: bool,
    cancel: &AtomicBool,
    pid_slot: &AtomicU32,
) -> Result<(), InstError> {
    let say = |t: &str| {
        let _ = tx.send(Event::Deps { job, msg: DepsMsg::Status(t.to_string()) });
    };
    let log = |t: String| {
        let _ = tx.send(Event::Deps { job, msg: DepsMsg::Log(t) });
    };
    let check_cancel = || -> Result<(), InstError> {
        if cancel.load(Ordering::SeqCst) {
            Err(InstError::Cancelled)
        } else {
            Ok(())
        }
    };

    let temp = std::env::temp_dir().join(format!("ytdl_deps_{}", std::process::id()));
    let _ = fs::remove_dir_all(&temp);
    fs::create_dir_all(&temp).map_err(|e| InstError::Failed(format!("Не удалось создать временную папку: {e}")))?;
    fs::create_dir_all(&paths.bin).map_err(|e| InstError::Failed(format!("Не удалось создать папку bin: {e}")))?;

    let result = (|| -> Result<(), InstError> {
        // ---------------- yt-dlp ----------------
        let need_ytdlp = only_ytdlp || !paths.ytdlp.is_file();
        if need_ytdlp {
            say("Скачивание yt-dlp (около 23 МБ)...");
            let tmp_exe = paths.bin.join("yt-dlp.new.exe");
            let mut installed_ver = String::new();
            let mut last_err = String::new();
            for _attempt in 0..2 {
                check_cancel()?;
                let _ = fs::remove_file(&tmp_exe);
                match run_capture(&mut curl_cmd(URL_YTDLP, &tmp_exe), cancel, pid_slot) {
                    Ok((0, _o, _e)) => {
                        let size_ok = fs::metadata(&tmp_exe).map(|m| m.len() > 5 * 1024 * 1024).unwrap_or(false);
                        if size_ok {
                            let mut ver_cmd = hidden_command(&tmp_exe);
                            ver_cmd.arg("--version");
                            match run_capture(&mut ver_cmd, cancel, pid_slot) {
                                Ok((0, out, _)) => {
                                    let ver = out.lines().next().unwrap_or("").trim().to_string();
                                    if looks_like_version(&ver) {
                                        match fs::rename(&tmp_exe, &paths.ytdlp) {
                                            Ok(()) => {
                                                installed_ver = ver;
                                                break;
                                            }
                                            Err(e) => last_err = format!("не удалось заменить yt-dlp.exe: {e}"),
                                        }
                                    } else {
                                        last_err = "скачанный yt-dlp.exe не запускается".into();
                                    }
                                }
                                Ok((code, _, _)) => last_err = format!("yt-dlp.exe --version вернул код {code}"),
                                Err(e) => {
                                    check_cancel()?;
                                    last_err = e;
                                }
                            }
                        } else {
                            last_err = "файл скачан не полностью".into();
                        }
                    }
                    Ok((code, _o, e)) => {
                        last_err = format!("curl завершился с кодом {code}{}{}", if e.trim().is_empty() { "" } else { ": " }, e.trim());
                    }
                    Err(e) => {
                        check_cancel()?;
                        last_err = e;
                    }
                }
            }
            let _ = fs::remove_file(&tmp_exe);
            if installed_ver.is_empty() {
                return Err(InstError::Failed(format!(
                    "Не удалось скачать yt-dlp. Проверьте подключение к интернету и попробуйте ещё раз. ({last_err})"
                )));
            }
            log(format!("yt-dlp {installed_ver} установлен."));
        } else {
            log("yt-dlp уже установлен.".into());
        }
        if only_ytdlp {
            return Ok(());
        }

        // ---------------- FFmpeg ----------------
        if !(paths.ffmpeg.is_file() && paths.ffprobe.is_file()) {
            say("Скачивание FFmpeg (около 88 МБ) — это может занять пару минут...");
            let zip = temp.join("ffmpeg.zip");
            match run_capture(&mut curl_cmd(URL_FFMPEG, &zip), cancel, pid_slot) {
                Ok((0, _, _)) => {}
                Ok((code, _, e)) => {
                    return Err(InstError::Failed(format!(
                        "Не удалось скачать FFmpeg (код {code}{}{}). Проверьте подключение к интернету.",
                        if e.trim().is_empty() { "" } else { ": " },
                        e.trim()
                    )))
                }
                Err(e) => {
                    check_cancel()?;
                    return Err(InstError::Failed(format!("Не удалось скачать FFmpeg: {e}")));
                }
            }
            check_cancel()?;
            say("Распаковка FFmpeg...");
            let ext = temp.join("ffmpeg_ext");
            fs::create_dir_all(&ext).map_err(|e| InstError::Failed(format!("Ошибка распаковки FFmpeg: {e}")))?;
            match run_capture(&mut tar_cmd(&zip, &ext), cancel, pid_slot) {
                Ok((0, _, _)) => {}
                _ => {
                    check_cancel()?;
                    return Err(InstError::Failed("Не удалось распаковать архив FFmpeg.".into()));
                }
            }
            let ffmpeg = find_file_recursive(&ext, "ffmpeg.exe")
                .ok_or_else(|| InstError::Failed("В архиве FFmpeg не найдены исполняемые файлы.".into()))?;
            let src_dir = ffmpeg.parent().unwrap_or(&ext).to_path_buf();
            let ffprobe = src_dir.join("ffprobe.exe");
            if !ffprobe.is_file() {
                return Err(InstError::Failed("В архиве FFmpeg не найден ffprobe.exe.".into()));
            }
            fs::copy(&ffmpeg, &paths.ffmpeg).map_err(|e| InstError::Failed(format!("Не удалось скопировать ffmpeg.exe: {e}")))?;
            fs::copy(&ffprobe, &paths.ffprobe).map_err(|e| InstError::Failed(format!("Не удалось скопировать ffprobe.exe: {e}")))?;
            if let Ok(entries) = fs::read_dir(&src_dir) {
                for e in entries.flatten() {
                    let p = e.path();
                    let is_dll = p
                        .extension()
                        .and_then(|x| x.to_str())
                        .map(|x| x.eq_ignore_ascii_case("dll"))
                        .unwrap_or(false);
                    if is_dll && p.is_file() {
                        let dest = paths.bin.join(p.file_name().unwrap_or_default());
                        if let Err(err) = fs::copy(&p, &dest) {
                            return Err(InstError::Failed(format!("Не удалось скопировать {}: {err}", p.display())));
                        }
                    }
                }
            }
            log("FFmpeg установлен.".into());
        } else {
            log("FFmpeg уже установлен.".into());
        }
        check_cancel()?;

        // ---------------- Deno (необязателен) ----------------
        if !paths.deno.is_file() {
            say("Скачивание JS-движка Deno (около 42 МБ)...");
            let mut ok = false;
            let zip = temp.join("deno.zip");
            if let Ok((0, _, _)) = run_capture(&mut curl_cmd(URL_DENO, &zip), cancel, pid_slot) {
                let ext = temp.join("deno_ext");
                if fs::create_dir_all(&ext).is_ok() {
                    if let Ok((0, _, _)) = run_capture(&mut tar_cmd(&zip, &ext), cancel, pid_slot) {
                        if let Some(exe) = find_file_recursive(&ext, "deno.exe") {
                            if fs::copy(&exe, &paths.deno).is_ok() {
                                ok = true;
                            }
                        }
                    }
                }
            }
            check_cancel()?;
            if ok {
                log("Deno установлен.".into());
            } else {
                say("Скачивание Deno не удалось — продолжаем без него.");
                log("Предупреждение: Deno не установлен. Некоторые форматы YouTube могут быть недоступны.".into());
            }
        } else {
            log("Deno уже установлен.".into());
        }

        log("Все компоненты готовы.".into());
        Ok(())
    })();

    let _ = fs::remove_dir_all(&temp);
    result
}

/// Небольшая задержка, чтобы антивирус успел отпустить свежескачанный exe (не используется).
#[allow(dead_code)]
pub fn short_pause() {
    thread::sleep(Duration::from_millis(50));
}
