//! M1-06 focused integration tests: ten-section settings draft and save pipeline.
//!
//! Every test uses an injected mock host; no real user configuration, database
//! or runtime state is touched.

use termpier::m1::settings::*;
use termpier::model::{Settings, ThemeSetting};

fn all_ten_modified() -> SettingsSnapshot {
    let mut s = SettingsSnapshot::default();

    s.appearance.theme = ThemeSetting::Dark;
    s.appearance.ui_scale_percent = 110;
    s.appearance.reduce_motion = true;

    s.terminal.font_size = 18;
    s.terminal.scrollback_lines = 5_000;

    s.colors_highlight.dark_scheme = "ocean-dark".into();
    s.colors_highlight.light_scheme = "paper-light".into();
    s.colors_highlight.highlight_enabled = true;
    s.colors_highlight.custom_rules = vec![HighlightRule {
        name: "错误关键字".into(),
        keywords: vec!["panic".into(), "ERROR".into()],
        color: HighlightColor::Red,
        enabled: true,
    }];

    s.connection.keepalive_secs = 60;
    s.connection.reconnect_on_disconnect = true;
    s.connection.reconnect_max_attempts = 4;
    s.connection.independent_channel_identity = false;
    s.connection.external_launch_policy = ExternalLaunchPolicy::Ignore;

    s.ssh.show_hidden_files = true;
    s.ssh.hosts_recent_first = true;
    s.ssh.monitor_sample_interval_ms = 1_000;
    s.ssh.follow_directory = false;
    s.ssh.capture_pwd_xedit = true;
    s.ssh.transfer_concurrency = 6;
    s.ssh.per_connection_transfer_limit = 4;
    s.ssh.compress_upload_default = true;

    s.local_terminal.shell = LocalShell::Custom("pwsh.exe".into());
    s.local_terminal.default_directory = "C:\\Users\\demo\\projects".into();
    s.local_terminal.close_on_exit = false;

    s.shortcuts.bindings = vec![
        ShortcutBinding::enabled("settings.open", "Ctrl+Comma"),
        ShortcutBinding::enabled("terminal.new", "Ctrl+Shift+T"),
    ];

    s.security.app_lock_enabled = true;
    s.security.app_lock_timeout_minutes = 10;
    s.security.redact_details_by_default = false;

    s.data.recent_history_limit = 50;
    s.data.include_addresses_in_export = true;
    s.data.include_notes_in_export = true;

    s.about.show_build_details = true;
    s.about.show_dependency_licenses = true;

    s
}

/// In-memory substitute for the persistence layer, runtime and event sink.
/// It records the callback order and verifies the state seen by each callback.
struct MockHost {
    persisted: SettingsSnapshot,
    runtime: SettingsSnapshot,
    log: Vec<&'static str>,
    events: Vec<SettingsSavedEvent>,
    fail_persist_once: bool,
    fail_apply_once: bool,
    fail_rollback: bool,
    fail_restore: bool,
}

impl MockHost {
    fn new(baseline: &SettingsSnapshot) -> Self {
        Self {
            persisted: baseline.clone(),
            runtime: baseline.clone(),
            log: Vec::new(),
            events: Vec::new(),
            fail_persist_once: false,
            fail_apply_once: false,
            fail_rollback: false,
            fail_restore: false,
        }
    }

    fn with_persist_failure(mut self) -> Self {
        self.fail_persist_once = true;
        self
    }

    fn with_one_apply_failure(mut self) -> Self {
        self.fail_apply_once = true;
        self
    }

    fn with_rollback_failure(mut self) -> Self {
        self.fail_rollback = true;
        self
    }

    fn with_restore_failure(mut self) -> Self {
        self.fail_restore = true;
        self
    }
}

impl SettingsCallbacks for MockHost {
    fn persist_transaction(
        &mut self,
        previous: &SettingsSnapshot,
        next: &SettingsSnapshot,
    ) -> Result<(), String> {
        self.log.push("persist");
        assert_eq!(
            self.persisted, *previous,
            "persistence must start from the effective baseline"
        );
        if self.fail_persist_once {
            self.fail_persist_once = false;
            return Err("simulated disk full".into());
        }
        self.persisted = next.clone();
        Ok(())
    }

    fn rollback_persistence(
        &mut self,
        previous: &SettingsSnapshot,
        failed_next: &SettingsSnapshot,
    ) -> Result<(), String> {
        self.log.push("rollback_persistence");
        assert_eq!(
            self.persisted, *failed_next,
            "rollback must see the persisted attempt it is compensating"
        );
        if self.fail_rollback {
            return Err("simulated rollback failure".into());
        }
        self.persisted = previous.clone();
        Ok(())
    }

    fn apply_runtime(
        &mut self,
        _previous: &SettingsSnapshot,
        next: &SettingsSnapshot,
    ) -> Result<(), String> {
        self.log.push("apply");
        if self.fail_apply_once {
            self.fail_apply_once = false;
            // Simulate a partially applied runtime configuration; compensation
            // must restore the old snapshot explicitly.
            self.runtime = next.clone();
            return Err("simulated runtime rejection".into());
        }
        self.runtime = next.clone();
        Ok(())
    }

    fn restore_runtime(
        &mut self,
        previous: &SettingsSnapshot,
        _failed_next: &SettingsSnapshot,
    ) -> Result<(), String> {
        self.log.push("restore_runtime");
        if self.fail_restore {
            return Err("simulated runtime restore failure".into());
        }
        self.runtime = previous.clone();
        Ok(())
    }

    fn emit_saved(&mut self, event: &SettingsSavedEvent) {
        self.log.push("saved");
        assert_eq!(
            self.persisted, event.snapshot,
            "saved event must only observe committed persistence"
        );
        assert_eq!(
            self.runtime, event.snapshot,
            "saved event must only observe an applied runtime"
        );
        self.events.push(event.clone());
    }
}

fn expect_validation(outcome: &SettingsSaveOutcome) -> (SettingsValidationStage, &[SettingsIssue]) {
    let failure = outcome
        .failure()
        .unwrap_or_else(|| panic!("expected a failed save, got {outcome:?}"));
    match failure {
        SettingsSaveFailure::Validation { stage, issues } => (*stage, issues.as_slice()),
        other => panic!("expected validation failure, got {other:?}"),
    }
}

