//! M1-T18 UI integration tests: SubmissionGate around the real delete-group
//! confirmation and egui focus restoration to the group's manage button.

use eframe::App;
use egui::{vec2, Context, Event, Id, Key, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
use rusqlite::Connection;
use std::path::Path;
use tempfile::TempDir;
use termpier::app::widgets::recorded_rect;
use termpier::app::TermPierApp;
use termpier::cli::{CliOptions, RunConfig};
use termpier::m1::errors::{
    CancelOutcome, ConfirmBinding, OperationState, SubmissionDecision, SubmissionGate,
};
use termpier::m1::ids::ConnectionGeneration;
use termpier::store::Store;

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

    fn group_id(&self, name: &str) -> String {
        self.db()
            .load_config()
            .unwrap()
            .groups
            .iter()
            .find(|group| group.name == name)
            .unwrap_or_else(|| panic!("missing group {name}"))
            .id
            .clone()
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

    fn visible(&self, text: &str) -> bool {
        self.labels.iter().any(|(label, _)| label == text)
    }

    fn focused(&self) -> Option<Id> {
        self.ctx.memory(|memory| memory.focused())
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
        let rect =
            recorded_rect(&self.ctx, key).unwrap_or_else(|| panic!("missing recorded rect {key}"));
        self.click(rect.center(), Btn::Primary);
    }

    /// Two press/release pairs in one egui pass, so Response::clicked() is a
    /// single boolean but any naive per-event handler would run twice.
    fn rapid_double_click_exact(&mut self, label: &str) {
        let pos = self.find_exact(label);
        self.tick(vec![Event::PointerMoved(pos)]);
        let mut events = Vec::new();
        for _ in 0..2 {
            events.push(Event::PointerButton {
                pos,
                button: Btn::Primary,
                pressed: true,
                modifiers: Mods::default(),
            });
            events.push(Event::PointerButton {
                pos,
                button: Btn::Primary,
                pressed: false,
                modifiers: Mods::default(),
            });
        }
        self.tick(events);
        self.settle();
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
        // H5 group header plus icon: the tooltip/access name is still 新建分组,
        // but it is now a recorded icon button rather than a text label.
        self.click_recorded("新建分组");
        self.text(name);
        self.left_exact("创建分组");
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

/// Must match the stable id used by ssh_group_row's manage button.
fn group_manage_button(group_id: &str) -> Id {
    Id::new(("tp_ssh_group_more", "sidebar", group_id))
}

fn hold_read_lock(db_path: &Path) -> Connection {
    let connection = Connection::open(db_path).unwrap();
    connection.execute_batch("BEGIN DEFERRED;").unwrap();
    let _: i64 = connection
        .query_row("SELECT count(*) FROM groups", [], |row| row.get(0))
        .unwrap();
    connection
}

// ---------------------------------------------------------------------------
// SubmissionGate on the real confirmation
// ---------------------------------------------------------------------------

#[test]
fn rapid_double_confirm_executes_delete_once_and_settles_succeeded() {
    let mut u = Ui::new();
    u.create_group("QA-once");
    let group_id = u.group_id("QA-once");
    let rev_before = u.app.config_revision();
    u.open_delete_confirm("QA-once");
    let binding = u
        .app
        .pending_confirmation_binding()
        .expect("confirmation binding");
    assert_eq!(u.app.submission_state_for(&binding), None);

    // Two press/release pairs in one pass; only one Started operation and one
    // real config write may occur.
    u.rapid_double_click_exact("删除分组");

    let config = u.db().load_config().unwrap();
    assert!(
        !config.groups.iter().any(|group| group.id == group_id),
        "the group should be deleted exactly once"
    );
    assert_eq!(
        config.revision(),
        rev_before + 1,
        "one confirmation must perform exactly one config write"
    );
    assert_eq!(
        u.app.submission_state_for(&binding),
        Some(OperationState::Succeeded),
        "the real delete must settle the started OperationId as succeeded"
    );
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert!(!u.visible("取消"));
}

#[test]
fn failed_delete_settles_failure_and_explicit_retry_uses_a_new_operation() {
    let mut u = Ui::new();
    u.create_group("QA-retry");
    let group_id = u.group_id("QA-retry");
    u.open_delete_confirm("QA-retry");
    let binding = u
        .app
        .pending_confirmation_binding()
        .expect("confirmation binding");

    let reader = hold_read_lock(&u.run.db_path);
    u.left_exact("删除分组");
    let state_after_failure = u.app.submission_state_for(&binding);
    assert!(
        matches!(state_after_failure, Some(OperationState::Failed { .. })),
        "a definite busy failure must settle Failed, got {state_after_failure:?}"
    );
    assert!(
        u.db()
            .load_config()
            .unwrap()
            .groups
            .iter()
            .any(|group| group.id == group_id),
        "the failed attempt must not delete the group"
    );
    assert!(u.visible("取消"), "failed dialog stays open for retry");
    let failed_operation = u
        .app
        .pending_confirmation_operation_id()
        .expect("the failed attempt should expose its OperationId");
    let failed_binding = u
        .app
        .pending_confirmation_binding()
        .expect("confirmation remains");
    assert_eq!(
        u.app.submission_state_for(&failed_binding),
        state_after_failure
    );

    reader.execute_batch("ROLLBACK").unwrap();
    drop(reader);

    // The user explicitly confirms again. SubmissionGate must create a new
    // OperationId for the Failed binding and only that Started one runs.
    u.left_exact("删除分组");
    let after_retry = u.db().load_config().unwrap();
    assert!(
        !after_retry.groups.iter().any(|group| group.id == group_id),
        "explicit retry after the definite failure should delete the group"
    );
    assert_eq!(
        u.app.submission_state_for(&failed_binding),
        Some(OperationState::Succeeded),
        "the retry operation must settle the binding as succeeded"
    );
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert!(!u.visible("取消"));

    // The original failed attempt had a real non-empty OperationId.
    assert!(!failed_operation.as_str().is_empty());
}

#[test]
fn cancel_confirmation_writes_nothing_returns_focus_and_leaves_other_groups_alone() {
    let mut u = Ui::new();
    u.create_group("QA-focus");
    u.create_group("QA-keep");
    let focus_id = u.group_id("QA-focus");
    let keep_id = u.group_id("QA-keep");
    let expected_focus = group_manage_button(&focus_id);

    u.open_delete_confirm("QA-focus");
    assert_eq!(
        u.app.dialog_focus_return(),
        Some(expected_focus),
        "the per-group manage button is the recorded opener focus target"
    );
    let binding = u
        .app
        .pending_confirmation_binding()
        .expect("confirmation binding");

    u.left_exact("取消");
    let after_cancel = u.db().load_config().unwrap();
    assert!(
        after_cancel.groups.iter().any(|group| group.id == focus_id),
        "cancel must not delete its target"
    );
    assert!(
        after_cancel.groups.iter().any(|group| group.id == keep_id),
        "cancel must not affect other groups/operations"
    );
    assert_eq!(u.app.pending_confirmation_binding(), None);
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert_eq!(u.app.submission_state_for(&binding), None);
    assert_eq!(u.app.dialog_focus_return(), None);
    assert_eq!(
        u.focused(),
        Some(expected_focus),
        "egui focus must return to the group manage button after cancel"
    );

    // Esc takes the same focus-restoring path and writes nothing.
    u.open_delete_confirm("QA-focus");
    assert_eq!(u.app.dialog_focus_return(), Some(expected_focus));
    u.key(Key::Escape, Mods::default());
    let after_escape = u.db().load_config().unwrap();
    assert!(after_escape.groups.iter().any(|group| group.id == focus_id));
    assert_eq!(u.app.active_confirmation_count(), 0);
    assert_eq!(u.focused(), Some(expected_focus));

    // Deleting the other group succeeds after the cancel and, since the
    // deleted group's own manage button disappears, focus moves to the
    // surviving group's manage button (never a fabricated control).
    u.open_delete_confirm("QA-keep");
    u.left_exact("删除分组");
    let after_delete = u.db().load_config().unwrap();
    assert!(!after_delete.groups.iter().any(|group| group.id == keep_id));
    assert!(after_delete.groups.iter().any(|group| group.id == focus_id));
    assert_eq!(
        u.focused(),
        Some(expected_focus),
        "after successful delete, focus falls back to a surviving group manage button"
    );
}

#[test]
fn submission_gate_cancel_is_scoped_to_one_operation_id() {
    let mut gate = SubmissionGate::new();
    let a = ConfirmBinding::new(
        "config.delete_group",
        "group:ssh:a",
        ConnectionGeneration::FIRST,
        1,
    );
    let b = ConfirmBinding::new(
        "config.delete_group",
        "group:ssh:b",
        ConnectionGeneration::FIRST,
        1,
    );
    let id_a = match gate.begin(&a) {
        SubmissionDecision::Started(id) => id,
        other => panic!("A should start: {other:?}"),
    };
    let id_b = match gate.begin(&b) {
        SubmissionDecision::Started(id) => id,
        other => panic!("B should start: {other:?}"),
    };
    assert_eq!(gate.cancel(&id_a), CancelOutcome::Cancelled);
    assert_eq!(gate.state(&id_a), Some(OperationState::Cancelled));
    assert_eq!(
        gate.state(&id_b),
        Some(OperationState::Running {
            past_cancel_boundary: false
        }),
        "cancelling A must not affect B's OperationId"
    );
    assert_eq!(
        gate.begin(&b),
        SubmissionDecision::AlreadyInFlight(id_b.clone()),
        "B must remain in flight and cannot start a duplicate operation"
    );
    assert_eq!(gate.settle_success(&id_b), Ok(()));
    assert_eq!(
        gate.begin(&b),
        SubmissionDecision::AlreadySucceeded(id_b),
        "after success B's binding cannot execute again"
    );
}
