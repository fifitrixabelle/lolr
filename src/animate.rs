use std::io::{self, BufRead, Cursor, IsTerminal, Write};
use std::thread;
use std::time::{Duration, Instant};

use anstyle_parse::{Params, Parser, Perform};
use clap::ValueEnum;
use crossterm::cursor::{Hide, RestorePosition, SavePosition, Show};
use crossterm::style::ResetColor;
use crossterm::terminal::{self, Clear, ClearType};
use crossterm::QueueableCommand;
use serde::{Deserialize, Serialize};
use unicode_width::UnicodeWidthStr;

use crate::gradient::Gradient;
use crate::render::{
    filter_replayed_animation_controls, ControlState, PreparedLine, RenderOpts, RenderStyle,
    Renderer,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AnimationDirection {
    Forward,
    Reverse,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AnimateOpts {
    pub gradient: Gradient,
    pub spread: f64,
    pub freq: f64,
    pub seed: f64,
    pub duration: u32,
    pub speed: f64,
    pub truecolor: bool,
    pub invert: bool,
}

impl Default for AnimateOpts {
    fn default() -> Self {
        Self {
            gradient: Gradient::Rainbow,
            spread: 3.0,
            freq: 0.1,
            seed: 0.0,
            duration: 6,
            speed: 40.0,
            truecolor: true,
            invert: false,
        }
    }
}

pub fn animate_line(line: &str, opts: &AnimateOpts) -> io::Result<()> {
    animate(line, opts)
}

struct LineWidth {
    columns: usize,
    unsafe_control: bool,
    printable: String,
}

impl LineWidth {
    fn flush_printable(&mut self) {
        self.columns = self
            .columns
            .saturating_add(UnicodeWidthStr::width(self.printable.as_str()));
        self.printable.clear();
    }
}

impl Perform for LineWidth {
    fn print(&mut self, ch: char) {
        self.printable.push(ch);
    }

    fn execute(&mut self, byte: u8) {
        self.flush_printable();
        if byte == b'\t' {
            self.columns = self.columns.saturating_add(8);
        } else {
            self.unsafe_control = true;
        }
    }

    fn csi_dispatch(&mut self, _: &Params, _: &[u8], _: bool, action: u8) {
        self.flush_printable();
        if action != b'm' {
            self.unsafe_control = true;
        }
    }

    fn esc_dispatch(&mut self, _: &[u8], _: bool, _: u8) {
        self.flush_printable();
        self.unsafe_control = true;
    }

    fn osc_dispatch(&mut self, _: &[&[u8]], _: bool) {
        self.flush_printable();
    }

    fn hook(&mut self, _: &Params, _: &[u8], _: bool, _: u8) {
        self.flush_printable();
        self.unsafe_control = true;
    }
}

fn is_plain_ascii_no_tabs(line: &str) -> bool {
    line.bytes().all(|byte| matches!(byte, b' '..=b'~'))
}

fn line_redraw_width(line: &str) -> Option<usize> {
    if is_plain_ascii_no_tabs(line) {
        return Some(line.len());
    }
    let mut parser: Parser = Parser::default();
    let mut width = LineWidth {
        columns: 0,
        unsafe_control: false,
        printable: String::new(),
    };
    for &byte in line.as_bytes() {
        parser.advance(&mut width, byte);
    }
    width.flush_printable();
    (!width.unsafe_control).then_some(width.columns)
}

#[cfg(test)]
fn can_redraw(line: &str, terminal_columns: Option<usize>) -> bool {
    terminal_columns
        .zip(line_redraw_width(line))
        .is_some_and(|(columns, width)| width < columns)
}

struct AnimationRun<'a> {
    opts: &'a AnimateOpts,
    style: &'a RenderStyle,
    direction: AnimationDirection,
    position: fn() -> Option<usize>,
    session: &'a mut AnimationSession,
    cleanup: bool,
}

/// An animation stream spanning multiple input readers.
/// Call `finish` after the last reader, including after errors, to restore the terminal.
/// Cursor queries must be disabled when a reader consumes terminal stdin, because
/// querying the terminal could consume those input bytes.
#[derive(Debug)]
pub struct AnimationSession {
    renderer: Renderer,
    controls: ControlState,
    query_cursor: bool,
    started: bool,
    position_available: bool,
}

impl AnimationSession {
    pub fn new(query_cursor: bool) -> Self {
        Self {
            renderer: Renderer::default(),
            controls: ControlState::default(),
            query_cursor,
            started: false,
            position_available: true,
        }
    }

    /// Animate a reader as part of this stream without resetting control state.
    pub fn animate_reader_styled_until<R, C>(
        &mut self,
        input: &mut R,
        opts: &AnimateOpts,
        style: &RenderStyle,
        direction: AnimationDirection,
        line_offset: &mut f64,
        cancelled: C,
    ) -> io::Result<()>
    where
        R: BufRead + ?Sized,
        C: Fn() -> bool,
    {
        animate_reader_to(
            &mut io::stdout(),
            input,
            AnimationRun {
                opts,
                style,
                direction,
                position: || {
                    // position() retries event-reader errors indefinitely. Check
                    // initialization before entering raw mode or sending a query.
                    if !io::stdout().is_terminal()
                        || crossterm::event::poll(Duration::ZERO).is_err()
                    {
                        return None;
                    }
                    crossterm::cursor::position()
                        .ok()
                        .map(|(column, _)| column as usize)
                },
                session: self,
                cleanup: false,
            },
            line_offset,
            thread::sleep,
            cancelled,
            || terminal::size().ok().map(|(columns, _)| columns as usize),
        )
    }

    /// Restore terminal colors and cursor visibility after the stream.
    pub fn finish(&mut self) -> io::Result<()> {
        self.finish_to(&mut io::stdout())
    }

    fn finish_to(&mut self, output: &mut impl Write) -> io::Result<()> {
        if !self.started {
            return Ok(());
        }
        self.started = false;
        output
            .queue(ResetColor)
            .and_then(|output| output.queue(Show))
            .and_then(Write::flush)
    }
}

fn frame_duration(opts: &AnimateOpts) -> io::Result<Duration> {
    let invalid = || {
        io::Error::new(io::ErrorKind::InvalidInput, "animation needs a finite positive speed and a representable duration of at least one frame")
    };
    if !opts.speed.is_finite() || opts.speed <= 0.0 || opts.duration == 0 {
        return Err(invalid());
    }
    let duration = Duration::try_from_secs_f64(1.0 / opts.speed).map_err(|_| invalid())?;
    duration
        .checked_mul(opts.duration - 1)
        .ok_or_else(invalid)?;
    Ok(duration)
}

fn animate_reader_to<W, R, S, C, Z>(
    stdout: &mut W,
    input: &mut R,
    run: AnimationRun<'_>,
    line_offset: &mut f64,
    mut sleep: S,
    cancelled: C,
    mut columns: Z,
) -> io::Result<()>
where
    W: Write,
    R: BufRead + ?Sized,
    S: FnMut(Duration),
    C: Fn() -> bool,
    Z: FnMut() -> Option<usize>,
{
    let opts = run.opts;
    let frame_duration = frame_duration(opts)?;

    let render_opts = RenderOpts {
        gradient: opts.gradient,
        spread: opts.spread,
        freq: opts.freq,
        truecolor: opts.truecolor,
        invert: opts.invert,
    };

    let session = run.session;
    let animation_result = (|| {
        if !session.started {
            session.started = true;
            stdout.queue(Hide)?;
        }
        let mut input_line = Vec::new();
        let mut rendered = Vec::new();
        loop {
            if cancelled() {
                return Ok(());
            }
            input_line.clear();
            if input.read_until(b'\n', &mut input_line)? == 0 {
                break;
            }
            if cancelled() {
                return Ok(());
            }
            *line_offset += 1.0;
            let continued_control = session.controls.is_pending();
            session.controls.advance(&input_line);
            let stream_safe = !continued_control && !session.controls.is_pending();
            let Ok(input_text) = std::str::from_utf8(&input_line) else {
                session.renderer.render_stream_into(
                    &input_line,
                    *line_offset,
                    &render_opts,
                    run.style,
                    &mut rendered,
                );
                stdout.write_all(&rendered)?;
                stdout.flush()?;
                continue;
            };
            let had_crlf = input_text.ends_with("\r\n");
            let had_newline = had_crlf || input_text.ends_with('\n');
            let line = input_text
                .strip_suffix("\r\n")
                .or_else(|| input_text.strip_suffix('\n'))
                .unwrap_or(input_text);
            let redraw = if stream_safe
                && session.query_cursor
                && session.position_available
                && !line.is_empty()
            {
                columns().and_then(|columns| {
                    let width = line_redraw_width(line).filter(|&width| width < columns)?;
                    let start = (run.position)();
                    session.position_available = start.is_some();
                    let start = start?;
                    (start.checked_add(width)? < columns).then_some((start, width))
                })
            } else {
                None
            };
            if let Some((start_column, redraw_width)) = redraw {
                stdout.queue(SavePosition)?;
                let replay_line = filter_replayed_animation_controls(line);
                let prepared = (opts.duration > 1).then(|| PreparedLine::new(replay_line.as_ref()));
                let same_replay = line == replay_line.as_ref();
                let started = Instant::now();
                for frame in 1..=opts.duration {
                    if cancelled() {
                        return Ok(());
                    }
                    if frame > 1 {
                        let elapsed = frame_duration * (frame - 1);
                        if let Some(deadline) = started.checked_add(elapsed) {
                            sleep(deadline.saturating_duration_since(Instant::now()));
                        }
                        if cancelled() {
                            return Ok(());
                        }
                        if columns().is_none_or(|columns| start_column + redraw_width >= columns) {
                            break;
                        }
                    }
                    stdout
                        .queue(RestorePosition)?
                        .queue(Clear(ClearType::UntilNewLine))?;
                    let phase = frame as f64 * opts.spread;
                    let offset = match run.direction {
                        AnimationDirection::Forward => *line_offset + phase,
                        AnimationDirection::Reverse => *line_offset - phase,
                    };
                    let frame_line = if frame == 1 {
                        line
                    } else {
                        replay_line.as_ref()
                    };
                    if let Some(prepared) = prepared.as_ref().filter(|_| frame > 1 || same_replay) {
                        prepared.render_into(offset, &render_opts, run.style, &mut rendered);
                    } else {
                        session.renderer.render_into(
                            frame_line,
                            offset,
                            &render_opts,
                            run.style,
                            &mut rendered,
                        );
                    }
                    stdout.write_all(&rendered)?;
                    stdout.flush()?;
                }
            } else {
                session.renderer.render_stream_into(
                    &input_line,
                    *line_offset,
                    &render_opts,
                    run.style,
                    &mut rendered,
                );
                stdout.write_all(&rendered)?;
                stdout.flush()?;
                continue;
            }
            if had_crlf {
                stdout.write_all(b"\r\n")?;
            } else if had_newline {
                stdout.write_all(b"\n")?;
            }
            stdout.flush()?;
        }
        Ok(())
    })();

    // Always attempt to restore terminal state on ordinary I/O errors.
    if run.cleanup {
        animation_result.and(session.finish_to(stdout))
    } else {
        animation_result
    }
}

pub fn animate(text: &str, opts: &AnimateOpts) -> io::Result<()> {
    animate_until(text, opts, || false)
}

/// Animate until all frames have rendered or `cancelled` becomes true.
/// Terminal colors and cursor visibility are restored in either case.
/// Invalid speeds or unrepresentable animation durations return `InvalidInput`.
pub fn animate_until<C>(text: &str, opts: &AnimateOpts, cancelled: C) -> io::Result<()>
where
    C: Fn() -> bool,
{
    let mut input = Cursor::new(text.as_bytes());
    let mut session = AnimationSession::new(true);
    let mut offset = opts.seed;
    let result = session.animate_reader_styled_until(
        &mut input,
        opts,
        &RenderStyle::default(),
        AnimationDirection::Forward,
        &mut offset,
        cancelled,
    );
    result.and(session.finish())
}

/// Animate input as lines arrive, without buffering the complete stream.
pub fn animate_reader_until<R, C>(input: &mut R, opts: &AnimateOpts, cancelled: C) -> io::Result<()>
where
    R: BufRead + ?Sized,
    C: Fn() -> bool,
{
    let mut line_offset = opts.seed;
    animate_reader_styled_until(
        input,
        opts,
        &RenderStyle::default(),
        AnimationDirection::Forward,
        &mut line_offset,
        cancelled,
    )
}

/// Animate streamed input with a palette, contrast setting, and persistent line offset.
pub fn animate_reader_styled_until<R, C>(
    input: &mut R,
    opts: &AnimateOpts,
    style: &RenderStyle,
    direction: AnimationDirection,
    line_offset: &mut f64,
    cancelled: C,
) -> io::Result<()>
where
    R: BufRead + ?Sized,
    C: Fn() -> bool,
{
    let mut session = AnimationSession::new(!io::stdin().is_terminal());
    let result =
        session.animate_reader_styled_until(input, opts, style, direction, line_offset, cancelled);
    result.and(session.finish())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::render_line;

    fn animate_default<W: Write, R: BufRead, S: FnMut(Duration), C: Fn() -> bool>(
        output: &mut W,
        input: &mut R,
        opts: &AnimateOpts,
        sleep: S,
        cancelled: C,
        columns: Option<usize>,
    ) -> io::Result<()> {
        let mut offset = opts.seed;
        animate_reader_to(
            output,
            input,
            AnimationRun {
                opts,
                style: &RenderStyle::default(),
                direction: AnimationDirection::Forward,
                position: || Some(0),
                session: &mut AnimationSession::new(true),
                cleanup: true,
            },
            &mut offset,
            sleep,
            cancelled,
            || columns,
        )
    }

    #[test]
    fn animate_opts_has_sane_defaults() {
        let opts = AnimateOpts::default();
        assert_eq!(opts.duration, 6);
        assert_eq!(opts.speed, 40.0);
        assert_eq!(opts.spread, 3.0);
    }

    #[test]
    fn animation_uses_ruby_phase_and_preserves_final_newline() {
        let opts = AnimateOpts {
            duration: 1,
            speed: 20.0,
            truecolor: true,
            seed: 10.0,
            ..AnimateOpts::default()
        };
        let mut output = Vec::new();
        animate_default(
            &mut output,
            &mut Cursor::new("x\n"),
            &opts,
            |_| {},
            || false,
            Some(80),
        )
        .unwrap();
        let output = String::from_utf8(output).unwrap();
        let expected = render_line(
            "x",
            10.0 + 1.0 + opts.spread,
            &RenderOpts {
                gradient: opts.gradient,
                spread: opts.spread,
                freq: opts.freq,
                truecolor: opts.truecolor,
                invert: opts.invert,
            },
        );
        assert!(output.contains(&expected));
        assert!(output.contains(&format!("{expected}\n")));
        assert!(output.ends_with("\x1b[0m\x1b[?25h"));
    }

    #[test]
    fn animation_animates_crlf_input_and_preserves_crlf_line_ending() {
        let opts = AnimateOpts {
            duration: 2,
            speed: 20.0,
            truecolor: true,
            seed: 10.0,
            ..AnimateOpts::default()
        };
        let mut output = Vec::new();
        animate_default(
            &mut output,
            &mut Cursor::new("x\r\n"),
            &opts,
            |_| {},
            || false,
            Some(80),
        )
        .unwrap();
        let output = String::from_utf8(output).unwrap();
        // Since duration is 2, it should perform cursor save & restore (animation redraws)
        assert!(output.contains("\x1b7") || output.contains("\x1b[s"));
        assert!(output.ends_with("\r\n\x1b[0m\x1b[?25h"));
    }

    #[test]
    fn cancelled_animation_restores_the_cursor() {
        let mut output = Vec::new();
        animate_default(
            &mut output,
            &mut Cursor::new("x"),
            &AnimateOpts::default(),
            |_| {},
            || true,
            Some(80),
        )
        .unwrap();
        assert!(output.ends_with(b"\x1b[0m\x1b[?25h"));
    }

    #[test]
    fn cancellation_stops_all_input_paths_before_reading() {
        for input in [b"A\rB\n".as_slice(), b"\xff\n", b"\n", b"too wide\n"] {
            let mut input = Cursor::new(input);
            let mut output = Vec::new();
            animate_default(
                &mut output,
                &mut input,
                &AnimateOpts::default(),
                |_| {},
                || true,
                Some(4),
            )
            .unwrap();
            assert_eq!(input.position(), 0);
            assert!(output.ends_with(b"\x1b[0m\x1b[?25h"));
            assert!(!output.contains(&b'A'));
        }
    }

    #[test]
    fn invalid_animation_timing_returns_error_without_terminal_output() {
        for speed in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::MIN_POSITIVE, 1e-19] {
            let mut output = Vec::new();
            let opts = AnimateOpts {
                speed,
                ..AnimateOpts::default()
            };
            let result = animate_default(
                &mut output,
                &mut Cursor::new("x"),
                &opts,
                |_| {},
                || false,
                Some(80),
            );
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidInput);
            assert!(output.is_empty());
        }
    }

    #[test]
    fn multiline_controls_render_once_and_animation_resumes_afterward() {
        for control in [
            b"\x1b]0;first\nsecond\x07".as_slice(),
            b"\x1bPfirst\n\xff\nsecond\x1b\\",
        ] {
            let input = [control, b"X\nY\n"].concat();
            let mut output = Vec::new();
            let opts = AnimateOpts {
                duration: 2,
                ..AnimateOpts::default()
            };
            animate_default(
                &mut output,
                &mut Cursor::new(input),
                &opts,
                |_| {},
                || false,
                Some(80),
            )
            .unwrap();
            assert!(output.windows(control.len()).any(|bytes| bytes == control));
            assert_eq!(output.iter().filter(|&&byte| byte == b'X').count(), 1);
            assert_eq!(output.iter().filter(|&&byte| byte == b'Y').count(), 2);
            assert!(output.ends_with(b"\x1b[0m\x1b[?25h"));
        }
    }

    #[test]
    fn unknown_cursor_position_disables_redraw() {
        let mut output = Vec::new();
        animate_reader_to(
            &mut output,
            &mut Cursor::new("A\nB\n"),
            AnimationRun {
                opts: &AnimateOpts::default(),
                style: &RenderStyle::default(),
                direction: AnimationDirection::Forward,
                position: || None,
                session: &mut AnimationSession::new(true),
                cleanup: true,
            },
            &mut 0.0,
            |_| {},
            || false,
            || Some(80),
        )
        .unwrap();
        assert_eq!(output.iter().filter(|&&byte| byte == b'A').count(), 1);
        assert_eq!(output.iter().filter(|&&byte| byte == b'B').count(), 1);
        assert!(!output.windows(2).any(|bytes| bytes == b"\x1b8"));
    }

    #[test]
    fn invalid_utf8_line_is_written_once_and_animation_continues() {
        let opts = AnimateOpts {
            duration: 2,
            ..AnimateOpts::default()
        };
        let mut output = Vec::new();
        animate_default(
            &mut output,
            &mut Cursor::new(b"\xff\nA\n"),
            &opts,
            |_| {},
            || false,
            Some(80),
        )
        .unwrap();
        assert!(output.windows(2).any(|bytes| bytes == b"\xff\n"));
        assert_eq!(output.iter().filter(|&&byte| byte == 0xff).count(), 1);
        assert!(output.contains(&b'A'));
        assert!(output.ends_with(b"\x1b[0m\x1b[?25h"));
    }

    #[test]
    fn wide_and_wrapped_lines_render_once() {
        let opts = AnimateOpts {
            duration: 3,
            ..AnimateOpts::default()
        };
        let mut output = Vec::new();
        animate_default(
            &mut output,
            &mut Cursor::new("界界\nabcde\n"),
            &opts,
            |_| {},
            || false,
            Some(4),
        )
        .unwrap();
        let output = String::from_utf8(output).unwrap();
        assert!(!output.contains("\x1b[s"));
        assert_eq!(output.matches('界').count(), 2);
        assert_eq!(output.matches('a').count(), 1);
    }

    #[test]
    fn redraw_width_treats_joined_emoji_as_one_glyph() {
        assert!(can_redraw("👩‍💻", Some(3)));
        assert!(!can_redraw("👩‍💻", Some(2)));
    }

    #[test]
    fn reads_next_line_after_first_line_has_been_written() {
        struct StreamingInput {
            next: usize,
            output: std::rc::Rc<std::cell::RefCell<Vec<u8>>>,
        }
        impl io::Read for StreamingInput {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.next == 1 && !self.output.borrow().contains(&b'a') {
                    return Err(io::Error::other(
                        "first line was not rendered before next read",
                    ));
                }
                let lines = [b"a\n".as_slice(), b"b\n".as_slice()];
                if self.next == lines.len() {
                    return Ok(0);
                }
                let bytes = lines[self.next];
                buf[..bytes.len()].copy_from_slice(bytes);
                self.next += 1;
                Ok(bytes.len())
            }
        }
        struct SharedOutput(std::rc::Rc<std::cell::RefCell<Vec<u8>>>);
        impl Write for SharedOutput {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0.borrow_mut().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let output = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let mut input = io::BufReader::with_capacity(
            2,
            StreamingInput {
                next: 0,
                output: output.clone(),
            },
        );
        animate_default(
            &mut SharedOutput(output),
            &mut input,
            &AnimateOpts {
                duration: 1,
                ..AnimateOpts::default()
            },
            |_| {},
            || false,
            Some(80),
        )
        .unwrap();
    }

    #[test]
    fn reverse_animation_uses_negative_phase_and_keeps_offset() {
        let opts = AnimateOpts {
            seed: 10.0,
            duration: 1,
            ..AnimateOpts::default()
        };
        let mut output = Vec::new();
        let mut offset = opts.seed;
        animate_reader_to(
            &mut output,
            &mut Cursor::new("x\n"),
            AnimationRun {
                opts: &opts,
                style: &RenderStyle::default(),
                direction: AnimationDirection::Reverse,
                position: || Some(0),
                session: &mut AnimationSession::new(true),
                cleanup: true,
            },
            &mut offset,
            |_| {},
            || false,
            || Some(80),
        )
        .unwrap();
        assert_eq!(offset, 11.0);
        let expected = render_line(
            "x",
            11.0 - opts.spread,
            &RenderOpts {
                gradient: opts.gradient,
                spread: opts.spread,
                freq: opts.freq,
                truecolor: opts.truecolor,
                invert: opts.invert,
            },
        );
        assert!(String::from_utf8(output).unwrap().contains(&expected));
    }

    #[test]
    fn prepared_animation_restores_terminal_after_write_error() {
        struct FailOneFrame {
            output: Vec<u8>,
            failed: bool,
        }
        impl Write for FailOneFrame {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                if !self.failed && bytes.contains(&b'A') {
                    self.failed = true;
                    return Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "frame write failed",
                    ));
                }
                self.output.extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut output = FailOneFrame {
            output: Vec::new(),
            failed: false,
        };
        let error = animate_default(
            &mut output,
            &mut Cursor::new("A"),
            &AnimateOpts::default(),
            |_| {},
            || false,
            Some(80),
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        assert!(output.failed);
        assert!(output.output.ends_with(b"\x1b[0m\x1b[?25h"));
    }

    #[test]
    fn prepared_animation_preserves_every_frame_and_direction() {
        let line = "\x1b]8;;https://example.com\x07e\u{301} 界 👩‍💻\x1b]8;;\x07\t!";
        for direction in [AnimationDirection::Forward, AnimationDirection::Reverse] {
            for compact in [false, true] {
                for truecolor in [false, true] {
                    let opts = AnimateOpts {
                        duration: 6,
                        truecolor,
                        ..AnimateOpts::default()
                    };
                    let style = RenderStyle {
                        compact,
                        ..RenderStyle::default()
                    };
                    let mut output = Vec::new();
                    let mut offset = 0.0;
                    animate_reader_to(
                        &mut output,
                        &mut Cursor::new(line),
                        AnimationRun {
                            opts: &opts,
                            style: &style,
                            direction,
                            position: || Some(0),
                            session: &mut AnimationSession::new(true),
                            cleanup: true,
                        },
                        &mut offset,
                        |_| {},
                        || false,
                        || Some(80),
                    )
                    .unwrap();
                    let render_opts = RenderOpts {
                        truecolor,
                        ..RenderOpts::default()
                    };
                    let mut remainder = output.as_slice();
                    for frame in 1..=opts.duration {
                        let phase = frame as f64 * opts.spread;
                        let offset = match direction {
                            AnimationDirection::Forward => 1.0 + phase,
                            AnimationDirection::Reverse => 1.0 - phase,
                        };
                        let expected =
                            crate::render::render_line_styled(line, offset, &render_opts, &style);
                        let start = remainder
                            .windows(expected.len())
                            .position(|bytes| bytes == expected.as_bytes())
                            .expect("frame must match uncached rendering");
                        remainder = &remainder[start + expected.len()..];
                    }
                    assert!(output.ends_with(b"\x1b[0m\x1b[?25h"));
                }
            }
        }
    }

    #[test]
    fn resize_stops_replaying_a_line_that_now_wraps() {
        let opts = AnimateOpts {
            duration: 3,
            ..AnimateOpts::default()
        };
        let mut output = Vec::new();
        let mut offset = 0.0;
        let checks = std::cell::Cell::new(0);
        animate_reader_to(
            &mut output,
            &mut Cursor::new("hello\n"),
            AnimationRun {
                opts: &opts,
                style: &RenderStyle::default(),
                direction: AnimationDirection::Forward,
                position: || Some(0),
                session: &mut AnimationSession::new(true),
                cleanup: true,
            },
            &mut offset,
            |_| {},
            || false,
            || {
                let checked = checks.get();
                checks.set(checked + 1);
                Some(if checked == 0 { 80 } else { 4 })
            },
        )
        .unwrap();
        let output = String::from_utf8(output).unwrap();
        assert_eq!(output.matches("\x1b8").count(), 1);
        assert!(output.ends_with("\x1b[0m\x1b[?25h"));
    }
}
