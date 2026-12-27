//! M1-07 unified action registry and shortcut model (core only, no UI).
//!
//! This module is the single source of truth for executable actions. Every
//! entry point (button, menu and keyboard shortcut) must call
//! [`ActionRegistry::dispatch`] with the same [`ActionInvocation`]. Availability,
//! permission, confirmation and the executor all live on the registered
//! [`ActionDefinition`]; entries never duplicate that logic. UI code calls
//! [`ActionRegistry::evaluate`] only to render enabled/disabled state and focus
//! rules, never to decide whether an action may run on its own.
//!
//! Invariants enforced by [`ActionRegistry::register`]:
//!
//! * an action without a real executor cannot be registered;
//! * action ids are unique and defined by our stable [`ActionId`] grammar;
//! * default shortcuts follow the same platform rules as the draft and never
//!   conflict across registered actions;
//! * only actions whose supported entries include [`ActionTrigger::Shortcut`]
//!   appear in [`ShortcutDraft`], so an unreachable binding cannot be saved.
//!
//! Confirmation tokens issued here are single-use and bound to the action and
//! entry that opened the prompt. Binding a confirmation to a target snapshot,
//! connection generation or file version is the responsibility of the target
//! and error layers; this module deliberately only models the shared gate.
//!
//! Shortcut drafts are snapshots: add/remove/restore operate on the draft and
//! never mutate the registry defaults. Cross-action conflicts are allowed to
//! exist in a draft so settings validation can point at them; use
//! [`ShortcutDraft::conflicts`] (or [`ShortcutDraft::conflict_free`]) before
//! saving.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::shortcuts::Platform;

/// Maximum number of shortcut bindings a single action may have.
pub const MAX_SHORTCUTS_PER_ACTION: usize = 4;

// ---------------------------------------------------------------------------
// Stable identifiers
// ---------------------------------------------------------------------------

/// Error returned when a stable identifier does not follow the canonical
/// grammar (lowercase ASCII letter first, then lowercase ASCII letters,
/// digits, dot, underscore or hyphen).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IdentifierError {
    Empty,
    InvalidStart(char),
    InvalidCharacter(char),
}

impl fmt::Display for IdentifierError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IdentifierError::Empty => write!(f, "identifier must not be empty"),
            IdentifierError::InvalidStart(c) => write!(
                f,
                "identifier must start with a lowercase ASCII letter, found {c:?}"
            ),
            IdentifierError::InvalidCharacter(c) => write!(
                f,
                "identifier may contain only lowercase ASCII letters, digits, dot, underscore or hyphen; found {c:?}"
            ),
        }
    }
}

impl std::error::Error for IdentifierError {}

fn validate_identifier(value: &str) -> Result<(), IdentifierError> {
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return Err(IdentifierError::Empty);
    };
    if !first.is_ascii_lowercase() {
        return Err(IdentifierError::InvalidStart(first));
    }
    for c in chars {
        if !(c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-')) {
            return Err(IdentifierError::InvalidCharacter(c));
        }
    }
    Ok(())
}

/// Stable action identifier, for example `workspace.close`. Never localized
/// and never derived from display labels.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct ActionId(String);

impl ActionId {
    /// Parse and validate an action id.
    pub fn new(value: impl Into<String>) -> Result<Self, IdentifierError> {
        let value = value.into();
        validate_identifier(&value)?;
        Ok(Self(value))
    }

    /// Borrow the canonical identifier text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for ActionId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ActionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for ActionId {
    type Err = IdentifierError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::new(value)
    }
}

impl TryFrom<String> for ActionId {
    type Error = IdentifierError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl TryFrom<&str> for ActionId {
    type Error = IdentifierError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

/// Named capability used by [`PermissionSet`] (for example
/// `workspace.write` or `file.delete`). The registry only checks presence;
/// the application decides which capabilities a session actually holds.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct PermissionId(String);

impl PermissionId {
    pub fn new(value: impl Into<String>) -> Result<Self, IdentifierError> {
        let value = value.into();
        validate_identifier(&value)?;
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for PermissionId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PermissionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for PermissionId {
    type Err = IdentifierError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::new(value)
    }
}

impl TryFrom<String> for PermissionId {
    type Error = IdentifierError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl TryFrom<&str> for PermissionId {
    type Error = IdentifierError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

// ---------------------------------------------------------------------------
// Permissions and per-dispatch context
// ---------------------------------------------------------------------------

/// Set of capabilities currently granted to the caller. This is a value
/// snapshot, not a live policy handle.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PermissionSet {
    granted: BTreeSet<PermissionId>,
}

impl PermissionSet {
    pub fn new() -> Self {
        Self::default()
    }

    /// Grant a capability. Returns true when it was not already present.
    pub fn grant(&mut self, permission: PermissionId) -> bool {
        self.granted.insert(permission)
    }

    /// Revoke a capability. Returns true when it was present.
    pub fn revoke(&mut self, permission: &PermissionId) -> bool {
        self.granted.remove(permission)
    }

    pub fn contains(&self, permission: &PermissionId) -> bool {
        self.granted.contains(permission)
    }

    pub fn is_empty(&self) -> bool {
        self.granted.is_empty()
    }

    pub fn len(&self) -> usize {
        self.granted.len()
    }

    pub fn iter(&self) -> impl Iterator<Item = &PermissionId> {
        self.granted.iter()
    }

    /// Capabilities from the required slice that are not granted, preserving
    /// the requirement order.
    pub fn missing(&self, required: &[PermissionId]) -> Vec<PermissionId> {
        required
            .iter()
            .filter(|permission| !self.contains(permission))
            .cloned()
            .collect()
    }
}

impl Extend<PermissionId> for PermissionSet {
    fn extend<T: IntoIterator<Item = PermissionId>>(&mut self, iter: T) {
        self.granted.extend(iter);
    }
}

impl FromIterator<PermissionId> for PermissionSet {
    fn from_iter<T: IntoIterator<Item = PermissionId>>(iter: T) -> Self {
        let mut set = Self::new();
        set.extend(iter);
        set
    }
}

/// Stable id for one target/precondition fact used by action availability.
/// The core only compares ids; entry builders (for example the context menu
/// builder) attach whether the fact holds for the captured target through
/// [`ActionContext::with_condition`]. Definitions declare the ids they
/// require with [`ActionDefinitionBuilder::require_condition`].
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ActionConditionId(String);

impl ActionConditionId {
    pub fn new(value: impl Into<String>) -> Result<Self, IdentifierError> {
        let value = value.into();
        validate_identifier(&value)?;
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ActionConditionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for ActionConditionId {
    type Err = IdentifierError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::new(value)
    }
}

/// One target fact for one evaluation. A met condition satisfies a matching
/// requirement; an unmet condition carries the user-facing reason the action
/// is unavailable (for example "没有其他页签").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionCondition {
    id: ActionConditionId,
    failure_reason: Option<String>,
}

impl ActionCondition {
    pub fn met(id: ActionConditionId) -> Self {
        Self {
            id,
            failure_reason: None,
        }
    }

    pub fn unmet(id: ActionConditionId, reason: impl Into<String>) -> Self {
        Self {
            id,
            failure_reason: Some(reason.into()),
        }
    }

    pub fn id(&self) -> &ActionConditionId {
        &self.id
    }

    pub fn is_met(&self) -> bool {
        self.failure_reason.is_none()
    }

    /// User-facing reason when this condition does not hold.
    pub fn failure_reason(&self) -> Option<&str> {
        self.failure_reason.as_deref()
    }
}

/// Input facts for one evaluation or dispatch. UI state, focus widgets and
/// network connections stay outside the core; callers supply a fresh snapshot,
/// including the target facts attached with [`Self::with_condition`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ActionContext {
    ime_composing: bool,
    permissions: PermissionSet,
    target_conditions: BTreeMap<ActionConditionId, ActionCondition>,
}

impl ActionContext {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_permissions(permissions: PermissionSet) -> Self {
        Self {
            ime_composing: false,
            permissions,
            target_conditions: BTreeMap::new(),
        }
    }

    /// True while an input method is composing a candidate. While composing,
    /// no entry may trigger an action: confirming a candidate with Enter must
    /// not run a command, close a tab or execute a dangerous default button.
    pub fn ime_composing(&self) -> bool {
        self.ime_composing
    }

    pub fn permissions(&self) -> &PermissionSet {
        &self.permissions
    }

    /// Attach one target/precondition fact for this evaluation. A later fact
    /// with the same id replaces an earlier one. Target-independent entries
    /// (for example keyboard shortcuts) simply attach nothing and remain
    /// unaffected unless their definition explicitly requires a condition.
    pub fn with_condition(mut self, condition: ActionCondition) -> Self {
        self.target_conditions
            .insert(condition.id().clone(), condition);
        self
    }

    /// The condition fact with this id, if the entry supplied one.
    pub fn condition(&self, id: &ActionConditionId) -> Option<&ActionCondition> {
        self.target_conditions.get(id)
    }

    pub fn with_ime_composing(mut self, composing: bool) -> Self {
        self.ime_composing = composing;
        self
    }

    /// Builder shorthand for `with_ime_composing(true)`.
    pub fn composing(mut self) -> Self {
        self.ime_composing = true;
        self
    }

    pub fn set_ime_composing(&mut self, composing: bool) {
        self.ime_composing = composing;
    }

    /// Builder shorthand: grant one capability to this context snapshot.
    pub fn grant(mut self, permission: PermissionId) -> Self {
        self.permissions.grant(permission);
        self
    }

    /// Builder shorthand: grant several capabilities to this snapshot.
    pub fn grant_all<I>(mut self, permissions: I) -> Self
    where
        I: IntoIterator<Item = PermissionId>,
    {
        self.permissions.extend(permissions);
        self
    }
}

// ---------------------------------------------------------------------------
// Entry points
// ---------------------------------------------------------------------------

/// The user-facing entry that invoked an action. Buttons, menus and keyboard
/// shortcuts all go through the same dispatch path and gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionTrigger {
    Button,
    Menu,
    Shortcut,
}

impl ActionTrigger {
    pub const ALL: [ActionTrigger; 3] = [
        ActionTrigger::Button,
        ActionTrigger::Menu,
        ActionTrigger::Shortcut,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            ActionTrigger::Button => "button",
            ActionTrigger::Menu => "menu",
            ActionTrigger::Shortcut => "shortcut",
        }
    }
}

impl fmt::Display for ActionTrigger {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Small copyable bitset describing which entries expose an action.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ActionTriggers(u8);

impl ActionTriggers {
    pub const NONE: Self = Self(0);
    pub const BUTTON: Self = Self(1);
    pub const MENU: Self = Self(2);
    pub const SHORTCUT: Self = Self(4);
    pub const ALL: Self = Self(7);

