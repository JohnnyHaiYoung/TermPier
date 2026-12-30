//! M1-01：数据库产品入口退出（1.0 产品界面边界）。
//!
//! 旧数据库配置与用户文件只读保留；本文件只验证用户可见的产品界面：
//! 一级导航、上下文菜单、分组树与对话框不再提供数据库入口，同时既有
//! SSH 主机/分组/文件/系统/设置等真实入口仍然可用。

use eframe::App;
use egui::{vec2, Context, Event, Key, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
use rusqlite::Connection;
use std::path::Path;
use tempfile::TempDir;
use termpier::app::widgets::{recorded_rect, ui_rects};
use termpier::app::TermPierApp;
use termpier::cli::{CliOptions, RunConfig};
use termpier::config::ConfigState;
use termpier::model::*;
use termpier::store::Store;

const LEGACY_DB_GROUP: &str = "遗留数据库分组";
const LEGACY_DB_NAME: &str = "旧订单库";
const LEGACY_SQLITE_NAME: &str = "旧样本库";
const LEGACY_SSH_GROUP: &str = "生产 SSH 分组";
const LEGACY_SSH_NAME: &str = "api-01";
const LEGACY_SSH_ADDRESS: &str = "192.0.2.10";

struct Ui {
    ctx: Context,
    app: TermPierApp,
    frame: eframe::Frame,
    w: f32,
    h: f32,
    t: f64,
    labels: Vec<(String, Pos2)>,
}

impl Ui {
    fn new(run: RunConfig) -> Self {
        let ctx = Context::default();
        let app =
            TermPierApp::new(&eframe::CreationContext::_new_kittest(ctx.clone()), run).unwrap();
        let mut ui = Self {
            ctx,
            app,
            frame: eframe::Frame::_new_kittest(),
            w: 1440.0,
            h: 900.0,
            t: 1.0,
            labels: vec![],
        };
        ui.settle();
        ui
    }
    fn step(&mut self, events: Vec<Event>, modifiers: Mods) {
        self.t += 0.025;
        let input = egui::RawInput {
            time: Some(self.t),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(self.w, self.h))),
            events,
            modifiers,
            ..Default::default()
        };
        let out = self
            .ctx
            .run(input, |ctx| self.app.update(ctx, &mut self.frame));
        self.labels.clear();
        for cs in out.shapes {
            if let egui::Shape::Text(t) = cs.shape {
                if t.visual_bounding_rect().intersects(cs.clip_rect) {
                    self.labels.push((
                        t.galley.text().to_owned(),
                        t.visual_bounding_rect().center(),
                    ));
                }
            }
        }
    }
    fn tick(&mut self, events: Vec<Event>) {
        self.step(events, Mods::default());
    }
    fn settle(&mut self) {
        for _ in 0..10 {
            self.tick(vec![]);
        }
    }
    fn has(&self, text: &str) -> bool {
        self.labels.iter().any(|(label, _)| label.contains(text))
    }
    fn visible(&self, text: &str) -> bool {
        self.labels.iter().any(|(label, _)| label == text)
    }
    fn click(&mut self, pos: Pos2, button: Btn) {
        self.tick(vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            self.tick(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers: Mods::default(),
                },
            ]);
        }
        self.settle();
    }
    /// GATE-UI icon buttons are vector shapes (no text), so tests locate them
    /// through the rectangle recorded by the shared widget layer.
    fn left_key(&mut self, key: &str) {
        let pos = recorded_rect(&self.ctx, key)
            .unwrap_or_else(|| {
                let mut keys: Vec<String> =
                    ui_rects(&self.ctx).into_iter().map(|r| r.key).collect();
                keys.sort();
                keys.dedup();
                panic!("missing recorded rect {key}; recorded keys: {keys:?}")
            })
            .center();
        self.click(pos, Btn::Primary);
    }
    fn right(&mut self, pos: Pos2) {
        self.click(pos, Btn::Secondary);
    }
    fn key(&mut self, key: Key, modifiers: Mods) {
        for pressed in [true, false] {
            self.step(
                vec![Event::Key {
                    key,
                    physical_key: Some(key),
                    pressed,
                    repeat: false,
                    modifiers,
                }],
                modifiers,
            );
        }
        self.settle();
    }
}

fn no_database_ui(u: &Ui) -> bool {
    let labels_ok = u.labels.iter().all(|(label, _)| {
        label != "数据库"
            && !label.contains("添加数据库连接")
            && !label.contains("编辑数据库连接")
            && !label.contains("新建数据库连接")
            && !label.contains("数据库连接…")
    });
    // New icon/segmented controls do not paint text shapes for every entry;
    // their recorded accessible keys must not name a database surface either.
    let recorded_ok = ui_rects(&u.ctx)
        .iter()
        .all(|r| !r.key.contains("数据库") && !r.key.to_ascii_lowercase().contains("database"));
    labels_ok && recorded_ok
}