#[test]
fn section_catalog_lists_ten_stable_categories() {
    let expected_labels = [
        "外观",
        "终端",
        "配色与高亮",
        "连接",
        "SSH",
        "本地终端",
        "快捷键",
        "安全",
        "数据",
        "关于",
    ];
    assert_eq!(SettingsSection::ALL.len(), 10);
    for (index, section) in SettingsSection::ALL.into_iter().enumerate() {
        assert_eq!(section.index(), index);
        assert_eq!(section.label(), expected_labels[index]);
        assert_eq!(SettingsSection::from_slug(section.slug()), Some(section));
        assert_eq!(section.to_string(), expected_labels[index]);
        let json = serde_json::to_string(&section).unwrap();
        assert_eq!(json, format!("\"{}\"", section.slug()));
        let decoded: SettingsSection = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, section);
    }
    assert_eq!(SettingsSection::from_slug("unknown"), None);
    assert_eq!(
        SettingsSection::from_slug("colors_highlight"),
        Some(SettingsSection::ColorsHighlight)
    );
    let mut slugs: Vec<&str> = SettingsSection::ALL.iter().map(|s| s.slug()).collect();
    slugs.sort_unstable();
    slugs.dedup();
    assert_eq!(slugs.len(), 10, "slugs must be unique");
    assert_eq!(HighlightColor::ALL.len(), 11);
    assert_eq!(ExternalLaunchPolicy::ALL.len(), 3);
}

#[test]
fn legacy_settings_fields_roundtrip_and_draft_starts_from_effective() {
    let legacy = Settings {
        theme: ThemeSetting::Light,
        terminal_font_size: 17,
        show_hidden_files: true,
        ssh_keepalive_secs: 45,
        hosts_recent_first: true,
    };
    let snapshot = SettingsSnapshot::from_settings(&legacy);
    assert_eq!(snapshot.appearance.theme, ThemeSetting::Light);
    assert_eq!(snapshot.terminal.font_size, 17);
    assert_eq!(snapshot.connection.keepalive_secs, 45);
    assert!(snapshot.ssh.show_hidden_files);
    assert!(snapshot.ssh.hosts_recent_first);
    assert_eq!(snapshot.to_settings(), legacy);
    assert_eq!(SettingsSnapshot::from(&legacy), snapshot);
    assert_eq!(SettingsSnapshot::from(legacy.clone()), snapshot);

    let mut draft = SettingsDraft::from_settings(&legacy);
    assert_eq!(draft.baseline(), &snapshot);
    assert_eq!(draft.effective(), &snapshot);
    assert_eq!(draft.draft(), &snapshot);
    assert!(!draft.dirty());
    assert!(draft.dirty_sections().is_empty());
    assert!(draft.errors().is_empty());
    assert!(draft.last_failure().is_none());
    assert_eq!(
        draft.section(SettingsSection::Appearance),
        SectionValues::Appearance(snapshot.appearance.clone())
    );
    assert_eq!(
        draft.baseline_section(SettingsSection::Terminal),
        SectionValues::Terminal(snapshot.terminal.clone())
    );
    assert!(draft.validate());

    let default_snapshot = SettingsSnapshot::default();
    assert_eq!(default_snapshot.to_settings(), Settings::default());
    assert_eq!(
        SettingsSnapshot::from_settings(&Settings::default()),
        default_snapshot
    );
    assert!(validate_settings(&default_snapshot).is_empty());
}

#[test]
fn full_ten_section_draft_is_dirty_valid_saved_and_serializable() {
    let baseline = SettingsSnapshot::default();
    let edited = all_ten_modified();
    assert!(
        validate_settings(&edited).is_empty(),
        "test fixture must satisfy all validation stages: {:?}",
        validate_settings(&edited)
    );

    let mut draft = SettingsDraft::new(&baseline);
    let mut host = MockHost::new(&baseline);
    assert_eq!(draft.save(&mut host), SettingsSaveOutcome::NoChanges);
    assert!(host.log.is_empty());
    assert!(!draft.dirty());

    *draft.draft_mut() = edited.clone();
    assert!(draft.dirty());
    assert_eq!(draft.dirty_sections(), SettingsSection::ALL.to_vec());
    for section in SettingsSection::ALL {
        assert!(
            draft.section_dirty(section),
            "{section:?} must participate in the dirty draft"
        );
        assert_eq!(draft.section(section), edited.section(section));
    }

    assert!(draft.validate());
    let outcome = draft.save(&mut host);
    let event = match outcome {
        SettingsSaveOutcome::Saved(event) => event,
        other => panic!("expected saved, got {other:?}"),
    };
    assert_eq!(event.revision, 1);
    assert_eq!(event.snapshot, edited);
    assert_eq!(host.log, vec!["persist", "apply", "saved"]);
    assert_eq!(host.persisted, edited);
    assert_eq!(host.runtime, edited);
    assert_eq!(host.events, vec![event.clone()]);
    assert_eq!(draft.baseline(), &edited);
    assert_eq!(draft.effective(), &edited);
    assert_eq!(draft.draft(), &edited);
    assert!(!draft.dirty());
    assert!(draft.errors().is_empty());
    assert!(draft.last_failure().is_none());
    assert_eq!(draft.save_revision(), 1);

    // Repeated submission is a no-op: no duplicate persistence or event.
    assert_eq!(draft.save(&mut host), SettingsSaveOutcome::NoChanges);
    assert_eq!(host.log, vec!["persist", "apply", "saved"]);
    assert_eq!(host.events.len(), 1);

    // The full ten-section snapshot round-trips through JSON. Transient UI
    // fields are absent from that representation.
    let json = serde_json::to_string(&edited).unwrap();
    let decoded: SettingsSnapshot = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded, edited);
    assert!(!json.contains("search_query"));
    assert!(!json.contains("preview_text"));
    assert!(!json.contains("scroll_offsets"));
}

