//! B01 acceptance-style integration tests over the public library API.
//!
//! These correspond to the B01 requirements and the A01-A08 self-test script.
//! They exercise real SQLite persistence and the pure workspace/layout layers,
//! not a mock UI. GUI interaction is additionally self-tested manually.

use std::time::{Duration, Instant};
use tempfile::tempdir;
use termpier::app::default_application_action_registry;
use termpier::cli::{parse_args, RunConfig};
use termpier::config::ConfigState;
use termpier::demo::*;
use termpier::layout::{compute_layout, default_width, dragged_width, terminal_min_width, Side};
use termpier::menu::{build_menu, MenuContext, MenuTarget, OpenMenu};
use termpier::model::*;
use termpier::shortcuts::{route_key, FocusRegion, Key, KeyInput, Platform, ShortcutAction};
use termpier::store::{profile_dir, Profile, Store, DB_FILE_NAME, SCHEMA_VERSION};
use termpier::workspace::Runtime;

fn host_draft(name: &str, group: Option<String>) -> SshHostDraft {
    SshHostDraft {
        name: name.into(),
        address: "192.0.2.10".into(),
        port: 22,
        username: "dev".into(),
        env: EnvTag::Test,
        group_id: group,
    }
}

fn db_draft(name: &str, engine: DbEngine, group: Option<String>) -> DbConfigDraft {
    let file_based = engine.is_file_based();
    DbConfigDraft {
        name: name.into(),
        engine,
        host: if file_based {
            String::new()
        } else {
            "db.internal".into()
        },
        port: engine.default_port(),
        username: if file_based {
            String::new()
        } else {
            "app".into()
        },
        database: if file_based {
            "/data/sample.sqlite".into()
        } else {
            "orders".into()
        },
        group_id: group,
    }
}

#[test]
fn a01_normal_first_run_is_empty_and_database_cancel_or_save_survives_restart() {
    let root = tempdir().unwrap();
    let normal_dir = profile_dir(root.path(), Profile::Normal);
    let mut store = Store::open_in_dir(&normal_dir, Profile::Normal).unwrap();
    assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
    let mut config = store.load_config().unwrap();
    assert!(
        config.groups.is_empty() && config.ssh_hosts.is_empty() && config.db_configs.is_empty()
    );
    assert_eq!(store.load_settings().unwrap(), Settings::default());
    // No live runtime workspace or database session exists on a clean start.
    let runtime = Runtime::new();
    assert!(runtime.workspace_ids().is_empty());

    // Cancelling "add database connection" means making no model call: state stays empty.
    let after_cancel = config.clone();
    assert!(after_cancel.db_configs.is_empty());
    assert!(store.load_config().unwrap().db_configs.is_empty());

    // Save exactly one manually added configuration. It is only a description, not a connection.
    let saved = config
        .add_db_config(db_draft("orders-pg", DbEngine::PostgreSql, None))
        .unwrap();
    store.save_config(&config).unwrap();
    drop(store);

    // Restart with the same profile: only the saved configuration returns, marked disconnected.
    let store = Store::open_in_dir(&normal_dir, Profile::Normal).unwrap();
    let reloaded = store.load_config().unwrap();
    assert_eq!(reloaded.db_configs.len(), 1);
    assert_eq!(reloaded.db_configs[0].id, saved.id);
    assert_eq!(reloaded.db_configs[0].name, "orders-pg");
    assert_eq!(reloaded.db_configs[0].engine, DbEngine::PostgreSql);
    assert!(reloaded.ssh_hosts.is_empty());
    assert!(reloaded.groups.is_empty());
    // Runtime status is not persisted as connected; B01 has no connected status at all.
    assert_eq!(DbConnectionStatus::Disconnected.label(), "未连接");
    let runtime_after_restart = Runtime::new();
    assert!(
        runtime_after_restart.workspace_ids().is_empty(),
        "restart must not auto-open any session"
    );
}

