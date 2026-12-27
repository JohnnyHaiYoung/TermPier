//! Platform modifier conversion tests for the shared ShortcutChord model:
//! macOS Command (Meta) versus Windows/Linux Ctrl and Alt parsing, display and
//! legality, plus the application registry's per-platform defaults and routing.

use termpier::app::{default_application_action_registry, default_application_shortcuts};
use termpier::m1::actions::{ShortcutChord, ShortcutKey, ShortcutViolation};
use termpier::shortcuts::{
    action_ids, route_key, FocusRegion, Key, KeyInput, Platform, ShortcutAction,
};

fn chord(text: &str) -> ShortcutChord {
    ShortcutChord::parse(text).unwrap_or_else(|error| panic!("cannot parse {text:?}: {error}"))
}

fn character_key(c: char) -> ShortcutChord {
    ShortcutChord::new(ShortcutKey::Character(c))
}

#[test]
fn command_and_ctrl_alt_aliases_parse_to_the_same_canonical_modifier_flags() {
    let command_k = character_key('k').with_meta();
    for text in [
        "⌘K",
        "⌘k",
        "Cmd+K",
        "cmd+k",
        "Command+K",
        "command + k",
        "Meta+K",
        "Super+K",
        "Win+K",
    ] {
        assert_eq!(chord(text), command_k, "{text:?} must mean Command/Meta+K");
    }

    let ctrl_k = character_key('k').with_ctrl();
    for text in ["Ctrl+K", "CTRL+K", "Control+K", "⌃K"] {
        assert_eq!(chord(text), ctrl_k, "{text:?} must mean Control+K");
    }

    let option_k = character_key('k').with_alt();
    for text in ["Alt+K", "ALT+K", "Option+K", "Opt+K", "⌥K"] {
        assert_eq!(chord(text), option_k, "{text:?} must mean Alt/Option+K");
    }

    let all = character_key('k')
        .with_ctrl()
        .with_alt()
        .with_shift()
        .with_meta();
    for text in [
        "Ctrl+Alt+Shift+Meta+K",
        "Control+Option+Shift+Command+K",
        "shift+command+alt+control+k",
        "⌃⌥⇧⌘K",
    ] {
        assert_eq!(chord(text), all, "{text:?} must include all four modifiers");
    }
    // Canonical text order is Ctrl, Alt, Shift, Meta regardless of input order.
    assert_eq!(all.to_string(), "Ctrl+Alt+Shift+Meta+K");
    // Commands/aliases still obey duplicate and missing-key diagnostics.
    assert!(ShortcutChord::parse("⌘").is_err());
    assert!(ShortcutChord::parse("Ctrl+Cmd+Command+K").is_err());
}

