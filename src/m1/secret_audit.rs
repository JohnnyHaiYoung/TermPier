//! M1-T17 full-scope secret scanning and redaction helpers.
//!
//! This module is the shared audit layer for configuration values, exported
//! JSON, structured errors, log strings and crash/panic reports. It delegates
//! every text/JSON transformation to the single redaction mapping in
//! crate::m1::errors so there is no second secret pattern table.
//!
//! Wiring status (M1 remediation after task-37):
//! * host_tools::export_safe_config calls sanitize_json_text(Export);
//! * AppError/ErrorPresentation sanitize on construction and deserialization;
//! * Store::save_config sanitizes user-controlled text fields (notes, ProxyJump,
//!   names, paths, credential refs, DB metadata) before SQLite persistence;
//! * src/main.rs installs install_secret_safe_panic_hook, which prints through
//!   format_crash_report instead of the raw default panic hook;
//! * app::run sanitizes CLI error/help/version output and the startup banner via
//!   sanitize_error_text / sanitize_log_text.
//! * Still not wired here: app::recovery's single eprintln! is outside this
//!   write scope (it prints a backup file name already checked by
//!   validate_leaf_file_name). Other modules may still format dynamic strings
//!   locally; this module does not claim to automatically scan every message.

use crate::m1::errors::{
    sanitize_for, sanitize_json_text, sanitize_json_value, scan_for_secrets, RedactionTarget,
    SecretKind,
};
use serde::Serialize;
use serde_json::Value;
use std::any::Any;
use std::panic::AssertUnwindSafe;

/// A log/crash-safe fallback used only if formatting or sanitization itself
/// fails. It contains no payload, path, backtrace or exception text.
pub const CRASH_FORMATTER_FALLBACK: &str =
    "TermPier crash report (details unavailable: crash-safe formatter failed)";

/// Every output surface covered by the T17 audit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SecretSurface {
    /// Persisted/configured values such as host notes and ProxyJump.
    Config,
    /// User-requested export documents.
    Export,
    /// Structured AppError/ErrorPresentation and other error text.
    Error,
    /// Console/file log lines and structured log records.
    Log,
    /// Crash reports, panic payloads and backtraces.
    Crash,
}

impl SecretSurface {
    /// All audited surfaces in a stable order.
    pub const ALL: [SecretSurface; 5] = [
        SecretSurface::Config,
        SecretSurface::Export,
        SecretSurface::Error,
        SecretSurface::Log,
        SecretSurface::Crash,
    ];

    /// Stable label for audit evidence.
    pub fn label(self) -> &'static str {
        match self {
            SecretSurface::Config => "config",
            SecretSurface::Export => "export",
            SecretSurface::Error => "error",
            SecretSurface::Log => "log",
            SecretSurface::Crash => "crash",
        }
    }

    /// Shared redaction policy for this surface. Crash text uses the text-level
    /// Error policy; structured JSON is not used for crash reports.
    pub fn redaction_target(self) -> RedactionTarget {
        match self {
            SecretSurface::Config => RedactionTarget::Config,
            SecretSurface::Export => RedactionTarget::Export,
            SecretSurface::Error | SecretSurface::Crash => RedactionTarget::Error,
            SecretSurface::Log => RedactionTarget::Log,
        }
    }

    /// Sanitize one plain-text value for this surface.
    pub fn sanitize_text(self, input: &str) -> String {
        sanitize_for(self.redaction_target(), input)
    }

    /// Sanitize a JSON value for this surface. Config/Export remove sensitive
    /// fields; Error/Log mask them; all surface strings are still text-scanned.
    pub fn sanitize_json_value(self, value: &Value) -> Value {
        sanitize_json_value(self.redaction_target(), value)
    }

    /// Sanitize a JSON document for this surface. Invalid JSON falls back to
    /// plain-text redaction.
    pub fn sanitize_json_text(self, json: &str) -> String {
        sanitize_json_text(self.redaction_target(), json)
    }

    /// Serialize an object and sanitize the resulting JSON tree.
    pub fn sanitize_serializable<T: Serialize>(
        self,
        value: &T,
    ) -> Result<Value, serde_json::Error> {
        let raw = serde_json::to_value(value)?;
        Ok(self.sanitize_json_value(&raw))
    }

    /// Scan text for evidence while returning the sanitized counterpart.
    pub fn audit_text(self, text: &str) -> SurfaceAudit {
        let scan = scan_for_secrets(text);
        SurfaceAudit {
            surface: self,
            findings: scan.findings().to_vec(),
            sanitized: scan.into_sanitized_text(),
        }
    }

    /// Scan a JSON document for evidence and return its surface-specific
    /// sanitized counterpart.
    pub fn audit_json(self, json: &str) -> SurfaceAudit {
        let scan = scan_for_secrets(json);
        SurfaceAudit {
            surface: self,
            findings: scan.findings().to_vec(),
            sanitized: self.sanitize_json_text(json),
        }
    }
}

/// Evidence for one audited output. findings is non-empty when the raw input
/// contained a supported secret shape; sanitized is safe for its surface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SurfaceAudit {
    pub surface: SecretSurface,
    pub findings: Vec<SecretKind>,
    pub sanitized: String,
}

impl SurfaceAudit {
    /// True when no supported secret shape was found in the raw input.
    pub fn is_clean(&self) -> bool {
        self.findings.is_empty()
    }

