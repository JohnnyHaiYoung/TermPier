//! T17 real-wiring tests. These drive actual product exits:
//! * Store::save_config + SQLite read-back (user text is sanitized before persistence)
//! * app::run's startup-banner helper and real CLI error stderr (spawns the built binary)
//! * the installed panic hook in a child test process (captured stderr)
//! * error text helper used by the CLI echo.

use std::process::Command;
use tempfile::TempDir;
use termpier::app::startup_banner;
use termpier::cli::{CliOptions, RunConfig};
use termpier::m1::errors::contains_secret_material;
use termpier::model::{EnvTag, GroupKind, SshHostDraft};
use termpier::store::{Profile, Store};

fn normal_run(dir: &TempDir) -> RunConfig {
    RunConfig::from_options(&CliOptions {
        demo: false,
        data_dir: Some(dir.path().into()),
        ..Default::default()
    })
}

fn contains_bytes(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle.as_bytes())
}

#[test]
fn store_save_config_sanitizes_user_text_before_sqlite_persistence() {
    let dir = tempfile::tempdir().unwrap();
    let run = normal_run(&dir);
    let mut store = Store::open(&run.db_path, Profile::Normal).unwrap();
    let mut config = store.load_config().unwrap();

    let secret_group = "WIRED-GROUP-SECRET-3d8e";
    let secret_name = "WIRED-NAME-SECRET-3d8e";
    let secret_notes = "WIRED-NOTES-SECRET-3d8e";
    let secret_dsn = "WIRED-DSN-SECRET-3d8e";
    let secret_jump = "WIRED-JUMP-SECRET-3d8e";
    let secret_dir = "WIRED-DIR-SECRET-3d8e";
    let group = config
        .add_group(
            GroupKind::Ssh,
            &format!("team password={secret_group} 运维组"),
            None,
        )
        .unwrap();
    config
        .add_ssh_host(SshHostDraft {
            name: format!("api password={secret_name} 生产"),
            address: "192.0.2.10".into(),
            port: 22,
            username: "dev".into(),
            env: EnvTag::Test,
            group_id: Some(group.id.clone()),
        })
        .unwrap();
    {
        let host = &mut config.ssh_hosts[0];
        host.notes = format!(
            "运维备注 password={secret_notes}\n连接 postgres://alice:{secret_dsn}@db.example/prod"
        );
        host.proxy_jump = Some(format!("ssh://bob:{secret_jump}@jump.example:2222"));
        host.initial_directory = Some(format!("/srv/password={secret_dir}/work"));
    }

    // Ordinary non-secret text must survive byte-for-byte.
    config
        .add_ssh_host(SshHostDraft {
            name: "ordinary".into(),
            address: "198.51.100.7".into(),
            port: 2222,
            username: "ops".into(),
            env: EnvTag::Production,
            group_id: None,
        })
        .unwrap();
    {
        let host = &mut config.ssh_hosts[1];
        host.notes = "维护窗口：周三 02:00；联系人 ops@example.com".into();
        host.proxy_jump = Some("ops@bastion.example:2222".into());
        host.initial_directory = Some("/srv/orders".into());
    }

    let saved = store
        .save_config(&config)
        .expect("save_config should succeed");
    let secrets = [
        secret_group,
        secret_name,
        secret_notes,
        secret_dsn,
        secret_jump,
        secret_dir,
    ];

    // Returned snapshot is the sanitized snapshot that was persisted.
    for secret in secrets {
        assert!(!saved.ssh_hosts[0].notes.contains(secret));
        assert!(!saved.ssh_hosts[0].name.contains(secret));
        assert!(!saved.groups[0].name.contains(secret));
    }
    assert!(saved.ssh_hosts[0].notes.contains("[REDACTED]"));
    assert!(saved.ssh_hosts[0]
        .proxy_jump
        .as_deref()
        .unwrap()
        .contains("[REDACTED"));
    assert!(saved.ssh_hosts[0]
        .initial_directory
        .as_deref()
        .unwrap()
        .contains("[REDACTED]"));
    assert_eq!(
        saved.ssh_hosts[1].notes,
        "维护窗口：周三 02:00；联系人 ops@example.com"
    );
    assert_eq!(
        saved.ssh_hosts[1].proxy_jump.as_deref(),
        Some("ops@bastion.example:2222")
    );
    assert_eq!(
        saved.ssh_hosts[1].initial_directory.as_deref(),
        Some("/srv/orders")
    );
    assert_eq!(saved.ssh_hosts[1].name, "ordinary");
    assert_eq!(saved.ssh_hosts[1].address, "198.51.100.7");
    assert_eq!(saved.ssh_hosts[1].port, 2222);

    // Store round-trip and direct SQLite read-back contain no recognized secret.
    let loaded = store.load_config().unwrap();
    assert_eq!(loaded, saved);
    let raw_db = std::fs::read(&run.db_path).unwrap();
    for secret in secrets {
        assert!(
            !contains_bytes(&raw_db, secret),
            "raw SQLite file still contains {secret}"
        );
    }
    let conn = rusqlite::Connection::open(&run.db_path).unwrap();
    let rows: Vec<(String, String, Option<String>, Option<String>)> = conn
        .prepare("SELECT name, notes, proxy_jump, initial_directory FROM ssh_hosts ORDER BY rowid")
        .unwrap()
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(rows.len(), 2);
    for secret in secrets {
        assert!(!rows[0].0.contains(secret));
        assert!(!rows[0].1.contains(secret));
        assert!(!rows[0].2.as_deref().unwrap_or("").contains(secret));
        assert!(!rows[0].3.as_deref().unwrap_or("").contains(secret));
    }
    assert_eq!(rows[1].0, "ordinary");
    assert_eq!(rows[1].1, "维护窗口：周三 02:00；联系人 ops@example.com");
    assert_eq!(rows[1].2.as_deref(), Some("ops@bastion.example:2222"));
    for (name, notes, jump, initial) in &rows {
        let combined = format!(
            "{name}\n{notes}\n{}\n{}",
            jump.as_deref().unwrap_or(""),
            initial.as_deref().unwrap_or("")
        );
        assert!(
            !contains_secret_material(&combined),
            "persisted config text still contains a recognized secret: {combined:?}"
        );
    }

    // The caller's snapshot is not mutated; only persisted/saved output is sanitized.
    assert!(config.ssh_hosts[0].notes.contains(secret_notes));
}