#[test]
fn structural_validation_keeps_full_draft_and_retry_succeeds() {
    let baseline = SettingsSnapshot::default();
    let mut invalid = all_ten_modified();
    invalid.terminal.font_size = 99;
    invalid.data.recent_history_limit = 101;
    let before = invalid.clone();

    let mut draft = SettingsDraft::new(&baseline);
    *draft.draft_mut() = invalid;
    let mut host = MockHost::new(&baseline);
    let outcome = draft.save(&mut host);
    assert!(!outcome.is_saved());
    let (stage, issues) = expect_validation(&outcome);
    assert_eq!(stage, SettingsValidationStage::Structure);
    assert_eq!(issues.len(), 2);
    assert!(issues
        .iter()
        .all(|issue| issue.stage == SettingsValidationStage::Structure));

    let font_issue = issues
        .iter()
        .find(|issue| issue.field == "terminal.font_size")
        .expect("font size error must be located by field path");
    assert_eq!(font_issue.section, SettingsSection::Terminal);
    assert_eq!(font_issue.code, "terminal.font_size.range");
    assert_eq!(font_issue.stage, SettingsValidationStage::Structure);
    assert!(font_issue.message.contains("10–24"));
    let data_issue = issues
        .iter()
        .find(|issue| issue.field == "data.recent_history_limit")
        .expect("recent history error must be located by field path");
    assert_eq!(data_issue.section, SettingsSection::Data);
    assert_eq!(data_issue.code, "data.recent_history_limit.range");

    assert_eq!(draft.errors(), issues);
    assert_eq!(
        draft.errors_in(SettingsSection::Terminal).count(),
        1,
        "only the terminal structural error belongs to the terminal section"
    );
    assert!(draft.last_failure().is_some());
    assert!(
        host.log.is_empty(),
        "validation failure must not call the host"
    );
    assert!(host.events.is_empty());
    assert_eq!(host.persisted, baseline);
    assert_eq!(host.runtime, baseline);
    assert_eq!(
        draft.draft(),
        &before,
        "the whole ten-section draft is retained"
    );
    assert_eq!(draft.baseline(), &baseline);
    assert!(draft.dirty());
    let message = outcome.message();
    assert!(message.contains("保存未生效"));
    assert!(message.contains("草稿已完整保留"));

    // Fix the located fields while keeping all other section edits; the
    // cached validation errors clear and the retry completes the pipeline.
    {
        let draft_snapshot = draft.draft_mut();
        draft_snapshot.terminal.font_size = 18;
        draft_snapshot.data.recent_history_limit = 50;
    }
    assert!(draft.validate());
    assert!(draft.errors().is_empty());
    assert!(draft.last_failure().is_none());
    let outcome = draft.save(&mut host);
    assert!(outcome.is_saved(), "unexpected retry outcome: {outcome:?}");
    assert_eq!(host.log, vec!["persist", "apply", "saved"]);
    assert_eq!(draft.baseline(), draft.draft());
    assert_eq!(draft.draft().appearance.theme, ThemeSetting::Dark);
    assert!(draft.draft().ssh.show_hidden_files);
    assert!(draft.draft().about.show_dependency_licenses);
}

#[test]
fn validation_order_is_structure_then_cross_field_then_shortcut_conflict() {
    let baseline = SettingsSnapshot::default();
    let mut invalid_cross = all_ten_modified();
    invalid_cross.connection.reconnect_on_disconnect = true;
    invalid_cross.connection.reconnect_max_attempts = 0;
    invalid_cross.ssh.transfer_concurrency = 2;
    invalid_cross.ssh.per_connection_transfer_limit = 4;
    invalid_cross.security.app_lock_enabled = true;
    invalid_cross.security.app_lock_timeout_minutes = 0;
    invalid_cross.shortcuts.bindings = vec![
        ShortcutBinding::enabled("settings.open", "Ctrl+Shift+P"),
        ShortcutBinding::enabled("terminal.new", "shift+ctrl+p"),
        ShortcutBinding::disabled("terminal.close", "Ctrl+Shift+P"),
    ];
    let before = invalid_cross.clone();

    let mut draft = SettingsDraft::new(&baseline);
    *draft.draft_mut() = invalid_cross;
    let mut host = MockHost::new(&baseline);

    // Structure passes; cross-field fails; shortcut conflict is not reached.
    assert!(!draft.validate());
    assert_eq!(draft.errors().len(), 3);
    assert!(draft
        .errors()
        .iter()
        .all(|issue| issue.stage == SettingsValidationStage::CrossField));
    let sections: Vec<SettingsSection> = draft.errors().iter().map(|issue| issue.section).collect();
    assert_eq!(
        sections,
        vec![
            SettingsSection::Connection,
            SettingsSection::Ssh,
            SettingsSection::Security
        ]
    );
    let reconnect_issue = draft
        .errors()
        .iter()
        .find(|issue| issue.field == "connection.reconnect_max_attempts")
        .unwrap();
    assert_eq!(
        reconnect_issue.code,
        "connection.reconnect.requires_attempts"
    );
    let transfer_issue = draft
        .errors()
        .iter()
        .find(|issue| issue.field == "ssh.per_connection_transfer_limit")
        .unwrap();
    assert_eq!(
        transfer_issue.code,
        "ssh.per_connection_limit.exceeds_concurrency"
    );
    let lock_issue = draft
        .errors()
        .iter()
        .find(|issue| issue.field == "security.app_lock_timeout_minutes")
        .unwrap();
    assert_eq!(lock_issue.code, "security.app_lock.requires_timeout");

    let outcome = draft.save(&mut host);
    let (stage, issues) = expect_validation(&outcome);
    assert_eq!(stage, SettingsValidationStage::CrossField);
    assert_eq!(issues, draft.errors());
    assert!(host.log.is_empty());
    assert_eq!(draft.draft(), &before);
    assert_eq!(draft.baseline(), &baseline);

    // Fix the cross-field conflicts; now the shortcut conflict is the only
    // (and final) failing stage. The disabled duplicate is ignored.
    {
        let draft_snapshot = draft.draft_mut();
        draft_snapshot.connection.reconnect_max_attempts = 3;
        draft_snapshot.ssh.per_connection_transfer_limit = 2;
        draft_snapshot.security.app_lock_timeout_minutes = 15;
    }
    assert!(!draft.validate());
    assert_eq!(draft.errors().len(), 1);
    let conflict = &draft.errors()[0];
    assert_eq!(conflict.stage, SettingsValidationStage::ShortcutConflict);
    assert_eq!(conflict.section, SettingsSection::Shortcuts);
    assert_eq!(conflict.field, "shortcuts.bindings[1].keys");
    assert_eq!(conflict.code, "shortcuts.conflict");
    assert!(conflict.message.contains("Ctrl+Shift+p"));
    assert!(conflict.message.contains("settings.open"));
    assert!(!draft.draft().shortcuts.bindings[2].enabled);

    let outcome = draft.save(&mut host);
    let (stage, issues) = expect_validation(&outcome);
    assert_eq!(stage, SettingsValidationStage::ShortcutConflict);
    assert_eq!(issues.len(), 1);
    assert!(host.log.is_empty());
    assert_eq!(draft.draft().shortcuts.bindings.len(), 3);
    assert_eq!(draft.draft().connection.reconnect_max_attempts, 3);

    // A structure error always masks both later stages, even if a conflict
    // would also be present.
    {
        let draft_snapshot = draft.draft_mut();
        draft_snapshot.shortcuts.bindings[1].enabled = true;
        draft_snapshot.connection.keepalive_secs = 3_601;
    }
    assert!(!draft.validate());
    assert!(draft
        .errors()
        .iter()
        .all(|issue| issue.stage == SettingsValidationStage::Structure));
    assert_eq!(draft.errors().len(), 1);

    // Repair the last structural error, then disable the conflicting binding.
    {
        let draft_snapshot = draft.draft_mut();
        draft_snapshot.connection.keepalive_secs = 60;
        draft_snapshot.shortcuts.bindings[1].enabled = false;
    }
    assert!(draft.validate());
    let outcome = draft.save(&mut host);
    assert!(outcome.is_saved(), "unexpected save outcome: {outcome:?}");
    assert_eq!(host.log, vec!["persist", "apply", "saved"]);
    assert_eq!(host.events.len(), 1);
    assert_eq!(&host.persisted, draft.draft());
    assert_eq!(&host.runtime, draft.draft());
    assert!(!draft.dirty());

    // Normalization is public for the eventual M1-07 action-registry bridge.
    assert_eq!(
        normalize_shortcut_chord("shift+ctrl+p").as_deref(),
        Some("Ctrl+Shift+p")
    );
    assert_eq!(
        normalize_shortcut_chord("Ctrl+Shift+P").as_deref(),
        Some("Ctrl+Shift+p")
    );
    assert!(normalize_shortcut_chord("Ctrl+Shift").is_none());
}

