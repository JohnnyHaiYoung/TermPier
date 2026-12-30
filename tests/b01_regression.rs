//! Developer regression tests for the R01–R09 repair round (Codex B01 review).
//! These exercise the real eframe update path with egui input events, plus the
//! persistent store, without touching the developer-only selftest hooks.

use eframe::App;
use egui::{pos2, vec2, Context, Event, Key, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
use tempfile::TempDir;
use termpier::app::widgets::{recorded_rect, recorded_rects, ui_rects};
use termpier::{
    app::TermPierApp,
    cli::{CliOptions, RunConfig},
    model::{EnvTag, GroupKind, SshHostDraft},
    store::Store,
};

struct Ui {
    ctx: Context,
    app: TermPierApp,
    frame: eframe::Frame,
    run: RunConfig,
    w: f32,
    h: f32,
    t: f64,
    labels: Vec<(String, Pos2)>,
    _dir: TempDir,
}

impl Ui {
    fn new(demo: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let run = RunConfig::from_options(&CliOptions {
            demo,
            data_dir: Some(dir.path().into()),
            ..Default::default()
        });
        let ctx = Context::default();
        let app = TermPierApp::new(
            &eframe::CreationContext::_new_kittest(ctx.clone()),
            run.clone(),
        )
        .unwrap();
        let mut s = Self {
            ctx,
            app,
            frame: eframe::Frame::_new_kittest(),
            run,
            w: 1440.,
            h: 900.,
            t: 1.,
            labels: vec![],
            _dir: dir,
        };
        s.settle();
        s
    }
    fn restart(&mut self) {
        self.ctx = Context::default();
        self.app = TermPierApp::new(
            &eframe::CreationContext::_new_kittest(self.ctx.clone()),
            self.run.clone(),
        )
        .unwrap();
        self.frame = eframe::Frame::_new_kittest();
        self.settle();
    }
    fn db(&self) -> Store {
        Store::open(&self.run.db_path, self.run.profile).unwrap()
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
    fn find(&self, label: &str) -> Pos2 {
        self.labels
            .iter()
            .rev()
            .find(|(text, _)| text == label)
            .unwrap_or_else(|| {
                panic!(
                    "missing label {label}; visible tail: {:?}",
                    self.labels.iter().rev().take(12).collect::<Vec<_>>()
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
    fn count_containing(&self, text: &str) -> usize {
        self.labels
            .iter()
            .filter(|(label, _)| label.contains(text))
            .count()
    }
    fn mouse(&mut self, pos: Pos2, button: Btn, pressed: bool) {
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
    fn click(&mut self, pos: Pos2, button: Btn) {
        self.tick(vec![Event::PointerMoved(pos)]);
        self.mouse(pos, button, true);
        self.mouse(pos, button, false);
        self.settle();
    }
    fn left(&mut self, name: &str) {
        let pos = self.find(name);
        self.click(pos, Btn::Primary);
    }

    /// Locate H5 icon/standard controls by their real `record_rect` entry.
    fn rect(&self, key: &str) -> Rect {
        recorded_rect(&self.ctx, key).unwrap_or_else(|| {
            let mut keys: Vec<String> = ui_rects(&self.ctx)
                .into_iter()
                .map(|entry| entry.key)
                .collect();
            keys.sort();
            keys.dedup();
            panic!("missing recorded rect {key}; recorded keys: {keys:?}")
        })
    }

    fn click_recorded(&mut self, key: &str) {
        let pos = self.rect(key).center();
        self.click(pos, Btn::Primary);
    }

    /// The foreground modal footer renders after the background; use its last
    /// record to preserve the old reverse text-find (topmost button) click.
    fn click_recorded_last(&mut self, key: &str) {
        let pos = recorded_rects(&self.ctx, key)
            .last()
            .unwrap_or_else(|| panic!("missing recorded rect {key}"))
            .center();
        self.click(pos, Btn::Primary);
    }

    /// The H5 host row exposes an icon-only 编辑 button with a per-row record.
    fn click_host_edit(&mut self) {
        let pos = ui_rects(&self.ctx)
            .into_iter()
            .filter(|entry| entry.key.starts_with("ssh.host.edit:"))
            .next_back()
            .unwrap_or_else(|| {
                panic!(
                    "missing ssh.host.edit record; recorded keys: {:?}",
                    ui_rects(&self.ctx)
                        .into_iter()
                        .map(|entry| entry.key)
                        .collect::<Vec<_>>()
                )
            })
            .rect
            .center();
        self.click(pos, Btn::Primary);
    }
    fn right(&mut self, pos: Pos2) {
        self.click(pos, Btn::Secondary);
    }
    fn dbl(&mut self, pos: Pos2) {
        for _ in 0..2 {
            self.tick(vec![Event::PointerMoved(pos)]);
            self.mouse(pos, Btn::Primary, true);
            self.mouse(pos, Btn::Primary, false);
        }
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
    fn text(&mut self, text: &str) {
        self.tick(vec![Event::Text(text.into())]);
        self.settle();
    }
    fn esc(&mut self) {
        self.key(Key::Escape, Mods::default());
    }
    fn create_group(&mut self, name: &str) {
        self.click_recorded("新建分组");
        self.text(name);
        self.click_recorded("创建分组");
    }
    fn add_host(&mut self, name: &str, address: &str) {
        self.click_recorded("新建 SSH 连接");
        self.text(name);
        self.left("例如：192.0.2.10 或 api.internal");
        self.text(address);
        self.left("例如：dev");
        self.text("dev");
        self.click_recorded("保存主机");
    }
}

fn find_tab_menu_button(ui: &Ui) -> Pos2 {
    if let Some(rect) = recorded_rect(&ui.ctx, "terminal.tabs.menu") {
        return rect.center();
    }
    ui.labels
        .iter()
        .find(|(text, pos)| text == "页签" && pos.x > 256.0 && pos.x < 1160.0)
        .unwrap_or_else(|| {
            panic!(
                "missing terminal tab menu button; visible tail: {:?}",
                ui.labels.iter().rev().take(30).collect::<Vec<_>>()
            )
        })
        .1
}

fn find_terminal_more_button(ui: &Ui) -> Pos2 {
    if let Some(entry) = ui_rects(&ui.ctx)
        .into_iter()
        .filter(|entry| entry.key == "更多操作")
        .find(|entry| entry.rect.center().x > 300.0 && entry.rect.center().x < 1100.0)
    {
        return entry.rect.center();
    }
    ui.labels
        .iter()
        .find(|(text, pos)| text == "⋯" && pos.x > 300.0 && pos.x < 1100.0)
        .unwrap_or_else(|| {
            panic!(
                "missing terminal ⋯ button; visible tail: {:?}",
                ui.labels.iter().rev().take(30).collect::<Vec<_>>()
            )
        })
        .1
}

fn ctrl_command() -> Mods {
    Mods {
        ctrl: true,
        command: true,
        ..Mods::default()
    }
}

fn second_instance(u: &Ui) -> Ui {
    let mut other = Ui::new(false);
    other.run = u.run.clone();
    other.restart();
    other
}

fn replace_text(u: &mut Ui, text: &str) {
    u.key(Key::A, ctrl_command());
    u.text(text);
}

fn shared_read_hosts(u: &Ui) -> rusqlite::Connection {
    let db = rusqlite::Connection::open(&u.run.db_path).unwrap();
    let mode: String = db
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    db.execute_batch("BEGIN DEFERRED;").unwrap();
    let n: i64 = db
        .query_row("SELECT count(*) FROM ssh_hosts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 1, "fixture must have one peer host; journal={mode}");
    db
}

fn expect_busy_write_and_release_reader(u: &mut Ui, action: &str, reader: rusqlite::Connection) {
    let started = std::time::Instant::now();
    u.click_recorded_last(action);
    let busy = u.has("database is locked") || u.has("database is busy");
    println!(
        "action={action} elapsed_ms={} busy={} dialog_open={}",
        started.elapsed().as_millis(),
        busy,
        u.visible("取消")
    );
    reader.execute_batch("ROLLBACK").unwrap();
    drop(reader);
    assert!(
        busy && u.visible("取消"),
        "the fixture must observe a failed save and keep the dialog open"
    );
    assert_eq!(
        u.db().load_config().unwrap().ssh_hosts.len(),
        1,
        "the peer host must still exist after the failed save"
    );
}

fn ctrl_shift() -> Mods {
    Mods {
        ctrl: true,
        command: true,
        shift: true,
        ..Mods::default()
    }
}

#[test]
fn r01_multi_instance_merges_unrelated_and_keeps_draft_on_same_row_conflict() {
    let mut a = Ui::new(false);
    a.create_group("QA-A");
    let mut b = Ui::new(false);
    b.run = a.run.clone();
    b.restart();
    // M1-01：数据库入口已退出 1.0 产品界面；多实例合并继续用保留的 SSH 分组入口验证。
    b.create_group("QA-B");
    let names = |u: &Ui| {
        u.db()
            .load_config()
            .unwrap()
            .groups
            .iter()
            .map(|g| g.name.clone())
            .collect::<Vec<_>>()
    };
    let ns = names(&a);
    assert!(
        ns.contains(&"QA-A".to_string()) && ns.contains(&"QA-B".to_string()),
        "{ns:?}"
    );
    // A's in-memory snapshot predates QA-B; retry must rebase onto the fresh DB.
    a.create_group("QA-C");
    let ns = names(&a);
    for wanted in ["QA-A", "QA-B", "QA-C"] {
        assert!(ns.contains(&wanted.to_string()), "{wanted} lost: {ns:?}");
    }
    // B's snapshot predates QA-C; another conflict-free rebase must keep both additions.
    b.create_group("QA-D");
    let ns = names(&a);
    for wanted in ["QA-A", "QA-B", "QA-C", "QA-D"] {
        assert!(ns.contains(&wanted.to_string()), "{wanted} lost: {ns:?}");
    }
    a.restart();
    b.restart();
    // Both instances open the same row. B commits first; A's stale draft must not overwrite it.
    a.right(a.find("QA-A"));
    a.left("重命名分组…");
    a.key(
        Key::A,
        Mods {
            ctrl: true,
            command: true,
            ..Mods::default()
        },
    );
    a.text("QA-A-edited");
    b.right(b.find("QA-A"));
    b.left("重命名分组…");
    b.key(
        Key::A,
        Mods {
            ctrl: true,
            command: true,
            ..Mods::default()
        },
    );
    b.text("QA-A-from-B");
    b.click_recorded_last("保存名称");
    let ns = names(&a);
    assert!(
        ns.contains(&"QA-A-from-B".to_string()),
        "B save missing: {ns:?}"
    );
    assert!(!ns.contains(&"QA-A-edited".to_string()));
    a.click_recorded_last("保存名称");
    assert!(
        a.has("保存名称"),
        "A dialog closed after conflict: draft lost"
    );
    assert!(
        a.has("QA-A-edited"),
        "A draft was not preserved: {:?}",
        a.labels
            .iter()
            .filter(|(s, _)| s.contains("QA-A"))
            .collect::<Vec<_>>()
    );
    assert!(a.has("另一个实例"), "conflict must be explicit");
    let ns = names(&a);
    assert!(
        ns.contains(&"QA-A-from-B".to_string()) && !ns.contains(&"QA-A-edited".to_string()),
        "{ns:?}"
    );
    a.click_recorded_last("取消");
    assert!(a.has("QA-A-from-B") && !a.has("QA-A-edited"));
    assert!(names(&a).contains(&"QA-A-from-B".to_string()));
}

#[test]
fn r01a_repeated_save_of_stale_unchanged_form_never_rolls_back() {
    let group_name = |u: &Ui| u.db().load_config().unwrap().groups[0].name.clone();
    let mut a = Ui::new(false);
    a.create_group("QA-old");
    let mut b = Ui::new(false);
    b.run = a.run.clone();
    b.restart();
    a.right(a.find("QA-old"));
    a.left("重命名分组…");
    b.right(b.find("QA-old"));
    b.left("重命名分组…");
    b.key(
        Key::A,
        Mods {
            ctrl: true,
            command: true,
            ..Mods::default()
        },
    );
    b.text("QA-new");
    b.click_recorded_last("保存名称");
    assert_eq!(group_name(&a), "QA-new");
    // The stale unchanged form is submitted three times; none may roll back B.
    for attempt in 0..3 {
        a.click_recorded_last("保存名称");
        assert_eq!(group_name(&a), "QA-new", "attempt {attempt} rolled back");
        assert!(a.has("另一个实例"), "attempt {attempt} must warn");
        assert!(
            a.has("保存名称"),
            "dialog/draft must stay open on attempt {attempt}"
        );
        assert!(
            a.has("QA-old"),
            "stale draft was not preserved on attempt {attempt}"
        );
    }
    a.click_recorded_last("取消");
    assert!(a.has("QA-new"));
    assert_eq!(group_name(&a), "QA-new");
}

#[test]
fn r01a_stale_edit_conflict_preserves_unrelated_new_object() {
    let mut a = Ui::new(false);
    a.add_host("QA-h1", "qa.invalid");
    let mut b = Ui::new(false);
    b.run = a.run.clone();
    b.restart();
    // A opens the edit dialog against the original host row.
    a.click_host_edit();
    assert!(a.has("编辑 SSH 主机"));
    // B changes the host and also adds an unrelated group.
    b.click_host_edit();
    b.left("qa.invalid");
    b.key(
        Key::A,
        Mods {
            ctrl: true,
            command: true,
            ..Mods::default()
        },
    );
    b.text("new.invalid");
    b.click_recorded_last("保存修改");
    b.create_group("QA-unrelated");
    let after_b = b.db().load_config().unwrap();
    assert_eq!(after_b.ssh_hosts[0].address, "new.invalid");
    assert!(after_b.groups.iter().any(|g| g.name == "QA-unrelated"));
    // A had also changed its draft before saving; both the conflict and the
    // unrelated group must be handled without overwriting B's address.
    a.left("qa.invalid");
    a.key(
        Key::A,
        Mods {
            ctrl: true,
            command: true,
            ..Mods::default()
        },
    );
    a.text("local.invalid");
    for _ in 0..2 {
        a.click_recorded_last("保存修改");
        assert!(a.has("另一个实例") && a.has("local.invalid"));
        let c = a.db().load_config().unwrap();
        assert_eq!(c.ssh_hosts[0].address, "new.invalid");
        assert!(c.groups.iter().any(|g| g.name == "QA-unrelated"));
    }
}

#[test]
fn r01b_equal_count_member_swap_invalidates_old_delete_confirmation() {
    let mut u = Ui::new(false);
    u.create_group("QA-team");
    u.add_host("QA-h1", "h1.invalid");
    let (group_id, h1_id) = {
        let mut store = u.db();
        let mut config = store.load_config().unwrap();
        let gid = config.groups[0].id.clone();
        let hid = config.ssh_hosts[0].id.clone();
        config.move_ssh_host(&hid, Some(&gid)).unwrap();
        store.save_config(&config).unwrap();
        (gid, hid)
    };
    u.restart();
    let gp = u
        .labels
        .iter()
        .find(|(s, p)| s == "QA-team" && p.x < 320.)
        .unwrap()
        .1;
    u.right(gp);
    u.left("删除分组…");
    assert!(u.has("1 个 SSH 主机配置"));
    // Peer instance: one member out, another member in — count stays 1.
    let h2_id = {
        let mut peer = u.db();
        let mut config = peer.load_config().unwrap();
        config.move_ssh_host(&h1_id, None).unwrap();
        let h2 = config
            .add_ssh_host(SshHostDraft {
                name: "QA-h2".into(),
                address: "h2.invalid".into(),
                port: 22,
                username: "dev".into(),
                env: EnvTag::Unmarked,
                group_id: Some(group_id.clone()),
            })
            .unwrap();
        peer.save_config(&config).unwrap();
        h2.id
    };
    u.click_recorded_last("删除分组");
    assert!(
        u.visible("取消"),
        "stale confirmation must be rebuilt, not closed"
    );
    assert!(u.has("1 个 SSH 主机配置"));
    assert!(u.has("另一个实例"));
    let after = u.db().load_config().unwrap();
    assert!(after.groups.iter().any(|g| g.id == group_id));
    assert_eq!(
        after.host(&h1_id).unwrap().group_id.as_deref(),
        None,
        "H1 must stay ungrouped"
    );
    assert_eq!(
        after.host(&h2_id).unwrap().group_id.as_deref(),
        Some(group_id.as_str()),
        "H2 must stay in the group"
    );
    u.click_recorded_last("取消");
    let after_cancel = u.db().load_config().unwrap();
    assert_eq!(after_cancel.groups.len(), 1);
    assert_eq!(after_cancel.ssh_hosts.len(), 2);
}

#[test]
fn r01b_new_subgroup_invalidates_confirm_but_unrelated_change_can_rebase() {
    let mut u = Ui::new(false);
    u.create_group("QA-team");
    let group_id = u.db().load_config().unwrap().groups[0].id.clone();
    let gp = u
        .labels
        .iter()
        .find(|(s, p)| s == "QA-team" && p.x < 320.)
        .unwrap()
        .1;
    u.right(gp);
    u.left("删除分组…");
    assert!(u.has("0 个子组"));
    let child_id = {
        let mut peer = u.db();
        let mut config = peer.load_config().unwrap();
        let child = config
            .add_group(GroupKind::Ssh, "QA-child", Some(&group_id))
            .unwrap();
        peer.save_config(&config).unwrap();
        child.id
    };
    u.click_recorded_last("删除分组");
    assert!(u.visible("取消"));
    assert!(u.has("1 个子组、0 个 SSH 主机配置"));
    assert!(u.has("另一个实例"));
    let after = u.db().load_config().unwrap();
    assert_eq!(after.groups.len(), 2);
    assert_eq!(
        after.group(&child_id).unwrap().parent_id.as_deref(),
        Some(group_id.as_str())
    );
    u.click_recorded_last("取消");
    // Re-open a fresh confirmation; now the peer only adds an unrelated group.
    u.right(u.find("QA-team"));
    u.left("删除分组…");
    assert!(u.has("1 个子组"));
    let other_id = {
        let mut peer = u.db();
        let mut config = peer.load_config().unwrap();
        let other = config
            .add_group(GroupKind::Ssh, "QA-unrelated", None)
            .unwrap();
        peer.save_config(&config).unwrap();
        other.id
    };
    u.click_recorded_last("删除分组");
    let after = u.db().load_config().unwrap();
    assert!(
        !after.groups.iter().any(|g| g.id == group_id),
        "target should be deleted after a scope-preserving rebase"
    );
    assert!(after.groups.iter().any(|g| g.id == other_id));
    assert_eq!(
        after.group(&child_id).unwrap().parent_id,
        None,
        "child must have been moved to the top level, not lost"
    );
    assert!(!u.visible("取消"));
}

#[test]
fn r01b_parent_rename_invalidates_child_delete_confirmation() {
    let mut u = Ui::new(false);
    u.create_group("QA-parent");
    u.right(u.find("QA-parent"));
    u.left("新建子组…");
    u.text("QA-child");
    u.click_recorded("创建分组");
    let (parent_id, child_id) = {
        let c = u.db().load_config().unwrap();
        let parent = c.groups.iter().find(|g| g.name == "QA-parent").unwrap();
        let child = c.groups.iter().find(|g| g.name == "QA-child").unwrap();
        (parent.id.clone(), child.id.clone())
    };
    u.right(u.find("QA-child"));
    u.left("删除分组…");
    assert!(u.visible("取消"));
    let mut peer = u.db();
    let mut config = peer.load_config().unwrap();
    config
        .rename_group(GroupKind::Ssh, &parent_id, "QA-parent-new")
        .unwrap();
    peer.save_config(&config).unwrap();
    drop(peer);
    u.click_recorded_last("删除分组");
    assert!(u.visible("取消"));
    assert!(u.has("另一个实例"));
    let after = u.db().load_config().unwrap();
    assert!(after.groups.iter().any(|g| g.id == child_id));
    assert!(after
        .groups
        .iter()
        .any(|g| g.id == parent_id && g.name == "QA-parent-new"));
    assert_eq!(
        after.group(&child_id).unwrap().parent_id.as_deref(),
        Some(parent_id.as_str())
    );
    u.click_recorded_last("取消");
}

#[test]
fn r01c_edit_retry_after_conflict_and_busy_preserves_peer_host() {
    let mut a = Ui::new(false);
    a.create_group("QA-old");
    let mut b = second_instance(&a);
    a.right(a.find("QA-old"));
    a.left("重命名分组…");
    replace_text(&mut a, "QA-updated");
    b.add_host("QA-host", "qa.invalid");
    let reader = shared_read_hosts(&a);
    expect_busy_write_and_release_reader(&mut a, "保存名称", reader);
    // Retry the same dialog after the lock is gone: the conflict-reloaded
    // snapshot must include B's host and the rename must be applied on top.
    a.click_recorded_last("保存名称");
    a.restart();
    let c = a.db().load_config().unwrap();
    println!(
        "after edit retry: group={} host_count={}",
        c.groups[0].name,
        c.ssh_hosts.len()
    );
    assert_eq!(c.ssh_hosts.len(), 1, "retry lost the peer host");
    assert_eq!(c.groups[0].name, "QA-updated");
}

#[test]
fn r01c_delete_retry_after_conflict_and_busy_preserves_peer_host() {
    let mut a = Ui::new(false);
    a.create_group("QA-delete");
    let mut b = second_instance(&a);
    let gp = a
        .labels
        .iter()
        .find(|(text, p)| text == "QA-delete" && p.x < 320.)
        .unwrap()
        .1;
    a.right(gp);
    a.left("删除分组…");
    b.add_host("QA-host", "qa.invalid");
    let reader = shared_read_hosts(&a);
    expect_busy_write_and_release_reader(&mut a, "删除分组", reader);
    a.click_recorded_last("删除分组");
    a.restart();
    let c = a.db().load_config().unwrap();
    println!(
        "after delete retry: groups={} host_count={}",
        c.groups.len(),
        c.ssh_hosts.len()
    );
    assert_eq!(
        c.ssh_hosts.len(),
        1,
        "delete retry lost the unrelated peer host"
    );
    assert!(c.groups.is_empty());
}

#[test]
fn r01c_cancel_after_busy_then_save_an_ssh_group_preserves_peer_host() {
    let mut a = Ui::new(false);
    a.create_group("QA-old");
    let mut b = second_instance(&a);
    a.right(a.find("QA-old"));
    a.left("重命名分组…");
    replace_text(&mut a, "QA-aborted");
    b.add_host("QA-host", "qa.invalid");
    let reader = shared_read_hosts(&a);
    expect_busy_write_and_release_reader(&mut a, "保存名称", reader);
    a.click_recorded_last("取消");
    // The cancelled dialog must not leave the app on an old snapshot/revision pair.
    // M1-01：数据库页面已撤下，这里改用保留的 SSH 分组对话框继续验证。
    a.create_group("QA-other");
    a.restart();
    let c = a.db().load_config().unwrap();
    println!(
        "after cancel + SSH group save: groups={:?} host_count={}",
        c.groups.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(),
        c.ssh_hosts.len()
    );
    assert!(c.groups.iter().any(|g| g.name == "QA-old"));
    assert!(c.groups.iter().any(|g| g.name == "QA-other"));
    assert_eq!(
        c.ssh_hosts.len(),
        1,
        "a save after cancel used an old snapshot with a new revision"
    );
}

// M1-01：数据库表单已退出 1.0 产品界面；本用例改覆盖仍然保留的 SSH 主机表单：
// 含口令的连接串仍被拒绝、旧库中的异常地址仍被遮蔽且不自动删除、重新编辑后修复。
#[test]
fn r02_connection_uri_rejected_and_legacy_invalid_host_masked_then_repaired() {
    let mut u = Ui::new(false);
    u.click_recorded("新建 SSH 连接");
    u.text("legacy");
    let hint = "例如：192.0.2.10 或 api.internal";
    u.left(hint);
    let marker = "FAKE_MARKER_ONLY";
    let uri = "ssh://qa:FAKE_MARKER_ONLY@host.invalid/qa";
    u.text(uri);
    u.click_recorded("保存主机");
    assert!(u.has("保存主机"), "invalid URI must not close the dialog");
    assert!(u.has("主机地址格式无效"));
    assert!(u
        .labels
        .iter()
        .filter(|(s, _)| s.contains("主机地址格式无效"))
        .all(|(s, _)| !s.contains(marker)));
    assert!(u.db().load_config().unwrap().ssh_hosts.is_empty());
    u.click_recorded_last("取消");
    // Add a valid SSH host first, then simulate an invalid value written by an older build.
    u.click_recorded("新建 SSH 连接");
    u.text("legacy");
    u.left(hint);
    u.text("host.internal");
    u.left("例如：dev");
    u.text("dev");
    u.click_recorded("保存主机");
    let config = u.db().load_config().unwrap();
    assert_eq!(config.ssh_hosts.len(), 1);
    let id = config.ssh_hosts[0].id.clone();
    let raw = rusqlite::Connection::open(&u.run.db_path).unwrap();
    raw.execute(
        "UPDATE ssh_hosts SET address = ?1 WHERE id = ?2",
        rusqlite::params![uri, id],
    )
    .unwrap();
    u.restart();
    assert!(
        u.has("地址格式异常"),
        "legacy value must be masked and flagged"
    );
    assert!(
        !u.has(marker),
        "legacy secret leaked into the SSH host detail view"
    );
    let kept = u.db().load_config().unwrap();
    assert_eq!(
        kept.ssh_hosts.len(),
        1,
        "legacy host must not be auto-deleted"
    );
    assert!(kept.ssh_hosts[0].address.contains(marker));
    u.click_host_edit();
    assert!(u.has("已保存的主机地址格式异常"));
    assert!(!u.has(marker), "legacy secret leaked into the edit form");
    u.left(hint);
    u.text("fixed.internal");
    u.click_recorded_last("保存修改");
    let fixed = u.db().load_config().unwrap();
    assert_eq!(fixed.ssh_hosts.len(), 1);
    assert_eq!(fixed.ssh_hosts[0].address, "fixed.internal");
    assert!(!u.has("地址格式异常"));
}

#[test]
fn r03_native_copy_chord_keeps_input_and_shift_chord_is_copy_not_interrupt() {
    let mut u = Ui::new(true);
    u.text("qa-keep");
    assert!(u.has("qa-keep"));
    u.step(vec![Event::Copy], ctrl_shift());
    u.settle();
    assert!(
        u.has("qa-keep"),
        "Ctrl+Shift+C must copy, not interrupt or clear the input"
    );
    assert!(u.has("当前没有可复制的终端文本"));
    u.step(vec![Event::Paste("qa-pasted".into())], ctrl_shift());
    u.settle();
    assert!(u.has("qa-keep"));
    assert!(
        !u.has("qa-pasted"),
        "terminal paste must not insert into the terminal input"
    );
    assert!(u.has("演示终端不支持粘贴"));
}

fn enter_event() -> Event {
    Event::Key {
        key: Key::Enter,
        physical_key: Some(Key::Enter),
        pressed: true,
        repeat: false,
        modifiers: Mods::default(),
    }
}

#[test]
fn r04_ime_confirm_enter_is_consumed_then_later_enter_submits_once() {
    let mut u = Ui::new(true);
    u.text("echo ");
    u.tick(vec![
        Event::Ime(egui::ImeEvent::Enabled),
        Event::Ime(egui::ImeEvent::Preedit("ni".into())),
    ]);
    u.tick(vec![
        Event::Ime(egui::ImeEvent::Commit("你".into())),
        enter_event(),
    ]);
    u.settle();
    assert!(
        !u.has("$ echo "),
        "candidate-confirm Enter submitted the pending line"
    );
    assert!(
        u.has("echo 你"),
        "committed text should remain in the input"
    );
    // A separate Enter after the commit is an explicit submit and must run exactly once.
    u.key(Key::Enter, Mods::default());
    assert_eq!(
        u.count_containing("$ echo 你"),
        1,
        "explicit Enter should submit once"
    );
    u.key(Key::Enter, Mods::default());
    assert_eq!(
        u.count_containing("$ echo 你"),
        1,
        "empty repeat Enter must not re-run the command"
    );
}

#[test]
fn r04_ime_commit_without_enter_waits_for_later_enter_and_cancel_does_not_block_input() {
    let mut u = Ui::new(true);
    u.text("echo ");
    u.tick(vec![
        Event::Ime(egui::ImeEvent::Enabled),
        Event::Ime(egui::ImeEvent::Preedit("ni".into())),
    ]);
    u.tick(vec![Event::Ime(egui::ImeEvent::Commit("你好".into()))]);
    u.settle();
    assert!(!u.has("$ echo 你好"), "commit alone must not submit");
    assert!(u.has("echo 你好"));
    u.key(Key::Enter, Mods::default());
    assert_eq!(u.count_containing("$ echo 你好"), 1);
    // Cancelling a composition returns control to the input; the next Enter is explicit.
    let mut v = Ui::new(true);
    v.text("echo ");
    v.tick(vec![
        Event::Ime(egui::ImeEvent::Enabled),
        Event::Ime(egui::ImeEvent::Preedit("ni".into())),
    ]);
    v.tick(vec![Event::Ime(egui::ImeEvent::Disabled)]);
    v.settle();
    assert!(v.has("echo "));
    v.key(Key::Enter, Mods::default());
    assert!(
        v.labels
            .iter()
            .any(|(s, _)| s.contains("$") && s.contains("echo ")),
        "cancelled composition must not lock submission"
    );
}

#[test]
fn r05_demo_cd_updates_live_working_directory() {
    let mut u = Ui::new(true);
    u.text("cd config");
    u.key(Key::Enter, Mods::default());
    u.text("pwd");
    u.key(Key::Enter, Mods::default());
    assert!(
        u.has("/srv/orders/config $"),
        "prompt/cwd did not stay in config"
    );
    assert!(
        u.labels
            .iter()
            .any(|(s, p)| s == "/srv/orders/config" && p.x > 250.0),
        "pwd did not print the new directory"
    );
}

#[test]
fn r06_delete_conflict_is_explained_before_and_rejected_atomically_in_ui() {
    let mut u = Ui::new(false);
    u.create_group("生产");
    u.create_group("临时");
    // Create a child with the same name as the existing root sibling.
    u.right(u.find("临时"));
    u.left("新建子组…");
    u.text("生产");
    u.click_recorded("创建分组");
    assert_eq!(u.db().load_config().unwrap().groups.len(), 3);
    u.right(u.find("临时"));
    u.left("删除分组…");
    assert!(
        u.has("无法直接删除"),
        "confirm must explain the sibling-name conflict"
    );
    assert!(u.has("「生产」"));
    u.click_recorded_last("删除分组");
    let c = u.db().load_config().unwrap();
    assert_eq!(
        c.groups.len(),
        3,
        "failed delete must not partially change groups"
    );
    let roots = c
        .groups
        .iter()
        .filter(|g| g.kind == GroupKind::Ssh && g.parent_id.is_none() && g.name == "生产")
        .count();
    assert_eq!(roots, 1, "root 生产 must remain unique");
    assert!(
        u.has("取消"),
        "confirm dialog stays open after the rejected delete"
    );
    assert!(u.has("无法删除分组"), "rejected delete shows a reason");
    u.click_recorded_last("取消");
    assert_eq!(u.db().load_config().unwrap().groups.len(), 3);
}

#[test]
fn r07_file_blank_hit_area_covers_empty_and_short_lists_without_stealing_rows() {
    let mut u = Ui::new(true);
    // Short list: right-click far below the last row still targets the blank directory.
    u.right(pos2(80., 750.));
    assert!(
        u.has("在此目录新开终端"),
        "lower blank area in a short list has no menu"
    );
    u.esc();
    // A real row keeps its own menu and must not be covered by the blank overlay.
    u.right(u.find("README.md"));
    assert!(u.has("只读预览（演示）"));
    assert!(!u.has("在此目录新开终端"));
    u.esc();
    // Empty directory: the whole remaining viewport is blank and right-clickable.
    let tmp = u.find("tmp");
    u.dbl(tmp);
    assert!(u.has("此演示目录为空"));
    u.right(pos2(80., 750.));
    assert!(
        u.has("在此目录新开终端"),
        "lower blank area in an empty list has no menu"
    );
    u.esc();
}

#[test]
fn r07_long_list_scrolls_and_blank_overlay_does_not_break_scroll_or_rows() {
    let mut u = Ui::new(true);
    u.left("显示隐藏文件");
    u.h = 470.0;
    u.settle();
    // The file pane is now shorter than its 10 entries; wheel scrolling must still work.
    for _ in 0..6 {
        u.tick(vec![
            Event::PointerMoved(pos2(120., 300.)),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0., -120.),
                modifiers: Mods::default(),
            },
        ]);
        u.settle();
    }
    let row = u.find(".gitignore");
    assert!(
        row.y < 400.0,
        "wheel did not scroll the long file list: {row:?}"
    );
    u.right(row);
    assert!(u.has("只读预览（演示）"), "scrolled row lost its own menu");
    assert!(!u.has("在此目录新开终端"), "blank overlay stole a row hit");
    u.esc();
}

#[test]
fn r08_terminal_more_matches_body_actions_and_tab_menu_stays_reachable() {
    let mut u = Ui::new(true);
    let more = find_terminal_more_button(&u);
    u.click(more, Btn::Primary);
    assert!(u.visible("清屏"), "terminal ⋯ must expose body actions");
    assert!(u.has("复制终端"));
    u.esc();
    let tab_button = find_tab_menu_button(&u);
    u.click(tab_button, Btn::Primary);
    assert!(
        u.has("关闭当前页"),
        "tab menu must remain reachable without right-click"
    );
    assert!(u.has("重命名页签…"));
    u.esc();
    // With terminal input focused, Shift+F10 opens body actions (which still include rename).
    u.click(pos2(660., 500.), Btn::Primary);
    u.key(Key::F10, Mods::SHIFT);
    assert!(
        u.visible("清屏"),
        "Shift+F10 with terminal focus should target the body"
    );
    assert!(u.has("重命名页签…"));
    u.esc();
}
