use std::fs::File;
use std::io::{self, BufRead, BufReader, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use clap::parser::ValueSource;
use clap::{ArgAction, CommandFactory, FromArgMatches, Parser};
use clap_complete::{generate, Shell};
use crossterm::cursor::Show;
use crossterm::style::ResetColor;
use crossterm::QueueableCommand;

use lolr::{
    render_line_styled, AnimateOpts, AnimationDirection, AnimationSession, Background, Gradient,
    RenderOpts, RenderStyle, Renderer,
};

mod config;

use config::{Config, DEFAULT_DURATION, DEFAULT_FREQ, DEFAULT_SEED, DEFAULT_SPEED, DEFAULT_SPREAD};

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

#[derive(Parser, Debug)]
#[command(name = "lolr")]
#[command(about = "Rainbow colorizer for text")]
#[command(version, disable_version_flag = true)]
struct Args {
    /// Files to read (default: stdin; use - for stdin)
    #[arg()]
    files: Vec<String>,

    /// Use a specific config file
    #[arg(long, value_name = "PATH", conflicts_with = "no_config")]
    config: Option<PathBuf>,

    /// Ignore the config file and do not create one
    #[arg(long, conflicts_with_all = ["config", "print_config_path"])]
    no_config: bool,

    /// Print the resolved config path and exit
    #[arg(long, conflicts_with = "no_config")]
    print_config_path: bool,

    /// Rainbow spread
    #[arg(short = 'p', long, default_value_t = DEFAULT_SPREAD, value_parser = parse_minimum_f64)]
    spread: f64,

    /// Rainbow frequency
    #[arg(short = 'F', long, default_value_t = DEFAULT_FREQ, value_parser = parse_finite_f64)]
    freq: f64,

    /// Rainbow seed (0 = random)
    #[arg(short = 'S', long, default_value_t = DEFAULT_SEED)]
    seed: u64,

    /// Animate safely redrawable lines (file or piped input)
    #[arg(short, long, conflicts_with = "no_animate")]
    animate: bool,

    /// Disable animation configured in the config file
    #[arg(long)]
    no_animate: bool,

    /// Animation duration in frames
    #[arg(short, long, default_value_t = DEFAULT_DURATION, value_parser = parse_positive_u32)]
    duration: u32,

    /// Animation speed in frames per second
    #[arg(short, long, default_value_t = DEFAULT_SPEED, value_parser = parse_minimum_f64)]
    speed: f64,

    /// Invert foreground and background
    #[arg(short, long, conflicts_with = "no_invert")]
    invert: bool,

    /// Disable inversion configured in the config file
    #[arg(long)]
    no_invert: bool,

    /// Force 24-bit color
    #[arg(short, long, conflicts_with = "no_truecolor")]
    truecolor: bool,

    /// Disable 24-bit color, including automatic detection
    #[arg(long)]
    no_truecolor: bool,

    /// Force color even when stdout is not a TTY
    #[arg(short, long, conflicts_with = "no_force")]
    force: bool,

    /// Disable forced color configured in the config file
    #[arg(long)]
    no_force: bool,

    /// Gradient preset (available: rainbow, fire, ocean, pastel, neon, sunset, forest, synthwave, viridis, aura)
    #[arg(short, long, default_value_t = Gradient::default())]
    gradient: Gradient,

    /// Use a named palette from the config file
    #[arg(long, value_name = "NAME", conflicts_with = "gradient")]
    palette: Option<String>,

    /// Adjust colors for a dark or light terminal background
    #[arg(long, value_enum, conflicts_with_all = ["no_background", "invert"])]
    background: Option<Background>,

    /// Disable background contrast configured in the config file
    #[arg(long)]
    no_background: bool,

    /// Reduce repeated ANSI color codes (output bytes differ from lolcat)
    #[arg(long, conflicts_with = "no_compact")]
    compact: bool,

    /// Disable compact output configured in the config file
    #[arg(long)]
    no_compact: bool,

    /// Animation direction
    #[arg(long, value_enum, default_value = "forward")]
    direction: AnimationDirection,

    /// List available gradient presets and exit
    #[arg(long)]
    list_gradients: bool,

    /// Preview built-in gradients or one named palette and exit
    #[arg(long, num_args = 0..=1, default_missing_value = "all", value_name = "NAME", conflicts_with = "files")]
    preview: Option<String>,

    /// Continue the gradient across input files
    #[arg(long, conflicts_with = "no_continuous")]
    continuous: bool,

    /// Restart the gradient for each file
    #[arg(long)]
    no_continuous: bool,

    /// Generate shell completions and exit
    #[arg(long, value_name = "SHELL")]
    generate_completion: Option<Shell>,

    /// Print version
    #[arg(short = 'v', short_alias = 'V', long, action = ArgAction::Version)]
    version: Option<bool>,
}

fn parse_minimum_f64(value: &str) -> Result<f64, String> {
    let value = value
        .parse::<f64>()
        .map_err(|error| format!("invalid number: {error}"))?;
    if value.is_finite() && value >= 0.1 {
        Ok(value)
    } else {
        Err("must be a finite number >= 0.1".to_owned())
    }
}

fn parse_finite_f64(value: &str) -> Result<f64, String> {
    let value = value
        .parse::<f64>()
        .map_err(|error| format!("invalid number: {error}"))?;
    if value.is_finite() {
        Ok(value)
    } else {
        Err("must be a finite number".to_owned())
    }
}

fn parse_positive_u32(value: &str) -> Result<u32, String> {
    let value = value
        .parse::<u32>()
        .map_err(|error| format!("invalid integer: {error}"))?;
    if value > 0 {
        Ok(value)
    } else {
        Err("must be >= 1".to_owned())
    }
}

fn detect_truecolor() -> bool {
    std::env::var("COLORTERM")
        .map(|value| value == "truecolor" || value == "24bit")
        .unwrap_or(false)
}

fn no_color_requested() -> bool {
    std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty())
}

