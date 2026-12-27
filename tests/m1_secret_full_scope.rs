//! M1-T17 full-scope secret scanning tests: configuration objects/notes,
//! export documents, structured errors, log strings and crash/panic reports.
//! Synthetic secret values only; no real credential or user data is used.

use serde_json::{json, Value};
use std::any::Any;
use termpier::config::ConfigState;
use termpier::host_tools::export_safe_config;
use termpier::m1::errors::{
    contains_secret_material, sanitize_json_text, sanitize_text, AppError, ErrorCategory,
    ErrorPresentation, RedactionTarget, SecretKind, REDACTED, REDACTED_CONNECTION_STRING,
    REDACTED_PRIVATE_KEY,
};
use termpier::m1::secret_audit::{
    format_crash_report, format_panic_report_from_message, panic_payload_message,
    sanitize_config_json, sanitize_config_notes, sanitize_config_serializable,
    sanitize_config_text, sanitize_config_value, sanitize_crash_text, sanitize_error_json,
    sanitize_error_text, sanitize_export_json, sanitize_log_json, sanitize_log_text,
    sanitize_panic_payload, SecretSurface, SecretSurface::*,
};
use termpier::model::{EnvTag, SshHostDraft};

const CONFIG_NOTE_SECRET: &str = "CFG-NOTES-PASSWORD-7f3a";
const CONFIG_NOTE_TOKEN: &str = "CFG-NOTES-TOKEN-7f3a";
const CONFIG_DSN_SECRET: &str = "CFG-DSN-PASSWORD-7f3a";
const CONFIG_JUMP_SECRET: &str = "CFG-JUMP-PASSWORD-7f3a";
const CONFIG_FIELD_SECRET: &str = "CFG-FIELD-PASSWORD-7f3a";
const CONFIG_KEY_BODY: &str = "CFG-PRIVATE-KEY-BODY-7f3a";

fn config_with_secrets() -> ConfigState {
    let mut config = ConfigState::default();
    config
        .add_ssh_host(SshHostDraft {
            name: "api".into(),
            address: "192.0.2.10".into(),
            port: 22,
            username: "dev".into(),
            env: EnvTag::Test,
            group_id: None,
        })
        .unwrap();
    config.ssh_hosts[0].notes = format!(
        "运维备注 password={CONFIG_NOTE_SECRET} token={CONFIG_NOTE_TOKEN}\n连接串 postgres://bob:{CONFIG_DSN_SECRET}@db.example/prod"
    );
    config.ssh_hosts[0].proxy_jump = Some(format!(
        "ssh://alice:{CONFIG_JUMP_SECRET}@jump.example:2222"
    ));
    config
}

fn assert_no_secret(text: &str, secrets: &[&str]) {
    for secret in secrets {
        assert!(
            !text.contains(secret),
            "secret {secret:?} leaked in output: {text:?}"
        );
    }
    assert!(
        !contains_secret_material(text),
        "output is still flagged by the shared scanner: {text:?}"
    );
}

fn assert_idempotent_text(surface: SecretSurface, text: &str) {
    let again = surface.sanitize_text(text);
    assert_eq!(
        again, text,
        "text sanitization must be idempotent for {surface:?}"
    );
}

// ---------------------------------------------------------------------------
// Surface policy and clean content
// ---------------------------------------------------------------------------

#[test]
fn all_five_secret_surfaces_have_one_shared_mapping_and_clean_copy_is_unchanged() {
    let labels: Vec<&str> = SecretSurface::ALL
        .iter()
        .map(|surface| surface.label())
        .collect();
    assert_eq!(labels, vec!["config", "export", "error", "log", "crash"]);
    assert_eq!(Config.redaction_target(), RedactionTarget::Config);
    assert_eq!(Export.redaction_target(), RedactionTarget::Export);
    assert_eq!(Error.redaction_target(), RedactionTarget::Error);
    assert_eq!(Log.redaction_target(), RedactionTarget::Log);
    assert_eq!(Crash.redaction_target(), RedactionTarget::Error);

    let clean = "TermPier info: host api.example port 22 groups=3; no password is configured";
    for surface in SecretSurface::ALL {
        let audit = surface.audit_text(clean);
        assert!(
            audit.is_clean(),
            "{surface:?} false positive: {:?}",
            audit.findings
        );
        assert!(!audit.leaked());
        assert_eq!(audit.surface, surface);
        assert_eq!(audit.sanitized, clean);
        assert_eq!(surface.sanitize_text(clean), clean);
        assert_eq!(sanitize_text(clean), clean);
        assert_idempotent_text(surface, clean);
    }

    let clean_json =
        json!({"host": "api.example", "port": 22, "tags": ["prod", "ops"]}).to_string();
    for surface in [Config, Export, Error, Log] {
        let audit = surface.audit_json(&clean_json);
        assert!(
            audit.is_clean(),
            "{surface:?} JSON false positive: {:?}",
            audit.findings
        );
        assert_eq!(surface.sanitize_json_text(&clean_json), clean_json);
    }
    assert_eq!(
        sanitize_text(&sanitize_text("ordinary log line")),
        "ordinary log line"
    );
}