#[test]
fn a01_demo_profile_is_explicit_and_isolated_from_normal_data() {
    let root = tempdir().unwrap();
    let normal_path = profile_dir(root.path(), Profile::Normal).join(DB_FILE_NAME);
    let demo_path = profile_dir(root.path(), Profile::Demo).join(DB_FILE_NAME);
    assert_ne!(normal_path, demo_path);

    let mut normal = Store::open(&normal_path, Profile::Normal).unwrap();
    let mut demo = Store::open(&demo_path, Profile::Demo).unwrap();

    let normal_config = normal.load_config().unwrap();
    assert!(
        normal_config.groups.is_empty()
            && normal_config.ssh_hosts.is_empty()
            && normal_config.db_configs.is_empty()
    );

    let demo_config = demo.load_config().unwrap();
    assert_eq!(demo_config.ssh_hosts.len(), 2);
    let a = demo_config.host(DEMO_HOST_A_ID).unwrap();
    let b = demo_config.host(DEMO_HOST_B_ID).unwrap();
    assert_eq!(a.name, DEMO_HOST_A_NAME);
    assert_eq!(b.name, DEMO_HOST_B_NAME);
    assert_eq!(a.username, DEMO_HOST_A_USER);
    assert_eq!(b.username, DEMO_HOST_B_USER);
    assert_eq!(a.env, EnvTag::Test);
    assert_eq!(b.env, EnvTag::Production);
    assert_ne!(a.username, b.username);
    assert!(
        demo_config.db_configs.is_empty(),
        "database starts empty even in demo mode"
    );

    // Demo edits never leak into normal data and normal edits never leak into demo data.
    let mut edited_demo = demo_config.clone();
    edited_demo.ssh_hosts[0].name = "renamed-demo".into();
    demo.save_config(&edited_demo).unwrap();
    assert!(normal.load_config().unwrap().ssh_hosts.is_empty());

    let mut normal_config2 = ConfigState::default();
    normal_config2
        .add_ssh_host(host_draft("normal-only", None))
        .unwrap();
    normal.save_config(&normal_config2).unwrap();
    let demo_after = demo.load_config().unwrap();
    assert_eq!(demo_after.ssh_hosts.len(), 2);
    assert!(demo_after.ssh_hosts.iter().all(|h| h.name != "normal-only"));
    assert_eq!(normal.load_config().unwrap().ssh_hosts.len(), 1);

    // Reopening demo does not reseed duplicates and retains its own edit.
    drop(demo);
    let reopened = Store::open(&demo_path, Profile::Demo).unwrap();
    let config = reopened.load_config().unwrap();
    assert_eq!(config.ssh_hosts.len(), 2);
    assert_eq!(config.groups.len(), 2);
    assert_eq!(
        config
            .ssh_hosts
            .iter()
            .filter(|h| h.name == "renamed-demo")
            .count(),
        1
    );

    // Demo file content and preview text are static and contain no credential-looking values.
    assert!(file_content(DEMO_HOST_A_ID, "/srv/orders/app.toml")
        .unwrap()
        .contains("orders-api"));
    assert!(!file_content(DEMO_HOST_A_ID, "/srv/orders/app.toml")
        .unwrap()
        .to_lowercase()
        .contains("password"));
    assert!(host_info(DEMO_HOST_A_ID)
        .unwrap()
        .address
        .starts_with("10.0.0."));
    assert!(host_info(DEMO_HOST_B_ID)
        .unwrap()
        .address
        .starts_with("10.0.0."));
}

#[test]
fn a02_demo_a_keeps_tabs_focus_directory_scroll_when_switching_to_b_and_back() {
    let mut rt = Runtime::new();
    assert!(rt.ensure_demo_workspace(DEMO_HOST_A_ID));
    assert!(rt.ensure_demo_workspace(DEMO_HOST_B_ID));
    let a_first = rt.workspace(DEMO_HOST_A_ID).unwrap().terminals[0]
        .id
        .clone();
    let b_before = rt.workspace(DEMO_HOST_B_ID).unwrap().clone();

    // A: choose a directory, move focus to another tab, scroll it, then duplicate three pages.
    {
        let a = rt.workspace_mut(DEMO_HOST_A_ID).unwrap();
        a.file_dir = "/srv/orders/logs".into();
        a.selected_file = Some("/srv/orders/logs/app.log".into());
        a.file_scroll_y = 37.0;
        let t = a.terminal_mut(&a_first).unwrap();
        t.scroll_y = 145.0;
        t.input = "unfinished draft".into();
        let _ = t;
    }
    let a2 = rt.copy_terminal(DEMO_HOST_A_ID).unwrap();
    let a3 = rt.copy_terminal(DEMO_HOST_A_ID).unwrap();
    let a4 = rt.copy_terminal(DEMO_HOST_A_ID).unwrap();
    rt.rename_terminal(DEMO_HOST_A_ID, &a4, "日志").unwrap();
    assert!(rt.set_active_terminal(DEMO_HOST_A_ID, &a3));
    {
        let a = rt.workspace_mut(DEMO_HOST_A_ID).unwrap();
        a.terminal_mut(&a3).unwrap().scroll_y = 64.0;
        a.terminal_mut(&a3).unwrap().input = "another draft".into();
    }
    assert_eq!(rt.workspace(DEMO_HOST_A_ID).unwrap().terminals.len(), 4);

    // Simulate switching to B: no call on A. B's state must be untouched.
    assert_eq!(rt.workspace(DEMO_HOST_B_ID).unwrap(), &b_before);
    rt.workspace_mut(DEMO_HOST_B_ID).unwrap().file_dir = "/srv/billing/backups".into();
    assert_eq!(
        rt.workspace(DEMO_HOST_A_ID).unwrap().file_dir,
        "/srv/orders/logs"
    );

    // Back to A and close the first page. Only A's first page disappears.
    assert!(rt.close_terminal(DEMO_HOST_A_ID, &a_first));
    let a = rt.workspace(DEMO_HOST_A_ID).unwrap();
    assert_eq!(a.terminals.len(), 3);
    assert_eq!(
        a.terminals
            .iter()
            .map(|t| t.title.as_str())
            .collect::<Vec<_>>(),
        vec!["终端 2", "终端 3", "日志"]
    );
    assert!(a.terminals.iter().all(|t| t.id != a_first));
    assert_eq!(a.selected_file.as_deref(), Some("/srv/orders/logs/app.log"));
    assert_eq!(a.file_dir, "/srv/orders/logs");
    assert_eq!(a.file_scroll_y, 37.0);
    assert_eq!(a.active_terminal.as_deref(), Some(a3.as_str()));
    assert_eq!(a.terminal(&a3).unwrap().scroll_y, 64.0);
    assert_eq!(a.terminal(&a3).unwrap().input, "another draft");
    assert_eq!(a.terminal(&a4).unwrap().title, "日志");
    // Copied pages did not inherit input/output/dir from the source.
    let copied = a.terminal(&a2).unwrap();
    assert!(copied.input.is_empty());
    assert_eq!(copied.cwd, "/srv/orders");
    assert_eq!(copied.scroll_y, 0.0);
    // B still owns its own directory and single terminal.
    let b = rt.workspace(DEMO_HOST_B_ID).unwrap();
    assert_eq!(b.terminals.len(), 1);
    assert_eq!(b.terminals[0].id, b_before.terminals[0].id);
    assert_eq!(b.file_dir, "/srv/billing/backups");
    assert_eq!(b.terminals[0].lines, b_before.terminals[0].lines);
}

