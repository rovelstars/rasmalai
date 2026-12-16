//! Terminal layout and live progress for the CLI.
//!
//! The rule this module enforces: a pipe gets stable lines with no cursor
//! control, a real terminal gets one redrawn block. Every caller keeps its
//! permanent output identical in both modes, so logs and test assertions do
//! not change shape just because a TTY happens to be attached.

use diagnostics::theme::{AuraColor, AuraTheme, ColorMode};
use std::borrow::Cow;
use std::io::{IsTerminal, Write};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Pick the color mode from raw arguments before clap parses them, so help
/// text and every later line use the same policy.
pub fn detect_color_mode(raw: &[String]) -> ColorMode {
    let mut mode = ColorMode::Auto;
    let mut i = 0;
    while i < raw.len() {
        let arg = &raw[i];
        if arg == "--no-color" {
            mode = ColorMode::Never;
        } else if let Some(value) = arg.strip_prefix("--color=") {
            mode = color_mode_of(value).unwrap_or(mode);
        } else if arg == "--color" {
            if let Some(value) = raw.get(i + 1) {
                mode = color_mode_of(value).unwrap_or(mode);
                i += 1;
            }
        }
        i += 1;
    }
    mode
}

fn color_mode_of(value: &str) -> Option<ColorMode> {
    match value.trim().to_ascii_lowercase().as_str() {
        "auto" => Some(ColorMode::Auto),
        "always" | "yes" | "true" => Some(ColorMode::Always),
        "never" | "no" | "false" => Some(ColorMode::Never),
        _ => None,
    }
}

/// Columns used when the terminal size cannot be read. Kept at the classic
/// 80 so output stays readable in default terminals and CI logs.
const DEFAULT_WIDTH: usize = 80;

pub fn width() -> usize {
    if let Some(columns) = std::env::var("COLUMNS")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|n| (20..=400).contains(n))
    {
        return columns;
    }
    tty_width().unwrap_or(DEFAULT_WIDTH).clamp(20, 400)
}

#[cfg(unix)]
fn tty_width() -> Option<usize> {
    use std::os::fd::AsRawFd;
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    let fd = std::io::stderr().as_raw_fd();
    if unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, &mut ws) } == 0 && ws.ws_col > 0 {
        Some(ws.ws_col as usize)
    } else {
        None
    }
}

#[cfg(not(unix))]
fn tty_width() -> Option<usize> {
    None
}

/// True when the process can safely move the cursor and redraw.
pub fn live_supported() -> bool {
    if std::env::var_os("RNX_NO_PROGRESS").is_some_and(|v| !v.is_empty()) {
        return false;
    }
    if std::env::var("TERM").map(|t| t == "dumb").unwrap_or(false) {
        return false;
    }
    std::io::stderr().is_terminal()
}

pub fn ascii_only() -> bool {
    std::env::var("TERM").map(|t| t == "dumb").unwrap_or(false)
        || std::env::var_os("RNX_ASCII").is_some()
}

pub fn spinner(frame: usize) -> &'static str {
    if ascii_only() {
        const FRAMES: [&str; 4] = ["-", "\\", "|", "/"];
        return FRAMES[frame % FRAMES.len()];
    }
    const FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    FRAMES[frame % FRAMES.len()]
}

pub fn human_duration_ms(ms: f64) -> String {
    if ms >= 60_000.0 {
        let minutes = (ms / 60_000.0).floor();
        let seconds = (ms - minutes * 60_000.0) / 1000.0;
        format!("{minutes:.0}m {seconds:04.1}s")
    } else if ms >= 1_000.0 {
        format!("{:.2} s", ms / 1000.0)
    } else if ms >= 10.0 {
        format!("{ms:.0} ms")
    } else {
        format!("{ms:.1} ms")
    }
}

pub fn human_count(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Print width of a string that may contain SGR escapes.
pub fn visible_width(text: &str) -> usize {
    let mut count = 0;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            continue;
        }
        count += 1;
    }
    count
}

fn visible_width_capped(text: &str, max: usize) -> usize {
    let mut count = 0usize;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            continue;
        }
        count += 1;
        if count > max {
            return count;
        }
    }
    count
}

