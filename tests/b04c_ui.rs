mod b02_support;

use b02_support::{ServerConfig, TestSshServer, WriteSftpFs};
use eframe::App;
use egui::{vec2, Context, Event, Key, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
use std::sync::Arc;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use termpier::app::widgets::{recorded_rect, ui_rects};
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
    _dir: TempDir,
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
            _dir: dir,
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
        // Recorded interaction rects let the migrated icon buttons be found by
        // their accessible label (there is no painted text to search anymore).
        for record in ui_rects(&self.ctx) {
            // Skip internal layout keys (e.g. sftp.hidden.*, sftp.row:*) so
            // substring probes such as has(".hidden") stay about painted text.
            let internal = [
                "topbar",
                "hostSwitcher",
                "statusbar",
                "monitor.",
                "sftp.",
                "terminal.",
                "ssh.",
                "gate.",
            ]
            .iter()
            .any(|prefix| record.key.starts_with(prefix));
            if !internal {
                self.labels.push((record.key, record.rect.center()));
            }
        }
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
    fn find(&self, label: &str) -> Pos2 {
        self.labels
            .iter()
            .rev()
            .find(|(text, _)| text == label)
            .unwrap_or_else(|| {
                panic!(
                    "missing label {label}; visible tail: {:?}",
                    self.labels.iter().rev().take(20).collect::<Vec<_>>()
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
        let pos = self.find(name);
        self.click(pos, Btn::Primary);
    }
    #[allow(dead_code)]
    fn left_rect(&mut self, key: &str) {
        let pos = recorded_rect(&self.ctx, key)
            .unwrap_or_else(|| panic!("missing recorded rect {key}"))
            .center();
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
    fn replace_text(&mut self, text: &str) {
        self.key(
            Key::A,
            Mods {
                ctrl: true,
                command: true,
                ..Mods::default()
            },
        );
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
                    self.labels.iter().rev().take(20).collect::<Vec<_>>()
                );
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }
    fn pump_server(&mut self, seconds: u64, mut predicate: impl FnMut() -> bool) {
        let started = Instant::now();
        loop {
            self.tick(vec![]);
            if predicate() {
                return;
            }
            if started.elapsed() > Duration::from_secs(seconds) {
                panic!("server did not reach expected state in {seconds}s");
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }
    #[allow(dead_code)]
    fn parse_grid_label(&self) -> Option<(u32, u32)> {
        self.labels.iter().find_map(|(label, _)| {
            if label.contains('×') && label.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                let mut parts = label.split('×');
                let c = parts.next()?.parse::<u32>().ok()?;
                let r = parts.next()?.parse::<u32>().ok()?;
                Some((c, r))
            } else {
                None
            }
        })
    }
}

static UI_LOCK: Mutex<()> = Mutex::new(());

fn add_local_host(u: &mut Ui, server: &TestSshServer, name: &str) {
    u.left("新建 SSH 连接");
    u.text(name);
    u.left("例如：192.0.2.10 或 api.internal");
    u.text("127.0.0.1");
    let port_pos = u.find("22");
    u.click(port_pos, Btn::Primary);
    u.replace_text(&server.port.to_string());
    u.left("例如：dev");
    u.text("dev");
    u.left("保存主机");
    u.pump(5, |ui| ui.visible("连接"));
}

fn open_sftp_browser(u: &mut Ui) {
    u.pump(6, |ui| ui.visible("打开 SFTP 浏览"));
    u.left("打开 SFTP 浏览");
}

fn login_host(u: &mut Ui, server: &TestSshServer, secret: &str) {
    let shells_before = server.snapshot().shell_requests;
    u.left("连接");
    u.pump(6, |ui| ui.has("SSH 登录"));
    // Wait for the background keyring probe to settle; default auth is password.
    u.pump(6, |ui| ui.visible("输入 SSH 口令"));
    u.left("输入 SSH 口令");
    u.text(secret);
    u.left("连接");
    // The first connection to an endpoint shows the host-key confirmation. A
    // second host on the same endpoint reuses the trusted key and opens directly.
    u.pump(8, |ui| {
        ui.visible("首次连接：确认主机密钥") || server.snapshot().shell_requests > shells_before
    });
    if u.visible("首次连接：确认主机密钥") {
        u.left("接受并继续");
    }
    u.pump_server(8, || server.snapshot().shell_requests > shells_before);
    u.pump(6, |ui| ui.visible("终端 1") || ui.visible("终端 2"));
}

fn left_contains(u: &mut Ui, needle: &str) {
    let pos = u
        .labels
        .iter()
        .rev()
        .find(|(text, _)| text.contains(needle))
        .unwrap_or_else(|| {
            panic!(
                "missing label containing {needle}; visible tail: {:?}",
                u.labels.iter().rev().take(20).collect::<Vec<_>>()
            )
        })
        .1;
    u.click(pos, Btn::Primary);
}

#[test]
fn b04c_ui_mkdir_create_rename_chmod_delete_flows_list_host_and_path() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::remove_var("TERMPIER_DISABLE_KEYRING");
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    fs.lock().unwrap().add_dir("/home/dev/待改");
    fs.lock()
        .unwrap()
        .add_file("/home/dev/待改/child.txt", b"CHILD", 0o644);
    let server = TestSshServer::start(ServerConfig {
        write_fs: Some(Arc::clone(&fs)),
        ..Default::default()
    });
    let mut u = Ui::new();
    add_local_host(&mut u, &server, "b04c-ui");
    login_host(&mut u, &server, "test-secret");
    open_sftp_browser(&mut u);
    u.pump(8, |ui| ui.has("/home/dev") && ui.has("待改"));

    // Blank menu -> new directory dialog with host + parent path.
    u.left("更多");
    u.pump(3, |ui| ui.visible("新建目录…"));
    u.left("新建目录…");
    u.pump(3, |ui| {
        ui.visible("新建目录") && ui.has("主机：") && ui.has("远端父目录：/home/dev")
    });
    u.left("完整远端路径，例如 /home/dev/新目录");
    u.text("/home/dev/中文 目录");
    u.left("确认新建目录");
    u.pump(3, |_| fs.lock().unwrap().exists("/home/dev/中文 目录"));
    u.pump(8, |ui| ui.has("已新建目录") && ui.visible("中文 目录"));

    // New file in the new directory; enter it and operate on the row.
    u.left("更多");
    u.pump(3, |ui| ui.visible("新建文件…"));
    u.left("新建文件…");
    u.pump(3, |ui| {
        ui.visible("新建文件") && ui.has("远端父目录：/home/dev")
    });
    u.left("完整远端路径，例如 /home/dev/新目录");
    u.text("/home/dev/中文 目录/新 文件.txt");
    u.left("确认新建文件");
    u.pump(8, |_| {
        fs.lock().unwrap().exists("/home/dev/中文 目录/新 文件.txt")
    });
    u.left("中文 目录");
    u.pump(8, |ui| {
        ui.has("/home/dev/中文 目录") && ui.visible("新 文件.txt")
    });

    u.left("新 文件.txt");
    u.settle();
    u.left("更多");
    u.pump(3, |ui| ui.visible("重命名 / 移动…"));
    u.left("重命名 / 移动…");
    u.pump(3, |ui| {
        ui.visible("重命名 / 移动")
            && ui.has("主机：")
            && ui.has("远端源：/home/dev/中文 目录/新 文件.txt")
    });
    u.left("新的远端完整路径");
    u.text("/home/dev/中文 目录/改名 文件.txt");
    u.left("确认重命名");
    u.pump(8, |ui| {
        !fs.lock().unwrap().exists("/home/dev/中文 目录/新 文件.txt")
            && fs
                .lock()
                .unwrap()
                .exists("/home/dev/中文 目录/改名 文件.txt")
            && ui.has("已重命名/移动")
    });
    u.pump(8, |ui| ui.visible("改名 文件.txt"));

    // Permissions dialog shows host/path and validates octal mode.
    u.left("改名 文件.txt");
    u.settle();
    u.left("更多");
    u.pump(3, |ui| ui.visible("权限 / 删除…"));
    u.left("权限 / 删除…");
    u.pump(3, |ui| {
        ui.visible("修改权限")
            && ui.has("主机：")
            && ui.has("远端路径：/home/dev/中文 目录/改名 文件.txt")
    });
    u.left("八进制权限，例如 644");
    u.text("600");
    u.left("确认修改权限");
    u.pump(8, |ui| {
        fs.lock().unwrap().mode("/home/dev/中文 目录/改名 文件.txt") == Some(0o600)
            && ui.has("已修改权限并复核")
    });
    assert_eq!(
        fs.lock().unwrap().mode("/home/dev/中文 目录/改名 文件.txt"),
        Some(0o600)
    );

    // Non-recursive file delete via confirmation modal; task panel lists outcome.
    u.left("改名 文件.txt");
    u.settle();
    u.left("更多");
    u.pump(3, |ui| ui.visible("删除…"));
    u.left("删除…");
    u.pump(3, |ui| {
        ui.visible("删除确认")
            && ui.has("主机：")
            && ui.has("待删除：/home/dev/中文 目录/改名 文件.txt")
    });
    u.left("确认删除");
    u.pump(8, |ui| {
        !fs.lock()
            .unwrap()
            .exists("/home/dev/中文 目录/改名 文件.txt")
            && ui.has("删除 · 已完成")
    });
    assert!(!fs
        .lock()
        .unwrap()
        .exists("/home/dev/中文 目录/改名 文件.txt"));

    // Leave directory, open the directory row's context menu (right-click)
    // and confirm recursive delete with checkbox.
    u.left("上一级");
    u.pump(8, |ui| ui.has("/home/dev") && ui.visible("中文 目录"));
    let dir_pos = u.find("中文 目录");
    u.click(dir_pos, Btn::Secondary);
    u.pump(3, |ui| ui.visible("递归删除…"));
    u.left("递归删除…");
    u.pump(3, |ui| {
        ui.visible("删除确认") && ui.has("待删除：/home/dev/中文 目录")
    });
    u.left("递归删除目录内容（符号链接不跟随；链接本身仅解除链接）");
    u.pump(2, |ui| ui.visible("确认递归删除"));
    u.left("确认递归删除");
    u.pump(8, |ui| {
        !fs.lock().unwrap().exists("/home/dev/中文 目录") && ui.has("删除 · 已完成")
    });

    match previous {
        Some(v) => std::env::set_var("TERMPIER_DISABLE_KEYRING", v),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}

#[test]
fn b04c_ui_editor_save_conflict_keeps_draft_and_save_as_overwrite_confirms() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::remove_var("TERMPIER_DISABLE_KEYRING");
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    let initial = "初版\nline2\n";
    fs.lock()
        .unwrap()
        .add_file("/home/dev/编辑 文本.txt", initial.as_bytes(), 0o640);
    let server = TestSshServer::start(ServerConfig {
        write_fs: Some(Arc::clone(&fs)),
        ..Default::default()
    });
    let mut u = Ui::new();
    add_local_host(&mut u, &server, "b04c-edit-ui");
    login_host(&mut u, &server, "test-secret");
    open_sftp_browser(&mut u);
    u.pump(8, |ui| ui.has("/home/dev") && ui.visible("编辑 文本.txt"));
    u.left("编辑 文本.txt");
    u.settle();
    u.left("更多");
    u.pump(3, |ui| ui.visible("打开 / 预览文件"));
    u.left("打开 / 预览文件");
    u.pump(8, |ui| {
        ui.visible("文本编辑（UTF-8）")
            && ui.has("远端路径：/home/dev/编辑 文本.txt")
            && ui.visible("保存")
    });
    assert!(u.has("基线："), "editor should show baseline metadata");

    // Replace editor content and save atomically; permissions preserved.
    left_contains(&mut u, "初版");
    u.replace_text("第二版\nhello 世界\n");
    u.pump(3, |ui| ui.has("第二版"));
    u.left("保存");
    let expected = "第二版\nhello 世界\n";
    u.pump(8, |ui| {
        fs.lock()
            .unwrap()
            .file_data("/home/dev/编辑 文本.txt")
            .as_deref()
            == Some(expected.as_bytes())
            && ui.has("已原子替换并复读校验")
    });
    assert_eq!(
        fs.lock().unwrap().mode("/home/dev/编辑 文本.txt"),
        Some(0o640)
    );
    assert!(!fs
        .lock()
        .unwrap()
        .paths()
        .iter()
        .any(|p| p.contains(".termpier-edit-")));

    // Remote changes after load => conflict dialog; Cancel keeps the draft.
    fs.lock()
        .unwrap()
        .add_file("/home/dev/编辑 文本.txt", b"REMOTE-OTHER-WRITER", 0o640);
    left_contains(&mut u, "第二版");
    u.replace_text("草稿不能丢\n");
    u.pump(3, |ui| ui.has("草稿不能丢"));
    u.left("保存");
    u.pump(8, |ui| {
        ui.visible("保存冲突 / 服务端受限") && ui.has("远端原文已变化") && ui.visible("另存为…")
    });
    assert_eq!(
        fs.lock()
            .unwrap()
            .file_data("/home/dev/编辑 文本.txt")
            .unwrap(),
        b"REMOTE-OTHER-WRITER"
    );
    u.left("取消");
    u.pump(3, |ui| {
        !ui.visible("保存冲突 / 服务端受限") && ui.has("草稿不能丢")
    });

    // Save As to a fresh path; source remains untouched.
    u.left("另存为…");
    u.pump(3, |ui| ui.visible("另存为（远端）"));
    u.left("新的远端完整路径，例如 /home/dev/另存.txt");
    u.text("/home/dev/另存 草稿.txt");
    u.left("确认另存为");
    u.pump(8, |ui| {
        fs.lock()
            .unwrap()
            .file_data("/home/dev/另存 草稿.txt")
            .as_deref()
            == Some("草稿不能丢\n".as_bytes())
            && ui.has("已另存并校验")
    });
    assert_eq!(
        fs.lock()
            .unwrap()
            .file_data("/home/dev/编辑 文本.txt")
            .unwrap(),
        b"REMOTE-OTHER-WRITER"
    );
    u.pump(3, |ui| ui.has("远端路径：/home/dev/另存 草稿.txt"));

    // Save As over an existing target requires explicit overwrite confirmation.
    u.left("另存为…");
    u.pump(3, |ui| ui.visible("另存为（远端）"));
    u.left("新的远端完整路径，例如 /home/dev/另存.txt");
    u.text("/home/dev/编辑 文本.txt");
    u.left("确认另存为");
    u.pump(8, |ui| {
        ui.visible("保存冲突 / 服务端受限") && ui.visible("覆盖另存目标")
    });
    assert_eq!(
        fs.lock()
            .unwrap()
            .file_data("/home/dev/编辑 文本.txt")
            .unwrap(),
        b"REMOTE-OTHER-WRITER"
    );
    u.left("覆盖另存目标");
    u.pump(8, |ui| {
        fs.lock()
            .unwrap()
            .file_data("/home/dev/编辑 文本.txt")
            .as_deref()
            == Some("草稿不能丢\n".as_bytes())
            && ui.has("已原子替换并复读校验")
    });
    assert_eq!(
        fs.lock()
            .unwrap()
            .file_data("/home/dev/编辑 文本.txt")
            .unwrap(),
        "草稿不能丢\n".as_bytes()
    );
    assert_eq!(server.snapshot().auth_successes, 1);

    match previous {
        Some(v) => std::env::set_var("TERMPIER_DISABLE_KEYRING", v),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}

#[test]
fn b04c_ui_recursive_delete_can_be_cancelled_from_task_panel() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::remove_var("TERMPIER_DISABLE_KEYRING");
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    {
        let mut g = fs.lock().unwrap();
        g.add_dir("/home/dev/大树");
        for i in 0..70u32 {
            g.add_file(
                &format!("/home/dev/大树/file-{i:02}.txt"),
                b"payload",
                0o644,
            );
        }
        g.delete_delay_ms(35);
    }
    let server = TestSshServer::start(ServerConfig {
        write_fs: Some(Arc::clone(&fs)),
        ..Default::default()
    });
    let mut u = Ui::new();
    add_local_host(&mut u, &server, "b04c-del-ui");
    login_host(&mut u, &server, "test-secret");
    open_sftp_browser(&mut u);
    u.pump(8, |ui| ui.has("/home/dev") && ui.visible("大树"));
    let tree_pos = u.find("大树");
    u.click(tree_pos, Btn::Secondary);
    u.pump(3, |ui| ui.visible("递归删除…"));
    u.left("递归删除…");
    u.pump(3, |ui| ui.visible("删除确认"));
    // The prepared snapshot replaces the pending dialog and recenters its body.
    u.settle();
    assert!(u.visible("确认删除"));
    u.left("递归删除目录内容（符号链接不跟随；链接本身仅解除链接）");
    u.pump(2, |ui| ui.visible("确认递归删除"));
    u.left("确认递归删除");
    u.pump(5, |ui| ui.visible("取消删除"));
    let wait_started = Instant::now();
    while fs
        .lock()
        .unwrap()
        .paths()
        .iter()
        .filter(|p| p.starts_with("/home/dev/大树/"))
        .count()
        >= 70
    {
        u.tick(vec![]);
        assert!(
            wait_started.elapsed() < Duration::from_secs(5),
            "delete did not make progress"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    u.left("取消删除");
    u.pump(8, |ui| ui.has("删除 · 已取消"));
    let remaining = fs
        .lock()
        .unwrap()
        .paths()
        .into_iter()
        .filter(|p| p.starts_with("/home/dev/大树/"))
        .count();
    assert!(
        remaining > 0,
        "cancel must leave some original entries undeleted"
    );
    assert!(
        remaining < 70,
        "cancel should be observed after some deletions, remaining={remaining}"
    );
    match previous {
        Some(v) => std::env::set_var("TERMPIER_DISABLE_KEYRING", v),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}

#[test]
fn r04m_ui_slow_save_preserves_later_draft() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::remove_var("TERMPIER_DISABLE_KEYRING");
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    let path = "/home/dev/编辑 文本.txt";
    fs.lock()
        .unwrap()
        .add_file(path, "初版\n".as_bytes(), 0o640)
        .write_delay_ms(1450);
    let server = TestSshServer::start(ServerConfig {
        write_fs: Some(fs.clone()),
        ..Default::default()
    });
    let mut u = Ui::new();
    add_local_host(&mut u, &server, "r04m-ui");
    login_host(&mut u, &server, "test-secret");
    open_sftp_browser(&mut u);
    u.pump(8, |ui| ui.has("/home/dev") && ui.visible("编辑 文本.txt"));
    u.left("编辑 文本.txt");
    u.settle();
    u.left("更多");
    u.pump(3, |ui| ui.visible("打开 / 预览文件"));
    u.left("打开 / 预览文件");
    u.pump(8, |ui| ui.visible("文本编辑（UTF-8）") && ui.has("初版"));
    left_contains(&mut u, "初版");
    u.replace_text("SentVersion");
    u.pump(3, |ui| ui.has("SentVersion"));
    u.left("保存");
    u.pump(3, |ui| ui.has("正在保存并复核远端"));
    left_contains(&mut u, "SentVersion");
    u.replace_text("LaterDraft");
    let accepted = u.has("LaterDraft");
    u.pump(10, |_| {
        fs.lock().unwrap().file_data(path).as_deref() == Some(b"SentVersion")
    });
    u.pump(3, |ui| !ui.has("正在保存并复核远端"));
    assert!(accepted, "fixture should allow typing during save");
    assert!(
        u.has("LaterDraft"),
        "later draft must be preserved after save callback"
    );
    assert_eq!(fs.lock().unwrap().file_data(path).unwrap(), b"SentVersion");
    // The preserved newer draft can be saved next against the updated baseline.
    u.left("保存");
    u.pump(10, |_| {
        fs.lock().unwrap().file_data(path).as_deref() == Some(b"LaterDraft")
    });
    assert_eq!(fs.lock().unwrap().file_data(path).unwrap(), b"LaterDraft");
    assert_eq!(fs.lock().unwrap().mode(path), Some(0o640));
    u.pump(3, |ui| !ui.has("正在保存并复核远端"));
    assert_eq!(server.snapshot().auth_successes, 1);

    match previous {
        Some(v) => std::env::set_var("TERMPIER_DISABLE_KEYRING", v),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}

#[test]
fn r04m_ui_slow_save_as_preserves_later_draft_for_new_target() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::remove_var("TERMPIER_DISABLE_KEYRING");
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    let path = "/home/dev/编辑 文本.txt";
    fs.lock()
        .unwrap()
        .add_file(path, "初版\n".as_bytes(), 0o640)
        .write_delay_ms(900);
    let server = TestSshServer::start(ServerConfig {
        write_fs: Some(fs.clone()),
        ..Default::default()
    });
    let mut u = Ui::new();
    add_local_host(&mut u, &server, "r04m-saveas");
    login_host(&mut u, &server, "test-secret");
    open_sftp_browser(&mut u);
    u.pump(8, |ui| ui.has("/home/dev") && ui.visible("编辑 文本.txt"));
    u.left("编辑 文本.txt");
    u.settle();
    u.left("更多");
    u.pump(3, |ui| ui.visible("打开 / 预览文件"));
    u.left("打开 / 预览文件");
    u.pump(8, |ui| ui.visible("文本编辑（UTF-8）") && ui.has("初版"));
    left_contains(&mut u, "初版");
    u.replace_text("SaveAsSent");
    u.pump(3, |ui| ui.has("SaveAsSent"));
    u.left("另存为…");
    u.pump(3, |ui| ui.visible("另存为（远端）"));
    u.left("新的远端完整路径，例如 /home/dev/另存.txt");
    u.text("/home/dev/另存慢 草稿.txt");
    u.left("确认另存为");
    u.pump(3, |ui| ui.has("正在保存并复核远端"));
    left_contains(&mut u, "SaveAsSent");
    u.replace_text("SaveAsLater");
    let accepted = u.has("SaveAsLater");
    u.pump(10, |_| {
        fs.lock()
            .unwrap()
            .file_data("/home/dev/另存慢 草稿.txt")
            .as_deref()
            == Some(b"SaveAsSent")
    });
    u.pump(3, |ui| !ui.has("正在保存并复核远端"));
    assert!(accepted, "fixture should allow typing during slow save-as");
    assert!(
        u.has("SaveAsLater"),
        "Save As callback must not drop newer draft"
    );
    assert_eq!(
        fs.lock()
            .unwrap()
            .file_data("/home/dev/另存慢 草稿.txt")
            .unwrap(),
        b"SaveAsSent"
    );
    assert_eq!(
        fs.lock().unwrap().file_data(path).unwrap(),
        "初版\n".as_bytes()
    );
    u.pump(3, |ui| ui.has("远端路径：/home/dev/另存慢 草稿.txt"));
    assert_eq!(server.snapshot().auth_successes, 1);

    match previous {
        Some(v) => std::env::set_var("TERMPIER_DISABLE_KEYRING", v),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}

#[test]
fn r04j_ui_delete_confirmation_is_invalidated_by_disconnect() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::remove_var("TERMPIER_DISABLE_KEYRING");
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    let p = "/home/dev/大树";
    fs.lock().unwrap().add_dir(p);
    let server = TestSshServer::start(ServerConfig {
        write_fs: Some(fs.clone()),
        ..Default::default()
    });
    let mut u = Ui::new();
    add_local_host(&mut u, &server, "r04j-ui");
    login_host(&mut u, &server, "test-secret");
    open_sftp_browser(&mut u);
    u.pump(8, |ui| ui.has("/home/dev") && ui.visible("大树"));
    let tree_pos = u.find("大树");
    u.click(tree_pos, Btn::Secondary);
    u.pump(3, |ui| ui.visible("递归删除…"));
    u.left("递归删除…");
    // The dialog title appears only after the worker has prepared the subtree fingerprint.
    u.pump(5, |ui| ui.visible("删除确认"));
    u.left("递归删除目录内容（符号链接不跟随；链接本身仅解除链接）");
    u.pump(2, |ui| ui.visible("确认递归删除"));
    server.disconnect_all();
    u.pump(8, |ui| !ui.visible("删除确认"));
    assert!(
        fs.lock().unwrap().exists(p),
        "disconnect must not send the pending delete confirmation"
    );
    assert_eq!(server.snapshot().auth_successes, 1);
    match previous {
        Some(v) => std::env::set_var("TERMPIER_DISABLE_KEYRING", v),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}
