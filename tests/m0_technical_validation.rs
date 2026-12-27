use termpier::m0::{
    ExitAssessment, GenerationRegistry, M0Report, TargetError, TargetOutcome, TargetSnapshot,
    TerminalConfigError, TerminalProbe, ValidationCheck, ValidationPlatform, ValidationRecord,
    DEFAULT_SCROLLBACK_LINES, REQUIRED_CHECKS, SCROLLBACK_OPTIONS,
};

#[test]
fn terminal_history_defaults_to_ten_thousand_lines() {
    assert_eq!(DEFAULT_SCROLLBACK_LINES, 10_000);
    assert_eq!(SCROLLBACK_OPTIONS, [1_000, 5_000, 10_000, 50_000]);
    let terminal = TerminalProbe::with_default_history(24, 80).unwrap();
    assert_eq!(terminal.scrollback_capacity(), 10_000);
}

#[test]
fn terminal_rejects_invalid_dimensions_and_history_options() {
    assert_eq!(
        TerminalProbe::with_default_history(0, 80).err(),
        Some(TerminalConfigError::ZeroRows)
    );
    assert_eq!(
        TerminalProbe::with_default_history(24, 0).err(),
        Some(TerminalConfigError::ZeroColumns)
    );
    assert_eq!(
        TerminalProbe::new(24, 80, 4_000).err(),
        Some(TerminalConfigError::UnsupportedScrollback(4_000))
    );
}

#[test]
fn terminal_consumes_split_utf8_and_preserves_wide_character_cells() {
    let input = "A中🙂B".as_bytes();
    let mut whole = TerminalProbe::with_default_history(4, 30).unwrap();
    let mut split = TerminalProbe::with_default_history(4, 30).unwrap();
    assert_eq!(whole.process(input), input.len());
    for byte in input.chunks(1) {
        assert_eq!(split.process(byte), 1);
    }
    assert_eq!(whole.contents(), split.contents());
    assert!(whole.contents().contains("A中🙂B"));
    assert_eq!(whole.cell_contents(0, 1).as_deref(), Some("中"));
    assert_eq!(whole.cell_is_wide(0, 1), Some(true));
    assert_eq!(whole.cell_is_wide_continuation(0, 2), Some(true));
}

#[test]
fn terminal_interprets_ansi_color_and_cursor_sequences() {
    let mut terminal = TerminalProbe::with_default_history(5, 20).unwrap();
    terminal.process(b"x\x1b[31mR\x1b[0m\x1b[3;5H");
    assert_eq!(terminal.cell_contents(0, 1).as_deref(), Some("R"));
    assert_eq!(terminal.cell_foreground(0, 1), Some(vt100::Color::Idx(1)));
    assert_eq!(terminal.cursor_position(), (2, 4));
    assert!(!terminal.contents().contains("[31m"));
}

#[test]
fn terminal_alternate_screen_restores_primary_contents() {
    let mut terminal = TerminalProbe::with_default_history(5, 30).unwrap();
    terminal.process(b"primary\x1b[?1049halternate");
    assert!(terminal.alternate_screen());
    assert!(terminal.contents().contains("alternate"));
    assert!(!terminal.contents().contains("primary"));
    terminal.process(b"\x1b[?1049l");
    assert!(!terminal.alternate_screen());
    assert!(terminal.contents().contains("primary"));
    assert!(!terminal.contents().contains("alternate"));
}

#[test]
fn terminal_resize_updates_the_real_grid() {
    let mut terminal = TerminalProbe::with_default_history(24, 80).unwrap();
    terminal.process(b"before-resize");
    terminal.resize(40, 120).unwrap();
    assert_eq!(terminal.size(), (40, 120));
    assert!(terminal.contents().contains("before-resize"));
    assert_eq!(terminal.resize(0, 120), Err(TerminalConfigError::ZeroRows));
    assert_eq!(terminal.size(), (40, 120));
}

#[test]
fn terminal_scrollback_is_bounded_under_large_output() {
    let mut terminal = TerminalProbe::with_scrollback(3, 40, 5).unwrap();
    for index in 0..500 {
        terminal.process(format!("line-{index}\r\n").as_bytes());
    }
    assert_eq!(terminal.scrollback_capacity(), 5);
    assert!(terminal.scrollback_len() <= 5);
    assert!(terminal.contents().contains("line-499"));
}

fn target(workspace: &str, generation: u64, request: u64) -> TargetSnapshot {
    TargetSnapshot::new(workspace, generation, request).unwrap()
}

#[test]
fn target_snapshots_require_explicit_valid_identity() {
    assert_eq!(
        TargetSnapshot::new(" ", 1, 1).err(),
        Some(TargetError::EmptyWorkspaceId)
    );
    assert_eq!(
        TargetSnapshot::new("workspace-a", 0, 1).err(),
        Some(TargetError::ZeroGeneration)
    );
    assert_eq!(
        TargetSnapshot::new("workspace-a", 1, 0).err(),
        Some(TargetError::ZeroRequestId)
    );
}

#[test]
fn generation_registry_accepts_only_the_immutable_current_target() {
    let mut registry = GenerationRegistry::default();
    registry.register("workspace-a", 1).unwrap();
    registry.register("workspace-b", 1).unwrap();
    let a = target("workspace-a", 1, 10);
    let b = target("workspace-b", 1, 11);
    assert_eq!(registry.validate(&a), TargetOutcome::Current);
    assert_eq!(registry.validate(&b), TargetOutcome::Current);
    assert_eq!(registry.reconnect("workspace-a"), Some(2));
    assert_eq!(
        registry.validate(&a),
        TargetOutcome::StaleGeneration {
            received: 1,
            current: 2
        }
    );
    assert_eq!(registry.validate(&b), TargetOutcome::Current);
    assert_eq!(registry.discarded(), 1);
}

