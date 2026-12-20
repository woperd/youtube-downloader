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
/// Размер окна по умолчанию (его можно свободно менять и разворачивать)
const WIN_W: f32 = 1300.0;
const WIN_H: f32 = 742.0;
/// Минимальный размер окна, при котором интерфейс помещается без обрезки
const MIN_W: f32 = 920.0;
const MIN_H: f32 = 702.0;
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

fn lighten(c: Color32, t: f32) -> Color32 {
    lerp_color(c, Color32::WHITE, t)
}
fn darken(c: Color32, t: f32) -> Color32 {
    lerp_color(c, Color32::BLACK, t)
}

/// HSV (тон 0..360, насыщенность 0..1, яркость 0..1) → Color32.
fn hsv(h: f32, s: f32, v: f32) -> Color32 {
    let h = h.rem_euclid(360.0);
    let s = s.clamp(0.0, 1.0);
    let v = v.clamp(0.0, 1.0);
    let c = v * s;
    let hp = h / 60.0;
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r, g, b) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = v - c;
    Color32::from_rgb(
        ((r + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((g + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((b + m) * 255.0).round().clamp(0.0, 255.0) as u8,
    )
}

fn hsv_a(h: f32, s: f32, v: f32, a: u8) -> Color32 {
    let c = hsv(h, s, v);
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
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
//  Цветовые темы и настройки оформления
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum ThemeKind {
    /// Цветная тема (оттенки задаются тонами h1/h2/h3)
    Hue,
    /// Чёрно-белая тёмная тема
    Black,
    /// Светлая (белая) тема
    White,
}

#[derive(Clone, Copy)]
struct ThemePreset {
    name: &'static str,
    kind: ThemeKind,
    /// Основной тон (фон, кнопки, иконка)
    h1: f32,
    /// Второй тон (переливы фона, градиенты)
    h2: f32,
    /// Третий тон (акценты, блики)
    h3: f32,
}

const THEME_PRESETS: &[ThemePreset] = &[
    ThemePreset { name: "Фиолетовый", kind: ThemeKind::Hue, h1: 258.0, h2: 210.0, h3: 284.0 },
    ThemePreset { name: "Синий", kind: ThemeKind::Hue, h1: 222.0, h2: 194.0, h3: 252.0 },
    ThemePreset { name: "Киберпанк", kind: ThemeKind::Hue, h1: 276.0, h2: 186.0, h3: 318.0 },
    ThemePreset { name: "Изумруд", kind: ThemeKind::Hue, h1: 152.0, h2: 174.0, h3: 104.0 },
    ThemePreset { name: "Закат", kind: ThemeKind::Hue, h1: 14.0, h2: 330.0, h3: 38.0 },
    ThemePreset { name: "Роза", kind: ThemeKind::Hue, h1: 326.0, h2: 278.0, h3: 350.0 },
    ThemePreset { name: "Золото", kind: ThemeKind::Hue, h1: 42.0, h2: 20.0, h3: 66.0 },
    ThemePreset { name: "Чёрный", kind: ThemeKind::Black, h1: 230.0, h2: 230.0, h3: 230.0 },
    ThemePreset { name: "Белый", kind: ThemeKind::White, h1: 250.0, h2: 212.0, h3: 286.0 },
];

/// Стиль градиента фона (выбирается в настройках)
#[derive(Clone, Copy, PartialEq, Eq)]
enum GradientStyle {
    /// Многоцветная «аврора» с пятнами и лентами
    Aurora,
    /// Плавный линейный (диагональный) градиент
    Linear,
    /// Радиальный градиент от светящегося центра
    Radial,
    /// Волнообразные полосы-градиенты
    Waves,
}

const GRADIENT_STYLES: &[(&str, GradientStyle)] = &[
    ("Аврора", GradientStyle::Aurora),
    ("Линейный", GradientStyle::Linear),
    ("Радиальный", GradientStyle::Radial),
    ("Волны", GradientStyle::Waves),
];

/// Анимация фона (выбирается в настройках)
#[derive(Clone, Copy, PartialEq, Eq)]
enum AnimStyle {
    /// Статичный фон (без анимации)
    Still,
    /// Плавное переливание оттенков, лент и пятен
    Flow,
    /// Волнообразное движение пятен и лент
    Waves,
    /// Пульсирующее «дыхание» свечений
    Pulse,
    /// Множество мерцающих частиц
    Sparkles,
}

const ANIM_STYLES: &[(&str, AnimStyle)] = &[
    ("Статичный", AnimStyle::Still),
    ("Переливание", AnimStyle::Flow),
    ("Волны", AnimStyle::Waves),
    ("Пульс", AnimStyle::Pulse),
    ("Частицы", AnimStyle::Sparkles),
];

/// Все цвета оформления, вычисленные из выбранной темы, стиля градиента и анимации.
#[derive(Clone)]
struct UiTheme {
    glass: bool,
    /// Светлая тема (белый фон) — текст и панели тёмные/светлые соответственно
    light: bool,
    gradient: GradientStyle,
    anim: AnimStyle,
    // текст
    text: Color32,
    muted: Color32,
    heading: Color32,
    hint: Color32,
    log_text: Color32,
    // тёмные/светлые градиенты фона (TL, TR, BL, BR) для двух фаз «переливания»
    bg_a: [Color32; 4],
    bg_b: [Color32; 4],
    // насыщенные оттенки: пятна фона, ленты, иконка
    c_primary: Color32,
    c_secondary: Color32,
    c_sky: Color32,
    c_tertiary: Color32,
    // градиент акцентной кнопки/переключателей (обычный, hover, нажатый)
    acc: [Color32; 4],
    acc_hover: [Color32; 4],
    acc_down: [Color32; 4],
    // градиент полосы прогресса
    prog: [Color32; 4],
    // плотные цвета для режима «без стекла»
    solid_card: Color32,
    solid_card_border: Color32,
    solid_input: Color32,
    solid_input_border: Color32,
    solid_btn: Color32,
    solid_btn_hover: Color32,
    solid_btn_down: Color32,
    solid_track: Color32,
    solid_disabled: Color32,
    // фон диалоговых окон
    modal_bg: Color32,
    modal_stroke: Color32,
    // градиент заглушки превью видео (пока нет миниатюры)
    thumb_bg: [Color32; 4],
    thumb_fg: Color32,
    // цвет очистки окна (совпадает с самым тёмным углом фона)
    clear: Color32,
}

impl UiTheme {
    fn new(preset: usize, glass: bool, gradient: GradientStyle, anim: AnimStyle) -> Self {
        let p = THEME_PRESETS[preset.min(THEME_PRESETS.len() - 1)];
        let (h1, h2, h3) = (p.h1, p.h2, p.h3);
        let light = p.kind == ThemeKind::White;

        let (bg_a, bg_b, c_primary, c_secondary, c_sky, c_tertiary, acc, prog) = match p.kind {
            ThemeKind::Hue => {
                let bg_a = [
                    hsv(h1, 0.72, 0.19),
                    hsv(h1, 0.78, 0.62),
                    hsv(h1, 0.80, 0.31),
                    hsv(h1, 0.80, 0.50),
                ];
                let bg_b = [
                    hsv(h2, 0.88, 0.22),
                    hsv(h2, 0.86, 0.67),
                    hsv(h2, 0.88, 0.42),
                    hsv(h2, 0.85, 0.58),
                ];
                let c_primary = hsv(h1, 0.63, 1.0);
                let c_secondary = hsv(h2, 0.78, 1.0);
                let c_sky = hsv(h2 - 12.0, 0.68, 1.0);
                let c_tertiary = hsv(h3, 0.66, 1.0);
                let mid = h1 + (h2 - h1) * 0.45;
                let acc = [
                    hsv(h1, 0.50, 1.0),
                    hsv(mid, 0.58, 1.0),
                    hsv(h1, 0.66, 0.97),
                    hsv(h2, 0.74, 1.0),
                ];
                let prog = [
                    hsv(h1, 0.48, 1.0),
                    hsv(h2, 0.72, 1.0),
                    hsv(h1, 0.65, 0.98),
                    hsv(h2, 0.78, 1.0),
                ];
                (bg_a, bg_b, c_primary, c_secondary, c_sky, c_tertiary, acc, prog)
            }
            ThemeKind::Black => {
                // Чёрно-белая тёмная тема: глубокий чёрный фон, серебристые блики
                let bg_a = [
                    Color32::from_rgb(8, 8, 10),
                    Color32::from_rgb(42, 42, 48),
                    Color32::from_rgb(16, 16, 20),
                    Color32::from_rgb(30, 30, 36),
                ];
                let bg_b = [
                    Color32::from_rgb(2, 2, 4),
                    Color32::from_rgb(24, 24, 30),
                    Color32::from_rgb(8, 8, 12),
                    Color32::from_rgb(18, 18, 24),
                ];
                let c_primary = Color32::from_rgb(196, 198, 208);
                let c_secondary = Color32::from_rgb(128, 130, 144);
                let c_sky = Color32::from_rgb(226, 228, 238);
                let c_tertiary = Color32::from_rgb(158, 158, 170);
                let acc = [
                    Color32::from_rgb(126, 128, 142),
                    Color32::from_rgb(102, 104, 118),
                    Color32::from_rgb(90, 92, 106),
                    Color32::from_rgb(68, 70, 84),
                ];
                let prog = [
                    Color32::from_rgb(214, 216, 226),
                    Color32::from_rgb(150, 152, 168),
                    Color32::from_rgb(180, 182, 196),
                    Color32::from_rgb(118, 120, 134),
                ];
                (bg_a, bg_b, c_primary, c_secondary, c_sky, c_tertiary, acc, prog)
            }
            ThemeKind::White => {
                // Светлая (белая) тема: светлый фон, пастельные блики, тёмный текст
                let bg_a = [
                    Color32::from_rgb(244, 245, 250),
                    hsv(h1, 0.16, 0.90),
                    Color32::from_rgb(236, 238, 246),
                    hsv(h1, 0.20, 0.86),
                ];
                let bg_b = [
                    hsv(h2, 0.14, 0.95),
                    hsv(h2, 0.24, 0.88),
                    Color32::from_rgb(246, 247, 252),
                    hsv(h2, 0.26, 0.90),
                ];
                let c_primary = hsv(h1, 0.58, 0.96);
                let c_secondary = hsv(h2, 0.60, 0.94);
                let c_sky = hsv(h2 - 10.0, 0.52, 0.97);
                let c_tertiary = hsv(h3, 0.55, 0.95);
                let mid = h1 + (h2 - h1) * 0.45;
                let acc = [
                    hsv(h1, 0.55, 0.96),
                    hsv(mid, 0.60, 0.96),
                    hsv(h1, 0.68, 0.90),
                    hsv(h2, 0.72, 0.94),
                ];
                let prog = [
                    hsv(h1, 0.52, 0.96),
                    hsv(h2, 0.66, 0.95),
                    hsv(h1, 0.66, 0.92),
                    hsv(h2, 0.74, 0.96),
                ];
                (bg_a, bg_b, c_primary, c_secondary, c_sky, c_tertiary, acc, prog)
            }
        };
        let acc_hover = [
            lighten(acc[0], 0.20),
            lighten(acc[1], 0.20),
            lighten(acc[2], 0.16),
            lighten(acc[3], 0.18),
        ];
        let acc_down = [
            darken(acc[0], 0.16),
            darken(acc[1], 0.16),
            darken(acc[2], 0.16),
            darken(acc[3], 0.16),
        ];

        let text;
        let muted;
        let heading;
        let hint;
        let log_text;
        let solid_card;
        let solid_card_border;
        let solid_input;
        let solid_input_border;
        let solid_btn;
        let solid_btn_hover;
        let solid_btn_down;
        let solid_track;
        let solid_disabled;
        let modal_bg;
        let modal_stroke;
        let thumb_bg;
        let thumb_fg;
        let clear = bg_a[0];

        if p.kind == ThemeKind::White {
            text = hsv(h1, 0.35, 0.15);
            muted = hsv(h1, 0.24, 0.42);
            heading = hsv(h1, 0.38, 0.13);
            hint = Color32::from_rgba_unmultiplied(
                hsv(h1, 0.25, 0.42).r(),
                hsv(h1, 0.25, 0.42).g(),
                hsv(h1, 0.25, 0.42).b(),
                120,
            );
            log_text = hsv(h1, 0.30, 0.22);
            solid_card = hsv(h1, 0.045, 0.985);
            solid_card_border = hsv(h1, 0.14, 0.80);
            solid_input = Color32::WHITE;
            solid_input_border = hsv(h1, 0.16, 0.76);
            solid_btn = hsv(h1, 0.10, 0.93);
            solid_btn_hover = hsv(h1, 0.12, 0.87);
            solid_btn_down = hsv(h1, 0.14, 0.80);
            solid_track = hsv(h1, 0.10, 0.89);
            solid_disabled = hsv(h1, 0.06, 0.94);
            modal_bg = hsv_a(h1, 0.07, 0.985, 252);
            modal_stroke = if glass {
                rgba(255, 255, 255, 235)
            } else {
                hsv(h1, 0.18, 0.76)
            };
            thumb_bg = [
                hsv(h1, 0.24, 0.92),
                hsv(h2, 0.26, 0.88),
                hsv(h1, 0.30, 0.86),
                hsv(h2, 0.30, 0.84),
            ];
            thumb_fg = rgba(text.r(), text.g(), text.b(), 205);
        } else if p.kind == ThemeKind::Black {
            // Чёрно-белая тёмная тема: все элементы строго в нейтральных серых тонах,
            // без синих/фиолетовых оттенков (диалоги, кнопки, поля, текст).
            text = Color32::from_rgb(242, 242, 246);
            muted = Color32::from_rgb(166, 166, 178);
            heading = Color32::WHITE;
            hint = rgba(118, 118, 130, 140);
            log_text = Color32::from_rgb(208, 208, 216);
            solid_card = Color32::from_rgb(22, 22, 26);
            solid_card_border = Color32::from_rgb(64, 64, 74);
            solid_input = Color32::from_rgb(13, 13, 17);
            solid_input_border = Color32::from_rgb(58, 58, 68);
            solid_btn = Color32::from_rgb(34, 34, 40);
            solid_btn_hover = Color32::from_rgb(50, 50, 58);
            solid_btn_down = Color32::from_rgb(26, 26, 32);
            solid_track = Color32::from_rgb(24, 24, 30);
            solid_disabled = Color32::from_rgb(20, 20, 24);
            modal_bg = if glass {
                rgba(22, 22, 26, 250)
            } else {
                rgba(14, 14, 18, 255)
            };
            modal_stroke = if glass {
                rgba(255, 255, 255, 70)
            } else {
                Color32::from_rgb(74, 74, 86)
            };
            thumb_bg = [
                Color32::from_rgb(48, 48, 58),
                Color32::from_rgb(38, 38, 46),
                Color32::from_rgb(28, 28, 34),
                Color32::from_rgb(40, 40, 50),
            ];
            thumb_fg = rgba(255, 255, 255, 225);
        } else {
            text = TEXT;
            muted = MUTED;
            heading = Color32::WHITE;
            hint = HINT;
            log_text = LOG_TEXT;
            solid_card = hsv(h1, 0.46, 0.22);
            solid_card_border = hsv(h1, 0.36, 0.46);
            solid_input = hsv(h1, 0.44, 0.16);
            solid_input_border = hsv(h1, 0.34, 0.44);
            solid_btn = hsv(h1, 0.38, 0.28);
            solid_btn_hover = hsv(h1, 0.38, 0.36);
            solid_btn_down = hsv(h1, 0.38, 0.22);
            solid_track = hsv(h1, 0.40, 0.21);
            solid_disabled = darken(hsv(h1, 0.38, 0.28), 0.45);
            modal_bg = if glass {
                hsv_a(h1, 0.58, 0.28, 252)
            } else {
                hsv_a(h1, 0.46, 0.20, 255)
            };
            modal_stroke = if glass {
                rgba(255, 255, 255, 78)
            } else {
                hsv(h1, 0.32, 0.50)
            };
            thumb_bg = [
                hsv(h1, 0.46, 0.34),
                hsv(h2, 0.44, 0.30),
                hsv(h1, 0.56, 0.22),
                hsv(h2, 0.56, 0.30),
            ];
            thumb_fg = rgba(255, 255, 255, 225);
        }

        Self {
            glass,
            light,
            gradient,
            anim,
            text,
            muted,
            heading,
            hint,
            log_text,
            bg_a,
            bg_b,
            c_primary,
            c_secondary,
            c_sky,
            c_tertiary,
            acc,
            acc_hover,
            acc_down,
            prog,
            solid_card,
            solid_card_border,
            solid_input,
            solid_input_border,
            solid_btn,
            solid_btn_hover,
            solid_btn_down,
            solid_track,
            solid_disabled,
            modal_bg,
            modal_stroke,
            thumb_bg,
            thumb_fg,
            clear,
        }
    }

    fn animate(&self) -> bool {
        self.anim != AnimStyle::Still
    }

    fn glow(&self, alpha: u8) -> Color32 {
        let c = lerp_color(self.c_primary, self.c_secondary, 0.5);
        rgba(c.r(), c.g(), c.b(), alpha)
    }

    /// Полупрозрачный вариант основного цвета текста (для подписей/иконок).
    fn soft_text(&self, alpha: u8) -> Color32 {
        rgba(self.text.r(), self.text.g(), self.text.b(), alpha)
    }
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
    theme: Option<usize>,
    gradient: Option<usize>,
    animation: Option<usize>,
    no_animation: bool,
    no_glass: bool,
    open_settings: bool,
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
                "--theme" => c.theme = take(&mut i).and_then(|v| v.parse().ok()),
                "--gradient" => c.gradient = take(&mut i).and_then(|v| v.parse().ok()),
                "--animation" => c.animation = take(&mut i).and_then(|v| v.parse().ok()),
                "--no-animation" => c.no_animation = true,
                "--no-glass" => c.no_glass = true,
                "--settings" => c.open_settings = true,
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
        6 => "M4A",
        _ => "4K",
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
    /// Открыт диалог настроек оформления
    show_settings: bool,
    // Оформление
    preset: usize,
    gradient_idx: usize,
    anim_idx: usize,
    glass: bool,
    theme: UiTheme,
    logo_serial: u32,
    icon_synced: bool,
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
        let settings_path = appdata_dir().join("settings.json");
        let settings = Settings::load(&settings_path);

        // Оформление: тема, анимация фона и стекло (параметры командной строки
        // имеют приоритет над сохранёнными настройками — для тестов).
        let preset = cli
            .theme
            .unwrap_or(settings.theme)
            .min(THEME_PRESETS.len() - 1);
        let glass = if cli.no_glass { false } else { settings.glass };
        let gradient_idx = cli
            .gradient
            .unwrap_or(settings.gradient)
            .min(GRADIENT_STYLES.len() - 1);
        // Старые файлы настроек хранили только флаг animate_bg (без выбора анимации)
        let anim_idx = if cli.no_animation {
            0
        } else {
            cli.animation
                .or(settings.animation)
                .unwrap_or(if settings.animate_bg { 1 } else { 0 })
                .min(ANIM_STYLES.len() - 1)
        };
        let theme = UiTheme::new(
            preset,
            glass,
            GRADIENT_STYLES[gradient_idx].1,
            ANIM_STYLES[anim_idx].1,
        );

        setup_fonts(&cc.egui_ctx);
        setup_style(&cc.egui_ctx, &theme);

        // Иконка-логотип (одна и та же для окна и для шапки), перекрашивается под тему
        let logo_img =
            egui::ColorImage::from_rgba_unmultiplied([128, 128], &render_logo_rgba(128, &theme));
        let logo_tex = cc
            .egui_ctx
            .load_texture("logo_0", logo_img, egui::TextureOptions::LINEAR);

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
            show_settings: cli.open_settings,
            preset,
            gradient_idx,
            anim_idx,
            glass,
            theme,
            logo_serial: 0,
            icon_synced: false,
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
            theme: self.preset,
            animate_bg: self.theme.animate(),
            glass: self.glass,
            gradient: self.gradient_idx,
            animation: Some(self.anim_idx),
        };
        s.save(&self.settings_path);
    }

    /// Применяет изменившиеся настройки оформления: пересчитывает цвета,
    /// стиль виджетов, перекрашивает иконку в шапке и иконку окна.
    fn refresh_theme(&mut self, ctx: &egui::Context) {
        self.theme = UiTheme::new(
            self.preset,
            self.glass,
            GRADIENT_STYLES[self.gradient_idx.min(GRADIENT_STYLES.len() - 1)].1,
            ANIM_STYLES[self.anim_idx.min(ANIM_STYLES.len() - 1)].1,
        );
        setup_style(ctx, &self.theme);
        self.logo_serial += 1;
        let img = egui::ColorImage::from_rgba_unmultiplied(
            [128, 128],
            &render_logo_rgba(128, &self.theme),
        );
        self.logo_tex = ctx.load_texture(
            format!("logo_{}", self.logo_serial),
            img,
            egui::TextureOptions::LINEAR,
        );
        let icon = make_icon(&self.theme);
        ctx.send_viewport_cmd(egui::ViewportCommand::Icon(Some(Arc::new(icon))));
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
        let final_ext = final_ext_for(qualities()[req.quality.min(qualities().len() - 1)].kind);
        if state.cancelled {
            // После отмены не оставляем в папке недокачанные куски и временные файлы
            cleanup_download_artifacts(&state.folder, &state.touched, final_ext, state.started);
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
                let carried = state.touched.clone();
                if self.start_download_now(req.clone(), queue_item, next) {
                    // Переносим список файлов прошлой попытки: если и повтор не удастся,
                    // уборка после ошибки удалит всё, что успело скачаться.
                    if let Some(Job::Download { state: ns, .. }) = &mut self.job {
                        for t in carried {
                            if !ns.touched.iter().any(|x| x == &t) {
                                ns.touched.push(t);
                            }
                        }
                    }
                    self.add_log(format!("↻ {friendly}"));
                    self.add_log(format!(
                        "↻ Повтор загрузки: попытка {next} из {}…",
                        MAX_AUTO_RETRIES + 1
                    ));
                    return;
                }
            }
            // Окончательная ошибка (после всех повторов) — в папке ничего не оставляем
            cleanup_download_artifacts(&state.folder, &state.touched, final_ext, state.started);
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
                Job::Download { pid, state, req, .. } => {
                    kill_tree(pid);
                    let final_ext = final_ext_for(qualities()[req.quality.min(qualities().len() - 1)].kind);
                    cleanup_download_artifacts(&state.folder, &state.touched, final_ext, state.started);
                }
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

    /// Своя рамка окна: у неразвёрнутого окна ловим края и углы, чтобы менять размер.
    fn handle_window_edges(&mut self, ctx: &egui::Context, full: Rect) {
        let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        if maximized {
            return;
        }
        let (pointer, pressed) = ctx.input(|i| (i.pointer.hover_pos(), i.pointer.primary_pressed()));
        let Some(p) = pointer else { return };
        if !full.contains(p) {
            return;
        }
        let m = 6.0;
        let west = p.x - full.left() < m;
        let east = full.right() - p.x < m;
        let north = p.y - full.top() < m;
        let south = full.bottom() - p.y < m;
        let (dir, cursor) = match (north, south, west, east) {
            (true, _, true, _) => (egui::viewport::ResizeDirection::NorthWest, CursorIcon::ResizeNwSe),
            (true, _, _, true) => (egui::viewport::ResizeDirection::NorthEast, CursorIcon::ResizeNeSw),
            (_, true, true, _) => (egui::viewport::ResizeDirection::SouthWest, CursorIcon::ResizeNeSw),
            (_, true, _, true) => (egui::viewport::ResizeDirection::SouthEast, CursorIcon::ResizeNwSe),
            (true, _, _, _) => (egui::viewport::ResizeDirection::North, CursorIcon::ResizeVertical),
            (_, true, _, _) => (egui::viewport::ResizeDirection::South, CursorIcon::ResizeVertical),
            (_, _, true, _) => (egui::viewport::ResizeDirection::West, CursorIcon::ResizeHorizontal),
            (_, _, _, true) => (egui::viewport::ResizeDirection::East, CursorIcon::ResizeHorizontal),
            _ => return,
        };
        ctx.set_cursor_icon(cursor);
        if pressed {
            ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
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
        let th = self.theme.clone();
        let mut open_settings = false;

        let input_frame = || {
            let (fill, stroke) = if th.glass {
                (rgba(255, 255, 255, 13), rgba(255, 255, 255, 52))
            } else {
                (th.solid_input, th.solid_input_border)
            };
            Frame::new()
                .fill(fill)
                .stroke(Stroke::new(1.0, stroke))
                .corner_radius(11)
                .inner_margin(Margin::symmetric(10, 6))
        };

        // ---- Шапка (она же заголовок окна: за свободное место можно тянуть окно) ----
        let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        let head_rect = ui.max_rect();
        let drag_rect = Rect::from_min_max(
            pos2(head_rect.left() - 18.0, 5.0),
            pos2(head_rect.right() + 18.0, head_rect.top() + 50.0),
        );
        let drag = ui.interact(
            drag_rect,
            egui::Id::unique("title_bar_drag"),
            Sense::click_and_drag(),
        );
        if drag.double_clicked() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
        } else if drag.drag_started() {
            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        let mut win_min = false;
        let mut win_toggle_max = false;
        let mut win_close = false;
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), 50.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                paint_logo(ui, &self.logo_tex, 46.0, &th);
                ui.add_space(4.0);
                ui.vertical(|ui| {
                    ui.add_space(1.0);
                    ui.label(
                        RichText::new("Скачать видео с YouTube")
                            .font(font_bold(23.5))
                            .color(th.heading),
                    );
                    ui.label(
                        RichText::new("Вставьте ссылку (Ctrl+V), выберите качество и нажмите «Скачать»")
                            .font(font_regular(12.5))
                            .color(th.muted),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    // Справа налево: кнопки окна, затем шестерёнка настроек и «Обновить yt-dlp»
                    if win_button(ui, WinBtn::Close, false, &th).clicked() {
                        win_close = true;
                    }
                    if win_button(ui, WinBtn::Maximize, maximized, &th).clicked() {
                        win_toggle_max = true;
                    }
                    if win_button(ui, WinBtn::Minimize, false, &th).clicked() {
                        win_min = true;
                    }
                    ui.add_space(8.0);
                    if gear_button(ui, 34.0, true, &th).clicked() {
                        open_settings = true;
                    }
                    ui.add_space(2.0);
                    if refresh_button(ui, "Обновить yt-dlp", self.job.is_none(), &th).clicked() {
                        self.start_deps(true);
                    }
                });
            },
        );
        if win_min {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
        if win_toggle_max {
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
        }
        if win_close {
            if self.is_downloading() && !self.allow_close {
                self.show_close_confirm = true;
            } else {
                self.pending_close = true;
            }
        }
        ui.add_space(8.0);

        // ---- Строка ссылки (стеклянная «пилюля») ----
        glass_area(ui, &th, 50.0, 25, Margin::symmetric(14, 7), |ui| {
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), ui.available_height()),
                Layout::left_to_right(Align::Center),
                |ui| {
                    paint_search_icon(ui, 18.0, edit, &th);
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
                        .text_color(if edit { th.text } else { th.soft_text(140) })
                        .hint_text(
                            RichText::new("https://www.youtube.com/watch?v=...")
                                .font(font_regular(15.0))
                                .color(th.hint),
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
                    if glass_button(ui, "Вставить", edit, btn_w, 32.0, 13.5, BtnIcon::Clipboard, &th)
                        .clicked()
                    {
                        self.paste_from_clipboard();
                    }
                },
            );
        });
        ui.add_space(8.0);

        // ---- Карточка видео ----
        glass_area(ui, &th, 108.0, 20, Margin::symmetric(10, 8), |ui| {
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), ui.available_height()),
                Layout::left_to_right(Align::Center),
                |ui| {
                    let (rect, pic_resp) =
                        ui.allocate_exact_size(Vec2::new(156.0, 88.0), Sense::click());
                    let pic_resp = pic_resp.on_hover_cursor(CursorIcon::PointingHand);
                    if pic_resp.clicked() {
                        retry_clicked = true;
                    }
                    let p = ui.painter_at(rect);
                    let cr = CornerRadius::same(12);
                    gradient_round_rect(
                        &p,
                        rect,
                        12.0,
                        th.thumb_bg[0],
                        th.thumb_bg[1],
                        th.thumb_bg[2],
                        th.thumb_bg[3],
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
                        p.circle_filled(c, 21.0, th.soft_text(22));
                        p.circle_stroke(c, 21.0, Stroke::new(1.2, th.soft_text(88)));
                        let pts = vec![
                            Pos2::new(c.x - 6.0, c.y - 10.0),
                            Pos2::new(c.x - 6.0, c.y + 10.0),
                            Pos2::new(c.x + 11.0, c.y),
                        ];
                        p.add(egui::Shape::convex_polygon(
                            pts,
                            th.thumb_fg,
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
                                th.muted,
                                None,
                            ),
                            InfoState::Loading => (
                                "Проверка ссылки…".into(),
                                "Получаем данные с YouTube".into(),
                                th.text,
                                None,
                            ),
                            InfoState::Error(e) => (
                                "Не удалось получить информацию".into(),
                                e.clone(),
                                STATUS_ERR,
                                None,
                            ),
                            InfoState::Loaded(m) => {
                                (m.title.clone(), m.meta.clone(), th.heading, Some(m.title.clone()))
                            }
                        };

                    ui.add_space(14.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(ui.available_width(), 88.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.add_space(17.0);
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
                            ui.add_space(5.0);
                            let r = ui
                                .add(
                                    Label::new(
                                        RichText::new(&meta).font(font_regular(12.5)).color(th.muted),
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
        ui.add_space(8.0);

        // ---- Параметры ----
        glass_area(ui, &th, 92.0, 20, Margin::symmetric(14, 9), |ui| {
            // Качество + переключатели
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), 32.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    field_label(ui, &th, "Качество", 62.0);
                    let names: Vec<&'static str> = qualities().iter().map(|q| q.name).collect();
                    let mut new_quality = self.quality;
                    ui.add_enabled_ui(edit, |ui| {
                        egui::ComboBox::from_id_salt("quality")
                            .width(286.0)
                            .height(190.0)
                            .selected_text(
                                RichText::new(names[self.quality.min(names.len() - 1)])
                                    .font(font_regular(14.0))
                                    .color(if edit { th.text } else { th.soft_text(140) }),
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
                    toggle_chip(ui, "Весь плейлист", &mut self.playlist, edit, time, &th);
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
                        &th,
                    );
                },
            );
            ui.add_space(5.0);
            // Папка
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), 33.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    field_label(ui, &th, "Папка", 62.0);
                    let bw = 104.0;
                    let te_w = (ui.available_width() - bw * 2.0 - 16.0).max(120.0);
                    let te = egui::TextEdit::singleline(&mut self.folder)
                        .id_salt("folder")
                        .frame(input_frame())
                        .desired_width(te_w)
                        .font(font_regular(14.0))
                        .text_color(if edit { th.text } else { th.soft_text(140) });
                    ui.add_enabled(edit, te);
                    if glass_button(ui, "Обзор…", edit, bw, 32.0, 13.5, BtnIcon::Folder, &th).clicked()
                    {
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
                        &th,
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
        ui.add_space(8.0);

        // ---- Кнопки действий и статус ----
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), 46.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                if accent_button(
                    ui,
                    "Скачать",
                    self.can_download(),
                    176.0,
                    46.0,
                    16.0,
                    BtnIcon::Download,
                    &th,
                )
                .clicked()
                {
                    self.start_download();
                }
                ui.add_space(4.0);
                if glass_button(
                    ui,
                    "В очередь",
                    self.can_enqueue(),
                    162.0,
                    46.0,
                    14.5,
                    BtnIcon::Plus,
                    &th,
                )
                .clicked()
                {
                    self.enqueue_current();
                    // сразу возвращаем фокус в поле ссылки — можно вставлять следующую (Ctrl+V)
                    self.focus_url_next = true;
                }
                ui.add_space(4.0);
                if glass_button(
                    ui,
                    "Отмена",
                    self.can_cancel(),
                    112.0,
                    46.0,
                    14.5,
                    BtnIcon::Close,
                    &th,
                )
                .clicked()
                {
                    self.request_cancel();
                }
                ui.add_space(6.0);
                let (st, kind, tip) = self.status_view();
                let color = match kind {
                    StatusKind::Normal => th.text,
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
                            lighten(th.c_primary, 0.15)
                        } else {
                            th.soft_text(200)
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
        ui.add_space(8.0);

        // ---- Прогресс ----
        paint_progress(ui, self.progress_fraction(), self.is_marquee(), time, &th);

        // ---- Очередь скачивания ----
        ui.add_space(8.0);
        self.draw_queue(ui, time);

        // ---- Журнал (занимает всё оставшееся место и растёт вместе с окном) ----
        ui.add_space(8.0);
        let log_h = ui.available_height().max(130.0);
        glass_area(ui, &th, log_h, 20, Margin::symmetric(12, 10), |ui| {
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
                                .color(th.soft_text(100)),
                        ));
                    } else {
                        for line in &self.log {
                            ui.add(Label::new(
                                RichText::new(line).font(font_mono(12.3)).color(th.log_text),
                            ));
                        }
                    }
                });
        });

        if retry_clicked {
            self.retry_info();
        }
        if open_settings {
            if let Some(id) = ctx.memory(|m| m.focused()) {
                ctx.memory_mut(|m| m.surrender_focus(id));
            }
            self.show_settings = true;
        }
    }

    /// Диалог первого запуска: спрашиваем разрешение, прежде чем что-либо скачивать.
    #[allow(deprecated)]
    fn draw_deps_modal(&mut self, ctx: &egui::Context) {
        if !self.show_deps_confirm {
            return;
        }
        let th = self.theme.clone();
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
                    .fill(th.modal_bg)
                    .stroke(Stroke::new(1.0, th.modal_stroke))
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
                        .color(th.heading),
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new(
                        "Для работы программе нужно один раз скачать компоненты (около 150 МБ): yt-dlp, FFmpeg и Deno.",
                    )
                    .font(font_regular(14.0))
                    .color(th.text),
                );
                ui.add_space(5.0);
                ui.label(
                    RichText::new(
                        "Они сохранятся в общую папку %LOCALAPPDATA%\\YouTubeDownloader\\bin и будут использоваться всеми копиями и версиями программы — при следующих запусках скачивать их заново не придётся. Нужен доступ в интернет.",
                    )
                    .font(font_regular(13.0))
                    .color(th.muted),
                );
                ui.add_space(12.0);
                ui.label(
                    RichText::new("Скачать компоненты и продолжить?")
                        .font(font_regular(14.0))
                        .color(th.text),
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
                        &th,
                    )
                    .clicked()
                    {
                        action = Some(true);
                    }
                    ui.add_space(4.0);
                    if glass_button(ui, "Выход", true, 112.0, 40.0, 14.0, BtnIcon::None, &th)
                        .clicked()
                    {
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
        let th = self.theme.clone();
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

        glass_area(ui, &th, 124.0, 20, Margin::symmetric(12, 8), |ui| {
            // Заголовок очереди
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), 20.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.label(
                        RichText::new("Очередь")
                            .font(font_bold(14.0))
                            .color(th.heading),
                    );
                    if total > 0 {
                        ui.add_space(2.0);
                        let mut info = format!("готово {finished} из {total}");
                        if pending > 0 {
                            info.push_str(&format!("  •  ожидает {pending}"));
                        }
                        ui.label(RichText::new(info).font(font_regular(12.0)).color(th.muted));
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if finished > 0 {
                            let l = ui.add(egui::Link::new(
                                RichText::new("Очистить завершённые")
                                    .font(font_regular(11.5))
                                    .color(th.muted),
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
            ui.add_space(4.0);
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
                                .color(th.soft_text(110)),
                        ));
                        return;
                    }
                    for (i, r) in rows.iter().enumerate() {
                        if i > 0 {
                            ui.add_space(3.0);
                        }
                        ui.allocate_ui_with_layout(
                            Vec2::new(ui.available_width(), 26.0),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                paint_queue_indicator(
                                    ui,
                                    r.status,
                                    r.percent as f32,
                                    r.cancelled_now,
                                    time,
                                    &th,
                                );
                                ui.add_space(6.0);
                                let right_w = 92.0;
                                let title_w = (ui.available_width() - right_w).max(100.0);
                                let title_color = match r.status {
                                    QueueStatus::Pending => th.soft_text(212),
                                    QueueStatus::Running => th.heading,
                                    QueueStatus::Done => th.soft_text(238),
                                    QueueStatus::Error => if th.light { Color32::from_rgb(190, 40, 62) } else { Color32::from_rgb(255, 186, 198) },
                                    QueueStatus::Cancelled => th.soft_text(165),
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
                                    Vec2::new(title_w, 26.0),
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
                                    } else if mini_close_button(ui, 20.0, "Убрать из очереди", &th).clicked() {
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
                                                    if th.light { th.c_primary } else { lighten(th.c_primary, 0.25) }
                                                },
                                            ),
                                        ));
                                    } else {
                                        ui.add(Label::new(
                                            RichText::new(r.qlabel)
                                                .font(font_regular(12.0))
                                                .color(th.muted),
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

    /// Окно настроек: цвет фона (тема), стиль градиента, анимация фона, стеклянные панели.
    /// Все изменения применяются сразу и сохраняются в settings.json.
    #[allow(deprecated)]
    fn draw_settings_modal(&mut self, ctx: &egui::Context) {
        if !self.show_settings {
            return;
        }
        let th = self.theme.clone();
        let time = ctx.input(|i| i.time) as f32;
        let screen = ctx.viewport_rect();
        let layer = egui::LayerId::new(egui::Order::Middle, egui::Id::new("settings_modal_dim"));
        ctx.layer_painter(layer).rect_filled(
            screen,
            CornerRadius::ZERO,
            Color32::from_black_alpha(if th.light { 70 } else { 110 }),
        );
        // Прозрачная область на переднем плане перехватывает клики по основному окну
        egui::Area::new(egui::Id::new("settings_blocker"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.left_top())
            .show(ctx, |ui| {
                ui.allocate_exact_size(screen.size(), Sense::click_and_drag());
            });

        let mut new_preset = self.preset;
        let mut new_grad = self.gradient_idx.min(GRADIENT_STYLES.len() - 1);
        let mut new_anim = self.anim_idx.min(ANIM_STYLES.len() - 1);
        let mut new_glass = self.glass;
        let mut close = false;
        let mut reset = false;

        egui::Window::new("settings_modal")
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .frame(
                Frame::new()
                    .fill(th.modal_bg)
                    .stroke(Stroke::new(1.0, th.modal_stroke))
                    .corner_radius(20)
                    .inner_margin(Margin::same(20))
                    .shadow(Shadow {
                        offset: [0, 12],
                        blur: 38,
                        spread: 0,
                        color: Color32::from_black_alpha(if th.light { 60 } else { 140 }),
                    }),
            )
            .show(ctx, |ui| {
                ui.set_width(452.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Настройки")
                            .font(font_bold(18.0))
                            .color(th.heading),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if mini_close_button(ui, 24.0, "Закрыть", &th).clicked() {
                            close = true;
                        }
                    });
                });
                ui.add_space(10.0);

                // ---- Цвет фона ----
                ui.label(
                    RichText::new("Цвет фона")
                        .font(font_regular(12.5))
                        .color(th.muted),
                );
                ui.add_space(6.0);
                let mut row = 0usize;
                while row < THEME_PRESETS.len() {
                    ui.horizontal(|ui| {
                        if theme_swatch_button(ui, row, new_preset == row, &th).clicked() {
                            new_preset = row;
                        }
                        if row + 1 < THEME_PRESETS.len()
                            && theme_swatch_button(ui, row + 1, new_preset == row + 1, &th)
                                .clicked()
                        {
                            new_preset = row + 1;
                        }
                    });
                    row += 2;
                    if row < THEME_PRESETS.len() {
                        ui.add_space(6.0);
                    }
                }
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Иконка в шапке и окне перекрашивается под выбранный цвет.")
                        .font(font_regular(11.5))
                        .color(th.muted),
                );

                // ---- Градиент фона ----
                ui.add_space(12.0);
                ui.label(
                    RichText::new("Градиент фона")
                        .font(font_regular(12.5))
                        .color(th.muted),
                );
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    for (i, (name, _)) in GRADIENT_STYLES.iter().enumerate() {
                        let mut on = new_grad == i;
                        if toggle_chip(ui, name, &mut on, true, time, &th).clicked() {
                            new_grad = i;
                        }
                    }
                });

                // ---- Анимация фона ----
                ui.add_space(12.0);
                ui.label(
                    RichText::new("Анимация фона")
                        .font(font_regular(12.5))
                        .color(th.muted),
                );
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    for (i, (name, _)) in ANIM_STYLES.iter().enumerate() {
                        let mut on = new_anim == i;
                        if toggle_chip(ui, name, &mut on, true, time, &th).clicked() {
                            new_anim = i;
                        }
                    }
                });
                ui.add_space(4.0);
                let anim_desc = match ANIM_STYLES[new_anim].1 {
                    AnimStyle::Still => "Статичный фон: без анимации и лишней нагрузки на видеокарту.",
                    AnimStyle::Flow => "Плавное переливание оттенков, лент и световых пятен.",
                    AnimStyle::Waves => "Волнообразное движение пятен, лент и полос фона.",
                    AnimStyle::Pulse => "Свечения плавно «дышат» — пульсация яркости и цвета.",
                    AnimStyle::Sparkles => "По фону летают и мерцают десятки частиц-искр.",
                };
                ui.label(
                    RichText::new(anim_desc)
                        .font(font_regular(11.5))
                        .color(th.muted),
                );

                // ---- Интерфейс ----
                ui.add_space(12.0);
                ui.label(
                    RichText::new("Интерфейс")
                        .font(font_regular(12.5))
                        .color(th.muted),
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    toggle_chip(ui, "Стеклянные панели", &mut new_glass, true, time, &th);
                });
                ui.add_space(4.0);
                ui.label(
                    RichText::new(if new_glass {
                        "Полупрозрачные панели с бликами — стиль «жидкое стекло»."
                    } else {
                        "Плотные матовые панели без прозрачности и бликов."
                    })
                    .font(font_regular(11.5))
                    .color(th.muted),
                );

                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    if accent_button(ui, "Готово", true, 132.0, 38.0, 14.5, BtnIcon::None, &th)
                        .clicked()
                    {
                        close = true;
                    }
                    ui.add_space(4.0);
                    if glass_button(
                        ui,
                        "Сбросить",
                        true,
                        128.0,
                        38.0,
                        13.5,
                        BtnIcon::Refresh,
                        &th,
                    )
                    .clicked()
                    {
                        reset = true;
                    }
                });
            });

        if reset {
            new_preset = 0;
            new_grad = 0;
            new_anim = 1;
            new_glass = true;
        }
        let mut changed = false;
        if new_preset != self.preset {
            self.preset = new_preset;
            changed = true;
        }
        if new_grad != self.gradient_idx {
            self.gradient_idx = new_grad;
            changed = true;
        }
        if new_anim != self.anim_idx {
            self.anim_idx = new_anim;
            changed = true;
        }
        if new_glass != self.glass {
            self.glass = new_glass;
            changed = true;
        }
        if changed {
            self.refresh_theme(ctx);
            self.save_settings_if_user();
        }
        if close {
            self.show_settings = false;
        }
    }

    #[allow(deprecated)]
    fn draw_close_modal(&mut self, ctx: &egui::Context) {
        if !self.show_close_confirm {
            return;
        }
        // Затемняем фон
        let th = self.theme.clone();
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
                    .fill(th.modal_bg)
                    .stroke(Stroke::new(1.0, th.modal_stroke))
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
                        .color(th.heading),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Прервать загрузку и закрыть программу?")
                        .font(font_regular(14.0))
                        .color(th.muted),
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
                        &th,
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
                    if glass_button(ui, "Остаться", true, 114.0, 40.0, 14.0, BtnIcon::None, &th)
                        .clicked()
                    {
                        self.show_close_confirm = false;
                    }
                });
            });
    }

    fn schedule_repaint(&self, ctx: &egui::Context) {
        // При анимированном фоне перерисовываем кадр ~30 раз в секунду; при статичном —
        // только пока идёт работа (загрузка, установка, открыт диалог).
        let busy = self.job.is_some()
            || self.thumb_pending
            || self.url_dirty_at.is_some()
            || self.show_close_confirm
            || self.show_deps_confirm
            || self.show_settings
            || self.exit_at.is_some()
            || self.cancel_at.is_some()
            || (self.screenshot_path.is_some() && !self.screenshot_done.load(Ordering::SeqCst));
        if self.theme.animate() || busy {
            let ms = if self.theme.animate() || self.is_marquee() {
                ANIM_FRAME_MS
            } else {
                80
            };
            ctx.request_repaint_after(Duration::from_millis(ms));
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if !self.icon_synced {
            // Синхронизируем иконку окна с выбранной темой (она могла отличаться от стандартной)
            self.icon_synced = true;
            let icon = make_icon(&self.theme);
            ctx.send_viewport_cmd(egui::ViewportCommand::Icon(Some(Arc::new(icon))));
        }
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
            && !self.show_settings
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
        self.handle_window_edges(&ctx, full);
        let time = ctx.input(|i| i.time) as f32;
        // Для статичного фона время «замораживается» на нуле
        let bg_time = if self.theme.animate() { time } else { 0.0 };
        let theme_snapshot = self.theme.clone();
        paint_background(ui.painter(), full, bg_time, &theme_snapshot);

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
        self.draw_settings_modal(&ctx);
        self.schedule_repaint(&ctx);
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        self.theme.clear.to_normalized_gamma_f32()
    }
}