    pub const fn contains(self, trigger: ActionTrigger) -> bool {
        (self.0 & Self::bit(trigger)) != 0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn from_trigger(trigger: ActionTrigger) -> Self {
        match trigger {
            ActionTrigger::Button => Self::BUTTON,
            ActionTrigger::Menu => Self::MENU,
            ActionTrigger::Shortcut => Self::SHORTCUT,
        }
    }

    pub fn iter(self) -> impl Iterator<Item = ActionTrigger> {
        ActionTrigger::ALL
            .into_iter()
            .filter(move |trigger| self.contains(*trigger))
    }

    const fn bit(trigger: ActionTrigger) -> u8 {
        match trigger {
            ActionTrigger::Button => 1,
            ActionTrigger::Menu => 2,
            ActionTrigger::Shortcut => 4,
        }
    }
}

impl std::ops::BitOr for ActionTriggers {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        self.union(rhs)
    }
}

impl std::ops::BitOrAssign for ActionTriggers {
    fn bitor_assign(&mut self, rhs: Self) {
        *self = self.union(rhs);
    }
}

impl From<ActionTrigger> for ActionTriggers {
    fn from(trigger: ActionTrigger) -> Self {
        Self::from_trigger(trigger)
    }
}

impl FromIterator<ActionTrigger> for ActionTriggers {
    fn from_iter<T: IntoIterator<Item = ActionTrigger>>(iter: T) -> Self {
        iter.into_iter().fold(Self::NONE, |triggers, trigger| {
            triggers.union(Self::from_trigger(trigger))
        })
    }
}

// ---------------------------------------------------------------------------
// Shortcut chords and their platform rules
// ---------------------------------------------------------------------------

/// A non-modifier key of a shortcut chord.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ShortcutKey {
    /// Canonical lowercase ASCII letter, digit or allowed punctuation.
    Character(char),
    /// Function key F1 through F12. Values outside 1..=12 fail validation.
    Function(u8),
    Tab,
    Enter,
    Escape,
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
}

impl ShortcutKey {
    /// True for a valid F1-F12 function key (the only keys allowed standalone).
    pub fn is_function_key(self) -> bool {
        matches!(self, ShortcutKey::Function(1..=12))
    }

    /// Check the key itself. Modifier requirements are checked by
    /// [`ShortcutChord::validate_for`].
    pub fn validate(self) -> Result<(), ShortcutViolation> {
        match self {
            ShortcutKey::Character(c) => {
                if is_allowed_character(c) {
                    Ok(())
                } else {
                    Err(ShortcutViolation::UnsupportedCharacter(c))
                }
            }
            ShortcutKey::Function(n) => {
                if (1..=12).contains(&n) {
                    Ok(())
                } else {
                    Err(ShortcutViolation::InvalidFunctionKey(n))
                }
            }
            _ => Ok(()),
        }
    }

    fn label(self) -> String {
        match self {
            ShortcutKey::Character(c) => c.to_ascii_uppercase().to_string(),
            ShortcutKey::Function(n) => format!("F{n}"),
            ShortcutKey::Tab => "Tab".to_string(),
            ShortcutKey::Enter => "Enter".to_string(),
            ShortcutKey::Escape => "Esc".to_string(),
            ShortcutKey::Space => "Space".to_string(),
            ShortcutKey::Backspace => "Backspace".to_string(),
            ShortcutKey::Delete => "Delete".to_string(),
            ShortcutKey::Insert => "Insert".to_string(),
            ShortcutKey::Home => "Home".to_string(),
            ShortcutKey::End => "End".to_string(),
            ShortcutKey::PageUp => "PageUp".to_string(),
            ShortcutKey::PageDown => "PageDown".to_string(),
            ShortcutKey::ArrowUp => "Up".to_string(),
            ShortcutKey::ArrowDown => "Down".to_string(),
            ShortcutKey::ArrowLeft => "Left".to_string(),
            ShortcutKey::ArrowRight => "Right".to_string(),
        }
    }
}

impl fmt::Display for ShortcutKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label())
    }
}

fn is_allowed_character(c: char) -> bool {
    c.is_ascii_lowercase()
        || c.is_ascii_digit()
        || matches!(
            c,
            '-' | '=' | '[' | ']' | '\\' | ';' | '\'' | ',' | '.' | '/' | '`'
        )
}

/// Why a [`ShortcutChord`] is not a legal binding on a platform.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShortcutViolation {
    /// Keys outside lowercase ASCII letters, digits and the supported
    /// punctuation (or non-function special keys) cannot be represented.
    UnsupportedCharacter(char),
    /// Function keys are limited to F1-F12.
    InvalidFunctionKey(u8),
    /// An ordinary key needs Ctrl, Alt or, on macOS, the Command modifier.
    /// Plain keys and Shift-only bindings are not allowed. F1-F12 are exempt.
    ModifierRequired,
}

impl fmt::Display for ShortcutViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ShortcutViolation::UnsupportedCharacter(c) => {
                write!(f, "unsupported shortcut key character {c:?}")
            }
            ShortcutViolation::InvalidFunctionKey(n) => {
                write!(f, "function key F{n} is outside F1-F12")
            }
            ShortcutViolation::ModifierRequired => write!(
                f,
                "an ordinary shortcut key requires Ctrl, Alt or the macOS Command modifier; F1-F12 may be used alone"
            ),
        }
    }
}

impl std::error::Error for ShortcutViolation {}

/// Error from parsing a textual shortcut chord.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShortcutParseError {
    Empty,
    MissingKey,
    MultipleKeys,
    DuplicateModifier(&'static str),
    UnknownKey(String),
}

