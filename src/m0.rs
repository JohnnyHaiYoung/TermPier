//! M0 technical-validation spikes and evidence gates.
//!
//! This module contains no simulated connection, transfer or save success.
//! The report checks coverage of the M0-08 matrix, not the contents of
//! evidence files or the separate decision to advance the release stage.

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU16;

pub const DEFAULT_SCROLLBACK_LINES: usize = 10_000;
pub const SCROLLBACK_OPTIONS: [usize; 4] = [1_000, 5_000, 10_000, 50_000];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalConfigError {
    ZeroRows,
    ZeroColumns,
    UnsupportedScrollback(usize),
}

/// A small, UI-independent vt100 probe used by the M0 compatibility tests.
pub struct TerminalProbe {
    parser: vt100::Parser,
}

impl TerminalProbe {
    pub fn new(rows: u16, cols: u16, scrollback: usize) -> Result<Self, TerminalConfigError> {
        if !SCROLLBACK_OPTIONS.contains(&scrollback) {
            return Err(TerminalConfigError::UnsupportedScrollback(scrollback));
        }
        Self::with_scrollback(rows, cols, scrollback)
    }

    pub fn with_default_history(rows: u16, cols: u16) -> Result<Self, TerminalConfigError> {
        Self::new(rows, cols, DEFAULT_SCROLLBACK_LINES)
    }

    /// Creates a probe with an explicit bound for focused pressure tests.
    /// Product settings should use `new`, which restricts values to the
    /// published options.
    pub fn with_scrollback(
        rows: u16,
        cols: u16,
        scrollback: usize,
    ) -> Result<Self, TerminalConfigError> {
        let rows = NonZeroU16::new(rows).ok_or(TerminalConfigError::ZeroRows)?;
        let cols = NonZeroU16::new(cols).ok_or(TerminalConfigError::ZeroColumns)?;
        Ok(Self {
            parser: vt100::Parser::new(rows, cols, scrollback),
        })
    }

    /// Processes every supplied byte synchronously and returns the input size.
    /// Terminal bytes are never intentionally dropped like monitor snapshots.
    pub fn process(&mut self, bytes: &[u8]) -> usize {
        self.parser.process(bytes);
        bytes.len()
    }

    pub fn resize(&mut self, rows: u16, cols: u16) -> Result<(), TerminalConfigError> {
        let rows = NonZeroU16::new(rows).ok_or(TerminalConfigError::ZeroRows)?;
        let cols = NonZeroU16::new(cols).ok_or(TerminalConfigError::ZeroColumns)?;
        self.parser.screen_mut().set_size(rows, cols);
        Ok(())
    }

    pub fn size(&self) -> (u16, u16) {
        let (rows, cols) = self.parser.screen().size();
        (rows.get(), cols.get())
    }

    pub fn contents(&self) -> String {
        self.parser.screen().contents()
    }

    pub fn cursor_position(&self) -> (u16, u16) {
        self.parser.screen().cursor_position()
    }

    pub fn alternate_screen(&self) -> bool {
        self.parser.screen().alternate_screen()
    }

    pub fn scrollback_len(&self) -> usize {
        self.parser.screen().scrollback_len()
    }

    pub fn scrollback_capacity(&self) -> usize {
        self.parser.screen().scrollback_capacity()
    }

    pub fn cell_contents(&self, row: u16, col: u16) -> Option<String> {
        self.parser
            .screen()
            .cell(row, col)
            .map(|cell| cell.contents().to_string())
    }

    pub fn cell_is_wide(&self, row: u16, col: u16) -> Option<bool> {
        self.parser
            .screen()
            .cell(row, col)
            .map(vt100::Cell::is_wide)
    }

    pub fn cell_is_wide_continuation(&self, row: u16, col: u16) -> Option<bool> {
        self.parser
            .screen()
            .cell(row, col)
            .map(vt100::Cell::is_wide_continuation)
    }

    pub fn cell_foreground(&self, row: u16, col: u16) -> Option<vt100::Color> {
        self.parser
            .screen()
            .cell(row, col)
            .map(vt100::Cell::fgcolor)
    }
}

/// Immutable target captured when an asynchronous operation is requested.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TargetSnapshot {
    pub workspace_id: String,
    pub connection_generation: u64,
    pub request_id: u64,
}