// ---------------------------------------------------------------------------
// Configuration objects, notes and JSON
// ---------------------------------------------------------------------------

#[test]
fn config_objects_notes_and_json_are_scanned_and_sanitized() {
    let config = config_with_secrets();
    let raw_notes = &config.ssh_hosts[0].notes;
    let notes_audit = Config.audit_text(raw_notes);
    assert!(notes_audit.leaked());
    assert!(notes_audit
        .findings
        .contains(&SecretKind::CredentialAssignment));
    assert!(notes_audit.findings.contains(&SecretKind::ConnectionString));

    let cleaned_notes = sanitize_config_notes(raw_notes);
    assert_eq!(cleaned_notes, notes_audit.sanitized);
    assert_eq!(cleaned_notes, sanitize_config_text(raw_notes));
    assert_no_secret(
        &cleaned_notes,
        &[CONFIG_NOTE_SECRET, CONFIG_NOTE_TOKEN, CONFIG_DSN_SECRET],
    );
    assert!(cleaned_notes.contains("运维备注"));
    assert!(cleaned_notes.contains(REDACTED));
    assert!(cleaned_notes.contains(REDACTED_CONNECTION_STRING));

    // The serializable host model is the actual config object shape. Its raw
    // JSON contains the secrets until a caller applies the shared helper.
    let raw_hosts_json = serde_json::to_string(&config.ssh_hosts).unwrap();
    assert!(raw_hosts_json.contains(CONFIG_NOTE_SECRET));
    assert!(raw_hosts_json.contains(CONFIG_DSN_SECRET));
    let hosts_audit = Config.audit_json(&raw_hosts_json);
    assert!(
        hosts_audit.leaked(),
        "config object audit must detect notes/proxy secrets"
    );
    assert!(!hosts_audit.findings.is_empty());

    let sanitized = sanitize_config_serializable(&config.ssh_hosts).unwrap();
    let sanitized_text = serde_json::to_string(&sanitized).unwrap();
    assert_no_secret(
        &sanitized_text,
        &[
            CONFIG_NOTE_SECRET,
            CONFIG_NOTE_TOKEN,
            CONFIG_DSN_SECRET,
            CONFIG_JUMP_SECRET,
        ],
    );
    assert_eq!(sanitized[0]["name"], json!("api"));
    assert_eq!(sanitized[0]["address"], json!("192.0.2.10"));
    assert_eq!(sanitized[0]["port"], json!(22));
    assert_eq!(sanitized[0]["username"], json!("dev"));
    assert!(sanitized[0]["notes"].as_str().unwrap().contains(REDACTED));
    assert!(sanitized[0]["proxy_jump"]
        .as_str()
        .unwrap()
        .contains(REDACTED_CONNECTION_STRING));

    // Explicit config JSON: string fields are text-scanned and sensitive field
    // keys are removed for Config while non-secret references are preserved.
    let raw_config_json = json!({
        "host": "api.example",
        "port": 22,
        "notes": format!("password={CONFIG_NOTE_SECRET} and Authorization: Bearer CONFIG-JSON-BEARER"),
        "proxy_jump": format!("ssh://alice:{CONFIG_JUMP_SECRET}@jump.example"),
        "password": CONFIG_FIELD_SECRET,
        "private_key": format!("-----BEGIN OPENSSH PRIVATE KEY-----\n{CONFIG_KEY_BODY}\n-----END OPENSSH PRIVATE KEY-----"),
        "credential_ref": "keyring:termpier:normal:host-1:password",
        "tags": ["prod", format!("password={CONFIG_NOTE_SECRET}")],
        "token_count": 3
    })
    .to_string();
    let audit = Config.audit_json(&raw_config_json);
    assert!(audit.leaked());
    assert!(audit.findings.contains(&SecretKind::PrivateKey));
    let cleaned = sanitize_config_json(&raw_config_json);
    let parsed: Value = serde_json::from_str(&cleaned).unwrap();
    assert_eq!(parsed["host"], json!("api.example"));
    assert_eq!(parsed["port"], json!(22));
    assert_eq!(parsed["token_count"], json!(3));
    assert_eq!(
        parsed["credential_ref"],
        json!("keyring:termpier:normal:host-1:password")
    );
    assert!(parsed.get("password").is_none());
    assert!(parsed.get("private_key").is_none());
    assert!(parsed["notes"].as_str().unwrap().contains(REDACTED));
    assert!(parsed["proxy_jump"]
        .as_str()
        .unwrap()
        .contains(REDACTED_CONNECTION_STRING));
    assert!(parsed["tags"][1].as_str().unwrap().contains(REDACTED));
    let raw_config_value: Value = serde_json::from_str(&raw_config_json).unwrap();
    assert_eq!(parsed, sanitize_config_value(&raw_config_value));
    assert_no_secret(
        &cleaned,
        &[
            CONFIG_NOTE_SECRET,
            CONFIG_JUMP_SECRET,
            CONFIG_FIELD_SECRET,
            CONFIG_KEY_BODY,
            "CONFIG-JSON-BEARER",
        ],
    );
    assert_eq!(sanitize_config_json(&cleaned), cleaned);
}

