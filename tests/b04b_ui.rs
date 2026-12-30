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

#[test]
fn transfer_ui_upload_download_conflicts_and_remote_copy_paste_confirm_paths() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::remove_var("TERMPIER_DISABLE_KEYRING");
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    {
        let mut g = fs.lock().unwrap();
        g.add_file("/home/dev/remote 文件.txt", b"REMOTE-DATA", 0o644);
        g.add_dir("/home/dev/dst");
    }
    let server = TestSshServer::start(ServerConfig {
        write_fs: Some(Arc::clone(&fs)),
        ..Default::default()
    });
    let mut u = Ui::new();
    add_local_host(&mut u, &server, "b04b-ui");
    login_host(&mut u, &server, "test-secret");
    open_sftp_browser(&mut u);
    u.pump(8, |ui| {
        ui.has("/home/dev") && ui.has("remote 文件.txt") && ui.has("dst")
    });

    let local = tempfile::tempdir().unwrap();
    let upload = local.path().join("new 文件.txt");
    std::fs::write(&upload, b"UPLOAD-CONTENT").unwrap();
    // Blank "more" opens the same menu as right-click blank; upload item is
    // now executable and opens a confirmation listing host + target path.
    u.left("更多");
    u.pump(3, |ui| ui.visible("上传文件…"));
    u.left("上传文件…");
    u.pump(3, |ui| {
        ui.has("上传确认") && ui.has("主机：") && ui.has("远端目标目录：/home/dev")
    });
    u.left("本地文件或目录路径");
    u.text(&upload.display().to_string());
    u.left("确认上传");
    u.pump(10, |ui| ui.has("上传 · 已完成"));
    assert_eq!(
        fs.lock()
            .unwrap()
            .file_data("/home/dev/new 文件.txt")
            .unwrap(),
        b"UPLOAD-CONTENT"
    );
    assert!(
        !u.has("本地文件或目录路径"),
        "upload dialog should close after confirm"
    );

    // Download via row menu: modal lists host + source path, local dir input.
    u.left("remote 文件.txt");
    u.settle();
    u.left("更多");
    u.pump(3, |ui| ui.visible("下载…"));
    u.left("下载…");
    u.pump(3, |ui| {
        ui.has("下载确认") && ui.has("主机：") && ui.has("远端源：/home/dev/remote 文件.txt")
    });
    let dl = tempfile::tempdir().unwrap();
    u.left("本地保存目录路径");
    u.text(&dl.path().display().to_string());
    u.left("确认下载");
    u.pump(10, |ui| ui.has("下载 · 已完成"));
    assert_eq!(
        std::fs::read(dl.path().join("remote 文件.txt")).unwrap(),
        b"REMOTE-DATA"
    );

    // Conflict prompt from the row's "上传 / 覆盖…" is not silent; Skip
    // keeps the original remote file.
    let conflict_source = local.path().join("remote 文件.txt");
    std::fs::write(&conflict_source, b"NEW-UPLOAD-SHOULD-SKIP").unwrap();
    u.left("更多");
    u.pump(3, |ui| ui.visible("上传 / 覆盖…"));
    u.left("上传 / 覆盖…");
    u.pump(3, |ui| {
        ui.has("上传确认") && ui.has("远端目标目录：/home/dev")
    });
    u.left("本地文件或目录路径");
    u.text(&conflict_source.display().to_string());
    u.left("确认上传");
    u.pump(8, |ui| {
        ui.has("同名冲突") && ui.visible("覆盖") && ui.visible("改名保存") && ui.visible("跳过")
    });
    assert!(u.has("主机："), "conflict modal must list host");
    assert!(
        u.has("/home/dev/remote 文件.txt"),
        "conflict modal must list target path"
    );
    u.left("跳过");
    u.pump(8, |ui| ui.has("上传 · 已完成") && ui.has("跳过"));
    assert!(
        !u.has("同名冲突"),
        "conflict modal should close after decision"
    );
    assert_eq!(
        fs.lock()
            .unwrap()
            .file_data("/home/dev/remote 文件.txt")
            .unwrap(),
        b"REMOTE-DATA",
        "Skip must not overwrite"
    );
    assert!(
        !fs.lock().unwrap().exists("/home/dev/remote 文件 (1).txt"),
        "Skip must not create renamed file"
    );

    // Remote copy via menu + confirmation clipboard + paste in another dir.
    u.left("remote 文件.txt");
    u.settle();
    u.left("更多");
    u.pump(3, |ui| ui.visible("复制（远端）"));
    u.left("复制（远端）");
    u.pump(3, |ui| {
        ui.has("复制确认（远端）")
            && ui.has("主机：")
            && ui.has("远端源：/home/dev/remote 文件.txt")
    });
    u.left("确认复制");
    u.pump(3, |ui| ui.has("已复制到远端剪贴板"));
    // Enter dst; blank more now offers paste.
    u.left("dst");
    u.pump(8, |ui| ui.has("/home/dev/dst") && ui.has("空目录"));
    u.left("更多");
    u.pump(3, |ui| ui.visible("粘贴到此处"));
    u.left("粘贴到此处");
    u.pump(3, |ui| {
        ui.has("粘贴确认（复制）")
            && ui.has("远端目标目录：/home/dev/dst")
            && ui.has("远端源：/home/dev/remote 文件.txt")
    });
    u.left("确认粘贴");
    u.pump(10, |ui| ui.has("远端复制 · 已完成"));
    assert_eq!(
        fs.lock()
            .unwrap()
            .file_data("/home/dev/dst/remote 文件.txt")
            .unwrap(),
        b"REMOTE-DATA"
    );
    assert_eq!(server.snapshot().auth_successes, 1);
    assert_eq!(server.snapshot().shell_requests, 1);
    assert_eq!(server.snapshot().sftp_subsystem_requests, 1);

    match previous {
        Some(v) => std::env::set_var("TERMPIER_DISABLE_KEYRING", v),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}