impl fmt::Display for ShortcutParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ShortcutParseError::Empty => write!(f, "shortcut chord is empty"),
            ShortcutParseError::MissingKey => write!(f, "shortcut chord has modifiers but no key"),
            ShortcutParseError::MultipleKeys => write!(f, "shortcut chord has more than one key"),
            ShortcutParseError::DuplicateModifier(name) => {
                write!(f, "shortcut chord repeats modifier {name}")
            }
            ShortcutParseError::UnknownKey(key) => write!(f, "unknown shortcut key {key:?}"),
        }
    }
}

impl std::error::Error for ShortcutParseError {}

/// A keyboard chord independent of any action. Text form is canonical and
/// round-trips through [`FromStr`] / [`fmt::Display`] and serde.
///
/// Canonical modifiers are Ctrl, Alt, Shift and Meta (Command on macOS). The
/// display label may use platform symbols; parsing accepts those symbols too.
/// Shift is part of the chord identity, so Ctrl+S and Ctrl+Shift+S differ.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ShortcutChord {
    pub key: ShortcutKey,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
}

impl ShortcutChord {
    pub fn new(key: ShortcutKey) -> Self {
        Self {
            key,
            ctrl: false,
            alt: false,
            shift: false,
            meta: false,
        }
    }

    pub fn with_ctrl(mut self) -> Self {
        self.ctrl = true;
        self
    }

    pub fn with_alt(mut self) -> Self {
        self.alt = true;
        self
    }

    pub fn with_shift(mut self) -> Self {
        self.shift = true;
        self
    }

    pub fn with_meta(mut self) -> Self {
        self.meta = true;
        self
    }

    /// Parse a chord. Modifier order and letter case are flexible; aliases
    /// such as Cmd, Command, Option, Win, Esc and Return are accepted. Platform
    /// legality (modifier requirement) is checked separately by
    /// [`ShortcutChord::validate_for`].
    pub fn parse(text: &str) -> Result<Self, ShortcutParseError> {
        let normalized = normalize_symbols(text);
        let mut chord = ShortcutChord::new(ShortcutKey::Tab);
        let mut key: Option<ShortcutKey> = None;
        let mut saw_token = false;

        for raw in normalized.split(|c: char| c == '+' || c.is_whitespace()) {
            let token = raw.trim();
            if token.is_empty() {
                continue;
            }
            saw_token = true;
            let lower = token.to_ascii_lowercase();
            match lower.as_str() {
                "ctrl" | "control" => {
                    if chord.ctrl {
                        return Err(ShortcutParseError::DuplicateModifier("Ctrl"));
                    }
                    chord.ctrl = true;
                    continue;
                }
                "alt" | "option" | "opt" => {
                    if chord.alt {
                        return Err(ShortcutParseError::DuplicateModifier("Alt"));
                    }
                    chord.alt = true;
                    continue;
                }
                "shift" => {
                    if chord.shift {
                        return Err(ShortcutParseError::DuplicateModifier("Shift"));
                    }
                    chord.shift = true;
                    continue;
                }
                "meta" | "cmd" | "command" | "super" | "win" => {
                    if chord.meta {
                        return Err(ShortcutParseError::DuplicateModifier("Meta"));
                    }
                    chord.meta = true;
                    continue;
                }
                _ => {}
            }

            let parsed_key = parse_shortcut_key(&lower)
                .ok_or_else(|| ShortcutParseError::UnknownKey(token.to_string()))?;
            if key.is_some() {
                return Err(ShortcutParseError::MultipleKeys);
            }
            key = Some(parsed_key);
        }

        if !saw_token {
            return Err(ShortcutParseError::Empty);
        }
        chord.key = key.ok_or(ShortcutParseError::MissingKey)?;
        Ok(chord)
    }

    /// Check the key and the modifier requirement for a platform.
    ///
    /// Windows/Linux accept Ctrl or Alt. macOS additionally accepts Meta
    /// (Command). Shift never satisfies the requirement on its own. F1-F12
    /// are allowed alone or with any modifiers.
    pub fn validate_for(&self, platform: Platform) -> Result<(), ShortcutViolation> {
        self.key.validate()?;
        let has_primary_modifier =
            self.ctrl || self.alt || (platform == Platform::MacOs && self.meta);
        if self.key.is_function_key() || has_primary_modifier {
            Ok(())
        } else {
            Err(ShortcutViolation::ModifierRequired)
        }
    }

    /// Platform-facing label: portable text on Windows/Linux, Mac symbols on
    /// macOS. [`fmt::Display`] always returns the portable canonical form.
    pub fn label(&self, platform: Platform) -> String {
        match platform {
            Platform::WindowsLinux => self.to_string(),
            Platform::MacOs => {
                let mut label = String::new();
                if self.ctrl {
                    label.push('⌃');
                }
                if self.alt {
                    label.push('⌥');
                }
                if self.shift {
                    label.push('⇧');
                }
                if self.meta {
                    label.push('⌘');
                }
                label.push_str(&self.key.label());
                label
            }
        }
    }
}

impl fmt::Display for ShortcutChord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.ctrl {
            f.write_str("Ctrl+")?;
        }
        if self.alt {
            f.write_str("Alt+")?;
        }
        if self.shift {
            f.write_str("Shift+")?;
        }
        if self.meta {
            f.write_str("Meta+")?;
        }
        f.write_str(&self.key.label())
    }
}

impl FromStr for ShortcutChord {
    type Err = ShortcutParseError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text)
    }
}

impl Serialize for ShortcutChord {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ShortcutChord {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let text = String::deserialize(deserializer)?;
        ShortcutChord::parse(&text).map_err(serde::de::Error::custom)
    }
}

/// Replace macOS modifier symbols with portable modifier tokens so both the
/// parser and key search accept labels such as ⌘⇧S.
fn normalize_symbols(text: &str) -> String {
    let mut normalized = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        match c {
            '⌃' => normalized.push_str("ctrl+"),
            '⌥' => normalized.push_str("alt+"),
            '⇧' => normalized.push_str("shift+"),
            '⌘' => normalized.push_str("meta+"),
            _ => normalized.push(c),
        }
    }
    normalized
}

fn parse_shortcut_key(token_lower: &str) -> Option<ShortcutKey> {
    let mut chars = token_lower.chars();
    let first = chars.next()?;
    if chars.next().is_none() {
        return is_allowed_character(first).then_some(ShortcutKey::Character(first));
    }
    let key = match token_lower {
        "tab" => ShortcutKey::Tab,
        "enter" | "return" => ShortcutKey::Enter,
        "escape" | "esc" => ShortcutKey::Escape,
        "space" | "spacebar" => ShortcutKey::Space,
        "backspace" | "bksp" => ShortcutKey::Backspace,
        "delete" | "del" => ShortcutKey::Delete,
        "insert" | "ins" => ShortcutKey::Insert,
        "home" => ShortcutKey::Home,
        "end" => ShortcutKey::End,
        "pageup" | "pgup" => ShortcutKey::PageUp,
        "pagedown" | "pgdn" => ShortcutKey::PageDown,
        "up" | "arrowup" => ShortcutKey::ArrowUp,
        "down" | "arrowdown" => ShortcutKey::ArrowDown,
        "left" | "arrowleft" => ShortcutKey::ArrowLeft,
        "right" | "arrowright" => ShortcutKey::ArrowRight,
        _ => {
            let digits = token_lower.strip_prefix('f')?;
            if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            let number: u8 = digits.parse().ok()?;
            if (1..=12).contains(&number) {
                ShortcutKey::Function(number)
            } else {
                return None;
            }
        }
    };
    Some(key)
}

// ---------------------------------------------------------------------------
// Action metadata, execution and confirmation types
// ---------------------------------------------------------------------------

/// Successful result returned by an executor. A result only means the
/// executor ran; async work and target-bound confirmation belong to the
/// operation layer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionOutput {
    detail: String,
}

impl ActionOutput {
    pub fn new(detail: impl Into<String>) -> Self {
        Self {
            detail: detail.into(),
        }
    }

    pub fn detail(&self) -> &str {
        &self.detail
    }
}

impl fmt::Display for ActionOutput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.detail)
    }
}

/// Executor failure shown without pretending the action succeeded. Retrying
/// remains an explicit new dispatch, never an implicit loop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionFailure {
    message: String,
}

