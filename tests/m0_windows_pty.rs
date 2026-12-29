#![cfg(windows)]

use std::io::{Read, Write};
use std::path::Path;
use std::process::ExitStatus;
use std::thread;
use std::time::{Duration, Instant};

use alacritty_terminal::event::{OnResize, WindowSize};
use alacritty_terminal::tty::{
    self, ChildEvent, EventedPty, EventedReadWrite, Options, Pty, Shell,
};

const TIMEOUT: Duration = Duration::from_secs(20);

/// The child-exit watcher is independent from the ConPTY reader thread. With
/// `drain_on_exit` enabled, the final bytes can become readable shortly after
/// `ChildEvent::Exited` is observed, so a failing wait must keep draining for a
/// bounded grace period instead of rejecting the output immediately.
const EXIT_DRAIN_GRACE: Duration = Duration::from_millis(500);

fn spawn_shell(program: &str, args: &[&str], working_directory: &Path) -> Pty {
    let options = Options {
        shell: Some(Shell::new(
            program.to_owned(),
            args.iter().map(|arg| (*arg).to_owned()).collect(),
        )),
        working_directory: Some(working_directory.to_owned()),
        drain_on_exit: true,
        env: Default::default(),
        escape_args: true,
    };
    let size = WindowSize {
        num_lines: 24,
        num_cols: 80,
        cell_width: 8,
        cell_height: 16,
    };
    tty::new(&options, size, 0).unwrap_or_else(|error| panic!("failed to start {program}: {error}"))
}

fn pump(pty: &mut Pty, output: &mut Vec<u8>) {
    let mut buffer = [0_u8; 4096];
    loop {
        match pty.reader().read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => output.extend_from_slice(&buffer[..read]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => panic!("ConPTY read failed: {error}"),
        }
    }
}

fn send(pty: &mut Pty, input: &str) {
    pty.writer().write_all(input.as_bytes()).unwrap();
    pty.writer().flush().unwrap();
}

fn wait_for_output(pty: &mut Pty, needle: &str) -> (Vec<u8>, Option<ExitStatus>) {
    let started = Instant::now();
    let mut output = Vec::new();
    loop {
        pump(pty, &mut output);
        if String::from_utf8_lossy(&output).contains(needle) {
            return (output, None);
        }
        if let Some(ChildEvent::Exited(status)) = pty.next_child_event() {
            let Some(status) = status else {
                panic!("ConPTY child exit status must be available");
            };
            let exited_at = Instant::now();
            loop {
                pump(pty, &mut output);
                if String::from_utf8_lossy(&output).contains(needle) {
                    return (output, Some(status));
                }
                assert!(
                    exited_at.elapsed() <= EXIT_DRAIN_GRACE,
                    "shell exited before output {needle:?}: {status:?}; output={:?}",
                    String::from_utf8_lossy(&output)
                );
                thread::sleep(Duration::from_millis(10));
            }
        }
        assert!(
            started.elapsed() <= TIMEOUT,
            "timed out waiting for {needle:?}; output={:?}",
            String::from_utf8_lossy(&output)
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for_success(
    pty: &mut Pty,
    output: &mut Vec<u8>,
    observed_exit: Option<ExitStatus>,
) -> ExitStatus {
    if let Some(status) = observed_exit {
        assert!(status.success(), "shell failed: {status:?}");
        return status;
    }
    let started = Instant::now();
    loop {
        pump(pty, output);
        if let Some(ChildEvent::Exited(status)) = pty.next_child_event() {
            let status = status.expect("ConPTY child exit status must be available");
            assert!(status.success(), "shell failed: {status:?}");
            return status;
        }
        assert!(
            started.elapsed() <= TIMEOUT,
            "timed out waiting for shell exit; output={:?}",
            String::from_utf8_lossy(output)
        );
        thread::sleep(Duration::from_millis(10));
    }
}

/// Windows may expose TEMP through an 8.3 short path while PowerShell reports
/// the canonical long path (or vice versa). Both name the same directory, so
/// compare filesystem-canonical paths case-insensitively instead of raw text.
fn assert_cwd_matches(output: &str, prefix: &str, expected: &Path) {
    let actual = output
        .lines()
        .map(str::trim)
        .find_map(|line| line.strip_prefix(prefix))
        .map(str::trim)
        .unwrap_or_else(|| panic!("missing {prefix} in output: {output:?}"));
    let actual = std::fs::canonicalize(actual).unwrap_or_else(|_| Path::new(actual).to_path_buf());
    let expected = std::fs::canonicalize(expected).unwrap_or_else(|_| expected.to_path_buf());
    assert!(
        actual
            .to_string_lossy()
            .eq_ignore_ascii_case(&expected.to_string_lossy()),
        "CWD mismatch: expected {expected:?}, got {actual:?} (raw {actual:?})"
    );
}

fn print_evidence(output: &[u8]) {
    for line in String::from_utf8_lossy(output)
        .lines()
        .filter(|line| line.contains("M0_"))
    {
        println!("{line}");
    }
}

#[test]
fn real_powershell_conpty_supports_io_resize_cwd_and_clean_exit() {
    let directory = tempfile::tempdir().unwrap();
    let mut pty = spawn_shell(
        "powershell.exe",
        &["-NoLogo", "-NoProfile", "-NonInteractive"],
        directory.path(),
    );
    pty.on_resize(WindowSize {
        num_lines: 40,
        num_cols: 120,
        cell_width: 8,
        cell_height: 16,
    });
    send(
        &mut pty,
        "$OutputEncoding = [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); Write-Output \"M0_PS_VERSION=$($PSVersionTable.PSVersion)\"; Write-Output \"M0_PS_CWD=$((Get-Location).Path)\"; Write-Output \"M0_PS_SIZE=$($Host.UI.RawUI.WindowSize.Width)x$($Host.UI.RawUI.WindowSize.Height)\"; Write-Output 'M0_PS_UTF8=中文🙂'; exit\r",
    );

    let (mut output, observed_exit) = wait_for_output(&mut pty, "M0_PS_UTF8=中文🙂");
    wait_for_success(&mut pty, &mut output, observed_exit);
    let text = String::from_utf8_lossy(&output);
    assert!(text.contains("M0_PS_VERSION=5.1."));
    assert_cwd_matches(&text, "M0_PS_CWD=", directory.path());
    assert!(text.contains("M0_PS_SIZE=120x40"));
    print_evidence(&output);
}

#[test]
fn real_cmd_conpty_supports_io_cwd_and_clean_exit() {
    let directory = tempfile::tempdir().unwrap();
    let mut pty = spawn_shell("cmd.exe", &["/D", "/Q"], directory.path());
    send(&mut pty, "echo M0_CMD_CWD=%CD% & echo M0_CMD_OK & exit\r");

    let (mut output, observed_exit) = wait_for_output(&mut pty, "M0_CMD_OK");
    wait_for_success(&mut pty, &mut output, observed_exit);
    let text = String::from_utf8_lossy(&output);
    assert_cwd_matches(&text, "M0_CMD_CWD=", directory.path());
    print_evidence(&output);
}
