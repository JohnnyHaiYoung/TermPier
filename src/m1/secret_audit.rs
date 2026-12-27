//! M1-T17 full-scope secret scanning and redaction helpers.
//!
//! This module is the shared audit layer for configuration values, exported
//! JSON, structured errors, log strings and crash/panic reports. It delegates
//! every text/JSON transformation to the single redaction mapping in
//! crate::m1::errors so there is no second secret pattern table.
//!
//! Wiring status (audited at M1 HEAD e2a2f77):
//! * host_tools::export_safe_config already calls sanitize_json_text(Export);
//! * AppError/ErrorPresentation already sanitize on construction/deserialization;
//! * console eprintln! sites in app::run / app::recovery and the default Rust
//!   panic hook do not call these helpers yet (outside this module's write
//!   scope). The formatter and surface helpers here are ready for those exits.
//! * Store::save_config persists notes/proxy_jump verbatim; sanitize_config_notes
//!   or sanitize_config_serializable must be applied before persistence by the
//!   config/store owner. This module does not claim that gap is already wired.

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
