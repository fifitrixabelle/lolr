use assert_cmd::Command;
use predicates::prelude::*;
use std::fs;
use std::io::Write;
use std::ops::{Deref, DerefMut};
use std::path::Path;
use tempfile::{NamedTempFile, TempDir};

struct LolrCommand {
    command: Command,
    _config_home: TempDir,
}

impl Deref for LolrCommand {
    type Target = Command;

    fn deref(&self) -> &Self::Target {
        &self.command
    }
}

impl DerefMut for LolrCommand {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.command
    }
}

fn lolr() -> LolrCommand {
    let config_home = tempfile::tempdir().unwrap();
    let command = lolr_with_config_home(config_home.path());
    LolrCommand {
        command,
        _config_home: config_home,
    }
}

fn lolr_with_config_home(config_home: &Path) -> Command {
    let mut command = Command::new(assert_cmd::cargo::cargo_bin!("lolr"));
    command.env("XDG_CONFIG_HOME", config_home);
    command.env_remove("NO_COLOR");
    command
}

fn write_config(config_home: &Path, contents: &str) {
    let config_dir = config_home.join("lolr");
    fs::create_dir_all(&config_dir).unwrap();
    fs::write(config_dir.join("config.toml"), contents).unwrap();
}

#[test]
fn help_works() {
    lolr()
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("Rainbow colorizer"))
        .stdout(predicate::str::contains(
            "available: rainbow, fire, ocean, pastel, neon, sunset, forest, synthwave, viridis, aura",
        ));
}

#[test]
fn version_works() {
    lolr()
        .arg("--version")
        .assert()
        .success()
        .stdout(predicate::str::contains("lolr"));
}

#[test]
fn ruby_compatible_short_version_works() {
    lolr()
        .arg("-v")
        .assert()
        .success()
        .stdout(predicate::str::contains("lolr"));
}

#[test]
fn stdin_produces_ansi() {
    lolr()
        .arg("--force")
        .write_stdin("test")
        .assert()
        .success()
        .stdout(predicate::str::contains("\x1b["));
}

#[test]
fn gradient_option_works() {
    lolr()
        .args(["--force", "--gradient", "fire"])
        .write_stdin("test")
        .assert()
        .success()
        .stdout(predicate::str::contains("\x1b["));
}

#[test]
fn lists_available_gradients() {
    let config_home = tempfile::tempdir().unwrap();
    lolr_with_config_home(config_home.path())
        .arg("--list-gradients")
        .assert()
        .success()
        .stdout("rainbow\nfire\nocean\npastel\nneon\nsunset\nforest\nsynthwave\nviridis\naura\n");
    assert!(!config_home.path().join("lolr/config.toml").exists());
}

#[test]
fn creates_default_xdg_config_on_first_run() {
    let config_home = tempfile::tempdir().unwrap();

    lolr_with_config_home(config_home.path())
        .write_stdin("test")
        .assert()
        .success();

    let config = fs::read_to_string(config_home.path().join("lolr/config.toml")).unwrap();
    assert!(config.contains("spread = 3.0"));
    assert!(config.contains("gradient = \"rainbow\""));
    assert!(config.contains("force = false"));
}

#[test]
fn config_values_apply_and_cli_values_take_precedence() {
    let config_home = tempfile::tempdir().unwrap();
    write_config(
        config_home.path(),
        "force = true\ntruecolor = true\nseed = 1\ngradient = \"fire\"\n",
    );

    lolr_with_config_home(config_home.path())
        .args(["--gradient", "rainbow"])
        .write_stdin("A\n")
        .assert()
        .success()
        .stdout("\x1b[38;2;153;223;7mA\x1b[39m\n");
}

#[test]
fn rejects_invalid_config_values() {
    let config_home = tempfile::tempdir().unwrap();
    write_config(config_home.path(), "duration = 0\n");

    lolr_with_config_home(config_home.path())
        .write_stdin("test")
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "invalid config value for duration",
        ));
}