type Mutation = fn(&mut SettingsSnapshot);

#[test]
fn structural_rules_cover_every_non_about_section_and_locate_fields() {
    let cases: &[(&str, &str, Mutation)] = &[
        (
            "appearance.ui_scale_percent",
            "appearance.ui_scale.range",
            |s| s.appearance.ui_scale_percent = 151,
        ),
        ("terminal.font_size", "terminal.font_size.range", |s| {
            s.terminal.font_size = 9
        }),
        (
            "terminal.scrollback_lines",
            "terminal.scrollback_lines.choice",
            |s| s.terminal.scrollback_lines = 1234,
        ),
        (
            "colors_highlight.dark_scheme",
            "colors_highlight.scheme.invalid",
            |s| s.colors_highlight.dark_scheme = "  ".into(),
        ),
        (
            "colors_highlight.light_scheme",
            "colors_highlight.scheme.invalid",
            |s| s.colors_highlight.light_scheme = String::new(),
        ),
        (
            "colors_highlight.custom_rules",
            "colors_highlight.rules.too_many",
            |s| {
                s.colors_highlight.custom_rules = (0..17)
                    .map(|i| HighlightRule {
                        name: format!("rule-{i}"),
                        keywords: vec!["ok".into()],
                        color: HighlightColor::Cyan,
                        enabled: true,
                    })
                    .collect();
            },
        ),
        (
            "colors_highlight.custom_rules[0].name",
            "colors_highlight.rule_name.invalid",
            |s| {
                s.colors_highlight.custom_rules = vec![HighlightRule {
                    name: " ".into(),
                    keywords: vec!["ok".into()],
                    color: HighlightColor::Red,
                    enabled: true,
                }];
            },
        ),
        (
            "colors_highlight.custom_rules[0].keywords",
            "colors_highlight.keywords.count",
            |s| {
                s.colors_highlight.custom_rules = vec![HighlightRule {
                    name: "rule".into(),
                    keywords: vec![],
                    color: HighlightColor::Red,
                    enabled: true,
                }];
            },
        ),
        (
            "colors_highlight.custom_rules[0].keywords",
            "colors_highlight.keywords.count",
            |s| {
                s.colors_highlight.custom_rules = vec![HighlightRule {
                    name: "rule".into(),
                    keywords: (0..25).map(|i| format!("kw{i}")).collect(),
                    color: HighlightColor::Red,
                    enabled: true,
                }];
            },
        ),
        (
            "colors_highlight.custom_rules[0].keywords[1]",
            "colors_highlight.keyword.invalid",
            |s| {
                s.colors_highlight.custom_rules = vec![HighlightRule {
                    name: "rule".into(),
                    keywords: vec!["ok".into(), " ".into()],
                    color: HighlightColor::Red,
                    enabled: true,
                }];
            },
        ),
        (
            "connection.keepalive_secs",
            "connection.keepalive.range",
            |s| s.connection.keepalive_secs = 3_601,
        ),
        (
            "connection.reconnect_max_attempts",
            "connection.reconnect_attempts.range",
            |s| s.connection.reconnect_max_attempts = 11,
        ),
        (
            "ssh.monitor_sample_interval_ms",
            "ssh.monitor_interval.range",
            |s| s.ssh.monitor_sample_interval_ms = 499,
        ),
        (
            "ssh.transfer_concurrency",
            "ssh.transfer_concurrency.range",
            |s| s.ssh.transfer_concurrency = 0,
        ),
        (
            "ssh.per_connection_transfer_limit",
            "ssh.per_connection_limit.range",
            |s| s.ssh.per_connection_transfer_limit = 9,
        ),
        (
            "local_terminal.shell",
            "local_terminal.shell.invalid",
            |s| s.local_terminal.shell = LocalShell::Custom("  ".into()),
        ),
        (
            "local_terminal.default_directory",
            "local_terminal.default_directory.invalid",
            |s| s.local_terminal.default_directory = "bad\0path".into(),
        ),
        (
            "shortcuts.bindings[0].action_id",
            "shortcuts.action_id.invalid",
            |s| s.shortcuts.bindings = vec![ShortcutBinding::enabled(" ", "Ctrl+P")],
        ),
        (
            "shortcuts.bindings[0].keys",
            "shortcuts.keys.invalid",
            |s| {
                s.shortcuts.bindings = vec![ShortcutBinding::enabled("settings.open", " ")];
            },
        ),
        (
            "shortcuts.bindings[0].keys",
            "shortcuts.keys.unparseable",
            |s| {
                s.shortcuts.bindings =
                    vec![ShortcutBinding::enabled("settings.open", "Ctrl+Shift")];
            },
        ),
        (
            "shortcuts.bindings[4].action_id",
            "shortcuts.bindings.limit",
            |s| {
                s.shortcuts.bindings = (0..5)
                    .map(|i| ShortcutBinding::enabled("settings.open", format!("Ctrl+{i}")))
                    .collect();
            },
        ),
        (
            "security.app_lock_timeout_minutes",
            "security.app_lock_timeout.range",
            |s| s.security.app_lock_timeout_minutes = 481,
        ),
        (
            "data.recent_history_limit",
            "data.recent_history_limit.range",
            |s| s.data.recent_history_limit = 101,
        ),
    ];

    for (field, code, mutate) in cases {
        let mut snapshot = SettingsSnapshot::default();
        mutate(&mut snapshot);
        let issues = validate_structure(&snapshot);
        assert!(
            issues
                .iter()
                .any(|issue| issue.field == *field && issue.code == *code),
            "missing structural issue {field} / {code}: {issues:#?}"
        );
        assert!(issues
            .iter()
            .all(|issue| issue.stage == SettingsValidationStage::Structure));
        assert!(issues
            .iter()
            .all(|issue| issue.section.slug() == field.split('.').next().unwrap()));
    }
    assert!(validate_structure(&SettingsSnapshot::default()).is_empty());
    assert!(validate_structure(&all_ten_modified()).is_empty());
}