fn assert_engine_choices_absent(u: &Ui) {
    for engine in [
        "MySQL",
        "PostgreSQL",
        "SQL Server",
        "Oracle",
        "SQLite",
        "MongoDB",
        "Redis",
    ] {
        assert!(
            !u.visible(engine),
            "database engine choice must not be offered: {engine}"
        );
    }
}

fn normal_run(dir: &TempDir) -> RunConfig {
    RunConfig::from_options(&CliOptions {
        demo: false,
        data_dir: Some(dir.path().into()),
        ..Default::default()
    })
}

fn create_legacy_sqlite(path: &Path) -> Vec<u8> {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(
        "CREATE TABLE legacy_orders (id INTEGER PRIMARY KEY, note TEXT NOT NULL);\
         INSERT INTO legacy_orders (id, note) VALUES (1, 'keep-me');",
    )
    .unwrap();
    drop(conn);
    std::fs::read(path).unwrap()
}

fn seed_legacy_config(run: &RunConfig, legacy_db_file: &Path) -> ConfigState {
    let mut store = Store::open(&run.db_path, run.profile).unwrap();
    let mut config = store.load_config().unwrap();
    let db_group = config
        .add_group(GroupKind::Database, LEGACY_DB_GROUP, None)
        .unwrap();
    config
        .add_db_config(DbConfigDraft {
            name: LEGACY_DB_NAME.into(),
            engine: DbEngine::PostgreSql,
            host: "db.internal".into(),
            port: Some(5432),
            username: "app".into(),
            database: "orders".into(),
            group_id: Some(db_group.id.clone()),
        })
        .unwrap();
    config
        .add_db_config(DbConfigDraft {
            name: LEGACY_SQLITE_NAME.into(),
            engine: DbEngine::Sqlite,
            host: String::new(),
            port: None,
            username: String::new(),
            database: legacy_db_file.to_string_lossy().to_string(),
            group_id: Some(db_group.id),
        })
        .unwrap();
    let ssh_group = config
        .add_group(GroupKind::Ssh, LEGACY_SSH_GROUP, None)
        .unwrap();
    config
        .add_ssh_host(SshHostDraft {
            name: LEGACY_SSH_NAME.into(),
            address: LEGACY_SSH_ADDRESS.into(),
            port: 22,
            username: "dev".into(),
            env: EnvTag::Test,
            group_id: Some(ssh_group.id),
        })
        .unwrap();
    store.save_config(&config).unwrap()
}

#[test]
fn top_level_navigation_and_context_menu_offer_no_database_entry() {
    let dir = tempfile::tempdir().unwrap();
    let mut u = Ui::new(normal_run(&dir));
    // GATE-UI：一级导航只剩 H5 的 SSH 分段入口（TermPier logo + `.seg`），
    // 旧蓝色“SSH 终端”胶囊和任何本地终端假入口都不再渲染。
    assert_eq!(
        u.labels.iter().filter(|(t, _)| t == "SSH").count(),
        1,
        "SSH segmented top-level entry must stay reachable: {:?}",
        u.labels
    );
    assert!(
        !u.has("SSH 终端") && !u.has("本地终端"),
        "old SSH 终端 pill / fake local terminal must be gone: {:?}",
        u.labels
    );
    assert!(u.has("TermPier"), "logo wordmark must stay visible");
    assert!(
        recorded_rect(&u.ctx, "topbar.seg.ssh").is_some(),
        "the real SSH segment must be the selected H5 .seg entry"
    );
    assert_eq!(u.labels.iter().filter(|(t, _)| t == "数据库").count(), 0);
    assert!(no_database_ui(&u), "visible database entry: {:?}", u.labels);
    assert_engine_choices_absent(&u);
    // 真实入口仍在（H5 新文案），图标入口通过 recorded_rect 定位。
    for label in ["新建 SSH 连接", "导入 OpenSSH", "导出"] {
        assert!(u.visible(label), "real SSH catalog entry missing: {label}");
    }
    for key in ["设置", "新建分组", "主题切换"] {
        assert!(
            recorded_rect(&u.ctx, key).is_some(),
            "real icon entry missing recorded rect: {key}"
        );
    }
    // H5 catalog 无 hostSwitcher：旧“尚未添加主机 ▾”切换器与菜单不再渲染。
    assert!(
        recorded_rect(&u.ctx, "hostSwitcher").is_none(),
        "catalog must not render the host switcher"
    );
    assert!(!u.has("尚未添加主机"));
    assert!(!u.visible("SSH 主机与分组"));
    assert!(
        !u.has("添加主机"),
        "the retired switcher entry text must stay gone: {:?}",
        u.labels
    );
    // 快捷键 Shift+F10 打开的是 SSH 空白区菜单，不含任何数据库操作。
    u.key(
        Key::F10,
        Mods {
            shift: true,
            ..Mods::default()
        },
    );
    assert!(u.visible("SSH 连接与分组"));
    assert!(u.visible("新建分组…"));
    assert!(u.visible("添加 SSH 主机…"));
    assert!(
        no_database_ui(&u),
        "shortcut menu leaked database: {:?}",
        u.labels
    );
    u.key(Key::Escape, Mods::default());
    assert!(!u.visible("SSH 连接与分组"));
    // 设置入口（gear 图标与 Ctrl+,）仍可用，且不含数据库入口。
    u.left_key("设置");
    assert!(u.visible("恢复默认设置…"));
    assert!(no_database_ui(&u));
    u.key(Key::Escape, Mods::default());
    assert!(!u.visible("恢复默认设置…"));
    u.key(
        Key::Comma,
        Mods {
            ctrl: true,
            command: true,
            ..Mods::default()
        },
    );
    assert!(u.visible("恢复默认设置…"));
}

