use std::io::{IsTerminal, Write};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use serde_json::{json, Value};

static JSON: AtomicBool = AtomicBool::new(false);
static QUIET: AtomicBool = AtomicBool::new(false);
static NO_INPUT: AtomicBool = AtomicBool::new(false);
static NO_COLOR: AtomicBool = AtomicBool::new(false);
static VERBOSE: AtomicBool = AtomicBool::new(false);
/// 0 = compacto, 1 = detallado, 2 = apagado.
static PROGRESS: AtomicU8 = AtomicU8::new(0);
static EMITTED: AtomicBool = AtomicBool::new(false);
/// The active stage already printed the ✘ headline; don't print it twice.
static STAGE_FAILED: AtomicBool = AtomicBool::new(false);
static COMMAND: OnceLock<String> = OnceLock::new();

pub fn set_command(name: &str) {
    let _ = COMMAND.set(name.to_string());
}

fn command_name() -> String {
    COMMAND.get().cloned().unwrap_or_else(|| "timesheet".into())
}

pub fn set_json(v: bool) {
    JSON.store(v, Ordering::Relaxed);
}
pub fn set_quiet(v: bool) {
    QUIET.store(v, Ordering::Relaxed);
}
pub fn set_no_input(v: bool) {
    NO_INPUT.store(v, Ordering::Relaxed);
}
pub fn set_no_color(v: bool) {
    NO_COLOR.store(v, Ordering::Relaxed);
}
pub fn set_verbose(v: bool) {
    VERBOSE.store(v, Ordering::Relaxed);
}
pub fn set_progress(mode: &str) {
    let code = match mode {
        "detailed" => 1,
        "off" => 2,
        _ => 0,
    };
    PROGRESS.store(code, Ordering::Relaxed);
}
pub fn json() -> bool {
    JSON.load(Ordering::Relaxed)
}
pub fn quiet() -> bool {
    QUIET.load(Ordering::Relaxed)
}
pub fn verbose() -> bool {
    VERBOSE.load(Ordering::Relaxed)
}

fn ascii() -> bool {
    std::env::var("TERM").map(|v| v == "dumb").unwrap_or(false)
        || std::env::var("LC_ALL")
            .map(|v| v.starts_with("C"))
            .unwrap_or(false)
}
pub fn ok_mark() -> &'static str {
    if ascii() {
        "OK"
    } else {
        "✓"
    }
}
pub fn pending_mark() -> &'static str {
    if ascii() { "-" } else { "·" }
}
pub fn off_mark() -> &'static str {
    if ascii() { "-" } else { "—" }
}
fn fail_mark() -> &'static str {
    if ascii() {
        "FAIL"
    } else {
        "✘"
    }
}
fn arrow() -> &'static str {
    if ascii() {
        "->"
    } else {
        "→"
    }
}

fn color(code: &str, text: &str, stderr: bool) -> String {
    let tty = if stderr {
        std::io::stderr().is_terminal()
    } else {
        std::io::stdout().is_terminal()
    };
    let disabled = NO_COLOR.load(Ordering::Relaxed)
        || std::env::var_os("NO_COLOR").is_some()
        || std::env::var("TERM").map(|v| v == "dumb").unwrap_or(false)
        || json();
    if tty && !disabled {
        format!("\x1b[{code}m{text}\x1b[0m")
    } else {
        text.to_string()
    }
}

fn write_out(line: &str) {
    if writeln!(std::io::stdout(), "{line}").is_err() {
        std::process::exit(0);
    }
}
fn write_err(line: &str) {
    let _ = writeln!(std::io::stderr(), "{line}");
}

/// Close the spinner before writing: the check replaces the loader and leaves
/// its newline, so data never sticks to the active line.
fn before_output() {
    finish();
}

/// Human-readable data on stdout (not with --json).
pub fn say(line: impl AsRef<str>) {
    before_output();
    if !json() {
        write_out(line.as_ref());
    }
}

/// The single result line every command writes to stdout.
pub fn result_line(line: impl AsRef<str>) {
    say(format!("  {}", line.as_ref()));
}

/// Shared wording for counts in stages and results: "1 day", "3 days".
pub fn count(n: usize, singular: &str) -> String {
    format!("{n} {singular}{}", if n == 1 { "" } else { "s" })
}