#[test]
fn rejects_unknown_config_keys_to_catch_typos() {
    let config_home = tempfile::tempdir().unwrap();
    write_config(config_home.path(), "gradent = \"aura\"\n");

    lolr_with_config_home(config_home.path())
        .write_stdin("test")
        .assert()
        .failure()
        .stderr(predicate::str::contains("unknown field `gradent`"));
}

#[test]
fn no_config_bypasses_a_broken_config() {
    let config_home = tempfile::tempdir().unwrap();
    write_config(config_home.path(), "this is not toml");

    lolr_with_config_home(config_home.path())
        .arg("--no-config")
        .write_stdin("test")
        .assert()
        .success()
        .stdout("test");
}

#[test]
fn negative_flags_override_configured_booleans() {
    let config_home = tempfile::tempdir().unwrap();
    write_config(
        config_home.path(),
        "force = true\ntruecolor = true\nseed = 1\n",
    );

    lolr_with_config_home(config_home.path())
        .arg("--no-force")
        .write_stdin("test")
        .assert()
        .success()
        .stdout("test");

    lolr_with_config_home(config_home.path())
        .env_remove("COLORTERM")
        .arg("--no-truecolor")
        .write_stdin("A\n")
        .assert()
        .success()
        .stdout("\x1b[38;5;154mA\x1b[39m\n");
}

#[test]
fn supports_custom_and_environment_config_paths() {
    let directory = tempfile::tempdir().unwrap();
    let cli_config = directory.path().join("cli.toml");
    let env_config = directory.path().join("env.toml");
    fs::write(&cli_config, "force = true\n").unwrap();
    fs::write(&env_config, "force = false\n").unwrap();

    lolr()
        .env("LOLR_CONFIG", &env_config)
        .args(["--config", cli_config.to_str().unwrap()])
        .write_stdin("test")
        .assert()
        .success()
        .stdout(predicate::str::contains("\x1b["));

    lolr()
        .env("LOLR_CONFIG", &env_config)
        .arg("--print-config-path")
        .assert()
        .success()
        .stdout(format!("{}\n", env_config.display()));
}

#[test]
fn never_overwrites_an_existing_config() {
    let config_home = tempfile::tempdir().unwrap();
    let original = "# keep this comment\nforce = false\n";
    write_config(config_home.path(), original);

    lolr_with_config_home(config_home.path())
        .write_stdin("test")
        .assert()
        .success();

    assert_eq!(
        fs::read_to_string(config_home.path().join("lolr/config.toml")).unwrap(),
        original
    );
}

#[test]
fn rejects_non_finite_frequency_from_cli() {
    lolr().args(["--freq", "NaN"]).assert().failure();
}

#[test]
fn spread_option_works() {
    lolr()
        .args(["--force", "--spread", "5.0"])
        .write_stdin("test")
        .assert()
        .success();
}

#[test]
fn freq_option_works() {
    lolr()
        .args(["--force", "--freq", "0.2"])
        .write_stdin("test")
        .assert()
        .success();
}

#[test]
fn rejects_invalid_gradient() {
    lolr()
        .args(["--force", "--gradient", "wat"])
        .write_stdin("test")
        .assert()
        .failure()
        .stderr(predicate::str::contains("unknown gradient"));
}

#[test]
fn rejects_out_of_range_animation_values() {
    for args in [["--spread", "0"], ["--speed", "0"], ["--duration", "0"]] {
        lolr().args(args).assert().failure();
    }
}

#[test]
fn force_preserves_missing_final_newline() {
    lolr()
        .args(["--force", "--truecolor", "--seed", "1"])
        .write_stdin("x")
        .assert()
        .success()
        .stdout(predicate::str::ends_with("x\x1b[39m"));
}