impl ActionFailure {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for ActionFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ActionFailure {}

/// Whether invoking an action requires explicit user confirmation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ConfirmationRequirement {
    #[default]
    Never,
    Required,
}

/// Real executor attached to a registered action. Registering an action
/// without one fails, so unimplemented actions cannot appear in the registry
/// or in a savable shortcut list.
pub type ActionExecutor =
    Arc<dyn Fn(&ActionContext) -> Result<ActionOutput, ActionFailure> + Send + Sync>;

/// Dynamic availability check. Err carries the user-facing reason shown in
/// every entry. Permission checks are declared separately on the definition.
pub type ActionAvailabilityCheck = Arc<dyn Fn(&ActionContext) -> Result<(), String> + Send + Sync>;

/// Complete metadata and behavior of one action. Fields are private so that
/// modifications go through the builder and registration validation.
#[derive(Clone)]
pub struct ActionDefinition {
    id: ActionId,
    label: String,
    description: String,
    executor: Option<ActionExecutor>,
    availability: Option<ActionAvailabilityCheck>,
    required_permissions: Vec<PermissionId>,
    required_conditions: Vec<ActionConditionId>,
    confirmation: ConfirmationRequirement,
    dangerous: bool,
    triggers: ActionTriggers,
    default_shortcuts_windows_linux: Vec<ShortcutChord>,
    default_shortcuts_macos: Vec<ShortcutChord>,
}

impl fmt::Debug for ActionDefinition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ActionDefinition")
            .field("id", &self.id)
            .field("label", &self.label)
            .field("description", &self.description)
            .field("has_executor", &self.executor.is_some())
            .field("has_availability_check", &self.availability.is_some())
            .field("required_permissions", &self.required_permissions)
            .field("required_conditions", &self.required_conditions)
            .field("confirmation", &self.confirmation)
            .field("dangerous", &self.dangerous)
            .field("triggers", &self.triggers)
            .field(
                "default_shortcuts_windows_linux",
                &self.default_shortcuts_windows_linux,
            )
            .field("default_shortcuts_macos", &self.default_shortcuts_macos)
            .finish()
    }
}

impl ActionDefinition {
    /// Start building a definition. The executor is intentionally optional in
    /// the builder so [`ActionRegistry::register`] can return the explicit
    /// [`ActionRegistrationError::MissingExecutor`] error.
    pub fn builder(id: ActionId, label: impl Into<String>) -> ActionDefinitionBuilder {
        ActionDefinitionBuilder {
            definition: ActionDefinition {
                id,
                label: label.into(),
                description: String::new(),
                executor: None,
                availability: None,
                required_permissions: Vec::new(),
                required_conditions: Vec::new(),
                confirmation: ConfirmationRequirement::Never,
                dangerous: false,
                triggers: ActionTriggers::ALL,
                default_shortcuts_windows_linux: Vec::new(),
                default_shortcuts_macos: Vec::new(),
            },
        }
    }

    pub fn id(&self) -> &ActionId {
        &self.id
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    pub fn description(&self) -> &str {
        &self.description
    }

    pub fn has_executor(&self) -> bool {
        self.executor.is_some()
    }

    pub fn has_availability_check(&self) -> bool {
        self.availability.is_some()
    }

    pub fn required_permissions(&self) -> &[PermissionId] {
        &self.required_permissions
    }

    pub fn required_conditions(&self) -> &[ActionConditionId] {
        &self.required_conditions
    }

    pub fn confirmation(&self) -> ConfirmationRequirement {
        self.confirmation
    }

    pub fn requires_confirmation(&self) -> bool {
        self.confirmation == ConfirmationRequirement::Required
    }

    pub fn is_dangerous(&self) -> bool {
        self.dangerous
    }

    pub fn triggers(&self) -> ActionTriggers {
        self.triggers
    }

    pub fn supports(&self, trigger: ActionTrigger) -> bool {
        self.triggers.contains(trigger)
    }

    pub fn default_shortcuts(&self, platform: Platform) -> &[ShortcutChord] {
        match platform {
            Platform::WindowsLinux => &self.default_shortcuts_windows_linux,
            Platform::MacOs => &self.default_shortcuts_macos,
        }
    }
}

/// Builder for [`ActionDefinition`]. All metadata is attached here; runtime
/// checks stay closures so the core does not depend on UI state.
pub struct ActionDefinitionBuilder {
    definition: ActionDefinition,
}

impl ActionDefinitionBuilder {
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.definition.description = description.into();
        self
    }

    /// Attach the real implementation. A definition without this cannot be
    /// registered.
    pub fn executor<F>(mut self, executor: F) -> Self
    where
        F: Fn(&ActionContext) -> Result<ActionOutput, ActionFailure> + Send + Sync + 'static,
    {
        self.definition.executor = Some(Arc::new(executor));
        self
    }

    /// Attach a dynamic availability check shared by all entries.
    pub fn available_when<F>(mut self, check: F) -> Self
    where
        F: Fn(&ActionContext) -> Result<(), String> + Send + Sync + 'static,
    {
        self.definition.availability = Some(Arc::new(check));
        self
    }

    /// Require a capability from [`ActionContext::permissions`]. Repeated
    /// calls with the same capability keep a single requirement.
    pub fn require_permission(mut self, permission: PermissionId) -> Self {
        if !self.definition.required_permissions.contains(&permission) {
            self.definition.required_permissions.push(permission);
        }
        self
    }

    /// Require a target/precondition fact from [`ActionContext::condition`].
    /// The entry supplies the fact with [`ActionContext::with_condition`];
    /// definitions whose entries do not supply it are unavailable rather than
    /// silently bypassing the requirement. Repeated calls stay unique.
    pub fn require_condition(mut self, condition: ActionConditionId) -> Self {
        if !self.definition.required_conditions.contains(&condition) {
            self.definition.required_conditions.push(condition);
        }
        self
    }

    /// Require explicit user confirmation before the executor runs.
    pub fn requires_confirmation(mut self) -> Self {
        self.definition.confirmation = ConfirmationRequirement::Required;
        self
    }

    /// Mark the action as dangerous. Dangerous actions never take default
    /// focus and their confirmation prompt defaults to Cancel.
    pub fn dangerous(mut self) -> Self {
        self.definition.dangerous = true;
        self
    }

    /// Set the exact set of supported entry points.
    pub fn triggers(mut self, triggers: ActionTriggers) -> Self {
        self.definition.triggers = triggers;
        self
    }

    /// Append one default binding for the given platform. Validation happens
    /// at registration time.
    pub fn default_shortcut(mut self, platform: Platform, chord: ShortcutChord) -> Self {
        match platform {
            Platform::WindowsLinux => self.definition.default_shortcuts_windows_linux.push(chord),
            Platform::MacOs => self.definition.default_shortcuts_macos.push(chord),
        }
        self
    }

    /// Append several default bindings for the given platform.
    pub fn default_shortcuts<I>(mut self, platform: Platform, chords: I) -> Self
    where
        I: IntoIterator<Item = ShortcutChord>,
    {
        for chord in chords {
            self = self.default_shortcut(platform, chord);
        }
        self
    }

    pub fn build(self) -> ActionDefinition {
        self.definition
    }
}

/// Gate outcome shared by rendering and dispatch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActionGate {
    /// Enabled and invoking it will run the executor immediately.
    Ready,
    /// Enabled, but a confirmation prompt must be confirmed first.
    ConfirmationRequired,
    UnknownAction,
    TriggerNotSupported {
        supported: ActionTriggers,
    },
    /// No action may fire while an IME is composing (candidate confirmation).
    ImeComposing,
    PermissionDenied {
        missing: Vec<PermissionId>,
    },
    Unavailable {
        reason: String,
    },
}

impl ActionGate {
    /// Ready or awaiting a confirmation the user is allowed to give.
    pub fn is_enabled(&self) -> bool {
        matches!(self, ActionGate::Ready | ActionGate::ConfirmationRequired)
    }

    pub fn requires_confirmation(&self) -> bool {
        matches!(self, ActionGate::ConfirmationRequired)
    }
}

/// Non-executing evaluation used by UI to render the same state for every
/// supported entry. It carries no confirmation token and never runs an
/// executor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionEvaluation {
    pub action: ActionId,
    pub trigger: ActionTrigger,
    pub gate: ActionGate,
    pub dangerous: bool,
}