fn restore_terminal() {
    #[cfg(unix)]
    unsafe {
        let reset = b"\x1b[0m\x1b[?25h";
        libc::write(
            libc::STDOUT_FILENO,
            reset.as_ptr() as *const libc::c_void,
            reset.len(),
        );
    }
    #[cfg(not(unix))]
    {
        let mut stdout = io::stdout();
        let _ = stdout.queue(ResetColor);
        let _ = stdout.queue(Show);
        let _ = stdout.flush();
    }
}

enum CliError {
    Io(io::Error),
    Reported,
}

impl From<io::Error> for CliError {
    fn from(error: io::Error) -> Self {
        CliError::Io(error)
    }
}

fn main() {
    match run() {
        Ok(()) => {}
        Err(CliError::Reported) => {
            std::process::exit(1);
        }
        Err(CliError::Io(err)) => {
            if err.kind() == io::ErrorKind::BrokenPipe {
                std::process::exit(0);
            }
            eprintln!("lolr: {err}");
            std::process::exit(1);
        }
    }
}

fn run() -> Result<(), CliError> {
    let matches = Args::command().get_matches();
    let mut args = Args::from_arg_matches(&matches).expect("arguments should be valid");

    if args.list_gradients {
        let stdout = io::stdout();
        let mut stdout = stdout.lock();
        for gradient in Gradient::ALL {
            writeln!(stdout, "{}", gradient.as_str())?;
        }
        return Ok(());
    }

    if let Some(shell) = args.generate_completion {
        let mut cmd = Args::command();
        generate(shell, &mut cmd, "lolr", &mut io::stdout());
        return Ok(());
    }

    if let Some(choice) = args.preview.as_deref() {
        let stdout = io::stdout();
        let is_tty = stdout.is_terminal();
        let color = (is_tty || args.force)
            && (!no_color_requested()
                || matches.value_source("force") == Some(ValueSource::CommandLine));
        let opts = RenderOpts {
            gradient: Gradient::Rainbow,
            spread: args.spread,
            freq: args.freq,
            truecolor: args.truecolor || (!args.no_truecolor && detect_truecolor()),
            invert: args.invert,
        };
        let style = RenderStyle {
            palette: None,
            background: args.background,
            compact: args.compact,
        };
        let mut stdout = stdout.lock();
        let gradients: Vec<Gradient> = if choice == "all" {
            Gradient::ALL.to_vec()
        } else {
            Gradient::from_name(choice).into_iter().collect()
        };
        for gradient in gradients {
            let sample = format!(
                "{:<10} The quick brown fox jumps over the lazy dog",
                gradient.as_str()
            );
            if color {
                writeln!(
                    stdout,
                    "{}",
                    render_line_styled(
                        &sample,
                        1.0,
                        &RenderOpts {
                            gradient,
                            ..opts.clone()
                        },
                        &style
                    )
                )?;
            } else {
                writeln!(stdout, "{sample}")?;
            }
        }
        if choice != "all" && Gradient::from_name(choice).is_none() {
            let config = if args.no_config {
                Config::default()
            } else {
                let path = Config::resolve_path(args.config.as_deref())?;
                Config::load_if_exists(&path)?
            };
            let palette = config.palette_named(choice)?;
            let sample = format!("{choice:<10} The quick brown fox jumps over the lazy dog");
            if color {
                let style = RenderStyle {
                    palette: Some(palette),
                    ..style
                };
                writeln!(
                    stdout,
                    "{}",
                    render_line_styled(&sample, 1.0, &opts, &style)
                )?;
            } else {
                writeln!(stdout, "{sample}")?;
            }
        }
        return Ok(());
    }

    let config_path = if args.no_config {
        None
    } else {
        Some(Config::resolve_path(args.config.as_deref())?)
    };

    if args.print_config_path {
        let stdout = io::stdout();
        let mut stdout = stdout.lock();
        writeln!(
            stdout,
            "{}",
            config_path
                .expect("config path should be resolved")
                .display()
        )?;
        return Ok(());
    }

    let config = if let Some(path) = config_path {
        Config::load_or_create(&path)?
    } else {
        Config::default()
    };
    apply_config(&mut args, &matches, &config);

    if args.invert && args.background.is_some() {
        return Err(CliError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "--background cannot be combined with --invert: contrast adjustment applies to foreground colors",
        )));
    }

    let style = RenderStyle {
        palette: args
            .palette
            .as_deref()
            .map(|name| config.palette_named(name))
            .transpose()?,
        background: args.background,
        compact: args.compact,
    };

    let stdout = io::stdout();
    let is_stdout_tty = stdout.is_terminal();
    if is_stdout_tty {
        let _ = ctrlc::set_handler(|| {
            INTERRUPTED.store(true, Ordering::Relaxed);
            restore_terminal();
            std::process::exit(130);
        });
    }

    if !args.force && (!is_stdout_tty || no_color_requested()) {
        let mut stdout = stdout.lock();
        return with_inputs(&args.files, |input| {
            io::copy(input, &mut stdout)?;
            Ok(())
        });
    }

    let seed = if args.seed == 0 {
        fastrand::u8(..) as f64
    } else {
        args.seed as f64
    };

    let render_opts = RenderOpts {
        gradient: args.gradient,
        spread: args.spread,
        freq: args.freq,
        truecolor: args.truecolor || (!args.no_truecolor && detect_truecolor()),
        invert: args.invert,
    };

    if args.animate && is_stdout_tty {
        let animate_opts = AnimateOpts {
            gradient: render_opts.gradient,
            spread: render_opts.spread,
            freq: render_opts.freq,
            seed,
            duration: args.duration,
            speed: args.speed,
            truecolor: render_opts.truecolor,
            invert: render_opts.invert,
        };
        let mut line_offset = seed;
        let reads_terminal_stdin = io::stdin().is_terminal()
            && (args.files.is_empty() || args.files.iter().any(|path| path == "-"));
        let mut session = AnimationSession::new(!reads_terminal_stdin);
        let result = with_inputs(&args.files, |input| {
            if INTERRUPTED.load(Ordering::Relaxed) {
                return Ok(());
            }
            if !args.continuous {
                line_offset = seed;
            }
            session.animate_reader_styled_until(
                input,
                &animate_opts,
                &style,
                args.direction,
                &mut line_offset,
                || INTERRUPTED.load(Ordering::Relaxed),
            )
        });
        return result.and(session.finish().map_err(CliError::Io));
    }

    let mut stdout = stdout.lock();
    let mut offset = seed;
    let mut renderer = Renderer::default();
    let render_result = if is_stdout_tty {
        with_inputs(&args.files, |input| {
            // Ruby lolcat restarts the seeded gradient for each input source.
            if !args.continuous {
                offset = seed;
            }
            render_stream(
                input,
                &mut stdout,
                &render_opts,
                &style,
                &mut offset,
                &mut renderer,
            )
        })
    } else {
        let mut writer = io::BufWriter::with_capacity(64 * 1024, &mut stdout);
        let result = with_inputs(&args.files, |input| {
            if !args.continuous {
                offset = seed;
            }
            render_stream(
                input,
                &mut writer,
                &render_opts,
                &style,
                &mut offset,
                &mut renderer,
            )
        });
        let flush_result = writer.flush().map_err(CliError::Io);
        result.and(flush_result)
    };
    let cleanup_result = if is_stdout_tty {
        stdout
            .queue(ResetColor)
            .and_then(|stdout| stdout.queue(Show))
            .and_then(Write::flush)
    } else {
        Ok(())
    };
    render_result.and(cleanup_result.map_err(CliError::Io))
}