/// Human conversation on stderr.
pub fn err(line: impl AsRef<str>) {
    before_output();
    if !json() {
        write_err(line.as_ref());
    }
}
pub fn ok(message: &str) {
    before_output();
    if !json() && !quiet() {
        write_err(&format!("{} {message}", color("32", ok_mark(), true)));
    }
}
pub fn warn(message: &str) {
    before_output();
    if !json() {
        write_err(&format!("! {message}"));
    }
}
pub fn fail(message: &str) {
    before_output();
    if !json() {
        write_err(&format!("{} {message}", color("31", fail_mark(), true)));
    }
}
/// Suggestions and actions: conversation, therefore stderr.
pub fn hint(text: &str) {
    before_output();
    if !json() && !quiet() {
        write_err(&format!("{} {text}", color("36", arrow(), true)));
    }
}

#[allow(dead_code)]
pub fn table(headers: &[&str], rows: &[Vec<String>]) {
    before_output();
    if json() {
        return;
    }
    let mut widths: Vec<usize> = headers.iter().map(|h| h.chars().count()).collect();
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(cell.chars().count());
        }
    }
    let render = |row: &Vec<String>| -> String {
        row.iter()
            .enumerate()
            .map(|(i, cell)| format!("{:<width$}", cell, width = widths[i]))
            .collect::<Vec<_>>()
            .join("  ")
            .trim_end()
            .to_string()
    };
    write_out(&color(
        "2",
        &render(&headers.iter().map(|h| h.to_string()).collect()),
        false,
    ));
    for row in rows {
        write_out(&render(row));
    }
}

/// A single JSON document on stdout; nothing else is mixed into that stream.
pub fn emit_json(mut value: Value) {
    before_output();
    if !json() || EMITTED.swap(true, Ordering::Relaxed) {
        return;
    }
    if let Some(object) = value.as_object_mut() {
        object
            .entry("schemaVersion".to_string())
            .or_insert(json!(3));
        object.entry("ok".to_string()).or_insert(json!(true));
    }
    let _ = writeln!(
        std::io::stdout(),
        "{}",
        serde_json::to_string_pretty(&value).unwrap()
    );
}

/// The one envelope used by every command: status, result, items and data.
pub fn emit_envelope(
    command: &str,
    items: Vec<Value>,
    status: Value,
    result: Value,
    data: Value,
) {
    let actionable = items
        .iter()
        .filter(|i| {
            i.get("action")
                .and_then(|a| a.get("code").or(Some(a)))
                .and_then(Value::as_str)
                .map(|s| !s.is_empty())
                .unwrap_or(false)
        })
        .count();
    let doc = json!({
        "schemaVersion": 3,
        "ok": true,
        "command": command,
        "status": status,
        "result": result,
        "items": items,
        "summary": { "periods": items.len(), "actionable": actionable },
        "data": data,
    });
    emit_json(doc);
}

pub fn emit_error_json(err: &AppError) {
    let (code, reason, next) = err.parts();
    let error = json!({
        "code": code,
        "exitCode": err.code(),
        "message": err.headline(),
        "reason": reason,
        "next": next,
    });
    let payload = json!({
        "schemaVersion": 3,
        "ok": false,
        "command": command_name(),
        "status": { "code": code, "label": err.label() },
        "result": Value::Null,
        "items": [],
        "summary": { "periods": 0, "actionable": 0 },
        "data": Value::Null,
        "error": error,
    });
    if !EMITTED.swap(true, Ordering::Relaxed) {
        let _ = writeln!(
            std::io::stdout(),
            "{}",
            serde_json::to_string_pretty(&payload).unwrap()
        );
    }
}

// ---------------------------------------------------------------------------
// Progress: persistent log on stderr. One line in compact mode; hierarchical with -v.
// A TTY chooses the render (animated spinner); redirected output keeps ✓/✘.
// ---------------------------------------------------------------------------

const FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const ASCII_FRAMES: [&str; 4] = ["|", "/", "-", "\\"];

#[derive(Clone, Copy, PartialEq)]
enum LineState {
    Running,
    Success,
    Failed,
}

struct Line {
    depth: usize,
    text: String,
    state: LineState,
    reason: String,
    detail: bool,
}