impl ActionEvaluation {
    pub fn is_enabled(&self) -> bool {
        self.gate.is_enabled()
    }

    pub fn requires_confirmation(&self) -> bool {
        self.gate.requires_confirmation()
    }

    /// Dangerous actions never receive default focus, even when enabled.
    /// Disabled actions never receive it either.
    pub fn default_focus(&self) -> bool {
        self.is_enabled() && !self.dangerous
    }
}

/// Opaque proof that a prompt was issued by a registry. Fields are private so
/// callers cannot fabricate a confirmation.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ActionConfirmationToken {
    id: u64,
    action: ActionId,
    trigger: ActionTrigger,
}

impl ActionConfirmationToken {
    /// Unique registry-issued prompt id (informational).
    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn action(&self) -> &ActionId {
        &self.action
    }

    pub fn trigger(&self) -> ActionTrigger {
        self.trigger
    }
}

/// Default keyboard focus choice for a confirmation prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConfirmationButton {
    Confirm,
    Cancel,
}

/// Prompt model returned by [`ActionResult::ConfirmationRequired`]. It is data
/// only: the caller renders it and sends back [`ActionConfirmation::Confirm`] or
/// [`ActionConfirmation::Cancel`] with [`ActionConfirmationPrompt::token`]. Esc is
/// the cancel path and never executes the action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionConfirmationPrompt {
    pub action: ActionId,
    pub trigger: ActionTrigger,
    pub action_label: String,
    pub message: String,
    pub dangerous: bool,
    /// Always Cancel for dangerous actions; Confirm only for non-dangerous
    /// confirmation-required actions.
    pub default_button: ConfirmationButton,
    token: ActionConfirmationToken,
}

impl ActionConfirmationPrompt {
    pub fn token(&self) -> ActionConfirmationToken {
        self.token.clone()
    }

    pub fn confirm_label(&self) -> &'static str {
        "确认"
    }

    pub fn cancel_label(&self) -> &'static str {
        "取消"
    }
}

/// User decision attached to an invocation. Only consulted when the action's
/// gate is ConfirmationRequired.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ActionConfirmation {
    #[default]
    NotRequested,
    Confirm(ActionConfirmationToken),
    Cancel(ActionConfirmationToken),
}

/// One request to run an action. All entries build this same value; only the
/// trigger differs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionInvocation {
    pub action: ActionId,
    pub trigger: ActionTrigger,
    pub confirmation: ActionConfirmation,
}

impl ActionInvocation {
    pub fn new(action: ActionId, trigger: ActionTrigger) -> Self {
        Self {
            action,
            trigger,
            confirmation: ActionConfirmation::NotRequested,
        }
    }

    pub fn with_confirmation(mut self, confirmation: ActionConfirmation) -> Self {
        self.confirmation = confirmation;
        self
    }

    /// Attach a confirmation token from a prompt issued for the same action
    /// and trigger.
    pub fn confirming(mut self, token: ActionConfirmationToken) -> Self {
        self.confirmation = ActionConfirmation::Confirm(token);
        self
    }

    /// Cancel a pending prompt (Esc / Cancel button). The executor never runs.
    pub fn cancelling(mut self, token: ActionConfirmationToken) -> Self {
        self.confirmation = ActionConfirmation::Cancel(token);
        self
    }
}

/// Stable discriminant for comparing outcomes that carry per-prompt tokens.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ActionResultKind {
    Executed,
    Failed,
    ConfirmationRequired,
    Cancelled,
    ConfirmationInvalid,
    UnknownAction,
    TriggerNotSupported,
    SuppressedByIme,
    Unavailable,
    PermissionDenied,
}

/// Result of routing one invocation through the shared gate and, when
/// allowed, the executor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActionResult {
    Executed {
        output: ActionOutput,
    },
    Failed {
        error: ActionFailure,
    },
    /// No executor ran. Show the prompt; Confirm/Cancel the token next.
    ConfirmationRequired {
        prompt: ActionConfirmationPrompt,
    },
    /// User cancelled the prompt. No executor ran and no write happened.
    Cancelled,
    /// The confirmation token is stale, already used, from another action,
    /// from another trigger, or from another registry. No executor ran.
    ConfirmationInvalid,
    UnknownAction,
    TriggerNotSupported {
        supported: ActionTriggers,
    },
    /// IME composition suppresses every entry. No executor ran.
    SuppressedByIme,
    Unavailable {
        reason: String,
    },
    PermissionDenied {
        missing: Vec<PermissionId>,
    },
}

impl ActionResult {
    pub fn kind(&self) -> ActionResultKind {
        match self {
            ActionResult::Executed { .. } => ActionResultKind::Executed,
            ActionResult::Failed { .. } => ActionResultKind::Failed,
            ActionResult::ConfirmationRequired { .. } => ActionResultKind::ConfirmationRequired,
            ActionResult::Cancelled => ActionResultKind::Cancelled,
            ActionResult::ConfirmationInvalid => ActionResultKind::ConfirmationInvalid,
            ActionResult::UnknownAction => ActionResultKind::UnknownAction,
            ActionResult::TriggerNotSupported { .. } => ActionResultKind::TriggerNotSupported,
            ActionResult::SuppressedByIme => ActionResultKind::SuppressedByIme,
            ActionResult::Unavailable { .. } => ActionResultKind::Unavailable,
            ActionResult::PermissionDenied { .. } => ActionResultKind::PermissionDenied,
        }
    }
}

/// Full execution result. The same action reached through different entries
/// has the same result payload; only the trigger differs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionOutcome {
    pub action: ActionId,
    pub trigger: ActionTrigger,
    pub result: ActionResult,
}

impl ActionOutcome {
    pub fn kind(&self) -> ActionResultKind {
        self.result.kind()
    }
}

// ---------------------------------------------------------------------------
// Registry
// ---------------------------------------------------------------------------

/// Errors returned by [`ActionRegistry::register`]. A failed registration
/// never changes the registry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActionRegistrationError {
    DuplicateActionId(ActionId),
    EmptyLabel(ActionId),
    MissingExecutor(ActionId),
    EmptyTriggers(ActionId),
    InvalidDefaultShortcut {
        action: ActionId,
        platform: Platform,
        chord: ShortcutChord,
        violation: ShortcutViolation,
    },
    TooManyDefaultShortcuts {
        action: ActionId,
        platform: Platform,
        count: usize,
        limit: usize,
    },
    DuplicateDefaultShortcut {
        action: ActionId,
        platform: Platform,
        chord: ShortcutChord,
    },
    DefaultShortcutConflict {
        action: ActionId,
        platform: Platform,
        chord: ShortcutChord,
        conflicts_with: ActionId,
    },
    DefaultShortcutWithoutShortcutTrigger {
        action: ActionId,
        platform: Platform,
        chord: ShortcutChord,
    },
}

impl fmt::Display for ActionRegistrationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ActionRegistrationError::DuplicateActionId(action) => {
                write!(f, "action id {action} is already registered")
            }
            ActionRegistrationError::EmptyLabel(action) => {
                write!(f, "action {action} has an empty label")
            }
            ActionRegistrationError::MissingExecutor(action) => {
                write!(f, "action {action} has no executor and cannot be registered")
            }
            ActionRegistrationError::EmptyTriggers(action) => {
                write!(f, "action {action} supports no entry")
            }
            ActionRegistrationError::InvalidDefaultShortcut {
                action,
                platform,
                chord,
                violation,
            } => write!(
                f,
                "default shortcut {chord} of action {action} is invalid for {}: {violation}",
                platform.label()
            ),
            ActionRegistrationError::TooManyDefaultShortcuts {
                action,
                platform,
                count,
                limit,
            } => write!(
                f,
                "action {action} has {count} default shortcuts for {}, at most {limit} are allowed",
                platform.label()
            ),
            ActionRegistrationError::DuplicateDefaultShortcut {
                action,
                platform,
                chord,
            } => write!(
                f,
                "action {action} repeats default shortcut {chord} for {}",
                platform.label()
            ),
            ActionRegistrationError::DefaultShortcutConflict {
                action,
                platform,
                chord,
                conflicts_with,
            } => write!(
                f,
                "default shortcut {chord} of action {action} conflicts with {conflicts_with} on {}",
                platform.label()
            ),
            ActionRegistrationError::DefaultShortcutWithoutShortcutTrigger {
                action,
                platform,
                chord,
            } => write!(
                f,
                "action {action} has default shortcut {chord} for {} but does not support the shortcut entry",
                platform.label()
            ),
        }
    }
}