#[test]
fn cross_field_rules_report_conflicts_and_leave_unrelated_states_valid() {
    let mut reconnect = SettingsSnapshot::default();
    reconnect.connection.reconnect_on_disconnect = true;
    reconnect.connection.reconnect_max_attempts = 0;
    let issues = validate_cross_field(&reconnect);
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].section, SettingsSection::Connection);
    assert_eq!(issues[0].field, "connection.reconnect_max_attempts");
    assert_eq!(issues[0].code, "connection.reconnect.requires_attempts");
    assert_eq!(issues[0].stage, SettingsValidationStage::CrossField);
    assert!(issues[0].message.contains("1–10"));

    let mut transfer = SettingsSnapshot::default();
    transfer.ssh.transfer_concurrency = 2;
    transfer.ssh.per_connection_transfer_limit = 4;
    let issues = validate_cross_field(&transfer);
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].section, SettingsSection::Ssh);
    assert_eq!(issues[0].field, "ssh.per_connection_transfer_limit");
    assert_eq!(
        issues[0].code,
        "ssh.per_connection_limit.exceeds_concurrency"
    );
    assert!(issues[0].message.contains("全局传输并发"));

    let mut lock = SettingsSnapshot::default();
    lock.security.app_lock_enabled = true;
    lock.security.app_lock_timeout_minutes = 0;
    let issues = validate_cross_field(&lock);
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].section, SettingsSection::Security);
    assert_eq!(issues[0].field, "security.app_lock_timeout_minutes");
    assert_eq!(issues[0].code, "security.app_lock.requires_timeout");
    assert!(issues[0].message.contains("应用锁"));

    assert!(validate_cross_field(&SettingsSnapshot::default()).is_empty());
    // Disabled features may keep an irrelevant timeout/attempt value.
    let mut disabled = SettingsSnapshot::default();
    disabled.security.app_lock_timeout_minutes = 0;
    disabled.connection.reconnect_max_attempts = 0;
    assert!(validate_cross_field(&disabled).is_empty());

    // Structure failures mask cross-field failures in the full validation.
    let mut both = SettingsSnapshot::default();
    both.terminal.font_size = 99;
    both.connection.reconnect_on_disconnect = true;
    both.connection.reconnect_max_attempts = 0;
    let issues = validate_settings(&both);
    assert!(issues
        .iter()
        .all(|issue| issue.stage == SettingsValidationStage::Structure));
}

#[test]
fn persistence_failure_skips_runtime_and_retry_can_succeed() {
    let baseline = SettingsSnapshot::default();
    let edited = all_ten_modified();
    let mut draft = SettingsDraft::new(&baseline);
    *draft.draft_mut() = edited.clone();
    let mut host = MockHost::new(&baseline).with_persist_failure();

    let outcome = draft.save(&mut host);
    assert!(!outcome.is_saved());
    let failure = outcome.failure().expect("expected save failure");
    match failure {
        SettingsSaveFailure::Persistence { message } => {
            assert!(message.contains("simulated disk full"));
        }
        other => panic!("expected persistence failure, got {other:?}"),
    }
    assert!(failure.compensation().is_none());
    assert_eq!(host.log, vec!["persist"]);
    assert!(host.events.is_empty());
    assert_eq!(
        host.persisted, baseline,
        "failed transaction changed nothing"
    );
    assert_eq!(host.runtime, baseline, "runtime was never applied");
    assert_eq!(draft.draft(), &edited, "the whole draft is retained");
    assert_eq!(draft.baseline(), &baseline);
    assert_eq!(draft.effective(), &baseline);
    assert!(draft.dirty());
    assert!(draft.errors().is_empty());
    assert!(draft.last_failure().is_some());
    let message = outcome.message();
    assert!(message.contains("保存未生效"));
    assert!(message.contains("草稿均已保留"));

    // Retry with the same draft succeeds and emits exactly one event.
    let outcome = draft.save(&mut host);
    assert!(outcome.is_saved(), "unexpected retry outcome: {outcome:?}");
    assert_eq!(host.log, vec!["persist", "persist", "apply", "saved"]);
    assert_eq!(host.events.len(), 1);
    assert_eq!(draft.baseline(), &edited);
    assert!(!draft.dirty());
    assert!(draft.last_failure().is_none());
    assert_eq!(host.persisted, edited);
    assert_eq!(host.runtime, edited);
}