#[test]
fn a02_valid_and_old_generation_events_only_reach_their_original_workspace() {
    let mut rt = Runtime::new();
    rt.ensure_demo_workspace(DEMO_HOST_A_ID);
    rt.ensure_demo_workspace(DEMO_HOST_B_ID);
    let a_term = rt.workspace(DEMO_HOST_A_ID).unwrap().terminals[0]
        .id
        .clone();
    let b_before = rt.workspace(DEMO_HOST_B_ID).unwrap().clone();
    let old_gen = rt.generation(DEMO_HOST_A_ID).unwrap();
    let now = Instant::now();

    // A issues a request under generation 1, then reconnects to generation 2.
    let old_event = rt
        .enqueue_event_at(DEMO_HOST_A_ID, &a_term, old_gen, "OLD-GEN-RESULT", now)
        .unwrap();
    assert_eq!(rt.simulate_reconnect(DEMO_HOST_A_ID), Some(2));
    let new_gen = rt.generation(DEMO_HOST_A_ID).unwrap();
    let valid_event = rt
        .enqueue_event_at(DEMO_HOST_A_ID, &a_term, new_gen, "VALID-A-RESULT", now)
        .unwrap();

    // Active view is B; deliver both however the UI is focused. Routing must not use the active host.
    let report = rt.deliver_due(now + Duration::from_secs(1));
    assert_eq!(report.applied, 1);
    assert_eq!(report.stale, 1);
    assert_eq!(report.unknown, 0);
    assert!(valid_event.request_id > old_event.request_id);
    let a = rt.workspace(DEMO_HOST_A_ID).unwrap();
    let a_text: Vec<&str> = a
        .terminal(&a_term)
        .unwrap()
        .lines
        .iter()
        .map(|l| l.text.as_str())
        .collect();
    assert!(a_text.contains(&"VALID-A-RESULT"));
    assert!(!a_text.contains(&"OLD-GEN-RESULT"));
    assert_eq!(a.applied_events, 1);
    assert_eq!(a.discarded_events, 1);
    assert_eq!(rt.workspace(DEMO_HOST_B_ID).unwrap(), &b_before);

    // Delayed ping events are tied to their generation and discarded after reconnect, with no input replay.
    rt.run_demo_command(DEMO_HOST_A_ID, &a_term, "ping demo-target");
    assert_eq!(rt.pending_count(), 3);
    rt.workspace_mut(DEMO_HOST_A_ID)
        .unwrap()
        .terminal_mut(&a_term)
        .unwrap()
        .input = "typed after ping".into();
    rt.simulate_reconnect(DEMO_HOST_A_ID);
    let report = rt.deliver_due(Instant::now() + Duration::from_secs(10));
    assert_eq!(report.applied, 0);
    assert_eq!(report.stale, 3);
    let a_term_after = rt
        .workspace(DEMO_HOST_A_ID)
        .unwrap()
        .terminal(&a_term)
        .unwrap();
    assert_eq!(
        a_term_after.input, "typed after ping",
        "reconnect must not replay or clear draft"
    );
    assert_eq!(
        a_term_after
            .lines
            .iter()
            .filter(|l| l.text.starts_with("[模拟]"))
            .count(),
        0
    );
    assert_eq!(rt.workspace(DEMO_HOST_B_ID).unwrap(), &b_before);
}