/// Truncate to `max` visible columns, closing any SGR state that was open.
/// Returns a borrowed slice when the line already fits, so the common
/// redraw path allocates nothing per line.
pub fn truncate_cow<'a>(text: &'a str, max: usize) -> Cow<'a, str> {
    if max == 0 {
        if visible_width_capped(text, 0) == 0 {
            return Cow::Borrowed(text);
        }
        return Cow::Owned(String::new());
    }
    let limit = max - 1;
    let mut visible = 0usize;
    let mut saw_escape = false;
    let mut cut: Option<(usize, bool)> = None;
    let mut chars = text.char_indices().peekable();
    while let Some((idx, c)) = chars.next() {
        if c == '\x1b' {
            saw_escape = true;
            if matches!(chars.peek(), Some((_, '['))) {
                chars.next();
                for (_, c) in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            continue;
        }
        if visible == limit && cut.is_none() {
            cut = Some((idx, saw_escape));
        }
        visible += 1;
        if visible > max {
            let (cut_idx, saw_escape) = cut.unwrap_or((idx, saw_escape));
            let reset = if saw_escape { 4 } else { 0 };
            let mut out = String::with_capacity(cut_idx + '…'.len_utf8() + reset);
            out.push_str(&text[..cut_idx]);
            out.push('…');
            if saw_escape {
                out.push_str("\x1b[0m");
            }
            return Cow::Owned(out);
        }
    }
    Cow::Borrowed(text)
}

/// Truncate to `max` visible columns, closing any SGR state that was open.
pub fn truncate(text: &str, max: usize) -> String {
    truncate_cow(text, max).into_owned()
}

/// Remove SGR and cursor escape sequences so a line can be classified.
pub fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Pending,
    Running(usize),
    Done,
    Failed,
}

/// One progress row: a state glyph, a short label, and a right-aligned detail.
pub fn row(theme: &AuraTheme, mark: Mark, label: &str, detail: &str, columns: usize) -> String {
    let (glyph, label_color) = match mark {
        Mark::Pending => (theme.paint(AuraColor::Muted, "·"), AuraColor::Muted),
        Mark::Running(frame) => (
            theme.paint(AuraColor::Cyan, spinner(frame)),
            AuraColor::Text,
        ),
        Mark::Done => (theme.paint(AuraColor::Green, "✓"), AuraColor::Text),
        Mark::Failed => (theme.paint(AuraColor::Red, "✗"), AuraColor::Text),
    };
    let head = format!("  {glyph} {}", theme.paint(label_color, label));
    if detail.is_empty() {
        return truncate(&head, columns);
    }
    let detail = theme.paint(AuraColor::Muted, detail);
    let gap = columns.saturating_sub(visible_width(&head) + visible_width(&detail));
    if gap >= 2 {
        format!("{head}{}{detail}", " ".repeat(gap))
    } else {
        truncate(&format!("{head}  {detail}"), columns)
    }
}

pub struct Live {
    out: Box<dyn Write + Send>,
    enabled: bool,
    width: usize,
    lines: Vec<String>,
    drawn: usize,
    last: Instant,
    interval: Duration,
    cached_body: String,
    generation: u64,
    rendered_generation: u64,
}

impl Live {
    pub fn new(quiet: bool) -> Live {
        Live::with_writer(quiet, Box::new(std::io::stderr()))
    }

    pub fn with_writer(quiet: bool, out: Box<dyn Write + Send>) -> Live {
        let interval = Duration::from_millis(80);
        Live {
            out,
            enabled: !quiet && live_supported(),
            width: width(),
            lines: Vec::new(),
            drawn: 0,
            last: Instant::now() - interval,
            interval,
            cached_body: String::new(),
            generation: 0,
            rendered_generation: 0,
        }
    }