impl std::error::Error for ActionRegistrationError {}

#[derive(Debug)]
struct PendingConfirmation {
    token: ActionConfirmationToken,
}

#[derive(Debug, Default)]
struct ConfirmationLedger {
    pending: BTreeMap<ActionId, PendingConfirmation>,
}

static NEXT_CONFIRMATION_TOKEN: AtomicU64 = AtomicU64::new(1);

/// Central registry of implemented actions.
///
/// The registry owns the action definitions and the pending confirmation
/// ledger. Dispatch takes &self so any entry can call it through a shared
/// reference; confirmation state is synchronized internally.
#[derive(Debug)]
pub struct ActionRegistry {
    definitions: BTreeMap<ActionId, ActionDefinition>,
    order: Vec<ActionId>,
    ledger: Mutex<ConfirmationLedger>,
}

impl Default for ActionRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ActionRegistry {
    pub fn new() -> Self {
        Self {
            definitions: BTreeMap::new(),
            order: Vec::new(),
            ledger: Mutex::new(ConfirmationLedger::default()),
        }
    }

    /// Register a fully defined action. Registration rejects missing
    /// executors, duplicates, empty labels/trigger sets, and invalid,
    /// duplicated, conflicting or unreachable default shortcuts without
    /// modifying the registry.
    pub fn register(
        &mut self,
        definition: ActionDefinition,
    ) -> Result<(), ActionRegistrationError> {
        let id = definition.id().clone();
        if self.definitions.contains_key(&id) {
            return Err(ActionRegistrationError::DuplicateActionId(id));
        }
        if definition.label().trim().is_empty() {
            return Err(ActionRegistrationError::EmptyLabel(id));
        }
        if !definition.has_executor() {
            return Err(ActionRegistrationError::MissingExecutor(id));
        }
        if definition.triggers().is_empty() {
            return Err(ActionRegistrationError::EmptyTriggers(id));
        }

        for platform in [Platform::WindowsLinux, Platform::MacOs] {
            let chords = definition.default_shortcuts(platform);
            if chords.is_empty() {
                continue;
            }
            if !definition.supports(ActionTrigger::Shortcut) {
                return Err(
                    ActionRegistrationError::DefaultShortcutWithoutShortcutTrigger {
                        action: id,
                        platform,
                        chord: chords[0],
                    },
                );
            }
            if chords.len() > MAX_SHORTCUTS_PER_ACTION {
                return Err(ActionRegistrationError::TooManyDefaultShortcuts {
                    action: id,
                    platform,
                    count: chords.len(),
                    limit: MAX_SHORTCUTS_PER_ACTION,
                });
            }
            let mut seen = BTreeSet::new();
            for chord in chords {
                if let Err(violation) = chord.validate_for(platform) {
                    return Err(ActionRegistrationError::InvalidDefaultShortcut {
                        action: id.clone(),
                        platform,
                        chord: *chord,
                        violation,
                    });
                }
                if !seen.insert(*chord) {
                    return Err(ActionRegistrationError::DuplicateDefaultShortcut {
                        action: id,
                        platform,
                        chord: *chord,
                    });
                }
                if let Some(existing) = self
                    .definitions
                    .values()
                    .find(|existing| existing.default_shortcuts(platform).contains(chord))
                {
                    return Err(ActionRegistrationError::DefaultShortcutConflict {
                        action: id,
                        platform,
                        chord: *chord,
                        conflicts_with: existing.id().clone(),
                    });
                }
            }
        }

        self.order.push(id.clone());
        self.definitions.insert(id, definition);
        Ok(())
    }

    pub fn get(&self, action: &ActionId) -> Option<&ActionDefinition> {
        self.definitions.get(action)
    }

    pub fn contains(&self, action: &ActionId) -> bool {
        self.definitions.contains_key(action)
    }

    pub fn len(&self) -> usize {
        self.definitions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.definitions.is_empty()
    }

    /// Definitions in registration order.
    pub fn actions(&self) -> impl Iterator<Item = &ActionDefinition> + '_ {
        self.order.iter().filter_map(|id| self.definitions.get(id))
    }

    /// Action ids in registration order.
    pub fn ids(&self) -> impl Iterator<Item = &ActionId> + '_ {
        self.order.iter()
    }

    /// Default bindings for a platform across every registered action, in
    /// registration order.
    pub fn default_shortcuts(&self, platform: Platform) -> Vec<ShortcutBinding> {
        let mut bindings = Vec::new();
        for definition in self.actions() {
            for chord in definition.default_shortcuts(platform) {
                bindings.push(ShortcutBinding {
                    action: definition.id().clone(),
                    chord: *chord,
                });
            }
        }
        bindings
    }

    pub fn default_shortcuts_for(
        &self,
        action: &ActionId,
        platform: Platform,
    ) -> Option<&[ShortcutChord]> {
        self.definitions
            .get(action)
            .map(|definition| definition.default_shortcuts(platform))
    }

    /// Create a new shortcut draft seeded from this registry's defaults.
    pub fn shortcut_draft(&self, platform: Platform) -> ShortcutDraft {
        ShortcutDraft::new(self, platform)
    }

    /// Evaluate an action for one entry without executing anything. The
    /// returned state is the same one dispatch uses.
    ///
    /// Gate order: unknown action, unsupported entry, IME composition,
    /// permission, required target conditions, availability closure,
    /// confirmation requirement.
    pub fn evaluate(
        &self,
        action: &ActionId,
        trigger: ActionTrigger,
        context: &ActionContext,
    ) -> ActionEvaluation {
        let Some(definition) = self.definitions.get(action) else {
            return ActionEvaluation {
                action: action.clone(),
                trigger,
                gate: ActionGate::UnknownAction,
                dangerous: false,
            };
        };

        let gate = if !definition.triggers().contains(trigger) {
            ActionGate::TriggerNotSupported {
                supported: definition.triggers(),
            }
        } else if context.ime_composing() {
            ActionGate::ImeComposing
        } else {
            let missing = context
                .permissions()
                .missing(definition.required_permissions());
            if !missing.is_empty() {
                ActionGate::PermissionDenied { missing }
            } else if let Some(reason) =
                definition
                    .required_conditions()
                    .iter()
                    .find_map(|condition| match context.condition(condition) {
                        Some(condition) if condition.is_met() => None,
                        Some(condition) => Some(
                            condition
                                .failure_reason()
                                .unwrap_or("当前对象不满足该动作的目标条件")
                                .to_string(),
                        ),
                        None => Some(format!(
                            "当前入口未提供目标条件上下文：{}",
                            condition.as_str()
                        )),
                    })
            {
                ActionGate::Unavailable { reason }
            } else if let Some(check) = &definition.availability {
                match check(context) {
                    Ok(()) => gate_for_confirmation(definition),
                    Err(reason) => ActionGate::Unavailable { reason },
                }
            } else {
                gate_for_confirmation(definition)
            }
        };

        ActionEvaluation {
            action: action.clone(),
            trigger,
            gate,
            dangerous: definition.is_dangerous(),
        }
    }

    /// The single execution entry shared by buttons, menus and shortcuts.
    ///
    /// Without confirmation a confirmation-required action returns
    /// ConfirmationRequired and does not run its executor. Confirming a valid
    /// token consumes it and runs the executor once; cancelling a valid token
    /// consumes it and returns Cancelled without running anything. Tokens are
    /// single-use, action- and trigger-bound, and only the latest prompt for
    /// an action stays valid.
    pub fn dispatch(
        &self,
        invocation: &ActionInvocation,
        context: &ActionContext,
    ) -> ActionOutcome {
        let evaluation = self.evaluate(&invocation.action, invocation.trigger, context);
        let result = match evaluation.gate {
            ActionGate::UnknownAction => ActionResult::UnknownAction,
            ActionGate::TriggerNotSupported { supported } => {
                ActionResult::TriggerNotSupported { supported }
            }
            ActionGate::ImeComposing => ActionResult::SuppressedByIme,
            ActionGate::PermissionDenied { missing } => ActionResult::PermissionDenied { missing },
            ActionGate::Unavailable { reason } => ActionResult::Unavailable { reason },
            ActionGate::Ready => match self.definitions.get(&invocation.action) {
                Some(definition) => execute_definition(definition, context),
                None => ActionResult::UnknownAction,
            },
            ActionGate::ConfirmationRequired => match self.definitions.get(&invocation.action) {
                Some(definition) => match &invocation.confirmation {
                    ActionConfirmation::NotRequested => {
                        let prompt = self.issue_confirmation(definition, invocation.trigger);
                        ActionResult::ConfirmationRequired { prompt }
                    }
                    ActionConfirmation::Confirm(token) => {
                        if self.consume_matching(token, &invocation.action, invocation.trigger) {
                            execute_definition(definition, context)
                        } else {
                            ActionResult::ConfirmationInvalid
                        }
                    }
                    ActionConfirmation::Cancel(token) => {
                        if self.consume_matching(token, &invocation.action, invocation.trigger) {
                            ActionResult::Cancelled
                        } else {
                            ActionResult::ConfirmationInvalid
                        }
                    }
                },
                None => ActionResult::UnknownAction,
            },
        };

        ActionOutcome {
            action: invocation.action.clone(),
            trigger: invocation.trigger,
            result,
        }
    }

    fn lock_ledger(&self) -> MutexGuard<'_, ConfirmationLedger> {
        self.ledger
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn issue_confirmation(
        &self,
        definition: &ActionDefinition,
        trigger: ActionTrigger,
    ) -> ActionConfirmationPrompt {
        let token = ActionConfirmationToken {
            id: NEXT_CONFIRMATION_TOKEN.fetch_add(1, Ordering::Relaxed),
            action: definition.id().clone(),
            trigger,
        };
        self.lock_ledger().pending.insert(
            definition.id().clone(),
            PendingConfirmation {
                token: token.clone(),
            },
        );
        let dangerous = definition.is_dangerous();
        ActionConfirmationPrompt {
            action: definition.id().clone(),
            trigger,
            action_label: definition.label().to_string(),
            message: format!("确认执行「{}」？", definition.label()),
            dangerous,
            default_button: if dangerous {
                ConfirmationButton::Cancel
            } else {
                ConfirmationButton::Confirm
            },
            token,
        }
    }

    fn consume_matching(
        &self,
        token: &ActionConfirmationToken,
        action: &ActionId,
        trigger: ActionTrigger,
    ) -> bool {
        let mut ledger = self.lock_ledger();
        let matches = ledger.pending.get(action).is_some_and(|pending| {
            pending.token == *token && token.action == *action && token.trigger == trigger
        });
        if matches {
            ledger.pending.remove(action);
            true
        } else {
            false
        }
    }
}