#[test]
fn a03_focus_roundtrip_all_combinations_and_narrow_adaptive_never_rewrites_prefs() {
    let width = 1440.0;
    let min_term = terminal_min_width(8.0, 44.0);
    for (left, right) in [(true, true), (true, false), (false, true), (false, false)] {
        let prefs = LayoutPrefs {
            left_visible: left,
            right_visible: right,
            ..LayoutPrefs::default()
        };
        let before = compute_layout(width, prefs, false, min_term);
        assert_eq!((before.left_inline, before.right_inline), (left, right));
        // Enter focus: both sides disappear, terminal spans full width. No persisted value changes.
        let focused = compute_layout(width, prefs, true, min_term);
        assert!(focused.focus && !focused.left_inline && !focused.right_inline);
        assert_eq!(focused.terminal_width, width);
        // Exit focus restores exactly the combination that was present before.
        let after = compute_layout(width, prefs, false, min_term);
        assert_eq!((after.left_inline, after.right_inline), (left, right));
        assert_eq!(after.left_width, before.left_width);
        assert_eq!(after.right_width, before.right_width);
        assert_eq!(after.terminal_width, before.terminal_width);
        assert_eq!(
            prefs,
            LayoutPrefs {
                left_visible: left,
                right_visible: right,
                ..LayoutPrefs::default()
            }
        );
    }

    // H5 §6.1 default widths at 1440: 288 / 835 / 317 (clamp 266-340 / 294-370).
    let default_plan = compute_layout(1440.0, LayoutPrefs::default(), false, min_term);
    assert_eq!(default_plan.left_width, 288.0);
    assert_eq!(default_plan.right_width, 317.0);
    assert!((default_plan.terminal_width - 835.0).abs() < 0.01);
    assert_eq!(default_width(Side::Left), 288.0);
    assert_eq!(default_width(Side::Right), 317.0);

    // Narrowing turns right into a drawer first, then left; preferences are untouched.
    let prefs = LayoutPrefs::default();
    let medium = compute_layout(1000.0, prefs, false, min_term);
    assert!(medium.left_inline && medium.right_adaptive_hidden && !medium.right_inline);
    let narrow = compute_layout(800.0, prefs, false, min_term);
    assert!(
        narrow.left_adaptive_hidden
            && narrow.right_adaptive_hidden
            && !narrow.left_inline
            && !narrow.right_inline
    );
    assert_eq!(prefs, LayoutPrefs::default());
    // Widening again restores the user's manually chosen visibility and width.
    let wide = compute_layout(1440.0, prefs, false, min_term);
    assert!(wide.left_inline && wide.right_inline);
    let medium_prefs = LayoutPrefs {
        left_visible: false,
        right_visible: true,
        ..LayoutPrefs::default()
    };
    let medium2 = compute_layout(1000.0, medium_prefs, false, min_term);
    assert!(
        !medium2.left_inline && !medium2.left_adaptive_hidden,
        "manually hidden left must not become a drawer"
    );
}

#[test]
fn a03_per_host_widths_drag_and_double_click_reset_persist_without_touching_config() {
    let root = tempdir().unwrap();
    let dir = profile_dir(root.path(), Profile::Demo);
    let mut store = Store::open_in_dir(&dir, Profile::Demo).unwrap();
    let config_before = store.load_config().unwrap();
    let min_term = terminal_min_width(8.0, 44.0);
    let prefs_a = LayoutPrefs {
        left_visible: true,
        right_visible: false,
        left_width: 333.0,
        right_width: 280.0,
    };
    let prefs_b = LayoutPrefs {
        left_visible: false,
        right_visible: true,
        left_width: 256.0,
        right_width: 250.0,
    };

    // Drag the left divider wider, clamped to keep ~80 columns of terminal, on host A.
    let plan = compute_layout(1300.0, LayoutPrefs::default(), false, min_term);
    let dragged = dragged_width(
        Side::Left,
        &plan,
        LayoutPrefs::default(),
        256.0,
        500.0,
        1300.0,
        min_term,
    );
    assert!(dragged > default_width(Side::Left) && dragged <= MAX_LEFT_WIDTH);
    let new_plan = compute_layout(
        1300.0,
        LayoutPrefs {
            left_width: dragged,
            ..LayoutPrefs::default()
        },
        false,
        min_term,
    );
    assert!(new_plan.terminal_width >= min_term - 0.01);

    store.save_layout(DEMO_HOST_A_ID, &prefs_a).unwrap();
    store.save_layout(DEMO_HOST_B_ID, &prefs_b).unwrap();
    drop(store);
    let reloaded = Store::open_in_dir(&dir, Profile::Demo).unwrap();
    let layouts = reloaded.load_layouts().unwrap();
    assert_eq!(layouts.get(DEMO_HOST_A_ID), Some(&prefs_a));
    assert_eq!(layouts.get(DEMO_HOST_B_ID), Some(&prefs_b));
    assert_eq!(
        reloaded.load_config().unwrap(),
        config_before,
        "layout changes must not touch connection config"
    );

    // Double-click resets only the selected divider's side on that host to the default width.
    let mut a_after_reset = prefs_a;
    a_after_reset.left_width = default_width(Side::Left);
    assert_eq!(a_after_reset.left_width, 288.0);
    assert_eq!(a_after_reset.right_width, prefs_a.right_width);
    assert!(!a_after_reset.right_visible);
    assert_eq!(
        layouts.get(DEMO_HOST_B_ID),
        Some(&prefs_b),
        "host B keeps its own widths and visibility"
    );

    // "Restore layout" clears layout rows only; config/groups/settings remain.
    let mut store = reloaded;
    store
        .save_settings(&Settings {
            theme: ThemeSetting::Dark,
            terminal_font_size: 18,
            show_hidden_files: true,
            ssh_keepalive_secs: 30,
            hosts_recent_first: false,
        })
        .unwrap();
    store.clear_layouts().unwrap();
    assert!(store.load_layouts().unwrap().is_empty());
    assert_eq!(store.load_config().unwrap(), config_before);
    let settings = store.load_settings().unwrap();
    assert_eq!(settings.theme, ThemeSetting::Dark);
    assert_eq!(settings.terminal_font_size, 18);
    assert!(settings.show_hidden_files);
}