struct Log {
    lines: Vec<Line>,
    active: Option<usize>,
    animate: bool,
    frame: usize,
    printed: usize,
    tty: bool,
    mode: u8,
}

impl Log {
    fn new() -> Self {
        let requested = PROGRESS.load(Ordering::Relaxed);
        let mode = if QUIET.load(Ordering::Relaxed) || JSON.load(Ordering::Relaxed) {
            2
        } else if VERBOSE.load(Ordering::Relaxed) && requested == 0 {
            1
        } else {
            requested
        };
        Self {
            lines: Vec::new(),
            active: None,
            animate: false,
            frame: 0,
            printed: 0,
            tty: mode != 2 && std::io::stderr().is_terminal(),
            mode,
        }
    }

    fn glyph(&self, line: &Line, index: usize) -> String {
        if line.detail {
            return if ascii() { "-".into() } else { "·".into() };
        }
        match line.state {
            LineState::Success => color("32", ok_mark(), true),
            LineState::Failed => color("31", fail_mark(), true),
            LineState::Running if self.animate && self.active == Some(index) => {
                let frame = if ascii() {
                    ASCII_FRAMES[self.frame % 4]
                } else {
                    FRAMES[self.frame % 10]
                };
                color("36", frame, true)
            }
            LineState::Running => {
                let static_mark = if ascii() { ">" } else { "⠋" };
                color("36", static_mark, true)
            }
        }
    }

    fn render(&self) -> Vec<String> {
        self.lines
            .iter()
            .enumerate()
            .map(|(i, line)| {
                let text = if line.state == LineState::Failed && !line.reason.is_empty() {
                    format!("{}: {}", line.text, line.reason)
                } else {
                    line.text.clone()
                };
                format!(
                    "{}{} {}",
                    "  ".repeat(line.depth),
                    self.glyph(line, i),
                    text
                )
            })
            .collect()
    }

    /// Redirected output cannot be redrawn: each line is written once,
    /// when it reaches a final state (✓/✘) or is a detail.
    fn emit_line(&self, index: usize) {
        if self.mode == 2 || self.tty {
            return;
        }
        if let Some(rendered) = self.render().get(index) {
            let _ = writeln!(std::io::stderr(), "{rendered}");
        }
    }

    fn paint(&mut self, final_draw: bool) {
        if self.mode == 2 || !self.tty {
            return;
        }
        let lines = self.render();
        let mut err = std::io::stderr();
        let up = self.printed.saturating_sub(1);
        if up > 0 {
            let _ = write!(err, "\x1b[{up}A");
        }
        for (i, line) in lines.iter().enumerate() {
            let _ = write!(err, "\r\x1b[K{line}");
            if i + 1 < lines.len() {
                let _ = write!(err, "\n");
            }
        }
        if final_draw {
            let _ = write!(err, "\n");
        }
        let _ = err.flush();
        if final_draw {
            self.printed = 0;
        } else {
            self.printed = lines.len();
        }
    }

    /// Cierra el log. En no-TTY las transiciones ya se emitieron en tiempo real.
    fn flush(&mut self) {
        if self.mode == 2 || self.lines.is_empty() {
            return;
        }
        if self.tty && self.printed > 0 {
            let lines = self.render();
            let mut err = std::io::stderr();
            let up = self.printed.saturating_sub(1);
            if up > 0 {
                let _ = write!(err, "\x1b[{up}A");
            }
            for (i, line) in lines.iter().enumerate() {
                let _ = write!(err, "\r\x1b[K{line}");
                if i + 1 < lines.len() {
                    let _ = write!(err, "\n");
                }
            }
            let _ = write!(err, "\n");
            let _ = err.flush();
        }
        self.printed = 0;
        self.lines.clear();
        self.active = None;
        self.animate = false;
    }

    fn clear(&mut self) {
        if self.mode == 2 {
            return;
        }
        if self.tty && self.printed > 0 {
            let mut err = std::io::stderr();
            let _ = write!(err, "\r\x1b[K");
            let _ = err.flush();
        }
        self.printed = 0;
        self.lines.clear();
        self.active = None;
        self.animate = false;
    }

    fn refocus(&mut self) {
        self.active = self
            .lines
            .iter()
            .rposition(|l| l.state == LineState::Running && !l.detail);
        self.animate = self.active.is_some();
    }