impl TargetSnapshot {
    pub fn new(
        workspace_id: impl Into<String>,
        connection_generation: u64,
        request_id: u64,
    ) -> Result<Self, TargetError> {
        let workspace_id = workspace_id.into();
        if workspace_id.trim().is_empty() {
            return Err(TargetError::EmptyWorkspaceId);
        }
        if connection_generation == 0 {
            return Err(TargetError::ZeroGeneration);
        }
        if request_id == 0 {
            return Err(TargetError::ZeroRequestId);
        }
        Ok(Self {
            workspace_id,
            connection_generation,
            request_id,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetError {
    EmptyWorkspaceId,
    ZeroGeneration,
    ZeroRequestId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TargetOutcome {
    Current,
    UnknownWorkspace,
    StaleGeneration { received: u64, current: u64 },
}

/// Tracks connection generations without consulting an active tab or host.
#[derive(Default)]
pub struct GenerationRegistry {
    current: BTreeMap<String, u64>,
    discarded: u64,
}

impl GenerationRegistry {
    pub fn register(&mut self, workspace_id: &str, generation: u64) -> Result<(), TargetError> {
        if workspace_id.trim().is_empty() {
            return Err(TargetError::EmptyWorkspaceId);
        }
        if generation == 0 {
            return Err(TargetError::ZeroGeneration);
        }
        self.current.insert(workspace_id.to_string(), generation);
        Ok(())
    }

    pub fn reconnect(&mut self, workspace_id: &str) -> Option<u64> {
        let generation = self.current.get_mut(workspace_id)?;
        *generation = generation.checked_add(1)?;
        Some(*generation)
    }

    pub fn validate(&mut self, target: &TargetSnapshot) -> TargetOutcome {
        let Some(current) = self.current.get(&target.workspace_id).copied() else {
            self.discarded += 1;
            return TargetOutcome::UnknownWorkspace;
        };
        if current != target.connection_generation {
            self.discarded += 1;
            return TargetOutcome::StaleGeneration {
                received: target.connection_generation,
                current,
            };
        }
        TargetOutcome::Current
    }

    pub fn discarded(&self) -> u64 {
        self.discarded
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ValidationCheck {
    DesktopInput,
    TerminalState,
    AsyncBackpressure,
    SshInteroperability,
    SftpInteroperability,
    LocalStorage,
    SystemCredentials,
    Packaging,
}

pub const REQUIRED_CHECKS: [ValidationCheck; 8] = [
    ValidationCheck::DesktopInput,
    ValidationCheck::TerminalState,
    ValidationCheck::AsyncBackpressure,
    ValidationCheck::SshInteroperability,
    ValidationCheck::SftpInteroperability,
    ValidationCheck::LocalStorage,
    ValidationCheck::SystemCredentials,
    ValidationCheck::Packaging,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ValidationPlatform {
    WindowsX64,
    MacOsAppleSilicon,
    LinuxX86_64,
    /// Ubuntu 24.04 x86_64 client sessions, not interchangeable for UI checks.
    LinuxX86_64X11,
    LinuxX86_64Wayland,
    /// Remote server baselines, independent of the client OS.
    Ubuntu2404OpenSsh96p1,
    Ubuntu2204OpenSsh89p1,
    /// Supplemental evidence only; a loopback address does not identify a server version.
    LoopbackOpenSsh,
    Shared,
}

impl ValidationCheck {
    /// M0-08 v1. Each entry needs its own evidence reference. The two Linux
    /// display sessions replace the generic Linux slot for interactive checks.
    pub fn required_platforms(self) -> &'static [ValidationPlatform] {
        use ValidationPlatform::*;

        match self {
            Self::DesktopInput | Self::TerminalState => &[
                WindowsX64,
                MacOsAppleSilicon,
                LinuxX86_64X11,
                LinuxX86_64Wayland,
            ],
            Self::SshInteroperability | Self::SftpInteroperability => &[
                WindowsX64,
                MacOsAppleSilicon,
                LinuxX86_64,
                Ubuntu2404OpenSsh96p1,
                Ubuntu2204OpenSsh89p1,
            ],
            Self::AsyncBackpressure
            | Self::LocalStorage
            | Self::SystemCredentials
            | Self::Packaging => &[WindowsX64, MacOsAppleSilicon, LinuxX86_64],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ValidationState {
    Passed,
    Pending,
    Blocked,
}

#[derive(Clone, Debug)]
pub struct ValidationRecord {
    check: ValidationCheck,
    platform: ValidationPlatform,
    state: ValidationState,
    detail: String,
}

impl ValidationRecord {
    pub fn passed(
        check: ValidationCheck,
        platform: ValidationPlatform,
        evidence: impl Into<String>,
    ) -> Result<Self, EvidenceError> {
        let detail = evidence.into();
        if detail.trim().is_empty() {
            return Err(EvidenceError::EmptyEvidence);
        }
        Ok(Self {
            check,
            platform,
            state: ValidationState::Passed,
            detail,
        })
    }

    pub fn pending(check: ValidationCheck, platform: ValidationPlatform) -> Self {
        Self {
            check,
            platform,
            state: ValidationState::Pending,
            detail: String::new(),
        }
    }

    pub fn blocked(
        check: ValidationCheck,
        platform: ValidationPlatform,
        reason: impl Into<String>,
    ) -> Result<Self, EvidenceError> {
        let detail = reason.into();
        if detail.trim().is_empty() {
            return Err(EvidenceError::EmptyEvidence);
        }
        Ok(Self {
            check,
            platform,
            state: ValidationState::Blocked,
            detail,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EvidenceError {
    EmptyEvidence,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ExitAssessment {
    /// All required evidence slots are filled and no outstanding issues remain.
    pub ready: bool,
    /// Checks missing at least one required platform.
    pub missing: BTreeSet<ValidationCheck>,
    pub missing_platforms: BTreeSet<(ValidationCheck, ValidationPlatform)>,
    pub issues: Vec<String>,
}

#[derive(Default)]
pub struct M0Report {
    records: Vec<ValidationRecord>,
}

impl M0Report {
    pub fn add(&mut self, record: ValidationRecord) {
        self.records.push(record);
    }

    pub fn assess(&self) -> ExitAssessment {
        let mut passed = BTreeSet::new();
        let mut issues = Vec::new();
        for record in &self.records {
            match record.state {
                ValidationState::Passed => {
                    passed.insert((record.check, record.platform));
                }
                ValidationState::Pending => {
                    issues.push(format!("待测：{:?} / {:?}", record.check, record.platform));
                }
                ValidationState::Blocked => {
                    issues.push(format!(
                        "阻塞：{:?} / {:?}：{}",
                        record.check, record.platform, record.detail
                    ));
                }
            }
        }
        let mut missing = BTreeSet::new();
        let mut missing_platforms = BTreeSet::new();
        for check in REQUIRED_CHECKS {
            for &platform in check.required_platforms() {
                if !passed.contains(&(check, platform)) {
                    missing.insert(check);
                    missing_platforms.insert((check, platform));
                }
            }
        }
        ExitAssessment {
            ready: missing.is_empty() && issues.is_empty(),
            missing,
            missing_platforms,
            issues,
        }
    }
}