// ---------------------------------------------------------------------------
//  Цветовые утилиты и градиентные формы
// ---------------------------------------------------------------------------

/// Перевод премультиплированного Color32 в непредумноженные компоненты (0..255).
fn straight_rgba(c: Color32) -> (f32, f32, f32, f32) {
    let a = c.a() as f32;
    if a <= 0.0 {
        return (0.0, 0.0, 0.0, 0.0);
    }
    let k = 255.0 / a;
    (
        (c.r() as f32 * k).min(255.0),
        (c.g() as f32 * k).min(255.0),
        (c.b() as f32 * k).min(255.0),
        a,
    )
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    // Интерполируем непредумноженные цвета (важно для полупрозрачных бликов и теней)
    let (ar, ag, ab, aa) = straight_rgba(a);
    let (br, bg, bb, ba) = straight_rgba(b);
    let r = ar + (br - ar) * t;
    let g = ag + (bg - ag) * t;
    let bl = ab + (bb - ab) * t;
    let al = aa + (ba - aa) * t;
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

fn particle_cfg(anim: AnimStyle) -> (usize, f32, f32) {
    // (количество, скорость дрейфа, скорость мерцания)
    match anim {
        AnimStyle::Still => (16, 0.0, 0.0),
        AnimStyle::Flow => (18, 1.0, 1.0),
        AnimStyle::Waves => (8, 1.4, 0.7),
        AnimStyle::Pulse => (14, 0.8, 1.6),
        AnimStyle::Sparkles => (64, 1.7, 2.1),
    }
}

fn paint_particles(
    painter: &egui::Painter,
    rect: Rect,
    t: f32,
    th: &UiTheme,
    count: usize,
    drift: f32,
    twinkle: f32,
) {
    let base = if th.light {
        th.c_primary
    } else {
        lighten(th.c_primary, 0.8)
    };
    for i in 0..count {
        let fi = i as f32;
        let fx = (fi * 0.618_034 + 0.045 * drift * (t * 0.14 + fi * 1.3).sin()).rem_euclid(1.0);
        let fy = (fi * 0.754_878 + 0.055 * drift * (t * 0.10 + fi * 1.9).cos()).rem_euclid(1.0);
        let r = if count > 30 {
            0.9 + (fi * 3.71).sin().abs() * 1.9
        } else {
            1.2 + (fi * 3.71).sin().abs() * 2.0
        };
        let tw = 0.5 + 0.5 * (t * 0.65 * twinkle + fi * 2.1).sin();
        let a = (10.0 + 60.0 * tw * tw) as u8;
        let a = if th.light { (a as f32 * 0.8) as u8 } else { a };
        painter.circle_filled(
            pos2(rect.left() + fx * rect.width(), rect.top() + fy * rect.height()),
            r,
            rgba(base.r(), base.g(), base.b(), a),
        );
    }
}

fn paint_background(painter: &egui::Painter, rect: Rect, t: f32, th: &UiTheme) {
    match th.gradient {
        GradientStyle::Aurora => paint_bg_aurora(painter, rect, t, th),
        GradientStyle::Linear => paint_bg_linear(painter, rect, t, th),
        GradientStyle::Radial => paint_bg_radial(painter, rect, t, th),
        GradientStyle::Waves => paint_bg_waves(painter, rect, t, th),
    }
    // Лёгкое затемнение к низу — для контраста журнала (только в тёмных темах)
    if !th.light {
        let dark = darken(th.clear, 0.35);
        let mut shade = egui::Mesh::default();
        shade.colored_vertex(rect.left_top(), rgba(dark.r(), dark.g(), dark.b(), 0));
        shade.colored_vertex(rect.right_top(), rgba(dark.r(), dark.g(), dark.b(), 0));
        shade.colored_vertex(rect.left_bottom(), rgba(dark.r(), dark.g(), dark.b(), 64));
        shade.colored_vertex(rect.right_bottom(), rgba(dark.r(), dark.g(), dark.b(), 64));
        shade.add_triangle(0, 1, 2);
        shade.add_triangle(2, 1, 3);
        painter.add(egui::Shape::mesh(shade));
    }
}

/// Градиент «Аврора»: многоцветные пятна, ленты и искры. Поддерживает все анимации.
fn paint_bg_aurora(painter: &egui::Painter, rect: Rect, t: f32, th: &UiTheme) {
    let phases = [0.0f32, 1.9, 3.4, 4.9];
    let mut cc = [Color32::BLACK; 4];
    for i in 0..4 {
        let k = 0.5 + 0.5 * (t * 0.20 + phases[i]).sin();
        cc[i] = lerp_color(th.bg_a[i], th.bg_b[i], k);
    }
    gradient_round_rect(painter, rect, 0.0, cc[0], cc[1], cc[2], cc[3]);

    let w = rect.width();
    let h = rect.height();
    let ls = if th.light { 0.55 } else { 1.0 };
    let violet = th.c_primary;
    let sky = th.c_sky;
    let magenta = th.c_tertiary;
    let blue_c = th.c_secondary;
    let indigo = lerp_color(violet, blue_c, 0.35);

    // Параметры движения/пульсации для выбранной анимации
    let (amp, pulse_amp, color_rate, strength_scale, rib_k) = match th.anim {
        AnimStyle::Still => (1.0, 0.0, 0.0, 1.0, 1.0),
        AnimStyle::Flow => (1.0, 0.10, 1.0, 1.0, 1.0),
        AnimStyle::Waves => (1.9, 0.06, 0.75, 0.95, 1.15),
        AnimStyle::Pulse => (0.5, 0.42, 2.0, 1.0, 0.75),
        AnimStyle::Sparkles => (0.8, 0.08, 0.55, 0.78, 0.8),
    };
    let pulse_freq = if th.anim == AnimStyle::Pulse { 2.1 } else { 1.25 };
    let strength = |base: f32, phase: f32| -> f32 {
        (base * strength_scale * ls * (1.0 + pulse_amp * (t * pulse_freq + phase).sin())).clamp(0.04, 0.95)
    };
    let motion = |seed: f32, bx: f32, by: f32, sx: f32, sy: f32| -> Pos2 {
        let (dx, dy) = match th.anim {
            AnimStyle::Still => (0.0, 0.0),
            AnimStyle::Flow => (sx * (t * 0.27 + seed).sin(), sy * (t * 0.21 + seed * 0.8).cos()),
            AnimStyle::Waves => (
                sx * 1.9 * (t * 0.50 + seed).sin(),
                sy * 1.9 * (t * 0.95 + seed * 1.6).sin(),
            ),
            AnimStyle::Pulse => (
                sx * 0.55 * (t * 0.40 + seed).sin(),
                sy * 0.55 * (t * 0.34 + seed * 0.8).cos(),
            ),
            AnimStyle::Sparkles => (
                sx * 0.8 * (t * 0.16 + seed).sin(),
                sy * 0.8 * (t * 0.13 + seed * 0.8).cos(),
            ),
        };
        pos2(rect.left() + w * (bx + dx), rect.top() + h * (by + dy))
    };

    // Две «авроральные» ленты
    paint_ribbon(
        painter, rect, t, 0.0, violet, sky, 0.32, 0.15 * amp, -0.16, 0.115, 0.056 * rib_k * ls,
    );
    paint_ribbon(
        painter, rect, t, 2.3, magenta, blue_c, 0.68, 0.13 * amp, 0.14, 0.105, 0.048 * rib_k * ls,
    );

    // Большие дышащие световые пятна
    let c1 = lerp_color(violet, sky, 0.5 + 0.5 * (t * 0.24 * color_rate + 0.6).sin());
    soft_glow(painter, motion(0.4, 0.80, 0.05, 0.10, 0.11), w * 0.52, c1, strength(0.58, 0.0), rect, 30);

    let c2 = lerp_color(blue_c, magenta, 0.5 + 0.5 * (t * 0.20 * color_rate + 2.2).sin());
    soft_glow(painter, motion(1.3, 0.06, 0.44, 0.10, 0.18), w * 0.44, c2, strength(0.40, 1.7), rect, 30);

    let c3 = lerp_color(magenta, indigo, 0.5 + 0.5 * (t * 0.19 * color_rate + 4.0).sin());
    soft_glow(painter, motion(2.6, 0.78, 0.98, 0.12, 0.05), w * 0.48, c3, strength(0.36, 3.1), rect, 30);

    let c4 = lerp_color(sky, indigo, 0.5 + 0.5 * (t * 0.21 * color_rate + 1.0).sin());
    soft_glow(painter, motion(3.9, 0.03, 1.0, 0.08, 0.02), w * 0.40, c4, strength(0.36, 4.4), rect, 30);

    // Блуждающий мягкий блик
    let c5 = lerp_color(
        lerp_color(violet, Color32::WHITE, 0.45),
        lerp_color(sky, Color32::WHITE, 0.35),
        0.5 + 0.5 * (t * 0.18 * color_rate).sin(),
    );
    let b5_strength = if th.anim == AnimStyle::Sparkles { 0.06 } else { 0.12 * ls };
    soft_glow(painter, motion(5.1, 0.52, 0.34, 0.24, 0.20), w * 0.18, c5, b5_strength, rect, 22);

    let (cnt, drift, twk) = particle_cfg(th.anim);
    paint_particles(painter, rect, t, th, cnt, drift, twk);
}

/// Градиент «Линейный»: плавный диагональный переход цветов + мягкие блики.
fn paint_bg_linear(painter: &egui::Painter, rect: Rect, t: f32, th: &UiTheme) {
    let w = rect.width();
    let h = rect.height();
    let ls = if th.light { 0.55 } else { 1.0 };
    let (ka, kb, pulse) = match th.anim {
        AnimStyle::Still => (0.35, 0.0, 0.0),
        AnimStyle::Flow => (
            0.5 + 0.5 * (t * 0.22).sin(),
            0.5 + 0.5 * (t * 0.16 + 1.2).sin(),
            0.0,
        ),
        AnimStyle::Waves => (
            0.5 + 0.5 * (t * 0.55).sin(),
            0.5 + 0.5 * (t * 0.42 + 1.2).sin(),
            0.0,
        ),
        AnimStyle::Pulse => (
            0.5 + 0.5 * (t * 0.30).sin(),
            0.5 + 0.5 * (t * 0.30 + 1.0).sin(),
            0.12 * (t * 1.6).sin(),
        ),
        AnimStyle::Sparkles => (
            0.5 + 0.5 * (t * 0.10).sin(),
            0.5 + 0.5 * (t * 0.08 + 1.2).sin(),
            0.0,
        ),
    };
    let a = lerp_color(th.bg_a[0], th.bg_b[0], ka);
    let b = lerp_color(th.bg_a[1], th.bg_b[1], kb);
    let c = lerp_color(th.bg_a[2], th.bg_b[2], ka * 0.5 + kb * 0.5);
    let d = lerp_color(th.bg_a[3], th.bg_b[3], kb);
    let (tl, tr, bl, br) = if pulse.abs() > 0.001 {
        (
            lerp_color(a, th.bg_b[3], pulse * 2.0),
            lerp_color(b, th.bg_a[0], pulse.abs()),
            lerp_color(c, th.bg_b[1], pulse * 2.0),
            lerp_color(d, th.bg_a[2], pulse.abs()),
        )
    } else {
        (a, b, c, d)
    };
    gradient_round_rect(painter, rect, 0.0, tl, tr, bl, br);

    // Блуждающее световое пятно
    let (gx, gy, gs) = match th.anim {
        AnimStyle::Still => (0.72, 0.18, 0.60),
        AnimStyle::Flow => (
            0.72 + 0.16 * (t * 0.18).sin(),
            0.18 + 0.22 * (t * 0.14).cos(),
            0.65 + 0.10 * (t * 0.30).sin(),
        ),
        AnimStyle::Waves => (
            0.5 + 0.38 * (t * 0.35).sin(),
            0.42 + 0.30 * (t * 0.70).sin(),
            0.62 + 0.12 * (t * 0.70).cos(),
        ),
        AnimStyle::Pulse => (
            0.62 + 0.05 * (t * 0.20).sin(),
            0.28,
            0.55 + 0.22 * (t * 0.80).sin(),
        ),
        AnimStyle::Sparkles => (
            0.68 + 0.08 * (t * 0.10).sin(),
            0.22 + 0.08 * (t * 0.08).cos(),
            0.58,
        ),
    };
    let cg = lerp_color(th.c_primary, th.c_secondary, 0.5 + 0.5 * (t * 0.20).sin());
    soft_glow(
        painter,
        pos2(rect.left() + w * gx, rect.top() + h * gy),
        w * gs,
        cg,
        if th.anim == AnimStyle::Still { 0.30 } else { 0.36 } * ls,
        rect,
        30,
    );
    // Второй блик снизу-слева
    let cg2 = lerp_color(th.c_tertiary, th.c_sky, 0.5 + 0.5 * (t * 0.17 + 1.0).sin());
    let (g2x, g2y) = match th.anim {
        AnimStyle::Still => (0.12, 0.86),
        AnimStyle::Waves => (
            0.25 + 0.30 * (t * 0.40 + 1.5).sin(),
            0.82 + 0.10 * (t * 0.80).sin(),
        ),
        _ => (
            0.12 + 0.08 * (t * 0.15 + 1.0).sin(),
            0.86 + 0.06 * (t * 0.12).cos(),
        ),
    };
    soft_glow(
        painter,
        pos2(rect.left() + w * g2x, rect.top() + h * g2y),
        w * 0.50,
        cg2,
        0.26 * ls,
        rect,
        28,
    );

    let (cnt, drift, twk) = particle_cfg(th.anim);
    paint_particles(painter, rect, t, th, cnt, drift, twk);
}

/// Градиент «Радиальный»: свечение из центра, пульсирующее и движущееся.
fn paint_bg_radial(painter: &egui::Painter, rect: Rect, t: f32, th: &UiTheme) {
    let w = rect.width();
    let h = rect.height();
    let ls = if th.light { 0.55 } else { 1.0 };
    let base = lerp_color(th.bg_a[0], th.bg_b[0], 0.5 + 0.5 * (t * 0.15).sin());
    painter.rect_filled(rect, CornerRadius::ZERO, base);
    let (cx, cy, rs) = match th.anim {
        AnimStyle::Still => (0.5, 0.42, 0.85),
        AnimStyle::Flow => (
            0.5 + 0.10 * (t * 0.22).sin(),
            0.40 + 0.08 * (t * 0.17).cos(),
            0.82 + 0.06 * (t * 0.30).sin(),
        ),
        AnimStyle::Waves => (
            0.5 + 0.26 * (t * 0.45).sin(),
            0.42 + 0.16 * (t * 0.80 + 0.5).sin(),
            0.80 + 0.10 * (t * 0.60).cos(),
        ),
        AnimStyle::Pulse => (
            0.5,
            0.42,
            0.60 + 0.32 * (0.5 + 0.5 * (t * 1.5).sin()),
        ),
        AnimStyle::Sparkles => (
            0.5 + 0.06 * (t * 0.12).sin(),
            0.42 + 0.05 * (t * 0.10).cos(),
            0.85,
        ),
    };
    let c_core = lerp_color(th.c_primary, th.c_secondary, 0.5 + 0.5 * (t * 0.22).sin());
    let center = pos2(rect.left() + w * cx, rect.top() + h * cy);
    // Внешний мягкий ореол
    let c_halo = lerp_color(
        th.c_secondary,
        th.c_tertiary,
        0.5 + 0.5 * (t * 0.18 + 2.0).sin(),
    );
    soft_glow(painter, center, w * 0.95 * rs, c_halo, 0.36 * ls, rect, 34);
    // Яркое ядро
    let core_strength = if th.anim == AnimStyle::Pulse { 0.72 } else { 0.60 };
    soft_glow(painter, center, w * 0.55 * rs, c_core, core_strength * ls, rect, 32);
    // Смещённое пятно-акцент
    let (ox, oy) = match th.anim {
        AnimStyle::Still => (0.22, 0.78),
        AnimStyle::Waves => (
            0.25 + 0.35 * (t * 0.50 + 2.0).sin(),
            0.72 + 0.18 * (t * 0.60 + 1.0).sin(),
        ),
        _ => (
            0.22 + 0.12 * (t * 0.20 + 2.0).sin(),
            0.78 + 0.10 * (t * 0.16 + 1.0).cos(),
        ),
    };
    soft_glow(
        painter,
        pos2(rect.left() + w * ox, rect.top() + h * oy),
        w * 0.42,
        th.c_tertiary,
        0.30 * ls,
        rect,
        28,
    );
    let (cnt, drift, twk) = particle_cfg(th.anim);
    paint_particles(painter, rect, t, th, cnt, drift, twk);
}

/// Градиент «Волны»: горизонтальные волнообразные полосы-градиенты.
fn paint_bg_waves(painter: &egui::Painter, rect: Rect, t: f32, th: &UiTheme) {
    let w = rect.width();
    let h = rect.height();
    let ls = if th.light { 0.7 } else { 1.0 };
    let base_top = lerp_color(th.bg_a[0], th.bg_b[1], 0.40);
    let base_bot = lerp_color(th.bg_a[2], th.bg_b[2], 0.65);
    gradient_round_rect(painter, rect, 0.0, base_top, base_top, base_bot, base_bot);

    let speed = match th.anim {
        AnimStyle::Still => 0.0,
        AnimStyle::Flow => 0.55,
        AnimStyle::Waves => 1.25,
        AnimStyle::Pulse => 0.45,
        AnimStyle::Sparkles => 0.35,
    };
    let pulse_amp = if th.anim == AnimStyle::Pulse { 0.40 } else { 0.0 };
    for i in 0..5 {
        let fi = i as f32;
        let col = match i {
            0 => th.c_primary,
            1 => th.c_tertiary,
            2 => th.c_sky,
            3 => th.c_secondary,
            _ => lerp_color(th.c_primary, th.c_tertiary, 0.5),
        };
        let base_y = 0.12 + fi * 0.19;
        let strength = (0.035 + 0.018 * ((fi * 1.7).sin().abs()))
            * (1.0 + pulse_amp * (t * 1.6 + fi).sin())
            * ls;
        let segs = 12usize;
        for k in 0..segs {
            let u = k as f32 / (segs - 1) as f32;
            let x = rect.left() + w * (-0.12 + 1.24 * u + 0.05 * (t * speed * 0.35 + fi).sin());
            let wave = (u * 4.2 + fi * 1.3 + t * speed * 1.3).sin()
                + 0.5 * (u * 7.5 - t * speed * 0.8 + fi * 2.1).sin();
            let y = rect.top()
                + h * (base_y + 0.085 * wave + 0.02 * (t * speed * 0.5 + fi * 0.7).cos());
            let r = w * (0.10 + 0.028 * ((u * 5.0 + fi + t * speed * 0.5).sin().abs()));
            let c = lerp_color(
                col,
                lerp_color(col, Color32::WHITE, 0.35),
                0.5 + 0.5 * (u * 1.4 + t * speed * 0.4 + fi).sin(),
            );
            soft_glow(painter, pos2(x, y), r, c, strength, rect, 14);
        }
    }
    let (cnt, drift, twk) = particle_cfg(th.anim);
    paint_particles(painter, rect, t, th, cnt, drift, twk);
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

// ---------------------------------------------------------------------------
//  «Жидкое стекло»: панели, кнопки, переключатели
// ---------------------------------------------------------------------------

/// Стеклянная панель с фиксированной высотой; содержимое рисуется ПОВЕРХ стекла.
fn glass_area<R>(
    ui: &mut egui::Ui,
    th: &UiTheme,
    height: f32,
    radius: u8,
    margin: Margin,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, height), Sense::hover());
    paint_glass(ui.painter(), rect, radius, th);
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

fn paint_glass(painter: &egui::Painter, rect: Rect, radius: u8, th: &UiTheme) {
    let cr = CornerRadius::same(radius);
    let rad = radius as f32;
    // Глубокая мягкая тень под панелью
    painter.add(
        Shadow {
            offset: [0, 12],
            blur: 30,
            spread: 0,
            color: Color32::from_black_alpha(if th.light {
                46
            } else if th.glass {
                82
            } else {
                96
            }),
        }
        .as_shape(rect, cr),
    );
    if th.glass && th.light {
        // Светлое «матовое стекло»: полупрозрачная белая панель с бликами
        painter.rect_filled(rect, cr, rgba(255, 255, 255, 118));
        gradient_round_rect(
            painter,
            rect.shrink(0.5),
            (rad - 0.5).max(0.0),
            rgba(255, 255, 255, 165),
            rgba(255, 255, 255, 70),
            rgba(255, 255, 255, 85),
            rgba(255, 255, 255, 40),
        );
        painter.rect_stroke(
            rect,
            cr,
            Stroke::new(1.0, rgba(255, 255, 255, 230)),
            StrokeKind::Inside,
        );
        let hl = Rect::from_min_max(
            pos2(rect.left() + rad, rect.top() + 1.0),
            pos2(rect.right() - rad, rect.top() + 2.4),
        );
        if hl.width() > 8.0 {
            gradient_round_rect(
                painter,
                hl,
                0.7,
                rgba(255, 255, 255, 242),
                rgba(255, 255, 255, 120),
                rgba(255, 255, 255, 180),
                rgba(255, 255, 255, 60),
            );
        }
        return;
    }
    if !th.glass {
        // Режим без стекла: плотная матовая панель в тонах темы, без бликов и прозрачности
        painter.rect_filled(rect, cr, th.solid_card);
        gradient_round_rect(
            painter,
            rect.shrink(0.5),
            (rad - 0.5).max(0.0),
            lighten(th.solid_card, 0.045),
            lighten(th.solid_card, 0.015),
            darken(th.solid_card, 0.04),
            darken(th.solid_card, 0.09),
        );
        painter.rect_stroke(
            rect,
            cr,
            Stroke::new(1.0, th.solid_card_border),
            StrokeKind::Inside,
        );
        return;
    }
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
        th.glow(0),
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
    th: &UiTheme,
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
        // Сияние вокруг кнопки (в цветах темы)
        let glow_a = if hovered { 190 } else { 132 };
        painter.add(
            Shadow {
                offset: [0, 6],
                blur: if hovered { 30 } else { 24 },
                spread: 1,
                color: th.glow(glow_a),
            }
            .as_shape(rect, cr),
        );
        // Градиент акцентной кнопки из темы
        let c = if pressed {
            th.acc_down
        } else if hovered {
            th.acc_hover
        } else {
            th.acc
        };
        gradient_round_rect(painter, rect, rad, c[0], c[1], c[2], c[3]);
        if th.glass {
            // Верхний глянцевый блик — только в режиме «жидкое стекло»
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
        }
        painter.rect_stroke(
            rect,
            cr,
            Stroke::new(1.0, rgba(255, 255, 255, if th.glass { 118 } else { 70 })),
            StrokeKind::Inside,
        );
        fg = Color32::WHITE;
    } else if !enabled {
        if th.glass && th.light {
            painter.rect_filled(rect, cr, rgba(255, 255, 255, 78));
            painter.rect_stroke(
                rect,
                cr,
                Stroke::new(1.0, rgba(255, 255, 255, 170)),
                StrokeKind::Inside,
            );
        } else if th.glass {
            painter.rect_filled(rect, cr, rgba(255, 255, 255, 10));
            painter.rect_stroke(
                rect,
                cr,
                Stroke::new(1.0, rgba(255, 255, 255, 30)),
                StrokeKind::Inside,
            );
        } else {
            painter.rect_filled(rect, cr, th.solid_disabled);
            painter.rect_stroke(
                rect,
                cr,
                Stroke::new(1.0, th.solid_input_border),
                StrokeKind::Inside,
            );
        }
        fg = th.soft_text(105);
    } else if th.glass && th.light {
        // Светлая стеклянная кнопка: белая матовая, тёмный текст
        if hovered && !pressed {
            painter.add(
                Shadow {
                    offset: [0, 3],
                    blur: 14,
                    spread: 0,
                    color: Color32::from_black_alpha(36),
                }
                .as_shape(rect, cr),
            );
        }
        let (tl, tr, bl, br) = if pressed {
            (
                rgba(255, 255, 255, 120),
                rgba(255, 255, 255, 90),
                rgba(255, 255, 255, 110),
                rgba(255, 255, 255, 80),
            )
        } else if hovered {
            (
                rgba(255, 255, 255, 238),
                rgba(255, 255, 255, 194),
                rgba(255, 255, 255, 214),
                rgba(255, 255, 255, 172),
            )
        } else {
            (
                rgba(255, 255, 255, 206),
                rgba(255, 255, 255, 150),
                rgba(255, 255, 255, 176),
                rgba(255, 255, 255, 130),
            )
        };
        gradient_round_rect(painter, rect, rad, tl, tr, bl, br);
        painter.rect_stroke(
            rect,
            cr,
            Stroke::new(1.0, rgba(255, 255, 255, if hovered { 250 } else { 212 })),
            StrokeKind::Inside,
        );
        fg = th.text;
    } else if th.glass {
        // Стеклянная кнопка
        if hovered && !pressed {
            painter.add(
                Shadow {
                    offset: [0, 3],
                    blur: 16,
                    spread: 0,
                    color: th.glow(88),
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
                th.glow(24),
            )
        } else {
            (
                rgba(255, 255, 255, 32),
                rgba(255, 255, 255, 12),
                rgba(255, 255, 255, 22),
                th.glow(10),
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
    } else {
        // Плотная (не стеклянная) кнопка в тонах темы
        let base = if pressed {
            th.solid_btn_down
        } else if hovered {
            th.solid_btn_hover
        } else {
            th.solid_btn
        };
        gradient_round_rect(
            painter,
            rect,
            rad,
            lighten(base, 0.06),
            base,
            base,
            darken(base, 0.07),
        );
        painter.rect_stroke(
            rect,
            cr,
            Stroke::new(
                1.0,
                if hovered {
                    lighten(th.solid_input_border, 0.18)
                } else {
                    th.solid_input_border
                },
            ),
            StrokeKind::Inside,
        );
        fg = th.text;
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
    th: &UiTheme,
) -> egui::Response {
    pill_button(ui, text, BtnStyle::Primary, enabled, width, height, font_size, true, icon, th)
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
    th: &UiTheme,
) -> egui::Response {
    pill_button(ui, text, BtnStyle::Glass, enabled, width, height, font_size, false, icon, th)
}

/// Кнопка-пилюля с иконкой обновления и автоматической шириной.
fn refresh_button(ui: &mut egui::Ui, text: &str, enabled: bool, th: &UiTheme) -> egui::Response {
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
        th,
    )
}

/// Круглая кнопка с шестерёнкой — открывает настройки.
fn gear_button(ui: &mut egui::Ui, size: f32, enabled: bool, th: &UiTheme) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let id = ui.scope_id().with(("gear_btn", rect.min.x.to_bits(), rect.min.y.to_bits()));
    let resp = ui.interact(rect, id, if enabled { Sense::click() } else { Sense::hover() });
    let hovered = enabled && resp.hovered();
    let pressed = enabled && resp.is_pointer_button_down_on();
    let rad = size / 2.0;
    let cr = CornerRadius::same(rad.round() as u8);
    let p = ui.painter();
    let fill;
    if !enabled {
        fill = if th.glass && th.light {
            rgba(255, 255, 255, 76)
        } else if th.glass {
            rgba(255, 255, 255, 10)
        } else {
            th.solid_disabled
        };
        p.rect_filled(rect, cr, fill);
        let stc = if th.glass && th.light {
            rgba(255, 255, 255, 170)
        } else if th.glass {
            rgba(255, 255, 255, 28)
        } else {
            th.solid_input_border
        };
        p.rect_stroke(rect, cr, Stroke::new(1.0, stc), StrokeKind::Inside);
    } else if th.glass && th.light {
        let (tl, tr, bl, br) = if pressed {
            (rgba(255, 255, 255, 120), rgba(255, 255, 255, 90), rgba(255, 255, 255, 110), rgba(255, 255, 255, 80))
        } else if hovered {
            (rgba(255, 255, 255, 238), rgba(255, 255, 255, 194), rgba(255, 255, 255, 214), rgba(255, 255, 255, 172))
        } else {
            (rgba(255, 255, 255, 206), rgba(255, 255, 255, 150), rgba(255, 255, 255, 176), rgba(255, 255, 255, 130))
        };
        gradient_round_rect(p, rect, rad, tl, tr, bl, br);
        p.rect_stroke(
            rect,
            cr,
            Stroke::new(1.0, rgba(255, 255, 255, if hovered { 250 } else { 212 })),
            StrokeKind::Inside,
        );
    } else if th.glass {
        if hovered && !pressed {
            p.add(
                Shadow {
                    offset: [0, 3],
                    blur: 16,
                    spread: 0,
                    color: th.glow(88),
                }
                .as_shape(rect, cr),
            );
        }
        let (tl, tr, bl, br) = if pressed {
            (rgba(255, 255, 255, 20), rgba(255, 255, 255, 12), rgba(255, 255, 255, 16), rgba(255, 255, 255, 8))
        } else if hovered {
            (rgba(255, 255, 255, 50), rgba(255, 255, 255, 24), rgba(255, 255, 255, 38), th.glow(24))
        } else {
            (rgba(255, 255, 255, 32), rgba(255, 255, 255, 12), rgba(255, 255, 255, 22), th.glow(10))
        };
        gradient_round_rect(p, rect, rad, tl, tr, bl, br);
        p.rect_stroke(
            rect,
            cr,
            Stroke::new(1.0, rgba(255, 255, 255, if hovered { 112 } else { 62 })),
            StrokeKind::Inside,
        );
    } else {
        let base = if pressed {
            th.solid_btn_down
        } else if hovered {
            th.solid_btn_hover
        } else {
            th.solid_btn
        };
        gradient_round_rect(p, rect, rad, lighten(base, 0.06), base, base, darken(base, 0.07));
        p.rect_stroke(
            rect,
            cr,
            Stroke::new(
                1.0,
                if hovered {
                    lighten(th.solid_input_border, 0.18)
                } else {
                    th.solid_input_border
                },
            ),
            StrokeKind::Inside,
        );
    }
    // Шестерёнка
    let c = rect.center();
    let col = if enabled {
        if th.light {
            th.text
        } else {
            Color32::WHITE
        }
    } else {
        th.soft_text(100)
    };
    for i in 0..8 {
        let a = i as f32 * std::f32::consts::TAU / 8.0 + 0.2;
        let p1 = pos2(c.x + 5.2 * a.cos(), c.y + 5.2 * a.sin());
        let p2 = pos2(c.x + 8.1 * a.cos(), c.y + 8.1 * a.sin());
        p.line_segment([p1, p2], Stroke::new(2.3, col));
    }
    p.circle_stroke(c, 5.0, Stroke::new(1.9, col));
    p.circle_stroke(c, 1.7, Stroke::new(1.7, col));
    if enabled {
        resp.on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text("Настройки")
    } else {
        resp
    }
}

#[derive(Clone, Copy, PartialEq)]
enum WinBtn {
    Minimize,
    Maximize,
    Close,
}

/// Кнопка управления окном (свернуть / развернуть / закрыть) в стиле программы.
/// Рисуется вместо стандартной рамки Windows.
fn win_button(ui: &mut egui::Ui, kind: WinBtn, maximized: bool, th: &UiTheme) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(32.0, 28.0), Sense::hover());
    let id = ui.scope_id().with(("win_btn", kind as u8, rect.min.x.to_bits(), rect.min.y.to_bits()));
    let resp = ui.interact(rect, id, Sense::click());
    let hovered = resp.hovered();
    let pressed = resp.is_pointer_button_down_on();
    let cr = CornerRadius::same(9);
    let p = ui.painter();
    let is_close = kind == WinBtn::Close;
    if hovered && is_close {
        let base = if pressed {
            Color32::from_rgb(166, 46, 68)
        } else {
            Color32::from_rgb(212, 62, 88)
        };
        p.rect_filled(rect, cr, base);
        p.rect_stroke(
            rect,
            cr,
            Stroke::new(1.0, rgba(255, 205, 214, 130)),
            StrokeKind::Inside,
        );
    } else if th.glass && th.light {
        let a = if pressed { 135 } else if hovered { 242 } else { 188 };
        gradient_round_rect(
            p,
            rect,
            9.0,
            rgba(255, 255, 255, a),
            rgba(255, 255, 255, (a as f32 * 0.76) as u8),
            rgba(255, 255, 255, (a as f32 * 0.88) as u8),
            rgba(255, 255, 255, (a as f32 * 0.64) as u8),
        );
        p.rect_stroke(
            rect,
            cr,
            Stroke::new(1.0, rgba(255, 255, 255, if hovered { 252 } else { 210 })),
            StrokeKind::Inside,
        );
    } else if th.glass {
        if hovered && !pressed {
            p.add(
                Shadow {
                    offset: [0, 3],
                    blur: 14,
                    spread: 0,
                    color: th.glow(80),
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
                rgba(255, 255, 255, 52),
                rgba(255, 255, 255, 24),
                rgba(255, 255, 255, 38),
                th.glow(24),
            )
        } else {
            (
                rgba(255, 255, 255, 26),
                rgba(255, 255, 255, 10),
                rgba(255, 255, 255, 18),
                th.glow(8),
            )
        };
        gradient_round_rect(p, rect, 9.0, tl, tr, bl, br);
        p.rect_stroke(
            rect,
            cr,
            Stroke::new(1.0, rgba(255, 255, 255, if hovered { 112 } else { 54 })),
            StrokeKind::Inside,
        );
    } else {
        let base = if pressed {
            th.solid_btn_down
        } else if hovered {
            th.solid_btn_hover
        } else {
            th.solid_btn
        };
        gradient_round_rect(p, rect, 9.0, lighten(base, 0.06), base, base, darken(base, 0.07));
        p.rect_stroke(
            rect,
            cr,
            Stroke::new(
                1.0,
                if hovered {
                    lighten(th.solid_input_border, 0.18)
                } else {
                    th.solid_input_border
                },
            ),
            StrokeKind::Inside,
        );
    }
    let col = if is_close && hovered {
        Color32::WHITE
    } else if th.light {
        th.text
    } else {
        Color32::WHITE
    };
    let c = rect.center();
    let s = Stroke::new(1.6, col);
    match kind {
        WinBtn::Minimize => {
            p.line_segment([pos2(c.x - 5.0, c.y + 0.5), pos2(c.x + 5.0, c.y + 0.5)], s);
        }
        WinBtn::Maximize => {
            if maximized {
                // Значок «восстановить»: передний квадрат и видимая часть заднего
                let front = Rect::from_min_max(pos2(c.x - 1.5, c.y - 5.0), pos2(c.x + 5.0, c.y + 1.5));
                p.rect_stroke(front, CornerRadius::same(1), s, StrokeKind::Inside);
                p.add(egui::Shape::line(
                    vec![
                        pos2(c.x - 1.5, c.y - 1.5),
                        pos2(c.x - 5.0, c.y - 1.5),
                        pos2(c.x - 5.0, c.y + 5.0),
                        pos2(c.x + 1.5, c.y + 5.0),
                        pos2(c.x + 1.5, c.y + 1.5),
                    ],
                    s,
                ));
            } else {
                let r = Rect::from_center_size(c, Vec2::splat(9.6));
                p.rect_stroke(r, CornerRadius::same(1), s, StrokeKind::Inside);
            }
        }
        WinBtn::Close => {
            let d = 4.6;
            p.line_segment([pos2(c.x - d, c.y - d), pos2(c.x + d, c.y + d)], s);
            p.line_segment([pos2(c.x + d, c.y - d), pos2(c.x - d, c.y + d)], s);
        }
    }
    resp.on_hover_cursor(CursorIcon::PointingHand)
}

/// Стеклянный переключатель-«чип» с круглым индикатором.
fn toggle_chip(
    ui: &mut egui::Ui,
    text: &str,
    on: &mut bool,
    enabled: bool,
    time: f32,
    th: &UiTheme,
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
        let glow_a = (if hovered { 150 } else { 112 } + (8.0 * (time * 2.0).sin()) as u8).min(255);
        p.add(
            Shadow {
                offset: [0, 3],
                blur: 16,
                spread: 0,
                color: th.glow(glow_a),
            }
            .as_shape(rect, cr),
        );
        let c = if pressed {
            th.acc_down
        } else if hovered {
            th.acc_hover
        } else {
            th.acc
        };
        gradient_round_rect(p, rect, rad, c[0], c[1], c[2], c[3]);
        if th.glass {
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
        }
        p.rect_stroke(
            rect,
            cr,
            Stroke::new(1.0, rgba(255, 255, 255, if th.glass { 132 } else { 80 })),
            StrokeKind::Inside,
        );
    } else if !enabled {
        if th.glass && th.light {
            p.rect_filled(rect, cr, rgba(255, 255, 255, 66));
            p.rect_stroke(
                rect,
                cr,
                Stroke::new(1.0, rgba(255, 255, 255, 150)),
                StrokeKind::Inside,
            );
        } else if th.glass {
            p.rect_filled(rect, cr, rgba(255, 255, 255, 7));
            p.rect_stroke(
                rect,
                cr,
                Stroke::new(1.0, rgba(255, 255, 255, 28)),
                StrokeKind::Inside,
            );
        } else {
            p.rect_filled(rect, cr, th.solid_disabled);
            p.rect_stroke(
                rect,
                cr,
                Stroke::new(1.0, th.solid_input_border),
                StrokeKind::Inside,
            );
        }
    } else if th.glass && th.light {
        let (tl, tr, bl, br) = if pressed {
            (
                rgba(255, 255, 255, 120),
                rgba(255, 255, 255, 90),
                rgba(255, 255, 255, 110),
                rgba(255, 255, 255, 80),
            )
        } else if hovered {
            (
                rgba(255, 255, 255, 238),
                rgba(255, 255, 255, 194),
                rgba(255, 255, 255, 214),
                rgba(255, 255, 255, 172),
            )
        } else {
            (
                rgba(255, 255, 255, 206),
                rgba(255, 255, 255, 150),
                rgba(255, 255, 255, 176),
                rgba(255, 255, 255, 130),
            )
        };
        gradient_round_rect(p, rect, rad, tl, tr, bl, br);
        p.rect_stroke(
            rect,
            cr,
            Stroke::new(1.0, rgba(255, 255, 255, if hovered { 250 } else { 212 })),
            StrokeKind::Inside,
        );
    } else if th.glass {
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
                th.glow(22),
            )
        } else {
            (
                rgba(255, 255, 255, 26),
                rgba(255, 255, 255, 10),
                rgba(255, 255, 255, 18),
                th.glow(8),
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
    } else {
        let base = if pressed {
            th.solid_btn_down
        } else if hovered {
            th.solid_btn_hover
        } else {
            th.solid_btn
        };
        gradient_round_rect(p, rect, rad, lighten(base, 0.06), base, base, darken(base, 0.07));
        p.rect_stroke(
            rect,
            cr,
            Stroke::new(
                1.0,
                if hovered {
                    lighten(th.solid_input_border, 0.18)
                } else {
                    th.solid_input_border
                },
            ),
            StrokeKind::Inside,
        );
    }

    // Круглый индикатор
    let c = pos2(rect.left() + pad_l + dot / 2.0, rect.center().y);
    let ring = if active {
        rgba(255, 255, 255, 190)
    } else if enabled {
        if th.light {
            th.soft_text(165)
        } else {
            rgba(255, 255, 255, 185)
        }
    } else {
        th.soft_text(70)
    };
    p.circle_stroke(c, dot / 2.0 - 0.7, Stroke::new(1.4, ring));
    if active {
        p.circle_filled(c, dot / 2.0 - 2.5, Color32::WHITE);
    }

    // Текст
    let text_col = if !enabled {
        th.soft_text(95)
    } else if active || !th.light {
        th.heading
    } else {
        th.text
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
#[allow(clippy::too_many_arguments)]
fn paint_queue_indicator(
    ui: &mut egui::Ui,
    status: QueueStatus,
    percent: f32,
    cancelled_now: bool,
    time: f32,
    th: &UiTheme,
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
    let p = ui.painter_at(rect);
    let c = rect.center();
    match status {
        QueueStatus::Pending => {
            let col = th.soft_text(170);
            p.circle_stroke(c, 5.6, Stroke::new(1.6, col));
            p.circle_filled(c, 1.9, col);
        }
        QueueStatus::Running => {
            let col = if cancelled_now {
                STATUS_WARN
            } else if th.light {
                th.c_primary
            } else {
                th.c_sky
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
            p.circle_stroke(c, 6.0, Stroke::new(2.0, th.soft_text(48)));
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
fn mini_close_button(ui: &mut egui::Ui, size: f32, tip: &str, th: &UiTheme) -> egui::Response {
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
        th.soft_text(175)
    };
    let d = size * 0.19;
    let s = Stroke::new(1.6, col);
    p.line_segment([pos2(c.x - d, c.y - d), pos2(c.x + d, c.y + d)], s);
    p.line_segment([pos2(c.x + d, c.y - d), pos2(c.x - d, c.y + d)], s);
    resp.on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(tip.to_string())
}

/// Кнопка выбора цветовой темы в настройках: градиентный образец + название + галочка.
fn theme_swatch_button(ui: &mut egui::Ui, idx: usize, selected: bool, th: &UiTheme) -> egui::Response {
    let preset = &THEME_PRESETS[idx];
    let sw = UiTheme::new(idx, th.glass, th.gradient, th.anim);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(212.0, 36.0), Sense::hover());
    let id = ui.scope_id().with(("theme_sw", idx, rect.min.x.to_bits(), rect.min.y.to_bits()));
    let resp = ui.interact(rect, id, Sense::click());
    let hovered = resp.hovered();
    let cr = CornerRadius::same(10);
    let p = ui.painter();
    if th.glass && !th.light {
        let a = if selected {
            34
        } else if hovered {
            26
        } else {
            12
        };
        p.rect_filled(rect, cr, rgba(255, 255, 255, a));
        p.rect_stroke(
            rect,
            cr,
            Stroke::new(
                if selected { 1.6 } else { 1.0 },
                rgba(
                    255,
                    255,
                    255,
                    if selected {
                        160
                    } else if hovered {
                        90
                    } else {
                        46
                    },
                ),
            ),
            StrokeKind::Inside,
        );
    } else if th.glass && th.light {
        // Светлое стекло: белая матовая плашка, тёмный текст
        let a = if selected {
            235
        } else if hovered {
            205
        } else {
            150
        };
        p.rect_filled(rect, cr, rgba(255, 255, 255, a));
        let sc = sw.c_primary;
        p.rect_stroke(
            rect,
            cr,
            Stroke::new(
                if selected { 1.8 } else { 1.0 },
                if selected {
                    sc
                } else if hovered {
                    rgba(255, 255, 255, 250)
                } else {
                    rgba(255, 255, 255, 200)
                },
            ),
            StrokeKind::Inside,
        );
    } else {
        let base = if selected {
            lighten(sw.solid_btn, 0.12)
        } else if hovered {
            sw.solid_btn_hover
        } else {
            sw.solid_btn
        };
        p.rect_filled(rect, cr, base);
        p.rect_stroke(
            rect,
            cr,
            Stroke::new(
                if selected { 1.8 } else { 1.0 },
                if selected {
                    lighten(sw.c_primary, 0.25)
                } else if hovered {
                    lighten(sw.solid_input_border, 0.2)
                } else {
                    sw.solid_input_border
                },
            ),
            StrokeKind::Inside,
        );
    }
    // Градиентный образец цвета
    let sw_rect = Rect::from_min_size(
        pos2(rect.left() + 8.0, rect.center().y - 11.0),
        Vec2::splat(22.0),
    );
    gradient_round_rect(p, sw_rect, 8.0, sw.acc[0], sw.acc[1], sw.acc[2], sw.acc[3]);
    p.rect_stroke(
        sw_rect,
        CornerRadius::same(8),
        Stroke::new(1.0, rgba(255, 255, 255, 120)),
        StrokeKind::Inside,
    );
    // Название темы: в стеклянном режиме плашки прозрачные (цвет текста — от текущей
    // темы), а без стекла у каждой плашки свой плотный фон, поэтому текст — от неё самой.
    let text_col = if th.glass { th.text } else { sw.text };
    let galley = p.layout_no_wrap(preset.name.to_string(), font_regular(13.5), text_col);
    p.galley(
        pos2(sw_rect.right() + 9.0, rect.center().y - galley.size().y / 2.0).round(),
        galley,
        text_col,
    );
    // Галочка у выбранной темы (цвет — акцент самой темы, без чужих оттенков)
    if selected {
        let c = pos2(rect.right() - 17.0, rect.center().y);
        p.circle_filled(c, 8.0, if preset.kind == ThemeKind::Black { sw.acc[1] } else { sw.c_primary });
        p.add(egui::Shape::line(
            vec![
                pos2(c.x - 3.3, c.y + 0.2),
                pos2(c.x - 0.8, c.y + 2.6),
                pos2(c.x + 3.5, c.y - 2.0),
            ],
            Stroke::new(1.7, Color32::WHITE),
        ));
    }
    resp.on_hover_cursor(CursorIcon::PointingHand)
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

fn field_label(ui: &mut egui::Ui, th: &UiTheme, text: &str, width: f32) {
    ui.allocate_ui_with_layout(Vec2::new(width, 30.0), Layout::left_to_right(Align::Center), |ui| {
        ui.add(Label::new(RichText::new(text).font(font_regular(14.0)).color(th.muted)));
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

fn paint_search_icon(ui: &mut egui::Ui, size: f32, bright: bool, th: &UiTheme) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let p = ui.painter_at(rect);
    let c = pos2(rect.left() + size * 0.42, rect.center().y - size * 0.06);
    let col = if bright {
        th.soft_text(230)
    } else {
        th.soft_text(130)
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

fn paint_logo(ui: &mut egui::Ui, tex: &egui::TextureHandle, size: f32, th: &UiTheme) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let painter = ui.painter();
    // Мягкое цветное свечение позади иконки (в цветах темы)
    let core = rect.shrink(size * 0.06);
    painter.add(
        Shadow {
            offset: [0, 4],
            blur: 22,
            spread: 2,
            color: th.glow(if th.light { 90 } else { 140 }),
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

fn paint_progress(ui: &mut egui::Ui, fraction: f32, marquee: bool, time: f32, th: &UiTheme) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 14.0), Sense::hover());
    let p = ui.painter();
    let cr = CornerRadius::same(7);
    if th.glass && th.light {
        p.rect_filled(rect, cr, th.soft_text(26));
        p.rect_stroke(
            rect,
            cr,
            Stroke::new(1.0, th.soft_text(48)),
            StrokeKind::Inside,
        );
    } else if th.glass {
        p.rect_filled(rect, cr, rgba(255, 255, 255, 16));
        p.rect_stroke(
            rect,
            cr,
            Stroke::new(1.0, rgba(255, 255, 255, 42)),
            StrokeKind::Inside,
        );
    } else {
        p.rect_filled(rect, cr, th.solid_track);
        p.rect_stroke(
            rect,
            cr,
            Stroke::new(1.0, th.solid_input_border),
            StrokeKind::Inside,
        );
    }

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
                color: th.glow(170),
            }
            .as_shape(r, c),
        );
        // Переливающийся градиент в цветах темы
        gradient_round_rect(p, r, rad, th.prog[0], th.prog[1], th.prog[2], th.prog[3]);
        if th.glass {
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
fn render_logo_rgba(size: usize, th: &UiTheme) -> Vec<u8> {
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

    // Палитра стекла из выбранной темы — иконка перекрашивается вместе с фоном
    let c3 = |c: Color32| [c.r() as f32, c.g() as f32, c.b() as f32];
    let violet = c3(th.c_primary);
    let blue = c3(th.c_secondary);
    let pink = c3(th.c_tertiary);
    let cyan = c3(th.c_sky);
    let white = [255.0f32, 255.0, 255.0];
    let glow_cyan = c3(lighten(th.c_sky, 0.25));
    let glow_pink = c3(lighten(th.c_tertiary, 0.18));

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
                    add_light(&mut col, glow_cyan, blob(0.15, 0.87, 0.48) * 0.42);
                    add_light(&mut col, glow_pink, blob(0.87, 0.60, 0.44) * 0.36);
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

fn make_icon(th: &UiTheme) -> egui::IconData {
    let size = 128usize;
    egui::IconData {
        rgba: render_logo_rgba(size, th),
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

fn setup_style(ctx: &egui::Context, th: &UiTheme) {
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

    let glass = th.glass;
    let sel = th.c_primary;
    let mut v = egui::Visuals::dark();
    v.panel_fill = th.clear;
    v.window_fill = th.modal_bg;
    v.extreme_bg_color = if glass {
        rgba(255, 255, 255, 12)
    } else {
        th.solid_input
    };
    v.faint_bg_color = if glass {
        rgba(255, 255, 255, 8)
    } else {
        th.solid_btn
    };
    v.override_text_color = Some(th.text);
    v.hyperlink_color = th.muted;
    v.selection.bg_fill = rgba(sel.r(), sel.g(), sel.b(), 140);
    v.selection.stroke = Stroke::new(1.0, lighten(sel, 0.55));
    v.window_corner_radius = CornerRadius::same(18);
    v.window_stroke = Stroke::new(1.0, th.modal_stroke);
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

    let white = |a: u8| rgba(255, 255, 255, a);
    w.noninteractive.bg_fill = if glass { white(12) } else { th.solid_card };
    w.noninteractive.weak_bg_fill = if glass { white(12) } else { th.solid_card };
    w.noninteractive.bg_stroke = Stroke::new(
        1.0,
        if glass { white(42) } else { th.solid_card_border },
    );
    w.noninteractive.fg_stroke = Stroke::new(1.0, th.text);

    w.inactive.bg_fill = if glass { white(18) } else { th.solid_btn };
    w.inactive.weak_bg_fill = if glass { white(18) } else { th.solid_btn };
    w.inactive.bg_stroke = Stroke::new(
        1.0,
        if glass { white(62) } else { th.solid_input_border },
    );
    w.inactive.fg_stroke = Stroke::new(1.0, th.text);
    w.inactive.expansion = 0.0;

    w.hovered.bg_fill = if glass { white(36) } else { th.solid_btn_hover };
    w.hovered.weak_bg_fill = if glass { white(36) } else { th.solid_btn_hover };
    w.hovered.bg_stroke = Stroke::new(
        1.0,
        if glass {
            white(120)
        } else {
            lighten(th.solid_input_border, 0.18)
        },
    );
    w.hovered.fg_stroke = Stroke::new(1.0, th.text);
    w.hovered.expansion = 0.0;

    w.active.bg_fill = if glass { white(14) } else { th.solid_btn_down };
    w.active.weak_bg_fill = if glass { white(14) } else { th.solid_btn_down };
    w.active.bg_stroke = Stroke::new(
        1.0,
        if glass {
            white(130)
        } else {
            lighten(th.solid_input_border, 0.10)
        },
    );
    w.active.fg_stroke = Stroke::new(1.0, th.text);
    w.active.expansion = 0.0;

    w.open.bg_fill = if glass { white(34) } else { th.solid_btn_hover };
    w.open.weak_bg_fill = if glass { white(34) } else { th.solid_btn_hover };
    w.open.bg_stroke = Stroke::new(
        1.0,
        if glass {
            white(110)
        } else {
            lighten(th.solid_input_border, 0.15)
        },
    );
    w.open.fg_stroke = Stroke::new(1.0, th.text);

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
            // Необязательный второй аргумент — индекс темы (0..6)
            let theme_idx = raw_args
                .get(i + 2)
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(0)
                .min(THEME_PRESETS.len() - 1);
            let th = UiTheme::new(theme_idx, true, GradientStyle::Aurora, AnimStyle::Flow);
            let size = 256usize;
            let rgba = render_logo_rgba(size, &th);
            if let Some(img) = image::RgbaImage::from_raw(size as u32, size as u32, rgba) {
                let _ = img.save(path);
            }
            return Ok(());
        }
    }

    let paths = AppPaths::detect();
    let default_theme = UiTheme::new(0, true, GradientStyle::Aurora, AnimStyle::Flow);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([WIN_W, WIN_H])
            .with_min_inner_size([MIN_W, MIN_H])
            .with_resizable(true)
            // Без стандартной рамки Windows: шапка и кнопки окна рисуются в стиле программы
            .with_decorations(false)
            .with_title(APP_TITLE)
            .with_icon(make_icon(&default_theme)),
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