#[test]
fn runtime_apply_failure_rolls_back_both_and_never_emits_saved() {
    let baseline = SettingsSnapshot::default();
    let edited = all_ten_modified();
    let mut draft = SettingsDraft::new(&baseline);
    *draft.draft_mut() = edited.clone();
    let mut host = MockHost::new(&baseline).with_one_apply_failure();

    let outcome = draft.save(&mut host);
    assert!(!outcome.is_saved());
    let failure = outcome.failure().expect("expected runtime failure");
    let (cause, compensation) = match failure {
        SettingsSaveFailure::RuntimeApply {
            message,
            compensation,
        } => (message.as_str(), compensation),
        other => panic!("expected runtime failure, got {other:?}"),
    };
    assert!(cause.contains("simulated runtime rejection"));
    assert!(compensation.fully_succeeded());
    assert!(compensation.persistence_rollback.is_ok());
    assert!(compensation.runtime_restore.is_ok());

    // Persist -> apply(fail) -> rollback persistence -> restore runtime; no
    // saved event is emitted before (or after) compensation in this failure.
    assert_eq!(
        host.log,
        vec![
            "persist",
            "apply",
            "rollback_persistence",
            "restore_runtime"
        ]
    );
    assert!(host.events.is_empty());
    assert_eq!(host.persisted, baseline, "persistence rolled back");
    assert_eq!(host.runtime, baseline, "partially applied runtime restored");
    assert_eq!(draft.draft(), &edited, "the whole draft is retained");
    assert_eq!(draft.baseline(), &baseline, "effective baseline unchanged");
    assert_eq!(draft.effective(), &baseline);
    assert!(draft.dirty());
    assert!(draft.errors().is_empty());
    assert!(matches!(
        draft.last_failure(),
        Some(SettingsSaveFailure::RuntimeApply { .. })
    ));
    let message = outcome.message();
    assert!(message.contains("保存未完整生效"));
    assert!(message.contains("已回滚持久化并恢复运行时旧配置"));
    assert!(message.contains("草稿已保留"));

    // Retrying the same draft (after the one-shot runtime fault clears) works.
    let outcome = draft.save(&mut host);
    let event = match outcome {
        SettingsSaveOutcome::Saved(event) => event,
        other => panic!("expected saved retry, got {other:?}"),
    };
    assert_eq!(
        host.log,
        vec![
            "persist",
            "apply",
            "rollback_persistence",
            "restore_runtime",
            "persist",
            "apply",
            "saved"
        ]
    );
    assert_eq!(event.revision, 1);
    assert_eq!(event.snapshot, edited);
    assert_eq!(host.events, vec![event.clone()]);
    assert_eq!(host.persisted, edited);
    assert_eq!(host.runtime, edited);
    assert_eq!(draft.baseline(), &edited);
    assert!(!draft.dirty());
    assert!(draft.last_failure().is_none());
}

#[test]
fn incomplete_compensation_is_reported_and_never_fakes_success() {
    let baseline = SettingsSnapshot::default();
    let edited = all_ten_modified();
    let mut draft = SettingsDraft::new(&baseline);
    *draft.draft_mut() = edited.clone();
    let mut host = MockHost::new(&baseline)
        .with_one_apply_failure()
        .with_rollback_failure();

    let outcome = draft.save(&mut host);
    assert!(!outcome.is_saved());
    let failure = outcome.failure().expect("expected runtime failure");
    let compensation = failure
        .compensation()
        .expect("runtime apply failure must carry compensation details");
    assert!(!compensation.fully_succeeded());
    assert_eq!(
        compensation.persistence_rollback.as_ref().unwrap_err(),
        "simulated rollback failure"
    );
    assert!(compensation.runtime_restore.is_ok());

    // Restore is still attempted after rollback failed; no saved event fires.
    assert_eq!(
        host.log,
        vec![
            "persist",
            "apply",
            "rollback_persistence",
            "restore_runtime"
        ]
    );
    assert!(host.events.is_empty());
    assert_eq!(
        host.persisted, edited,
        "failed rollback leaves the new snapshot persisted"
    );
    assert_eq!(
        host.runtime, baseline,
        "runtime restore still completed after the rollback error"
    );
    assert_eq!(draft.baseline(), &baseline);
    assert_eq!(draft.draft(), &edited);
    assert!(draft.dirty());
    assert!(draft.last_failure().is_some());
    let message = outcome.message();
    assert!(message.contains("保存未完整生效"));
    assert!(message.contains("补偿未完成"));
    assert!(message.contains("重启应用"));
    assert!(message.contains("草稿已保留"));
    assert!(matches!(failure, SettingsSaveFailure::RuntimeApply { .. }));
}

#[test]
fn runtime_restore_failure_is_also_exposed_as_incomplete_compensation() {
    let baseline = SettingsSnapshot::default();
    let edited = all_ten_modified();
    let mut draft = SettingsDraft::new(&baseline);
    *draft.draft_mut() = edited.clone();
    let mut host = MockHost::new(&baseline)
        .with_one_apply_failure()
        .with_restore_failure();

    let outcome = draft.save(&mut host);
    let failure = outcome.failure().expect("expected runtime failure");
    let compensation = failure.compensation().unwrap();
    assert!(!compensation.fully_succeeded());
    assert!(compensation.persistence_rollback.is_ok());
    assert_eq!(
        compensation.runtime_restore.as_ref().unwrap_err(),
        "simulated runtime restore failure"
    );
    assert_eq!(
        host.log,
        vec![
            "persist",
            "apply",
            "rollback_persistence",
            "restore_runtime"
        ]
    );
    assert!(host.events.is_empty());
    assert_eq!(host.persisted, baseline);
    assert_eq!(
        host.runtime, edited,
        "failed restore leaves runtime partially applied"
    );
    assert!(outcome.message().contains("补偿未完成"));
    assert!(draft.dirty());
}