#[test]
fn platform_labels_distinguish_mac_command_symbols_from_windows_ctrl_alt_text() {
    let command_k = character_key('k').with_meta();
    assert_eq!(command_k.label(Platform::WindowsLinux), "Meta+K");
    assert_eq!(command_k.label(Platform::MacOs), "⌘K");

    let ctrl_k = character_key('k').with_ctrl();
    assert_eq!(ctrl_k.label(Platform::WindowsLinux), "Ctrl+K");
    assert_eq!(ctrl_k.label(Platform::MacOs), "⌃K");

    let option_k = character_key('k').with_alt();
    assert_eq!(option_k.label(Platform::WindowsLinux), "Alt+K");
    assert_eq!(option_k.label(Platform::MacOs), "⌥K");

    let all = character_key('k')
        .with_ctrl()
        .with_alt()
        .with_shift()
        .with_meta();
    assert_eq!(all.label(Platform::WindowsLinux), "Ctrl+Alt+Shift+Meta+K");
    assert_eq!(all.label(Platform::MacOs), "⌃⌥⇧⌘K");
    // Both platform-facing labels parse back to the same canonical identity.
    assert_eq!(chord(&all.label(Platform::WindowsLinux)), all);
    assert_eq!(chord(&all.label(Platform::MacOs)), all);

    // The app registry's real platform defaults: Command on macOS, Ctrl+Shift
    // on Windows/Linux; macOS Control stays Control for interrupt.
    let win = default_application_shortcuts(Platform::WindowsLinux);
    let mac = default_application_shortcuts(Platform::MacOs);
    let find =
        |settings: &termpier::m1::settings::ShortcutsSettings, action: &str| -> ShortcutChord {
            let binding = settings
                .bindings
                .iter()
                .find(|binding| binding.action_id == action && binding.enabled)
                .unwrap_or_else(|| panic!("missing enabled default for {action}"));
            chord(&binding.keys)
        };
    let win_copy = find(&win, action_ids::TERMINAL_COPY);
    let mac_copy = find(&mac, action_ids::TERMINAL_COPY);
    assert_eq!(win_copy, chord("Ctrl+Shift+C"));
    assert_eq!(win_copy.label(Platform::WindowsLinux), "Ctrl+Shift+C");
    assert_eq!(mac_copy, chord("Command+C"));
    assert_eq!(mac_copy.label(Platform::MacOs), "⌘C");
    assert_ne!(
        win_copy, mac_copy,
        "copy is Ctrl+Shift+C on Windows, Command+C on macOS"
    );

    let win_new = find(&win, action_ids::TERMINAL_NEW);
    let mac_new = find(&mac, action_ids::TERMINAL_NEW);
    assert_eq!(win_new.label(Platform::WindowsLinux), "Ctrl+Shift+T");
    assert_eq!(mac_new.label(Platform::MacOs), "⌘T");
    assert_eq!(
        find(&win, action_ids::SETTINGS_OPEN).label(Platform::WindowsLinux),
        "Ctrl+,"
    );
    assert_eq!(
        find(&mac, action_ids::SETTINGS_OPEN).label(Platform::MacOs),
        "⌘,"
    );
    let mac_interrupt = find(&mac, action_ids::TERMINAL_INTERRUPT);
    assert_eq!(mac_interrupt, chord("Ctrl+C"));
    assert_eq!(mac_interrupt.label(Platform::MacOs), "⌃C");
    assert_ne!(
        mac_interrupt, mac_copy,
        "macOS keeps Control+C as interrupt, distinct from Command+C copy"
    );
}

#[test]
fn platform_legality_accepts_windows_ctrl_alt_and_mac_command_but_rejects_shift_only() {
    let windows = Platform::WindowsLinux;
    let mac = Platform::MacOs;

    // Windows/Linux: Ctrl or Alt (in any combination) satisfies the modifier
    // requirement for an ordinary key.
    for text in [
        "Ctrl+K",
        "Alt+K",
        "Ctrl+Alt+K",
        "Ctrl+Shift+T",
        "Alt+Shift+S",
        "Ctrl+Alt+Delete",
        "Ctrl+Space",
    ] {
        assert_eq!(chord(text).validate_for(windows), Ok(()), "{text}");
    }
    assert_eq!(
        chord("Meta+K").validate_for(windows),
        Err(ShortcutViolation::ModifierRequired),
        "Command-only is not a Windows/Linux primary modifier"
    );
    for text in ["K", "Shift+K"] {
        assert_eq!(
            chord(text).validate_for(windows),
            Err(ShortcutViolation::ModifierRequired),
            "{text}"
        );
    }

    // macOS: Command (Meta) is a primary modifier; Control and Option also
    // remain legal (Control+C interrupt), but plain/Shift-only keys are not.
    for text in [
        "Command+K",
        "Meta+K",
        "⌘K",
        "Ctrl+K",
        "Option+K",
        "⌥K",
        "⌃⌥⇧⌘K",
        "Command+Option+Space",
    ] {
        assert_eq!(chord(text).validate_for(mac), Ok(()), "{text}");
    }
    for text in ["K", "Shift+K"] {
        assert_eq!(
            chord(text).validate_for(mac),
            Err(ShortcutViolation::ModifierRequired),
            "{text}"
        );
    }

    // Function keys are legal standalone on both platforms; invalid function
    // numbers remain invalid regardless of modifiers.
    for text in ["F1", "F5", "F12"] {
        assert_eq!(chord(text).validate_for(windows), Ok(()), "{text}");
        assert_eq!(chord(text).validate_for(mac), Ok(()), "{text}");
    }
    assert_eq!(
        ShortcutChord::new(ShortcutKey::Function(13)).validate_for(windows),
        Err(ShortcutViolation::InvalidFunctionKey(13))
    );
    assert_eq!(
        ShortcutChord::new(ShortcutKey::Function(13)).validate_for(mac),
        Err(ShortcutViolation::InvalidFunctionKey(13))
    );
}