fn gate_for_confirmation(definition: &ActionDefinition) -> ActionGate {
    match definition.confirmation() {
        ConfirmationRequirement::Never => ActionGate::Ready,
        ConfirmationRequirement::Required => ActionGate::ConfirmationRequired,
    }
}

fn execute_definition(definition: &ActionDefinition, context: &ActionContext) -> ActionResult {
    // Registration guarantees an executor. Keep the defensive arm so this
    // function cannot panic even if the invariant is ever broken internally.
    match &definition.executor {
        Some(executor) => match executor(context) {
            Ok(output) => ActionResult::Executed { output },
            Err(error) => ActionResult::Failed { error },
        },
        None => ActionResult::Failed {
            error: ActionFailure::new("动作没有执行器"),
        },
    }
}

// ---------------------------------------------------------------------------
// Shortcut draft model
// ---------------------------------------------------------------------------

/// One action/chord pair used for listings and defaults lookup.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ShortcutBinding {
    pub action: ActionId,
    pub chord: ShortcutChord,
}

/// A chord bound to two or more actions for the same platform. The draft is
/// invalid for saving while this list is non-empty.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortcutConflict {
    pub platform: Platform,
    pub chord: ShortcutChord,
    /// Conflicting actions in registration order.
    pub actions: Vec<ActionId>,
}

/// Errors from draft editing. All of them leave the draft unchanged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShortcutDraftError {
    /// Not a registered shortcut-capable action in this draft.
    UnknownAction(ActionId),
    InvalidChord {
        action: ActionId,
        chord: ShortcutChord,
        violation: ShortcutViolation,
    },
    DuplicateBinding {
        action: ActionId,
        chord: ShortcutChord,
    },
    BindingLimitReached {
        action: ActionId,
        limit: usize,
    },
    BindingNotFound {
        action: ActionId,
        chord: ShortcutChord,
    },
}

impl fmt::Display for ShortcutDraftError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ShortcutDraftError::UnknownAction(action) => {
                write!(
                    f,
                    "action {action} is not a shortcut-capable registered action"
                )
            }
            ShortcutDraftError::InvalidChord {
                action,
                chord,
                violation,
            } => write!(
                f,
                "shortcut {chord} for action {action} is invalid: {violation}"
            ),
            ShortcutDraftError::DuplicateBinding { action, chord } => {
                write!(f, "action {action} already has shortcut {chord}")
            }
            ShortcutDraftError::BindingLimitReached { action, limit } => write!(
                f,
                "action {action} already has the maximum of {limit} shortcuts"
            ),
            ShortcutDraftError::BindingNotFound { action, chord } => {
                write!(f, "action {action} has no shortcut {chord}")
            }
        }
    }
}

impl std::error::Error for ShortcutDraftError {}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DraftAction {
    id: ActionId,
    label: String,
    defaults: Vec<ShortcutChord>,
}

/// Draft of the shortcut map for one platform.
///
/// The draft is seeded from [`ActionRegistry`] defaults and snapshots only
/// registered actions that support [`ActionTrigger::Shortcut`]. Edits stay in
/// the draft; the registry defaults and a fresh draft are unaffected.
///
/// Adding validates a single binding (legal for the platform, not already on
/// the same action, action still below 4 bindings) but allows a chord to be
/// shared with another action so [`ShortcutDraft::conflicts`] can report it for
/// the settings validation/save pipeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortcutDraft {
    platform: Platform,
    actions: Vec<DraftAction>,
    bindings: BTreeMap<ActionId, Vec<ShortcutChord>>,
}

impl ShortcutDraft {
    /// Snapshot the shortcut-capable registered actions and their defaults for
    /// a platform.
    pub fn new(registry: &ActionRegistry, platform: Platform) -> Self {
        let actions: Vec<DraftAction> = registry
            .actions()
            .filter(|definition| definition.supports(ActionTrigger::Shortcut))
            .map(|definition| DraftAction {
                id: definition.id().clone(),
                label: definition.label().to_string(),
                defaults: definition.default_shortcuts(platform).to_vec(),
            })
            .collect();
        let bindings = actions
            .iter()
            .map(|action| (action.id.clone(), action.defaults.clone()))
            .collect();
        Self {
            platform,
            actions,
            bindings,
        }
    }

    pub fn platform(&self) -> Platform {
        self.platform
    }