// ---------------------------------------------------------------------------
// Export documents
// ---------------------------------------------------------------------------

#[test]
fn export_documents_are_clean_even_when_notes_and_proxy_jump_contain_secrets() {
    let config = config_with_secrets();
    let exported = export_safe_config(&config).unwrap();

    // The real export helper already routes through the shared Export policy.
    let audit = Export.audit_text(&exported);
    assert!(
        audit.is_clean(),
        "export still contains secrets: {:?}",
        audit.findings
    );
    assert_no_secret(
        &exported,
        &[
            CONFIG_NOTE_SECRET,
            CONFIG_NOTE_TOKEN,
            CONFIG_DSN_SECRET,
            CONFIG_JUMP_SECRET,
        ],
    );
    let parsed: Value = serde_json::from_str(&exported).unwrap();
    assert_eq!(parsed["format"], json!("termpier-safe-export"));
    assert_eq!(parsed["version"], json!(1));
    assert_eq!(parsed["ssh_hosts"][0]["name"], json!("api"));
    assert_eq!(parsed["ssh_hosts"][0]["address"], json!("192.0.2.10"));
    assert!(parsed["ssh_hosts"][0]["notes"]
        .as_str()
        .unwrap()
        .contains(REDACTED));
    assert!(parsed["ssh_hosts"][0]["proxy_jump"]
        .as_str()
        .unwrap()
        .contains(REDACTED_CONNECTION_STRING));
    assert!(parsed["ssh_hosts"][0].get("credential_ref").is_none());
    assert!(parsed["ssh_hosts"][0].get("password").is_none());
    assert!(parsed["warning"].as_str().unwrap().contains("备注"));

    // An arbitrary/legacy export-shaped document also loses credential fields
    // and has every remaining string scanned for connection strings/headers.
    let raw_export = json!({
        "format": "termpier-safe-export",
        "notes": "password=EXPORT-RAW-PASSWORD Authorization: Bearer EXPORT-RAW-BEARER",
        "proxy_jump": "ssh://alice:EXPORT-RAW-JUMP@jump.example:2222",
        "password": "EXPORT-RAW-FIELD-PASSWORD",
        "ssh": {"private_key": "-----BEGIN OPENSSH PRIVATE KEY-----\nEXPORT-RAW-KEY-BODY\n-----END OPENSSH PRIVATE KEY-----"}
    })
    .to_string();
    let raw_audit = Export.audit_json(&raw_export);
    assert!(raw_audit.leaked());
    let cleaned = sanitize_export_json(&raw_export);
    let cleaned_value: Value = serde_json::from_str(&cleaned).unwrap();
    assert!(cleaned_value.get("password").is_none());
    assert!(cleaned_value["ssh"].get("private_key").is_none());
    assert!(cleaned_value["notes"].as_str().unwrap().contains(REDACTED));
    assert!(cleaned_value["proxy_jump"]
        .as_str()
        .unwrap()
        .contains(REDACTED_CONNECTION_STRING));
    assert_no_secret(
        &cleaned,
        &[
            "EXPORT-RAW-PASSWORD",
            "EXPORT-RAW-BEARER",
            "EXPORT-RAW-JUMP",
            "EXPORT-RAW-FIELD-PASSWORD",
            "EXPORT-RAW-KEY-BODY",
        ],
    );
    assert_eq!(sanitize_export_json(&cleaned), cleaned);
}