#[test]
fn cancel_escape_and_close_discard_without_touching_effective_or_emitting() {
    let baseline = all_ten_modified();
    for reason in [
        SettingsDismissReason::Cancel,
        SettingsDismissReason::Escape,
        SettingsDismissReason::CloseWindow,
    ] {
        let mut draft = SettingsDraft::new(&baseline);
        let mut changed = baseline.clone();
        changed.terminal.font_size = 22;
        changed.about.show_build_details = !changed.about.show_build_details;
        changed.shortcuts.bindings.clear();
        *draft.draft_mut() = changed;
        draft.ui_mut().search_query = "终端".into();
        draft.ui_mut().section_filter = Some(SettingsSection::Terminal);
        draft.ui_mut().preview_text = "字号预览".into();
        draft
            .ui_mut()
            .scroll_offsets
            .insert(SettingsSection::Terminal, 42.0);
        // Produce cached validation errors too; dismissal must clear them.
        draft.draft_mut().terminal.font_size = 99;
        assert!(!draft.validate());
        assert!(!draft.errors().is_empty());
        draft.draft_mut().terminal.font_size = 22;
        assert!(draft.dirty());

        let mut host = MockHost::new(&baseline);
        let outcome = match reason {
            SettingsDismissReason::Cancel => draft.cancel(),
            SettingsDismissReason::Escape => draft.escape(),
            SettingsDismissReason::CloseWindow => draft.close(),
        };
        assert_eq!(outcome.reason, reason);
        assert!(outcome.had_unsaved_changes);
        assert_eq!(draft.draft(), &baseline, "draft must be discarded");
        assert_eq!(draft.baseline(), &baseline, "effective config is unchanged");
        assert_eq!(draft.effective(), &baseline);
        assert!(!draft.dirty());
        assert!(draft.errors().is_empty());
        assert!(draft.last_failure().is_none());
        assert_eq!(draft.ui(), &SettingsUiState::default());
        assert!(
            host.log.is_empty(),
            "dismiss must not call persistence/runtime"
        );
        assert!(host.events.is_empty());
        assert_eq!(host.persisted, baseline);
        assert_eq!(host.runtime, baseline);

        // Saving after dismissal is a no-op and the reopened draft starts from
        // the effective baseline, not from the discarded draft.
        assert!(draft.validate());
        assert_eq!(draft.save(&mut host), SettingsSaveOutcome::NoChanges);
        assert!(host.log.is_empty());
        let reopened = draft.reopen();
        assert_eq!(reopened.baseline(), &baseline);
        assert_eq!(reopened.draft(), &baseline);
        assert!(!reopened.dirty());
        assert!(reopened.errors().is_empty());
        assert_eq!(reopened.ui(), &SettingsUiState::default());
    }

    // Dismissing a clean draft is still a no-op with no unsaved flag.
    let mut clean = SettingsDraft::new(&baseline);
    assert_eq!(
        clean.cancel(),
        SettingsDismissOutcome {
            reason: SettingsDismissReason::Cancel,
            had_unsaved_changes: false,
        }
    );
    assert_eq!(clean.draft(), &baseline);
}

#[test]
fn transient_ui_state_never_dirties_or_persists() {
    let baseline = SettingsSnapshot::default();
    let mut draft = SettingsDraft::new(&baseline);
    draft.ui_mut().search_query = "高亮".into();
    draft.ui_mut().section_filter = Some(SettingsSection::ColorsHighlight);
    draft.ui_mut().preview_text = "预览文本".into();
    draft
        .ui_mut()
        .scroll_offsets
        .insert(SettingsSection::ColorsHighlight, 123.5);
    assert!(!draft.dirty());
    assert!(draft.dirty_sections().is_empty());
    assert!(draft.validate());
    let mut host = MockHost::new(&baseline);
    assert_eq!(draft.save(&mut host), SettingsSaveOutcome::NoChanges);
    assert!(host.log.is_empty());
    assert_eq!(draft.draft(), &baseline);

    // Transient UI state survives an unrelated config save in memory, but is
    // absent from the persisted snapshot and from a reopened draft.
    draft.draft_mut().terminal.font_size = 16;
    let outcome = draft.save(&mut host);
    assert!(outcome.is_saved());
    assert_eq!(draft.ui().search_query, "高亮");
    assert_eq!(
        draft.ui().section_filter,
        Some(SettingsSection::ColorsHighlight)
    );
    assert_eq!(draft.ui().preview_text, "预览文本");
    let json = serde_json::to_string(draft.baseline()).unwrap();
    for transient in [
        "search_query",
        "section_filter",
        "preview_text",
        "scroll_offsets",
    ] {
        assert!(
            !json.contains(transient),
            "{transient} must not be persisted"
        );
    }
    draft.ui_mut().search_query.push_str("（临时）");
    assert!(!draft.dirty(), "UI state alone must never dirty the draft");
    let reopened = draft.reopen();
    assert_eq!(reopened.ui(), &SettingsUiState::default());
    assert_eq!(reopened.baseline(), draft.baseline());
    assert!(!reopened.dirty());
}

