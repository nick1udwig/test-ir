use std::fmt::Write as _;
use std::path::Path;

use crate::compare::CompareReport;
use crate::ir::SourceSpan;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

impl Severity {
    fn as_label(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub severity: Severity,
    pub code: String,
    pub message: String,
    pub ground_span: Option<SourceSpan>,
    pub derived_span: Option<SourceSpan>,
    pub notes: Vec<String>,
    pub help: Option<String>,
}

fn fmt_span(span: &SourceSpan) -> String {
    format!("{}:{}:{}", span.file.display(), span.line, span.col)
}

fn fmt_path(p: &Path) -> String {
    p.display().to_string()
}

pub fn render_diagnostic(diag: &Diagnostic) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{}[{}]: {}",
        diag.severity.as_label(),
        diag.code,
        diag.message
    );

    if let Some(span) = &diag.ground_span {
        let _ = writeln!(out, "  --> ground_truth: {}", fmt_span(span));
    }
    if let Some(span) = &diag.derived_span {
        let _ = writeln!(out, "  ::: derived: {}", fmt_span(span));
    }
    for note in &diag.notes {
        let _ = writeln!(out, "   = note: {}", note);
    }
    if let Some(help) = &diag.help {
        let _ = writeln!(out, "   = help: {}", help);
    }
    out
}

pub fn render_report(report: &CompareReport) -> String {
    let mut out = String::new();
    for diag in &report.diagnostics {
        let _ = writeln!(out, "{}", render_diagnostic(diag).trim_end());
        out.push('\n');
    }
    let _ = writeln!(out, "status: {}", report.status.as_str());
    let _ = writeln!(
        out,
        "summary: {} error(s), {} warning(s)",
        report.error_count, report.warning_count
    );
    let _ = writeln!(
        out,
        "ground_root: {}",
        fmt_path(report.ground_root.as_path())
    );
    let _ = writeln!(
        out,
        "derived_root: {}",
        fmt_path(report.derived_root.as_path())
    );
    out
}