// ---------------------------------------------------------------------------
// Structured errors and presentations
// ---------------------------------------------------------------------------

#[test]
fn structured_errors_are_sanitized_in_construction_serialization_and_presentation() {
    let raw_detail = format!(
        "Authorization: Bearer ERR-BEARER-SECRET\npostgres://alice:ERR-DSN-SECRET@db.example:5432/prod?token=ERR-TOKEN-SECRET\npassword=ERR-PASSWORD-SECRET\nsshpass -p ERR-SSHPASS-SECRET ssh deploy@example.com\n-----BEGIN OPENSSH PRIVATE KEY-----\nERR-PRIVATE-KEY-BODY\n-----END OPENSSH PRIVATE KEY-----"
    );
    let mut error = AppError::new(ErrorCategory::ServerFailure, raw_detail)
        .with_operation_id("token=ERR-OPERATION-SECRET");
    error.set_detail_expanded(true);
    let secrets = [
        "ERR-BEARER-SECRET",
        "ERR-DSN-SECRET",
        "ERR-TOKEN-SECRET",
        "ERR-PASSWORD-SECRET",
        "ERR-SSHPASS-SECRET",
        "ERR-PRIVATE-KEY-BODY",
        "ERR-OPERATION-SECRET",
    ];

    assert_eq!(error.title(), ErrorCategory::ServerFailure.title());
    assert_eq!(error.summary(), ErrorCategory::ServerFailure.summary());
    assert_eq!(error.next_step(), ErrorCategory::ServerFailure.next_step());
    assert_eq!(error.category(), ErrorCategory::ServerFailure);
    assert_no_secret(error.technical_detail(), &secrets);
    assert_no_secret(error.operation_id().unwrap(), &secrets);
    assert!(error.technical_detail().contains(REDACTED_PRIVATE_KEY));

    let error_json = serde_json::to_string(&error).unwrap();
    let error_json_pretty = serde_json::to_string_pretty(&error).unwrap();
    let debug_text = format!("{error:?}");
    let display_text = error.to_string();
    let collapsed = error.presentation_with_detail(false);
    let expanded: ErrorPresentation = error.presentation_with_detail(true);
    let expanded_json = serde_json::to_string(&expanded).unwrap();
    let collapsed_json = serde_json::to_string(&collapsed).unwrap();
    for text in [
        &error_json,
        &error_json_pretty,
        &debug_text,
        &display_text,
        &expanded_json,
        &collapsed_json,
    ] {
        assert_no_secret(text, &secrets);
    }
    assert!(collapsed.technical_detail.is_none());
    assert!(expanded.technical_detail.is_some());
    assert_no_secret(expanded.technical_detail.as_deref().unwrap(), &secrets);

    // A hand-edited/older error document cannot reintroduce secrets or replace
    // canonical guidance.
    let forged = json!({
        "category": "authentication_failed",
        "title": "password=ERR-FORGED-TITLE",
        "summary": "Bearer ERR-FORGED-SUMMARY",
        "next_step": "token=ERR-FORGED-NEXT",
        "technical_detail": "sshpass -p ERR-FORGED-DETAIL ssh user@example.com",
        "detail_expanded": true,
        "operation_id": "Authorization: Bearer ERR-FORGED-OP"
    });
    let forged_text = forged.to_string();
    assert!(Error.audit_json(&forged_text).leaked());
    let decoded: AppError = serde_json::from_value(forged).unwrap();
    assert_eq!(
        decoded.summary(),
        ErrorCategory::AuthenticationFailed.summary()
    );
    assert_eq!(
        decoded.next_step(),
        ErrorCategory::AuthenticationFailed.next_step()
    );
    assert_eq!(decoded.title(), ErrorCategory::AuthenticationFailed.title());
    let decoded_json = serde_json::to_string(&decoded).unwrap();
    let decoded_presentation = serde_json::to_string(&decoded.presentation()).unwrap();
    assert_no_secret(
        &decoded_json,
        &[
            "ERR-FORGED-TITLE",
            "ERR-FORGED-SUMMARY",
            "ERR-FORGED-NEXT",
            "ERR-FORGED-DETAIL",
            "ERR-FORGED-OP",
        ],
    );
    assert_no_secret(
        &decoded_presentation,
        &[
            "ERR-FORGED-TITLE",
            "ERR-FORGED-SUMMARY",
            "ERR-FORGED-NEXT",
            "ERR-FORGED-DETAIL",
            "ERR-FORGED-OP",
        ],
    );

    // The shared surface wrappers leave an already-safe error payload
    // semantically unchanged (JSON object key order is canonicalized by Value).
    let canonical_json = sanitize_error_json(&decoded_json);
    let canonical_value: Value = serde_json::from_str(&canonical_json).unwrap();
    let decoded_value: Value = serde_json::from_str(&decoded_json).unwrap();
    assert_eq!(canonical_value, decoded_value);
    assert_no_secret(
        &canonical_json,
        &[
            "ERR-FORGED-TITLE",
            "ERR-FORGED-SUMMARY",
            "ERR-FORGED-NEXT",
            "ERR-FORGED-DETAIL",
            "ERR-FORGED-OP",
        ],
    );
    assert_eq!(sanitize_error_json(&canonical_json), canonical_json);
    assert_eq!(sanitize_error_text(&decoded_json), decoded_json);
}