    /// Shortcut-capable action ids in registration order.
    pub fn action_ids(&self) -> impl Iterator<Item = &ActionId> + '_ {
        self.actions.iter().map(|action| &action.id)
    }

    /// Display label of a drafted action, if it is part of this draft.
    pub fn label(&self, action: &ActionId) -> Option<&str> {
        self.actions
            .iter()
            .find(|candidate| &candidate.id == action)
            .map(|candidate| candidate.label.as_str())
    }

    /// Current bindings of an action. Unknown actions yield an empty slice.
    pub fn bindings_for(&self, action: &ActionId) -> &[ShortcutChord] {
        self.bindings.get(action).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn binding_count(&self, action: &ActionId) -> usize {
        self.bindings_for(action).len()
    }

    /// Every current binding, in action registration order then insertion
    /// order within an action.
    pub fn all_bindings(&self) -> Vec<ShortcutBinding> {
        let mut result = Vec::new();
        for action in &self.actions {
            if let Some(chords) = self.bindings.get(&action.id) {
                for chord in chords {
                    result.push(ShortcutBinding {
                        action: action.id.clone(),
                        chord: *chord,
                    });
                }
            }
        }
        result
    }

    /// Add a binding to the draft after validating it. Errors leave the draft
    /// unchanged. Cross-action conflicts are intentionally allowed here so
    /// they can be surfaced by [`ShortcutDraft::conflicts`].
    pub fn add_binding(
        &mut self,
        action: &ActionId,
        chord: ShortcutChord,
    ) -> Result<(), ShortcutDraftError> {
        let Some(index) = self
            .actions
            .iter()
            .position(|candidate| &candidate.id == action)
        else {
            return Err(ShortcutDraftError::UnknownAction(action.clone()));
        };
        let action_id = self.actions[index].id.clone();
        chord.validate_for(self.platform).map_err(|violation| {
            ShortcutDraftError::InvalidChord {
                action: action_id.clone(),
                chord,
                violation,
            }
        })?;
        let bindings = self.bindings.entry(action_id.clone()).or_default();
        if bindings.contains(&chord) {
            return Err(ShortcutDraftError::DuplicateBinding {
                action: action_id,
                chord,
            });
        }
        if bindings.len() >= MAX_SHORTCUTS_PER_ACTION {
            return Err(ShortcutDraftError::BindingLimitReached {
                action: action_id,
                limit: MAX_SHORTCUTS_PER_ACTION,
            });
        }
        bindings.push(chord);
        Ok(())
    }

    /// Remove a binding from the draft. Fails without mutation when the
    /// action is unknown or the binding is not present.
    pub fn remove_binding(
        &mut self,
        action: &ActionId,
        chord: &ShortcutChord,
    ) -> Result<(), ShortcutDraftError> {
        let Some(index) = self
            .actions
            .iter()
            .position(|candidate| &candidate.id == action)
        else {
            return Err(ShortcutDraftError::UnknownAction(action.clone()));
        };
        let action_id = self.actions[index].id.clone();
        let bindings = self.bindings.entry(action_id.clone()).or_default();
        let Some(position) = bindings.iter().position(|candidate| candidate == chord) else {
            return Err(ShortcutDraftError::BindingNotFound {
                action: action_id,
                chord: *chord,
            });
        };
        bindings.remove(position);
        Ok(())
    }

    /// Restore every action's bindings to the registered defaults.
    pub fn restore_defaults(&mut self) {
        for action in &self.actions {
            self.bindings
                .insert(action.id.clone(), action.defaults.clone());
        }
    }

    /// Restore one action's bindings to its defaults.
    pub fn restore_action_defaults(&mut self, action: &ActionId) -> Result<(), ShortcutDraftError> {
        let Some(index) = self
            .actions
            .iter()
            .position(|candidate| &candidate.id == action)
        else {
            return Err(ShortcutDraftError::UnknownAction(action.clone()));
        };
        let action = &self.actions[index];
        self.bindings
            .insert(action.id.clone(), action.defaults.clone());
        Ok(())
    }

    /// True when any action differs from its registered defaults.
    pub fn is_modified(&self) -> bool {
        self.actions
            .iter()
            .any(|action| self.bindings_for(&action.id) != action.defaults.as_slice())
    }

    /// True when this specific drafted action differs from its defaults.
    /// Unknown actions are reported as unmodified.
    pub fn is_modified_for(&self, action: &ActionId) -> bool {
        self.actions
            .iter()
            .find(|candidate| &candidate.id == action)
            .is_some_and(|candidate| self.bindings_for(action) != candidate.defaults.as_slice())
    }

    /// Global conflict detection across all drafted actions: every chord used
    /// by two or more different actions is reported once, in chord order.
    pub fn conflicts(&self) -> Vec<ShortcutConflict> {
        let mut by_chord: BTreeMap<ShortcutChord, Vec<ActionId>> = BTreeMap::new();
        for action in &self.actions {
            if let Some(chords) = self.bindings.get(&action.id) {
                for chord in chords {
                    by_chord.entry(*chord).or_default().push(action.id.clone());
                }
            }
        }
        by_chord
            .into_iter()
            .filter(|(_, actions)| actions.len() > 1)
            .map(|(chord, actions)| ShortcutConflict {
                platform: self.platform,
                chord,
                actions,
            })
            .collect()
    }

    /// True when no chord is bound to more than one action.
    pub fn conflict_free(&self) -> bool {
        self.conflicts().is_empty()
    }

    /// Resolve a chord to its unique drafted action. Returns None when the
    /// chord is unbound or ambiguous (conflicting).
    pub fn action_for_chord(&self, chord: &ShortcutChord) -> Option<&ActionId> {
        let mut found: Option<&ActionId> = None;
        for action in &self.actions {
            let bound = self
                .bindings
                .get(&action.id)
                .is_some_and(|chords| chords.contains(chord));
            if bound {
                if found.is_some() {
                    return None;
                }
                found = Some(&action.id);
            }
        }
        found
    }

    /// Search drafted actions by display label or stable action id
    /// (case-insensitive substring). An empty query lists every drafted
    /// action in registration order, including actions without bindings.
    pub fn search_by_action(&self, query: &str) -> Vec<ActionId> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return self.action_ids().cloned().collect();
        }
        self.actions
            .iter()
            .filter(|action| {
                action.label.to_lowercase().contains(&needle)
                    || action.id.as_str().contains(&needle)
            })
            .map(|action| action.id.clone())
            .collect()
    }

    /// Search drafted actions by a bound key. Accepts a full chord
    /// (Ctrl+Shift+C, ⌘⇧C, F5), a single key name (C, F5, Delete), a modifier
    /// filter (Ctrl, Ctrl+Shift), or a macOS symbol label. Case-insensitive
    /// and whitespace tolerant. Only current draft bindings are matched.
    pub fn search_by_key(&self, query: &str) -> Vec<ActionId> {
        let tokens = shortcut_query_tokens(query);
        if tokens.is_empty() {
            return self.action_ids().cloned().collect();
        }
        self.actions
            .iter()
            .filter(|action| {
                self.bindings.get(&action.id).is_some_and(|chords| {
                    chords
                        .iter()
                        .any(|chord| chord_matches_tokens(chord, &tokens))
                })
            })
            .map(|action| action.id.clone())
            .collect()
    }

    /// Union of [`ShortcutDraft::search_by_action`] and
    /// [`ShortcutDraft::search_by_key`], in registration order without
    /// duplicates. Empty query returns every drafted action.
    pub fn search(&self, query: &str) -> Vec<ActionId> {
        let action_hits = self.search_by_action(query);
        let key_hits = self.search_by_key(query);
        self.actions
            .iter()
            .filter(|action| action_hits.contains(&action.id) || key_hits.contains(&action.id))
            .map(|action| action.id.clone())
            .collect()
    }
}

fn shortcut_query_tokens(query: &str) -> Vec<String> {
    let normalized = normalize_symbols(query).to_lowercase();
    normalized
        .split(|c: char| c == '+' || c.is_whitespace())
        .filter(|token| !token.is_empty())
        .map(str::to_string)
        .collect()
}

fn chord_matches_tokens(chord: &ShortcutChord, tokens: &[String]) -> bool {
    if tokens.is_empty() {
        return true;
    }
    let joined = tokens.join("+");
    if let Ok(query) = ShortcutChord::parse(&joined) {
        let has_modifier = query.ctrl || query.alt || query.shift || query.meta;
        return if has_modifier {
            chord == &query
        } else {
            chord.key == query.key
        };
    }

    // Modifier-only query such as Ctrl or Ctrl+Shift: every listed modifier
    // must be present. Any other unparsable token simply matches nothing.
    let mut want_ctrl = false;
    let mut want_alt = false;
    let mut want_shift = false;
    let mut want_meta = false;
    for token in tokens {
        match token.as_str() {
            "ctrl" | "control" => want_ctrl = true,
            "alt" | "option" | "opt" => want_alt = true,
            "shift" => want_shift = true,
            "meta" | "cmd" | "command" | "super" | "win" => want_meta = true,
            _ => return false,
        }
    }
    (!want_ctrl || chord.ctrl)
        && (!want_alt || chord.alt)
        && (!want_shift || chord.shift)
        && (!want_meta || chord.meta)
}
