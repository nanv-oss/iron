//! Compiler diagnostics with source locations.

use crate::token::Span;
use std::fmt;

#[derive(Debug, Clone)]
pub struct Diagnostic {
    pub message: String,
    pub span: Option<Span>,
    pub notes: Vec<String>,
    pub file: Option<String>,
}

impl Diagnostic {
    pub fn error(message: impl Into<String>, span: Span) -> Self {
        Self {
            message: message.into(),
            span: Some(span),
            notes: Vec::new(),
            file: None,
        }
    }

    pub fn bare(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            span: None,
            notes: Vec::new(),
            file: None,
        }
    }

    #[allow(dead_code)]
    pub fn note(mut self, note: impl Into<String>) -> Self {
        self.notes.push(note.into());
        self
    }

    pub fn with_file(mut self, file: impl Into<String>) -> Self {
        self.file = Some(file.into());
        self
    }

    /// Render with a source snippet when the originating file is available.
    pub fn render_context(&self) -> String {
        if let Some(file) = &self.file {
            if let Ok(source) = std::fs::read_to_string(file) {
                return self.render(file, &source);
            }
        }
        self.to_string()
    }

    /// Render the diagnostic with a source snippet.
    pub fn render(&self, file: &str, source: &str) -> String {
        let mut out = String::new();
        out.push_str(&format!("error: {}\n", self.message));
        if let Some(span) = self.span {
            out.push_str(&format!(" --> {}:{}:{}\n", file, span.line, span.col));
            if let Some(line) = source.lines().nth(span.line.saturating_sub(1) as usize) {
                let line_no = span.line.to_string();
                let gutter = " ".repeat(line_no.len());
                out.push_str(&format!("{} |\n", gutter));
                out.push_str(&format!("{} | {}\n", line_no, line));
                let caret_pad = " ".repeat(span.col.saturating_sub(1) as usize);
                let width = (span.end.saturating_sub(span.start)).max(1);
                out.push_str(&format!("{} | {}{}\n", gutter, caret_pad, "^".repeat(width)));
            }
        }
        for note in &self.notes {
            out.push_str(&format!("note: {}\n", note));
        }
        out
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "error: {}", self.message)?;
        if let Some(span) = self.span {
            if let Some(file) = &self.file {
                write!(f, "\n --> {}:{}:{}", file, span.line, span.col)?;
            } else {
                write!(f, " ({}:{})", span.line, span.col)?;
            }
        }
        Ok(())
    }
}

pub type Result<T> = std::result::Result<T, Diagnostic>;