    /// True when the raw input contained at least one supported secret shape.
    pub fn leaked(&self) -> bool {
        !self.is_clean()
    }
}

/// Sanitize free text destined for configuration storage (for example notes).
pub fn sanitize_config_text(input: &str) -> String {
    SecretSurface::Config.sanitize_text(input)
}

/// Sanitize a JSON document destined for configuration storage.
pub fn sanitize_config_json(json: &str) -> String {
    SecretSurface::Config.sanitize_json_text(json)
}

/// Sanitize a JSON value destined for configuration storage.
pub fn sanitize_config_value(value: &Value) -> Value {
    SecretSurface::Config.sanitize_json_value(value)
}

/// Serialize then sanitize a configuration-like object.
pub fn sanitize_config_serializable<T: Serialize>(value: &T) -> Result<Value, serde_json::Error> {
    SecretSurface::Config.sanitize_serializable(value)
}

/// Sanitize a user-entered SSH host note before it is displayed, persisted or
/// written to an export. Returns the shared marker for every secret pattern.
pub fn sanitize_config_notes(notes: &str) -> String {
    SecretSurface::Config.sanitize_text(notes)
}

/// Sanitize an export document. host_tools::export_safe_config already uses
/// the same Export policy directly through errors::sanitize_json_text.
pub fn sanitize_export_json(json: &str) -> String {
    SecretSurface::Export.sanitize_json_text(json)
}

/// Sanitize one log line or log fragment.
pub fn sanitize_log_text(input: &str) -> String {
    SecretSurface::Log.sanitize_text(input)
}

/// Sanitize a structured log record.
pub fn sanitize_log_json(json: &str) -> String {
    SecretSurface::Log.sanitize_json_text(json)
}

/// Sanitize text shown or serialized as part of an error.
pub fn sanitize_error_text(input: &str) -> String {
    SecretSurface::Error.sanitize_text(input)
}

/// Sanitize a serialized error/error-presentation document.
pub fn sanitize_error_json(json: &str) -> String {
    SecretSurface::Error.sanitize_json_text(json)
}

/// Sanitize crash-only text that is not a full panic report.
pub fn sanitize_crash_text(input: &str) -> String {
    SecretSurface::Crash.sanitize_text(input)
}

/// Extract a printable message from a Rust panic payload without assuming its
/// concrete type. Non-string payloads never get debug-printed.
pub fn panic_payload_message(payload: &(dyn Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<&'static str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "<non-string panic payload>".to_string()
    }
}

/// Sanitize just the message carried by a panic payload.
pub fn sanitize_panic_payload(payload: &(dyn Any + Send)) -> String {
    sanitize_crash_text(&panic_payload_message(payload))
}

/// Crash-safe, shareable formatter for panic reports.
///
/// A panic hook or crash boundary can call this with the caught payload and
/// optional location/backtrace/version. It formats only fixed labels plus the
/// supplied fields, sanitizes the complete report with the shared redactor,
/// and wraps formatting in catch_unwind so a malformed payload/location cannot
/// recurse into a second crash. The fallback text contains no payload at all.
///
/// This function deliberately does not install a global panic hook; callers
/// that want the default process hook replaced must do so explicitly at the
/// process boundary.
pub fn format_crash_report(
    payload: &(dyn Any + Send),
    location: Option<&str>,
    backtrace: Option<&str>,
    app_version: Option<&str>,
) -> String {
    let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
        let message = panic_payload_message(payload);
        let raw = format!(
            "TermPier crash report (redacted)\nversion: {}\nlocation: {}\nmessage: {}\nbacktrace:\n{}",
            app_version.unwrap_or("unknown"),
            location.unwrap_or("unknown"),
            message,
            backtrace.unwrap_or("(not collected)")
        );
        let sanitized = sanitize_crash_text(&raw);
        // Defensive second pass; the shared sanitizer is idempotent, so a
        // missed overlap in a malformed payload cannot survive the formatter.
        sanitize_crash_text(&sanitized)
    }));
    result.unwrap_or_else(|_| CRASH_FORMATTER_FALLBACK.to_string())
}

/// Install the process-wide panic hook used by the desktop binary.
///
/// The hook replaces Rust's default panic printer (which would print the raw
/// payload and backtrace) with format_crash_report, so recognized secrets in
/// the payload/location/backtrace cannot reach stderr. It intentionally does
/// not chain to the previous hook. Call once at process startup.
pub fn install_secret_safe_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let location = info.location().map(|location| {
            format!(
                "{}:{}:{}",
                location.file(),
                location.line(),
                location.column()
            )
        });
        let want_backtrace = std::env::var("RUST_BACKTRACE")
            .map(|value| value != "0")
            .unwrap_or(false);
        let backtrace = if want_backtrace {
            Some(std::backtrace::Backtrace::force_capture().to_string())
        } else {
            None
        };
        let report = format_crash_report(
            info.payload(),
            location.as_deref(),
            backtrace.as_deref(),
            Some(env!("CARGO_PKG_VERSION")),
        );
        eprintln!("{report}");
    }));
}

/// Convenience for callers that already hold a plain panic message rather than
/// a payload (for example a caught error adapter).
pub fn format_panic_report_from_message(
    message: &str,
    location: Option<&str>,
    backtrace: Option<&str>,
    app_version: Option<&str>,
) -> String {
    let payload: &(dyn Any + Send) = &message.to_string();
    format_crash_report(payload, location, backtrace, app_version)
}
