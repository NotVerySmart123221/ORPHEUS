//! Structured progress reporting and terminal progress bar rendering for
//! pure-Rust 104319 runtime derivation and unified CLI startup flows.

#![forbid(unsafe_code)]

use std::{
    env,
    io::{self, IsTerminal, Write},
    sync::Mutex,
    time::{Duration, Instant},
};

/// One progress update from the derivation pipeline or launcher workflow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProgressEvent {
    /// 1-based current step index (`1..=total_steps`).
    pub step_index: usize,
    /// Total number of macro steps (`>= 1`).
    pub total_steps: usize,
    /// Short identifier of the active step (e.g. `"collision"`, `"navigation"`, `"manifest"`).
    pub step_name: &'static str,
    /// Completed sub-items within the active step (`0..=sub_total`).
    pub sub_done: usize,
    /// Total sub-items within the active step (`>= 1`).
    pub sub_total: usize,
    /// Optional detail label (e.g. `"collision/0688.col"`).
    pub detail: String,
}

impl ProgressEvent {
    /// Overall percentage (`0..=100`) smoothly interpolating across macro steps
    /// and sub-item progress.
    pub fn percent(&self) -> u8 {
        if self.total_steps == 0 {
            return 100;
        }
        let step_idx = self.step_index.clamp(1, self.total_steps);
        let sub_frac = if self.sub_total == 0 {
            1.0
        } else {
            (self.sub_done.min(self.sub_total) as f64) / (self.sub_total as f64)
        };
        let overall = ((step_idx - 1) as f64 + sub_frac) / (self.total_steps as f64);
        (overall * 100.0).round().clamp(0.0, 100.0) as u8
    }
}

/// Thread-safe progress sink passed through `orpheus-assets` derivations.
pub trait ProgressSink: Send + Sync {
    fn on_progress(&self, event: ProgressEvent);
}

/// Zero-overhead sink used when callers do not display progress.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopProgress;

impl ProgressSink for NoopProgress {
    fn on_progress(&self, _event: ProgressEvent) {}
}

/// Output mode for [`TerminalProgress`] and [`StageProgress`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RenderMode {
    /// Interactive single-line `\r` progress bar (TTY).
    Bar,
    /// Clean newline-terminated milestone lines (non-TTY / CI / redirected logs).
    Plain,
    /// Silent (`ORPHEUS_PROGRESS=off`).
    Off,
}

impl RenderMode {
    pub fn detect_stderr() -> Self {
        Self::from_env_and_tty(
            env::var("ORPHEUS_PROGRESS").ok().as_deref(),
            io::stderr().is_terminal(),
        )
    }

    pub fn from_env_and_tty(env_val: Option<&str>, is_tty: bool) -> Self {
        match env_val.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            Some("off" | "none" | "0" | "false") => Self::Off,
            Some("plain" | "line" | "lines") => Self::Plain,
            Some("bar" | "tty") => Self::Bar,
            _ => {
                if is_tty {
                    Self::Bar
                } else {
                    Self::Plain
                }
            }
        }
    }
}

const BAR_WIDTH: usize = 20;
const BAR_REDRAW_INTERVAL: Duration = Duration::from_millis(40);

struct TerminalState {
    started: Instant,
    last_draw: Option<Instant>,
    last_step: usize,
    last_milestone_bucket: Option<u8>,
    last_line_len: usize,
    had_bar_line: bool,
}

impl TerminalState {
    fn new() -> Self {
        Self {
            started: Instant::now(),
            last_draw: None,
            last_step: 0,
            last_milestone_bucket: None,
            last_line_len: 0,
            had_bar_line: false,
        }
    }
}

/// Live terminal progress renderer for `orpheus-assets` derivation pipelines.
pub struct TerminalProgress {
    mode: RenderMode,
    state: Mutex<TerminalState>,
}

impl TerminalProgress {
    pub fn stderr() -> Self {
        Self::with_mode(RenderMode::detect_stderr())
    }

    pub fn with_mode(mode: RenderMode) -> Self {
        Self {
            mode,
            state: Mutex::new(TerminalState::new()),
        }
    }