#[test]
fn forced_stream_preserves_multiline_ansi_controls() {
    for control in [
        b"\x1b[3\n1m".as_slice(),
        b"\x1b]0;first\nsecond\x07",
        b"\x1bPfirst\nsecond\x1b\\",
        b"\x1b]0;first\n\xff\nsecond\x07",
    ] {
        let input = [control, b"X\n"].concat();
        for compact in [false, true] {
            let mut command = lolr();
            command.args(["--no-config", "--force", "--truecolor", "--seed", "1"]);
            if compact {
                command.arg("--compact");
            }
            let output = command.write_stdin(input.as_slice()).assert().success();
            let output = &output.get_output().stdout;
            assert!(output.starts_with(control), "{output:?}");
            assert!(output[control.len()..].starts_with(b"\x1b[38;2;"));
        }
    }
}

#[test]
fn no_color_mode_is_byte_transparent() {
    let input = vec![0xff, 0xfe, b'b', b'i', b'n', b'a', b'r', b'y', 0x00];
    lolr()
        .write_stdin(input.clone())
        .assert()
        .success()
        .stdout(input);
}

#[test]
fn forced_color_passes_invalid_utf8_lines_through_and_continues() {
    let input = b"A\n\xff\xfe\nB\n".to_vec();
    let output = lolr()
        .args(["--force", "--truecolor", "--seed", "1"])
        .write_stdin(input)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    assert!(output.starts_with(b"\x1b[38;2;153;223;7mA\x1b[39m\n\xff\xfe\n"));
    assert!(output.ends_with(b"B\x1b[39m\n"));
}

#[test]
fn deterministic_truecolor_output_matches_ruby_lolcat() {
    lolr()
        .args(["--force", "--truecolor", "--seed", "1"])
        .write_stdin("A\n")
        .assert()
        .success()
        .stdout("\x1b[38;2;153;223;7mA\x1b[39m\n");
}

#[test]
fn deterministic_256_output_matches_ruby_lolcat() {
    lolr()
        .env_remove("COLORTERM")
        .args(["--force", "--seed", "1"])
        .write_stdin("A\n")
        .assert()
        .success()
        .stdout("\x1b[38;5;154mA\x1b[39m\n");
}

#[test]
fn dash_reads_stdin_in_file_order() {
    let mut first = NamedTempFile::new().unwrap();
    let mut last = NamedTempFile::new().unwrap();
    first.write_all(b"first\n").unwrap();
    last.write_all(b"last\n").unwrap();

    lolr()
        .args([
            first.path().to_str().unwrap(),
            "-",
            last.path().to_str().unwrap(),
        ])
        .write_stdin("middle\n")
        .assert()
        .success()
        .stdout("first\nmiddle\nlast\n");
}

#[test]
fn preview_shows_builtins_without_creating_config() {
    let config_home = tempfile::tempdir().unwrap();
    let output = lolr_with_config_home(config_home.path())
        .arg("--preview")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let output = String::from_utf8(output).unwrap();
    assert_eq!(output.matches("The quick brown fox").count(), 10);
    assert!(!output.contains("\x1b["));
    assert!(!config_home.path().join("lolr/config.toml").exists());

    lolr()
        .args(["--preview", "--force"])
        .assert()
        .success()
        .stdout(predicate::str::contains("\x1b["));
}