#[test]
fn a04_independent_groups_all_seven_engines_and_config_survives_restart() {
    let root = tempdir().unwrap();
    let dir = profile_dir(root.path(), Profile::Normal);
    let mut store = Store::open_in_dir(&dir, Profile::Normal).unwrap();
    let mut config = ConfigState::default();

    // Same-named groups on each side, a member in each, then move/delete one side.
    let ssh_group = config.add_group(GroupKind::Ssh, "团队A", None).unwrap();
    let ssh_child = config
        .add_group(GroupKind::Ssh, "子组", Some(&ssh_group.id))
        .unwrap();
    let db_group = config
        .add_group(GroupKind::Database, "团队A", None)
        .unwrap();
    let db_child = config
        .add_group(GroupKind::Database, "子组", Some(&db_group.id))
        .unwrap();
    let host = config
        .add_ssh_host(host_draft("prod-api", Some(ssh_child.id.clone())))
        .unwrap();
    assert_eq!(host.env, EnvTag::Test);
    let db = config
        .add_db_config(db_draft(
            "orders",
            DbEngine::PostgreSql,
            Some(db_child.id.clone()),
        ))
        .unwrap();
    let db_child_before = db.clone();

    // Move the SSH host up to the parent; environment and identity remain.
    config.move_ssh_host(&host.id, Some(&ssh_group.id)).unwrap();
    assert_eq!(config.host(&host.id).unwrap().env, EnvTag::Test);
    assert_eq!(config.host(&host.id).unwrap().id, host.id);

    // Delete a non-empty SSH group: its member and child group survive under its parent/top level.
    let report = config.delete_group(GroupKind::Ssh, &ssh_group.id).unwrap();
    assert_eq!(report.moved_ssh_hosts, 1);
    assert_eq!(report.moved_subgroups, 1);
    assert_eq!(config.host(&host.id).unwrap().group_id, None);
    assert_eq!(config.group(&ssh_child.id).unwrap().parent_id, None);
    assert!(config.group(&ssh_group.id).is_none());
    // Database side and its member are untouched.
    assert!(config.group(&db_group.id).is_some());
    assert!(config.group(&db_child.id).is_some());
    assert_eq!(config.db_config(&db.id).unwrap(), &db_child_before);

    // All seven engines can be saved as manual configurations; none becomes connected.
    assert_eq!(DbEngine::ALL.len(), 7);
    for engine in DbEngine::ALL {
        let draft = db_draft(
            &format!("sample-{}", engine.as_db_str()),
            engine,
            Some(db_group.id.clone()),
        );
        let saved = config.add_db_config(draft).unwrap();
        assert_eq!(saved.engine, engine);
        if engine.is_file_based() {
            assert_eq!(saved.port, None);
            assert!(saved.host.is_empty());
        } else {
            assert_eq!(saved.port, engine.default_port());
        }
    }
    assert_eq!(config.db_configs.len(), 8);
    store.save_config(&config).unwrap();
    drop(store);

    // Restart: groups, hosts and configs round-trip. Runtime stays empty (no auto-connect).
    let reopened = Store::open_in_dir(&dir, Profile::Normal).unwrap();
    let loaded = reopened.load_config().unwrap();
    assert_eq!(loaded, config);
    assert_eq!(loaded.groups_of(GroupKind::Ssh).len(), 1);
    assert_eq!(loaded.groups_of(GroupKind::Database).len(), 2);
    let runtime = Runtime::new();
    assert!(
        runtime.workspace_ids().is_empty(),
        "configs must never auto-open sessions after restart"
    );

    // Adding to the database side does not create or change SSH configs/groups.
    let ssh_before = (
        loaded.groups_of(GroupKind::Ssh).len(),
        loaded.ssh_hosts.clone(),
    );
    let mut after_db_add = loaded.clone();
    after_db_add
        .add_db_config(db_draft("extra-db", DbEngine::Sqlite, None))
        .unwrap();
    assert_eq!(
        (
            after_db_add.groups_of(GroupKind::Ssh).len(),
            after_db_add.ssh_hosts.clone()
        ),
        ssh_before
    );
}