    pub fn mode(&self) -> RenderMode {
        self.mode
    }

    /// Format and write one progress event to an arbitrary writer (used by both
    /// `stderr` and unit tests).
    pub fn render_to<W: Write>(&self, writer: &mut W, event: &ProgressEvent) -> io::Result<()> {
        if self.mode == RenderMode::Off {
            return Ok(());
        }
        let mut state = self.state.lock().expect("progress mutex");
        let elapsed = state.started.elapsed();
        let step_changed = state.last_step != event.step_index;
        let is_step_end = event.sub_total > 0 && event.sub_done >= event.sub_total;

        match self.mode {
            RenderMode::Off => Ok(()),
            RenderMode::Bar => {
                let now = Instant::now();
                let should_draw = step_changed
                    || is_step_end
                    || state
                        .last_draw
                        .is_none_or(|prev| now.duration_since(prev) >= BAR_REDRAW_INTERVAL);
                if !should_draw {
                    return Ok(());
                }
                state.last_step = event.step_index;
                state.last_draw = Some(now);
                let line = format_bar_line(event, elapsed);
                let pad = state.last_line_len.saturating_sub(line.chars().count());
                write!(writer, "\r{line}{}", " ".repeat(pad))?;
                writer.flush()?;
                state.last_line_len = line.chars().count();
                state.had_bar_line = true;
                Ok(())
            }
            RenderMode::Plain => {
                if step_changed {
                    state.last_step = event.step_index;
                    state.last_milestone_bucket = None;
                }
                let bucket = plain_milestone_bucket(event.sub_done, event.sub_total);
                let should_emit = if event.sub_total <= 4 {
                    step_changed && event.sub_done == 0
                } else {
                    step_changed || (bucket.is_some() && bucket != state.last_milestone_bucket)
                };
                if !should_emit {
                    return Ok(());
                }
                if bucket.is_some() {
                    state.last_milestone_bucket = bucket;
                }
                writeln!(writer, "{}", format_plain_line(event, elapsed))?;
                writer.flush()
            }
        }
    }

    /// Finish the progress bar cleanly with a final newline and summary line.
    pub fn finish(&self, summary: &str) {
        let mut stderr = io::stderr();
        let _ = self.finish_to(&mut stderr, summary);
    }

    pub fn finish_to<W: Write>(&self, writer: &mut W, summary: &str) -> io::Result<()> {
        if self.mode == RenderMode::Off {
            return Ok(());
        }
        let mut state = self.state.lock().expect("progress mutex");
        let elapsed = format_elapsed(state.started.elapsed());
        match self.mode {
            RenderMode::Off => Ok(()),
            RenderMode::Bar => {
                let bar = render_bar(100);
                let line = format!("[{bar}] 100% {summary} ({elapsed})");
                let pad = state.last_line_len.saturating_sub(line.chars().count());
                writeln!(writer, "\r{line}{}", " ".repeat(pad))?;
                state.had_bar_line = false;
                state.last_line_len = 0;
                writer.flush()
            }
            RenderMode::Plain => {
                writeln!(writer, "[done 100%] {summary} ({elapsed})")?;
                writer.flush()
            }
        }
    }
}

impl ProgressSink for TerminalProgress {
    fn on_progress(&self, event: ProgressEvent) {
        let mut stderr = io::stderr();
        let _ = self.render_to(&mut stderr, &event);
    }
}

/// Multi-stage launcher progress helper (e.g. `orpheus play` Stages 1..=4).
pub struct StageProgress {
    total_stages: usize,
    mode: RenderMode,
    started: Instant,
}

impl StageProgress {
    pub fn stderr(total_stages: usize) -> Self {
        Self::with_mode(total_stages, RenderMode::detect_stderr())
    }

    pub fn with_mode(total_stages: usize, mode: RenderMode) -> Self {
        Self {
            total_stages: total_stages.max(1),
            mode,
            started: Instant::now(),
        }
    }

    pub fn stage(&self, index: usize, message: &str) {
        let mut stderr = io::stderr();
        let _ = self.stage_to(&mut stderr, index, message);
    }