    fn running(&self, index: usize) -> bool {
        self.lines
            .get(index)
            .map(|l| l.state == LineState::Running)
            .unwrap_or(false)
    }
}

static LOG: OnceLock<Mutex<Log>> = OnceLock::new();
static TICKER: OnceLock<()> = OnceLock::new();

fn log() -> &'static Mutex<Log> {
    LOG.get_or_init(|| Mutex::new(Log::new()))
}

fn with<T>(f: impl FnOnce(&mut Log) -> T) -> T {
    let mut guard = log().lock().unwrap();
    f(&mut guard)
}

fn ensure_ticker() {
    if !with(|s| s.tty) || TICKER.set(()).is_err() {
        return;
    }
    thread::spawn(|| loop {
        thread::sleep(Duration::from_millis(90));
        let mut guard = log().lock().unwrap();
        if guard.animate && guard.active.is_some() {
            guard.frame += 1;
            guard.paint(false);
        }
    });
}

/// Progress stage. In compact mode, `sub` relabels the same line; with -v
/// it adds a child line. Only the deepest line animates.
pub struct Stage {
    index: usize,
    own: bool,
}

impl Stage {
    pub fn start(label: &str) -> Self {
        ensure_ticker();
        STAGE_FAILED.store(false, Ordering::Relaxed);
        with(|s| {
            // Compact: one line per command. Each stage replaces the
            // previous one; detailed mode keeps the hierarchical history.
            if s.mode == 0 {
                s.clear();
            }
            s.lines.push(Line {
                depth: 0,
                text: label.to_string(),
                state: LineState::Running,
                reason: String::new(),
                detail: false,
            });
            s.active = Some(s.lines.len() - 1);
            s.animate = s.mode != 2;
            s.paint(false);
        });
        let index = with(|s| s.lines.len().saturating_sub(1));
        Stage { index, own: true }
    }

    pub fn sub(&self, label: &str) -> Self {
        with(|s| {
            if s.mode == 1 {
                let depth = s.lines.get(self.index).map(|l| l.depth + 1).unwrap_or(1);
                s.lines.push(Line {
                    depth,
                    text: label.to_string(),
                    state: LineState::Running,
                    reason: String::new(),
                    detail: false,
                });
                s.active = Some(s.lines.len() - 1);
                s.animate = true;
                s.paint(false);
                Stage {
                    index: s.lines.len() - 1,
                    own: true,
                }
            } else {
                // In compact mode substeps add or change no lines: only
                // the parent stage exists, whose final text sets `label`.
                let _ = label;
                Stage {
                    index: self.index,
                    own: false,
                }
            }
        })
    }

    pub fn label(&self, text: &str) {
        with(|s| {
            if let Some(line) = s.lines.get_mut(self.index) {
                line.text = text.to_string();
            }
            s.paint(false);
        });
    }

    /// Contexto adicional: solo visible con --progress=detailed / -v.
    pub fn detail(&self, text: &str) {
        with(|s| {
            if s.mode != 1 {
                return;
            }
            let depth = s.lines.get(self.index).map(|l| l.depth + 1).unwrap_or(1);
            s.lines.push(Line {
                depth,
                text: text.to_string(),
                state: LineState::Success,
                reason: String::new(),
                detail: true,
            });
            let index = s.lines.len() - 1;
            s.emit_line(index);
            s.paint(false);
        });
    }