    /// Test and embedding hook: force a block on with a fixed width.
    pub fn forced(width: usize, out: Box<dyn Write + Send>) -> Live {
        Live {
            out,
            enabled: true,
            width,
            lines: Vec::new(),
            drawn: 0,
            last: Instant::now(),
            interval: Duration::ZERO,
            cached_body: String::new(),
            generation: 0,
            rendered_generation: 0,
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn due(&self) -> bool {
        self.enabled && self.last.elapsed() >= self.interval
    }

    pub fn set(&mut self, lines: Vec<String>) {
        if !self.enabled {
            return;
        }
        if lines != self.lines {
            self.lines = lines;
            self.generation += 1;
        }
        self.draw(false);
    }

    /// Clear the block so a permanent line can be written above it.
    pub fn suspend(&mut self) {
        self.clear();
    }

    /// Redraw the block after a permanent line.
    pub fn resume(&mut self) {
        self.draw(true);
    }

    pub fn finish(&mut self) {
        if !self.enabled {
            return;
        }
        self.clear();
        let _ = self.out.flush();
    }

    fn clear(&mut self) {
        if !self.enabled || self.drawn == 0 {
            return;
        }
        let mut buf = String::new();
        buf.push_str(&format!("\r\x1b[{}A", self.drawn));
        buf.push_str("\x1b[J");
        let _ = self.out.write_all(buf.as_bytes());
        let _ = self.out.flush();
        self.drawn = 0;
    }

    fn draw(&mut self, force: bool) {
        if !self.enabled {
            return;
        }
        if !force && !self.due() {
            return;
        }
        if self.lines.is_empty() {
            return;
        }
        if self.rendered_generation != self.generation {
            let mut body = String::new();
            for line in &self.lines {
                body.push_str(&truncate_cow(line, self.width));
                body.push('\n');
            }
            self.cached_body = body;
            self.rendered_generation = self.generation;
        }
        let mut prefix = String::new();
        if self.drawn > 0 {
            prefix.push_str(&format!("\r\x1b[{}A", self.drawn));
        }
        prefix.push_str("\r\x1b[J");
        self.drawn = self.lines.len();
        self.last = Instant::now();
        let _ = self.out.write_all(prefix.as_bytes());
        let _ = self.out.write_all(self.cached_body.as_bytes());
        let _ = self.out.flush();
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        self.finish();
    }
}

type TickerStop = (Mutex<bool>, Condvar);

fn new_ticker_stop() -> Arc<TickerStop> {
    Arc::new((Mutex::new(false), Condvar::new()))
}

fn ticker_stopped(stop: &TickerStop) -> bool {
    *stop.0.lock().unwrap_or_else(|e| e.into_inner())
}

fn wait_or_stop(stop: &TickerStop, duration: Duration) -> bool {
    let (lock, cvar) = stop;
    let mut stopped = lock.lock().unwrap_or_else(|e| e.into_inner());
    let deadline = Instant::now() + duration;
    while !*stopped {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        let (guard, result) = cvar
            .wait_timeout(stopped, remaining)
            .unwrap_or_else(|e| e.into_inner());
        stopped = guard;
        if result.timed_out() {
            break;
        }
    }
    *stopped
}

/// Drives a redraw from a background thread while the main thread blocks.
/// Stopping joins the ticker, so no frame can land after the caller prints.
pub struct Ticker {
    stop: Arc<TickerStop>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Ticker {
    pub fn start(mut frame: impl FnMut(usize) + Send + 'static) -> Ticker {
        let stop = new_ticker_stop();
        let flag = stop.clone();
        let handle = std::thread::spawn(move || {
            // Give the first phase (dependency resolution, cache probes) a
            // moment to emit any warnings before the block takes the line.
            if wait_or_stop(&flag, Duration::from_millis(120)) {
                return;
            }
            let mut n = 0usize;
            while !ticker_stopped(&flag) {
                frame(n);
                n = n.wrapping_add(1);
                if wait_or_stop(&flag, Duration::from_millis(80)) {
                    break;
                }
            }
        });
        Ticker {
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for Ticker {
    fn drop(&mut self) {
        {
            let (lock, cvar) = &*self.stop;
            let mut stopped = lock.lock().unwrap_or_else(|e| e.into_inner());
            *stopped = true;
            cvar.notify_all();
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone)]
    struct Sink(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl Write for Sink {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(data);
            Ok(data.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn sink() -> (Sink, std::sync::Arc<std::sync::Mutex<Vec<u8>>>) {
        let bytes = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        (Sink(bytes.clone()), bytes)
    }

    fn text(bytes: &std::sync::Arc<std::sync::Mutex<Vec<u8>>>) -> String {
        String::from_utf8(bytes.lock().unwrap().clone()).unwrap()
    }

    #[test]
    fn ansi_escapes_do_not_count_as_columns() {
        assert_eq!(visible_width("\x1b[38;2;1;2;3mabc\x1b[0m"), 3);
        assert_eq!(visible_width("plain"), 5);
    }

    #[test]
    fn truncation_keeps_escapes_balanced() {
        let cut = truncate("\x1b[38;5;122mabcdef\x1b[0m", 4);
        assert_eq!(visible_width(&cut), 4);
        assert!(cut.ends_with("\x1b[0m"), "{cut:?}");
    }

    #[test]
    fn truncate_fitting_line_is_borrowed() {
        for (text, max) in [("plain", 5), ("plain", 80), ("", 0), ("\x1b[0m", 0), ("a", 1)] {
            match truncate_cow(text, max) {
                Cow::Borrowed(b) => assert_eq!(b, text),
                Cow::Owned(o) => panic!("fitting line allocated: {o:?}"),
            }
        }
    }

    #[test]
    fn truncate_overlong_line_is_owned() {
        assert!(matches!(truncate_cow("abcdef", 4), Cow::Owned(_)));
        assert_eq!(truncate_cow("abcdef", 4).into_owned(), "abc…");
        assert_eq!(truncate_cow("ab", 1).into_owned(), "…");
        assert_eq!(truncate_cow("a", 0).into_owned(), "");
        assert_eq!(truncate_cow("abc\x1b[0mdef", 4).into_owned(), "abc\x1b[0m…\x1b[0m");
        assert_eq!(
            truncate("\x1b[38;5;122mabcdef\x1b[0m", 4),
            "\x1b[38;5;122mabc…\x1b[0m"
        );
    }

    #[test]
    fn ticker_stop_wakes_long_wait() {
        let stop = new_ticker_stop();
        let waiting = stop.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            let _ = tx.send(wait_or_stop(&waiting, Duration::from_secs(60)));
        });
        {
            let (lock, cvar) = &*stop;
            *lock.lock().unwrap() = true;
            cvar.notify_all();
        }
        assert_eq!(rx.recv_timeout(Duration::from_secs(10)).unwrap(), true);
        handle.join().unwrap();
        assert!(!wait_or_stop(&new_ticker_stop(), Duration::ZERO));
    }

    #[test]
    fn ticker_drop_before_first_frame_emits_nothing() {
        let frames = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = frames.clone();
        let ticker = Ticker::start(move |_| {
            counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        });
        drop(ticker);
        assert_eq!(frames.load(std::sync::atomic::Ordering::Relaxed), 0);
    }

    #[test]
    fn rows_right_align_detail() {
        let theme = AuraTheme::plain();
        let line = row(&theme, Mark::Done, "parse", "12 ms", 40);
        assert_eq!(visible_width(&line), 40);
        assert!(line.starts_with("  ✓ parse"), "{line:?}");
        assert!(line.ends_with("12 ms"), "{line:?}");
    }

    #[test]
    fn live_block_redraws_in_place() {
        let (out, bytes) = sink();
        let mut live = Live::forced(30, Box::new(out));
        live.set(vec![row(&AuraTheme::plain(), Mark::Running(0), "build", "1.2 s", 30)]);
        live.set(vec![row(&AuraTheme::plain(), Mark::Done, "build", "1.4 s", 30)]);
        live.finish();
        let out = text(&bytes);
        assert!(out.contains("\x1b[1A"), "{out:?}");
        assert!(out.contains("\x1b[J"), "{out:?}");
        assert!(out.contains("build"), "{out:?}");
        assert!(!out.contains("\n\n"), "{out:?}");
    }

    #[test]
    fn live_throttles_before_drawing_and_reuses_unchanged_frame() {
        let (out, bytes) = sink();
        let mut live = Live::forced(30, Box::new(out));
        live.interval = Duration::from_millis(80);
        live.last = Instant::now();
        live.set(vec!["first".to_string()]);
        live.set(vec!["second".to_string()]);
        assert_eq!(text(&bytes), "");
        live.resume();
        let drawn = text(&bytes);
        assert!(drawn.contains("second"), "{drawn:?}");
        assert!(!drawn.contains("first"), "{drawn:?}");
        assert_eq!(live.rendered_generation, live.generation);
        let generation = live.generation;
        live.set(vec!["second".to_string()]);
        assert_eq!(live.generation, generation);
        live.suspend();
        live.resume();
        assert_eq!(text(&bytes).matches("second").count(), 2);
    }

    #[test]
    fn plain_live_writes_only_said_lines() {
        let (out, bytes) = sink();
        let mut live = Live {
            out: Box::new(out),
            enabled: false,
            width: 30,
            lines: Vec::new(),
            drawn: 0,
            last: Instant::now(),
            interval: Duration::ZERO,
            cached_body: String::new(),
            generation: 0,
            rendered_generation: 0,
        };
        live.set(vec!["hidden".to_string()]);
        live.finish();
        assert_eq!(text(&bytes), "");
    }

    #[test]
    fn duration_has_one_shape_per_magnitude() {
        assert_eq!(human_duration_ms(0.4), "0.4 ms");
        assert_eq!(human_duration_ms(12.4), "12 ms");
        assert_eq!(human_duration_ms(1240.0), "1.24 s");
        assert_eq!(human_duration_ms(64_000.0), "1m 04.0s");
    }

    #[test]
    fn counts_group_thousands() {
        assert_eq!(human_count(7), "7");
        assert_eq!(human_count(1234), "1,234");
        assert_eq!(human_count(1_234_567), "1,234,567");
    }

    #[test]
    fn color_flag_beats_default() {
        let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(detect_color_mode(&args(&[])), ColorMode::Auto);
        assert_eq!(
            detect_color_mode(&args(&["--color", "always"])),
            ColorMode::Always
        );
        assert_eq!(
            detect_color_mode(&args(&["--color=never"])),
            ColorMode::Never
        );
        assert_eq!(detect_color_mode(&args(&["--no-color"])), ColorMode::Never);
    }
}
