//! M1-T08 focused evidence: in-use host delete protection, trust preservation,
//! the real host/group delete UI paths (confirmation tokens, cancel/Esc,
//! in-use rejection, successful delete after workspace close), and the real
//! full-field host dialog/tag editor.

use eframe::App;
use egui::{vec2, Context, Event, Key, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use termpier::app::widgets::recorded_rect;
use termpier::app::TermPierApp;
use termpier::cli::{CliOptions, RunConfig};
use termpier::config::{ConfigError, ConfigState};
use termpier::m1::ids::ConnectionGeneration;
use termpier::model::{AuthMethod, EnvTag, GroupKind, SshHostDraft, TerminalSize};
use termpier::store::{Profile, Store};
use termpier::workspace::{Runtime, WorkspaceSeed};

mod b02_support;
use b02_support::{ServerConfig, TestSshServer};

fn host_draft(name: &str, group_id: Option<String>) -> SshHostDraft {
    SshHostDraft {
        name: name.into(),
        address: "192.0.2.10".into(),
        port: 22,
        username: "dev".into(),
        env: EnvTag::Test,
        group_id,
    }
}

fn open_workspace(runtime: &mut Runtime, host_id: &str) {
    runtime.open_workspace(WorkspaceSeed {
        host_id: host_id.to_string(),
        home_dir: "/home/dev".into(),
        username: "dev".into(),
        hostname: "192.0.2.10".into(),
        banner: vec![],
    });
}

#[test]
fn delete_ssh_host_is_blocked_while_a_workspace_uses_it_and_names_the_workspace() {
    let mut config = ConfigState::default();
    let host = config.add_ssh_host(host_draft("api", None)).unwrap();
    let other = config.add_ssh_host(host_draft("other", None)).unwrap();
    let tag = config.add_tag("prod").unwrap();
    config
        .set_ssh_host_tags(&host.id, &[tag.id.clone()])
        .unwrap();
    config
        .set_ssh_host_tags(&other.id, &[tag.id.clone()])
        .unwrap();
    let mut runtime = Runtime::new();
    open_workspace(&mut runtime, &host.id);
    let open_ids = runtime.workspace_ids().to_vec();
    assert_eq!(open_ids, vec![host.id.clone()]);

    let scope = config
        .ssh_host_delete_scope(&host.id, &open_ids)
        .expect("existing host has a delete scope");
    assert!(scope.is_in_use());
    assert_eq!(scope.host.id, host.id);
    assert_eq!(scope.host.name, "api");
    assert_eq!(scope.using_workspaces, vec![host.id.clone()]);

    let before = config.clone();
    let error = config
        .delete_ssh_host(&host.id, &open_ids)
        .expect_err("in-use host must not be deleted");
    match &error {
        ConfigError::HostInUse {
            host_name,
            workspaces,
        } => {
            assert_eq!(host_name, "api");
            assert_eq!(workspaces, &vec![host.id.clone()]);
        }
        other => panic!("unexpected error: {other}"),
    }
    let message = error.to_string();
    assert!(message.contains("api") && message.contains(&host.id));
    assert_eq!(
        config, before,
        "blocked delete must not mutate the snapshot"
    );
    assert_eq!(config.ssh_hosts.len(), 2);
    assert_eq!(config.host(&host.id).unwrap().tags, vec![tag.id.clone()]);
    assert_eq!(config.tags.len(), 1);

    // A different host not referenced by an open workspace is still deletable.
    let report = config.delete_ssh_host(&other.id, &open_ids).unwrap();
    assert_eq!(report.host_id, other.id);
    assert_eq!(report.host_name, "other");
    assert_eq!(report.removed_tag_refs, 1);
    assert!(config.host(&other.id).is_none());
    assert_eq!(config.tags.len(), 1, "tag definitions are not host-owned");
    assert_eq!(config.host(&host.id).unwrap().tags, vec![tag.id.clone()]);

    // With no open workspace the in-use host can be deleted; the tag definition,
    // the other host, and the independent-trust store are untouched.
    let report = config.delete_ssh_host(&host.id, &[]).unwrap();
    assert_eq!(report.host_id, host.id);
    assert_eq!(report.host_name, "api");
    assert_eq!(report.removed_tag_refs, 1);
    assert!(config.host(&host.id).is_none());
    assert_eq!(config.tags.len(), 1);
    assert_eq!(config.validate_tags(), Ok(()));
    assert_eq!(
        config.delete_ssh_host(&host.id, &[]).unwrap_err(),
        ConfigError::HostNotFound
    );
    assert!(config.ssh_host_delete_scope(&host.id, &[]).is_none());

    // An unrelated workspace ID does not block deleting this host.
    let mut yet_another = ConfigState::default();
    let third = yet_another.add_ssh_host(host_draft("third", None)).unwrap();
    let unrelated = vec!["some-other-workspace".to_string()];
    assert!(yet_another.delete_ssh_host(&third.id, &unrelated).is_ok());
}

#[test]
fn deleting_host_config_keeps_known_host_trust_and_tag_definitions_in_store() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("normal/termpier.sqlite3");
    let mut store = Store::open(&path, Profile::Normal).unwrap();
    let mut config = ConfigState::default();
    let group = config.add_group(GroupKind::Ssh, "保留分组", None).unwrap();
    let tag = config.add_tag("生产").unwrap();
    let host = config
        .add_ssh_host(host_draft("api", Some(group.id.clone())))
        .unwrap();
    config
        .set_ssh_host_tags(&host.id, &[tag.id.clone()])
        .unwrap();
    let saved = store.save_config(&config).unwrap();
    store
        .trust_host_key("192.0.2.10", 22, "ssh-ed25519", "SHA256:trust-survives")
        .unwrap();

    let mut next = saved.clone();
    let report = next.delete_ssh_host(&host.id, &[]).unwrap();
    assert_eq!(report.removed_tag_refs, 1);
    let saved_next = store.save_config(&next).unwrap();
    assert_eq!(saved_next.revision(), 2);
    drop(store);

    let store = Store::open(&path, Profile::Normal).unwrap();
    let loaded = store.load_config().unwrap();
    assert_eq!(loaded, next);
    assert!(loaded.ssh_hosts.is_empty());
    assert_eq!(
        loaded.groups.len(),
        1,
        "deleting a host must not delete groups"
    );
    assert_eq!(loaded.groups[0].id, group.id);
    assert_eq!(
        loaded.tags.len(),
        1,
        "tag definitions survive host deletion"
    );
    assert_eq!(loaded.tags[0].id, tag.id);
    let trust = store.known_host_keys("192.0.2.10", 22).unwrap();
    assert_eq!(
        trust.len(),
        1,
        "deleting config must not delete host-key trust"
    );
    assert_eq!(trust[0].fingerprint, "SHA256:trust-survives");
}