    pub fn stage_to<W: Write>(
        &self,
        writer: &mut W,
        index: usize,
        message: &str,
    ) -> io::Result<()> {
        if self.mode == RenderMode::Off {
            return Ok(());
        }
        let clamped = index.clamp(1, self.total_stages);
        let pct = (((clamped - 1) as f64 / self.total_stages as f64) * 100.0).round() as u8;
        let elapsed = format_elapsed(self.started.elapsed());
        match self.mode {
            RenderMode::Off => Ok(()),
            RenderMode::Bar => {
                let bar = render_bar(pct);
                writeln!(
                    writer,
                    "[{bar}] {pct:>3}% [Stage {clamped}/{}] {message} ({elapsed})",
                    self.total_stages
                )?;
                writer.flush()
            }
            RenderMode::Plain => {
                writeln!(
                    writer,
                    "[Stage {clamped}/{} {pct:>3}%] {message} ({elapsed})",
                    self.total_stages
                )?;
                writer.flush()
            }
        }
    }

    pub fn complete(&self, message: &str) {
        let mut stderr = io::stderr();
        let _ = self.complete_to(&mut stderr, message);
    }

    pub fn complete_to<W: Write>(&self, writer: &mut W, message: &str) -> io::Result<()> {
        if self.mode == RenderMode::Off {
            return Ok(());
        }
        let elapsed = format_elapsed(self.started.elapsed());
        match self.mode {
            RenderMode::Off => Ok(()),
            RenderMode::Bar => {
                let bar = render_bar(100);
                writeln!(
                    writer,
                    "[{bar}] 100% [Stage {}/{}] {message} ({elapsed})",
                    self.total_stages, self.total_stages
                )?;
                writer.flush()
            }
            RenderMode::Plain => {
                writeln!(
                    writer,
                    "[Stage {}/{} 100%] {message} ({elapsed})",
                    self.total_stages, self.total_stages
                )?;
                writer.flush()
            }
        }
    }
}

fn plain_milestone_bucket(done: usize, total: usize) -> Option<u8> {
    if total == 0 {
        return None;
    }
    let pct = (done.min(total) * 100) / total;
    if pct >= 100 {
        Some(4)
    } else if pct >= 75 {
        Some(3)
    } else if pct >= 50 {
        Some(2)
    } else if pct >= 25 {
        Some(1)
    } else {
        None
    }
}

fn render_bar(percent: u8) -> String {
    let filled = ((usize::from(percent.min(100)) * BAR_WIDTH) + 50) / 100;
    let filled = filled.min(BAR_WIDTH);
    let mut bar = String::with_capacity(BAR_WIDTH * 3);
    for _ in 0..filled {
        bar.push('█');
    }
    for _ in filled..BAR_WIDTH {
        bar.push('░');
    }
    bar
}

fn format_elapsed(elapsed: Duration) -> String {
    let secs = elapsed.as_secs();
    format!("{:02}:{:02}", secs / 60, secs % 60)
}

fn format_bar_line(event: &ProgressEvent, elapsed: Duration) -> String {
    let pct = event.percent();
    let bar = render_bar(pct);
    let sub = if event.sub_total > 1 {
        format!(
            " ({}/{})",
            event.sub_done.min(event.sub_total),
            event.sub_total
        )
    } else {
        String::new()
    };
    let detail = if event.detail.is_empty() {
        String::new()
    } else {
        format!(" {}", truncate_detail(&event.detail, 26))
    };
    format!(
        "[{bar}] {pct:>3}% [{}/{}] {}{sub}{detail} · {}",
        event.step_index,
        event.total_steps,
        event.step_name,
        format_elapsed(elapsed)
    )
}

fn format_plain_line(event: &ProgressEvent, elapsed: Duration) -> String {
    let pct = event.percent();
    let sub = if event.sub_total > 1 {
        format!(
            " ({}/{})",
            event.sub_done.min(event.sub_total),
            event.sub_total
        )
    } else {
        String::new()
    };
    let detail = if event.detail.is_empty() {
        String::new()
    } else {
        format!(" {}", event.detail)
    };
    format!(
        "[{}/{} {pct:>3}%] {}{sub}{detail} ({})",
        event.step_index,
        event.total_steps,
        event.step_name,
        format_elapsed(elapsed)
    )
}