fn apply_config(args: &mut Args, matches: &clap::ArgMatches, config: &Config) {
    let from_cli = |name| matches.value_source(name) == Some(ValueSource::CommandLine);

    if !from_cli("spread") {
        args.spread = config.spread;
    }
    if !from_cli("freq") {
        args.freq = config.freq;
    }
    if !from_cli("seed") {
        args.seed = config.seed;
    }
    if from_cli("no_animate") {
        args.animate = false;
    } else if !from_cli("animate") {
        args.animate = config.animate;
    }
    if !from_cli("duration") {
        args.duration = config.duration;
    }
    if !from_cli("speed") {
        args.speed = config.speed;
    }
    if from_cli("no_invert") {
        args.invert = false;
    } else if !from_cli("invert") {
        args.invert = config.invert;
    }
    if from_cli("no_truecolor") {
        args.truecolor = false;
    } else if !from_cli("truecolor") {
        args.truecolor = config.truecolor;
    }
    if from_cli("no_force") {
        args.force = false;
    } else if !from_cli("force") {
        args.force = config.force;
    }
    if !from_cli("gradient") {
        args.gradient = config.gradient;
    }
    if !from_cli("palette") && !from_cli("gradient") {
        args.palette = config.palette.clone();
    }
    if from_cli("no_background") {
        args.background = None;
    } else if !from_cli("background") {
        args.background = config.background;
    }
    if !from_cli("direction") {
        args.direction = config.direction;
    }
    if from_cli("no_continuous") {
        args.continuous = false;
    } else if !from_cli("continuous") {
        args.continuous = config.continuous;
    }
    if from_cli("no_compact") {
        args.compact = false;
    } else if !from_cli("compact") {
        args.compact = config.compact;
    }
}