#[test]
fn restore_defaults_requires_confirmation_and_still_requires_save() {
    let baseline = all_ten_modified();
    let mut draft = SettingsDraft::new(&baseline);
    let mut host = MockHost::new(&baseline);

    let prompt = draft.request_restore_defaults(RestoreDefaultsScope::All);
    assert_eq!(prompt.scope(), RestoreDefaultsScope::All);
    assert_eq!(draft.draft(), &baseline, "request alone changes nothing");
    assert_eq!(draft.baseline(), &baseline);
    assert!(!draft.dirty());
    assert!(host.log.is_empty());

    // Any edit after the request makes the confirmation stale.
    draft.draft_mut().terminal.font_size = 20;
    match draft.confirm_restore_defaults(prompt) {
        Err(RestoreDefaultsError::StaleConfirmation {
            requested_at,
            current_revision,
        }) => {
            assert_eq!(requested_at, 0);
            assert_eq!(current_revision, draft.edit_revision());
        }
        other => panic!("expected stale confirmation, got {other:?}"),
    }
    assert_eq!(draft.draft().terminal.font_size, 20);
    assert_eq!(draft.baseline(), &baseline);

    // Confirmation tokens are bound to the drafting session too.
    let other_draft = SettingsDraft::new(&baseline);
    let foreign_prompt = other_draft.request_restore_defaults(RestoreDefaultsScope::All);
    assert_eq!(
        draft.confirm_restore_defaults(foreign_prompt),
        Err(RestoreDefaultsError::DifferentDraft)
    );
    assert_eq!(draft.draft().terminal.font_size, 20);

    // A fresh confirmation resets the draft, not the effective config.
    let prompt = draft.request_restore_defaults(RestoreDefaultsScope::All);
    let outcome = draft
        .confirm_restore_defaults(prompt)
        .expect("fresh confirmation must be accepted");
    assert_eq!(outcome.scope, RestoreDefaultsScope::All);
    assert!(outcome.changed);
    assert!(outcome.requires_save);
    assert_eq!(draft.draft(), &SettingsSnapshot::default());
    assert_eq!(draft.baseline(), &baseline, "effective config is untouched");
    assert_eq!(draft.effective(), &baseline);
    assert!(draft.dirty());
    assert_eq!(draft.dirty_sections(), SettingsSection::ALL.to_vec());
    assert!(host.log.is_empty(), "confirmation must not save");
    assert_eq!(host.persisted, baseline);
    assert_eq!(host.runtime, baseline);

    // Reusing the confirmation after it was applied is rejected.
    assert!(matches!(
        draft.confirm_restore_defaults(prompt),
        Err(RestoreDefaultsError::StaleConfirmation { .. })
    ));
    assert_eq!(draft.draft(), &SettingsSnapshot::default());

    // Defaults still need an explicit save; only then does effective change.
    let outcome = draft.save(&mut host);
    assert!(outcome.is_saved(), "unexpected save outcome: {outcome:?}");
    assert_eq!(host.log, vec!["persist", "apply", "saved"]);
    assert_eq!(host.persisted, SettingsSnapshot::default());
    assert_eq!(host.runtime, SettingsSnapshot::default());
    assert_eq!(draft.baseline(), &SettingsSnapshot::default());
    assert!(!draft.dirty());
    assert_eq!(host.events.len(), 1);
    assert_eq!(host.events[0].snapshot, SettingsSnapshot::default());
}

#[test]
fn restore_defaults_can_target_one_section_without_touching_others() {
    let baseline = all_ten_modified();
    let mut draft = SettingsDraft::new(&baseline);
    let prompt =
        draft.request_restore_defaults(RestoreDefaultsScope::Section(SettingsSection::Data));
    let outcome = draft.confirm_restore_defaults(prompt).unwrap();
    assert_eq!(
        outcome.scope,
        RestoreDefaultsScope::Section(SettingsSection::Data)
    );
    assert!(outcome.changed);
    assert!(outcome.requires_save);
    assert_eq!(draft.draft().data, DataSettings::default());
    assert_eq!(draft.dirty_sections(), vec![SettingsSection::Data]);
    for section in SettingsSection::ALL {
        if section != SettingsSection::Data {
            assert_eq!(
                draft.section(section),
                baseline.section(section),
                "{section:?} must not be reset by a Data-section confirmation"
            );
        }
    }
    assert_eq!(draft.baseline(), &baseline);
    assert!(draft.validate());
}

#[test]
fn successful_save_invalidates_an_outstanding_restore_confirmation() {
    let baseline = all_ten_modified();
    let mut draft = SettingsDraft::new(&baseline);
    let prompt = draft.request_restore_defaults(RestoreDefaultsScope::All);
    draft.draft_mut().terminal.font_size = 20;
    assert!(draft.validate());
    let mut host = MockHost::new(&baseline);
    assert!(draft.save(&mut host).is_saved());
    assert!(matches!(
        draft.confirm_restore_defaults(prompt),
        Err(RestoreDefaultsError::StaleConfirmation { .. })
    ));
    assert_eq!(draft.draft().terminal.font_size, 20);
    assert_eq!(draft.baseline(), draft.draft());
}

#[test]
fn section_accessors_and_set_section_edit_only_the_selected_section() {
    let baseline = SettingsSnapshot::default();
    let mut draft = SettingsDraft::new(&baseline);
    assert_eq!(
        draft.section(SettingsSection::Appearance),
        SectionValues::Appearance(AppearanceSettings::default())
    );
    assert!(!draft.set_section(
        SettingsSection::Appearance,
        SectionValues::Terminal(TerminalSettings::default())
    ));
    assert!(!draft.dirty());

    let appearance = AppearanceSettings {
        theme: ThemeSetting::Dark,
        ui_scale_percent: 125,
        reduce_motion: true,
    };
    assert!(draft.set_section(
        SettingsSection::Appearance,
        SectionValues::Appearance(appearance.clone())
    ));
    assert_eq!(
        draft.section(SettingsSection::Appearance),
        SectionValues::Appearance(appearance.clone())
    );
    assert!(draft.section_dirty(SettingsSection::Appearance));
    assert_eq!(draft.dirty_sections(), vec![SettingsSection::Appearance]);
    assert_eq!(
        draft.baseline().section(SettingsSection::Appearance),
        SectionValues::Appearance(AppearanceSettings::default())
    );
    assert_eq!(
        draft.baseline_section(SettingsSection::Appearance),
        SectionValues::Appearance(AppearanceSettings::default())
    );
    assert!(draft.validate());
    let mut host = MockHost::new(&baseline);
    let outcome = draft.save(&mut host);
    assert!(outcome.is_saved(), "unexpected save outcome: {outcome:?}");
    assert_eq!(draft.baseline().appearance, appearance);
    assert!(!draft.dirty());
    assert_eq!(host.persisted.appearance, draft.draft().appearance);
}
