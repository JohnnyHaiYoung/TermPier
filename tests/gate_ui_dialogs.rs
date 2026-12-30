//! GATE-UI-H5-PRE dialog gate: real egui rendering for the normal dialogs in
//! src/app/dialogs.rs. These tests drive the real TermPierApp and locate the
//! vector icon controls through widgets::recorded_rect (text shapes cannot see
//! an X icon).

use eframe::App;
use egui::{vec2, Context, Event, Id, Key, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use termpier::app::widgets::{recorded_rect, recorded_rects, ui_rects};
use termpier::app::TermPierApp;
use termpier::cli::{CliOptions, RunConfig};
use termpier::config::ConfigState;
use termpier::m1::errors::OperationState;
use termpier::model::{EnvTag, GroupKind, SshHostDraft};
use termpier::store::{Profile, Store};

struct Ui {
    ctx: Context,
    app: TermPierApp,
    frame: eframe::Frame,
    w: f32,
    h: f32,
    t: f64,
    labels: Vec<(String, Pos2)>,
    _dir: TempDir,
    db_path: PathBuf,
    profile: Profile,
}

impl Ui {
    fn from_run(run: RunConfig, dir: TempDir) -> Self {
        let db_path = run.db_path.clone();
        let profile = run.profile;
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
            _dir: dir,
            db_path,
            profile,
        };
        ui.settle();
        ui
    }

    fn normal_run(dir: &TempDir) -> RunConfig {
        RunConfig::from_options(&CliOptions {
            demo: false,
            data_dir: Some(dir.path().into()),
            ..Default::default()
        })
    }

    fn empty_normal() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let run = Self::normal_run(&dir);
        Self::from_run(run, dir)
    }

    /// Normal profile with real seeded groups (and optional hosts) so the
    /// catalog, group menu and confirmation dialog become reachable.
    fn seeded(groups: &[&str], hosts: &[&str]) -> (Self, Vec<String>, Vec<String>) {
        let dir = tempfile::tempdir().unwrap();
        let run = Self::normal_run(&dir);
        let (group_ids, host_ids) = {
            let mut store = Store::open(&run.db_path, Profile::Normal).unwrap();
            let mut config = ConfigState::default();
            let mut group_ids = Vec::new();
            for name in groups {
                let group = config.add_group(GroupKind::Ssh, name, None).unwrap();
                group_ids.push(group.id);
            }
            let mut host_ids = Vec::new();
            for name in hosts {
                let host = config
                    .add_ssh_host(SshHostDraft {
                        name: (*name).to_string(),
                        address: "10.20.30.40".into(),
                        port: 22,
                        username: "dev".into(),
                        env: EnvTag::Test,
                        group_id: None,
                    })
                    .unwrap();
                host_ids.push(host.id);
            }
            store.save_config(&config).unwrap();
            (group_ids, host_ids)
        };
        (Self::from_run(run, dir), group_ids, host_ids)
    }

    fn demo_workspace() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let run = RunConfig::from_options(&CliOptions {
            demo: true,
            data_dir: Some(dir.path().into()),
            ..Default::default()
        });
        Self::from_run(run, dir)
    }

    fn db(&self) -> Store {
        Store::open(&self.db_path, self.profile).unwrap()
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
        for _ in 0..12 {
            self.tick(vec![]);
        }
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

    fn left(&mut self, pos: Pos2) {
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

    fn keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = ui_rects(&self.ctx).into_iter().map(|r| r.key).collect();
        keys.sort();
        keys.dedup();
        keys
    }

    fn rect(&self, key: &str) -> Rect {
        recorded_rect(&self.ctx, key).unwrap_or_else(|| {
            let keys = self.keys();
            panic!(
                "missing recorded rect {key}; recorded keys: {keys:?}; labels tail: {:?}",
                self.labels.iter().rev().take(30).collect::<Vec<_>>()
            );
        })
    }

    fn rects(&self, key: &str) -> Vec<Rect> {
        recorded_rects(&self.ctx, key)
    }

    fn click_rect(&mut self, key: &str) {
        let pos = self.rect(key).center();
        self.left(pos);
    }

    fn find(&self, text: &str) -> Pos2 {
        self.labels
            .iter()
            .rev()
            .find(|(label, _)| label == text)
            .unwrap_or_else(|| {
                panic!(
                    "missing visible text {text}; labels tail: {:?}",
                    self.labels.iter().rev().take(30).collect::<Vec<_>>()
                )
            })
            .1
    }

    fn click_text(&mut self, text: &str) {
        let pos = self.find(text);
        self.left(pos);
    }

    fn visible(&self, text: &str) -> bool {
        self.labels.iter().any(|(label, _)| label == text)
    }

    fn has(&self, text: &str) -> bool {
        self.labels.iter().any(|(label, _)| label.contains(text))
    }

    fn exact_count(&self, text: &str) -> usize {
        self.labels
            .iter()
            .filter(|(label, _)| label == text)
            .count()
    }

    fn focused(&self) -> Option<Id> {
        self.ctx.memory(|memory| memory.focused())
    }

    fn pump(&mut self, mut predicate: impl FnMut(&Ui) -> bool) {
        let started = Instant::now();
        loop {
            self.tick(vec![]);
            if predicate(self) {
                return;
            }
            if started.elapsed() > Duration::from_secs(8) {
                panic!(
                    "UI did not reach expected state; labels tail: {:?}",
                    self.labels.iter().rev().take(30).collect::<Vec<_>>()
                );
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

fn assert_close_icon(u: &Ui, label: &str) {
    let rect = u.rect("关闭");
    assert_eq!(
        (rect.width(), rect.height()),
        (32.0, 32.0),
        "{label}: the dialog header X must be the standard 32x32 icon; got {rect:?}"
    );
    assert!(
        recorded_rects(&u.ctx, "关闭").iter().any(|r| *r == rect),
        "{label}: recorded_rect must expose the close icon for geometry-based tests"
    );
}

fn assert_footer_order(u: &Ui, cancel_label: &str, confirm_label: &str) {
    let cancel = u.rect(cancel_label);
    let confirm = u.rect(confirm_label);
    assert!(
        (cancel.height() - 32.0).abs() <= 0.51,
        "cancel button height {:?}",
        cancel
    );
    assert!(
        (confirm.height() - 32.0).abs() <= 0.51,
        "confirm button height {:?}",
        confirm
    );
    assert!(
        cancel.right() < confirm.left(),
        "cancel must be left of confirm: {cancel:?} {confirm:?}"
    );
    assert!(
        (cancel.center().y - confirm.center().y).abs() <= 0.75,
        "cancel and confirm must share one footer row: {cancel:?} {confirm:?}"
    );
}

#[test]
fn host_add_dialog_has_single_h5_title_x_and_cancel_close_semantics() {
    let mut u = Ui::empty_normal();
    assert_eq!(u.db().load_config().unwrap().ssh_hosts.len(), 0);
    assert!(recorded_rect(&u.ctx, "新建 SSH 连接").is_some());

    u.click_rect("新建 SSH 连接");
    u.pump(|ui| ui.visible("添加 SSH 主机"));

    // One H5 title only; the old multi-line dialog_header subtitle is gone.
    assert_eq!(u.exact_count("添加 SSH 主机"), 1);
    assert!(!u.has("只保存非敏感连接信息"));
    assert!(!u.has("保存不会连接或测试"));
    assert!(!u.has("认证偏好、备注、ProxyJump"));
    assert!(
        u.has("仅保存非敏感连接信息，不会连接或测试。"),
        "the necessary hint must remain as one short body line"
    );
    assert_close_icon(&u, "host add");
    let title_y = u.find("添加 SSH 主机").y;
    let close = u.rect("关闭");
    assert!(
        (title_y - close.center().y).abs() <= 0.75,
        "title and X must share the title-bar center: {title_y} vs {:?}",
        close.center()
    );
    assert!(u.visible("取消"));
    assert!(u.visible("保存主机"));
    assert_footer_order(&u, "取消", "保存主机");

    // Cancel: closes without writing and keeps the catalog entry available.
    let cancel = u.rect("取消");
    u.left(cancel.center());
    u.pump(|ui| !ui.visible("添加 SSH 主机"));
    assert!(recorded_rect(&u.ctx, "新建 SSH 连接").is_some());
    assert_eq!(u.db().load_config().unwrap().ssh_hosts.len(), 0);
    assert!(u.app.pending_confirmation_binding().is_none());

    // Standard X icon: same close path, no write.
    u.click_rect("新建 SSH 连接");
    u.pump(|ui| ui.visible("添加 SSH 主机"));
    u.click_rect("关闭");
    u.pump(|ui| !ui.visible("添加 SSH 主机"));
    assert!(recorded_rect(&u.ctx, "新建 SSH 连接").is_some());
    assert_eq!(u.db().load_config().unwrap().ssh_hosts.len(), 0);

    // Esc remains the standard cancel path.
    u.click_rect("新建 SSH 连接");
    u.pump(|ui| ui.visible("添加 SSH 主机"));
    u.key(Key::Escape, Mods::default());
    u.pump(|ui| !ui.visible("添加 SSH 主机"));
    assert_eq!(u.db().load_config().unwrap().ssh_hosts.len(), 0);
}

#[test]
fn host_edit_dialog_uses_h5_title_bar_and_keeps_existing_host() {
    let (mut u, _groups, hosts) = Ui::seeded(&[], &["gate-edit-host"]);
    let host_id = hosts[0].clone();
    u.click_rect(&format!("ssh.host.edit:{host_id}"));
    u.pump(|ui| ui.visible("编辑 SSH 主机"));

    assert_eq!(u.exact_count("编辑 SSH 主机"), 1);
    assert!(!u.visible("添加 SSH 主机"));
    assert!(!u.has("只保存非敏感连接信息"));
    assert!(u.visible("保存修改"));
    assert!(u.visible("取消"));
    assert_close_icon(&u, "host edit");
    assert_footer_order(&u, "取消", "保存修改");

    u.click_rect("关闭");
    u.pump(|ui| !ui.visible("编辑 SSH 主机"));
    let config = u.db().load_config().unwrap();
    assert_eq!(config.ssh_hosts.len(), 1);
    assert_eq!(config.ssh_hosts[0].id, host_id);
}

#[test]
fn delete_group_dialog_has_single_title_x_danger_footer_and_gate_focus_semantics() {
    let (mut u, groups, _hosts) = Ui::seeded(&["GateAlpha"], &[]);
    let group_id = groups[0].clone();
    let expected_focus = Id::new(("tp_ssh_group_more", "sidebar", group_id.as_str()));
    let open_confirm = |u: &mut Ui| {
        u.click_rect(&format!("ssh.group.more:{group_id}"));
        u.pump(|ui| ui.has("删除分组…"));
        u.click_text("删除分组…");
        u.pump(|ui| ui.visible("取消"));
    };

    open_confirm(&mut u);
    // The confirm body has the target/impact lines and only one title bar.
    assert!(u.has("目标：SSH 分组「GateAlpha」"));
    assert!(u.has("请核对目标与影响范围；取消不会修改任何数据。"));
    assert_close_icon(&u, "delete confirm");
    // Title (topmost occurrence) and danger button share the footer row order.
    assert_footer_order(&u, "取消", "删除分组");
    let close = u.rect("关闭");
    let top_title_y = u
        .labels
        .iter()
        .filter(|(text, _)| text == "删除分组")
        .map(|(_, pos)| pos.y)
        .fold(f32::INFINITY, f32::min);
    assert!(
        (top_title_y - close.center().y).abs() <= 0.75,
        "single title must sit in the 59px title bar, not be duplicated in the body"
    );
    assert_eq!(
        u.exact_count("删除分组"),
        2,
        "one title plus one footer danger button; body must not repeat the title"
    );

    let binding = u
        .app
        .pending_confirmation_binding()
        .expect("delete confirmation binding");
    assert_eq!(u.app.active_confirmation_count(), 1);
    assert_eq!(u.app.dialog_focus_return(), Some(expected_focus));

    // X on the title bar is the cancel path: token revoked, no write, focus restored.
    u.click_rect("关闭");
    u.pump(|ui| !ui.visible("取消"));
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert!(u.app.pending_confirmation_binding().is_none());
    assert_eq!(u.app.submission_state_for(&binding), None);
    assert!(u
        .db()
        .load_config()
        .unwrap()
        .groups
        .iter()
        .any(|group| group.id == group_id));
    assert_eq!(
        u.focused(),
        Some(expected_focus),
        "title-bar X must restore focus to the captured group opener"
    );

    // Cancel box: same gate/token/focus guarantees.
    open_confirm(&mut u);
    let cancel = u.rect("取消");
    u.left(cancel.center());
    u.pump(|ui| !ui.visible("取消"));
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert_eq!(u.app.submission_state_for(&binding), None);
    assert!(u
        .db()
        .load_config()
        .unwrap()
        .groups
        .iter()
        .any(|group| group.id == group_id));
    assert_eq!(u.focused(), Some(expected_focus));

    // Esc remains equivalent and writes nothing.
    open_confirm(&mut u);
    u.key(Key::Escape, Mods::default());
    u.pump(|ui| !ui.visible("取消"));
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert!(u
        .db()
        .load_config()
        .unwrap()
        .groups
        .iter()
        .any(|group| group.id == group_id));
    assert_eq!(u.focused(), Some(expected_focus));

    // Danger submit still executes the real delete exactly once and clears the token.
    open_confirm(&mut u);
    let binding = u.app.pending_confirmation_binding().expect("binding again");
    let confirm = u.rect("删除分组");
    u.left(confirm.center());
    u.pump(|ui| !ui.visible("删除分组"));
    let config = u.db().load_config().unwrap();
    assert!(!config.groups.iter().any(|group| group.id == group_id));
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert!(u.app.pending_confirmation_binding().is_none());
    assert_eq!(
        u.app.submission_state_for(&binding),
        Some(OperationState::Succeeded)
    );
}

#[test]
fn group_and_move_dialogs_render_h5_title_bar_and_close_x() {
    let (mut u, groups, _hosts) = Ui::seeded(&["GateAlpha", "GateBeta"], &[]);
    let group_id = groups[0].clone();

    // New group dialog: one title, padded body, shared footer with Cancel/Create.
    u.click_rect("新建分组");
    u.pump(|ui| ui.visible("创建分组"));
    assert_eq!(u.exact_count("新建分组"), 1);
    assert!(u.visible("分组名称"));
    assert!(u.visible("取消"));
    assert!(u.visible("创建分组"));
    assert!(!u.has("SSH 分组与数据库分组互不影响"));
    assert!(u.has("同一级下不能重名；分组仅用于组织配置。"));
    assert_close_icon(&u, "new group");
    assert_footer_order(&u, "取消", "创建分组");
    u.click_rect("关闭");
    u.pump(|ui| !ui.visible("创建分组"));
    assert_eq!(u.db().load_config().unwrap().groups.len(), 2);

    // Move group dialog via the real per-group manage button and menu.
    u.click_rect(&format!("ssh.group.more:{group_id}"));
    u.pump(|ui| ui.has("移至分组…"));
    u.click_text("移至分组…");
    u.pump(|ui| ui.visible("目标分组"));
    assert_eq!(u.exact_count("移动分组"), 1);
    assert!(u.has("对象：SSH 分组「GateAlpha」"));
    assert!(u.visible("取消"));
    assert!(u.visible("移动"));
    assert!(!u.has("移动只改变归属，不改变连接身份、环境标记或后台工作区。"));
    assert!(u.has("不能移动到自身或子分组下。"));
    assert_close_icon(&u, "move group");
    assert_footer_order(&u, "取消", "移动");
    u.click_rect("关闭");
    u.pump(|ui| !ui.visible("目标分组"));
    assert_eq!(u.db().load_config().unwrap().groups.len(), 2);
}

#[test]
fn rename_terminal_and_preview_dialogs_render_h5_title_and_close_x() {
    let mut u = Ui::demo_workspace();

    // Rename tab dialog via the real tab context menu (demo workspace has "终端 1").
    let tab = u.find("终端 1");
    u.right(tab);
    u.pump(|ui| ui.has("重命名页签…"));
    u.click_text("重命名页签…");
    u.pump(|ui| ui.visible("页签名称"));
    assert_eq!(u.exact_count("重命名页签"), 1);
    assert!(u.visible("取消"));
    assert!(u.visible("重命名"));
    assert!(!u.has("名称只属于此终端页签"));
    assert!(u.has("仅影响本次运行中的页签名称。"));
    assert_close_icon(&u, "rename tab");
    assert_footer_order(&u, "取消", "重命名");
    u.click_rect("关闭");
    u.pump(|ui| !ui.visible("页签名称"));

    // Read-only preview dialog via the real demo file context menu.
    let readme = u.find("README.md");
    u.right(readme);
    u.pump(|ui| ui.visible("只读预览（演示）"));
    u.click_text("只读预览（演示）");
    u.pump(|ui| ui.visible("只读预览（演示文件）"));
    assert_eq!(u.exact_count("只读预览（演示文件）"), 1);
    assert!(!u.has("来自演示虚拟文件系统"));
    assert!(u.has("演示虚拟文件，不会读取或修改真实文件。"));
    assert!(u.visible("只读 · 不会写入或上传"));
    // A read-only preview has exactly one footer action (关闭) plus the header X;
    // no duplicate Cancel next to Close.
    let closes = u.rects("关闭");
    let close_icons: Vec<Rect> = closes
        .iter()
        .copied()
        .filter(|rect| (rect.width(), rect.height()) == (32.0, 32.0))
        .collect();
    assert_eq!(
        close_icons.len(),
        1,
        "preview header must have one 32x32 X: {closes:?}"
    );
    let close_button = closes
        .iter()
        .copied()
        .find(|rect| rect.width() > 32.0 && rect.height() <= 32.5)
        .expect("preview footer primary 关闭 button must be recorded");
    assert!(
        (close_button.right() - close_icons[0].right()).abs() <= 0.75,
        "footer primary and header X share the 20px right padding: {close_button:?} {:?}",
        close_icons[0]
    );
    assert!(
        close_button.center().y > close_icons[0].center().y + 80.0,
        "the footer action must sit at the bottom, not in the title bar"
    );
    assert!(
        !u.visible("取消"),
        "read-only preview must not add a duplicate Cancel action"
    );
    // Header X closes the preview.
    u.left(close_icons[0].center());
    u.pump(|ui| !ui.visible("只读预览（演示文件）"));
    assert!(!u.visible("只读 · 不会写入或上传"));
}