fn with_inputs<F>(files: &[String], mut process: F) -> Result<(), CliError>
where
    F: FnMut(&mut dyn BufRead) -> io::Result<()>,
{
    let stdin = io::stdin();
    if files.is_empty() {
        return process(&mut stdin.lock()).map_err(CliError::Io);
    }

    let mut had_error = false;
    for path in files {
        if path == "-" {
            if let Err(error) = process(&mut stdin.lock()) {
                if error.kind() == io::ErrorKind::BrokenPipe {
                    return Err(CliError::Io(error));
                }
                eprintln!("lolr: -: {error}");
                had_error = true;
            }
        } else {
            match File::open(Path::new(path)) {
                Ok(file) => {
                    if let Err(error) = process(&mut BufReader::new(file)) {
                        if error.kind() == io::ErrorKind::BrokenPipe {
                            return Err(CliError::Io(error));
                        }
                        eprintln!("lolr: {path}: {error}");
                        had_error = true;
                    }
                }
                Err(error) => {
                    eprintln!("lolr: {path}: {error}");
                    had_error = true;
                }
            }
        }
    }
    if had_error {
        Err(CliError::Reported)
    } else {
        Ok(())
    }
}

fn render_stream(
    input: &mut dyn BufRead,
    output: &mut dyn Write,
    opts: &RenderOpts,
    style: &RenderStyle,
    offset: &mut f64,
    renderer: &mut Renderer,
) -> io::Result<()> {
    let mut line = Vec::new();
    let mut rendered = Vec::new();
    loop {
        if INTERRUPTED.load(Ordering::Relaxed) {
            return Ok(());
        }
        line.clear();
        if input.read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        *offset += 1.0;
        renderer.render_stream_into(&line, *offset, opts, style, &mut rendered);
        output.write_all(&rendered)?;
    }
}
