mod b02_support;

use b02_support::{ServerConfig, SftpFixture, SftpTestFs, TestSshServer};
use eframe::App;
use egui::{pos2, vec2, Context, Event, Key, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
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
fn sftp_panel_shows_home_metadata_navigation_hidden_symlink_and_readonly_menu() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::remove_var("TERMPIER_DISABLE_KEYRING");
    let server = TestSshServer::start(ServerConfig::default());
    let mut u = Ui::new();
    add_local_host(&mut u, &server, "b04-browse");
    login_host(&mut u, &server, "test-secret");
    open_sftp_browser(&mut u);
    u.pump(8, |ui| {
        ui.has("/home/dev") && ui.has("readme.txt") && ui.has("空格 文件.txt")
    });
    // H5 pane head replaces the old "SFTP · 只读" subtitle; the old metadata
    // columns now live in each row's hover tooltip (name + size stay visible).
    assert!(u.visible("远程文件"));
    assert!(!u.has("SFTP · 只读"));
    assert!(u.visible("src"));
    assert!(u.visible("link-to-src"));
    // Type, size, permissions and mtime stay readable without relying on
    // colour (now via the H5 hover tooltip on each row).
    let src_pos = u.find("src");
    u.tick(vec![Event::PointerMoved(src_pos)]);
    u.pump(3, |ui| {
        ui.has("类型: 目录")
            && ui.has("权限: drwxr-xr-x (0755)")
            && ui.has("修改时间: ")
            && ui.has("SFTP 只读浏览")
    });
    let readme_pos = u.find("readme.txt");
    u.tick(vec![Event::PointerMoved(readme_pos)]);
    u.pump(3, |ui| {
        ui.has("类型: 文件")
            && ui.has("权限: -rw-r--r-- (0644)")
            && ui.has("大小: 42 字节 (42 B)")
            && ui.has("修改时间: 2023-11-16 08:30 UTC")
            && ui.has("只读浏览")
    });
    let space_pos = u.find("空格 文件.txt");
    u.tick(vec![Event::PointerMoved(space_pos)]);
    u.pump(3, |ui| ui.has("权限: -rw------- (0600)"));
    let link_pos = u.find("link-to-src");
    u.tick(vec![Event::PointerMoved(link_pos)]);
    u.pump(3, |ui| {
        ui.has("类型: 符号链接")
            && ui.has("权限: lrwxrwxrwx (0777)")
            && ui.has("符号链接仅显示，不跟随、不读取目标。")
    });
    // Move off the list so no tooltip covers later row interactions.
    u.tick(vec![Event::PointerMoved(Pos2::new(720.0, 450.0))]);
    u.settle();
    assert!(u.visible("4.0 KiB"));
    assert!(u.visible("42 B"));
    assert!(u.visible("7 B"));
    // Directories sort before files; symlinks after files.
    assert!(u.find("src").y < u.find("readme.txt").y);
    assert!(u.find("readme.txt").y < u.find("link-to-src").y);
    // Hidden entries follow the existing global setting (default off).
    assert!(!u.has(".hidden"));
    u.left("显示隐藏文件");
    u.pump(3, |ui| ui.has(".hidden"));
    assert!(u.has(".hidden"));
    u.left("隐藏点文件");
    u.pump(3, |ui| !ui.has(".hidden"));
    assert!(!u.has(".hidden"));

    // Clicking a symlink only selects/displays it: never follows or enters.
    u.left("link-to-src");
    u.settle();
    assert!(u.visible("/home/dev"));
    assert!(!u.has("main.rs"), "symlink must not be followed");
    // Its context menu explains why following is disabled.
    let link_pos = u.find("link-to-src");
    u.click(link_pos, Btn::Secondary);
    u.pump(3, |ui| ui.visible("打开符号链接"));
    assert!(u.visible("打开符号链接"));
    assert!(u.has("符号链接不跟随"));
    assert!(u.visible("下载…"));
    eprintln!(
        "SYMLINK MENU: {:?}",
        u.labels
            .iter()
            .map(|(s, _)| s.clone())
            .filter(|s| s.contains("符号") || s.contains("不跟随"))
            .collect::<Vec<_>>()
    );
    u.key(Key::Escape, Mods::default());
    u.settle();
    assert!(!u.visible("下载…"));

    // Enter a directory, go to parent, and refresh (no re-authentication).
    u.left("src");
    u.pump(8, |ui| {
        ui.has("/home/dev/src") && ui.has("main.rs") && ui.has("nested")
    });
    assert!(!u.visible("readme.txt"));
    u.left("上一级");
    u.pump(8, |ui| ui.has("/home/dev") && ui.has("readme.txt"));
    let before = server.snapshot().sftp_readdirs;
    u.left("刷新");
    u.pump_server(6, || server.snapshot().sftp_readdirs > before);
    u.pump(3, |ui| ui.has("readme.txt"));
    u.left("复制路径");
    u.pump(3, |ui| ui.has("已复制远程路径：/home/dev"));
    assert!(server.snapshot().auth_successes == 1);

    // Select a file, open "更多", and compare with right-click on the same row.
    u.left("readme.txt");
    u.settle();
    u.left("更多");
    u.pump(3, |ui| ui.visible("下载…"));
    let mut more_menu: Vec<String> = u
        .labels
        .iter()
        .map(|(s, _)| s.clone())
        .filter(|s| {
            matches!(
                s.as_str(),
                "下载…"
                    | "上传 / 覆盖…"
                    | "复制（远端）"
                    | "剪切（远端）"
                    | "复制路径"
                    | "重命名 / 移动…"
                    | "权限 / 删除…"
                    | "删除…"
                    | "递归删除…"
                    | "打开 / 预览文件"
                    | "版本比较 / 三方合并"
            )
        })
        .collect();
    more_menu.sort();
    more_menu.dedup();
    eprintln!("MORE MENU: {more_menu:?}");
    assert!(more_menu.iter().any(|s| s.contains("打开 / 预览文件")));
    assert!(more_menu.iter().any(|s| s.contains("重命名 / 移动")));
    assert!(more_menu.iter().any(|s| s.contains("权限 / 删除")));
    assert!(more_menu.iter().any(|s| s.contains("下载")));
    assert!(u.has("当前版本不提供文本比较"));
    u.key(Key::Escape, Mods::default());
    u.settle();
    assert!(!u.visible("下载…"));
    let file_pos = u.find("readme.txt");
    u.click(file_pos, Btn::Secondary);
    u.pump(3, |ui| ui.visible("下载…"));
    let mut right_menu: Vec<String> = u
        .labels
        .iter()
        .map(|(s, _)| s.clone())
        .filter(|s| {
            matches!(
                s.as_str(),
                "下载…"
                    | "上传 / 覆盖…"
                    | "复制（远端）"
                    | "剪切（远端）"
                    | "复制路径"
                    | "重命名 / 移动…"
                    | "权限 / 删除…"
                    | "删除…"
                    | "递归删除…"
                    | "打开 / 预览文件"
                    | "版本比较 / 三方合并"
            )
        })
        .collect();
    right_menu.sort();
    right_menu.dedup();
    assert_eq!(
        more_menu, right_menu,
        "更多 and right-click must share one menu builder"
    );
    u.key(Key::Escape, Mods::default());
    u.settle();

    // Clear the selected row by clicking the blank area after the entries,
    // then "更多" targets the directory blank instead of the selected file.
    let last_row = u.find("link-to-src");
    u.click(Pos2::new(last_row.x, last_row.y + 55.0), Btn::Primary);
    u.settle();
    // Blank-area "更多" is equivalent to right-clicking blank space: it has
    // refresh + hidden-files items and disabled write actions.
    u.left("更多");
    u.pump(3, |ui| ui.has("刷新文件列表") && ui.has("新建目录…"));
    let blank_more: Vec<String> = u
        .labels
        .iter()
        .map(|(s, _)| s.clone())
        .filter(|s| s.contains("刷新文件列表") || s.contains("新建目录"))
        .collect();
    assert!(!blank_more.is_empty());
    u.key(Key::Escape, Mods::default());
    u.settle();

    // Read-only: one auth, one shell, one reused SFTP channel; no second auth.
    let snap = server.snapshot();
    assert_eq!(snap.auth_successes, 1);
    assert_eq!(snap.shell_requests, 1);
    assert_eq!(snap.channel_opens, 2);
    assert_eq!(snap.sftp_subsystem_requests, 1);
    assert!(snap.sftp_opendirs >= 3);

    match previous {
        Some(v) => std::env::set_var("TERMPIER_DISABLE_KEYRING", v),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}

#[test]
fn sftp_empty_denied_states_and_per_host_directory_memory_across_host_switches() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::remove_var("TERMPIER_DISABLE_KEYRING");
    let mut fs = SftpTestFs::with_home("/home/dev");
    fs.dir(
        "/home/dev",
        vec![
            SftpFixture::dir("empty", 0o755),
            SftpFixture::dir("private", 0o700),
            SftpFixture::dir("shared", 0o755),
            SftpFixture::file("note.txt", 5, 0o644),
        ],
    );
    fs.dir("/home/dev/empty", vec![]);
    fs.dir(
        "/home/dev/private",
        vec![SftpFixture::file("secret.txt", 9, 0o600)],
    );
    fs.deny("/home/dev/private");
    fs.dir(
        "/home/dev/shared",
        vec![SftpFixture::file("inside.txt", 3, 0o644)],
    );
    let config = ServerConfig {
        sftp_fs: std::sync::Arc::new(fs),
        ..Default::default()
    };
    let server = TestSshServer::start(config);
    let mut u = Ui::new();
    add_local_host(&mut u, &server, "b04-one");
    // Adding a second host does not connect it.
    add_local_host(&mut u, &server, "b04-two");
    // "连接" finds the last rendered host row: host two.
    login_host(&mut u, &server, "test-secret");
    open_sftp_browser(&mut u);
    u.pump(8, |ui| {
        ui.has("/home/dev") && ui.has("empty") && ui.has("shared")
    });

    // Empty directory state is explicit (not an empty blank panel).
    u.left("empty");
    u.pump(8, |ui| ui.has("/home/dev/empty") && ui.has("空目录"));
    assert!(u.has("/home/dev/empty"));
    assert!(u.has("空目录"));
    u.left("上一级");
    u.pump(8, |ui| ui.visible("/home/dev") && ui.has("private"));

    // Permission denied is explained in place; the path stays visible and
    // the panel offers an explicit retry (which is user-triggered only).
    u.left("private");
    u.pump(8, |ui| ui.has("权限被拒绝"));
    assert!(u.has("权限被拒绝"), "permission error must be explicit");
    assert!(u.has("/home/dev/private"));
    assert!(
        !u.has("secret.txt"),
        "denied directory entries must not appear"
    );
    let rejections_before = server.snapshot().sftp_opendirs;
    assert!(u.visible("重试读取当前目录"));
    u.left("上一级");
    u.pump(8, |ui| ui.visible("/home/dev") && ui.has("shared"));

    // Navigate host two into a directory and verify its path.
    u.left("shared");
    u.pump(8, |ui| ui.has("/home/dev/shared") && ui.has("inside.txt"));

    // Switch to host one via the host switcher. It has no workspace yet, so
    // connect it, then remember its own directory.
    assert!(u.has("dev@b04-two"), "host switcher shows user@hostName");
    u.left_rect("hostSwitcher");
    u.pump(4, |ui| ui.has("SSH 主机与分组"));
    u.left("b04-one");
    u.pump(4, |ui| ui.visible("连接"));
    login_host(&mut u, &server, "test-secret");
    open_sftp_browser(&mut u);
    u.pump(8, |ui| ui.has("/home/dev") && ui.has("shared"));
    u.left("shared");
    u.pump(8, |ui| ui.has("/home/dev/shared") && ui.has("inside.txt"));

    // Switch back to host two: its directory memory is still shared.
    assert!(
        u.has("dev@b04-one"),
        "host switcher follows the active host"
    );
    u.left_rect("hostSwitcher");
    u.pump(4, |ui| ui.has("SSH 主机与分组"));
    u.left("b04-two");
    u.pump(8, |ui| {
        ui.visible("/home/dev/shared") && ui.has("inside.txt") && ui.visible("终端 1")
    });

    // Switch back to host one: it kept its /home/dev/shared directory too.
    assert!(u.has("dev@b04-two"), "host switcher identity after switch");
    u.left_rect("hostSwitcher");
    u.pump(4, |ui| ui.has("SSH 主机与分组"));
    u.left("b04-one");
    u.pump(8, |ui| {
        ui.visible("/home/dev/shared") && ui.has("inside.txt") && ui.visible("终端 1")
    });
    let snap = server.snapshot();
    assert_eq!(
        snap.auth_successes, 2,
        "each host authenticated once; switching never re-authenticates"
    );
    assert_eq!(
        snap.sftp_subsystem_requests, 2,
        "one reusable SFTP subsystem per SSH connection"
    );
    assert!(snap.sftp_opendirs > rejections_before);

    match previous {
        Some(v) => std::env::set_var("TERMPIER_DISABLE_KEYRING", v),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}

#[test]
fn rapid_directory_requests_old_late_page_and_old_generation_never_overwrite_new_state() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::remove_var("TERMPIER_DISABLE_KEYRING");
    let mut fs = SftpTestFs::default();
    fs.delay("/home/dev/src", Duration::from_millis(700));
    let config = ServerConfig {
        sftp_fs: std::sync::Arc::new(fs),
        ..Default::default()
    };
    let server = TestSshServer::start(config);
    let mut u = Ui::new();
    add_local_host(&mut u, &server, "b04-race");
    login_host(&mut u, &server, "test-secret");
    open_sftp_browser(&mut u);
    u.pump(8, |ui| ui.has("/home/dev") && ui.has("readme.txt"));

    // Start a slow src listing, then immediately go to parent (fast home).
    u.left("src");
    assert!(u.has("/home/dev/src"), "target path is shown while loading");
    u.left("上一级");
    u.pump(8, |ui| ui.visible("/home/dev") && ui.has("readme.txt"));
    // Wait beyond the slow request; its late response must not overwrite home.
    std::thread::sleep(Duration::from_millis(950));
    for _ in 0..12 {
        u.tick(vec![]);
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(u.visible("/home/dev"));
    assert!(u.has("readme.txt"));
    assert!(
        !u.has("main.rs"),
        "late response from older request must be ignored"
    );
    assert!(!u.visible("/home/dev/src"));
    assert_eq!(server.snapshot().auth_successes, 1);

    // Start another slow src listing, wait until it is in flight on the
    // server, then drop the connection. The reconnect is a new generation.
    let opendirs_before = server.snapshot().sftp_opendirs;
    u.left("src");
    u.pump_server(5, || server.snapshot().sftp_opendirs > opendirs_before);
    server.disconnect_all();
    // H5 removed the old topbar "已中断" status text; the read-only terminal
    // banner is the truthful disconnected state in the terminal body.
    u.pump(6, |ui| ui.has("此终端已断开，为只读历史"));
    u.pump(6, |ui| {
        ui.has("无法访问远程目录") || ui.has("SSH 连接已断开")
    });
    assert!(u.has("无法访问远程目录") || u.has("SSH 连接已断开"));

    u.left("重连 / 重新登录");
    u.pump(6, |ui| ui.has("SSH 登录"));
    u.pump(6, |ui| ui.visible("输入 SSH 口令"));
    u.left("输入 SSH 口令");
    u.text("test-secret");
    u.left("连接");
    u.pump_server(10, || {
        server.snapshot().auth_successes == 2 && server.snapshot().shell_requests == 2
    });
    u.pump(8, |ui| ui.visible("终端 2"));
    // New generation starts unactivated again; open SFTP browsing and let it
    // load its own home listing.
    open_sftp_browser(&mut u);
    u.pump(10, |ui| ui.visible("/home/dev") && ui.has("readme.txt"));
    std::thread::sleep(Duration::from_millis(1050));
    for _ in 0..15 {
        u.tick(vec![]);
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(
        u.visible("/home/dev"),
        "new generation must stay at its home listing"
    );
    assert!(
        !u.has("main.rs"),
        "old generation SFTP response polluted the new generation"
    );
    assert!(!u.visible("/home/dev/src"));
    let snap = server.snapshot();
    assert_eq!(snap.auth_successes, 2);
    assert_eq!(snap.shell_requests, 2);
    assert_eq!(
        snap.sftp_subsystem_requests, 2,
        "one SFTP session per authenticated connection"
    );

    match previous {
        Some(v) => std::env::set_var("TERMPIER_DISABLE_KEYRING", v),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}

#[test]
fn sftp_max_sessions_error_is_shown_in_panel_and_original_terminal_survives() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::remove_var("TERMPIER_DISABLE_KEYRING");
    let config = ServerConfig {
        max_sessions: 1,
        ..Default::default()
    };
    let server = TestSshServer::start(config);
    let mut u = Ui::new();
    add_local_host(&mut u, &server, "b04-max");
    login_host(&mut u, &server, "test-secret");
    open_sftp_browser(&mut u);
    u.pump(8, |ui| ui.has("MaxSessions") && ui.has("原终端未受影响"));
    assert!(u.has("administratively prohibited"));
    assert!(u.has("SFTP"), "error stays in the SFTP panel");
    assert!(u.visible("终端 1"));
    // Original terminal still receives input after the rejected SFTP open.
    u.click(pos2(720.0, 450.0), Btn::Primary);
    u.text("pwd");
    u.key(Key::Enter, Mods::default());
    u.pump_server(6, || {
        server
            .snapshot()
            .raw_inputs
            .get(&0)
            .is_some_and(|b| String::from_utf8_lossy(b).contains("pwd"))
    });
    // No automatic retry occurs while the error panel remains open.
    std::thread::sleep(Duration::from_millis(180));
    for _ in 0..8 {
        u.tick(vec![]);
    }
    let snap = server.snapshot();
    assert_eq!(snap.auth_successes, 1, "never asks for a second login");
    assert_eq!(snap.shell_requests, 1);
    assert_eq!(snap.channel_opens, 1, "only the original terminal channel");
    assert_eq!(
        snap.channel_rejections, 1,
        "one rejected SFTP open, no retry loop"
    );
    assert_eq!(snap.sftp_subsystem_requests, 0);
    assert!(u.has("MaxSessions"));
    match previous {
        Some(v) => std::env::set_var("TERMPIER_DISABLE_KEYRING", v),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}

#[test]
fn sftp_hidden_filter_clears_invisible_selection_via_toolbar_menu_and_settings() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::remove_var("TERMPIER_DISABLE_KEYRING");
    let server = TestSshServer::start(ServerConfig::default());
    let mut u = Ui::new();
    add_local_host(&mut u, &server, "b04-hidden-sel");
    login_host(&mut u, &server, "test-secret");
    open_sftp_browser(&mut u);
    u.pump(8, |ui| ui.has("/home/dev") && ui.visible("readme.txt"));

    // 1) Toolbar toggle: select .hidden, hide it, then More must target the
    // current directory blank instead of the invisible row.
    u.left("显示隐藏文件");
    u.pump(3, |ui| ui.visible(".hidden"));
    u.left(".hidden");
    u.settle();
    u.left("隐藏点文件");
    u.pump(3, |ui| !ui.visible(".hidden"));
    u.left("更多");
    u.pump(3, |ui| ui.visible("刷新文件列表"));
    assert!(
        !u.has("打开 / 预览文件"),
        "hidden selection survived toolbar filter"
    );
    assert!(!u.has("SFTP 条目 · .hidden"));
    assert!(u.visible("新建目录…"));
    u.key(Key::Escape, Mods::default());
    u.settle();

    // 2) Menu toggle: select .hidden again, right-click the blank area and
    // hide via the menu action; the selection must be cleared there too.
    u.left("显示隐藏文件");
    u.pump(3, |ui| ui.visible(".hidden"));
    u.left(".hidden");
    u.settle();
    u.click(Pos2::new(90.0, u.h - 95.0), Btn::Secondary);
    u.pump(3, |ui| {
        ui.visible("隐藏点文件") && ui.visible("刷新文件列表")
    });
    u.left("隐藏点文件");
    u.pump(3, |ui| !ui.visible(".hidden"));
    u.left("更多");
    u.pump(3, |ui| ui.visible("刷新文件列表"));
    assert!(
        !u.has("打开 / 预览文件"),
        "hidden selection survived menu filter"
    );
    assert!(!u.has("SFTP 条目 · .hidden"));
    u.key(Key::Escape, Mods::default());
    u.settle();

    // 3) Global Settings checkbox: select .hidden, turn the setting off in
    // the Settings modal, then More must again fall back to the directory.
    u.left("显示隐藏文件");
    u.pump(3, |ui| ui.visible(".hidden"));
    u.left(".hidden");
    u.settle();
    u.left("设置");
    // H5 settings shows one category at a time; open the SSH/files page that
    // owns the real hidden-files checkbox before interacting with it.
    u.left("SSH 与文件");
    u.pump(4, |ui| ui.has("显示隐藏文件（点文件）"));
    // H5 setting rows use a 34x18 capsule switch; click its recorded rect.
    u.left_rect("显示隐藏文件（点文件）");
    u.settle();
    // The checkbox label stays visible after toggling; M1-06 requires explicit save.
    u.left("保存");
    u.pump(4, |ui| !ui.has("显示隐藏文件（点文件）"));
    assert!(!u.visible(".hidden"));
    u.left("更多");
    u.pump(3, |ui| ui.visible("刷新文件列表"));
    assert!(
        !u.has("打开 / 预览文件"),
        "hidden selection survived global settings filter"
    );
    assert!(!u.has("SFTP 条目 · .hidden"));
    u.key(Key::Escape, Mods::default());
    u.settle();

    match previous {
        Some(v) => std::env::set_var("TERMPIER_DISABLE_KEYRING", v),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}

#[test]
fn sftp_blank_right_click_covers_entire_panel_for_nonempty_and_empty_directories() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::remove_var("TERMPIER_DISABLE_KEYRING");
    let mut fs = SftpTestFs::with_home("/home/dev");
    fs.dir(
        "/home/dev",
        vec![
            SftpFixture::dir("empty", 0o755),
            SftpFixture::file("only.txt", 4, 0o644),
        ],
    );
    fs.dir("/home/dev/empty", vec![]);
    let server = TestSshServer::start(ServerConfig {
        sftp_fs: std::sync::Arc::new(fs),
        ..Default::default()
    });
    let mut u = Ui::new();
    add_local_host(&mut u, &server, "b04-blank");
    login_host(&mut u, &server, "test-secret");
    open_sftp_browser(&mut u);
    u.pump(8, |ui| ui.has("/home/dev") && ui.visible("only.txt"));

    // Right-click far below the last row (the old implementation stopped at
    // a 70px blank tail and ignored this point).
    let far = Pos2::new(90.0, u.h - 95.0);
    assert!(far.y > u.find("only.txt").y + 100.0);
    u.click(far, Btn::Secondary);
    u.pump(3, |ui| {
        ui.visible("刷新文件列表") && ui.visible("新建目录…")
    });
    assert!(!u.has("打开 / 预览文件"));
    assert!(!u.has("下载…"));
    u.key(Key::Escape, Mods::default());
    u.settle();

    // Near the last row (inside the old 70px tail) still opens directory blank.
    let near = Pos2::new(90.0, u.find("only.txt").y + 55.0);
    u.click(near, Btn::Secondary);
    u.pump(3, |ui| {
        ui.visible("刷新文件列表") && ui.visible("新建目录…")
    });
    u.key(Key::Escape, Mods::default());
    u.settle();

    // Empty directory: the remaining visible panel is still right-clickable.
    u.left("empty");
    u.pump(8, |ui| ui.has("/home/dev/empty") && ui.has("空目录"));
    u.click(far, Btn::Secondary);
    u.pump(3, |ui| {
        ui.visible("刷新文件列表") && ui.visible("新建目录…")
    });
    u.key(Key::Escape, Mods::default());
    u.settle();
    let empty_label = u.find("空目录");
    u.click(Pos2::new(90.0, empty_label.y + 55.0), Btn::Secondary);
    u.pump(3, |ui| {
        ui.visible("刷新文件列表") && ui.visible("新建目录…")
    });
    u.key(Key::Escape, Mods::default());
    u.settle();

    match previous {
        Some(v) => std::env::set_var("TERMPIER_DISABLE_KEYRING", v),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}