// ---------------------------------------------------------------------------
// Log strings and structured log records
// ---------------------------------------------------------------------------

#[test]
fn log_lines_and_structured_logs_are_scan_clean() {
    let samples: [(&str, &[&str], SecretKind); 9] = [
        (
            "2026-12-27 INFO connect postgres://alice:LOG-DSN-SECRET@db.example:5432/prod?sslmode=require&token=LOG-TOKEN-SECRET",
            &["LOG-DSN-SECRET", "LOG-TOKEN-SECRET"],
            SecretKind::ConnectionString,
        ),
        (
            "WARN Authorization: Bearer LOG-BEARER-SECRET",
            &["LOG-BEARER-SECRET"],
            SecretKind::AuthorizationHeader,
        ),
        (
            "DEBUG password=LOG-PASSWORD-SECRET user=alice",
            &["LOG-PASSWORD-SECRET"],
            SecretKind::CredentialAssignment,
        ),
        (
            "-----BEGIN OPENSSH PRIVATE KEY-----\nLOG-PRIVATE-KEY-BODY\n-----END OPENSSH PRIVATE KEY-----",
            &["LOG-PRIVATE-KEY-BODY"],
            SecretKind::PrivateKey,
        ),
        (
            "sshpass -p LOG-SSHPASS-SECRET ssh deploy@example.com",
            &["LOG-SSHPASS-SECRET"],
            SecretKind::CredentialAssignment,
        ),
        (
            "PuTTY-User-Key-File-2: ssh-rsa\nEncryption: none\nPrivate-Lines: 1\nLOG-PUTTY-SECRET\nPrivate-MAC: aa\n\nafter",
            &["LOG-PUTTY-SECRET"],
            SecretKind::PrivateKey,
        ),
        (
            "leaked glpat-abcdefghij1234567890 in log",
            &["glpat-abcdefghij1234567890"],
            SecretKind::ApiToken,
        ),
        (
            "aws ASIAIOSFODNN7EXAMPLE npm_abcdefghijklmnopqrstuvwxyz hf_abcdefghijklmnopqrstuvwxyz",
            &[
                "ASIAIOSFODNN7EXAMPLE",
                "npm_abcdefghijklmnopqrstuvwxyz",
                "hf_abcdefghijklmnopqrstuvwxyz",
            ],
            SecretKind::ApiToken,
        ),
        (
            "Cookie: session=LOG-COOKIE-SECRET; theme=dark\nnext line",
            &["LOG-COOKIE-SECRET", "session=LOG-COOKIE-SECRET"],
            SecretKind::AuthorizationHeader,
        ),
    ];

    for (raw, secrets, expected_kind) in samples {
        let audit = Log.audit_text(raw);
        assert!(audit.leaked(), "expected a finding for {raw:?}");
        assert!(
            audit.findings.contains(&expected_kind),
            "missing {expected_kind:?} in {:?} for {raw:?}",
            audit.findings
        );
        let cleaned = sanitize_log_text(raw);
        assert_eq!(cleaned, audit.sanitized);
        assert_no_secret(&cleaned, secrets);
        assert_eq!(sanitize_log_text(&cleaned), cleaned);
        assert!(!audit.findings.contains(&SecretKind::PrivateKey) || cleaned.contains("REDACTED"));
        assert_idempotent_text(Log, &cleaned);
        assert!(Log.audit_text(&cleaned).is_clean());
    }

    for clean in [
        "2026-12-27 INFO connected to 192.0.2.10 on port 22",
        "GET /health 200 bytes=18",
        "WARN no password is configured; token count 3",
    ] {
        let audit = Log.audit_text(clean);
        assert!(
            audit.is_clean(),
            "false positive on {clean:?}: {:?}",
            audit.findings
        );
        assert_eq!(sanitize_log_text(clean), clean);
    }

    let raw_log = json!({
        "event": "connect",
        "host": "db.example",
        "authorization": "Bearer LOGJSON-BEARER",
        "password": "LOGJSON-PASSWORD",
        "cookie": "sid=LOGJSON-COOKIE",
        "note": "sshpass -p LOGJSON-SSHPASS ssh deploy@example.com",
        "ssh": {
            "private_key": "-----BEGIN OPENSSH PRIVATE KEY-----\nLOGJSON-KEY-BODY\n-----END OPENSSH PRIVATE KEY-----"
        }
    })
    .to_string();
    let audit = Log.audit_json(&raw_log);
    assert!(audit.leaked());
    let cleaned = sanitize_log_json(&raw_log);
    let parsed: Value = serde_json::from_str(&cleaned).unwrap();
    assert_eq!(parsed["event"], json!("connect"));
    assert_eq!(parsed["host"], json!("db.example"));
    assert_eq!(parsed["authorization"], json!(REDACTED));
    assert_eq!(parsed["password"], json!(REDACTED));
    assert_eq!(parsed["cookie"], json!(REDACTED));
    assert_eq!(parsed["ssh"]["private_key"], json!(REDACTED));
    assert!(parsed["note"].as_str().unwrap().contains(REDACTED));
    assert_no_secret(
        &cleaned,
        &[
            "LOGJSON-BEARER",
            "LOGJSON-PASSWORD",
            "LOGJSON-COOKIE",
            "LOGJSON-SSHPASS",
            "LOGJSON-KEY-BODY",
        ],
    );
    assert_eq!(sanitize_log_json(&cleaned), cleaned);
    assert_eq!(sanitize_log_text(&cleaned), cleaned);
}