#[test]
fn registry_defaults_and_key_input_chords_agree_on_platform_modifier_conversion() {
    let registry = default_application_action_registry();
    for platform in [Platform::WindowsLinux, Platform::MacOs] {
        let settings = default_application_shortcuts(platform);
        assert!(!settings.bindings.is_empty());
        for binding in &settings.bindings {
            let parsed = chord(&binding.keys);
            assert_eq!(
                parsed.validate_for(platform),
                Ok(()),
                "default binding {:?} on {platform:?} must be legal",
                binding.keys
            );
            assert_eq!(
                parsed.to_string(),
                binding.keys,
                "persisted default text must be the canonical portable form"
            );
            let Some(action_id) =
                termpier::m1::actions::ActionId::new(binding.action_id.clone()).ok()
            else {
                panic!("invalid action id {}", binding.action_id);
            };
            let defaults = registry
                .default_shortcuts_for(&action_id, platform)
                .unwrap_or_else(|| panic!("{} is not a shortcut action", binding.action_id));
            assert!(defaults.contains(&parsed));
        }
    }

    // The platform-independent key event representation converts the same
    // native modifiers into canonical ShortcutChord flags and routing:
    // Windows Ctrl+C interrupts, macOS Command+C copies while Control+C interrupts.
    let windows_ctrl_c = KeyInput::new(
        Platform::WindowsLinux,
        Key::Char('c'),
        FocusRegion::Terminal,
    )
    .ctrl();
    assert_eq!(windows_ctrl_c.chord(), Some(chord("Ctrl+C")));
    assert_eq!(route_key(windows_ctrl_c), Some(ShortcutAction::Interrupt));

    let mac_command_c =
        KeyInput::new(Platform::MacOs, Key::Char('c'), FocusRegion::Terminal).meta();
    assert_eq!(mac_command_c.chord(), Some(chord("⌘C")));
    assert_eq!(
        route_key(mac_command_c),
        Some(ShortcutAction::CopyTerminalText)
    );
    let mac_control_c =
        KeyInput::new(Platform::MacOs, Key::Char('c'), FocusRegion::Terminal).ctrl();
    assert_eq!(mac_control_c.chord(), Some(chord("⌃C")));
    assert_eq!(route_key(mac_control_c), Some(ShortcutAction::Interrupt));
    // Windows does not treat Meta/Command as Ctrl+Shift copy.
    let windows_meta_c = KeyInput::new(
        Platform::WindowsLinux,
        Key::Char('c'),
        FocusRegion::Terminal,
    )
    .meta()
    .shift();
    assert_eq!(windows_meta_c.chord(), Some(chord("Meta+Shift+C")));
    assert_eq!(route_key(windows_meta_c), None);
    assert_eq!(
        chord("Meta+Shift+C").validate_for(Platform::WindowsLinux),
        Err(ShortcutViolation::ModifierRequired)
    );
    // F10 context menu is Shift+F10 on both platforms and stays canonical.
    for platform in [Platform::WindowsLinux, Platform::MacOs] {
        let context_menu = KeyInput::new(platform, Key::F10, FocusRegion::Other).shift();
        assert_eq!(context_menu.chord(), Some(chord("Shift+F10")));
        assert_eq!(route_key(context_menu), Some(ShortcutAction::ContextMenu));
    }
}