    pub fn done(&mut self, text: &str) {
        with(|s| {
            if s.mode == 2 {
                return;
            }
            if self.own || s.mode == 1 {
                let changed = if let Some(line) = s.lines.get_mut(self.index) {
                    if line.state == LineState::Running {
                        line.state = LineState::Success;
                        line.text = text.to_string();
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                if changed {
                    s.emit_line(self.index);
                }
                s.refocus();
                s.paint(s.active.is_none());
            } else {
                let _ = text;
            }
        });
    }

    fn done_current(&mut self) {
        let text = with(|s| {
            s.lines
                .get(self.index)
                .map(|l| l.text.clone())
                .unwrap_or_default()
        });
        let text = text.trim_end_matches(|c: char| c == '…' || c == '.' || c.is_whitespace());
        self.done(text);
    }

    /// Failure: mark the active line as failed and emit it.
    fn abort(&mut self, reason: &str) {
        with(|s| {
            if s.mode == 2 {
                return;
            }
            let changed = if self.own {
                if let Some(line) = s.lines.get_mut(self.index) {
                    if line.state == LineState::Running {
                        line.state = LineState::Failed;
                        line.reason = reason.to_string();
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            } else {
                false
            };
            if changed {
                s.emit_line(self.index);
                STAGE_FAILED.store(true, Ordering::Relaxed);
            }
            s.refocus();
            s.paint(s.active.is_none());
        });
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        if self.own && with(|s| s.running(self.index)) {
            self.abort("cancelled");
        }
    }
}

/// Emit the final progress line. Call just before exiting.
pub fn finish() {
    with(|s| s.flush());
}

extern "C" fn on_interrupt(_: i32) {
    let text: &[u8] = if unsafe { libc::isatty(2) } == 1 {
        b"\r\x1b[K! cancelled\n"
    } else {
        b"! cancelled\n"
    };
    unsafe {
        let _ = libc::write(2, text.as_ptr().cast(), text.len());
        libc::_exit(130);
    }
}

/// Ctrl-C clears the active line and exits with the cancellation code.
pub fn install_signals() {
    unsafe {
        libc::signal(libc::SIGINT, on_interrupt as *const () as usize);
    }
}

/// Wrap an operation in a single stage and close the log on both paths.
pub fn run_stage<T>(label: &str, f: impl FnOnce(&mut Stage) -> Result<T>) -> Result<T> {
    let mut stage = Stage::start(label);
    match f(&mut stage) {
        Ok(value) => {
            stage.done_current();
            Ok(value)
        }
        Err(error) => {
            stage.abort(&error.headline());
            Err(error)
        }
    }
}

pub fn can_prompt() -> bool {
    !NO_INPUT.load(Ordering::Relaxed)
        && std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal()
}

fn read_line() -> Result<String> {
    let mut line = String::new();
    std::io::stdin()
        .read_line(&mut line)
        .map_err(|e| AppError::general(format!("could not read input: {e}")))?;
    Ok(line.trim().to_string())
}

/// Pregunta visible (valores no sensibles); para secretos usa `secret_prompt`.
pub fn prompt_line() -> Result<String> {
    read_line()
}

fn read_secret(prompt: &str) -> Result<String> {
    err(prompt);
    let _ = Command::new("stty").arg("-echo").status();
    let result = read_line();
    let _ = Command::new("stty").arg("echo").status();
    err("");
    result
}

/// Text selector; always behind flags, never in pipes.
pub fn select(title: &str, labels: &[String]) -> Result<usize> {
    if !can_prompt() || json() {
        return Err(AppError::usage(
            "specify the period",
            "The selector cannot be shown without a TTY.",
            "Example: timesheet fill 2026-11-01 --dry-run",
        ));
    }
    err(format!("→ {title}"));
    for (i, label) in labels.iter().enumerate() {
        err(format!("  {}) {label}", i + 1));
    }
    err(&format!("→ 1-{} choose · q cancel", labels.len()));
    let answer = read_line()?.to_lowercase();
    if answer == "q" || answer.is_empty() {
        return Err(AppError::Cancelled);
    }
    let n: usize = answer.parse().map_err(|_| {
        AppError::usage(
            "invalid choice",
            "Pick a number from the list.",
            "Run it again and choose an option.",
        )
    })?;
    if n == 0 || n > labels.len() {
        return Err(AppError::usage(
            "invalid choice",
            "Pick a number from the list.",
            "Run it again.",
        ));
    }
    Ok(n - 1)
}

/// Confirmation by resource name; --confirm=<resource> is equivalent.
pub fn confirm(
    resource: &str,
    description: &str,
    flag: Option<&str>,
    dry_run: bool,
) -> Result<bool> {
    if dry_run {
        return Ok(false);
    }
    if flag == Some(resource) {
        return Ok(true);
    }
    if !can_prompt() {
        return Err(AppError::usage(
            format!("confirmation required for {description}"),
            "This action changes remote data and cannot be confirmed without a terminal.",
            format!("Run with --confirm={resource} or try --dry-run first."),
        ));
    }
    err(&format!("→ {description} — type \"{resource}\" to continue:"));
    let answer = read_line()?;
    if answer != resource {
        return Err(AppError::Cancelled);
    }
    Ok(true)
}

pub fn secret_prompt(prompt: &str) -> Result<String> {
    if !can_prompt() {
        return Err(AppError::usage(
            "a terminal is required",
            "The session is read from stdin, never from arguments.",
            "Run timesheet login without --no-input.",
        ));
    }
    read_secret(prompt)
}

/// What happened, why, and what to do next. Each failure has its own code.
#[derive(Debug)]
pub enum AppError {
    Usage {
        msg: String,
        reason: String,
        next: String,
    },
    Network(String),
    Session(String),
    General(String),
    Cancelled,
}

impl AppError {
    pub fn usage(
        msg: impl Into<String>,
        reason: impl Into<String>,
        next: impl Into<String>,
    ) -> Self {
        Self::Usage {
            msg: msg.into(),
            reason: reason.into(),
            next: next.into(),
        }
    }
    pub fn general(msg: impl Into<String>) -> Self {
        Self::General(msg.into())
    }

    /// Short headline for the progress log (details go to the main error).
    pub fn headline(&self) -> String {
        match self {
            Self::Usage { msg, .. } => msg.clone(),
            Self::Network(_) => "Could not connect to iEngage".into(),
            Self::Session(detail) => {
                if detail.is_empty() {
                    "Your iEngage session expired".into()
                } else {
                    detail.clone()
                }
            }
            Self::General(msg) => msg.clone(),
            Self::Cancelled => "Operation cancelled".into(),
        }
    }

    /// Overall status label for the JSON envelope.
    pub fn label(&self) -> &'static str {
        match self {
            Self::Usage { .. } => "Usage error",
            Self::Network(_) => "Network error",
            Self::Session(_) => "Session expired",
            Self::General(_) => "Error",
            Self::Cancelled => "Cancelled",
        }
    }

    pub fn code(&self) -> i32 {
        match self {
            Self::Usage { .. } => 2,
            Self::Network(_) => 3,
            Self::Session(_) => 4,
            Self::Cancelled => 130,
            Self::General(_) => 1,
        }
    }

    pub fn parts(&self) -> (&'static str, String, String) {
        match self {
            Self::Usage { reason, next, .. } => ("usage_error", reason.clone(), next.clone()),
            Self::Network(detail) => (
                "network_error",
                detail.clone(),
                "Check your connection and try again.".into(),
            ),
            Self::Session(detail) => (
                "session_expired",
                if detail.is_empty() {
                    "The saved cookie is no longer valid.".into()
                } else {
                    // The detail is already the headline; don't repeat it.
                    String::new()
                },
                if command_name() == "login" {
                    "Copy a fresh Cookie header from a TimesheetHandler request.".into()
                } else {
                    "Run: timesheet login".into()
                },
            ),
            Self::General(msg) => ("general_error", msg.clone(), String::new()),
            Self::Cancelled => ("cancelled", "No changes were made.".into(), String::new()),
        }
    }

    pub fn report(&self) {
        // A failed stage already printed the headline as `✘ <stage>: <headline>`.
        let in_stage = STAGE_FAILED.swap(false, Ordering::Relaxed);
        match self {
            Self::Usage { msg, reason, next } => {
                if !in_stage {
                    fail(msg);
                }
                if !reason.is_empty() {
                    err(format!("  {reason}"));
                }
                if !next.is_empty() {
                    hint(next);
                }
            }
            Self::Network(detail) => {
                if !in_stage {
                    fail("Could not connect to iEngage");
                }
                if !detail.is_empty() && verbose() {
                    err(format!("  {detail}"));
                } else if !in_stage {
                    err("  Check your internet or VPN connection.");
                }
                hint("Try again once you are connected.");
            }
            Self::Session(_) => {
                if !in_stage {
                    fail(&self.headline());
                }
                // In `login` the stage line already carries the next step.
                if command_name() != "login" {
                    hint("Run: timesheet login");
                }
            }
            Self::General(msg) => {
                if !in_stage {
                    fail(msg);
                }
            }
            Self::Cancelled => {
                if !in_stage {
                    fail("Operation cancelled");
                }
                err("  No changes were made.");
            }
        }
    }
}

pub type Result<T> = std::result::Result<T, AppError>;