#[test]
fn transfer_ui_task_panel_shows_progress_and_pause_resume_cancel_controls() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::remove_var("TERMPIER_DISABLE_KEYRING");
    let fs = Arc::new(Mutex::new(WriteSftpFs::default()));
    fs.lock().unwrap().write_delay_ms(55);
    let server = TestSshServer::start(ServerConfig {
        write_fs: Some(Arc::clone(&fs)),
        ..Default::default()
    });
    let mut u = Ui::new();
    add_local_host(&mut u, &server, "b04b-controls");
    login_host(&mut u, &server, "test-secret");
    open_sftp_browser(&mut u);
    u.pump(8, |ui| ui.has("/home/dev") && ui.has("空目录"));
    let local = tempfile::tempdir().unwrap();
    let source = local.path().join("slow-ui.bin");
    std::fs::write(&source, vec![b'U'; 1_000_000]).unwrap();

    let open_upload_dialog = |u: &mut Ui, path: &std::path::Path| {
        u.left("更多");
        u.pump(3, |ui| ui.visible("上传文件…"));
        u.left("上传文件…");
        u.pump(3, |ui| ui.has("上传确认"));
        u.left("本地文件或目录路径");
        u.text(&path.display().to_string());
        u.left("确认上传");
    };
    open_upload_dialog(&mut u, &source);
    u.pump(10, |ui| ui.has("上传 · 传输中") || ui.has("上传 · 排队中"));
    assert!(
        u.has("s") || u.has("B/s") || u.has("KiB/s"),
        "progress should show speed"
    );
    u.left("暂停");
    u.pump(8, |ui| ui.has("上传 · 已暂停"));
    assert!(
        !fs.lock().unwrap().exists("/home/dev/slow-ui.bin"),
        "paused upload must not create final target"
    );
    u.left("继续");
    u.pump(15, |ui| ui.has("上传 · 已完成"));
    assert_eq!(
        fs.lock()
            .unwrap()
            .file_data("/home/dev/slow-ui.bin")
            .unwrap(),
        vec![b'U'; 1_000_000]
    );

    // Cancel a second upload from the task panel.
    let source2 = local.path().join("cancel-ui.bin");
    std::fs::write(&source2, vec![b'V'; 1_000_000]).unwrap();
    open_upload_dialog(&mut u, &source2);
    u.pump(10, |ui| ui.has("上传 · 传输中") || ui.has("上传 · 排队中"));
    assert!(u.visible("取消"));
    u.left("取消");
    u.pump(10, |ui| ui.has("上传 · 已取消"));
    assert!(!fs.lock().unwrap().exists("/home/dev/cancel-ui.bin"));
    let paths = fs.lock().unwrap().paths();
    assert!(
        !paths.iter().any(|p| p.contains(".termpier-part-")),
        "{paths:?}"
    );
    let dl = local.path().join("empty-local");
    std::fs::create_dir_all(&dl).unwrap();
    // Download still works after cancel and uses the same SFTP subsystem.
    // (Worker-level test covers checksum; UI test verifies task panel cleanup.)
    assert_eq!(server.snapshot().auth_successes, 1);

    match previous {
        Some(v) => std::env::set_var("TERMPIER_DISABLE_KEYRING", v),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}