#[test]
fn startup_banner_redacts_secret_like_data_dir_but_keeps_ordinary_path() {
    let secret = "WIRED-BANNER-SECRET-a1b2";
    let dirty = startup_banner(
        "正式配置",
        std::path::Path::new(&format!("/tmp/password={secret}/normal")),
    );
    assert!(dirty.contains("TermPier | profile=正式配置 | data_dir="));
    assert!(dirty.contains("[REDACTED]"), "banner: {dirty}");
    assert!(!dirty.contains(secret));
    assert!(!contains_secret_material(&dirty));

    let ordinary = startup_banner(
        "正式配置",
        std::path::Path::new("C:/Users/alice/AppData/Roaming/TermPier/normal"),
    );
    assert_eq!(
        ordinary,
        "TermPier | profile=正式配置 | data_dir=C:/Users/alice/AppData/Roaming/TermPier/normal"
    );
}

#[test]
fn real_cli_error_stderr_redacts_unknown_argument_secrets() {
    let binary = env!("CARGO_BIN_EXE_termpier");
    let secret_password = "WIRED-CLI-PASSWORD-7e2f";
    let secret_dsn = "WIRED-CLI-DSN-SECRET-7e2f";

    let output = Command::new(binary)
        .arg(format!("--password={secret_password}"))
        .output()
        .expect("spawn built termpier binary");
    assert_eq!(output.status.code(), Some(2), "invalid CLI must exit 2");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("未知参数"), "stderr: {stderr}");
    assert!(stderr.contains("[REDACTED]"), "stderr: {stderr}");
    assert!(
        !stderr.contains(secret_password),
        "CLI echoed raw password: {stderr}"
    );
    assert!(
        !contains_secret_material(&stderr),
        "CLI stderr still secret-shaped: {stderr}"
    );

    let output = Command::new(binary)
        .arg(format!("--jump=ssh://alice:{secret_dsn}@jump.example:2222"))
        .output()
        .expect("spawn built termpier binary");
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("未知参数"), "stderr: {stderr}");
    assert!(
        !stderr.contains(secret_dsn),
        "CLI echoed raw DSN secret: {stderr}"
    );
    assert!(
        !contains_secret_material(&stderr),
        "CLI stderr still secret-shaped: {stderr}"
    );
}

#[test]
fn panic_hook_child_probe() {
    if std::env::var_os("TERMPIER_PANIC_HOOK_PROBE").is_none() {
        return;
    }
    termpier::m1::secret_audit::install_secret_safe_panic_hook();
    panic!(
        "probe crashed postgres://alice:WIRED-PANIC-DSN@db.example:5432/prod password=WIRED-PANIC-PASSWORD Authorization: Bearer WIRED-PANIC-BEARER"
    );
}

#[test]
fn installed_panic_hook_sanitizes_real_stderr_payload() {
    let exe = std::env::current_exe().unwrap();
    let output = Command::new(exe)
        .arg("--exact")
        .arg("panic_hook_child_probe")
        .arg("--nocapture")
        .env("TERMPIER_PANIC_HOOK_PROBE", "1")
        .env("RUST_BACKTRACE", "0")
        .output()
        .expect("spawn child test process");
    assert!(
        !output.status.success(),
        "the child probe is expected to panic and fail"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("TermPier crash report (redacted)"),
        "hook output missing from child stderr: {stderr}"
    );
    for secret in [
        "WIRED-PANIC-DSN",
        "WIRED-PANIC-PASSWORD",
        "WIRED-PANIC-BEARER",
    ] {
        assert!(
            !stderr.contains(secret),
            "installed panic hook leaked {secret}: {stderr}"
        );
    }
    assert!(
        !contains_secret_material(&stderr),
        "child stderr still secret-shaped: {stderr}"
    );
}