#[test]
fn demo_workspace_keeps_real_file_system_entries_but_no_database_navigation() {
    let dir = tempfile::tempdir().unwrap();
    let run = RunConfig::from_options(&CliOptions {
        demo: true,
        data_dir: Some(dir.path().into()),
        ..Default::default()
    });
    let u = Ui::new(run);
    assert_eq!(
        u.labels.iter().filter(|(t, _)| t == "SSH").count(),
        1,
        "demo workspace keeps the H5 SSH segmented entry: {:?}",
        u.labels
    );
    assert!(
        !u.has("SSH 终端"),
        "demo workspace must not show the retired SSH 终端 pill"
    );
    assert!(u.visible("TermPier"), "logo wordmark must stay visible");
    for label in ["专注", "系统", "文件"] {
        assert!(u.visible(label), "demo workspace entry missing: {label}");
    }
    for key in ["设置", "主题切换", "hostSwitcher"] {
        assert!(
            recorded_rect(&u.ctx, key).is_some(),
            "demo workspace icon/switcher entry missing: {key}"
        );
    }
    assert_eq!(u.labels.iter().filter(|(t, _)| t == "数据库").count(), 0);
    assert!(
        no_database_ui(&u),
        "demo workspace shows database entry: {:?}",
        u.labels
    );
}

