use std::path::PathBuf;
use std::time::Instant;

pub struct TraceEvent {
    pub name: &'static str,
    pub cat: &'static str,
    pub ph: &'static str,
    pub ts_us: u64,
    pub dur_us: u64,
    pub pid: u32,
    pub tid: u32,
}

#[cfg(unix)]
fn peak_rss_kb() -> u64 {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    let rc = unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) };
    if rc != 0 {
        return 0;
    }
    unsafe { usage.assume_init() }.ru_maxrss.max(0) as u64
}

#[cfg(not(unix))]
fn peak_rss_kb() -> u64 {
    0
}

struct Scope {
    name: &'static str,
    instant: Instant,
    start_ns: u64,
    child_ns: u64,
}

pub struct PassProfiler {
    enabled: bool,
    trace_file: Option<PathBuf>,
    records: Vec<(&'static str, u64, u64)>,
    peaks: Vec<u64>,
    trace_durs: Vec<u64>,
    sub_records: Vec<(&'static str, &'static str, u64, u64)>,
    notes: Vec<(&'static str, usize)>,
    stack: Vec<Scope>,
    start_time: Instant,
    total_lines: usize,
}

impl PassProfiler {
    pub fn new(enabled: bool, trace_file: Option<PathBuf>) -> PassProfiler {
        PassProfiler {
            enabled,
            trace_file,
            records: Vec::new(),
            peaks: Vec::new(),
            trace_durs: Vec::new(),
            sub_records: Vec::new(),
            notes: Vec::new(),
            stack: Vec::new(),
            start_time: Instant::now(),
            total_lines: 0,
        }
    }

    pub fn disabled() -> PassProfiler {
        PassProfiler::new(false, None)
    }

    pub fn start(&mut self, pass_name: &'static str) {
        let now = Instant::now();
        let start_ns = now.duration_since(self.start_time).as_nanos() as u64;
        self.stack.push(Scope {
            name: pass_name,
            instant: now,
            start_ns,
            child_ns: 0,
        });
    }

    pub fn stop(&mut self) {
        let Some(scope) = self.stack.pop() else {
            return;
        };
        let inclusive_ns = scope.instant.elapsed().as_nanos() as u64;
        let exclusive_ns = inclusive_ns.saturating_sub(scope.child_ns);
        self.records.push((scope.name, scope.start_ns, exclusive_ns));
        self.peaks.push(if self.enabled { peak_rss_kb() } else { 0 });
        self.trace_durs.push(inclusive_ns);
        if let Some(parent) = self.stack.last_mut() {
            parent.child_ns = parent.child_ns.saturating_add(inclusive_ns);
        }
    }

    pub fn records(&self) -> &[(&'static str, u64, u64)] {
        &self.records
    }

    pub fn record_sub(&mut self, parent: &'static str, name: &'static str, dur: std::time::Duration) {        let dur_ns = dur.as_nanos().min(u128::from(u64::MAX)) as u64;
        let elapsed_ns = self
            .start_time
            .elapsed()
            .as_nanos()
            .min(u128::from(u64::MAX)) as u64;
        let start_ns = elapsed_ns.saturating_sub(dur_ns);
        self.sub_records.push((parent, name, start_ns, dur_ns));
    }

    pub fn note(&mut self, key: &'static str, value: usize) {
        if let Some(slot) = self.notes.iter_mut().find(|(k, _)| *k == key) {
            slot.1 = value;
        } else {
            self.notes.push((key, value));
        }
    }

    pub fn total_lines(&self) -> usize {
        self.total_lines
    }

    pub fn set_lines(&mut self, total_lines: usize) {
        self.total_lines = total_lines;
    }

    fn format_ms(ms: f64) -> String {
        if ms >= 10.0 {
            format!("{ms:.0}")
        } else if ms >= 1.0 {
            format!("{ms:.1}")
        } else {
            format!("{ms:.2}")
        }
    }

    fn summary_text(&self, total_lines: usize) -> String {
        if !self.enabled || (self.records.is_empty() && self.stack.is_empty()) {
            return String::new();
        }
        let mut rows: Vec<(u64, usize, &'static str, u64, u64)> = Vec::new();
        for (idx, (name, start_ns, dur_ns)) in self.records.iter().enumerate() {
            let peak_kb = self.peaks.get(idx).copied().unwrap_or(0);
            rows.push((*start_ns, idx, name, *dur_ns, peak_kb));
        }
        let open_peak = if self.enabled { peak_rss_kb() } else { 0 };
        for (depth, scope) in self.stack.iter().enumerate() {
            let inclusive_ns = scope.instant.elapsed().as_nanos() as u64;
            let exclusive_ns = inclusive_ns.saturating_sub(scope.child_ns);
            rows.push((
                scope.start_ns,
                self.records.len() + depth,
                scope.name,
                exclusive_ns,
                open_peak,
            ));
        }
        rows.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let total_ns: u64 = rows.iter().map(|row| row.3).sum();
        let total_ms = total_ns as f64 / 1_000_000.0;
        let rate = if total_ms > 0.0 {
            total_lines as f64 / (total_ms / 1000.0)
        } else {
            0.0
        };
        let mut out = String::new();
        if total_lines > 0 {
            out.push_str(&format!("pass timings ({total_lines} lines):\n"));
        } else {
            out.push_str("pass timings:\n");
        }
        out.push_str(&format!("{:<14} {:>10} {:>6} {:>8}\n", "pass", "ms", "%", "peakMB"));
        for (_, _, name, dur_ns, peak_kb) in &rows {
            let ms = *dur_ns as f64 / 1_000_000.0;
            let pct = if total_ns > 0 { *dur_ns as f64 * 100.0 / total_ns as f64 } else { 0.0 };
            let peak_kb = *peak_kb;
            let peak = if peak_kb > 0 {
                format!("{:.2}", peak_kb as f64 / 1024.0)
            } else {
                "-".to_string()
            };
            out.push_str(&format!(
                "{:<14} {:>10} {:>5.1}% {:>8}\n",
                name,
                Self::format_ms(ms),
                pct,
                peak
            ));
            for (parent, sub, _, sub_dur_ns) in &self.sub_records {
                if *parent != *name {
                    continue;
                }
                let sub_ms = *sub_dur_ns as f64 / 1_000_000.0;
                let sub_pct =
                    if total_ns > 0 { *sub_dur_ns as f64 * 100.0 / total_ns as f64 } else { 0.0 };
                out.push_str(&format!(
                    "  {:<12} {:>10} {:>5.1}%\n",
                    sub,
                    Self::format_ms(sub_ms),
                    sub_pct
                ));
            }
        }
        if total_lines > 0 && total_ms > 0.0 {
            out.push_str(&format!(
                "{:<14} {:>10}  ({rate:.0} lines/sec)\n",
                "total",
                Self::format_ms(total_ms)
            ));
        } else {
            out.push_str(&format!("{:<14} {:>10}\n", "total", Self::format_ms(total_ms)));
        }
        for (key, value) in &self.notes {
            out.push_str(&format!("note: {key} = {value}\n"));
        }
        out
    }

    pub fn print_summary(&self, total_lines: usize) {
        eprint!("{}", self.summary_text(total_lines));
    }

    fn events(&self) -> Vec<TraceEvent> {
        let pid = std::process::id();
        let mut out: Vec<TraceEvent> = self
            .records
            .iter()
            .enumerate()
            .map(|(idx, (name, start_ns, dur_ns))| TraceEvent {
                name,
                cat: "compiler",
                ph: "X",
                ts_us: start_ns / 1000,
                dur_us: self.trace_durs.get(idx).copied().unwrap_or(*dur_ns) / 1000,
                pid,
                tid: 1,
            })
            .collect();
        out.extend(self.stack.iter().map(|scope| TraceEvent {
            name: scope.name,
            cat: "compiler",
            ph: "X",
            ts_us: scope.start_ns / 1000,
            dur_us: scope.instant.elapsed().as_nanos() as u64 / 1000,
            pid,
            tid: 1,
        }));
        out.extend(self.sub_records.iter().map(|(_, name, start_ns, dur_ns)| TraceEvent {
            name,
            cat: "compiler",
            ph: "X",
            ts_us: start_ns / 1000,
            dur_us: dur_ns / 1000,
            pid,
            tid: 1,
        }));
        out
    }

    fn escape_json(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        for c in s.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
                c => out.push(c),
            }
        }
        out
    }

    pub fn trace_json(&self) -> String {
        let mut out = String::from("{\"traceEvents\": [");
        for (i, e) in self.events().iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push('\n');
            out.push_str(&format!(
                "{{\"name\": \"{}\", \"cat\": \"{}\", \"ph\": \"{}\", \"ts\": {}, \"dur\": {}, \"pid\": {}, \"tid\": {}}}",
                Self::escape_json(e.name),
                e.cat,
                e.ph,
                e.ts_us,
                e.dur_us,
                e.pid,
                e.tid,
            ));
        }
        out.push_str("\n]}\n");
        out
    }

    pub fn write_trace_json(&self) {
        let path = match &self.trace_file {
            Some(p) => p,
            None => return,
        };
        if let Err(e) = std::fs::write(path, self.trace_json()) {
            eprintln!("warning: cannot write trace {}: {e}", path.display());
        }
    }

    pub fn finish(&self) {
        self.print_summary(self.total_lines);
        self.write_trace_json();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ms_format_scales_decimals_with_magnitude() {
        assert_eq!(PassProfiler::format_ms(41765.963), "41766");
        assert_eq!(PassProfiler::format_ms(12.4), "12");
        assert_eq!(PassProfiler::format_ms(1.24), "1.2");
        assert_eq!(PassProfiler::format_ms(0.82), "0.82");
    }

    fn profiler_with_record() -> PassProfiler {
        let mut profiler = PassProfiler::new(true, None);
        profiler.records.push(("lex_parse", 0, 5_000_000));
        profiler.peaks.push(0);
        profiler.trace_durs.push(5_000_000);
        profiler
    }

    #[test]
    fn nested_scopes_keep_parent_and_record_children() {
        let mut profiler = PassProfiler::new(true, None);
        profiler.start("typecheck");
        profiler.start("syntax_expand");
        std::thread::sleep(std::time::Duration::from_millis(2));
        profiler.stop();
        profiler.start("desugar");
        std::thread::sleep(std::time::Duration::from_millis(2));
        profiler.stop();
        profiler.stop();
        let names: Vec<&str> = profiler.records().iter().map(|(n, _, _)| *n).collect();
        assert!(names.contains(&"syntax_expand"), "{names:?}");
        assert!(names.contains(&"desugar"), "{names:?}");
        assert!(names.contains(&"typecheck"), "{names:?}");
        let total_ns: u64 = profiler.records().iter().map(|(_, _, d)| d).sum();
        assert!(total_ns >= 3_000_000, "exclusive total {total_ns}");
        let text = profiler.summary_text(0);
        assert!(text.contains("syntax_expand"), "{text:?}");
        assert!(text.contains("desugar"), "{text:?}");
        assert!(text.contains("typecheck"), "{text:?}");
        profiler.stop();
        assert_eq!(profiler.records().len(), 3);
    }

    #[test]
    fn unmatched_stop_is_a_no_op() {
        let mut profiler = PassProfiler::new(true, None);
        profiler.stop();
        assert!(profiler.records().is_empty());
        assert_eq!(profiler.summary_text(0), "");
    }

    #[test]
    fn summary_omits_line_count_when_unknown() {
        let text = profiler_with_record().summary_text(0);
        assert!(text.starts_with("pass timings:\n"), "{text:?}");
        assert!(!text.contains("0 lines"), "{text:?}");
        assert!(!text.contains("lines/sec"), "{text:?}");
        assert!(text.contains("total"), "{text:?}");
    }

    #[test]
    fn summary_shows_throughput_when_lines_known() {
        let text = profiler_with_record().summary_text(100);
        assert!(text.starts_with("pass timings (100 lines):\n"), "{text:?}");
        assert!(text.contains("lines/sec"), "{text:?}");
        assert!(text.contains("lex_parse"), "{text:?}");
    }
}
