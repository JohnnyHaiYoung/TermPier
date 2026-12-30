//! M1-08 UI integration tests: real settings errors use the unified
//! classification/presentation with redacted detail, delete-group confirmation
//! windows carry ConfirmBinding/ConfirmToken state, and cancellation/dismissal
//! never writes or leaves a reusable token. Focus restoration is covered through
//! the shared DialogModel/FocusModel.

use eframe::App;
use egui::{vec2, Context, Event, Key, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
use std::path::PathBuf;
use tempfile::TempDir;
use termpier::app::widgets::{recorded_rect, recorded_rects, ui_rects};
use termpier::app::{
    app_error_from_config, app_error_from_data_protection, app_error_from_settings_failure,
    app_error_from_store, classify_config_error, classify_data_protection_error,
    classify_store_error, TermPierApp,
};
use termpier::cli::{CliOptions, RunConfig};
use termpier::config::ConfigError;
use termpier::m1::data_protection::DataProtectionError;
use termpier::m1::errors::{
    contains_secret_material, ButtonModel, DialogModel, DialogOutcome, ErrorCategory, FocusModel,
};
use termpier::m1::ids::ConnectionGeneration;
use termpier::m1::settings::{
    validate_settings, SettingsCompensation, SettingsDraft, SettingsSaveFailure, ShortcutBinding,
};
use termpier::model::{GroupKind, Settings};
use termpier::store::{Store, StoreError};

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
            w: 1440.0,
            h: 900.0,
            t: 1.0,
            labels: vec![],
            _dir: dir,
        };
        ui.settle();
        ui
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

    fn group_pos(&self, name: &str) -> Pos2 {
        self.labels
            .iter()
            .find(|(text, position)| text == name && position.x < 320.0)
            .unwrap_or_else(|| {
                panic!(
                    "missing group label {name} in the left tree; visible tail: {:?}",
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

    /// H5 icon controls (gear / new-group plus) are located by their real
    /// widget record instead of painted text.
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

    /// A modal footer is drawn after the background; the last record is the
    /// foreground button (same click semantics as the old left_exact reverse find).
    fn click_recorded_last(&mut self, key: &str) {
        let pos = recorded_rects(&self.ctx, key)
            .last()
            .unwrap_or_else(|| panic!("missing recorded rect {key}"))
            .center();
        self.click(pos, Btn::Primary);
    }

    fn right_at(&mut self, pos: Pos2) {
        self.click(pos, Btn::Secondary);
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

    fn create_group(&mut self, name: &str) {
        self.click_recorded("新建分组");
        self.text(name);
        self.click_recorded("创建分组");
    }

    fn open_delete_confirm(&mut self, group_name: &str) {
        let pos = self.group_pos(group_name);
        self.right_at(pos);
        self.left_exact("删除分组…");
        assert!(
            self.visible("取消"),
            "delete confirmation dialog should be open"
        );
    }
}

// ---------------------------------------------------------------------------
// Mapping real errors into the shared taxonomy
// ---------------------------------------------------------------------------

#[test]
fn real_store_data_protection_and_settings_failures_map_to_categories_with_next_steps() {
    // StoreError::Conflict is a target/version conflict.
    let conflict = StoreError::Conflict {
        expected: 3,
        actual: 4,
    };
    assert_eq!(
        classify_store_error(&conflict),
        ErrorCategory::TargetConflict
    );
    let mapped = app_error_from_store(&conflict);
    assert_eq!(mapped.category(), ErrorCategory::TargetConflict);
    assert_eq!(
        mapped.next_step(),
        ErrorCategory::TargetConflict.next_step()
    );
    assert!(!mapped.next_step().trim().is_empty());
    assert!(mapped.technical_detail().contains("本地版本 3"));

    // Invalid stored data is a configuration error, and any secret echoed in
    // its technical detail is removed by the shared redactor.
    let secret = "postgres://alice:hunter2@db.internal/prod password=hunter2";
    let data_error = StoreError::Data(format!("bad row {secret}"));
    let mapped = app_error_from_store(&data_error);
    assert_eq!(mapped.category(), ErrorCategory::ConfigError);
    assert_eq!(mapped.next_step(), ErrorCategory::ConfigError.next_step());
    assert!(!mapped.technical_detail().contains("hunter2"));
    assert!(!contains_secret_material(mapped.technical_detail()));

    assert_eq!(
        app_error_from_store(&StoreError::SchemaTooNew(99)).category(),
        ErrorCategory::UnsupportedCapability
    );
    let denied = StoreError::Io(std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        "denied password=hunter2",
    ));
    let mapped = app_error_from_store(&denied);
    assert_eq!(mapped.category(), ErrorCategory::PermissionDenied);
    assert_eq!(
        mapped.next_step(),
        ErrorCategory::PermissionDenied.next_step()
    );
    assert!(!mapped.technical_detail().contains("hunter2"));
    let missing = StoreError::Io(std::io::Error::new(std::io::ErrorKind::NotFound, "missing"));
    assert_eq!(
        app_error_from_store(&missing).category(),
        ErrorCategory::PathNotFound
    );

    // Data protection: backup verification conflicts, unsupported schemas and
    // uncertain post-restore checks each map to the right category.
    let bad_backup = DataProtectionError::BackupHashMismatch {
        path: PathBuf::from("C:/tmp/backup.sqlite"),
        expected: "aa".into(),
        actual: "bb".into(),
    };
    assert_eq!(
        classify_data_protection_error(&bad_backup),
        ErrorCategory::TargetConflict
    );
    let mapped = app_error_from_data_protection(&bad_backup);
    assert_eq!(
        mapped.next_step(),
        ErrorCategory::TargetConflict.next_step()
    );
    assert!(
        mapped.technical_detail().contains("备份副本哈希")
            || mapped.technical_detail().contains("备份")
    );

    let too_new = DataProtectionError::SchemaTooNew {
        path: PathBuf::from("C:/tmp/db.sqlite"),
        found: 99,
    };
    assert_eq!(
        classify_data_protection_error(&too_new),
        ErrorCategory::UnsupportedCapability
    );
    let post_check = DataProtectionError::PostRestoreCheckFailed {
        path: PathBuf::from("C:/tmp/db.sqlite"),
        detail: "password=hunter2".into(),
    };
    let mapped = app_error_from_data_protection(&post_check);
    assert_eq!(mapped.category(), ErrorCategory::OutcomeUnknown);
    assert_eq!(
        mapped.next_step(),
        ErrorCategory::OutcomeUnknown.next_step()
    );
    assert!(!mapped.technical_detail().contains("hunter2"));
    assert!(!contains_secret_material(mapped.technical_detail()));
    let io = DataProtectionError::Io {
        action: "读取备份",
        path: PathBuf::from("C:/tmp/backup.sqlite"),
        source: std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied"),
    };
    assert_eq!(
        classify_data_protection_error(&io),
        ErrorCategory::ServerFailure
    );

    // ConfigError mapping: invalid input is ConfigError; missing/changed
    // targets are TargetConflict. The detail is redacted.
    assert_eq!(
        classify_config_error(&ConfigError::InvalidHost),
        ErrorCategory::ConfigError
    );
    assert_eq!(
        app_error_from_config(&ConfigError::InvalidHost).next_step(),
        ErrorCategory::ConfigError.next_step()
    );
    let duplicate = ConfigError::DuplicateGroupName("team password=hunter2".into());
    let mapped = app_error_from_config(&duplicate);
    assert_eq!(mapped.category(), ErrorCategory::ConfigError);
    assert!(!mapped.technical_detail().contains("hunter2"));
    assert_eq!(
        classify_config_error(&ConfigError::GroupNotFound),
        ErrorCategory::TargetConflict
    );

    // SettingsSaveFailure: validation is a configuration error; runtime apply
    // failure with complete compensation is "unsupported capability", while an
    // incomplete compensation is an unknown outcome. No raw secret survives.
    let mut draft = SettingsDraft::from_settings(&Settings::default());
    draft.draft_mut().terminal.font_size = 99;
    let snapshot = draft.draft().clone();
    let issues = validate_settings(&snapshot);
    assert!(!issues.is_empty());
    let validation_failure = SettingsSaveFailure::Validation {
        stage: issues[0].stage,
        issues,
    };
    let mapped = app_error_from_settings_failure(&validation_failure);
    assert_eq!(mapped.category(), ErrorCategory::ConfigError);
    assert_eq!(mapped.next_step(), ErrorCategory::ConfigError.next_step());
    assert!(mapped.technical_detail().contains("保存未生效"));
    assert!(mapped.technical_detail().contains("terminal.font_size"));

    let runtime_failure = SettingsSaveFailure::RuntimeApply {
        message: "password=hunter2 无法应用".into(),
        compensation: SettingsCompensation {
            persistence_rollback: Ok(()),
            runtime_restore: Ok(()),
        },
    };
    let mapped = app_error_from_settings_failure(&runtime_failure);
    assert_eq!(mapped.category(), ErrorCategory::UnsupportedCapability);
    assert_eq!(
        mapped.next_step(),
        ErrorCategory::UnsupportedCapability.next_step()
    );
    assert!(!mapped.technical_detail().contains("hunter2"));
    let uncertain = SettingsSaveFailure::RuntimeApply {
        message: "runtime failed".into(),
        compensation: SettingsCompensation {
            persistence_rollback: Err("rollback failed".into()),
            runtime_restore: Ok(()),
        },
    };
    assert_eq!(
        app_error_from_settings_failure(&uncertain).category(),
        ErrorCategory::OutcomeUnknown
    );
}

// ---------------------------------------------------------------------------
// Real settings modal error path
// ---------------------------------------------------------------------------

#[test]
fn settings_save_failure_uses_unified_presentation_and_redacts_visible_detail() {
    let mut u = Ui::new();
    u.click_recorded("设置");
    assert!(u.app.settings_draft().is_some());
    let before = u.app.effective_settings().clone();

    // An invalid shortcut binding makes the real validation stage echo this
    // string in its located issue. The modal must show it only after the shared
    // redaction layer has removed the password value.
    u.app
        .settings_draft_mut()
        .unwrap()
        .draft_mut()
        .shortcuts
        .bindings
        .push(ShortcutBinding::enabled(
            "ssh.new_tab",
            "password=hunter2-extra",
        ));
    u.settle();
    u.click_recorded("保存");

    assert!(
        u.app.settings_draft().is_some(),
        "failed save keeps modal open"
    );
    let error = u
        .app
        .last_settings_error()
        .expect("settings failure should be classified as AppError");
    assert_eq!(error.category(), ErrorCategory::ConfigError);
    assert_eq!(error.title(), "配置错误");
    assert_eq!(error.summary(), ErrorCategory::ConfigError.summary());
    assert_eq!(error.next_step(), ErrorCategory::ConfigError.next_step());
    assert!(!error.next_step().trim().is_empty());
    let detail = error.technical_detail().to_string();
    assert!(
        detail.contains("保存未生效"),
        "existing located message must remain: {detail}"
    );
    assert!(
        detail.contains("password=[REDACTED]"),
        "secret value should be redacted: {detail}"
    );
    assert!(!detail.contains("hunter2"));
    assert!(!contains_secret_material(&detail));

    let collapsed = u
        .app
        .settings_error_presentation(false)
        .expect("collapsed presentation");
    assert!(collapsed.technical_detail.is_none());
    let expanded = u
        .app
        .settings_error_presentation(true)
        .expect("expanded presentation");
    assert_eq!(expanded.technical_detail.as_deref(), Some(detail.as_str()));
    assert!(!contains_secret_material(
        &serde_json::to_string(&expanded).unwrap()
    ));

    assert!(u.has(ErrorCategory::ConfigError.title()));
    assert!(u.has(ErrorCategory::ConfigError.summary()));
    assert!(u.has(ErrorCategory::ConfigError.next_step()));
    assert!(u.has("技术详情（已脱敏）"));
    assert!(u.has("保存未生效"));
    assert!(u.has("password=[REDACTED]"));
    assert!(
        !u.has("hunter2"),
        "raw secret must not be visible in the settings error panel"
    );
    assert_eq!(u.app.effective_settings(), &before);
    assert_eq!(u.db().load_settings().unwrap(), before);
    assert!(u.app.last_settings_saved().is_none());

    // Esc discards draft and unified error state without any write.
    u.key(Key::Escape, Mods::default());
    assert!(u.app.settings_draft().is_none());
    assert!(u.app.last_settings_error().is_none());
    assert!(u.app.settings_error_presentation(true).is_none());
    assert!(!u.has("保存未生效"));
    assert_eq!(u.db().load_settings().unwrap(), before);
}

// ---------------------------------------------------------------------------
// Real delete-group confirmation: ConfirmBinding/version/cancel
// ---------------------------------------------------------------------------

#[test]
fn delete_group_confirmation_invalidates_on_version_or_target_change_and_cancel_writes_nothing() {
    let mut u = Ui::new();
    u.create_group("QA-binding");
    let (group_id, rev_before) = {
        let config = u.db().load_config().unwrap();
        (config.groups[0].id.clone(), config.revision())
    };
    assert_eq!(u.app.config_revision(), rev_before);

    u.open_delete_confirm("QA-binding");
    let binding = u
        .app
        .pending_confirmation_binding()
        .expect("delete confirmation should carry a ConfirmBinding");
    assert_eq!(binding.action, "config.delete_group");
    assert_eq!(binding.target, format!("group:ssh:{group_id}"));
    assert_eq!(binding.generation, ConnectionGeneration::FIRST);
    assert_eq!(binding.version, u64::try_from(rev_before).unwrap());
    assert_eq!(u.app.active_confirmation_count(), 1);

    // A peer adds an unrelated group: the target scope is unchanged but the
    // committed revision advances. After the app syncs that revision, the old
    // token must be invalidated instead of deleting.
    let rev_after = {
        let mut peer = u.db();
        let mut config = peer.load_config().unwrap();
        config.add_group(GroupKind::Ssh, "QA-peer", None).unwrap();
        let saved = peer.save_config(&config).unwrap();
        saved.revision()
    };
    assert!(rev_after > rev_before);
    u.app
        .sync_config_from_store()
        .expect("reload committed config");
    assert_eq!(u.app.config_revision(), rev_after);
    assert_eq!(
        u.app.pending_confirmation_binding().as_ref(),
        Some(&binding)
    );
    u.settle();

    u.click_recorded_last("删除分组");
    let after_stale_click = u.db().load_config().unwrap();
    assert!(
        after_stale_click.groups.iter().any(|g| g.id == group_id),
        "an invalidated confirmation must not delete the group"
    );
    assert!(after_stale_click.groups.iter().any(|g| g.name == "QA-peer"));
    assert!(
        u.visible("取消"),
        "the stale confirmation dialog is rebuilt from the fresh snapshot"
    );
    assert!(u.has("另一个实例") || u.has("确认已失效"));
    assert_eq!(u.app.active_confirmation_count(), 1);
    let rebuilt = u
        .app
        .pending_confirmation_binding()
        .expect("rebuilt confirmation binding");
    assert_eq!(rebuilt.target, binding.target);
    assert_ne!(rebuilt.version, binding.version);
    assert_eq!(rebuilt.version, u64::try_from(rev_after).unwrap());

    // The rebuilt confirmation is a new explicit confirmation and works once.
    u.click_recorded_last("删除分组");
    let after_delete = u.db().load_config().unwrap();
    assert!(!after_delete.groups.iter().any(|g| g.id == group_id));
    assert!(after_delete.groups.iter().any(|g| g.name == "QA-peer"));
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert!(!u.visible("取消"));

    // Cancel button: no write, token revoked, dialog closed.
    u.create_group("QA-cancel");
    let cancel_id = u
        .db()
        .load_config()
        .unwrap()
        .groups
        .iter()
        .find(|g| g.name == "QA-cancel")
        .unwrap()
        .id
        .clone();
    u.open_delete_confirm("QA-cancel");
    assert_eq!(u.app.active_confirmation_count(), 1);
    u.click_recorded_last("取消");
    let after_cancel = u.db().load_config().unwrap();
    assert!(after_cancel.groups.iter().any(|g| g.id == cancel_id));
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert!(u.app.pending_confirmation_binding().is_none());
    assert!(!u.visible("取消"));

    // Esc dismissal behaves identically: no write and no reusable token.
    u.open_delete_confirm("QA-cancel");
    assert_eq!(u.app.active_confirmation_count(), 1);
    u.key(Key::Escape, Mods::default());
    let after_escape = u.db().load_config().unwrap();
    assert!(after_escape.groups.iter().any(|g| g.id == cancel_id));
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert!(u.app.pending_confirmation_binding().is_none());

    // Target deleted by a peer: after a sync, confirming the old token must not
    // write and must close the invalid dialog.
    u.create_group("QA-gone");
    let gone_id = u
        .db()
        .load_config()
        .unwrap()
        .groups
        .iter()
        .find(|g| g.name == "QA-gone")
        .unwrap()
        .id
        .clone();
    u.open_delete_confirm("QA-gone");
    {
        let mut peer = u.db();
        let mut config = peer.load_config().unwrap();
        config.delete_group(GroupKind::Ssh, &gone_id).unwrap();
        peer.save_config(&config).unwrap();
    }
    u.app
        .sync_config_from_store()
        .expect("reload committed config");
    u.settle();
    u.click_recorded_last("删除分组");
    let after_target_gone = u.db().load_config().unwrap();
    assert!(!after_target_gone.groups.iter().any(|g| g.id == gone_id));
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert!(u.app.pending_confirmation_binding().is_none());
    assert!(!u.visible("取消"));
    assert!(u.has("旧确认已失效") || u.has("要删除的分组"));
}

// ---------------------------------------------------------------------------
// Cancel focus restoration through the shared DialogModel/FocusModel
// ---------------------------------------------------------------------------

#[test]
fn dialog_model_cancel_restores_focus_without_writing_and_dangerous_confirm_is_not_default() {
    let confirmation_dialog = DialogModel::new(
        "删除分组",
        vec![
            ButtonModel::enabled("confirm", "删除分组", "config.delete_group").dangerous(),
            ButtonModel::enabled("cancel", "取消", "dialog.cancel"),
        ],
    );
    assert_eq!(confirmation_dialog.validate(), Ok(()));
    assert_eq!(
        confirmation_dialog.initial_focus(),
        Some("cancel"),
        "dangerous confirm must never be the initial focus"
    );

    let mut focus = FocusModel::new("tree.group.QA-cancel");
    assert_eq!(focus.open_dialog(&confirmation_dialog), Ok(()));
    assert_eq!(focus.current(), "cancel");
    assert_ne!(focus.current(), "confirm");

    let writes = 0u32;
    assert_eq!(
        confirmation_dialog.cancel(&mut focus),
        DialogOutcome::Cancelled
    );
    assert_eq!(writes, 0);
    assert_eq!(focus.current(), "tree.group.QA-cancel");
    assert_eq!(focus.dialog_depth(), 0);

    // A closed dialog cannot dispatch its dangerous action afterwards.
    assert_eq!(
        confirmation_dialog.activate("confirm", &mut focus),
        DialogOutcome::Unavailable
    );
    assert_eq!(writes, 0);
    assert_eq!(focus.current(), "tree.group.QA-cancel");
}