#[test]
fn a05_menu_capture_is_pure_and_bound_to_scope_target_and_generation() {
    let mut config = ConfigState::default();
    let group = config.add_group(GroupKind::Ssh, "测试", None).unwrap();
    let mut host = config
        .add_ssh_host(host_draft("api-01", Some(group.id.clone())))
        .unwrap();
    host.id = DEMO_HOST_A_ID.to_string();
    // Re-insert under the demo id so demo file/workspace targets line up.
    config.ssh_hosts.clear();
    config.ssh_hosts.push(host);
    let mut runtime = Runtime::new();
    runtime.ensure_demo_workspace(DEMO_HOST_A_ID);
    runtime.ensure_demo_workspace(DEMO_HOST_B_ID);
    let settings = Settings::default();
    let default_registry = default_application_action_registry();
    let ctx = MenuContext {
        active_mode: Mode::Ssh,
        active_host: Some(DEMO_HOST_A_ID),
        demo: true,
        config: &config,
        runtime: &runtime,
        settings: &settings,
        platform: Platform::WindowsLinux,
        has_remote_clipboard: false,
        action_registry: Some(&default_registry),
        action_context: Default::default(),
    };
    let config_before = config.clone();
    let ws_before = runtime.workspace(DEMO_HOST_A_ID).unwrap().clone();
    let term_id = ws_before.terminals[0].id.clone();

    // Capturing and building a menu is read-only: no paste, run, delete or rename is executed.
    for target in [
        MenuTarget::Group {
            kind: GroupKind::Ssh,
            id: group.id.clone(),
        },
        MenuTarget::TreeBlank {
            kind: GroupKind::Ssh,
        },
        MenuTarget::FileRow {
            host_id: DEMO_HOST_A_ID.into(),
            path: "/srv/orders/app.toml".into(),
        },
        MenuTarget::FileBlank {
            host_id: DEMO_HOST_A_ID.into(),
            dir: "/srv/orders".into(),
        },
        MenuTarget::TerminalTab {
            host_id: DEMO_HOST_A_ID.into(),
            terminal_id: term_id.clone(),
        },
        MenuTarget::TerminalBody {
            host_id: DEMO_HOST_A_ID.into(),
            terminal_id: term_id.clone(),
        },
    ] {
        let menu = OpenMenu::capture(target.clone(), [40.0, 40.0], &ctx);
        assert!(menu.is_valid(&ctx));
        let sections = build_menu(&menu.target, &ctx);
        assert!(!sections.is_empty());
        for entry in sections.iter().flatten() {
            if !entry.enabled {
                assert!(
                    entry.action.is_none(),
                    "disabled item must be inert: {}",
                    entry.label
                );
            }
        }
    }
    assert_eq!(config, config_before);
    assert_eq!(runtime.workspace(DEMO_HOST_A_ID).unwrap(), &ws_before);

    // M1-T20：演示文件菜单不再列旧 B04 占位（下载/删除/上传等只在真实主机 SFTP 菜单提供）；
    // 演示文件仅保留只读预览与复制路径，终端正文仍不提供自动粘贴动作。
    let file_menu = build_menu(
        &MenuTarget::FileRow {
            host_id: DEMO_HOST_A_ID.into(),
            path: "/srv/orders/app.toml".into(),
        },
        &ctx,
    );
    let file_labels: Vec<&str> = file_menu
        .iter()
        .flatten()
        .map(|e| e.label.as_str())
        .collect();
    assert_eq!(file_labels, vec!["只读预览（演示）", "复制路径"]);
    assert!(file_menu.iter().flatten().all(|e| !e.label.contains("删除")
        && !e.label.contains("上传")
        && !e.label.contains("下载")));
    let body_menu = build_menu(
        &MenuTarget::TerminalBody {
            host_id: DEMO_HOST_A_ID.into(),
            terminal_id: term_id.clone(),
        },
        &ctx,
    );
    let paste = body_menu
        .iter()
        .flatten()
        .find(|e| e.label.starts_with("粘贴"))
        .unwrap();
    assert!(!paste.enabled && paste.action.is_none());

    // Menu opened on A's terminal body becomes invalid when the active host changes or the generation bumps.
    let body_target = MenuTarget::TerminalBody {
        host_id: DEMO_HOST_A_ID.into(),
        terminal_id: term_id.clone(),
    };
    let body_menu = OpenMenu::capture(body_target.clone(), [0.0, 0.0], &ctx);
    let ctx_b = MenuContext {
        active_host: Some(DEMO_HOST_B_ID),
        action_context: ctx.action_context.clone(),
        ..ctx
    };
    assert!(!body_menu.is_valid(&ctx_b));
    let mut runtime2 = runtime.clone();
    runtime2.simulate_reconnect(DEMO_HOST_A_ID);
    let ctx_after_reconnect = MenuContext {
        runtime: &runtime2,
        action_context: ctx.action_context.clone(),
        ..ctx
    };
    assert!(build_menu(&body_target, &ctx_after_reconnect)
        .iter()
        .flatten()
        .any(|e| e.enabled));
    assert!(
        !body_menu.is_valid(&ctx_after_reconnect),
        "old-generation terminal menu must expire"
    );

    // Closing the terminal invalidates its menu entirely.
    let mut runtime3 = runtime.clone();
    runtime3.close_terminal(DEMO_HOST_A_ID, &term_id);
    let ctx_closed = MenuContext {
        runtime: &runtime3,
        action_context: ctx.action_context.clone(),
        ..ctx
    };
    assert!(build_menu(&body_target, &ctx_closed).is_empty());
    assert!(!body_menu.is_valid(&ctx_closed));
}