fn truncate_detail(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_owned();
    }
    let keep = max_chars.saturating_sub(1);
    let tail: String = text.chars().skip(count - keep).collect();
    format!("…{tail}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_interpolates_monotonically_across_steps_and_sub_items() {
        let mut prev = 0u8;
        for step in 1..=10 {
            for sub in 0..=4 {
                let ev = ProgressEvent {
                    step_index: step,
                    total_steps: 10,
                    step_name: "collision",
                    sub_done: sub,
                    sub_total: 4,
                    detail: String::new(),
                };
                let pct = ev.percent();
                assert!(pct >= prev, "percent regressed from {prev} to {pct}");
                assert!(pct <= 100);
                prev = pct;
            }
        }
        assert_eq!(prev, 100);
    }

    #[test]
    fn bar_mode_renders_single_line_updates_and_finishes_cleanly() {
        let renderer = TerminalProgress::with_mode(RenderMode::Bar);
        let mut buf = Vec::new();
        renderer
            .render_to(
                &mut buf,
                &ProgressEvent {
                    step_index: 11,
                    total_steps: 19,
                    step_name: "collision",
                    sub_done: 95,
                    sub_total: 190,
                    detail: "collision/0688.col".into(),
                },
            )
            .unwrap();
        renderer.finish_to(&mut buf, "Runtime ready").unwrap();
        let text = String::from_utf8(buf).unwrap();
        assert!(text.contains("[11/19] collision (95/190)"));
        assert!(text.contains("100% Runtime ready"));
        assert!(text.ends_with('\n'));
    }

    #[test]
    fn plain_mode_emits_clean_milestone_lines_without_carriage_returns() {
        let renderer = TerminalProgress::with_mode(RenderMode::Plain);
        let mut buf = Vec::new();
        for done in 0..=20 {
            renderer
                .render_to(
                    &mut buf,
                    &ProgressEvent {
                        step_index: 1,
                        total_steps: 2,
                        step_name: "collision",
                        sub_done: done,
                        sub_total: 20,
                        detail: String::new(),
                    },
                )
                .unwrap();
        }
        let text = String::from_utf8(buf).unwrap();
        assert!(!text.contains('\r'), "plain mode must not emit \\r");
        let lines: Vec<&str> = text.lines().collect();
        // Start (0/20) + 25% (5/20) + 50% (10/20) + 75% (15/20) + 100% (20/20) = 5 lines.
        assert_eq!(lines.len(), 5, "unexpected lines: {lines:?}");
    }

    #[test]
    fn stage_progress_formats_four_stages() {
        let stages = StageProgress::with_mode(4, RenderMode::Plain);
        let mut buf = Vec::new();
        stages.stage_to(&mut buf, 1, "Runtime pack").unwrap();
        stages.stage_to(&mut buf, 2, "Local server").unwrap();
        stages.complete_to(&mut buf, "Launched").unwrap();
        let text = String::from_utf8(buf).unwrap();
        assert!(text.contains("[Stage 1/4   0%] Runtime pack"));
        assert!(text.contains("[Stage 2/4  25%] Local server"));
        assert!(text.contains("[Stage 4/4 100%] Launched"));
    }

    #[test]
    fn render_mode_respects_env_overrides() {
        assert_eq!(
            RenderMode::from_env_and_tty(Some("off"), true),
            RenderMode::Off
        );
        assert_eq!(
            RenderMode::from_env_and_tty(Some("plain"), true),
            RenderMode::Plain
        );
        assert_eq!(
            RenderMode::from_env_and_tty(Some("bar"), false),
            RenderMode::Bar
        );
        assert_eq!(RenderMode::from_env_and_tty(None, true), RenderMode::Bar);
        assert_eq!(RenderMode::from_env_and_tty(None, false), RenderMode::Plain);
    }
}
