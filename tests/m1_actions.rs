//! Focused M1-07 tests: unified action registry, shared gate and shortcut draft.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use termpier::m1::actions::{
    ActionConfirmationPrompt, ActionConfirmationToken, ActionContext, ActionDefinition,
    ActionDefinitionBuilder, ActionEvaluation, ActionFailure, ActionGate, ActionId,
    ActionInvocation, ActionOutcome, ActionOutput, ActionRegistrationError, ActionRegistry,
    ActionResult, ActionResultKind, ActionTrigger, ActionTriggers, ConfirmationButton,
    ConfirmationRequirement, IdentifierError, PermissionId, PermissionSet, ShortcutBinding,
    ShortcutChord, ShortcutConflict, ShortcutDraft, ShortcutDraftError, ShortcutKey,
    ShortcutParseError, ShortcutViolation, MAX_SHORTCUTS_PER_ACTION,
};
use termpier::shortcuts::Platform;

fn id(value: &str) -> ActionId {
    ActionId::new(value).unwrap()
}

fn permission(value: &str) -> PermissionId {
    PermissionId::new(value).unwrap()
}

fn chord(value: &str) -> ShortcutChord {
    ShortcutChord::parse(value).unwrap()
}

fn key(c: char) -> ShortcutKey {
    ShortcutKey::Character(c)
}

fn prompt(outcome: &ActionOutcome) -> &ActionConfirmationPrompt {
    match &outcome.result {
        ActionResult::ConfirmationRequired { prompt } => prompt,
        other => panic!("expected a confirmation prompt, got {other:?}"),
    }
}

fn token(outcome: &ActionOutcome) -> ActionConfirmationToken {
    prompt(outcome).token()
}

fn register_with(
    registry: &mut ActionRegistry,
    action: &str,
    label: &str,
    configure: impl FnOnce(ActionDefinitionBuilder) -> ActionDefinitionBuilder,
) {
    let builder =
        ActionDefinition::builder(id(action), label).executor(|_| Ok(ActionOutput::new("ok")));
    registry.register(configure(builder).build()).unwrap();
}

/// Realistic M1 action set used by shortcut draft tests. Registration order is
/// significant for search and conflict reporting.
fn demo_registry() -> ActionRegistry {
    let mut registry = ActionRegistry::new();
    register_with(&mut registry, "settings.open", "打开设置", |builder| {
        builder
            .description("打开设置窗口")
            .default_shortcut(Platform::WindowsLinux, chord("Ctrl+,"))
            .default_shortcut(Platform::MacOs, chord("Meta+,"))
    });
    register_with(
        &mut registry,
        "terminal.copy",
        "复制终端所选文本",
        |builder| {
            builder
                .default_shortcut(Platform::WindowsLinux, chord("Ctrl+Shift+C"))
                .default_shortcut(Platform::MacOs, chord("Meta+C"))
        },
    );
    register_with(
        &mut registry,
        "terminal.interrupt",
        "中断远端程序",
        |builder| {
            builder
                .default_shortcut(Platform::WindowsLinux, chord("Ctrl+C"))
                .default_shortcut(Platform::MacOs, chord("Ctrl+C"))
        },
    );
    register_with(&mut registry, "terminal.find", "终端查找", |builder| {
        builder
            .default_shortcut(Platform::WindowsLinux, chord("Ctrl+Shift+F"))
            .default_shortcut(Platform::MacOs, chord("Meta+F"))
    });
    register_with(
        &mut registry,
        "terminal.paste",
        "粘贴终端文本",
        |builder| builder,
    );
    register_with(&mut registry, "refresh", "刷新", |builder| {
        builder
            .default_shortcut(Platform::WindowsLinux, chord("F5"))
            .default_shortcut(Platform::MacOs, chord("F5"))
    });
    register_with(&mut registry, "button.only", "仅按钮动作", |builder| {
        builder.triggers(ActionTriggers::BUTTON)
    });
    registry
}