#[test]
fn generation_registry_rejects_unknown_workspaces() {
    let mut registry = GenerationRegistry::default();
    assert_eq!(
        registry.validate(&target("missing", 1, 1)),
        TargetOutcome::UnknownWorkspace
    );
    assert_eq!(registry.discarded(), 1);
}

#[test]
fn m0_report_requires_evidence_for_every_required_check() {
    let report = M0Report::default();
    let assessment = report.assess();
    assert!(!assessment.ready);
    assert_eq!(assessment.missing.len(), REQUIRED_CHECKS.len());
    assert_eq!(assessment.missing_platforms.len(), 30);
}

#[test]
fn m0_report_rejects_empty_passing_evidence_and_block_reasons() {
    assert!(ValidationRecord::passed(
        ValidationCheck::TerminalState,
        ValidationPlatform::WindowsX64,
        " "
    )
    .is_err());
    assert!(ValidationRecord::blocked(
        ValidationCheck::Packaging,
        ValidationPlatform::WindowsX64,
        ""
    )
    .is_err());
}

#[test]
fn m0_report_rejects_shared_loopback_or_single_client_only() {
    for platform in [
        ValidationPlatform::Shared,
        ValidationPlatform::LoopbackOpenSsh,
        ValidationPlatform::WindowsX64,
        ValidationPlatform::MacOsAppleSilicon,
        ValidationPlatform::LinuxX86_64,
    ] {
        let mut report = M0Report::default();
        for check in REQUIRED_CHECKS {
            report.add(ValidationRecord::passed(check, platform, "test fixture").unwrap());
        }
        let assessment = report.assess();
        assert!(!assessment.ready, "{platform:?} alone must not qualify");
        assert_eq!(assessment.missing.len(), REQUIRED_CHECKS.len());
    }
}

// Independent v1 expectations: do not generate the passing fixture from the
// production policy, or a dropped requirement would also disappear here.
fn expected_slots() -> Vec<(ValidationCheck, ValidationPlatform)> {
    use ValidationCheck::*;
    use ValidationPlatform::*;

    let mut slots = Vec::new();
    for check in REQUIRED_CHECKS {
        slots.push((check, WindowsX64));
        slots.push((check, MacOsAppleSilicon));
        if matches!(check, DesktopInput | TerminalState) {
            slots.push((check, LinuxX86_64X11));
            slots.push((check, LinuxX86_64Wayland));
        } else {
            slots.push((check, LinuxX86_64));
        }
    }
    for check in [SshInteroperability, SftpInteroperability] {
        slots.push((check, Ubuntu2404OpenSsh96p1));
        slots.push((check, Ubuntu2204OpenSsh89p1));
    }
    slots
}

fn fixture_except(omit: Option<(ValidationCheck, ValidationPlatform)>) -> M0Report {
    let mut report = M0Report::default();
    for (check, platform) in expected_slots() {
        if Some((check, platform)) != omit {
            let reference = format!("fixture/{check:?}/{platform:?}");
            report.add(ValidationRecord::passed(check, platform, reference).unwrap());
        }
    }
    report
}

#[test]
fn m0_report_identifies_each_missing_platform_even_with_supplemental_evidence() {
    let slots = expected_slots();
    assert_eq!(slots.len(), 30);
    for (check, platform) in slots {
        let mut report = fixture_except(Some((check, platform)));
        for supplemental in [
            ValidationPlatform::Shared,
            ValidationPlatform::LoopbackOpenSsh,
        ] {
            report.add(ValidationRecord::passed(check, supplemental, "supplement").unwrap());
        }
        let assessment = report.assess();
        assert!(!assessment.ready, "missing {check:?}/{platform:?}");
        assert_eq!(assessment.missing, [check].into());
        assert_eq!(assessment.missing_platforms, [(check, platform)].into());
        assert!(assessment.issues.is_empty());
    }
}

#[test]
fn m0_report_generic_linux_and_duplicate_x11_do_not_cover_wayland() {
    let check = ValidationCheck::DesktopInput;
    let missing = (check, ValidationPlatform::LinuxX86_64Wayland);
    let mut report = fixture_except(Some(missing));
    for platform in [
        ValidationPlatform::LinuxX86_64,
        ValidationPlatform::LinuxX86_64X11,
    ] {
        report.add(ValidationRecord::passed(check, platform, "more Linux evidence").unwrap());
    }
    let assessment = report.assess();
    assert!(!assessment.ready);
    assert_eq!(assessment.missing_platforms, [missing].into());
}

#[test]
fn m0_report_does_not_hide_pending_or_blocked_platforms() {
    let mut report = fixture_except(None);
    assert!(report.assess().ready);
    report.add(ValidationRecord::pending(
        ValidationCheck::DesktopInput,
        ValidationPlatform::MacOsAppleSilicon,
    ));
    report.add(
        ValidationRecord::blocked(
            ValidationCheck::Packaging,
            ValidationPlatform::LinuxX86_64,
            "missing signing identity",
        )
        .unwrap(),
    );
    let assessment = report.assess();
    assert!(!assessment.ready);
    assert!(assessment.missing.is_empty());
    assert!(assessment.missing_platforms.is_empty());
    assert_eq!(assessment.issues.len(), 2);
}

#[test]
fn m0_report_ready_only_with_complete_passing_evidence() {
    let report = fixture_except(None);
    assert_eq!(
        report.assess(),
        ExitAssessment {
            ready: true,
            missing: Default::default(),
            missing_platforms: Default::default(),
            issues: Vec::new(),
        }
    );
}