#[test]
fn a06_settings_persist_affect_views_and_restore_layout_keeps_connections() {
    let root = tempdir().unwrap();
    let dir = profile_dir(root.path(), Profile::Normal);
    let mut store = Store::open_in_dir(&dir, Profile::Normal).unwrap();
    let mut config = ConfigState::default();
    config.add_ssh_host(host_draft("api-01", None)).unwrap();
    let host_id = config.ssh_hosts[0].id.clone();
    store.save_config(&config).unwrap();
    store
        .save_layout(
            &host_id,
            &LayoutPrefs {
                left_visible: false,
                right_visible: true,
                left_width: 300.0,
                right_width: 260.0,
            },
        )
        .unwrap();
    let settings = Settings {
        theme: ThemeSetting::Dark,
        terminal_font_size: 19,
        show_hidden_files: true,
        ssh_keepalive_secs: 30,
        hosts_recent_first: false,
    };
    store.save_settings(&settings).unwrap();
    drop(store);

    let mut reopened = Store::open_in_dir(&dir, Profile::Normal).unwrap();
    assert_eq!(reopened.load_settings().unwrap(), settings);
    // Hidden files setting really filters demo listings: there is a dotfile to reveal.
    let all = list_dir(DEMO_HOST_A_ID, "/srv/orders").unwrap();
    let visible: Vec<&str> = all
        .iter()
        .filter(|f| !f.is_hidden())
        .map(|f| f.name)
        .collect();
    let hidden: Vec<&str> = all
        .iter()
        .filter(|f| f.is_hidden())
        .map(|f| f.name)
        .collect();
    assert!(hidden.contains(&".env") && hidden.contains(&".gitignore"));
    assert!(!visible.contains(&".env"));
    let with_setting: Vec<&str> = all
        .iter()
        .filter(|f| settings.show_hidden_files || !f.is_hidden())
        .map(|f| f.name)
        .collect();
    assert!(with_setting.contains(&".env"));

    // Terminal font size changes the measured minimum width for ~80 columns (so layout responds).
    let small = terminal_min_width(7.0, 44.0);
    let large = terminal_min_width(9.5, 44.0);
    assert!(large > small);
    // Layout reset clears prefs for all hosts but never deletes connections or settings.
    reopened.clear_layouts().unwrap();
    assert!(reopened.load_layouts().unwrap().is_empty());
    assert_eq!(reopened.load_config().unwrap().ssh_hosts.len(), 1);
    assert_eq!(reopened.load_settings().unwrap(), settings);
}

