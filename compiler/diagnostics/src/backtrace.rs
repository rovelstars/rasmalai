use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameOrigin {
    Rnx,
    Native,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StackFrame {
    pub origin: FrameOrigin,
    pub name: String,
    pub file: Option<String>,
    pub line: Option<usize>,
    pub col: Option<usize>,
}

impl StackFrame {
    pub fn rnx(name: impl Into<String>) -> StackFrame {
        StackFrame {
            origin: FrameOrigin::Rnx,
            name: name.into(),
            file: None,
            line: None,
            col: None,
        }
    }

    pub fn native(name: impl Into<String>) -> StackFrame {
        StackFrame {
            origin: FrameOrigin::Native,
            name: name.into(),
            file: None,
            line: None,
            col: None,
        }
    }

    pub fn at(mut self, file: String, line: usize, col: usize) -> StackFrame {
        self.file = Some(file);
        self.line = Some(line);
        self.col = Some(col);
        self
    }
}

impl fmt::Display for StackFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.origin == FrameOrigin::Native {
            f.write_str("[native] ")?;
        }
        f.write_str(&self.name)?;
        match (&self.file, self.line, self.col) {
            (Some(file), Some(line), Some(col)) => write!(f, " ({file}:{line}:{col})")?,
            (Some(file), _, _) => write!(f, " ({file})")?,
            _ => {}
        }
        Ok(())
    }
}

pub fn native_frames(text: &str) -> Vec<StackFrame> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("stack backtrace:"))
        .take(32)
        .map(|line| {
            let name: String = line.chars().take(120).collect();
            StackFrame::native(name)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_shows_origin_and_location() {
        let rnx = StackFrame::rnx("leaf").at("src/main.rnx".to_string(), 2, 12);
        assert_eq!(rnx.to_string(), "leaf (src/main.rnx:2:12)");
        let native = StackFrame::native("rnx_fatal_span");
        assert_eq!(native.to_string(), "[native] rnx_fatal_span");
    }

    #[test]
    fn crafted_backtrace_renders_marked_native_frames() {
        let text = "stack backtrace:\n  0: probe::boom\n  1: poll_task\n";
        let frames = native_frames(text);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].to_string(), "[native] 0: probe::boom");
        assert_eq!(frames[1].to_string(), "[native] 1: poll_task");
    }

    #[test]
    fn native_frames_are_bounded_and_keep_rust_line_text() {
        let text = "stack backtrace:\n  0: rnx_fatal_span\n  1: <jit code>\n";
        let frames = native_frames(text);
        assert_eq!(frames.len(), 2);
        assert!(frames.iter().all(|f| f.origin == FrameOrigin::Native));
        assert_eq!(frames[0].name, "0: rnx_fatal_span");
        let long: String = (0..64).map(|i| format!("  {i}: symbol\n")).collect();
        assert_eq!(native_frames(&long).len(), 32);
    }
}