#[test]
fn previews_a_named_palette_without_creating_or_rewriting_config() {
    let config_home = tempfile::tempdir().unwrap();
    let config = "[palettes]\ncandy = [\"#ff0000\", \"#0000ff\"]\n";
    write_config(config_home.path(), config);
    lolr_with_config_home(config_home.path())
        .args(["--preview", "candy", "--force"])
        .assert()
        .success()
        .stdout(predicate::str::contains("\x1b["));
    lolr_with_config_home(config_home.path())
        .args(["--preview", "candy"])
        .assert()
        .success()
        .stdout(predicate::str::starts_with("candy"));
    assert_eq!(
        fs::read_to_string(config_home.path().join("lolr/config.toml")).unwrap(),
        config
    );

    let empty_home = tempfile::tempdir().unwrap();
    lolr_with_config_home(empty_home.path())
        .args(["--preview", "missing"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unknown palette"));
    assert!(!empty_home.path().join("lolr/config.toml").exists());
}

#[test]
fn compact_cli_and_config_override_reduce_output() {
    let config_home = tempfile::tempdir().unwrap();
    write_config(
        config_home.path(),
        "force = true\ntruecolor = true\nfreq = 0.0\ncompact = true\n",
    );
    let compact = lolr_with_config_home(config_home.path())
        .write_stdin("abc\n")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let normal = lolr_with_config_home(config_home.path())
        .arg("--no-compact")
        .write_stdin("abc\n")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    assert!(compact.len() < normal.len());
    assert_eq!(compact.iter().filter(|byte| **byte == 0x1b).count(), 2);
}

#[test]
fn continuous_keeps_color_position_across_files() {
    let mut first = NamedTempFile::new().unwrap();
    let mut second = NamedTempFile::new().unwrap();
    first.write_all(b"A\n").unwrap();
    second.write_all(b"A\n").unwrap();
    let files = [
        first.path().to_str().unwrap(),
        second.path().to_str().unwrap(),
    ];
    let output = |extra: &[&str]| {
        let mut command = lolr();
        command.args(["--force", "--truecolor", "--seed", "1"]);
        command.args(extra);
        command.args(files);
        String::from_utf8(command.assert().success().get_output().stdout.clone()).unwrap()
    };
    let restarted = output(&[]);
    let split = restarted.len() / 2;
    assert_eq!(&restarted[..split], &restarted[split..]);
    let continuous = output(&["--continuous"]);
    assert_eq!(&continuous[..split], &restarted[..split]);
    assert_ne!(&continuous[split..], &restarted[split..]);

    let config_home = tempfile::tempdir().unwrap();
    write_config(
        config_home.path(),
        "force = true\ntruecolor = true\nseed = 1\ncontinuous = true\n",
    );
    let configured = String::from_utf8(
        lolr_with_config_home(config_home.path())
            .args(files)
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap();
    assert_eq!(configured, continuous);
    let overridden = String::from_utf8(
        lolr_with_config_home(config_home.path())
            .arg("--no-continuous")
            .args(files)
            .assert()
            .success()
            .get_output()
            .stdout
            .clone(),
    )
    .unwrap();
    assert_eq!(overridden, restarted);
}

#[test]
fn named_palette_and_gradient_override_work() {
    let config_home = tempfile::tempdir().unwrap();
    write_config(config_home.path(), "force = true\ntruecolor = true\nfreq = 0.0\npalette = \"candy\"\n[palettes]\ncandy = [\"#ff0000\", \"#0000ff\"]\n");
    lolr_with_config_home(config_home.path())
        .write_stdin("A\n")
        .assert()
        .success()
        .stdout("\x1b[38;2;127;0;127mA\x1b[39m\n");
    lolr_with_config_home(config_home.path())
        .args(["--gradient", "rainbow"])
        .write_stdin("A\n")
        .assert()
        .success()
        .stdout("\x1b[38;2;128;237;18mA\x1b[39m\n");
    lolr_with_config_home(config_home.path())
        .args(["--palette", "missing"])
        .write_stdin("A\n")
        .assert()
        .failure()
        .stderr(predicate::str::contains("unknown palette"));
}

#[test]
fn no_color_is_overridden_by_configured_or_explicit_force() {
    let config_home = tempfile::tempdir().unwrap();
    write_config(config_home.path(), "force = false\n");
    lolr_with_config_home(config_home.path())
        .env("NO_COLOR", "1")
        .write_stdin("A\n")
        .assert()
        .success()
        .stdout("A\n");
    write_config(config_home.path(), "force = true\n");
    lolr_with_config_home(config_home.path())
        .env("NO_COLOR", "1")
        .write_stdin("A\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("\x1b["));
    lolr_with_config_home(config_home.path())
        .env("NO_COLOR", "1")
        .arg("--force")
        .write_stdin("A\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("\x1b["));
}

#[test]
fn contrast_can_be_overridden_and_does_not_combine_with_invert() {
    let config_home = tempfile::tempdir().unwrap();
    write_config(
        config_home.path(),
        "force = true\ntruecolor = true\nfreq = 0.0\nbackground = \"light\"\n",
    );
    let adjusted = lolr_with_config_home(config_home.path())
        .write_stdin("A\n")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let unadjusted = lolr_with_config_home(config_home.path())
        .arg("--no-background")
        .write_stdin("A\n")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    assert_ne!(adjusted, unadjusted);
    assert_eq!(unadjusted, b"\x1b[38;2;128;237;18mA\x1b[39m\n");
    lolr_with_config_home(config_home.path())
        .arg("--invert")
        .write_stdin("A\n")
        .assert()
        .failure()
        .stderr(predicate::str::contains("cannot be combined"));
}

#[test]
fn invalid_palette_is_rejected_with_its_name() {
    for color in ["#bad", "#+12345"] {
        let config_home = tempfile::tempdir().unwrap();
        write_config(
            config_home.path(),
            &format!("[palettes]\ncandy = [\"{color}\", \"#0000ff\"]\n"),
        );
        lolr_with_config_home(config_home.path())
            .write_stdin("A\n")
            .assert()
            .failure()
            .stderr(predicate::str::contains("palettes.candy"));
    }
}

#[test]
fn missing_file_reports_error_and_continues_processing() {
    let mut file1 = NamedTempFile::new().unwrap();
    let mut file2 = NamedTempFile::new().unwrap();
    file1.write_all(b"first\n").unwrap();
    file2.write_all(b"second\n").unwrap();

    let missing = "missing_nonexistent_test_file.txt";

    lolr()
        .args([
            file1.path().to_str().unwrap(),
            missing,
            file2.path().to_str().unwrap(),
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains(format!("lolr: {missing}: ")))
        .stdout(predicate::str::contains("first\n"))
        .stdout(predicate::str::contains("second\n"));
}

#[test]
fn resolves_config_via_appdata_when_home_is_unset() {
    let directory = tempfile::tempdir().unwrap();
    let appdata = directory.path().join("AppData/Roaming");
    fs::create_dir_all(appdata.join("lolr")).unwrap();
    let expected = appdata.join("lolr/config.toml");
    fs::write(&expected, "force = true\n").unwrap();

    let mut command = assert_cmd::Command::new(assert_cmd::cargo::cargo_bin!("lolr"));
    command.env_remove("XDG_CONFIG_HOME");
    command.env_remove("HOME");
    command.env_remove("LOLR_CONFIG");
    command.env("APPDATA", &appdata);
    command
        .arg("--print-config-path")
        .assert()
        .success()
        .stdout(format!("{}\n", expected.display()));
}

#[test]
fn generate_completion_outputs_shell_script() {
    let config_home = tempfile::tempdir().unwrap();
    lolr_with_config_home(config_home.path())
        .args(["--generate-completion", "bash"])
        .assert()
        .success()
        .stdout(predicate::str::contains("_lolr"));
    assert!(!config_home.path().join("lolr/config.toml").exists());
}

#[cfg(unix)]
fn animated_pty(
    files: &[&Path],
    input: &[u8],
    stdin_file: Option<&Path>,
    mut respond: impl FnMut(&[u8]) -> Option<Vec<u8>>,
) -> Vec<u8> {
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;
    use std::process::Command;
    use std::time::{Duration, Instant};
    use std::{ptr, thread};

    let mut master = 0;
    let mut slave = 0;
    let mut size = libc::winsize {
        ws_row: 2,
        ws_col: 10,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    assert_eq!(
        unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                ptr::null_mut(),
                ptr::null_mut(),
                &mut size,
            )
        },
        0
    );
    let redirected_input = stdin_file.map(|path| fs::File::open(path).unwrap());
    let input_fd = redirected_input.as_ref().map(AsRawFd::as_raw_fd);
    let mut child = unsafe {
        Command::new(assert_cmd::cargo::cargo_bin!("lolr"))
            .args(["--no-config", "--force", "-a", "-d", "2", "-s", "10000"])
            .args(files)
            .pre_exec(move || {
                libc::close(master);
                if libc::login_tty(slave) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if let Some(fd) = input_fd {
                    if libc::dup2(fd, libc::STDIN_FILENO) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                Ok(())
            })
            .spawn()
            .unwrap()
    };
    unsafe {
        libc::close(slave);
        let flags = libc::fcntl(master, libc::F_GETFL);
        libc::fcntl(master, libc::F_SETFL, flags | libc::O_NONBLOCK);
        assert_eq!(
            libc::write(master, input.as_ptr().cast(), input.len()),
            input.len() as isize
        );
    }
    let mut output = Vec::new();
    let started = Instant::now();
    let status = loop {
        let mut bytes = [0; 4096];
        let count = unsafe { libc::read(master, bytes.as_mut_ptr().cast(), bytes.len()) };
        if count > 0 {
            output.extend_from_slice(&bytes[..count as usize]);
            if let Some(reply) = respond(&output) {
                assert_eq!(
                    unsafe { libc::write(master, reply.as_ptr().cast(), reply.len()) },
                    reply.len() as isize
                );
            }
        } else if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if started.elapsed() > Duration::from_secs(5) {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("animation did not finish");
        }
        thread::sleep(Duration::from_millis(5));
    };
    unsafe {
        libc::close(master);
    }
    assert!(status.success());
    output
}

#[cfg(unix)]
#[test]
fn animation_does_not_replay_a_file_that_wraps_from_the_current_column() {
    let directory = TempDir::new().unwrap();
    let first = directory.path().join("first");
    let second = directory.path().join("second");
    fs::write(&first, "AAAAAAAA").unwrap();
    fs::write(&second, "BBBBBBBB").unwrap();
    let mut answered = 0;
    let output = animated_pty(&[&first, &second], b"", None, |output| {
        let queries = output
            .windows(4)
            .filter(|bytes| *bytes == b"\x1b[6n")
            .count();
        if answered < queries {
            let reply = if answered == 0 {
                b"\x1b[1;1R"
            } else {
                b"\x1b[1;9R"
            };
            answered += 1;
            Some(reply.to_vec())
        } else {
            None
        }
    });
    assert_eq!(
        output
            .windows(4)
            .filter(|bytes| *bytes == b"mB\x1b[")
            .count(),
        8,
        "{output:?}"
    );
}

#[cfg(unix)]
#[test]
fn animation_preserves_ansi_controls_across_files() {
    let directory = TempDir::new().unwrap();
    let first = directory.path().join("first");
    let second = directory.path().join("second");
    fs::write(&first, "\x1b]0;first\n").unwrap();
    fs::write(&second, "second\x07X\n").unwrap();
    let output = animated_pty(&[&first, &second], b"", None, |output| {
        output.ends_with(b"\x1b[6n").then(|| b"\x1b[1;1R".to_vec())
    });
    // The PTY expands the input's LF to CRLF, but no color/cursor codes may
    // appear inside the OSC string.
    let control = b"\x1b]0;first\r\nsecond\x07";
    assert!(
        output.windows(control.len()).any(|bytes| bytes == control),
        "{output:?}"
    );
}

#[cfg(unix)]
#[test]
fn terminal_input_is_not_consumed_by_cursor_queries() {
    let mut injected = false;
    let mut eof_sent = false;
    let output = animated_pty(&[], b"FIRST\n", None, |output| {
        if !injected && output.ends_with(b"\x1b[6n") {
            injected = true;
            return Some(b"SECOND\n\x1b[1;1R".to_vec());
        }
        if !eof_sent && output.windows(4).any(|bytes| bytes == b"mT\x1b[") {
            eof_sent = true;
            return Some(if injected {
                b"\x04".to_vec()
            } else {
                b"SECOND\n\x04".to_vec()
            });
        }
        None
    });
    assert!(
        output.windows(4).any(|bytes| bytes == b"mN\x1b["),
        "SECOND must be colored: {output:?}"
    );
    assert!(!output.windows(4).any(|bytes| bytes == b"\x1b[6n"));
}

#[cfg(unix)]
#[test]
fn redirected_stdin_animation_reads_cursor_reply_from_the_terminal() {
    let mut input = NamedTempFile::new().unwrap();
    input.write_all(b"hello\n").unwrap();
    let output = animated_pty(&[], b"", Some(input.path()), |output| {
        output.ends_with(b"\x1b[6n").then(|| b"\x1b[1;1R".to_vec())
    });
    assert_eq!(
        output
            .windows(4)
            .filter(|bytes| *bytes == b"mh\x1b[")
            .count(),
        2
    );
    assert!(output.ends_with(b"\x1b[0m\x1b[?25h"));
}

#[cfg(unix)]
#[test]
fn redirected_stdin_without_a_cursor_reply_falls_back_once() {
    let mut input = NamedTempFile::new().unwrap();
    input.write_all(b"hello\nagain\n").unwrap();
    let output = animated_pty(&[], b"", Some(input.path()), |_| None);
    assert_eq!(
        output
            .windows(4)
            .filter(|bytes| *bytes == b"\x1b[6n")
            .count(),
        1
    );
    assert_eq!(
        output
            .windows(4)
            .filter(|bytes| *bytes == b"mh\x1b[")
            .count(),
        1
    );
    assert_eq!(
        output
            .windows(4)
            .filter(|bytes| *bytes == b"mg\x1b[")
            .count(),
        1
    );
    assert!(output.ends_with(b"\x1b[0m\x1b[?25h"));
}

#[cfg(unix)]
#[test]
fn sigint_stops_interactive_lolr_and_restores_terminal() {
    use std::os::unix::process::CommandExt;
    use std::process::Command;
    use std::time::{Duration, Instant};
    use std::{ptr, thread};

    let mut master: libc::c_int = 0;
    let mut slave: libc::c_int = 0;
    assert_eq!(
        unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            )
        },
        0
    );

    let bin_path = assert_cmd::cargo::cargo_bin!("lolr");
    let mut child = unsafe {
        Command::new(bin_path)
            .pre_exec(move || {
                libc::close(master);
                if libc::login_tty(slave) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            })
            .spawn()
            .unwrap()
    };

    unsafe {
        libc::close(slave);
    }

    thread::sleep(Duration::from_millis(300));

    unsafe {
        libc::kill(child.id() as libc::pid_t, libc::SIGINT);
    }

    // Set master to non-blocking so we can read any emitted terminal sequences
    unsafe {
        let flags = libc::fcntl(master, libc::F_GETFL);
        libc::fcntl(master, libc::F_SETFL, flags | libc::O_NONBLOCK);
    }

    let start = Instant::now();
    let mut status = None;
    let mut output = Vec::new();
    let mut buf = [0u8; 1024];

    while start.elapsed() < Duration::from_secs(3) {
        let n = unsafe { libc::read(master, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
        if n > 0 {
            output.extend_from_slice(&buf[..n as usize]);
        }
        if let Ok(Some(s)) = child.try_wait() {
            status = Some(s);
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }

    unsafe {
        libc::close(master);
    }

    let status = status.expect("interactive lolr should exit promptly after SIGINT");
    assert_eq!(status.code(), Some(130));
    assert!(output
        .windows(10)
        .any(|window| window == b"\x1b[0m\x1b[?25h"));
}