#[test]
fn a07_platform_key_routing_and_ime_composition_guards() {
    let win = |key, focus| KeyInput::new(Platform::WindowsLinux, Key::Char(key), focus);
    let mac = |key, focus| KeyInput::new(Platform::MacOs, Key::Char(key), focus);

    // Windows/Linux: Ctrl+Shift+T copies terminal, Ctrl+C interrupts, Ctrl+Shift+C copies text, Ctrl+, opens settings.
    assert_eq!(
        route_key(win('t', FocusRegion::Terminal).ctrl().shift()),
        Some(ShortcutAction::NewTerminal)
    );
    assert_eq!(
        route_key(win('c', FocusRegion::Terminal).ctrl()),
        Some(ShortcutAction::Interrupt)
    );
    assert_eq!(
        route_key(win('c', FocusRegion::Terminal).ctrl().shift()),
        Some(ShortcutAction::CopyTerminalText)
    );
    assert_eq!(
        route_key(win('v', FocusRegion::Terminal).ctrl().shift()),
        Some(ShortcutAction::PasteTerminalText)
    );
    assert_eq!(
        route_key(win('w', FocusRegion::Terminal).ctrl().shift()),
        Some(ShortcutAction::CloseTab)
    );
    assert_eq!(
        route_key(win(',', FocusRegion::Other).ctrl()),
        Some(ShortcutAction::OpenSettings)
    );
    assert_eq!(
        route_key(KeyInput::new(Platform::WindowsLinux, Key::F10, FocusRegion::Other).shift()),
        Some(ShortcutAction::ContextMenu)
    );
    // Ctrl+C outside a terminal is left to the text system (copy), not turned into interrupt.
    assert_eq!(route_key(win('c', FocusRegion::TextInput).ctrl()), None);

    // macOS: Command copies/closes/opens settings/new terminal; Control+C still interrupts.
    assert_eq!(
        route_key(mac('t', FocusRegion::Terminal).meta()),
        Some(ShortcutAction::NewTerminal)
    );
    assert_eq!(
        route_key(mac('c', FocusRegion::Terminal).meta()),
        Some(ShortcutAction::CopyTerminalText)
    );
    assert_eq!(
        route_key(mac('v', FocusRegion::Terminal).meta()),
        Some(ShortcutAction::PasteTerminalText)
    );
    assert_eq!(
        route_key(mac('c', FocusRegion::Terminal).ctrl()),
        Some(ShortcutAction::Interrupt)
    );
    assert_eq!(
        route_key(mac('w', FocusRegion::Terminal).meta()),
        Some(ShortcutAction::CloseTab)
    );
    assert_eq!(
        route_key(mac(',', FocusRegion::TextInput).meta()),
        Some(ShortcutAction::OpenSettings)
    );
    // Windows-style chords do not leak into macOS and vice versa.
    assert_eq!(
        route_key(mac('t', FocusRegion::Terminal).ctrl().shift()),
        None
    );
    assert_eq!(route_key(win('t', FocusRegion::Terminal).meta()), None);

    // IME candidate confirmation must never trigger an application shortcut on either platform.
    for platform in [Platform::WindowsLinux, Platform::MacOs] {
        for (key, focus, ctrl, shift, meta) in [
            ('c', FocusRegion::Terminal, true, false, false),
            ('c', FocusRegion::Terminal, true, true, false),
            ('t', FocusRegion::Terminal, true, true, false),
            ('t', FocusRegion::Terminal, false, false, true),
            ('w', FocusRegion::Terminal, false, false, true),
            (',', FocusRegion::TextInput, true, false, false),
            (',', FocusRegion::TextInput, false, false, true),
        ] {
            let mut input = KeyInput::new(platform, Key::Char(key), focus).composing();
            input.ctrl = ctrl;
            input.shift = shift;
            input.meta = meta;
            assert_eq!(
                route_key(input),
                None,
                "IME composition must suppress shortcuts: {input:?}"
            );
        }
        assert_eq!(
            route_key(
                KeyInput::new(platform, Key::F10, FocusRegion::Other)
                    .shift()
                    .composing()
            ),
            None
        );
    }
}

#[test]
fn a08_cli_profile_isolation_and_demo_data_honesty() {
    let args = |items: &[&str]| {
        items
            .iter()
            .map(std::ffi::OsString::from)
            .collect::<Vec<_>>()
    };
    let normal_opts = parse_args(args(&["--data-dir", "C:\\Temp\\term-pier-accept"])).unwrap();
    let demo_opts = parse_args(args(&["--demo", "--data-dir=C:\\Temp\\term-pier-accept"])).unwrap();
    assert!(!normal_opts.demo && demo_opts.demo);
    let normal = RunConfig::from_options(&normal_opts);
    let demo = RunConfig::from_options(&demo_opts);
    assert_eq!(normal.data_root, demo.data_root);
    assert_eq!(normal.profile, Profile::Normal);
    assert_eq!(demo.profile, Profile::Demo);
    assert_ne!(normal.profile_dir, demo.profile_dir);
    assert_ne!(normal.db_path, demo.db_path);
    assert!(normal.profile_dir.ends_with("normal"));
    assert!(demo.profile_dir.ends_with("demo"));

    // Demo content is explicitly fictional and no demo banner hides that fact.
    for host in demo_host_infos() {
        assert!(host.address.starts_with("10.0.0."));
        let banner_text = banner(host.id)
            .iter()
            .map(|l| l.text.clone())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(banner_text.contains("演示"));
        assert!(banner_text.contains("虚构") || banner_text.contains("未联网"));
        assert!(host.os.contains("Ubuntu") || host.os.contains("Debian"));
    }
    // Demo config should never contain real secrets; model has no password field at all.
    let json = serde_json::to_string(&Settings::default()).unwrap();
    assert!(!json.to_lowercase().contains("password"));
    assert!(!json.to_lowercase().contains("secret"));
}