// ---------------------------------------------------------------------------
// Crash / panic reports
// ---------------------------------------------------------------------------

#[test]
fn crash_and_panic_reports_are_sanitized_with_a_crash_safe_formatter() {
    let raw_crash = "thread 'main' panicked at src/app/real_ssh.rs:42:7\nAuthorization: Bearer CRASH-BEARER-SECRET\npostgres://alice:CRASH-DSN-SECRET@db.example:5432/prod\npassword=CRASH-PASSWORD-SECRET\n-----BEGIN OPENSSH PRIVATE KEY-----\nCRASH-KEY-BODY-SECRET\n-----END OPENSSH PRIVATE KEY-----";
    let audit = Crash.audit_text(raw_crash);
    assert!(audit.leaked());
    let cleaned_crash = sanitize_crash_text(raw_crash);
    assert_eq!(cleaned_crash, audit.sanitized);
    assert_no_secret(
        &cleaned_crash,
        &[
            "CRASH-BEARER-SECRET",
            "CRASH-DSN-SECRET",
            "CRASH-PASSWORD-SECRET",
            "CRASH-KEY-BODY-SECRET",
        ],
    );
    assert!(cleaned_crash.contains("thread 'main' panicked at"));
    assert_eq!(sanitize_crash_text(&cleaned_crash), cleaned_crash);

    // A real caught panic payload, plus location/backtrace text that also
    // carries secrets. The default test panic hook output is captured by
    // libtest; only the formatted report is passed through our helper.
    let payload = std::panic::catch_unwind(|| {
        panic!(
            "crash while connecting postgres://alice:CRASH-PANIC-DSN@db.example:5432/prod password=CRASH-PANIC-PASSWORD Authorization: Bearer CRASH-PANIC-BEARER"
        )
    })
    .expect_err("panic payload");
    let report = format_crash_report(
        payload.as_ref(),
        Some("src/app/real_ssh.rs:42:7"),
        Some(
            "0: std::panicking::begin_panic\n1: connect password=CRASH-BACKTRACE-PASSWORD sshpass -p CRASH-BACKTRACE-SSHPASS true",
        ),
        Some("0.1.0-test"),
    );
    assert!(report.starts_with("TermPier crash report (redacted)"));
    assert!(report.contains("0.1.0-test"));
    assert_no_secret(
        &report,
        &[
            "CRASH-PANIC-DSN",
            "CRASH-PANIC-PASSWORD",
            "CRASH-PANIC-BEARER",
            "CRASH-BACKTRACE-PASSWORD",
            "CRASH-BACKTRACE-SSHPASS",
        ],
    );
    assert_eq!(sanitize_crash_text(&report), report);
    assert!(Crash.audit_text(&report).is_clean());

    let sanitized_payload = sanitize_panic_payload(payload.as_ref());
    assert_no_secret(
        &sanitized_payload,
        &["CRASH-PANIC-DSN", "CRASH-PANIC-PASSWORD"],
    );
    assert!(panic_payload_message(payload.as_ref()).contains("crash while connecting"));

    // Both supported panic-payload string types.
    let literal_payload: Box<dyn Any + Send> =
        Box::new("literal panic password=CRASH-LITERAL-PASSWORD");
    let literal_report = format_crash_report(literal_payload.as_ref(), None, None, None);
    assert_no_secret(&literal_report, &["CRASH-LITERAL-PASSWORD"]);
    assert!(literal_report.contains("TermPier crash report"));

    // Non-string payloads are not debug-printed, so opaque values cannot leak.
    let opaque_payload: Box<dyn Any + Send> = Box::new(41u32);
    let opaque_report = format_crash_report(
        opaque_payload.as_ref(),
        Some("src/app/x.rs:1:1"),
        None,
        None,
    );
    assert!(opaque_report.contains("non-string panic payload"));
    assert!(!contains_secret_material(&opaque_report));

    let from_message = format_panic_report_from_message(
        "panic password=CRASH-MESSAGE-PASSWORD",
        Some("location token=CRASH-LOCATION-TOKEN"),
        Some("backtrace Authorization: Bearer CRASH-BT-BEARER"),
        Some("0.1.0"),
    );
    assert_no_secret(
        &from_message,
        &[
            "CRASH-MESSAGE-PASSWORD",
            "CRASH-LOCATION-TOKEN",
            "CRASH-BT-BEARER",
        ],
    );
    assert!(from_message.starts_with("TermPier crash report"));
}

// Keep an explicit check that the canonical JSON sanitizer still obeys the
// policy used by the audit module when called directly from an exit site.
#[test]
fn errors_json_policy_matches_surface_wrappers() {
    let raw = json!({
        "notes": "password=WRAP-NOTES-PASSWORD",
        "authorization": "Bearer WRAP-BEARER-SECRET",
        "token_count": 2
    })
    .to_string();
    let error_cleaned = sanitize_json_text(RedactionTarget::Error, &raw);
    let error_surface = Error.sanitize_json_text(&raw);
    assert_eq!(error_cleaned, error_surface);
    assert_no_secret(
        &error_cleaned,
        &["WRAP-NOTES-PASSWORD", "WRAP-BEARER-SECRET"],
    );
    let log_cleaned = sanitize_json_text(RedactionTarget::Log, &raw);
    assert_eq!(log_cleaned, Log.sanitize_json_text(&raw));
    assert_no_secret(&log_cleaned, &["WRAP-NOTES-PASSWORD", "WRAP-BEARER-SECRET"]);
}
