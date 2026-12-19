use eframe::App;
use egui::{vec2, Context, Event, Key, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
use rusqlite::Connection;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use termpier::app::TermPierApp;
use termpier::cli::{CliOptions, RunConfig};

struct Ui {
    ctx: Context,
    app: TermPierApp,
    frame: eframe::Frame,
    w: f32,
    h: f32,
    t: f64,
    labels: Vec<(String, Pos2)>,
    dir: TempDir,
}

impl Ui {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let run = RunConfig::from_options(&CliOptions {
            demo: false,
            data_dir: Some(dir.path().into()),
            ..Default::default()
        });
        let ctx = Context::default();
        let app =
            TermPierApp::new(&eframe::CreationContext::_new_kittest(ctx.clone()), run).unwrap();
        let mut s = Self {
            ctx,
            app,
            frame: eframe::Frame::_new_kittest(),
            w: 1440.0,
            h: 900.0,
            t: 1.0,
            labels: vec![],
            dir,
        };
        s.settle();
        s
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
    fn find_exact(&self, name: &str) -> Pos2 {
        self.labels
            .iter()
            .rev()
            .find(|(text, _)| text == name)
            .unwrap_or_else(|| {
                panic!(
                    "missing exact label {name}; visible tail: {:?}",
                    self.labels.iter().rev().take(40).collect::<Vec<_>>()
                )
            })
            .1
    }
    fn find_contains(&self, needle: &str) -> Pos2 {
        self.labels
            .iter()
            .rev()
            .find(|(text, _)| text.contains(needle))
            .unwrap_or_else(|| {
                panic!(
                    "missing label containing {needle}; visible tail: {:?}",
                    self.labels.iter().rev().take(40).collect::<Vec<_>>()
                )
            })
            .1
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
    fn left(&mut self, name: &str) {
        let pos = self.find_contains(name);
        self.click(pos, Btn::Primary);
    }
    fn left_exact(&mut self, name: &str) {
        let pos = self.find_exact(name);
        self.click(pos, Btn::Primary);
    }
    fn text(&mut self, text: &str) {
        self.tick(vec![Event::Text(text.into())]);
        self.settle();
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
    fn ctrl_a(&mut self) {
        self.key(
            Key::A,
            Mods {
                ctrl: true,
                command: true,
                ..Mods::default()
            },
        );
    }
    fn replace_text(&mut self, text: &str) {
        self.ctrl_a();
        self.text(text);
    }
    fn pump(&mut self, seconds: u64, mut predicate: impl FnMut(&Ui) -> bool) {
        let started = Instant::now();
        loop {
            self.tick(vec![]);
            if predicate(self) {
                return;
            }
            if started.elapsed() > Duration::from_secs(seconds) {
                panic!(
                    "UI did not reach expected state in {seconds}s; visible tail: {:?}",
                    self.labels.iter().rev().take(45).collect::<Vec<_>>()
                );
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }
}

static UI_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn fixture_db(rows: usize) -> (TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("b06-ui-test.sqlite");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE orders (id INTEGER PRIMARY KEY, status TEXT NOT NULL, amount REAL); CREATE TABLE notes (body TEXT); CREATE VIEW v_orders AS SELECT id, status FROM orders;",
    )
    .unwrap();
    for i in 1..=rows {
        conn.execute(
            "INSERT INTO orders (id, status, amount) VALUES (?1, ?2, ?3)",
            rusqlite::params![
                i as i64,
                if i == 1 { "pending" } else { "paid" },
                i as f64 * 1.5
            ],
        )
        .unwrap();
    }
    conn.execute("INSERT INTO notes (body) VALUES ('alpha')", [])
        .unwrap();
    (dir, path)
}

fn add_sqlite_connection(u: &mut Ui, db_path: &std::path::Path, name: &str) {
    u.left_exact("数据库");
    u.pump(4, |ui| ui.has("还没有数据库连接"));
    u.left("＋ 添加数据库连接");
    u.pump(4, |ui| ui.visible("添加数据库连接"));
    assert!(u.visible("SQLite"));
    u.text(name);
    u.left_exact("SQLite");
    u.left("例如：/data/sample.sqlite");
    u.text(&db_path.to_string_lossy());
    u.left_exact("保存连接");
    u.pump(6, |ui| ui.visible("连接 SQLite"));
    assert!(u.has("未连接"), "saving config must not auto-connect");
}

fn connect_sqlite(u: &mut Ui, read_only: bool) {
    if read_only {
        u.left_exact("只读连接");
        u.pump(10, |ui| ui.has("已连接 · 只读连接"));
    } else {
        u.left_exact("连接 SQLite");
        u.pump(10, |ui| ui.has("已连接 SQLite（可写）"));
    }
    u.pump(5, |ui| {
        !ui.has("正在打开") && !ui.has("正在以只读") && !ui.has("查询页会话尚未就绪")
    });
    u.settle();
}

#[test]
fn ui_add_cancel_empty_then_connect_browse_edit_conflict_and_readonly() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (_dbdir, db_path) = fixture_db(2);
    let mut u = Ui::new();
    u.left_exact("数据库");
    u.pump(4, |ui| ui.has("还没有数据库连接"));
    // Cancel the add dialog: still empty. All seven engines appear only inside add.
    u.left("＋ 添加数据库连接");
    u.pump(4, |ui| ui.visible("添加数据库连接"));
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
            u.visible(engine),
            "engine choice missing in add dialog: {engine}"
        );
    }
    u.left_exact("取消");
    u.pump(3, |ui| ui.has("还没有数据库连接"));
    let app_db = u.dir.path().join("normal").join("termpier.sqlite3");
    let raw_config = Connection::open(&app_db).unwrap();
    let db_count: i64 = raw_config
        .query_row("SELECT count(*) FROM db_configs", [], |r| r.get(0))
        .unwrap();
    assert_eq!(db_count, 0, "cancelled add must leave database list empty");
    drop(raw_config);
    // Add one SQLite config manually; it stays disconnected.
    add_sqlite_connection(&mut u, &db_path, "B06-UI测试库");
    assert!(u.has("SQLite · 本地文件") || u.has("数据库 · 独立分组 · 本地 SQLite"));
    assert!(!u.visible("MySQL") && !u.visible("PostgreSQL") && !u.visible("MongoDB"));
    let raw_config = Connection::open(&app_db).unwrap();
    let db_count: i64 = raw_config
        .query_row("SELECT count(*) FROM db_configs", [], |r| r.get(0))
        .unwrap();
    let row = raw_config
        .query_row("SELECT name, engine, database FROM db_configs", [], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .unwrap();
    assert_eq!(db_count, 1);
    assert_eq!(row.0, "B06-UI测试库");
    assert_eq!(row.1, "sqlite");
    assert_eq!(row.2, db_path.to_string_lossy());
    drop(raw_config);

    connect_sqlite(&mut u, false);
    u.pump(8, |ui| ui.visible("orders") && ui.has("status"));
    assert!(
        u.has("id · INTEGER · PK"),
        "table → column browser shows PK metadata"
    );
    assert!(u.visible("v_orders") || u.has("v_orders"));
    u.left_exact("orders");
    u.pump(8, |ui| ui.visible("行 1") && ui.visible("pending"));
    assert!(u.has("行编辑：单击结果中的一行"));
    u.left_exact("行 1");
    u.pump(4, |ui| ui.has("编辑所选行（第 1 行）"));
    // Click the last "pending" text (the edit input rendered below the grid), change the draft, preview and apply.
    let pending_pos = u.find_exact("pending");
    u.click(pending_pos, Btn::Primary);
    u.replace_text("reviewed");
    u.left_exact("预览修改");
    u.pump(4, |ui| {
        ui.has("行的定位条件") && ui.has("改动：status：pending → reviewed")
    });
    u.left_exact("应用修改");
    u.pump(8, |ui| {
        ui.has("已应用并提交（自动提交模式）") && ui.visible("reviewed")
    });
    let raw = Connection::open(&db_path).unwrap();
    let status: String = raw
        .query_row("SELECT status FROM orders WHERE id=1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(status, "reviewed");

    // Another writer updates the row after the UI snapshot; applying an edit to the old row must conflict, not overwrite.
    raw.execute("UPDATE orders SET status='paid' WHERE id=1", [])
        .unwrap();
    let pos = u.find_exact("reviewed");
    u.click(pos, Btn::Primary);
    u.replace_text("reviewed-again");
    u.left_exact("应用修改");
    u.pump(8, |ui| {
        ui.has("原行已变化") && ui.has("草稿仍保留") || ui.has("冲突：")
    });
    assert!(
        u.has("reviewed-again"),
        "conflicting draft must stay visible in the edit input"
    );
    let raw = Connection::open(&db_path).unwrap();
    let status: String = raw
        .query_row("SELECT status FROM orders WHERE id=1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        status, "paid",
        "concurrent newer value must not be overwritten"
    );
    drop(raw);

    // Reconnect with an explicitly read-only SQLite connection; writes fail visibly and data is unchanged.
    u.left_exact("断开");
    u.pump(5, |ui| ui.visible("连接 SQLite"));
    connect_sqlite(&mut u, true);
    u.pump(6, |ui| ui.visible("orders"));
    u.left_exact("orders");
    u.pump(8, |ui| ui.visible("行 1") && ui.visible("paid"));
    u.left_exact("行 1");
    u.pump(4, |ui| ui.has("编辑所选行（第 1 行）"));
    let pos = u.find_exact("paid");
    u.click(pos, Btn::Primary);
    u.replace_text("should-not-write");
    u.left_exact("应用修改");
    u.pump(8, |ui| ui.has("未授权写入") && ui.has("草稿已保留"));
    let raw = Connection::open(&db_path).unwrap();
    let status: String = raw
        .query_row("SELECT status FROM orders WHERE id=1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        status, "paid",
        "readonly connection must not modify the database"
    );
    assert!(
        u.has("should-not-write"),
        "failed edit draft stays as local draft"
    );
}

#[test]
fn ui_saved_sql_selection_history_reopen_target_confirm_and_csv_export() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (_dbdir, db_path) = fixture_db(2);
    let mut u = Ui::new();
    add_sqlite_connection(&mut u, &db_path, "B06-历史库");
    u.pump(4, |ui| ui.visible("连接 SQLite"));
    // Save SQL before any connection exists: save must not connect or execute.
    u.left("输入 SQLite SQL");
    u.text("SELECT 1 AS one;");
    u.pump(3, |ui| ui.has("SELECT 1 AS one;"));
    u.left_exact("保存查询…");
    u.pump(4, |ui| ui.visible("保存命名 SQL"));
    assert!(u.has("保存不执行"));
    u.text("q-saved");
    u.left_exact("保存查询");
    u.pump(5, |ui| ui.visible("q-saved"));
    assert!(u.has("未连接"), "saving named SQL must not connect");
    u.left_exact("执行记录");
    u.pump(3, |ui| ui.has("尚无执行记录"));

    connect_sqlite(&mut u, false);
    u.pump(5, |ui| ui.visible("orders"));
    // Run the selected text (Ctrl+A picks the full editor content).
    let pos = u.find_exact("SELECT 1 AS one;");
    u.click(pos, Btn::Primary);
    u.ctrl_a();
    u.pump(4, |ui| ui.visible("运行选区"));
    u.left_exact("运行选区");
    u.pump(8, |ui| ui.has("执行成功：1 行") && ui.visible("行 1"));
    assert!(
        u.has("行编辑已禁用"),
        "SELECT 1 without a base table/key must disable row editing"
    );
    // Explicit transaction controls are independent and visibly labelled.
    u.left_exact("开始事务");
    u.pump(5, |ui| ui.has("事务：未提交"));
    u.left_exact("ROLLBACK");
    u.pump(5, |ui| ui.has("已回滚") && ui.has("事务：自动提交模式"));
    // Execution history stores the actual selected body, target and time; it is session-only.
    u.left_exact("执行记录");
    u.pump(4, |ui| {
        ui.has("SELECT 1 AS one;") && ui.visible("保存为查询")
    });
    assert!(u.has("B06-历史库"), "history shows connection target");
    assert!(u.has("b06-ui-test.sqlite"), "history shows database file");
    assert!(u.has("Schema main"), "history shows schema");
    let history_buttons_before = u.labels.iter().filter(|(t, _)| t == "保存为查询").count();
    assert_eq!(history_buttons_before, 1);

    // Edit the current editor text without executing; then save the ORIGINAL first run from history.
    let pos = u.find_exact("SELECT 1 AS one;");
    u.click(pos, Btn::Primary);
    u.ctrl_a();
    u.text("SELECT 3 AS three;");
    u.pump(3, |ui| ui.has("SELECT 3 AS three;"));
    u.left_exact("保存为查询");
    u.pump(4, |ui| ui.visible("保存命名 SQL"));
    assert!(u.has("来自执行历史（保存当时原文）"));
    u.text("q-history");
    u.left_exact("保存查询");
    u.pump(6, |ui| ui.visible("q-history"));
    // Opening the saved history query loads its first-run text; it does not execute or add history.
    u.left_exact("q-history");
    u.pump(5, |ui| {
        ui.has("SELECT 1 AS one;") && ui.has("已打开已保存查询「q-history」")
    });
    assert!(
        !u.has("SELECT 3 AS three;"),
        "saved history query must keep the original executed selection"
    );
    u.left_exact("执行记录");
    u.pump(3, |ui| ui.visible("保存为查询"));
    let history_buttons_after_open = u.labels.iter().filter(|(t, _)| t == "保存为查询").count();
    assert_eq!(
        history_buttons_after_open, history_buttons_before,
        "reopening saved SQL must not execute it"
    );
    // Restore original after modifying the editor.
    let pos = u.find_exact("SELECT 1 AS one;");
    u.click(pos, Btn::Primary);
    u.ctrl_a();
    u.text("SELECT 9 AS nine;");
    u.pump(3, |ui| ui.has("SELECT 9 AS nine;"));
    u.left_exact("恢复原文");
    u.pump(4, |ui| ui.has("SELECT 1 AS one;") && ui.has("已恢复原文"));

    // Saving a modified original keeps the pre-modification original restorable; reopening loads the new saved text.
    let pos = u.find_exact("SELECT 1 AS one;");
    u.click(pos, Btn::Primary);
    u.ctrl_a();
    u.text("SELECT 4 AS four;");
    u.pump(3, |ui| ui.has("SELECT 4 AS four;"));
    u.left_exact("保存修改");
    u.pump(4, |ui| ui.has("保存修改 · 已保存查询"));
    u.left_exact("保存修改");
    u.pump(5, |ui| !ui.has("保存修改 · 已保存查询"));
    u.left_exact("恢复原文");
    u.pump(4, |ui| ui.has("SELECT 1 AS one;") && ui.has("已恢复原文"));
    u.left_exact("q-saved");
    u.pump(4, |ui| ui.has("SELECT 1 AS one;"));
    u.left_exact("q-history");
    u.pump(4, |ui| ui.has("SELECT 4 AS four;"));

    // Add a second target, open the saved query there: the user must reconfirm the target.
    u.left_exact("＋ 添加数据库连接");
    u.pump(4, |ui| ui.visible("添加数据库连接"));
    u.text("B06-第二目标");
    u.left_exact("SQLite");
    u.left("例如：/data/sample.sqlite");
    u.text(&db_path.to_string_lossy());
    u.left_exact("保存连接");
    u.pump(6, |ui| ui.visible("连接 SQLite"));
    u.left_exact("q-saved");
    u.pump(5, |ui| {
        ui.has("运行前请重新确认目标") && ui.visible("确认切换目标")
    });
    assert!(u.has("B06-历史库") && u.has("B06-第二目标"));
    assert!(u.has("重新确认"));
    u.left_exact("取消");
    u.pump(3, |ui| !ui.has("运行前请重新确认目标"));
    u.left_exact("q-saved");
    u.pump(5, |ui| ui.visible("确认切换目标"));
    u.left_exact("确认切换目标");
    u.pump(6, |ui| ui.has("已确认切换目标") && ui.has("B06-历史库"));
    assert!(
        u.has("已连接 SQLite（可写）"),
        "confirmed target is the still-connected first workspace"
    );
    assert!(!u.has("已自动执行"));

    // Run again in the confirmed target and export the current result to CSV through the dialog.
    let pos = u.find_exact("SELECT 1 AS one;");
    u.click(pos, Btn::Primary);
    u.ctrl_a();
    u.left_exact("运行选区");
    u.pump(8, |ui| ui.has("执行成功：1 行") && ui.visible("行 1"));
    u.left_exact("导出 CSV…");
    u.pump(5, |ui| ui.visible("导出 CSV（当前结果）"));
    let out_path = db_path.parent().unwrap().join("b06-ui-export.csv");
    let out_string = out_path.to_string_lossy().to_string();
    // Default path input is auto-focused; replace its text with our temp path.
    u.left_exact("取消");
    u.pump(3, |ui| !ui.has("导出 CSV（当前结果）"));
    u.left_exact("导出 CSV…");
    u.pump(5, |ui| ui.visible("导出 CSV（当前结果）"));
    let default_name = u
        .labels
        .iter()
        .find(|(t, _)| t.starts_with("termpier-export-") && t.ends_with(".csv"))
        .map(|(t, _)| t.clone())
        .unwrap_or_else(|| "termpier-export-1.csv".to_string());
    let field = u.find_exact(&default_name);
    u.click(field, Btn::Primary);
    u.ctrl_a();
    u.text(&out_string);
    u.pump(3, |ui| ui.has(&out_string));
    u.left_exact("导出 CSV");
    u.pump(8, |ui| ui.has("已导出 CSV"));
    let csv = std::fs::read_to_string(&out_path).expect("CSV export file");
    assert!(csv.starts_with("one\r\n"), "CSV header: {csv:?}");
    assert!(csv.contains("1"), "CSV value: {csv:?}");
    assert!(!csv.contains("__termpier_rowid"));
}