#[test]
fn identifiers_are_validated_and_roundtrip_through_serde() {
    let action = ActionId::new("workspace.close").unwrap();
    assert_eq!(action.as_str(), "workspace.close");
    assert_eq!(action.to_string(), "workspace.close");
    assert_eq!("workspace.close".parse::<ActionId>().unwrap(), action);
    assert_eq!(ActionId::new("").unwrap_err(), IdentifierError::Empty);
    assert_eq!(
        ActionId::new("Workspace.close").unwrap_err(),
        IdentifierError::InvalidStart('W')
    );
    assert_eq!(
        ActionId::new("1st.action").unwrap_err(),
        IdentifierError::InvalidStart('1')
    );
    assert_eq!(
        ActionId::new("workspace close").unwrap_err(),
        IdentifierError::InvalidCharacter(' ')
    );
    assert!(ActionId::new("a-b_c.d9").is_ok());

    assert_eq!(
        serde_json::to_string(&action).unwrap(),
        r#""workspace.close""#
    );
    assert_eq!(
        serde_json::from_str::<ActionId>(r#""workspace.close""#).unwrap(),
        action
    );
    assert!(serde_json::from_str::<ActionId>(r#""Workspace.Close""#).is_err());
    assert!(serde_json::from_str::<ActionId>(r#""bad id""#).is_err());
    assert!(serde_json::from_str::<ActionId>(r#""""#).is_err());

    let capability = permission("workspace.write");
    assert_eq!(capability.as_str(), "workspace.write");
    assert!(PermissionId::new("").is_err());
    assert!(PermissionId::new("Workspace.write").is_err());
    assert_eq!(
        serde_json::to_string(&capability).unwrap(),
        r#""workspace.write""#
    );
    assert_eq!(
        serde_json::from_str::<PermissionId>(r#""workspace.write""#).unwrap(),
        capability
    );
    assert!(serde_json::from_str::<PermissionId>(r#""workspace write""#).is_err());

    let mut set: PermissionSet = ["a.one", "b.two"].into_iter().map(permission).collect();
    assert!(set.contains(&permission("a.one")));
    assert_eq!(set.len(), 2);
    assert!(!set.is_empty());
    assert_eq!(
        set.missing(&[permission("a.one"), permission("c.three")]),
        vec![permission("c.three")]
    );
    assert!(set.revoke(&permission("a.one")));
    assert!(!set.revoke(&permission("a.one")));
    assert_eq!(set.len(), 1);
    assert!(set.grant(permission("a.one")));
    assert!(!set.grant(permission("a.one")));
    assert_eq!(set.iter().count(), 2);
}

#[test]
fn registry_rejects_unimplemented_duplicate_and_malformed_definitions() {
    let mut registry = ActionRegistry::new();
    let missing_executor = ActionDefinition::builder(id("workspace.close"), "关闭工作区").build();
    assert_eq!(
        registry.register(missing_executor),
        Err(ActionRegistrationError::MissingExecutor(id(
            "workspace.close"
        )))
    );
    assert!(registry.is_empty());
    assert_eq!(registry.len(), 0);
    assert!(registry.get(&id("workspace.close")).is_none());
    assert!(!registry.contains(&id("workspace.close")));

    let definition = ActionDefinition::builder(id("workspace.close"), "关闭工作区")
        .description("关闭当前工作区并停止其本地任务")
        .executor(|_| Ok(ActionOutput::new("closed")))
        .require_permission(permission("workspace.close"))
        .require_permission(permission("workspace.close"))
        .requires_confirmation()
        .dangerous()
        .default_shortcut(Platform::WindowsLinux, chord("Ctrl+Shift+W"))
        .default_shortcut(Platform::MacOs, chord("Meta+Shift+W"))
        .build();
    registry.register(definition).unwrap();
    assert_eq!(registry.len(), 1);
    assert!(registry.contains(&id("workspace.close")));

    let stored = registry.get(&id("workspace.close")).unwrap();
    assert_eq!(stored.id(), &id("workspace.close"));
    assert_eq!(stored.label(), "关闭工作区");
    assert_eq!(stored.description(), "关闭当前工作区并停止其本地任务");
    assert_eq!(
        stored.required_permissions().to_vec(),
        vec![permission("workspace.close")]
    );
    assert!(stored.has_executor());
    assert!(!stored.has_availability_check());
    assert_eq!(stored.confirmation(), ConfirmationRequirement::Required);
    assert!(stored.requires_confirmation());
    assert!(stored.is_dangerous());
    assert_eq!(stored.triggers(), ActionTriggers::ALL);
    assert!(stored.supports(ActionTrigger::Button));
    assert!(stored.supports(ActionTrigger::Menu));
    assert!(stored.supports(ActionTrigger::Shortcut));
    assert_eq!(
        stored.default_shortcuts(Platform::WindowsLinux).to_vec(),
        vec![chord("Ctrl+Shift+W")]
    );
    assert_eq!(
        stored.default_shortcuts(Platform::MacOs).to_vec(),
        vec![chord("Meta+Shift+W")]
    );
    assert_eq!(
        registry
            .default_shortcuts_for(&id("workspace.close"), Platform::WindowsLinux)
            .map(|shortcuts| shortcuts.to_vec()),
        Some(vec![chord("Ctrl+Shift+W")])
    );
    assert_eq!(
        registry.ids().collect::<Vec<_>>(),
        vec![&id("workspace.close")]
    );
    assert_eq!(registry.actions().count(), 1);

    let duplicate = ActionDefinition::builder(id("workspace.close"), "重复动作")
        .executor(|_| Ok(ActionOutput::new("duplicate")))
        .build();
    assert_eq!(
        registry.register(duplicate),
        Err(ActionRegistrationError::DuplicateActionId(id(
            "workspace.close"
        )))
    );
    assert_eq!(registry.len(), 1);

    let empty_label = ActionDefinition::builder(id("bad.label"), "   ")
        .executor(|_| Ok(ActionOutput::new("x")))
        .build();
    assert_eq!(
        registry.register(empty_label),
        Err(ActionRegistrationError::EmptyLabel(id("bad.label")))
    );

    let no_triggers = ActionDefinition::builder(id("bad.triggers"), "无入口")
        .executor(|_| Ok(ActionOutput::new("x")))
        .triggers(ActionTriggers::NONE)
        .build();
    assert_eq!(
        registry.register(no_triggers),
        Err(ActionRegistrationError::EmptyTriggers(id("bad.triggers")))
    );

    assert_eq!(registry.len(), 1);
    assert_eq!(
        registry.ids().collect::<Vec<_>>(),
        vec![&id("workspace.close")]
    );

    register_with(&mut registry, "settings.open", "打开设置", |builder| {
        builder
    });
    assert_eq!(
        registry.ids().map(ActionId::as_str).collect::<Vec<_>>(),
        vec!["workspace.close", "settings.open"]
    );
}

#[test]
fn all_three_entries_share_availability_permission_and_executor() {
    let action = id("terminal.paste");
    let capability = permission("terminal.write");
    let calls = Arc::new(AtomicUsize::new(0));
    let available = Arc::new(AtomicBool::new(true));

    let counter = calls.clone();
    let availability = available.clone();
    let definition = ActionDefinition::builder(action.clone(), "粘贴终端文本")
        .executor(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(ActionOutput::new("pasted"))
        })
        .available_when(move |_| {
            if availability.load(Ordering::SeqCst) {
                Ok(())
            } else {
                Err("没有可粘贴的终端焦点".to_string())
            }
        })
        .require_permission(capability.clone())
        .build();
    let mut registry = ActionRegistry::new();
    registry.register(definition).unwrap();

    let ctx = ActionContext::new().grant(capability.clone());
    for trigger in ActionTrigger::ALL {
        let evaluation: ActionEvaluation = registry.evaluate(&action, trigger, &ctx);
        assert_eq!(evaluation.action, action);
        assert_eq!(evaluation.trigger, trigger);
        assert_eq!(evaluation.gate, ActionGate::Ready);
        assert!(evaluation.is_enabled());
        assert!(!evaluation.requires_confirmation());
        assert!(evaluation.default_focus());
        assert!(!evaluation.dangerous);
    }

    let mut results = Vec::new();
    for trigger in ActionTrigger::ALL {
        let outcome = registry.dispatch(&ActionInvocation::new(action.clone(), trigger), &ctx);
        assert_eq!(outcome.action, action);
        assert_eq!(outcome.trigger, trigger);
        assert_eq!(outcome.kind(), ActionResultKind::Executed);
        assert_eq!(
            outcome.result,
            ActionResult::Executed {
                output: ActionOutput::new("pasted")
            }
        );
        if let ActionResult::Executed { output } = &outcome.result {
            assert_eq!(output.detail(), "pasted");
        }
        results.push(outcome.result);
    }
    assert_eq!(results[0], results[1]);
    assert_eq!(results[1], results[2]);
    assert_eq!(calls.load(Ordering::SeqCst), 3);

    // The availability closure is shared: every entry sees the same disabled
    // state and reason, and no entry reaches the executor.
    available.store(false, Ordering::SeqCst);
    let reason = "没有可粘贴的终端焦点".to_string();
    for trigger in ActionTrigger::ALL {
        let evaluation = registry.evaluate(&action, trigger, &ctx);
        assert_eq!(
            evaluation.gate,
            ActionGate::Unavailable {
                reason: reason.clone()
            }
        );
        assert!(!evaluation.is_enabled());
        assert!(!evaluation.default_focus());
        let outcome = registry.dispatch(&ActionInvocation::new(action.clone(), trigger), &ctx);
        assert_eq!(
            outcome.result,
            ActionResult::Unavailable {
                reason: reason.clone()
            }
        );
    }
    assert_eq!(calls.load(Ordering::SeqCst), 3);

    // Permission is checked before availability: when both fail, the denial is
    // reported consistently for every entry.
    let denied_ctx = ActionContext::new();
    for trigger in ActionTrigger::ALL {
        let evaluation = registry.evaluate(&action, trigger, &denied_ctx);
        assert_eq!(
            evaluation.gate,
            ActionGate::PermissionDenied {
                missing: vec![capability.clone()]
            }
        );
        assert!(!evaluation.is_enabled());
        assert!(!evaluation.default_focus());
        let outcome =
            registry.dispatch(&ActionInvocation::new(action.clone(), trigger), &denied_ctx);
        assert_eq!(
            outcome.result,
            ActionResult::PermissionDenied {
                missing: vec![capability.clone()]
            }
        );
    }
    assert_eq!(calls.load(Ordering::SeqCst), 3);

    available.store(true, Ordering::SeqCst);
    let granted_ctx = ActionContext::new().grant_all([capability.clone()]);
    assert_eq!(
        registry
            .dispatch(
                &ActionInvocation::new(action.clone(), ActionTrigger::Button),
                &granted_ctx
            )
            .kind(),
        ActionResultKind::Executed
    );
    assert_eq!(calls.load(Ordering::SeqCst), 4);
}

#[test]
fn unsupported_entries_and_unknown_actions_never_reach_the_executor() {
    let action = id("workspace.close");
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let definition = ActionDefinition::builder(action.clone(), "关闭工作区")
        .executor(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(ActionOutput::new("closed"))
        })
        .triggers(ActionTriggers::BUTTON | ActionTriggers::MENU)
        .build();
    let mut registry = ActionRegistry::new();
    registry.register(definition).unwrap();

    let supported = ActionTriggers::BUTTON | ActionTriggers::MENU;
    assert_eq!(
        supported.iter().collect::<Vec<_>>(),
        vec![ActionTrigger::Button, ActionTrigger::Menu]
    );
    assert_eq!(
        ActionTriggers::ALL.iter().collect::<Vec<_>>(),
        ActionTrigger::ALL
    );
    assert_eq!(
        ActionTriggers::from(ActionTrigger::Shortcut),
        ActionTriggers::SHORTCUT
    );
    assert_eq!(registry.get(&action).unwrap().triggers(), supported);

    let ctx = ActionContext::new();
    let evaluation = registry.evaluate(&action, ActionTrigger::Shortcut, &ctx);
    assert_eq!(
        evaluation.gate,
        ActionGate::TriggerNotSupported { supported }
    );
    assert!(!evaluation.is_enabled());
    assert!(!evaluation.default_focus());
    assert!(!evaluation.dangerous);

    let outcome = registry.dispatch(
        &ActionInvocation::new(action.clone(), ActionTrigger::Shortcut),
        &ctx,
    );
    assert_eq!(
        outcome.result,
        ActionResult::TriggerNotSupported { supported }
    );
    assert_eq!(outcome.kind(), ActionResultKind::TriggerNotSupported);
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    for trigger in [ActionTrigger::Button, ActionTrigger::Menu] {
        let outcome = registry.dispatch(&ActionInvocation::new(action.clone(), trigger), &ctx);
        assert_eq!(
            outcome.result,
            ActionResult::Executed {
                output: ActionOutput::new("closed")
            }
        );
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    let unknown = id("missing.action");
    let evaluation = registry.evaluate(&unknown, ActionTrigger::Button, &ctx);
    assert_eq!(evaluation.gate, ActionGate::UnknownAction);
    assert!(!evaluation.is_enabled());
    assert!(!evaluation.dangerous);
    let outcome = registry.dispatch(
        &ActionInvocation::new(unknown.clone(), ActionTrigger::Button),
        &ctx,
    );
    assert_eq!(outcome.action, unknown);
    assert_eq!(outcome.result, ActionResult::UnknownAction);
    assert_eq!(outcome.kind(), ActionResultKind::UnknownAction);
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    // Neither action supports the shortcut entry, so the draft exposes no
    // savable shortcut targets and rejects attempts to bind one.
    let mut draft = ShortcutDraft::new(&registry, Platform::WindowsLinux);
    assert_eq!(draft.action_ids().count(), 0);
    assert!(draft.search_by_action("关闭").is_empty());
    assert_eq!(
        draft.add_binding(&action, chord("Ctrl+Shift+W")),
        Err(ShortcutDraftError::UnknownAction(action.clone()))
    );
    assert!(draft.bindings_for(&action).is_empty());
    assert!(draft.all_bindings().is_empty());
    assert_eq!(draft.label(&action), None);
}

#[test]
fn confirmation_gate_is_shared_single_use_and_cancel_never_executes() {
    let action = id("file.delete");
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let definition = ActionDefinition::builder(action.clone(), "删除远程文件")
        .executor(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(ActionOutput::new("deleted"))
        })
        .require_permission(permission("file.delete"))
        .requires_confirmation()
        .dangerous()
        .build();
    let mut registry = ActionRegistry::new();
    registry.register(definition).unwrap();

    let ctx = ActionContext::new().grant(permission("file.delete"));
    for trigger in ActionTrigger::ALL {
        let evaluation = registry.evaluate(&action, trigger, &ctx);
        assert_eq!(evaluation.gate, ActionGate::ConfirmationRequired);
        assert!(evaluation.is_enabled());
        assert!(evaluation.requires_confirmation());
        assert!(!evaluation.default_focus());
        assert!(evaluation.dangerous);
    }

    for trigger in ActionTrigger::ALL {
        let before = calls.load(Ordering::SeqCst);

        let first = registry.dispatch(&ActionInvocation::new(action.clone(), trigger), &ctx);
        assert_eq!(first.action, action);
        assert_eq!(first.trigger, trigger);
        assert_eq!(first.kind(), ActionResultKind::ConfirmationRequired);
        let first_prompt = prompt(&first);
        assert_eq!(first_prompt.action, action);
        assert_eq!(first_prompt.trigger, trigger);
        assert_eq!(first_prompt.action_label, "删除远程文件");
        assert_eq!(first_prompt.message, "确认执行「删除远程文件」？");
        assert!(first_prompt.dangerous);
        assert_eq!(first_prompt.default_button, ConfirmationButton::Cancel);
        assert_eq!(first_prompt.confirm_label(), "确认");
        assert_eq!(first_prompt.cancel_label(), "取消");
        let first_token = first_prompt.token();
        assert_eq!(first_token.action(), &action);
        assert_eq!(first_token.trigger(), trigger);
        assert!(first_token.id() > 0);
        assert_eq!(calls.load(Ordering::SeqCst), before);

        let confirmed = registry.dispatch(
            &ActionInvocation::new(action.clone(), trigger).confirming(first_token.clone()),
            &ctx,
        );
        assert_eq!(confirmed.trigger, trigger);
        assert_eq!(
            confirmed.result,
            ActionResult::Executed {
                output: ActionOutput::new("deleted")
            }
        );
        assert_eq!(calls.load(Ordering::SeqCst), before + 1);

        let replay = registry.dispatch(
            &ActionInvocation::new(action.clone(), trigger).confirming(first_token.clone()),
            &ctx,
        );
        assert_eq!(replay.result, ActionResult::ConfirmationInvalid);
        assert_eq!(replay.kind(), ActionResultKind::ConfirmationInvalid);
        assert_eq!(calls.load(Ordering::SeqCst), before + 1);

        // A new invocation issues a fresh prompt; cancelling it (Esc/Cancel)
        // consumes the token without executing or writing anything.
        let next = registry.dispatch(&ActionInvocation::new(action.clone(), trigger), &ctx);
        let next_token = token(&next);
        assert_ne!(next_token, first_token);
        let cancelled = registry.dispatch(
            &ActionInvocation::new(action.clone(), trigger).cancelling(next_token.clone()),
            &ctx,
        );
        assert_eq!(cancelled.result, ActionResult::Cancelled);
        assert_eq!(cancelled.kind(), ActionResultKind::Cancelled);
        assert_eq!(calls.load(Ordering::SeqCst), before + 1);

        let after_cancel = registry.dispatch(
            &ActionInvocation::new(action.clone(), trigger).confirming(next_token),
            &ctx,
        );
        assert_eq!(after_cancel.result, ActionResult::ConfirmationInvalid);
        assert_eq!(calls.load(Ordering::SeqCst), before + 1);
    }
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[test]
fn confirmation_tokens_bind_action_trigger_latest_prompt_and_registry() {
    fn confirmed_delete(action: &str, label: &str, calls: Arc<AtomicUsize>) -> ActionDefinition {
        ActionDefinition::builder(id(action), label)
            .executor(move |_| {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(ActionOutput::new("done"))
            })
            .requires_confirmation()
            .dangerous()
            .build()
    }

    let delete = id("file.delete");
    let kill = id("process.kill");
    let delete_calls = Arc::new(AtomicUsize::new(0));
    let kill_calls = Arc::new(AtomicUsize::new(0));
    let definition = confirmed_delete("file.delete", "删除远程文件", delete_calls.clone());
    let mut registry = ActionRegistry::new();
    registry.register(definition.clone()).unwrap();
    registry
        .register(confirmed_delete(
            "process.kill",
            "结束远程进程",
            kill_calls.clone(),
        ))
        .unwrap();
    let ctx = ActionContext::new();

    // A token from another action cannot confirm this action.
    let delete_token = token(&registry.dispatch(
        &ActionInvocation::new(delete.clone(), ActionTrigger::Button),
        &ctx,
    ));
    let kill_token = token(&registry.dispatch(
        &ActionInvocation::new(kill.clone(), ActionTrigger::Shortcut),
        &ctx,
    ));
    let cross_action = registry.dispatch(
        &ActionInvocation::new(kill.clone(), ActionTrigger::Shortcut)
            .confirming(delete_token.clone()),
        &ctx,
    );
    assert_eq!(cross_action.result, ActionResult::ConfirmationInvalid);
    assert_eq!(delete_calls.load(Ordering::SeqCst), 0);
    assert_eq!(kill_calls.load(Ordering::SeqCst), 0);
    let kill_ok = registry.dispatch(
        &ActionInvocation::new(kill.clone(), ActionTrigger::Shortcut)
            .confirming(kill_token.clone()),
        &ctx,
    );
    assert_eq!(
        kill_ok.result,
        ActionResult::Executed {
            output: ActionOutput::new("done")
        }
    );
    assert_eq!(kill_calls.load(Ordering::SeqCst), 1);

    // A token issued for Button cannot be replayed via Menu.
    let prompt_token = delete_token;
    let wrong_trigger = registry.dispatch(
        &ActionInvocation::new(delete.clone(), ActionTrigger::Menu)
            .confirming(prompt_token.clone()),
        &ctx,
    );
    assert_eq!(wrong_trigger.result, ActionResult::ConfirmationInvalid);
    assert_eq!(delete_calls.load(Ordering::SeqCst), 0);
    let right_trigger = registry.dispatch(
        &ActionInvocation::new(delete.clone(), ActionTrigger::Button).confirming(prompt_token),
        &ctx,
    );
    assert_eq!(
        right_trigger.result,
        ActionResult::Executed {
            output: ActionOutput::new("done")
        }
    );
    assert_eq!(delete_calls.load(Ordering::SeqCst), 1);

    // The newest prompt replaces older pending tokens for the same action.
    let older = token(&registry.dispatch(
        &ActionInvocation::new(delete.clone(), ActionTrigger::Button),
        &ctx,
    ));
    let newest = token(&registry.dispatch(
        &ActionInvocation::new(delete.clone(), ActionTrigger::Menu),
        &ctx,
    ));
    let stale = registry.dispatch(
        &ActionInvocation::new(delete.clone(), ActionTrigger::Button).confirming(older),
        &ctx,
    );
    assert_eq!(stale.result, ActionResult::ConfirmationInvalid);
    assert_eq!(delete_calls.load(Ordering::SeqCst), 1);
    let newest_ok = registry.dispatch(
        &ActionInvocation::new(delete.clone(), ActionTrigger::Menu).confirming(newest),
        &ctx,
    );
    assert_eq!(newest_ok.kind(), ActionResultKind::Executed);
    assert_eq!(delete_calls.load(Ordering::SeqCst), 2);

    // Cancelling with an unrelated valid token is rejected and does not
    // disturb the target action's pending prompt.
    let pending_delete = token(&registry.dispatch(
        &ActionInvocation::new(delete.clone(), ActionTrigger::Button),
        &ctx,
    ));
    let pending_kill = token(&registry.dispatch(
        &ActionInvocation::new(kill.clone(), ActionTrigger::Button),
        &ctx,
    ));
    let wrong_cancel = registry.dispatch(
        &ActionInvocation::new(delete.clone(), ActionTrigger::Button)
            .cancelling(pending_kill.clone()),
        &ctx,
    );
    assert_eq!(wrong_cancel.result, ActionResult::ConfirmationInvalid);
    let delete_after_wrong_cancel = registry.dispatch(
        &ActionInvocation::new(delete.clone(), ActionTrigger::Button).confirming(pending_delete),
        &ctx,
    );
    assert_eq!(delete_after_wrong_cancel.kind(), ActionResultKind::Executed);
    assert_eq!(delete_calls.load(Ordering::SeqCst), 3);
    let kill_after_wrong_cancel = registry.dispatch(
        &ActionInvocation::new(kill.clone(), ActionTrigger::Button).confirming(pending_kill),
        &ctx,
    );
    assert_eq!(kill_after_wrong_cancel.kind(), ActionResultKind::Executed);
    assert_eq!(kill_calls.load(Ordering::SeqCst), 2);

    // Tokens are issued per registry and do not confirm the same action in
    // another registry.
    let other_calls = Arc::new(AtomicUsize::new(0));
    let mut other = ActionRegistry::new();
    other
        .register(confirmed_delete(
            "file.delete",
            "删除远程文件",
            other_calls.clone(),
        ))
        .unwrap();
    let other_token = token(&other.dispatch(
        &ActionInvocation::new(delete.clone(), ActionTrigger::Button),
        &ctx,
    ));
    let cross_registry = registry.dispatch(
        &ActionInvocation::new(delete.clone(), ActionTrigger::Button)
            .confirming(other_token.clone()),
        &ctx,
    );
    assert_eq!(cross_registry.result, ActionResult::ConfirmationInvalid);
    assert_eq!(delete_calls.load(Ordering::SeqCst), 3);
    assert_eq!(other_calls.load(Ordering::SeqCst), 0);
    let other_ok = other.dispatch(
        &ActionInvocation::new(delete.clone(), ActionTrigger::Button).confirming(other_token),
        &ctx,
    );
    assert_eq!(other_ok.kind(), ActionResultKind::Executed);
    assert_eq!(other_calls.load(Ordering::SeqCst), 1);
}

#[test]
fn dangerous_actions_never_take_default_focus_and_their_prompt_defaults_to_cancel() {
    let mut registry = ActionRegistry::new();

    let danger_plain = id("workspace.close");
    registry
        .register(
            ActionDefinition::builder(danger_plain.clone(), "关闭工作区")
                .executor(|_| Ok(ActionOutput::new("closed")))
                .require_permission(permission("workspace.close"))
                .dangerous()
                .build(),
        )
        .unwrap();

    let danger_confirm = id("process.kill");
    registry
        .register(
            ActionDefinition::builder(danger_confirm.clone(), "强制结束进程")
                .executor(|_| Ok(ActionOutput::new("killed")))
                .requires_confirmation()
                .dangerous()
                .build(),
        )
        .unwrap();

    let safe = id("clipboard.copy");
    registry
        .register(
            ActionDefinition::builder(safe.clone(), "复制")
                .executor(|_| Ok(ActionOutput::new("copied")))
                .build(),
        )
        .unwrap();

    let safe_confirm = id("workspace.reset");
    registry
        .register(
            ActionDefinition::builder(safe_confirm.clone(), "重置布局")
                .executor(|_| Ok(ActionOutput::new("reset")))
                .requires_confirmation()
                .build(),
        )
        .unwrap();

    let disabled = Arc::new(AtomicBool::new(false));
    let unavailable = disabled.clone();
    let safe_disabled = id("terminal.paste");
    registry
        .register(
            ActionDefinition::builder(safe_disabled.clone(), "粘贴")
                .executor(|_| Ok(ActionOutput::new("pasted")))
                .available_when(move |_| {
                    if unavailable.load(Ordering::SeqCst) {
                        Ok(())
                    } else {
                        Err("没有终端焦点".to_string())
                    }
                })
                .build(),
        )
        .unwrap();

    let ctx = ActionContext::new().grant(permission("workspace.close"));
    for trigger in ActionTrigger::ALL {
        let danger = registry.evaluate(&danger_plain, trigger, &ctx);
        assert_eq!(danger.gate, ActionGate::Ready);
        assert!(danger.is_enabled());
        assert!(!danger.default_focus());

        let confirm = registry.evaluate(&danger_confirm, trigger, &ctx);
        assert_eq!(confirm.gate, ActionGate::ConfirmationRequired);
        assert!(confirm.is_enabled());
        assert!(!confirm.default_focus());

        let normal = registry.evaluate(&safe, trigger, &ctx);
        assert_eq!(normal.gate, ActionGate::Ready);
        assert!(normal.default_focus());

        let normal_confirm = registry.evaluate(&safe_confirm, trigger, &ctx);
        assert_eq!(normal_confirm.gate, ActionGate::ConfirmationRequired);
        assert!(normal_confirm.default_focus());

        let blocked = registry.evaluate(&safe_disabled, trigger, &ctx);
        assert_eq!(
            blocked.gate,
            ActionGate::Unavailable {
                reason: "没有终端焦点".to_string()
            }
        );
        assert!(!blocked.default_focus());
    }

    let danger_prompt = registry.dispatch(
        &ActionInvocation::new(danger_confirm, ActionTrigger::Button),
        &ctx,
    );
    assert!(prompt(&danger_prompt).dangerous);
    assert_eq!(
        prompt(&danger_prompt).default_button,
        ConfirmationButton::Cancel
    );

    let safe_prompt = registry.dispatch(
        &ActionInvocation::new(safe_confirm, ActionTrigger::Button),
        &ctx,
    );
    assert!(!prompt(&safe_prompt).dangerous);
    assert_eq!(
        prompt(&safe_prompt).default_button,
        ConfirmationButton::Confirm
    );
}

#[test]
fn ime_composition_suppresses_every_entry_until_composition_ends() {
    let action = id("workspace.toggle");
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let mut registry = ActionRegistry::new();
    registry
        .register(
            ActionDefinition::builder(action.clone(), "切换面板")
                .executor(move |_| {
                    counter.fetch_add(1, Ordering::SeqCst);
                    Ok(ActionOutput::new("toggled"))
                })
                .build(),
        )
        .unwrap();

    let mut composing = ActionContext::new();
    composing.set_ime_composing(true);
    assert!(composing.ime_composing());
    assert_eq!(composing, ActionContext::new().composing());
    assert_eq!(composing, ActionContext::new().with_ime_composing(true));

    for trigger in ActionTrigger::ALL {
        let evaluation = registry.evaluate(&action, trigger, &composing);
        assert_eq!(evaluation.gate, ActionGate::ImeComposing);
        assert!(!evaluation.is_enabled());
        assert!(!evaluation.default_focus());
        let outcome =
            registry.dispatch(&ActionInvocation::new(action.clone(), trigger), &composing);
        assert_eq!(outcome.result, ActionResult::SuppressedByIme);
        assert_eq!(outcome.kind(), ActionResultKind::SuppressedByIme);
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    let ready = ActionContext::new();
    for trigger in ActionTrigger::ALL {
        let outcome = registry.dispatch(&ActionInvocation::new(action.clone(), trigger), &ready);
        assert_eq!(outcome.kind(), ActionResultKind::Executed);
    }
    assert_eq!(calls.load(Ordering::SeqCst), 3);

    // IME composition takes precedence over permission and confirmation: no
    // prompt, token or executor may fire from a candidate-confirming key.
    let confirm_calls = Arc::new(AtomicUsize::new(0));
    let confirm_counter = confirm_calls.clone();
    let protected = id("file.delete");
    registry
        .register(
            ActionDefinition::builder(protected.clone(), "删除远程文件")
                .executor(move |_| {
                    confirm_counter.fetch_add(1, Ordering::SeqCst);
                    Ok(ActionOutput::new("deleted"))
                })
                .require_permission(permission("file.delete"))
                .requires_confirmation()
                .dangerous()
                .build(),
        )
        .unwrap();
    let suppressed = registry.dispatch(
        &ActionInvocation::new(protected.clone(), ActionTrigger::Shortcut),
        &composing,
    );
    assert_eq!(suppressed.result, ActionResult::SuppressedByIme);
    assert_eq!(confirm_calls.load(Ordering::SeqCst), 0);
    let after_ime = registry.dispatch(
        &ActionInvocation::new(protected.clone(), ActionTrigger::Shortcut),
        &ActionContext::new().grant(permission("file.delete")),
    );
    assert_eq!(after_ime.kind(), ActionResultKind::ConfirmationRequired);
    assert_eq!(confirm_calls.load(Ordering::SeqCst), 0);
}

#[test]
fn executor_failure_is_reported_as_failure_and_never_retried_implicitly() {
    let action = id("file.save");
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let mut registry = ActionRegistry::new();
    registry
        .register(
            ActionDefinition::builder(action.clone(), "保存文件")
                .executor(move |_| {
                    counter.fetch_add(1, Ordering::SeqCst);
                    Err(ActionFailure::new("目标已变化，写入被拒绝"))
                })
                .build(),
        )
        .unwrap();
    let ctx = ActionContext::new();
    assert_eq!(
        registry.evaluate(&action, ActionTrigger::Button, &ctx).gate,
        ActionGate::Ready
    );

    let first = registry.dispatch(
        &ActionInvocation::new(action.clone(), ActionTrigger::Button),
        &ctx,
    );
    assert_eq!(
        first.result,
        ActionResult::Failed {
            error: ActionFailure::new("目标已变化，写入被拒绝")
        }
    );
    assert_eq!(first.kind(), ActionResultKind::Failed);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    if let ActionResult::Failed { error } = &first.result {
        assert_eq!(error.message(), "目标已变化，写入被拒绝");
    }

    // One dispatch equals one executor attempt: a failure emits no automatic
    // retry. A second explicit dispatch is a fresh attempt.
    let second = registry.dispatch(
        &ActionInvocation::new(action.clone(), ActionTrigger::Menu),
        &ctx,
    );
    assert_eq!(second.result, first.result);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[test]
fn shortcut_chords_enforce_platform_modifier_rules() {
    let windows = Platform::WindowsLinux;
    let mac = Platform::MacOs;

    assert_eq!(chord("Ctrl+A").validate_for(windows), Ok(()));
    assert_eq!(chord("Alt+S").validate_for(windows), Ok(()));
    assert_eq!(chord("Ctrl+Shift+T").validate_for(windows), Ok(()));
    assert_eq!(chord("Alt+Ctrl+Delete").validate_for(windows), Ok(()));
    assert_eq!(chord("Ctrl+Space").validate_for(windows), Ok(()));

    assert_eq!(
        chord("A").validate_for(windows),
        Err(ShortcutViolation::ModifierRequired)
    );
    assert_eq!(
        chord("Shift+A").validate_for(windows),
        Err(ShortcutViolation::ModifierRequired)
    );
    assert_eq!(
        chord("Meta+A").validate_for(windows),
        Err(ShortcutViolation::ModifierRequired)
    );
    assert_eq!(
        chord("Delete").validate_for(windows),
        Err(ShortcutViolation::ModifierRequired)
    );

    for standalone in ["F1", "F5", "F12", "Shift+F5", "Ctrl+F5", "Alt+F12"] {
        assert_eq!(chord(standalone).validate_for(windows), Ok(()));
        assert_eq!(chord(standalone).validate_for(mac), Ok(()));
    }

    // macOS: Command is the platform-equivalent modifier; Ctrl and Alt also
    // satisfy the rule, Shift alone and plain keys do not.
    assert_eq!(chord("Meta+S").validate_for(mac), Ok(()));
    assert_eq!(chord("Meta+Shift+S").validate_for(mac), Ok(()));
    assert_eq!(chord("Ctrl+S").validate_for(mac), Ok(()));
    assert_eq!(chord("Alt+S").validate_for(mac), Ok(()));
    assert_eq!(
        chord("A").validate_for(mac),
        Err(ShortcutViolation::ModifierRequired)
    );
    assert_eq!(
        chord("Shift+A").validate_for(mac),
        Err(ShortcutViolation::ModifierRequired)
    );
    assert_eq!(
        chord("Meta+A").validate_for(windows),
        Err(ShortcutViolation::ModifierRequired)
    );
    assert_eq!(chord("Meta+A").validate_for(mac), Ok(()));

    // Structurally invalid keys are rejected even with a modifier.
    assert_eq!(
        ShortcutChord::new(ShortcutKey::Function(0))
            .with_ctrl()
            .validate_for(windows),
        Err(ShortcutViolation::InvalidFunctionKey(0))
    );
    assert_eq!(
        ShortcutChord::new(ShortcutKey::Function(13)).validate_for(windows),
        Err(ShortcutViolation::InvalidFunctionKey(13))
    );
    assert_eq!(
        ShortcutChord::new(key('A'))
            .with_ctrl()
            .validate_for(windows),
        Err(ShortcutViolation::UnsupportedCharacter('A'))
    );
    assert_eq!(
        ShortcutChord::new(key('中')).with_ctrl().validate_for(mac),
        Err(ShortcutViolation::UnsupportedCharacter('中'))
    );
    assert!(!ShortcutKey::Function(13).is_function_key());
    assert!(ShortcutKey::Function(12).is_function_key());
    assert!(!ShortcutKey::Character('a').is_function_key());
}

#[test]
fn shortcut_chords_parse_display_label_and_serde_roundtrip() {
    let ctrl_shift_t = ShortcutChord::new(key('t')).with_ctrl().with_shift();
    assert_eq!(chord("Ctrl+Shift+T"), ctrl_shift_t);
    assert_eq!(chord("shift+ctrl+t"), ctrl_shift_t);
    assert_eq!(chord("Shift + Ctrl + T"), ctrl_shift_t);
    assert_eq!(chord("Control+Shift+T"), ctrl_shift_t);
    assert_eq!(
        "Ctrl+Shift+T".parse::<ShortcutChord>().unwrap(),
        ctrl_shift_t
    );
    assert_eq!(ctrl_shift_t.to_string(), "Ctrl+Shift+T");
    assert_eq!(ctrl_shift_t.label(Platform::WindowsLinux), "Ctrl+Shift+T");
    assert_eq!(ctrl_shift_t.label(Platform::MacOs), "⌃⇧T");

    let cmd_shift_s = ShortcutChord::new(key('s')).with_meta().with_shift();
    assert_eq!(chord("⌘⇧S"), cmd_shift_s);
    assert_eq!(chord("Cmd+Shift+S"), cmd_shift_s);
    assert_eq!(chord("Command+Shift+S"), cmd_shift_s);
    assert_eq!(chord("Meta+Shift+S"), cmd_shift_s);
    assert_eq!(cmd_shift_s.to_string(), "Shift+Meta+S");
    assert_eq!(cmd_shift_s.label(Platform::MacOs), "⇧⌘S");

    assert_eq!(chord("⌃C"), ShortcutChord::new(key('c')).with_ctrl());
    assert_eq!(
        chord("⌥F4"),
        ShortcutChord::new(ShortcutKey::Function(4)).with_alt()
    );
    assert_eq!(
        chord("Cmd+Option+Space"),
        ShortcutChord::new(ShortcutKey::Space)
            .with_meta()
            .with_alt()
    );
    assert_eq!(chord("F12"), ShortcutChord::new(ShortcutKey::Function(12)));
    assert_eq!(chord("Ctrl+,"), ShortcutChord::new(key(',')).with_ctrl());
    assert_eq!(chord("Ctrl+-"), ShortcutChord::new(key('-')).with_ctrl());
    assert_eq!(chord("PageUp"), ShortcutChord::new(ShortcutKey::PageUp));
    assert_eq!(chord("pgdn"), ShortcutChord::new(ShortcutKey::PageDown));
    assert_eq!(chord("return"), ShortcutChord::new(ShortcutKey::Enter));
    assert_eq!(
        chord("Ctrl+Escape"),
        ShortcutChord::new(ShortcutKey::Escape).with_ctrl()
    );
    assert_eq!(ShortcutKey::PageUp.to_string(), "PageUp");

    assert_eq!(
        ShortcutChord::parse("").unwrap_err(),
        ShortcutParseError::Empty
    );
    assert_eq!(
        ShortcutChord::parse("   ").unwrap_err(),
        ShortcutParseError::Empty
    );
    assert_eq!(
        ShortcutChord::parse("Ctrl+").unwrap_err(),
        ShortcutParseError::MissingKey
    );
    assert_eq!(
        ShortcutChord::parse("Ctrl+Shift").unwrap_err(),
        ShortcutParseError::MissingKey
    );
    assert_eq!(
        ShortcutChord::parse("Ctrl+A+B").unwrap_err(),
        ShortcutParseError::MultipleKeys
    );
    assert_eq!(
        ShortcutChord::parse("Ctrl+Ctrl+A").unwrap_err(),
        ShortcutParseError::DuplicateModifier("Ctrl")
    );
    assert!(matches!(
        ShortcutChord::parse("Ctrl+Nope").unwrap_err(),
        ShortcutParseError::UnknownKey(token) if token == "Nope"
    ));
    assert!(matches!(
        ShortcutChord::parse("F13").unwrap_err(),
        ShortcutParseError::UnknownKey(token) if token == "F13"
    ));
    assert!(matches!(
        ShortcutChord::parse("Ctrl+!").unwrap_err(),
        ShortcutParseError::UnknownKey(_)
    ));

    let json = serde_json::to_string(&ctrl_shift_t).unwrap();
    assert_eq!(json, r#""Ctrl+Shift+T""#);
    assert_eq!(
        serde_json::from_str::<ShortcutChord>(&json).unwrap(),
        ctrl_shift_t
    );
    assert!(serde_json::from_str::<ShortcutChord>(r#""Ctrl+Nope""#).is_err());
    assert!(serde_json::from_str::<ShortcutChord>(r#""""#).is_err());
}

#[test]
fn shortcut_draft_loads_only_shortcut_capable_registered_actions_and_platform_defaults() {
    let registry = demo_registry();
    let windows = ShortcutDraft::new(&registry, Platform::WindowsLinux);
    assert_eq!(windows.platform(), Platform::WindowsLinux);

    let expected_ids = vec![
        id("settings.open"),
        id("terminal.copy"),
        id("terminal.interrupt"),
        id("terminal.find"),
        id("terminal.paste"),
        id("refresh"),
    ];
    assert_eq!(
        windows.action_ids().cloned().collect::<Vec<_>>(),
        expected_ids
    );
    assert!(!windows
        .action_ids()
        .any(|action| action == &id("button.only")));
    assert_eq!(windows.label(&id("settings.open")), Some("打开设置"));
    assert_eq!(windows.label(&id("button.only")), None);

    assert_eq!(
        windows.bindings_for(&id("settings.open")).to_vec(),
        vec![chord("Ctrl+,")]
    );
    assert_eq!(
        windows.bindings_for(&id("terminal.copy")).to_vec(),
        vec![chord("Ctrl+Shift+C")]
    );
    assert_eq!(
        windows.bindings_for(&id("terminal.interrupt")).to_vec(),
        vec![chord("Ctrl+C")]
    );
    assert_eq!(
        windows.bindings_for(&id("terminal.find")).to_vec(),
        vec![chord("Ctrl+Shift+F")]
    );
    assert!(windows.bindings_for(&id("terminal.paste")).is_empty());
    assert_eq!(
        windows.bindings_for(&id("refresh")).to_vec(),
        vec![chord("F5")]
    );
    assert!(windows.bindings_for(&id("unknown.action")).is_empty());
    assert_eq!(windows.binding_count(&id("settings.open")), 1);
    assert_eq!(windows.binding_count(&id("terminal.paste")), 0);
    assert!(!windows.is_modified());
    assert!(windows.conflict_free());
    assert!(windows.conflicts().is_empty());
    assert!(windows.search_by_action("仅按钮").is_empty());

    for action in windows.action_ids() {
        assert!(windows.binding_count(action) <= MAX_SHORTCUTS_PER_ACTION);
        for bound in windows.bindings_for(action) {
            assert_eq!(bound.validate_for(Platform::WindowsLinux), Ok(()));
        }
    }

    let mac = ShortcutDraft::new(&registry, Platform::MacOs);
    assert_eq!(mac.platform(), Platform::MacOs);
    assert_eq!(
        mac.bindings_for(&id("settings.open")).to_vec(),
        vec![chord("Meta+,")]
    );
    assert_eq!(
        mac.bindings_for(&id("terminal.copy")).to_vec(),
        vec![chord("Meta+C")]
    );
    assert_eq!(
        mac.bindings_for(&id("terminal.interrupt")).to_vec(),
        vec![chord("Ctrl+C")]
    );
    assert_eq!(
        mac.bindings_for(&id("terminal.find")).to_vec(),
        vec![chord("Meta+F")]
    );
    assert_eq!(mac.bindings_for(&id("refresh")).to_vec(), vec![chord("F5")]);
    assert!(mac.conflict_free());
    for action in mac.action_ids() {
        for bound in mac.bindings_for(action) {
            assert_eq!(bound.validate_for(Platform::MacOs), Ok(()));
        }
    }

    let settings = id("settings.open");
    let copy = id("terminal.copy");
    let interrupt = id("terminal.interrupt");
    assert_eq!(windows.action_for_chord(&chord("Ctrl+,")), Some(&settings));
    assert_eq!(
        windows.action_for_chord(&chord("Ctrl+Shift+C")),
        Some(&copy)
    );
    assert_eq!(windows.action_for_chord(&chord("Ctrl+C")), Some(&interrupt));
    assert_eq!(windows.action_for_chord(&chord("Ctrl+Alt+K")), None);
    assert_eq!(mac.action_for_chord(&chord("Meta+,")), Some(&settings));
    assert_eq!(mac.action_for_chord(&chord("Ctrl+,")), None);

    assert_eq!(
        ShortcutDraft::new(&registry, Platform::WindowsLinux),
        windows
    );
    assert_eq!(registry.shortcut_draft(Platform::WindowsLinux), windows);

    let defaults = registry.default_shortcuts(Platform::WindowsLinux);
    assert_eq!(defaults, windows.all_bindings());
    assert_eq!(defaults.len(), 5);
    assert_eq!(
        defaults[0],
        ShortcutBinding {
            action: settings.clone(),
            chord: chord("Ctrl+,")
        }
    );
    assert_eq!(
        registry
            .default_shortcuts_for(&id("terminal.find"), Platform::WindowsLinux)
            .map(|shortcuts| shortcuts.to_vec()),
        Some(vec![chord("Ctrl+Shift+F")])
    );
    assert_eq!(
        registry
            .default_shortcuts_for(&id("button.only"), Platform::WindowsLinux)
            .map(|shortcuts| shortcuts.to_vec()),
        Some(vec![])
    );
    assert!(registry
        .default_shortcuts_for(&id("no.such"), Platform::WindowsLinux)
        .is_none());
}

#[test]
fn shortcut_draft_edits_are_local_and_restore_defaults_resets_them() {
    let registry = demo_registry();
    let baseline = ShortcutDraft::new(&registry, Platform::WindowsLinux);
    let mut draft = baseline.clone();
    let find = id("terminal.find");
    let paste = id("terminal.paste");
    let unknown = id("ghost.action");
    let baseline_bindings = baseline.all_bindings();

    draft.add_binding(&find, chord("Alt+F")).unwrap();
    assert_eq!(
        draft.bindings_for(&find).to_vec(),
        vec![chord("Ctrl+Shift+F"), chord("Alt+F")]
    );
    assert!(draft.is_modified());
    assert!(draft.is_modified_for(&find));
    assert!(!draft.is_modified_for(&paste));
    assert_eq!(draft.all_bindings().len(), baseline_bindings.len() + 1);
    assert!(draft.all_bindings().contains(&ShortcutBinding {
        action: find.clone(),
        chord: chord("Alt+F")
    }));

    draft.add_binding(&paste, chord("Ctrl+G")).unwrap();
    assert_eq!(draft.bindings_for(&paste).to_vec(), vec![chord("Ctrl+G")]);
    assert_eq!(draft.all_bindings().len(), baseline_bindings.len() + 2);

    // Registry defaults and fresh drafts are unaffected by draft edits.
    assert_eq!(
        ShortcutDraft::new(&registry, Platform::WindowsLinux),
        baseline
    );
    assert_eq!(
        registry.default_shortcuts(Platform::WindowsLinux),
        baseline_bindings
    );
    assert!(draft.conflict_free());

    // Remove a default binding; removing it again reports the missing binding
    // without mutating the draft.
    draft.remove_binding(&find, &chord("Ctrl+Shift+F")).unwrap();
    assert_eq!(draft.bindings_for(&find).to_vec(), vec![chord("Alt+F")]);
    let snapshot = draft.clone();
    assert_eq!(
        draft.remove_binding(&find, &chord("Ctrl+Shift+F")),
        Err(ShortcutDraftError::BindingNotFound {
            action: find.clone(),
            chord: chord("Ctrl+Shift+F")
        })
    );
    assert_eq!(draft, snapshot);
    assert_eq!(
        draft.remove_binding(&unknown, &chord("Alt+F")),
        Err(ShortcutDraftError::UnknownAction(unknown.clone()))
    );
    assert_eq!(
        draft.add_binding(&unknown, chord("Alt+F")),
        Err(ShortcutDraftError::UnknownAction(unknown.clone()))
    );
    // button.only is registered but not shortcut-capable, so it is not part
    // of this draft and cannot be edited through it.
    let button_only = id("button.only");
    assert_eq!(
        draft.add_binding(&button_only, chord("Alt+B")),
        Err(ShortcutDraftError::UnknownAction(button_only.clone()))
    );
    assert_eq!(
        draft.restore_action_defaults(&button_only),
        Err(ShortcutDraftError::UnknownAction(button_only.clone()))
    );

    // Restore one action only; other modifications stay in the draft.
    draft.restore_action_defaults(&find).unwrap();
    assert_eq!(
        draft.bindings_for(&find).to_vec(),
        vec![chord("Ctrl+Shift+F")]
    );
    assert!(!draft.is_modified_for(&find));
    assert!(draft.is_modified_for(&paste));
    assert!(draft.is_modified());

    // Restore all returns to the registry baseline exactly.
    draft.restore_defaults();
    assert_eq!(draft, baseline);
    assert!(!draft.is_modified());
    assert!(!draft.is_modified_for(&find));
    assert!(!draft.is_modified_for(&paste));
    assert_eq!(draft.bindings_for(&paste).to_vec(), Vec::new());
    assert_eq!(
        draft.bindings_for(&find).to_vec(),
        vec![chord("Ctrl+Shift+F")]
    );

    // Add then remove a binding returns to baseline; the baseline clone never
    // changed while the draft was edited.
    draft.add_binding(&paste, chord("Ctrl+G")).unwrap();
    draft.remove_binding(&paste, &chord("Ctrl+G")).unwrap();
    assert_eq!(draft, baseline);
    assert_eq!(baseline.all_bindings(), baseline_bindings);
}

#[test]
fn shortcut_draft_enforces_four_bindings_and_rejects_invalid_or_duplicate_chords() {
    let mut registry = ActionRegistry::new();
    register_with(&mut registry, "editor.save", "保存文件", |builder| {
        builder
            .default_shortcut(Platform::WindowsLinux, chord("Ctrl+S"))
            .default_shortcut(Platform::MacOs, chord("Meta+S"))
    });
    register_with(&mut registry, "refresh", "刷新", |builder| builder);

    let save = id("editor.save");
    let refresh = id("refresh");
    let mut draft = ShortcutDraft::new(&registry, Platform::WindowsLinux);

    let snapshot = draft.clone();
    assert_eq!(
        draft.add_binding(&save, chord("Ctrl+S")),
        Err(ShortcutDraftError::DuplicateBinding {
            action: save.clone(),
            chord: chord("Ctrl+S")
        })
    );
    assert_eq!(draft, snapshot);
    assert_eq!(draft.binding_count(&save), 1);

    for extra in ["Ctrl+1", "Ctrl+2", "Ctrl+3"] {
        draft.add_binding(&save, chord(extra)).unwrap();
    }
    assert_eq!(draft.binding_count(&save), 4);
    assert_eq!(MAX_SHORTCUTS_PER_ACTION, 4);

    let at_limit = draft.clone();
    assert_eq!(
        draft.add_binding(&save, chord("Ctrl+4")),
        Err(ShortcutDraftError::BindingLimitReached {
            action: save.clone(),
            limit: MAX_SHORTCUTS_PER_ACTION
        })
    );
    assert_eq!(draft, at_limit);
    assert_eq!(draft.binding_count(&save), 4);

    // Deleting a binding frees a slot, which can then be filled.
    draft.remove_binding(&save, &chord("Ctrl+2")).unwrap();
    assert_eq!(draft.binding_count(&save), 3);
    draft.add_binding(&save, chord("Ctrl+4")).unwrap();
    assert_eq!(
        draft.bindings_for(&save).to_vec(),
        vec![
            chord("Ctrl+S"),
            chord("Ctrl+1"),
            chord("Ctrl+3"),
            chord("Ctrl+4")
        ]
    );

    let invalid = [
        (chord("A"), ShortcutViolation::ModifierRequired),
        (chord("Shift+A"), ShortcutViolation::ModifierRequired),
        (chord("Meta+A"), ShortcutViolation::ModifierRequired),
        (
            ShortcutChord::new(ShortcutKey::Function(13)).with_ctrl(),
            ShortcutViolation::InvalidFunctionKey(13),
        ),
        (
            ShortcutChord::new(key('A')).with_ctrl(),
            ShortcutViolation::UnsupportedCharacter('A'),
        ),
        (
            ShortcutChord::new(key('中')).with_ctrl(),
            ShortcutViolation::UnsupportedCharacter('中'),
        ),
    ];
    for (bad, violation) in invalid {
        let before = draft.clone();
        assert_eq!(
            draft.add_binding(&refresh, bad),
            Err(ShortcutDraftError::InvalidChord {
                action: refresh.clone(),
                chord: bad,
                violation
            })
        );
        assert_eq!(draft, before);
        assert_eq!(draft.binding_count(&refresh), 0);
    }

    draft.add_binding(&refresh, chord("F5")).unwrap();
    draft.add_binding(&refresh, chord("Ctrl+Delete")).unwrap();
    assert_eq!(
        draft.bindings_for(&refresh).to_vec(),
        vec![chord("F5"), chord("Ctrl+Delete")]
    );

    // Command is the macOS platform modifier: Meta+K is legal on a macOS
    // draft and illegal on a Windows draft.
    let mut mac = ShortcutDraft::new(&registry, Platform::MacOs);
    let mac_before = mac.clone();
    assert_eq!(mac.add_binding(&refresh, chord("Meta+K")), Ok(()));
    assert_ne!(mac, mac_before);
    assert_eq!(mac.bindings_for(&refresh).to_vec(), vec![chord("Meta+K")]);
    assert_eq!(mac.add_binding(&refresh, chord("Meta+A")), Ok(()));
    assert_eq!(
        mac.add_binding(&refresh, chord("A")),
        Err(ShortcutDraftError::InvalidChord {
            action: refresh.clone(),
            chord: chord("A"),
            violation: ShortcutViolation::ModifierRequired
        })
    );

    let mut windows = ShortcutDraft::new(&registry, Platform::WindowsLinux);
    let windows_before = windows.clone();
    assert_eq!(
        windows.add_binding(&refresh, chord("Meta+K")),
        Err(ShortcutDraftError::InvalidChord {
            action: refresh,
            chord: chord("Meta+K"),
            violation: ShortcutViolation::ModifierRequired
        })
    );
    assert_eq!(windows, windows_before);
}

#[test]
fn shortcut_draft_searches_by_action_and_by_key() {
    let registry = demo_registry();
    let mut draft = ShortcutDraft::new(&registry, Platform::WindowsLinux);
    let settings = id("settings.open");
    let copy = id("terminal.copy");
    let interrupt = id("terminal.interrupt");
    let find = id("terminal.find");
    let paste = id("terminal.paste");
    let refresh = id("refresh");
    let all_ids: Vec<ActionId> = draft.action_ids().cloned().collect();

    // Search by action label or stable id, case-insensitive, including
    // unbound shortcut-capable actions.
    assert_eq!(draft.search_by_action("设置"), vec![settings.clone()]);
    assert_eq!(draft.search_by_action("SETTINGS"), vec![settings.clone()]);
    assert_eq!(
        draft.search_by_action("设置"),
        draft.search_by_action("设置")
    );
    assert_eq!(
        draft.search_by_action("terminal"),
        vec![copy.clone(), interrupt.clone(), find.clone(), paste.clone()]
    );
    assert_eq!(draft.search_by_action("终端查找"), vec![find.clone()]);
    assert_eq!(draft.search_by_action("粘贴"), vec![paste.clone()]);
    assert!(draft.search_by_action("仅按钮").is_empty());
    assert!(draft.search_by_action("no such action").is_empty());
    assert_eq!(draft.search_by_action("   "), all_ids);
    assert_eq!(draft.search_by_key("   "), all_ids);
    assert_eq!(draft.search(" "), all_ids);

    // Search by full chord, partial modifier set and single key name.
    assert_eq!(draft.search_by_key("Ctrl+Shift+C"), vec![copy.clone()]);
    assert_eq!(draft.search_by_key("ctrl+shift+c"), vec![copy.clone()]);
    assert_eq!(draft.search_by_key("Shift+Ctrl+C"), vec![copy.clone()]);
    assert_eq!(draft.search_by_key("f5"), vec![refresh.clone()]);
    assert_eq!(draft.search_by_key(" Ctrl + , "), vec![settings.clone()]);
    assert_eq!(draft.search_by_key("Ctrl+,"), vec![settings.clone()]);
    assert_eq!(
        draft.search_by_key("ctrl+shift"),
        vec![copy.clone(), find.clone()]
    );
    assert_eq!(
        draft.search_by_key("shift"),
        vec![copy.clone(), find.clone()]
    );
    assert_eq!(
        draft.search_by_key("c"),
        vec![copy.clone(), interrupt.clone()]
    );
    assert_eq!(draft.search_by_key("Delete"), Vec::<ActionId>::new());
    assert!(draft.search_by_key("Ctrl+Alt+9").is_empty());
    assert!(draft.search_by_key("not-a-key").is_empty());

    // Combined search is the union of action and key matches, with no
    // duplicates and in registration order.
    assert_eq!(draft.search("Ctrl+Shift+C"), vec![copy.clone()]);
    assert_eq!(draft.search("c"), vec![copy.clone(), interrupt.clone()]);
    assert_eq!(draft.search("刷新"), vec![refresh.clone()]);
    assert_eq!(draft.search("设置"), vec![settings.clone()]);
    assert!(draft.search("nothing-here").is_empty());

    // Search sees current draft bindings, not just defaults.
    draft.add_binding(&paste, chord("Alt+S")).unwrap();
    assert_eq!(draft.search_by_key("Alt+S"), vec![paste.clone()]);
    assert_eq!(draft.search_by_key("s"), vec![paste.clone()]);
    draft.remove_binding(&paste, &chord("Alt+S")).unwrap();
    assert!(draft.search_by_key("Alt+S").is_empty());

    // macOS drafts search with Command and platform symbol labels. Ctrl+C is
    // still the interrupt binding there, so it does not match Cmd+C.
    let mac = ShortcutDraft::new(&registry, Platform::MacOs);
    assert_eq!(mac.search_by_key("⌘,"), vec![settings.clone()]);
    assert_eq!(mac.search_by_key("Cmd+,"), vec![settings.clone()]);
    assert_eq!(mac.search_by_key("⌘C"), vec![copy.clone()]);
    assert_eq!(mac.search_by_key("⌘F"), vec![find.clone()]);
    assert_eq!(mac.search_by_key("ctrl+c"), vec![interrupt.clone()]);
    assert!(mac.search_by_key("Meta+Shift+C").is_empty());
}

#[test]
fn shortcut_draft_detects_global_conflicts_across_all_actions() {
    let registry = demo_registry();
    let mut draft = ShortcutDraft::new(&registry, Platform::WindowsLinux);
    let copy = id("terminal.copy");
    let interrupt = id("terminal.interrupt");
    let find = id("terminal.find");
    let refresh = id("refresh");

    assert!(draft.conflict_free());
    assert_eq!(draft.action_for_chord(&chord("Ctrl+C")), Some(&interrupt));

    // A conflicting chord is retained in the draft so validation can point at
    // it, but it is reported globally and resolution becomes ambiguous.
    draft.add_binding(&copy, chord("Ctrl+C")).unwrap();
    assert_eq!(
        draft.conflicts(),
        vec![ShortcutConflict {
            platform: Platform::WindowsLinux,
            chord: chord("Ctrl+C"),
            actions: vec![copy.clone(), interrupt.clone()]
        }]
    );
    assert!(!draft.conflict_free());
    assert_eq!(draft.action_for_chord(&chord("Ctrl+C")), None);

    draft.add_binding(&find, chord("Ctrl+C")).unwrap();
    let conflicts = draft.conflicts();
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].chord, chord("Ctrl+C"));
    assert_eq!(
        conflicts[0].actions,
        vec![copy.clone(), interrupt.clone(), find.clone()]
    );

    draft.add_binding(&copy, chord("F5")).unwrap();
    let conflicts = draft.conflicts();
    assert_eq!(conflicts.len(), 2);
    assert!(conflicts
        .iter()
        .any(|conflict| conflict.chord == chord("Ctrl+C")));
    let f5 = conflicts
        .iter()
        .find(|conflict| conflict.chord == chord("F5"))
        .unwrap();
    assert_eq!(f5.actions, vec![copy.clone(), refresh.clone()]);
    assert!(conflicts
        .iter()
        .all(|conflict| conflict.platform == Platform::WindowsLinux));

    // Removing one side resolves only that conflict.
    draft.remove_binding(&copy, &chord("Ctrl+C")).unwrap();
    draft.remove_binding(&find, &chord("Ctrl+C")).unwrap();
    assert_eq!(draft.conflicts().len(), 1);
    assert_eq!(draft.conflicts()[0].chord, chord("F5"));
    draft.remove_binding(&copy, &chord("F5")).unwrap();
    assert!(draft.conflicts().is_empty());
    assert!(draft.conflict_free());
    assert_eq!(draft.action_for_chord(&chord("Ctrl+C")), Some(&interrupt));

    draft.add_binding(&copy, chord("Ctrl+C")).unwrap();
    assert!(!draft.conflict_free());
    draft.restore_defaults();
    assert!(draft.conflict_free());
    assert!(!draft.is_modified());
    assert_eq!(draft, ShortcutDraft::new(&registry, Platform::WindowsLinux));

    // Conflicts are per platform: the Windows draft does not leak into macOS.
    assert!(ShortcutDraft::new(&registry, Platform::MacOs).conflict_free());
}

#[test]
fn registry_rejects_invalid_too_many_duplicate_and_conflicting_defaults() {
    let mut registry = ActionRegistry::new();
    let base = ActionDefinition::builder(id("a.base"), "基础动作")
        .executor(|_| Ok(ActionOutput::new("ok")))
        .default_shortcut(Platform::WindowsLinux, chord("Ctrl+K"))
        .default_shortcut(Platform::MacOs, chord("Meta+K"))
        .build();
    registry.register(base).unwrap();
    assert_eq!(registry.len(), 1);

    let invalid = ActionDefinition::builder(id("a.invalid"), "非法默认")
        .executor(|_| Ok(ActionOutput::new("ok")))
        .default_shortcut(Platform::WindowsLinux, chord("A"))
        .build();
    assert_eq!(
        registry.register(invalid),
        Err(ActionRegistrationError::InvalidDefaultShortcut {
            action: id("a.invalid"),
            platform: Platform::WindowsLinux,
            chord: chord("A"),
            violation: ShortcutViolation::ModifierRequired
        })
    );
    assert_eq!(registry.len(), 1);
    assert!(!registry.contains(&id("a.invalid")));

    let invalid_mac = ActionDefinition::builder(id("a.invalid-mac"), "非法默认 Mac")
        .executor(|_| Ok(ActionOutput::new("ok")))
        .default_shortcut(Platform::MacOs, chord("Shift+A"))
        .build();
    assert_eq!(
        registry.register(invalid_mac),
        Err(ActionRegistrationError::InvalidDefaultShortcut {
            action: id("a.invalid-mac"),
            platform: Platform::MacOs,
            chord: chord("Shift+A"),
            violation: ShortcutViolation::ModifierRequired
        })
    );

    let too_many = ActionDefinition::builder(id("a.too-many"), "过多默认")
        .executor(|_| Ok(ActionOutput::new("ok")))
        .default_shortcuts(
            Platform::WindowsLinux,
            ["Ctrl+1", "Ctrl+2", "Ctrl+3", "Ctrl+4", "Ctrl+5"].map(chord),
        )
        .build();
    assert_eq!(
        registry.register(too_many),
        Err(ActionRegistrationError::TooManyDefaultShortcuts {
            action: id("a.too-many"),
            platform: Platform::WindowsLinux,
            count: 5,
            limit: MAX_SHORTCUTS_PER_ACTION
        })
    );

    let duplicate = ActionDefinition::builder(id("a.duplicate"), "重复默认")
        .executor(|_| Ok(ActionOutput::new("ok")))
        .default_shortcuts(Platform::WindowsLinux, [chord("Ctrl+J"), chord("Ctrl+J")])
        .build();
    assert_eq!(
        registry.register(duplicate),
        Err(ActionRegistrationError::DuplicateDefaultShortcut {
            action: id("a.duplicate"),
            platform: Platform::WindowsLinux,
            chord: chord("Ctrl+J")
        })
    );

    let conflict = ActionDefinition::builder(id("a.conflict"), "冲突默认")
        .executor(|_| Ok(ActionOutput::new("ok")))
        .default_shortcut(Platform::WindowsLinux, chord("Ctrl+K"))
        .build();
    assert_eq!(
        registry.register(conflict),
        Err(ActionRegistrationError::DefaultShortcutConflict {
            action: id("a.conflict"),
            platform: Platform::WindowsLinux,
            chord: chord("Ctrl+K"),
            conflicts_with: id("a.base")
        })
    );

    let without_shortcut = ActionDefinition::builder(id("a.button-only"), "只支持按钮")
        .executor(|_| Ok(ActionOutput::new("ok")))
        .triggers(ActionTriggers::BUTTON)
        .default_shortcut(Platform::WindowsLinux, chord("Ctrl+L"))
        .build();
    assert_eq!(
        registry.register(without_shortcut),
        Err(
            ActionRegistrationError::DefaultShortcutWithoutShortcutTrigger {
                action: id("a.button-only"),
                platform: Platform::WindowsLinux,
                chord: chord("Ctrl+L")
            }
        )
    );

    assert_eq!(registry.len(), 1);
    assert_eq!(
        registry.ids().map(ActionId::as_str).collect::<Vec<_>>(),
        vec!["a.base"]
    );

    // A failed registration does not reserve its id: a corrected definition
    // with the same id can still register.
    let corrected = ActionDefinition::builder(id("a.invalid"), "已修正默认")
        .executor(|_| Ok(ActionOutput::new("ok")))
        .default_shortcut(Platform::WindowsLinux, chord("Ctrl+Alt+I"))
        .build();
    registry.register(corrected).unwrap();
    assert!(registry.contains(&id("a.invalid")));

    // The same chord on different platforms is not a conflict; a same-platform
    // collision is rejected.
    let cross_platform = ActionDefinition::builder(id("a.cross-platform"), "跨平台默认")
        .executor(|_| Ok(ActionOutput::new("ok")))
        .default_shortcut(Platform::MacOs, chord("Meta+J"))
        .default_shortcut(Platform::WindowsLinux, chord("Alt+J"))
        .build();
    registry.register(cross_platform).unwrap();
    let same_platform = ActionDefinition::builder(id("a.same-platform"), "同平台冲突")
        .executor(|_| Ok(ActionOutput::new("ok")))
        .default_shortcut(Platform::WindowsLinux, chord("Alt+J"))
        .build();
    assert_eq!(
        registry.register(same_platform),
        Err(ActionRegistrationError::DefaultShortcutConflict {
            action: id("a.same-platform"),
            platform: Platform::WindowsLinux,
            chord: chord("Alt+J"),
            conflicts_with: id("a.cross-platform")
        })
    );
    assert_eq!(registry.len(), 3);

    // Valid edge defaults: standalone F5, macOS Command, and a full set of
    // four bindings for one action.
    let edge = ActionDefinition::builder(id("a.edges"), "边界默认")
        .executor(|_| Ok(ActionOutput::new("ok")))
        .default_shortcut(Platform::WindowsLinux, chord("F5"))
        .default_shortcut(Platform::MacOs, chord("Meta+Shift+P"))
        .build();
    registry.register(edge).unwrap();
    let four = ActionDefinition::builder(id("a.four"), "四个默认")
        .executor(|_| Ok(ActionOutput::new("ok")))
        .default_shortcuts(
            Platform::WindowsLinux,
            ["Ctrl+F1", "Ctrl+F2", "Ctrl+F3", "Ctrl+F4"].map(chord),
        )
        .build();
    registry.register(four).unwrap();
    assert_eq!(registry.len(), 5);

    let draft = ShortcutDraft::new(&registry, Platform::WindowsLinux);
    assert_eq!(draft.bindings_for(&id("a.four")).len(), 4);
    assert!(draft.conflict_free());
    assert_eq!(
        draft.bindings_for(&id("a.edges")).to_vec(),
        vec![chord("F5")]
    );
    let mac = ShortcutDraft::new(&registry, Platform::MacOs);
    assert_eq!(
        mac.bindings_for(&id("a.edges")).to_vec(),
        vec![chord("Meta+Shift+P")]
    );
    assert!(mac.conflict_free());
}
