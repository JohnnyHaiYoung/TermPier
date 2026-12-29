//! Platform-aware shortcut routing and hint tables.
//!
//! The router is a pure function over physical key state and focus region.
//! It is shared by the egui event loop and unit tests so macOS mappings can be
//! verified on Windows without pretending to be a real macOS run.

use crate::m1::actions::{ActionId, ActionRegistry, ActionTrigger, ShortcutChord, ShortcutKey};
use crate::m1::settings::{
    SettingsIssue, SettingsSection, SettingsValidationStage, ShortcutBinding, ShortcutsSettings,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Platform {
    WindowsLinux,
    MacOs,
}

impl Platform {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Platform::MacOs
        } else {
            Platform::WindowsLinux
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Platform::WindowsLinux => "Windows / Linux",
            Platform::MacOs => "macOS",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// ASCII letter lowercased, or punctuation such as ','.
    Char(char),
    F10,
    /// Other function keys: F1–F9 or F11–F12 (F10 keeps its legacy variant).
    Function(u8),
    Escape,
    Enter,
    Tab,
    Space,
    Backspace,
    Delete,
    Insert,
    Home,
    End,
    PageUp,
    PageDown,
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusRegion {
    Terminal,
    TextInput,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyInput {
    pub platform: Platform,
    pub key: Key,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub meta: bool,
    pub focus: FocusRegion,
    pub ime_composing: bool,
}

impl KeyInput {
    pub fn new(platform: Platform, key: Key, focus: FocusRegion) -> Self {
        Self {
            platform,
            key,
            ctrl: false,
            shift: false,
            alt: false,
            meta: false,
            focus,
            ime_composing: false,
        }
    }

    pub fn ctrl(mut self) -> Self {
        self.ctrl = true;
        self
    }

    pub fn shift(mut self) -> Self {
        self.shift = true;
        self
    }

    pub fn alt(mut self) -> Self {
        self.alt = true;
        self
    }

    pub fn meta(mut self) -> Self {
        self.meta = true;
        self
    }

    pub fn focus(mut self, focus: FocusRegion) -> Self {
        self.focus = focus;
        self
    }

    pub fn composing(mut self) -> Self {
        self.ime_composing = true;
        self
    }

    /// Canonical M1-07 chord for this key gesture, when the key is
    /// representable. The saved-bindings router compares this against the
    /// persisted shortcut keys; native clipboard events synthesize the
    /// equivalent C/V key input before calling the same resolver.
    pub fn chord(self) -> Option<ShortcutChord> {
        let key = match self.key {
            Key::Char(c) => ShortcutKey::Character(c.to_ascii_lowercase()),
            Key::F10 => ShortcutKey::Function(10),
            Key::Function(number) => ShortcutKey::Function(number),
            Key::Escape => ShortcutKey::Escape,
            Key::Enter => ShortcutKey::Enter,
            Key::Tab => ShortcutKey::Tab,
            Key::Space => ShortcutKey::Space,
            Key::Backspace => ShortcutKey::Backspace,
            Key::Delete => ShortcutKey::Delete,
            Key::Insert => ShortcutKey::Insert,
            Key::Home => ShortcutKey::Home,
            Key::End => ShortcutKey::End,
            Key::PageUp => ShortcutKey::PageUp,
            Key::PageDown => ShortcutKey::PageDown,
            Key::ArrowUp => ShortcutKey::ArrowUp,
            Key::ArrowDown => ShortcutKey::ArrowDown,
            Key::ArrowLeft => ShortcutKey::ArrowLeft,
            Key::ArrowRight => ShortcutKey::ArrowRight,
            Key::Other => return None,
        };
        Some(ShortcutChord {
            key,
            ctrl: self.ctrl,
            alt: self.alt,
            shift: self.shift,
            meta: self.meta,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShortcutAction {
    CopyTerminalText,
    PasteTerminalText,
    /// Ctrl+C in a terminal (Ctrl+Shift+C copies; Cmd+C copies on macOS).
    Interrupt,
    NewTerminal,
    CloseTab,
    Find,
    OpenSettings,
    ContextMenu,
}

/// Stable M1-07 action ids for the implemented application shortcut actions.
/// The application registry builds its [`crate::m1::actions::ActionDefinition`]s
/// from these ids; the generic `m1::actions` core intentionally knows no
/// UI-specific ids.
pub mod action_ids {
    pub const SETTINGS_OPEN: &str = "settings.open";
    pub const TERMINAL_NEW: &str = "terminal.new";
    pub const TERMINAL_CLOSE: &str = "terminal.close";
    pub const TERMINAL_COPY: &str = "terminal.copy";
    pub const TERMINAL_PASTE: &str = "terminal.paste";
    pub const TERMINAL_INTERRUPT: &str = "terminal.interrupt";
    pub const CONTEXT_MENU_OPEN: &str = "context_menu.open";

    // Menu-only real actions. They are registered with the application
    // registry (Menu trigger only) and execute the same menu handlers.
    pub const GROUP_NEW: &str = "group.new";
    pub const GROUP_RENAME: &str = "group.rename";
    pub const GROUP_MOVE: &str = "group.move";
    pub const GROUP_DELETE: &str = "group.delete";
    pub const HOST_ADD: &str = "host.add";
    pub const HOST_EDIT: &str = "host.edit";
    pub const HOST_MOVE: &str = "host.move";
    pub const HOST_OPEN: &str = "host.open";
    pub const HOST_DELETE: &str = "host.delete";
    /// Close one captured real SSH workspace generation (cancels its owned
    /// background work and disconnects only that workspace).
    pub const WORKSPACE_CLOSE: &str = "workspace.close";
    pub const TERMINAL_CLOSE_OTHERS: &str = "terminal.close_others";
    pub const TERMINAL_RENAME: &str = "terminal.rename";
    pub const TERMINAL_SIMULATE_RECONNECT: &str = "terminal.simulate_reconnect";
    pub const TERMINAL_NEW_AT_DIR: &str = "terminal.new_at_dir";
    pub const TERMINAL_CLEAR: &str = "terminal.clear";
    pub const LAYOUT_RESET_HOST: &str = "layout.reset_host";
    pub const FILE_OPEN_DIRECTORY: &str = "file.open_directory";
    pub const FILE_PREVIEW: &str = "file.preview";
    pub const FILE_COPY_PATH: &str = "file.copy_path";
    pub const FILE_REFRESH: &str = "file.refresh";
    pub const SETTINGS_TOGGLE_HIDDEN_FILES: &str = "settings.toggle_hidden_files";
    pub const SFTP_OPEN_DIRECTORY: &str = "sftp.open_directory";
    pub const SFTP_COPY_PATH: &str = "sftp.copy_path";
    pub const SFTP_REFRESH_FILES: &str = "sftp.refresh_files";
    pub const SFTP_DOWNLOAD: &str = "sftp.download";
    pub const SFTP_UPLOAD_HERE: &str = "sftp.upload_here";
    pub const SFTP_COPY: &str = "sftp.copy";
    pub const SFTP_CUT: &str = "sftp.cut";
    pub const SFTP_PASTE: &str = "sftp.paste";
    pub const SFTP_EDIT_OPEN: &str = "sftp.edit_open";
    pub const SFTP_RENAME_OPEN: &str = "sftp.rename_open";
    pub const SFTP_PERMISSIONS_OPEN: &str = "sftp.permissions_open";
    pub const SFTP_DELETE_OPEN: &str = "sftp.delete_open";
    pub const SFTP_MKDIR_OPEN: &str = "sftp.mkdir_open";
    pub const SFTP_CREATE_FILE_OPEN: &str = "sftp.create_file_open";
}

impl ShortcutAction {
    /// Every routed keyboard action, including the not-yet-implemented find.
    pub const ALL: [ShortcutAction; 8] = [
        ShortcutAction::CopyTerminalText,
        ShortcutAction::PasteTerminalText,
        ShortcutAction::Interrupt,
        ShortcutAction::NewTerminal,
        ShortcutAction::CloseTab,
        ShortcutAction::Find,
        ShortcutAction::OpenSettings,
        ShortcutAction::ContextMenu,
    ];

    /// Stable M1-07 action id for an implemented action. `Find` has no real
    /// executor yet: its routed key press still shows the honest
    /// "尚未实现" notice but it is never registered and never appears in a
    /// savable shortcut draft.
    pub fn action_id(self) -> Option<ActionId> {
        let id = match self {
            ShortcutAction::CopyTerminalText => action_ids::TERMINAL_COPY,
            ShortcutAction::PasteTerminalText => action_ids::TERMINAL_PASTE,
            ShortcutAction::Interrupt => action_ids::TERMINAL_INTERRUPT,
            ShortcutAction::NewTerminal => action_ids::TERMINAL_NEW,
            ShortcutAction::CloseTab => action_ids::TERMINAL_CLOSE,
            ShortcutAction::OpenSettings => action_ids::SETTINGS_OPEN,
            ShortcutAction::ContextMenu => action_ids::CONTEXT_MENU_OPEN,
            ShortcutAction::Find => return None,
        };
        Some(ActionId::new(id).expect("static action id is valid"))
    }

    /// Resolve a stable action id back to its routed keyboard action.
    /// Returns `None` for unregistered/unimplemented ids.
    pub fn from_action_id(action: &ActionId) -> Option<ShortcutAction> {
        ShortcutAction::ALL
            .into_iter()
            .find(|candidate| candidate.action_id().as_ref() == Some(action))
    }
}

/// Materialize the registry's platform defaults into the flat
/// [`ShortcutsSettings`] shape edited by SettingsDraft and persisted by the
/// Store. Registration order and default-chord order are preserved.
pub fn default_shortcut_settings(
    registry: &ActionRegistry,
    platform: Platform,
) -> ShortcutsSettings {
    let mut bindings = Vec::new();
    for definition in registry.actions() {
        if !definition.supports(ActionTrigger::Shortcut) {
            continue;
        }
        for chord in definition.default_shortcuts(platform) {
            bindings.push(ShortcutBinding::enabled(
                definition.id().as_str(),
                chord.to_string(),
            ));
        }
    }
    ShortcutsSettings { bindings }
}

/// Application-level checks the generic SettingsSnapshot cannot know: every
/// persisted shortcut must name a registered, shortcut-capable action and
/// its chord must parse and be legal on the current platform (ordinary keys
/// need Ctrl/Alt or macOS Command; F1–F12 may stand alone). Structural, count
/// and global-conflict validation remain owned by SettingsDraft.
pub fn validate_application_shortcut_settings(
    registry: &ActionRegistry,
    platform: Platform,
    shortcuts: &ShortcutsSettings,
) -> Vec<SettingsIssue> {
    let stage = SettingsValidationStage::Structure;
    let mut issues = Vec::new();
    for (index, binding) in shortcuts.bindings.iter().enumerate() {
        let action_text = binding.action_id.trim();
        let registered = ActionId::new(action_text)
            .ok()
            .and_then(|action| registry.get(&action))
            .is_some_and(|definition| definition.supports(ActionTrigger::Shortcut));
        if !registered {
            issues.push(SettingsIssue::new(
                stage,
                SettingsSection::Shortcuts,
                format!("shortcuts.bindings[{index}].action_id"),
                "shortcuts.action_id.unregistered",
                format!(
                    "第 {} 条快捷键绑定的动作 ID「{action_text}」未注册或不是可按快捷键触发的已实现动作；请选择已实现动作。",
                    index + 1
                ),
            ));
        }
        match ShortcutChord::parse(&binding.keys) {
            Ok(chord) => {
                if let Err(violation) = chord.validate_for(platform) {
                    issues.push(SettingsIssue::new(
                        stage,
                        SettingsSection::Shortcuts,
                        format!("shortcuts.bindings[{index}].keys"),
                        "shortcuts.keys.platform",
                        format!(
                            "第 {} 条快捷键绑定「{}」不符合当前平台规则：{violation}；普通键须含 Ctrl／Alt（macOS 可含 Command），F1–F12 可单独使用。",
                            index + 1,
                            binding.keys
                        ),
                    ));
                }
            }
            Err(error) => {
                issues.push(SettingsIssue::new(
                    stage,
                    SettingsSection::Shortcuts,
                    format!("shortcuts.bindings[{index}].keys"),
                    "shortcuts.keys.unparseable",
                    format!(
                        "第 {} 条快捷键绑定「{}」无法解析（{error}）；请使用类似 Ctrl+Shift+P 的单个按键加修饰键写法。",
                        index + 1,
                        binding.keys
                    ),
                ));
            }
        }
    }
    issues
}

/// Route one key press. None means the event belongs to the focused control,
/// the terminal program, or the platform text system.
pub fn route_key(input: KeyInput) -> Option<ShortcutAction> {
    // Never steal keys while an IME is composing; confirming a candidate must
    // not run SQL, close a tab, open settings or interrupt a terminal.
    if input.ime_composing {
        return None;
    }

    if input.key == Key::F10 {
        if input.shift && !input.ctrl && !input.alt && !input.meta {
            return Some(ShortcutAction::ContextMenu);
        }
        return None;
    }

    let Key::Char(raw) = input.key else {
        return None;
    };
    let c = raw.to_ascii_lowercase();

    match input.platform {
        Platform::WindowsLinux => {
            if input.alt || input.meta {
                return None;
            }
            if input.ctrl && input.shift {
                return match c {
                    'c' if input.focus == FocusRegion::Terminal => {
                        Some(ShortcutAction::CopyTerminalText)
                    }
                    'v' if input.focus == FocusRegion::Terminal => {
                        Some(ShortcutAction::PasteTerminalText)
                    }
                    't' => Some(ShortcutAction::NewTerminal),
                    'w' if input.focus == FocusRegion::Terminal => Some(ShortcutAction::CloseTab),
                    'f' if input.focus == FocusRegion::Terminal => Some(ShortcutAction::Find),
                    _ => None,
                };
            }
            if input.ctrl && !input.shift {
                if c == 'c' && input.focus == FocusRegion::Terminal {
                    return Some(ShortcutAction::Interrupt);
                }
                if c == ',' {
                    return Some(ShortcutAction::OpenSettings);
                }
                if c == 'w' && input.focus != FocusRegion::Terminal {
                    return Some(ShortcutAction::CloseTab);
                }
            }
            None
        }
        Platform::MacOs => {
            if input.alt {
                return None;
            }
            if input.meta && !input.ctrl {
                if input.shift {
                    return None;
                }
                return match c {
                    'c' if input.focus == FocusRegion::Terminal => {
                        Some(ShortcutAction::CopyTerminalText)
                    }
                    'v' if input.focus == FocusRegion::Terminal => {
                        Some(ShortcutAction::PasteTerminalText)
                    }
                    't' => Some(ShortcutAction::NewTerminal),
                    'w' => Some(ShortcutAction::CloseTab),
                    'f' if input.focus == FocusRegion::Terminal => Some(ShortcutAction::Find),
                    ',' => Some(ShortcutAction::OpenSettings),
                    _ => None,
                };
            }
            // Control+C keeps its interrupt meaning on macOS. Command+C is copy.
            if input.ctrl
                && !input.meta
                && !input.shift
                && c == 'c'
                && input.focus == FocusRegion::Terminal
            {
                return Some(ShortcutAction::Interrupt);
            }
            None
        }
    }
}

/// Clipboard events produced by egui-winit's native key adapter. On Windows and
/// Linux Ctrl+C, Ctrl+Shift+C, Ctrl+V and Ctrl+Shift+V arrive as Event::Copy /
/// Event::Paste instead of Event::Key, so routing must handle both forms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipboardEventKind {
    Copy,
    Cut,
    Paste,
}

/// Route a native clipboard event with the same platform and focus rules as
/// route_key. None means the event is not a terminal shortcut and may be left
/// to ordinary text editing (except that terminal paste is always consumed by
/// the application to avoid inserting clipboard content into the demo input).
pub fn route_clipboard_event(input: KeyInput, kind: ClipboardEventKind) -> Option<ShortcutAction> {
    if input.ime_composing || input.focus != FocusRegion::Terminal {
        return None;
    }
    let (ctrl, shift, alt, meta) = (input.ctrl, input.shift, input.alt, input.meta);
    match input.platform {
        Platform::WindowsLinux => {
            if alt || meta {
                return None;
            }
            match kind {
                ClipboardEventKind::Copy if ctrl && shift => Some(ShortcutAction::CopyTerminalText),
                ClipboardEventKind::Copy if ctrl && !shift => Some(ShortcutAction::Interrupt),
                ClipboardEventKind::Paste if ctrl && shift => {
                    Some(ShortcutAction::PasteTerminalText)
                }
                _ => None,
            }
        }
        Platform::MacOs => {
            if alt {
                return None;
            }
            match kind {
                ClipboardEventKind::Copy if meta && !ctrl && !shift => {
                    Some(ShortcutAction::CopyTerminalText)
                }
                ClipboardEventKind::Copy if ctrl && !meta && !shift => {
                    Some(ShortcutAction::Interrupt)
                }
                ClipboardEventKind::Paste if meta && !ctrl && !shift => {
                    Some(ShortcutAction::PasteTerminalText)
                }
                _ => None,
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShortcutHint {
    pub label: &'static str,
    pub keys: &'static str,
    pub scope: &'static str,
}

/// Hints shown in Settings. They are read-only in B01; remapping is a later batch.
pub fn shortcut_hints(platform: Platform) -> Vec<ShortcutHint> {
    match platform {
        Platform::WindowsLinux => vec![
            ShortcutHint {
                label: "同主机新终端（复制终端）",
                keys: "Ctrl+Shift+T",
                scope: "SSH 工作区",
            },
            ShortcutHint {
                label: "关闭当前页签",
                keys: "Ctrl+Shift+W",
                scope: "终端焦点",
            },
            ShortcutHint {
                label: "关闭普通编辑页",
                keys: "Ctrl+W",
                scope: "非终端页",
            },
            ShortcutHint {
                label: "复制终端所选文本",
                keys: "Ctrl+Shift+C",
                scope: "终端焦点",
            },
            ShortcutHint {
                label: "粘贴终端文本（多行先预览）",
                keys: "Ctrl+Shift+V",
                scope: "终端焦点",
            },
            ShortcutHint {
                label: "中断远端程序",
                keys: "Ctrl+C",
                scope: "终端焦点，保留中断语义",
            },
            ShortcutHint {
                label: "终端查找",
                keys: "Ctrl+Shift+F",
                scope: "终端焦点",
            },
            ShortcutHint {
                label: "打开设置",
                keys: "Ctrl+,",
                scope: "全局",
            },
            ShortcutHint {
                label: "打开当前对象菜单",
                keys: "右键 / Shift+F10 / ⋯",
                scope: "分组、文件、标签、终端",
            },
            ShortcutHint {
                label: "收起菜单、抽屉或退出专注",
                keys: "Esc",
                scope: "最上层临时界面",
            },
        ],
        Platform::MacOs => vec![
            ShortcutHint {
                label: "同主机新终端（复制终端）",
                keys: "⌘T",
                scope: "SSH 工作区",
            },
            ShortcutHint {
                label: "关闭当前页签",
                keys: "⌘W",
                scope: "当前窗口页签",
            },
            ShortcutHint {
                label: "复制终端所选文本",
                keys: "⌘C",
                scope: "终端焦点",
            },
            ShortcutHint {
                label: "粘贴终端文本（多行先预览）",
                keys: "⌘V",
                scope: "终端焦点",
            },
            ShortcutHint {
                label: "中断远端程序",
                keys: "⌃C",
                scope: "终端焦点，保留中断语义",
            },
            ShortcutHint {
                label: "终端查找",
                keys: "⌘F",
                scope: "终端焦点",
            },
            ShortcutHint {
                label: "打开设置",
                keys: "⌘,",
                scope: "全局",
            },
            ShortcutHint {
                label: "打开当前对象菜单",
                keys: "辅助点按 / Control 点按 / Shift+F10 / ⋯",
                scope: "分组、文件、标签、终端",
            },
            ShortcutHint {
                label: "收起菜单、抽屉或退出专注",
                keys: "Esc",
                scope: "最上层临时界面",
            },
        ],
    }
}

/// Pointer gesture hint for context menus. The pointer itself only opens a
/// menu; it never executes paste, run, delete or close actions.
pub fn context_menu_gesture(platform: Platform) -> &'static str {
    match platform {
        Platform::WindowsLinux => "右键、菜单键或 Shift+F10",
        Platform::MacOs => "辅助点按、双指点按或 Control 点按",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(key: char, focus: FocusRegion) -> KeyInput {
        KeyInput::new(Platform::WindowsLinux, Key::Char(key), focus)
    }

    fn mac(key: char, focus: FocusRegion) -> KeyInput {
        KeyInput::new(Platform::MacOs, Key::Char(key), focus)
    }

    #[test]
    fn windows_terminal_shortcuts() {
        assert_eq!(
            route_key(win('c', FocusRegion::Terminal).ctrl().shift()),
            Some(ShortcutAction::CopyTerminalText)
        );
        assert_eq!(
            route_key(win('v', FocusRegion::Terminal).ctrl().shift()),
            Some(ShortcutAction::PasteTerminalText)
        );
        assert_eq!(
            route_key(win('c', FocusRegion::Terminal).ctrl()),
            Some(ShortcutAction::Interrupt)
        );
        assert_eq!(
            route_key(win('t', FocusRegion::Terminal).ctrl().shift()),
            Some(ShortcutAction::NewTerminal)
        );
        assert_eq!(
            route_key(win('w', FocusRegion::Terminal).ctrl().shift()),
            Some(ShortcutAction::CloseTab)
        );
        assert_eq!(
            route_key(win('f', FocusRegion::Terminal).ctrl().shift()),
            Some(ShortcutAction::Find)
        );
        assert_eq!(
            route_key(win(',', FocusRegion::Terminal).ctrl()),
            Some(ShortcutAction::OpenSettings)
        );
        assert_eq!(
            route_key(KeyInput::new(Platform::WindowsLinux, Key::F10, FocusRegion::Other).shift()),
            Some(ShortcutAction::ContextMenu)
        );
    }

    #[test]
    fn windows_ctrl_c_in_text_input_is_left_to_the_text_system() {
        assert_eq!(route_key(win('c', FocusRegion::TextInput).ctrl()), None);
        assert_eq!(route_key(win('c', FocusRegion::Other).ctrl()), None);
        // Ctrl+Shift+C outside the terminal is not a copy-terminal shortcut.
        assert_eq!(
            route_key(win('c', FocusRegion::TextInput).ctrl().shift()),
            None
        );
        // Plain Ctrl+C never means interrupt outside the terminal.
        assert_eq!(route_key(win('v', FocusRegion::Terminal).ctrl()), None);
        // Ctrl+Shift+C must not be classified as interrupt.
        assert_ne!(
            route_key(win('c', FocusRegion::Terminal).ctrl().shift()),
            Some(ShortcutAction::Interrupt)
        );
    }

    #[test]
    fn macos_uses_command_for_copy_and_control_for_interrupt() {
        assert_eq!(
            route_key(mac('c', FocusRegion::Terminal).meta()),
            Some(ShortcutAction::CopyTerminalText)
        );
        assert_eq!(
            route_key(mac('v', FocusRegion::Terminal).meta()),
            Some(ShortcutAction::PasteTerminalText)
        );
        assert_eq!(
            route_key(mac('c', FocusRegion::Terminal).ctrl()),
            Some(ShortcutAction::Interrupt)
        );
        assert_eq!(
            route_key(mac('t', FocusRegion::Terminal).meta()),
            Some(ShortcutAction::NewTerminal)
        );
        assert_eq!(
            route_key(mac('w', FocusRegion::Terminal).meta()),
            Some(ShortcutAction::CloseTab)
        );
        assert_eq!(
            route_key(mac('f', FocusRegion::Terminal).meta()),
            Some(ShortcutAction::Find)
        );
        assert_eq!(
            route_key(mac(',', FocusRegion::TextInput).meta()),
            Some(ShortcutAction::OpenSettings)
        );
        assert_eq!(
            route_key(KeyInput::new(Platform::MacOs, Key::F10, FocusRegion::Other).shift()),
            Some(ShortcutAction::ContextMenu)
        );
    }

    #[test]
    fn macos_command_c_in_text_input_is_not_a_terminal_action() {
        assert_eq!(route_key(mac('c', FocusRegion::TextInput).meta()), None);
        assert_eq!(route_key(mac('v', FocusRegion::TextInput).meta()), None);
        // Windows-style chords are not the macOS terminal copy/paste/close keys.
        assert_eq!(
            route_key(mac('t', FocusRegion::Terminal).ctrl().shift()),
            None
        );
        assert_eq!(
            route_key(mac('c', FocusRegion::Terminal).ctrl().shift()),
            None
        );
        // macOS Cmd+W closes the page; Cmd+Shift+W is not mapped.
        assert_eq!(
            route_key(mac('w', FocusRegion::Terminal).meta().shift()),
            None
        );
    }

    #[test]
    fn platform_chords_do_not_leak() {
        assert_eq!(route_key(win('t', FocusRegion::Terminal).meta()), None);
        assert_eq!(route_key(win('w', FocusRegion::Terminal).ctrl()), None);
        assert_eq!(
            route_key(win('c', FocusRegion::Terminal).alt().ctrl()),
            None
        );
        assert_eq!(route_key(mac('t', FocusRegion::Terminal).ctrl()), None);
        assert_eq!(
            route_key(mac('c', FocusRegion::Terminal).alt().meta()),
            None
        );
    }

    #[test]
    fn ime_composition_blocks_every_action() {
        for platform in [Platform::WindowsLinux, Platform::MacOs] {
            let all = [
                win('c', FocusRegion::Terminal).ctrl().shift(),
                win('c', FocusRegion::Terminal).ctrl(),
                win('t', FocusRegion::Terminal).ctrl().shift(),
                win('w', FocusRegion::Terminal).ctrl().shift(),
                win('f', FocusRegion::Terminal).ctrl().shift(),
                win(',', FocusRegion::Terminal).ctrl(),
                KeyInput::new(platform, Key::F10, FocusRegion::Other).shift(),
                mac('c', FocusRegion::Terminal).meta(),
                mac('v', FocusRegion::Terminal).meta(),
                mac('t', FocusRegion::Terminal).meta(),
                mac('w', FocusRegion::Terminal).meta(),
                mac(',', FocusRegion::TextInput).meta(),
                mac('c', FocusRegion::Terminal).ctrl(),
            ];
            for input in all {
                assert_eq!(route_key(input.composing()), None, "{input:?}");
            }
        }
    }

    #[test]
    fn close_tab_focus_rules() {
        // Terminal uses Ctrl+Shift+W, ordinary pages use Ctrl+W on Windows/Linux.
        assert_eq!(route_key(win('w', FocusRegion::Terminal).ctrl()), None);
        assert_eq!(
            route_key(win('w', FocusRegion::Other).ctrl()),
            Some(ShortcutAction::CloseTab)
        );
        assert_eq!(route_key(win('w', FocusRegion::Other).ctrl().shift()), None);
        // macOS uses Cmd+W in either focus region.
        assert_eq!(
            route_key(mac('w', FocusRegion::Other).meta()),
            Some(ShortcutAction::CloseTab)
        );
    }

    #[test]
    fn native_clipboard_events_keep_terminal_interrupt_and_paste_semantics() {
        let win = |focus: FocusRegion, ctrl: bool, shift: bool, meta: bool| {
            let mut input = KeyInput::new(Platform::WindowsLinux, Key::Other, focus);
            input.ctrl = ctrl;
            input.shift = shift;
            input.meta = meta;
            input
        };
        let mac = |focus: FocusRegion, ctrl: bool, shift: bool, meta: bool| {
            let mut input = KeyInput::new(Platform::MacOs, Key::Other, focus);
            input.ctrl = ctrl;
            input.shift = shift;
            input.meta = meta;
            input
        };
        // egui-winit turns Ctrl+C on Windows into Event::Copy with command+ctrl modifiers.
        assert_eq!(
            route_clipboard_event(
                win(FocusRegion::Terminal, true, false, false),
                ClipboardEventKind::Copy
            ),
            Some(ShortcutAction::Interrupt)
        );
        assert_eq!(
            route_clipboard_event(
                win(FocusRegion::Terminal, true, true, false),
                ClipboardEventKind::Copy
            ),
            Some(ShortcutAction::CopyTerminalText)
        );
        assert_eq!(
            route_clipboard_event(
                win(FocusRegion::Terminal, true, true, false),
                ClipboardEventKind::Paste
            ),
            Some(ShortcutAction::PasteTerminalText)
        );
        // Plain Ctrl+V is not the terminal paste chord; the app still consumes it separately.
        assert_eq!(
            route_clipboard_event(
                win(FocusRegion::Terminal, true, false, false),
                ClipboardEventKind::Paste
            ),
            None
        );
        // Outside terminal focus (or while composing) native clipboard events stay native.
        assert_eq!(
            route_clipboard_event(
                win(FocusRegion::TextInput, true, false, false),
                ClipboardEventKind::Copy
            ),
            None
        );
        assert_eq!(
            route_clipboard_event(
                win(FocusRegion::Terminal, true, false, false).composing(),
                ClipboardEventKind::Copy
            ),
            None
        );
        assert_eq!(
            route_clipboard_event(
                win(FocusRegion::Terminal, true, true, false).composing(),
                ClipboardEventKind::Paste
            ),
            None
        );
        // macOS: Cmd+C copies, Ctrl+C interrupts, Cmd+V pastes.
        assert_eq!(
            route_clipboard_event(
                mac(FocusRegion::Terminal, false, false, true),
                ClipboardEventKind::Copy
            ),
            Some(ShortcutAction::CopyTerminalText)
        );
        assert_eq!(
            route_clipboard_event(
                mac(FocusRegion::Terminal, true, false, false),
                ClipboardEventKind::Copy
            ),
            Some(ShortcutAction::Interrupt)
        );
        assert_eq!(
            route_clipboard_event(
                mac(FocusRegion::Terminal, false, false, true),
                ClipboardEventKind::Paste
            ),
            Some(ShortcutAction::PasteTerminalText)
        );
        assert_eq!(
            route_clipboard_event(
                mac(FocusRegion::TextInput, false, false, true),
                ClipboardEventKind::Copy
            ),
            None
        );
    }

    #[test]
    fn hints_match_platform_and_cover_required_actions() {
        let win_hints = shortcut_hints(Platform::WindowsLinux);
        let win_keys: Vec<&str> = win_hints.iter().map(|h| h.keys).collect();
        assert!(win_keys.contains(&"Ctrl+Shift+T"));
        assert!(win_keys.contains(&"Ctrl+Shift+C"));
        assert!(win_keys.contains(&"Ctrl+C"));
        assert!(win_keys.contains(&"Ctrl+,"));
        let mac_hints = shortcut_hints(Platform::MacOs);
        let mac_keys: Vec<&str> = mac_hints.iter().map(|h| h.keys).collect();
        assert!(mac_keys.contains(&"⌘T"));
        assert!(mac_keys.contains(&"⌘C"));
        assert!(mac_keys.contains(&"⌃C"));
        assert!(mac_keys.contains(&"⌘,"));
        assert!(context_menu_gesture(Platform::MacOs).contains("Control 点按"));
        assert!(context_menu_gesture(Platform::WindowsLinux).contains("Shift+F10"));
    }
}