#[test]
fn legacy_database_configs_and_files_survive_without_any_database_surface() {
    let dir = tempfile::tempdir().unwrap();
    let run = normal_run(&dir);
    let legacy_file = dir.path().join("legacy-orders.sqlite");
    let legacy_bytes = create_legacy_sqlite(&legacy_file);
    let saved = seed_legacy_config(&run, &legacy_file);
    assert_eq!(saved.db_configs.len(), 2);
    assert_eq!(saved.groups_of(GroupKind::Database).len(), 1);

    let mut u = Ui::new(run.clone());
    // 旧数据库配置/分组的名字不再出现在任何产品界面（分组树/状态栏/导航）。
    for hidden in [
        LEGACY_DB_GROUP,
        LEGACY_DB_NAME,
        LEGACY_SQLITE_NAME,
        "遗留数据库分组",
    ] {
        assert!(
            !u.has(hidden),
            "legacy database object leaked into UI: {hidden}"
        );
    }
    assert!(!u.visible("数据库"));
    assert!(no_database_ui(&u));
    assert_engine_choices_absent(&u);
    // SSH 分组/主机入口仍在，右键菜单是 SSH-only 的。
    assert!(u.visible(LEGACY_SSH_GROUP), "SSH group must remain visible");
    assert!(u.has(LEGACY_SSH_NAME), "SSH host must remain visible");
    let group_pos = u
        .labels
        .iter()
        .rev()
        .find(|(text, pos)| text == LEGACY_SSH_GROUP && pos.x < 320.0)
        .unwrap_or_else(|| panic!("missing sidebar SSH group row: {:?}", u.labels))
        .1;
    u.right(group_pos);
    assert!(
        u.visible("在此组新建 SSH 主机…"),
        "SSH group menu must stay reachable: {:?}",
        u.labels
    );
    assert!(
        no_database_ui(&u),
        "SSH group menu leaked database: {:?}",
        u.labels
    );
    u.key(Key::Escape, Mods::default());

    // 只读保留：磁盘上的旧配置快照与旧 SQLite 文件逐字节未改。
    let reopened = Store::open(&run.db_path, run.profile).unwrap();
    let after = reopened.load_config().unwrap();
    assert_eq!(
        after, saved,
        "legacy database configs/groups must be preserved"
    );
    assert_eq!(after.db_configs, saved.db_configs);
    assert_eq!(after.db_configs.len(), 2);
    assert_eq!(after.groups_of(GroupKind::Database).len(), 1);
    drop(reopened);
    let raw = Connection::open(&run.db_path).unwrap();
    let db_count: i64 = raw
        .query_row("SELECT count(*) FROM db_configs", [], |r| r.get(0))
        .unwrap();
    let db_group_count: i64 = raw
        .query_row(
            "SELECT count(*) FROM groups WHERE kind = 'database'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(db_count, 2, "db_configs rows must not be cleared");
    assert_eq!(db_group_count, 1, "database group row must not be cleared");
    let stored_legacy_name: String = raw
        .query_row(
            "SELECT name FROM db_configs WHERE name = ?1",
            [LEGACY_DB_NAME],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stored_legacy_name, LEGACY_DB_NAME);
    drop(raw);
    assert_eq!(
        std::fs::read(&legacy_file).unwrap(),
        legacy_bytes,
        "legacy SQLite file must be untouched"
    );
    let legacy = Connection::open(&legacy_file).unwrap();
    let note: String = legacy
        .query_row("SELECT note FROM legacy_orders WHERE id = 1", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(note, "keep-me");
    drop(legacy);

    // 再次启动（新 app 实例）仍不显示数据库入口，旧数据也仍然在。
    drop(u);
    let u = Ui::new(run.clone());
    assert!(!u.visible("数据库"));
    assert!(!u.has(LEGACY_DB_NAME));
    assert!(no_database_ui(&u));
    assert!(u.visible(LEGACY_SSH_GROUP));
    let again = Store::open(&run.db_path, run.profile).unwrap();
    assert_eq!(again.load_config().unwrap(), saved);
}

#[test]
fn cold_start_normal_profile_is_empty_not_demo_and_private_by_default() {
    use termpier::m1::errors::{
        DEFAULT_LOGIN_REQUIRED, DEFAULT_TELEMETRY_ENABLED, DEFAULT_THIRD_PARTY_DATA_SHARING,
    };
    let dir = tempfile::tempdir().unwrap();
    let run = normal_run(&dir);
    let db_path = run.db_path.clone();
    let stored_profile = run.profile;
    assert!(
        !run.demo,
        "normal cold start must not implicitly enable demo"
    );
    let u = Ui::new(run);
    assert!(
        !u.visible("演示模式"),
        "normal cold start must not render the demo badge"
    );
    assert!(
        u.visible("还没有 SSH 主机"),
        "new normal profile starts with the H5 catalog empty state: {:?}",
        u.labels
    );
    assert!(
        recorded_rect(&u.ctx, "hostSwitcher").is_none(),
        "empty catalog must not render a host switcher"
    );
    assert!(!u.has("尚未添加主机"), "retired switcher text must be gone");
    assert!(
        u.visible("新建 SSH 连接"),
        "catalog primary add entry must stay"
    );
    assert!(recorded_rect(&u.ctx, "新建分组").is_some());
    assert!(recorded_rect(&u.ctx, "设置").is_some());
    assert!(no_database_ui(&u), "cold start shows no database entry");

    for forbidden_entry in ["登录", "注册", "云端同步", "遥测"] {
        assert!(
            !u.visible(forbidden_entry),
            "unexpected visible login/telemetry entry: {forbidden_entry}"
        );
    }

    let store = Store::open(&db_path, stored_profile).unwrap();
    let config = store.load_config().unwrap();
    assert!(config.ssh_hosts.is_empty(), "no real/demo host preloaded");
    assert!(config.groups.is_empty(), "no demo groups seeded");
    assert!(config.db_configs.is_empty(), "no database config seeded");
    assert_eq!(
        store.schema_version().unwrap(),
        termpier::store::SCHEMA_VERSION
    );
    assert!(!DEFAULT_TELEMETRY_ENABLED);
    assert!(!DEFAULT_LOGIN_REQUIRED);
    assert!(!DEFAULT_THIRD_PARTY_DATA_SHARING);
    eprintln!("M1_T01_COLD_START_OK normal_empty=true not_demo=true no_database=true privacy_defaults_off=true");
}
