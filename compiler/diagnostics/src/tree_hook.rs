use super::backtrace::{FrameOrigin, StackFrame};
use super::theme::{AuraColor, AuraTheme};

pub struct TreeHook {
    pub title: String,
    pub location: Option<String>,
    pub context: Vec<(usize, String)>,
    pub pointer_line: usize,
    pub pointer_col: usize,
    pub got: Option<String>,
    pub expected: Option<String>,
    pub footer: Option<String>,
    pub footer2: Option<String>,
    pub trace: Vec<StackFrame>,
    pub omitted_frames: usize,
}

fn gutter_width(hook: &TreeHook) -> usize {
    hook.context
        .iter()
        .map(|(n, _)| n.to_string().len())
        .max()
        .unwrap_or(1)
        .max(2)
}

fn expand_tabs(line: &str) -> String {
    line.replace('\t', "    ")
}

pub fn render(theme: &AuraTheme, hook: &TreeHook) -> String {
    let mut out = String::new();
    theme.paint_into(AuraColor::Muted, "┌─ ", &mut out);
    out.push_str(&hook.title);
    out.push('\n');
    if let Some(location) = &hook.location {
        theme.paint_into(AuraColor::Muted, "│  ", &mut out);
        theme.paint_into(AuraColor::Cyan, location, &mut out);
        out.push('\n');
    }
    if hook.location.is_some() || !hook.context.is_empty() {
        theme.paint_into(AuraColor::Muted, "│", &mut out);
        out.push('\n');
    }
    let width = gutter_width(hook);
    let blanks = " ".repeat(width);
    for (lineno, text) in &hook.context {
        theme.paint_into(AuraColor::Muted, &format!("│  {lineno:>width$} │  "), &mut out);
        if text.contains('\t') {
            out.push_str(&expand_tabs(text));
        } else {
            out.push_str(text);
        }
        out.push('\n');
        if *lineno == hook.pointer_line {
            let pad = " ".repeat(hook.pointer_col);
            theme.paint_into(AuraColor::Muted, &format!("·  {blanks} │  {pad}"), &mut out);
            theme.paint_into(AuraColor::Red, "▲", &mut out);
            out.push('\n');
            if hook.got.is_some() || hook.expected.is_some() {
                theme.paint_into(AuraColor::Muted, &format!("·  {blanks} │  {pad}└──┬── "), &mut out);
                if let Some(got) = &hook.got {
                    theme.paint_into(AuraColor::Pink, "got:", &mut out);
                    out.push_str("      ");
                    theme.paint_into(AuraColor::Text, got, &mut out);
                    out.push('\n');
                    if hook.expected.is_some() {
                        theme.paint_into(AuraColor::Muted, &format!("·  {blanks} │  {pad}    └── "), &mut out);
                    }
                } else {
                    theme.paint_into(AuraColor::Muted, &format!("·  {blanks} │  {pad}└── "), &mut out);
                }
                if let Some(expected) = &hook.expected {
                    theme.paint_into(AuraColor::Pink, "expected:", &mut out);
                    out.push(' ');
                    theme.paint_into(AuraColor::Text, expected, &mut out);
                    out.push('\n');
                }
            }
        }
    }
    if !hook.trace.is_empty() {
        theme.paint_into(AuraColor::Muted, "│", &mut out);
        out.push('\n');
        theme.paint_into(AuraColor::Muted, "├─ stack trace (rnx, innermost first):", &mut out);
        out.push('\n');
        for (i, frame) in hook.trace.iter().enumerate() {
            theme.paint_into(AuraColor::Muted, &format!("│  #{i}  "), &mut out);
            match frame.origin {
                FrameOrigin::Rnx => {
                    theme.paint_into(AuraColor::Text, &frame.name, &mut out);
                    if let Some(file) = &frame.file {
                        out.push(' ');
                        let location = match (frame.line, frame.col) {
                            (Some(line), Some(col)) => format!("{file}:{line}:{col}"),
                            (Some(line), None) => format!("{file}:{line}"),
                            _ => file.clone(),
                        };
                        theme.paint_into(AuraColor::Cyan, &location, &mut out);
                    }
                }
                FrameOrigin::Native => {
                    theme.paint_into(AuraColor::Orange, "[native]", &mut out);
                    out.push(' ');
                    theme.paint_into(AuraColor::Muted, &frame.name, &mut out);
                }
            }
            out.push('\n');
        }
        let shown = hook.trace.len();
        let tail = if hook.omitted_frames > 0 {
            let noun = if shown == 1 { "frame" } else { "frames" };
            format!("{shown} {noun} shown, {} omitted", hook.omitted_frames)
        } else {
            let noun = if shown == 1 { "frame" } else { "frames" };
            format!("{shown} {noun} shown")
        };
        let prefix = if hook.footer.is_some() || hook.footer2.is_some() {
            "├─ "
        } else {
            "└─ "
        };
        theme.paint_into(AuraColor::Muted, &format!("{prefix}{tail}"), &mut out);
        out.push('\n');
    }
    if hook.footer.is_some() || hook.footer2.is_some() {
        theme.paint_into(AuraColor::Muted, "│", &mut out);
        out.push('\n');
    }
    if let Some(footer) = &hook.footer {
        theme.paint_into(AuraColor::Muted, "└─ ", &mut out);
        out.push_str(footer);
        out.push('\n');
    }
    if let Some(footer2) = &hook.footer2 {
        theme.paint_into(AuraColor::Muted, "└─ ", &mut out);
        out.push_str(footer2);
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::AuraTheme;

    fn sample() -> TreeHook {
        TreeHook {
            title: "error[E042]: type mismatch in variable assignment".to_string(),
            location: Some("src/miner.rnx:18:24".to_string()),
            context: vec![
                (
                    17,
                    "fn calculateRate(base: Float): Float {".to_string(),
                ),
                (18, "    let rate: Float = 42;".to_string()),
                (19, "    return base * rate;".to_string()),
            ],
            pointer_line: 18,
            pointer_col: 22,
            got: Some("Int".to_string()),
            expected: Some("Float".to_string()),
            footer: Some(
                "fix: append '.0' to form a Float literal ('42.0')".to_string(),
            ),
            footer2: None,
            trace: Vec::new(),
            omitted_frames: 0,
        }
    }

    #[test]
    fn plain_box_matches_spec_structure() {
        let out = render(&AuraTheme::plain(), &sample());
        let expected = "┌─ error[E042]: type mismatch in variable assignment\n\
         │  src/miner.rnx:18:24\n\
         │\n\
         │  17 │  fn calculateRate(base: Float): Float {\n\
         │  18 │      let rate: Float = 42;\n\
         ·     │                        ▲\n\
         ·     │                        └──┬── got:      Int\n\
         ·     │                            └── expected: Float\n\
         │  19 │      return base * rate;\n\
         │\n\
         └─ fix: append '.0' to form a Float literal ('42.0')\n";
        assert_eq!(out, expected, "got:\n{out}");
    }

    #[test]
    fn pointer_and_labels_colored() {
        let theme = AuraTheme {
            enabled: true,
            truecolor: true,
        };
        let out = render(&theme, &sample());
        assert!(out.contains("\x1b[38;2;255;103;103m▲\x1b[0m"), "{out}");
        assert!(out.contains("\x1b[38;2;246;148;255mgot:\x1b[0m"), "{out}");
        assert!(out.contains("\x1b[38;2;130;226;255msrc/miner.rnx:18:24\x1b[0m"), "{out}");
    }

    #[test]
    fn minimal_hook_renders() {
        let hook = TreeHook {
            title: "warning[W201]: unrecognized field".to_string(),
            location: None,
            context: vec![],
            pointer_line: 0,
            pointer_col: 0,
            got: None,
            expected: None,
            footer: None,
            footer2: None,
            trace: Vec::new(),
            omitted_frames: 0,
        };
        let out = render(&AuraTheme::plain(), &hook);
        assert_eq!(out, "┌─ warning[W201]: unrecognized field\n");
    }

    fn traced() -> TreeHook {
        let mut hook = sample();
        hook.footer = None;
        hook.trace = vec![
            crate::backtrace::StackFrame::rnx("leaf").at("src/main.rnx".to_string(), 2, 12),
            crate::backtrace::StackFrame::native("rnx_fatal_span"),
        ];
        hook
    }

    #[test]
    fn trace_renders_stable_plain_output() {
        let out = render(&AuraTheme::plain(), &traced());
        assert!(out.contains("├─ stack trace (rnx, innermost first):\n"), "{out}");
        assert!(out.contains("│  #0  leaf src/main.rnx:2:12\n"), "{out}");
        assert!(out.contains("│  #1  [native] rnx_fatal_span\n"), "{out}");
        assert!(out.ends_with("└─ 2 frames shown\n"), "{out}");
        assert!(!out.contains('\x1b'), "{out}");
    }

    #[test]
    fn trace_omitted_tail_counts_frames() {
        let mut hook = traced();
        hook.trace.truncate(1);
        hook.omitted_frames = 3;
        let out = render(&AuraTheme::plain(), &hook);
        assert!(out.ends_with("└─ 1 frame shown, 3 omitted\n"), "{out}");
        assert!(!out.contains("#1"), "{out}");
    }

    #[test]
    fn empty_trace_keeps_footer_bytes() {
        let out = render(&AuraTheme::plain(), &sample());
        assert!(out.ends_with("└─ fix: append '.0' to form a Float literal ('42.0')\n"), "{out}");
        assert!(!out.contains("stack trace"), "{out}");
    }

    #[test]
    fn trace_colored_frames_use_distinct_palette() {
        let theme = AuraTheme {
            enabled: true,
            truecolor: true,
        };
        let out = render(&theme, &traced());
        assert!(out.contains("\x1b[38;2;130;226;255msrc/main.rnx:2:12\x1b[0m"), "{out}");
        assert!(out.contains("\x1b[38;2;255;202;133m[native]\x1b[0m"), "{out}");
    }
}