#[test]
fn independent_real_ssh_workspace_ids_also_block_their_host_config_deletion() {
    let mut config = ConfigState::default();
    let host = config.add_ssh_host(host_draft("api", None)).unwrap();
    let independent = format!("{}#independent-1", host.id);
    let before = config.clone();
    let error = config
        .delete_ssh_host(&host.id, &[independent.clone()])
        .expect_err("an independent real-SSH workspace uses the same host config");
    assert_eq!(
        error,
        ConfigError::HostInUse {
            host_name: "api".into(),
            workspaces: vec![independent.clone()],
        }
    );
    assert_eq!(config, before);
    let scope = config
        .ssh_host_delete_scope(&host.id, &[independent.clone(), "other-workspace".into()])
        .unwrap();
    assert_eq!(scope.using_workspaces, vec![independent]);
    assert!(scope.is_in_use());

    // Only the exact independent-connection naming belongs to this host; an
    // unrelated workspace with a similar prefix does not block deletion.
    let unrelated = format!("{}#other-1", host.id);
    assert!(config.delete_ssh_host(&host.id, &[unrelated]).is_ok());
}

// ---------------------------------------------------------------------------
// Real egui UI harness for host/group delete and the full-field host dialog.
// ---------------------------------------------------------------------------

struct Ui {
    ctx: Context,
    app: TermPierApp,
    frame: eframe::Frame,
    run: RunConfig,
    t: f64,
    labels: Vec<(String, Pos2)>,
    label_fully_visible: Vec<bool>,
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
        let app = TermPierApp::new(
            &eframe::CreationContext::_new_kittest(ctx.clone()),
            run.clone(),
        )
        .unwrap();
        let mut ui = Self {
            ctx,
            app,
            frame: eframe::Frame::_new_kittest(),
            run,
            t: 1.0,
            labels: vec![],
            label_fully_visible: vec![],
            _dir: dir,
        };
        ui.settle();
        ui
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
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1440.0, 900.0))),
            events,
            modifiers,
            ..Default::default()
        };
        let out = self
            .ctx
            .run(input, |ctx| self.app.update(ctx, &mut self.frame));
        self.labels.clear();
        self.label_fully_visible.clear();
        for cs in out.shapes {
            if let egui::Shape::Text(t) = cs.shape {
                if t.visual_bounding_rect().intersects(cs.clip_rect) {
                    let center = t.visual_bounding_rect().center();
                    self.labels.push((t.galley.text().to_owned(), center));
                    self.label_fully_visible.push(cs.clip_rect.contains(center));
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

    fn find_exact(&self, name: &str) -> Pos2 {
        self.labels
            .iter()
            .rev()
            .find(|(text, _)| text == name)
            .unwrap_or_else(|| {
                panic!(
                    "missing exact label {name}; visible tail: {:?}",
                    self.labels.iter().rev().take(30).collect::<Vec<_>>()
                )
            })
            .1
    }

    fn tree_pos(&self, name: &str) -> Pos2 {
        self.labels
            .iter()
            .find(|(text, position)| text == name && position.x < 320.0)
            .unwrap_or_else(|| {
                panic!(
                    "missing tree label {name}; visible tail: {:?}",
                    self.labels.iter().rev().take(30).collect::<Vec<_>>()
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

    fn left_exact(&mut self, label: &str) {
        let pos = self.find_exact(label);
        self.click(pos, Btn::Primary);
    }

    fn click_recorded(&mut self, key: &str) {
        let rect = recorded_rect(&self.ctx, key).unwrap_or_else(|| {
            panic!(
                "missing recorded widget {key}; visible tail: {:?}",
                self.labels.iter().rev().take(30).collect::<Vec<_>>()
            )
        });
        self.click(rect.center(), Btn::Primary);
    }

    /// Open the H5 host row 更多操作 menu (the old left-tree/sidebar row is gone).
    fn open_host_more_menu(&mut self) {
        self.click_recorded("更多操作");
        self.settle();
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

    /// Wheel the SSH dialog scroll area until the exact hint/value is fully
    /// visible (its click center inside the scroll clip rect), not merely
    /// intersecting the clip edge.
    fn scroll_until_visible(&mut self, text: &str) {
        for _ in 0..60 {
            if self
                .labels
                .iter()
                .enumerate()
                .any(|(index, (label, _))| label == text && self.label_fully_visible[index])
            {
                return;
            }
            self.tick(vec![
                Event::PointerMoved(egui::pos2(720.0, 450.0)),
                Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0.0, -220.0),
                    modifiers: Mods::default(),
                },
            ]);
            self.settle();
        }
        panic!(
            "could not scroll to {text:?}; visible tail: {:?}",
            self.labels.iter().rev().take(40).collect::<Vec<_>>()
        );
    }

    fn fill_visible_hint(&mut self, hint: &str, value: &str) {
        self.scroll_until_visible(hint);
        self.left_exact(hint);
        self.text(value);
    }

    fn focused(&self) -> Option<egui::Id> {
        self.ctx.memory(|memory| memory.focused())
    }

    /// While a real workspace is active the catalog host table is replaced by
    /// the workspace view. The H5 top-bar host switcher ("hostSwitcher" record)
    /// opens the host/group dropdown; right-clicking the host row opens the
    /// same real host actions menu (including 删除主机配置… / 关闭工作区).
    fn open_workspace_host_menu(&mut self, host_name: &str) {
        self.click_recorded("hostSwitcher");
        self.settle();
        assert!(
            self.has("SSH 主机与分组"),
            "hostSwitcher should open the host/group dropdown; tail: {:?}",
            self.labels.iter().rev().take(30).collect::<Vec<_>>()
        );
        let row = self
            .labels
            .iter()
            .rev()
            .find(|(text, _)| text == host_name)
            .unwrap_or_else(|| {
                panic!(
                    "missing host row {host_name} in switcher; visible tail: {:?}",
                    self.labels.iter().rev().take(30).collect::<Vec<_>>()
                )
            })
            .1;
        self.click(row, Btn::Secondary);
        self.settle();
        assert!(
            self.visible("删除主机配置…"),
            "switcher host menu should expose the real delete entry"
        );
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
                    self.labels.iter().rev().take(30).collect::<Vec<_>>()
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
}

#[test]
fn real_group_delete_ui_keeps_host_tag_and_trust_and_host_menu_exposes_delete_entry() {
    let mut ui = Ui::new();
    {
        let mut store = ui.db();
        let mut config = ConfigState::default();
        let group = config.add_group(GroupKind::Ssh, "QA-group", None).unwrap();
        let tag = config.add_tag("保留标签").unwrap();
        let host = config
            .add_ssh_host(host_draft("QA-host", Some(group.id.clone())))
            .unwrap();
        config
            .set_ssh_host_tags(&host.id, &[tag.id.clone()])
            .unwrap();
        store.save_config(&config).unwrap();
        store
            .trust_host_key(
                "192.0.2.10",
                22,
                "ssh-ed25519",
                "SHA256:ui-group-delete-trust",
            )
            .unwrap();
    }
    ui.restart();
    assert!(ui.has("QA-group"));
    assert!(ui.has("QA-host"));

    // Existing real UI delete path: SSH group context menu -> confirm dialog.
    let group_pos = ui.tree_pos("QA-group");
    ui.click(group_pos, Btn::Secondary);
    assert!(ui.visible("删除分组…"));
    ui.left_exact("删除分组…");
    assert!(ui.visible("取消"), "delete-group confirmation should open");
    assert!(
        ui.has("1 个 SSH 主机配置"),
        "dialog must list the retained host"
    );
    ui.left_exact("删除分组");
    ui.settle();

    let config = ui.db().load_config().unwrap();
    assert!(config.groups.is_empty(), "the group itself is deleted");
    assert_eq!(
        config.ssh_hosts.len(),
        1,
        "group deletion must retain its SSH host config"
    );
    let host = &config.ssh_hosts[0];
    assert_eq!(host.name, "QA-host");
    assert_eq!(host.group_id, None);
    assert_eq!(host.tags.len(), 1);
    assert_eq!(config.host_tag_names(host), vec!["保留标签".to_string()]);
    assert_eq!(config.tags.len(), 1);
    assert_eq!(
        ui.db().known_host_keys("192.0.2.10", 22).unwrap()[0].fingerprint,
        "SHA256:ui-group-delete-trust",
        "group deletion must not delete independent host-key trust"
    );

    // The host context menu exposes the new real delete entry; opening it must
    // not delete anything until the explicit confirmation is submitted.
    ui.open_host_more_menu();
    assert!(
        ui.visible("编辑主机配置…"),
        "host actions menu should be open"
    );
    assert!(ui.visible("删除主机配置…"));
    ui.left_exact("删除主机配置…");
    assert!(ui.visible("取消"), "host-delete confirmation should open");
    assert!(ui.visible("删除主机配置"));
    assert!(
        ui.has("QA-host") && ui.has("不会删除分组、标签定义"),
        "dialog must identify the host and the retained tag/trust scope"
    );
    ui.left_exact("取消");
    assert_eq!(
        ui.db().load_config().unwrap().ssh_hosts.len(),
        1,
        "opening then cancelling the delete confirmation must not write"
    );
}

#[test]
fn jump_selector_saves_a_stable_host_id_and_reloads_the_selected_route() {
    let mut ui = Ui::new();
    let mut cfg = ConfigState::default();
    let jump = cfg
        .add_ssh_host(SshHostDraft {
            name: "bastion".into(),
            address: "bastion.example".into(),
            port: 2222,
            username: "ops".into(),
            env: EnvTag::Test,
            group_id: None,
        })
        .unwrap();
    ui.db().save_config(&cfg).unwrap();
    ui.restart();
    ui.left_exact("新建 SSH 连接");
    ui.text("via-edge");
    ui.left_exact("例如：192.0.2.10 或 api.internal");
    ui.text("192.0.2.77");
    ui.left_exact("例如：dev");
    ui.text("ui-user");
    ui.scroll_until_visible("不使用跳板机");
    ui.left_exact("不使用跳板机");
    ui.left_exact("bastion · ops@bastion.example:2222");
    ui.scroll_until_visible("本机 → bastion → 目标服务器");
    ui.left_exact("保存主机");
    assert!(ui.has("已保存 SSH 主机"));
    ui.restart();
    let saved = ui.db().load_config().unwrap();
    let target = saved
        .ssh_hosts
        .iter()
        .find(|h| h.name == "via-edge")
        .unwrap();
    assert_eq!(target.proxy_jump, Some(format!("id:{}", jump.id)));
    let route = termpier::ssh::ProxyRoute::resolve(&saved, &target.id).unwrap();
    assert_eq!(route.description(), "本机 → bastion → via-edge");
    assert_eq!(route.jumps()[0].id, jump.id);
}

#[test]
fn real_host_dialog_saves_all_m1_fields_and_tag_editor_assigns_stable_ids() {
    let mut ui = Ui::new();
    ui.left_exact("新建 SSH 连接");
    assert!(ui.has("添加 SSH 主机"));
    ui.text("ui-full");
    ui.left_exact("例如：192.0.2.10 或 api.internal");
    ui.text("192.0.2.77");
    ui.left_exact("例如：dev");
    ui.text("ui-user");

    // New full-field controls in the real host dialog.
    ui.scroll_until_visible("公钥文件");
    ui.left_exact("公钥文件");
    ui.fill_visible_hint(
        "可选，例如：C:/Users/me/.ssh/id_ed25519",
        "C:/keys/ui_full.pub",
    );
    ui.fill_visible_hint(
        "可选，例如：keyring:termpier:normal:host-id:password",
        "normal:ui-full:password",
    );
    ui.fill_visible_hint("本地备注（不要填写密码、私钥等秘密）", "UI 全字段备注");
    // No other hosts exist. A saved jump and its reload are exercised separately.
    ui.scroll_until_visible("不使用跳板机");
    ui.fill_visible_hint("可选，例如：/srv/app", "/srv/ui");
    ui.fill_visible_hint("可选，0–3600，例如：45", "45");
    ui.fill_visible_hint("可选，例如：120", "120");
    ui.fill_visible_hint("可选，例如：40", "40");
    ui.left_exact("保存主机");
    assert!(
        ui.has("已保存 SSH 主机"),
        "host dialog should save and close; tail: {:?}",
        ui.labels.iter().rev().take(20).collect::<Vec<_>>()
    );

    let config = ui.db().load_config().unwrap();
    assert_eq!(config.ssh_hosts.len(), 1);
    let host = &config.ssh_hosts[0];
    assert_eq!(host.name, "ui-full");
    assert_eq!(host.address, "192.0.2.77");
    assert_eq!(host.username, "ui-user");
    assert_eq!(host.auth_method, AuthMethod::PublicKey);
    assert_eq!(host.identity_file.as_deref(), Some("C:/keys/ui_full.pub"));
    assert_eq!(
        host.credential_ref.as_deref(),
        Some("normal:ui-full:password")
    );
    assert_eq!(host.notes, "UI 全字段备注");
    assert_eq!(host.proxy_jump, None);
    assert_eq!(host.initial_directory.as_deref(), Some("/srv/ui"));
    assert_eq!(host.connection_overrides.keepalive_secs, Some(45));
    assert_eq!(
        host.connection_overrides.terminal_size,
        Some(TerminalSize {
            cols: 120,
            rows: 40
        })
    );
    assert!(
        host.tags.is_empty(),
        "no tags assigned before the tag editor"
    );
    assert!(config.tags.is_empty());

    // Real tag editor modal: creates/reuses stable tag definitions by name.
    // The H5 catalog exposes tag editing from the host row's 更多操作 menu.
    if !ui.visible("编辑标签…") {
        ui.open_host_more_menu();
    }
    assert!(
        ui.visible("编辑标签…"),
        "host actions menu should expose the real tag editor; tail: {:?}",
        ui.labels.iter().rev().take(30).collect::<Vec<_>>()
    );
    ui.left_exact("编辑标签…");
    assert!(ui.visible("保存标签"), "tag editor modal should open");
    ui.left_exact("例如：生产, 华东");
    ui.text("生产, 华东, api");
    ui.left_exact("保存标签");
    ui.settle();
    assert!(
        ui.has("主机标签已保存"),
        "tag editor should commit; tail: {:?}",
        ui.labels.iter().rev().take(20).collect::<Vec<_>>()
    );

    let config = ui.db().load_config().unwrap();
    assert_eq!(config.ssh_hosts.len(), 1);
    let host = &config.ssh_hosts[0];
    assert_eq!(
        config.host_tag_names(host),
        vec!["生产".to_string(), "华东".to_string(), "api".to_string()]
    );
    assert_eq!(host.tags.len(), 3);
    assert_eq!(config.tags.len(), 3);
    let ids: Vec<&str> = host.tags.iter().map(|id| id.as_str()).collect();
    assert_eq!(ids.len(), 3);
    assert!(ids.iter().all(|id| !id.is_empty()));
    assert_ne!(ids[0], ids[1]);
    assert_ne!(ids[1], ids[2]);
    for tag in &config.tags {
        assert!(host.tags.contains(&tag.id));
        assert_eq!(config.tag(tag.id.as_str()).unwrap().name, tag.name);
    }
    // Reopening the persisted profile keeps the same stable references/names.
    let reloaded = ui.db().load_config().unwrap();
    assert_eq!(reloaded, config);
    assert_eq!(
        reloaded.host_tag_names(&reloaded.ssh_hosts[0]),
        vec!["生产".to_string(), "华东".to_string(), "api".to_string()]
    );
    assert_eq!(reloaded.ssh_hosts[0].tags, host.tags);

    // The full-field edit dialog loads the persisted values again through the
    // same real host actions menu (the old host detail sidebar is gone).
    ui.open_host_more_menu();
    assert!(
        ui.visible("编辑主机配置…"),
        "host actions menu should expose the edit entry"
    );
    ui.left_exact("编辑主机配置…");
    assert!(ui.has("编辑 SSH 主机"));
    ui.scroll_until_visible("备注");
    // Already-populated notes are painted as text rather than as the hint.
    assert!(
        ui.has("UI 全字段备注"),
        "edit dialog must load the saved notes; tail: {:?}",
        ui.labels.iter().rev().take(25).collect::<Vec<_>>()
    );
    ui.left_exact("取消");
}

fn seed_delete_fixture(
    ui: &mut Ui,
    name: &str,
    address: &str,
    port: u16,
    group_name: &str,
) -> (String, String, String) {
    let mut store = ui.db();
    let mut config = ConfigState::default();
    let group = config.add_group(GroupKind::Ssh, group_name, None).unwrap();
    let tag = config.add_tag("保留标签").unwrap();
    let host = config
        .add_ssh_host(SshHostDraft {
            name: name.into(),
            address: address.into(),
            port,
            username: "dev".into(),
            env: EnvTag::Test,
            group_id: Some(group.id.clone()),
        })
        .unwrap();
    config
        .set_ssh_host_tags(&host.id, &[tag.id.clone()])
        .unwrap();
    store.save_config(&config).unwrap();
    (host.id, group.id, tag.id.into_string())
}

#[test]
fn real_host_delete_ui_binds_token_cancel_escape_no_write_and_confirm_deletes_only_host() {
    let mut ui = Ui::new();
    let (host_id, group_id, tag_id) = seed_delete_fixture(
        &mut ui,
        "QA-delete-host",
        "192.0.2.90",
        22,
        "QA-delete-group",
    );
    ui.db()
        .trust_host_key(
            "192.0.2.90",
            22,
            "ssh-ed25519",
            "SHA256:ui-host-delete-trust",
        )
        .unwrap();
    ui.restart();

    let before = ui.db().load_config().unwrap();
    let before_rev = before.revision();
    let trust_before = ui.db().known_host_keys("192.0.2.90", 22).unwrap();
    assert_eq!(trust_before.len(), 1);
    let host_opener = egui::Id::new(("tp_ssh_host_more", "sidebar", host_id.as_str()));

    // Real H5 host row 更多操作 menu -> danger entry -> confirmation dialog.
    ui.open_host_more_menu();
    assert!(ui.visible("删除主机配置…"), "real host delete entry");
    ui.left_exact("删除主机配置…");
    assert!(ui.visible("取消"), "host-delete confirmation should open");
    assert!(ui.visible("删除主机配置"));
    assert!(
        ui.has("当前没有打开的工作区在使用此配置"),
        "dialog should state the current usage state"
    );
    assert!(
        ui.has("不会删除分组、标签定义"),
        "retained scope is explicit"
    );

    let binding = ui
        .app
        .pending_confirmation_binding()
        .expect("host delete confirmation binding");
    assert_eq!(binding.action, "config.delete_ssh_host");
    assert_eq!(binding.target, format!("host:{host_id}"));
    assert_eq!(binding.generation, ConnectionGeneration::FIRST);
    assert_eq!(binding.version, before_rev as u64);
    assert_eq!(ui.app.active_confirmation_count(), 1);
    // The dangerous button is not the default focus: opening the confirmation
    // leaves no dialog button focused. (The host-row opener focus is restored
    // only when the confirmation is cancelled/closed.)
    assert_eq!(
        ui.focused(),
        None,
        "opening the danger confirmation must not focus its delete button"
    );

    // Cancel writes nothing, revokes only this token and restores focus.
    ui.left_exact("取消");
    assert_eq!(ui.db().load_config().unwrap(), before);
    assert_eq!(ui.app.active_confirmation_count(), 0);
    assert_eq!(ui.app.pending_confirmation_binding(), None);
    assert_eq!(ui.app.dialog_focus_return(), None);
    assert_eq!(
        ui.focused(),
        Some(host_opener),
        "cancel returns focus to the host row opener"
    );

    // Esc takes the same no-write path and restores focus.
    ui.open_host_more_menu();
    ui.left_exact("删除主机配置…");
    assert_eq!(
        ui.focused(),
        None,
        "reopening the confirmation again does not focus the danger button"
    );
    ui.key(Key::Escape, Mods::default());
    assert_eq!(ui.db().load_config().unwrap(), before);
    assert_eq!(ui.app.active_confirmation_count(), 0);
    assert_eq!(ui.focused(), Some(host_opener));
    assert!(ui.visible("QA-delete-host"), "escape keeps the host row");

    // Explicit confirm deletes exactly this host config; group, tag
    // definitions and known_hosts trust records remain.
    ui.open_host_more_menu();
    ui.left_exact("删除主机配置…");
    ui.left_exact("删除主机配置");
    ui.settle();
    assert!(
        !ui.visible("取消"),
        "successful host delete closes the confirmation"
    );
    assert!(ui.has("已删除 SSH 主机配置"));
    let after = ui.db().load_config().unwrap();
    assert!(after.ssh_hosts.is_empty());
    assert_eq!(after.groups.len(), 1, "groups must survive host deletion");
    assert_eq!(after.groups[0].id, group_id);
    assert_eq!(after.tags.len(), 1, "tag definitions must survive");
    assert_eq!(after.tags[0].id.as_str(), tag_id);
    assert_eq!(after.tags[0].name, "保留标签");
    assert_eq!(after.validate_tags(), Ok(()));
    assert_eq!(after.revision(), before_rev + 1);
    assert_eq!(
        ui.db().known_host_keys("192.0.2.90", 22).unwrap(),
        trust_before,
        "deleting a host config must not delete host-key trust"
    );
    assert_eq!(ui.app.active_confirmation_count(), 0);
    // No stale selection crash: the empty H5 catalog still renders its real
    // toolbar/empty-state entry points after the host is deleted.
    ui.settle();
    assert!(
        ui.visible("新建 SSH 连接") && ui.has("还没有 SSH 主机"),
        "remaining catalog UI still renders after host delete; tail: {:?}",
        ui.labels.iter().rev().take(30).collect::<Vec<_>>()
    );
}

#[test]
fn real_host_delete_ui_rejects_in_use_workspace_then_succeeds_after_disconnect() {
    let server = TestSshServer::start(ServerConfig::default());
    let mut ui = Ui::new();
    let (host_id, group_id, tag_id) = seed_delete_fixture(
        &mut ui,
        "QA-inuse-host",
        "127.0.0.1",
        server.port,
        "QA-inuse-group",
    );
    ui.restart();

    // Open a real SSH workspace through the real UI connection dialogs.
    ui.left_exact("连接");
    ui.pump(5, |ui| ui.visible("SSH 登录"));
    ui.left_exact("输入 SSH 口令");
    ui.text("test-secret");
    ui.left_exact("连接");
    ui.pump(5, |ui| ui.visible("首次连接：确认主机密钥"));
    ui.left_exact("接受并继续");
    ui.pump_server(8, || server.snapshot().shell_requests == 1);
    ui.pump(5, |ui| ui.visible("终端 1"));
    ui.settle();
    assert!(
        !ui.app.background_operation_ledger().is_empty(),
        "real connection should own a live workspace operation"
    );
    let before = ui.db().load_config().unwrap();
    let before_rev = before.revision();
    let trust_before = ui.db().known_host_keys("127.0.0.1", server.port).unwrap();
    assert!(
        !trust_before.is_empty(),
        "accepting the host key records independent trust"
    );

    // Delete attempt while the real workspace is open: dialog offers the
    // action, confirm calls delete_ssh_host, the model rejects it in use.
    ui.open_workspace_host_menu("QA-inuse-host");
    ui.left_exact("删除主机配置…");
    assert!(ui.visible("取消"));
    assert!(
        ui.has("仍在使用此配置的工作区") && ui.has(&host_id),
        "dialog must list the open workspace id; tail: {:?}",
        ui.labels.iter().rev().take(25).collect::<Vec<_>>()
    );
    assert!(ui.has("确认后会拒绝删除"));
    ui.left_exact("删除主机配置");
    ui.settle();
    assert!(
        ui.has("仍被工作区使用"),
        "in-use rejection reason must be shown; tail: {:?}",
        ui.labels.iter().rev().take(25).collect::<Vec<_>>()
    );
    assert!(ui.visible("取消"), "rejected delete keeps the dialog open");
    assert_eq!(
        ui.db().load_config().unwrap(),
        before,
        "the in-use confirm must not write or remove the host"
    );
    ui.left_exact("取消");
    assert_eq!(ui.db().load_config().unwrap(), before);

    // H5 exposes the real close-workspace action in the terminal tab menu.
    // Use that UI action to disconnect the captured real generation, then the
    // same real host delete flow succeeds from the catalog.
    ui.click_recorded("terminal.tabs.menu");
    ui.settle();
    assert!(
        ui.visible("关闭工作区"),
        "terminal tabs menu should expose the real close-workspace action; tail: {:?}",
        ui.labels.iter().rev().take(30).collect::<Vec<_>>()
    );
    ui.left_exact("关闭工作区");
    ui.settle();
    assert!(
        !ui.has("终端 1"),
        "close workspace through terminal.tabs.menu returns to the catalog"
    );
    assert!(
        ui.visible("新建 SSH 连接"),
        "catalog toolbar is back after closing the workspace"
    );

    ui.open_host_more_menu();
    ui.left_exact("删除主机配置…");
    assert!(ui.visible("取消"));
    assert!(
        ui.has("当前没有打开的工作区在使用此配置"),
        "after close the dialog reports no open workspace"
    );
    ui.left_exact("删除主机配置");
    ui.settle();
    assert!(!ui.visible("取消"), "delete closes after workspace close");
    assert!(ui.has("已删除 SSH 主机配置"));
    let after = ui.db().load_config().unwrap();
    assert!(after.ssh_hosts.is_empty());
    assert_eq!(after.groups.len(), 1);
    assert_eq!(after.groups[0].id, group_id);
    assert_eq!(after.tags.len(), 1);
    assert_eq!(after.tags[0].id.as_str(), tag_id);
    assert_eq!(after.validate_tags(), Ok(()));
    assert_eq!(after.revision(), before_rev + 1);
    assert_eq!(
        ui.db().known_host_keys("127.0.0.1", server.port).unwrap(),
        trust_before,
        "host-key trust must remain after the deletion"
    );
}
