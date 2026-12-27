//! M1-08 focused model tests: error taxonomy, redaction/secret scanning,
//! dangerous confirmations, duplicate submission, cancel scope, focus restore,
//! no-fake-button validation, privacy defaults and credential fallback.

use serde_json::{json, Value};
use std::collections::HashSet;
use termpier::m1::errors::*;
use termpier::m1::ids::{ConnectionGeneration, OperationId};

fn generation(value: u64) -> ConnectionGeneration {
    ConnectionGeneration::new(value).expect("test connection generation must be non-zero")
}

fn bind(action: &str, target: &str, generation_value: u64, version: u64) -> ConfirmBinding {
    ConfirmBinding::new(action, target, generation(generation_value), version)
}

fn assert_redacted(raw: &str, secrets: &[&str], expected_kind: SecretKind) -> String {
    let scan = scan_for_secrets(raw);
    assert!(!scan.is_clean(), "expected a secret finding in {raw:?}");
    assert!(
        scan.findings().contains(&expected_kind),
        "missing {expected_kind:?} in {:?} for {raw:?}",
        scan.findings()
    );
    let clean = scan.sanitized_text().to_string();
    assert_ne!(clean, raw, "secret text should change when redacted");
    for secret in secrets {
        assert!(
            !clean.contains(secret),
            "secret {secret:?} leaked in sanitized output {clean:?}"
        );
    }
    assert!(
        !contains_secret_material(&clean),
        "sanitized output is still flagged as secret: {clean:?}"
    );
    assert_eq!(sanitize_text(&clean), clean, "sanitizer must be idempotent");
    assert_eq!(sanitize_text(raw), clean);
    clean
}

// ---------------------------------------------------------------------------
// Error taxonomy and serialization
// ---------------------------------------------------------------------------

#[test]
fn all_fourteen_categories_have_stable_unique_copy_and_actionable_next_steps() {
    let expected = [
        (ErrorCategory::ConfigError, "config_error", "配置错误"),
        (ErrorCategory::RouteFailure, "route_failure", "路由失败"),
        (
            ErrorCategory::HostIdentityChanged,
            "host_identity_changed",
            "主机身份变化",
        ),
        (
            ErrorCategory::AuthenticationFailed,
            "authentication_failed",
            "认证失败",
        ),
        (
            ErrorCategory::PermissionDenied,
            "permission_denied",
            "权限不足",
        ),
        (
            ErrorCategory::ChannelRejected,
            "channel_rejected",
            "通道拒绝",
        ),
        (ErrorCategory::PathNotFound, "path_not_found", "路径不存在"),
        (ErrorCategory::TargetConflict, "target_conflict", "目标冲突"),
        (ErrorCategory::Timeout, "timeout", "超时"),
        (ErrorCategory::UserCancelled, "user_cancelled", "用户取消"),
        (
            ErrorCategory::ConnectionInterrupted,
            "connection_interrupted",
            "连接中断",
        ),
        (ErrorCategory::ServerFailure, "server_failure", "服务端失败"),
        (
            ErrorCategory::UnsupportedCapability,
            "unsupported_capability",
            "能力不支持",
        ),
        (ErrorCategory::OutcomeUnknown, "outcome_unknown", "结果未知"),
    ];
    assert_eq!(ErrorCategory::ALL.len(), 14);
    assert_eq!(ErrorCategory::all(), &expected.map(|item| item.0)[..]);

    let mut codes = HashSet::new();
    let mut titles = HashSet::new();
    let mut summaries = HashSet::new();
    let mut next_steps = HashSet::new();
    let mut details = HashSet::new();
    for (index, (category, code, title)) in expected.into_iter().enumerate() {
        assert_eq!(ErrorCategory::ALL[index], category);
        let info = category.info();
        assert_eq!(info.code, code);
        assert_eq!(info.title, title);
        assert_eq!(category.code(), code);
        assert_eq!(category.title(), title);
        assert_eq!(category.summary(), info.summary);
        assert_eq!(category.next_step(), info.next_step);
        assert_eq!(category.default_detail(), info.default_detail);
        assert_eq!(ErrorCategory::from_code(code), Some(category));
        assert_eq!(ErrorCategory::from_code(&format!("{code}_unknown")), None);

        assert!(codes.insert(info.code), "duplicate code: {code}");
        assert!(titles.insert(info.title), "duplicate title: {title}");
        assert!(
            summaries.insert(info.summary),
            "summary must be stable per category: {}",
            info.summary
        );
        assert!(
            next_steps.insert(info.next_step),
            "next step must be specific per category: {}",
            info.next_step
        );
        assert!(
            details.insert(info.default_detail),
            "default detail must be specific per category: {}",
            info.default_detail
        );
        assert!(!info.summary.trim().is_empty());
        assert!(!info.next_step.trim().is_empty());
        assert!(!info.default_detail.trim().is_empty());
        assert!(info.summary.ends_with('。'));
        assert!(info.next_step.ends_with('。'));
        assert!(info.default_detail.ends_with('。'));
        assert!(info.next_step.contains("请") || info.next_step.contains("如需"));
        assert!(!info.summary.contains("未知错误"));
        assert_ne!(info.summary, info.next_step);
        assert_ne!(info.summary, info.default_detail);

        // The stable copy itself must be safe on every surface.
        for text in [
            info.title,
            info.summary,
            info.next_step,
            info.default_detail,
        ] {
            assert_eq!(
                sanitize_text(text),
                text,
                "error copy must stay clean: {text}"
            );
            assert!(!contains_secret_material(text));
        }

        // Serialization uses the stable machine code and round-trips.
        let encoded = serde_json::to_value(category).unwrap();
        assert_eq!(encoded, Value::String(code.to_string()));
        let decoded: ErrorCategory = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, category);
        assert_eq!(
            serde_json::to_string(&category).unwrap(),
            format!("\"{code}\"")
        );
    }
    assert_eq!(codes.len(), 14);
    assert_eq!(titles.len(), 14);
    assert_eq!(summaries.len(), 14);
    assert_eq!(next_steps.len(), 14);
    assert_eq!(details.len(), 14);
    assert!(serde_json::from_value::<ErrorCategory>(json!("not_a_category")).is_err());

    for category in ErrorCategory::ALL {
        let expected_uncertain = matches!(
            category,
            ErrorCategory::Timeout
                | ErrorCategory::ConnectionInterrupted
                | ErrorCategory::ServerFailure
                | ErrorCategory::OutcomeUnknown
        );
        assert_eq!(
            category.may_have_applied(),
            expected_uncertain,
            "uncertain-effect classification for {category:?}"
        );
    }
}

#[test]
fn error_serialization_roundtrips_and_presentation_keeps_detail_collapsed() {
    for category in ErrorCategory::ALL {
        let from_category: AppError = category.into();
        let report = AppError::new(category, "   ");
        assert_eq!(report, from_category);
        assert_eq!(report.category(), category);
        assert_eq!(report.title(), category.title());
        assert_eq!(report.summary(), category.summary());
        assert_eq!(report.next_step(), category.next_step());
        assert_eq!(report.technical_detail(), category.default_detail());
        assert!(!report.detail_expanded());
        assert_eq!(report.operation_id(), None);

        let encoded = serde_json::to_value(&report).unwrap();
        assert_eq!(
            encoded["category"],
            Value::String(category.code().to_string())
        );
        assert_eq!(
            encoded["title"],
            Value::String(category.title().to_string())
        );
        assert_eq!(
            encoded["summary"],
            Value::String(category.summary().to_string())
        );
        assert_eq!(
            encoded["next_step"],
            Value::String(category.next_step().to_string())
        );
        assert_eq!(
            encoded["technical_detail"],
            Value::String(category.default_detail().to_string())
        );
        assert_eq!(encoded["detail_expanded"], json!(false));
        assert!(encoded.get("operation_id").is_none());

        let decoded: AppError = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, report);

        let collapsed = report.presentation();
        assert_eq!(collapsed.category, category);
        assert_eq!(collapsed.summary, category.summary());
        assert_eq!(collapsed.next_step, category.next_step());
        assert!(collapsed.technical_detail.is_none());
        let collapsed_json = serde_json::to_value(&collapsed).unwrap();
        assert!(collapsed_json.get("technical_detail").is_none());

        let expanded = report.presentation_with_detail(true);
        assert_eq!(
            expanded.technical_detail.as_deref(),
            Some(category.default_detail())
        );
        let expanded_json = serde_json::to_value(&expanded).unwrap();
        assert_eq!(
            expanded_json["technical_detail"],
            Value::String(category.default_detail().to_string())
        );
        assert!(!contains_secret_material(&expanded_json.to_string()));
    }

    let raw_detail = "ssh postgres://alice:hunter2@db.internal:5432/prod failed | password=hunter2 | Authorization: Bearer topsecret";
    let mut report = AppError::new(ErrorCategory::AuthenticationFailed, raw_detail)
        .with_operation_id("token=abc123");
    assert!(report.technical_detail().contains(REDACTED));
    assert!(!report.technical_detail().contains("hunter2"));
    assert!(!report.technical_detail().contains("topsecret"));
    assert!(!report.technical_detail().contains("abc123"));
    assert_eq!(report.operation_id(), Some("token=[REDACTED]"));
    report.set_detail_expanded(true);
    assert!(report.detail_expanded());

    let serialized = serde_json::to_string(&report).unwrap();
    assert!(!serialized.contains("hunter2"));
    assert!(!serialized.contains("topsecret"));
    assert!(!contains_secret_material(&serialized));
    let roundtrip: AppError = serde_json::from_str(&serialized).unwrap();
    assert_eq!(roundtrip, report);
    assert!(roundtrip.detail_expanded());
    let shown = roundtrip.presentation();
    assert_eq!(
        shown.technical_detail.as_deref(),
        Some(roundtrip.technical_detail())
    );

    let text = report.to_string();
    assert!(text.contains(ErrorCategory::AuthenticationFailed.summary()));
    assert!(text.contains(ErrorCategory::AuthenticationFailed.next_step()));
    assert!(!text.contains("hunter2"));
    assert!(!contains_secret_material(&text));

    fn assert_std_error<T: std::error::Error + Send + Sync + 'static>() {}
    assert_std_error::<AppError>();
    assert_std_error::<ConfirmationError>();
    assert_std_error::<OperationError>();
}

#[test]
fn error_details_and_operation_ids_are_redacted_on_construction_and_deserialization() {
    let pem =
        "-----BEGIN OPENSSH PRIVATE KEY-----\nAAAASECRETKEYBODY\n-----END OPENSSH PRIVATE KEY-----";
    let raw_detail =
        format!("login failed\n{pem}\npostgres://svc:s3cr3t@db.internal:5432/app password=hunter2");
    let error = AppError::new(ErrorCategory::ServerFailure, raw_detail)
        .with_operation_id("password=opsecret");
    assert!(!error.technical_detail().contains("AAAASECRETKEYBODY"));
    assert!(!error.technical_detail().contains("s3cr3t"));
    assert!(!error.technical_detail().contains("hunter2"));
    assert!(!error.technical_detail().contains("opsecret"));
    assert!(error.technical_detail().contains(REDACTED_PRIVATE_KEY));
    assert_eq!(error.operation_id(), Some("password=[REDACTED]"));
    let json = serde_json::to_string(&error).unwrap();
    assert!(!json.contains("AAAASECRETKEYBODY"));
    assert!(!json.contains("s3cr3t"));
    assert!(!json.contains("hunter2"));
    assert!(!json.contains("opsecret"));
    assert!(!contains_secret_material(&json));

    // A hand-edited or older payload must not be able to inject secrets or
    // replace the canonical summary/next step.
    let forged = json!({
        "category": "authentication_failed",
        "title": "伪造标题",
        "summary": "hunter2 是密码",
        "next_step": "直接把 token=abc123 发给我",
        "technical_detail": "postgres://alice:hunter2@db.internal/app password=hunter2",
        "detail_expanded": false,
        "operation_id": "token=abc123"
    });
    let decoded: AppError = serde_json::from_value(forged).unwrap();
    assert_eq!(decoded.category(), ErrorCategory::AuthenticationFailed);
    assert_eq!(decoded.title(), ErrorCategory::AuthenticationFailed.title());
    assert_eq!(
        decoded.summary(),
        ErrorCategory::AuthenticationFailed.summary()
    );
    assert_eq!(
        decoded.next_step(),
        ErrorCategory::AuthenticationFailed.next_step()
    );
    assert!(!decoded.detail_expanded());
    assert!(!decoded.technical_detail().contains("hunter2"));
    assert_eq!(decoded.operation_id(), Some("token=[REDACTED]"));
    let rendered = serde_json::to_string(&decoded).unwrap();
    assert!(!rendered.contains("hunter2"));
    assert!(!rendered.contains("abc123"));
    assert!(!rendered.contains("伪造标题"));
    assert!(!contains_secret_material(&rendered));
    assert!(decoded.presentation().technical_detail.is_none());
    let expanded = decoded.presentation_with_detail(true);
    assert_eq!(
        expanded.technical_detail.as_deref(),
        Some(decoded.technical_detail())
    );
    assert!(!contains_secret_material(
        &expanded.technical_detail.unwrap()
    ));

    // An expanded payload stays safe after deserialization too.
    let mut expanded_raw = serde_json::to_value(&decoded).unwrap();
    expanded_raw["detail_expanded"] = json!(true);
    expanded_raw["technical_detail"] = json!("password=hunter2");
    let expanded_decoded: AppError = serde_json::from_value(expanded_raw).unwrap();
    assert!(expanded_decoded.detail_expanded());
    assert!(!expanded_decoded.technical_detail().contains("hunter2"));
    let shown = expanded_decoded.presentation();
    assert_eq!(
        shown.technical_detail.as_deref(),
        Some(expanded_decoded.technical_detail())
    );
}

// ---------------------------------------------------------------------------
// Redaction and secret scanning
// ---------------------------------------------------------------------------

#[test]
fn text_redaction_scrubs_password_connection_strings_assignments_headers_and_keys() {
    let pem_raw = "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAA\nAAAASECRETKEYBODY\n-----END OPENSSH PRIVATE KEY-----";
    let pem_clean = assert_redacted(
        pem_raw,
        &["SECRETKEYBODY", "BEGIN OPENSSH PRIVATE KEY"],
        SecretKind::PrivateKey,
    );
    assert_eq!(pem_clean, REDACTED_PRIVATE_KEY);

    let uri_raw = "proxy connect postgresql://alice:s3cr3t@db.example:5432/prod?sslmode=require&token=tok_12345 failed";
    let uri_clean = assert_redacted(
        uri_raw,
        &["alice", "s3cr3t", "db.example", "tok_12345"],
        SecretKind::ConnectionString,
    );
    assert!(uri_clean.contains(REDACTED_CONNECTION_STRING));
    assert!(uri_clean.ends_with(" failed"));

    let bare_userinfo_raw = "ssh root:p@ssw0rd@host -p 22";
    let bare_userinfo_clean = assert_redacted(
        bare_userinfo_raw,
        &["root", "ssw0rd", "p@ssw0rd", "host"],
        SecretKind::ConnectionString,
    );
    assert_eq!(
        bare_userinfo_clean,
        format!("ssh {REDACTED_CONNECTION_STRING} -p 22")
    );

    let dsn_raw = "connect Server=db.internal;User Id=sa;Password=hunter2;Encrypt=yes";
    let dsn_clean = assert_redacted(dsn_raw, &["hunter2"], SecretKind::CredentialAssignment);
    assert!(dsn_clean.contains("Password=[REDACTED];Encrypt=yes"));
    assert!(dsn_clean.contains("Server=db.internal"));

    let json_raw = r#"{"username":"alice","password":"p a s s","nested":{"api_key":"abc12345"}}"#;
    let json_clean = assert_redacted(
        json_raw,
        &["p a s s", "abc12345"],
        SecretKind::CredentialAssignment,
    );
    let parsed: Value = serde_json::from_str(&json_clean).expect("redacted JSON stays valid");
    assert_eq!(parsed["username"], json!("alice"));
    assert_eq!(parsed["password"], json!(REDACTED));
    assert_eq!(parsed["nested"]["api_key"], json!(REDACTED));

    let header_raw = "GET / HTTP/1.1\r\nAuthorization: Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.signaturepart\r\nHost: example";
    let header_clean = assert_redacted(
        header_raw,
        &["eyJhbGciOi", "signaturepart", "Bearer"],
        SecretKind::AuthorizationHeader,
    );
    assert!(header_clean.contains("Authorization: [REDACTED]\r\nHost: example"));

    let cookie_raw = "Cookie: session=abc123; theme=dark\nnext line ok";
    let cookie_clean = assert_redacted(
        cookie_raw,
        &["session=abc123", "abc123"],
        SecretKind::AuthorizationHeader,
    );
    assert!(cookie_clean.contains("Cookie: [REDACTED]\nnext line ok"));

    let chinese_raw = "连接日志：密码：hunter2，口令=xiakou，令牌: tok999";
    let chinese_clean = assert_redacted(
        chinese_raw,
        &["hunter2", "xiakou", "tok999"],
        SecretKind::CredentialAssignment,
    );
    assert!(chinese_clean.contains("密码：[REDACTED]"));
    assert!(chinese_clean.contains("口令=[REDACTED]"));
    assert!(chinese_clean.contains("令牌: [REDACTED]"));

    let flag_raw = "--password hunter2 --token=tok123 --passphrase 'key pass'";
    let flag_clean = assert_redacted(
        flag_raw,
        &["hunter2", "tok123", "key pass"],
        SecretKind::CredentialAssignment,
    );
    assert_eq!(
        flag_clean,
        "--password [REDACTED] --token=[REDACTED] --passphrase '[REDACTED]'"
    );

    let env_raw = "GITHUB_TOKEN=ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let env_clean = assert_redacted(
        env_raw,
        &["ghp_", "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"],
        SecretKind::CredentialAssignment,
    );
    assert_eq!(env_clean, "GITHUB_TOKEN=[REDACTED]");

    let standalone_ghp = "leaked token ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789 in log";
    let standalone_clean = assert_redacted(
        standalone_ghp,
        &["ghp_", "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"],
        SecretKind::ApiToken,
    );
    assert_eq!(standalone_clean, "leaked token [REDACTED] in log");

    let standalone_bearer = "log entry: Bearer abcdefghijklmnopqrstuvwxyz0123456789 done";
    let bearer_clean = assert_redacted(
        standalone_bearer,
        &["abcdefghijklmnopqrstuvwxyz0123456789"],
        SecretKind::BearerToken,
    );
    assert_eq!(bearer_clean, "log entry: Bearer [REDACTED] done");

    let jwt_raw = "session eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.abcdefghijklmnop end";
    let jwt_clean = assert_redacted(
        jwt_raw,
        &["eyJhbGciOi", "abcdefghijklmnop"],
        SecretKind::ApiToken,
    );
    assert_eq!(jwt_clean, "session [REDACTED] end");

    let aws_raw = "access key AKIAIOSFODNN7EXAMPLE used";
    let aws_clean = assert_redacted(aws_raw, &["AKIAIOSFODNN7EXAMPLE"], SecretKind::ApiToken);
    assert_eq!(aws_clean, "access key [REDACTED] used");
}

#[test]
fn ordinary_text_without_secret_shapes_stays_unchanged() {
    let samples = [
        "ordinary log line: user alice@example.com opened /home/alice/file",
        "ssh deploy@example.com completed",
        "no password is set; tokens rotated; authorization required",
        "GET /health HTTP/1.1",
        "2026-12-27T12:00:00Z info saved 3 items",
        "-----BEGIN PUBLIC KEY-----\nNOT-A-SECRET-PUBLIC\n-----END PUBLIC KEY-----",
        "prefix password=[REDACTED] suffix",
        "token: [REDACTED]\nAuthorization: [REDACTED]",
        "连接日志：已成功保存 3 项，密码策略未变。",
    ];
    for sample in samples {
        assert_eq!(
            sanitize_text(sample),
            sample,
            "false positive on {sample:?}"
        );
        assert!(
            !contains_secret_material(sample),
            "false positive on {sample:?}"
        );
        let scan = scan_for_secrets(sample);
        assert!(
            scan.is_clean(),
            "false positive on {sample:?}: {:?}",
            scan.findings()
        );
        assert_eq!(scan.sanitized_text(), sample);
    }
}

#[test]
fn json_redaction_removes_fields_for_config_and_export_and_masks_them_for_errors_and_logs() {
    let original = json!({
        "host": "db.example",
        "port": 5432,
        "user": "alice",
        "password": "hunter2",
        "passphrase": "key-pass-42",
        "private_key": "-----BEGIN OPENSSH PRIVATE KEY-----\nAAAASECRETKEYBODY\n-----END OPENSSH PRIVATE KEY-----",
        "ssh": {
            "passphrase": "nested-pass-99",
            "api_key": "abc12345",
            "auth_token": "tok_777"
        },
        "headers": {
            "Authorization": "Bearer topsecret",
            "Cookie": "session=supercookie"
        },
        "dsn": "postgresql://alice:hunter2@db.example:5432/prod?sslmode=require&token=tok_12345",
        "note": "password=hunter2 token=tok_12345",
        "token_count": 3,
        "timeout_seconds": 30,
        "supported": true,
        "tags": ["alpha", "password=hunter2", {"secret": "array-secret"}],
        "empty": null
    });
    let original_text = serde_json::to_string(&original).unwrap();
    assert!(original_text.contains("hunter2"));
    assert!(original_text.contains("nested-pass-99"));

    for target in [RedactionTarget::Config, RedactionTarget::Export] {
        assert!(target.removes_fields());
        let sanitized = sanitize_json_value(target, &original);
        let text = serde_json::to_string(&sanitized).unwrap();
        for secret in [
            "hunter2",
            "key-pass-42",
            "nested-pass-99",
            "abc12345",
            "tok_777",
            "topsecret",
            "supercookie",
            "tok_12345",
            "AAAASECRETKEYBODY",
            "array-secret",
        ] {
            assert!(
                !text.contains(secret),
                "{target:?} leaked {secret:?}: {text}"
            );
        }
        assert!(
            !contains_secret_material(&text),
            "{target:?} output flagged: {text}"
        );
        assert_eq!(sanitized["host"], json!("db.example"));
        assert_eq!(sanitized["port"], json!(5432));
        assert_eq!(sanitized["user"], json!("alice"));
        assert_eq!(sanitized["token_count"], json!(3));
        assert_eq!(sanitized["timeout_seconds"], json!(30));
        assert_eq!(sanitized["supported"], json!(true));
        assert_eq!(sanitized["empty"], Value::Null);
        assert!(sanitized.get("password").is_none());
        assert!(sanitized.get("passphrase").is_none());
        assert!(sanitized.get("private_key").is_none());
        assert!(sanitized["ssh"].get("passphrase").is_none());
        assert!(sanitized["ssh"].get("api_key").is_none());
        assert!(sanitized["ssh"].get("auth_token").is_none());
        assert!(sanitized["headers"].get("Authorization").is_none());
        assert!(sanitized["headers"].get("Cookie").is_none());
        assert_eq!(sanitized["tags"][0], json!("alpha"));
        assert_eq!(sanitized["tags"][1], json!("password=[REDACTED]"));
        assert!(sanitized["tags"][2].get("secret").is_none());
        assert_eq!(
            sanitized["dsn"],
            json!(format!(
                "{REDACTED_CONNECTION_STRING}/prod?sslmode=require&token=[REDACTED]"
            ))
        );
        assert_eq!(
            sanitized["note"],
            json!("password=[REDACTED] token=[REDACTED]")
        );

        let json_text = sanitize_json_text(target, &original_text);
        let reparsed: Value = serde_json::from_str(&json_text).unwrap();
        assert_eq!(reparsed, sanitized);
        assert_eq!(
            sanitize_json_text(target, &json_text),
            json_text,
            "JSON redaction should be idempotent for {target:?}"
        );
    }

    for target in [RedactionTarget::Error, RedactionTarget::Log] {
        assert!(!target.removes_fields());
        let sanitized = sanitize_json_value(target, &original);
        let text = serde_json::to_string(&sanitized).unwrap();
        for secret in [
            "hunter2",
            "key-pass-42",
            "nested-pass-99",
            "abc12345",
            "tok_777",
            "topsecret",
            "supercookie",
            "tok_12345",
            "AAAASECRETKEYBODY",
            "array-secret",
        ] {
            assert!(
                !text.contains(secret),
                "{target:?} leaked {secret:?}: {text}"
            );
        }
        assert!(
            !contains_secret_material(&text),
            "{target:?} output flagged: {text}"
        );
        assert_eq!(sanitized["password"], json!(REDACTED));
        assert_eq!(sanitized["passphrase"], json!(REDACTED));
        assert_eq!(sanitized["private_key"], json!(REDACTED));
        assert_eq!(sanitized["ssh"]["passphrase"], json!(REDACTED));
        assert_eq!(sanitized["ssh"]["api_key"], json!(REDACTED));
        assert_eq!(sanitized["ssh"]["auth_token"], json!(REDACTED));
        assert_eq!(sanitized["headers"]["Authorization"], json!(REDACTED));
        assert_eq!(sanitized["headers"]["Cookie"], json!(REDACTED));
        assert_eq!(sanitized["tags"][2]["secret"], json!(REDACTED));
        assert_eq!(sanitized["token_count"], json!(3));
        assert_eq!(
            sanitized["note"],
            json!("password=[REDACTED] token=[REDACTED]")
        );
        assert!(contains_secret_material(&original_text));
        assert_eq!(sanitize_json_value(target, &sanitized), sanitized);

        let json_text = sanitize_json_text(target, &original_text);
        let reparsed: Value = serde_json::from_str(&json_text).unwrap();
        assert_eq!(reparsed, sanitized);
        assert!(!contains_secret_material(&json_text));
    }

    // The input is never mutated.
    assert_eq!(original["password"], json!("hunter2"));
    assert!(original["dsn"].as_str().unwrap().contains("hunter2"));
    assert!(!contains_secret_material(&original["host"].to_string()));

    // Invalid JSON still falls back to text redaction.
    for target in [
        RedactionTarget::Config,
        RedactionTarget::Export,
        RedactionTarget::Error,
        RedactionTarget::Log,
    ] {
        let broken = "{not valid json password=hunter2 token=tok_12345";
        let clean = sanitize_json_text(target, broken);
        assert!(!clean.contains("hunter2"));
        assert!(!clean.contains("tok_12345"));
        assert!(!contains_secret_material(&clean));
        let plain = sanitize_for(target, "postgresql://alice:hunter2@db.example/prod");
        assert!(!plain.contains("hunter2"));
        assert!(!contains_secret_material(&plain));
    }
    assert_eq!(sanitize_json_text(RedactionTarget::Config, "[]"), "[]");
}

// ---------------------------------------------------------------------------
// Confirmation tokens
// ---------------------------------------------------------------------------

#[test]
fn confirm_token_binds_action_target_generation_and_version_and_invalidates_permanently() {
    let original = bind("workspace.delete", "workspace-a", 1, 7);
    let variants = [
        (
            ConfirmField::Action,
            bind("workspace.close", "workspace-a", 1, 7),
        ),
        (
            ConfirmField::Target,
            bind("workspace.delete", "workspace-b", 1, 7),
        ),
        (
            ConfirmField::Generation,
            bind("workspace.delete", "workspace-a", 2, 7),
        ),
        (
            ConfirmField::Version,
            bind("workspace.delete", "workspace-a", 1, 8),
        ),
    ];
    for (field, changed) in variants {
        let mut gate = ConfirmationGate::new();
        let token = gate.open("workspace.delete", "workspace-a", generation(1), 7);
        assert_eq!(token.binding(), &original);
        assert!(gate.is_open(&token));
        assert_eq!(gate.active_count(), 1);
        assert_eq!(gate.validate(&token, &original), Ok(()));
        assert!(
            gate.is_open(&token),
            "validate without change must not consume"
        );

        // Consuming against a changed binding detects the change, revokes the
        // token permanently and never produces a receipt.
        assert_eq!(
            gate.consume(&token, &changed),
            Err(ConfirmationError::BindingChanged(field))
        );
        assert!(!gate.is_open(&token));
        assert_eq!(gate.active_count(), 0);
        assert_eq!(
            gate.consume(&token, &changed),
            Err(ConfirmationError::Invalidated(field))
        );
        assert_eq!(
            gate.validate(&token, &original),
            Err(ConfirmationError::Invalidated(field)),
            "reverting the value must not revive a revoked confirmation"
        );
        assert_eq!(
            gate.consume(&token, &original),
            Err(ConfirmationError::Invalidated(field))
        );
        assert!(!gate.cancel(&token));

        // A validate-only check also detects a change and revokes permanently.
        let mut second_gate = ConfirmationGate::new();
        let second = second_gate.open("workspace.delete", "workspace-a", generation(1), 7);
        assert_eq!(
            second_gate.validate(&second, &changed),
            Err(ConfirmationError::BindingChanged(field))
        );
        assert_eq!(second_gate.active_count(), 0);
        assert_eq!(
            second_gate.validate(&second, &original),
            Err(ConfirmationError::Invalidated(field))
        );
        assert_eq!(
            second_gate.validate(&second, &changed),
            Err(ConfirmationError::Invalidated(field))
        );
    }
}

#[test]
fn confirmation_is_one_shot_cancellable_and_scoped_to_its_gate() {
    let current = bind("file.delete", "/srv/a.txt", 3, 12);
    let mut gate = ConfirmationGate::new();
    let token = gate.open("file.delete", "/srv/a.txt", generation(3), 12);
    let other = gate.open("file.delete", "/srv/b.txt", generation(3), 12);
    assert_eq!(gate.active_count(), 2);
    assert_ne!(token.id(), other.id());

    let receipt = gate.consume(&token, &current).expect("valid confirmation");
    assert_eq!(receipt.token_id(), token.id());
    assert_eq!(receipt.binding(), &current);
    assert!(!gate.is_open(&token));
    assert!(
        gate.is_open(&other),
        "consuming one token must not affect another"
    );
    assert_eq!(
        gate.validate(&token, &current),
        Err(ConfirmationError::AlreadyUsed)
    );
    assert_eq!(
        gate.consume(&token, &current),
        Err(ConfirmationError::AlreadyUsed)
    );
    assert!(
        !gate.cancel(&token),
        "a consumed token cannot be cancelled into reuse"
    );

    // Cancel affects exactly the addressed token and produces no receipt.
    assert!(gate.cancel(&other));
    assert!(!gate.cancel(&other));
    assert!(!gate.is_open(&other));
    assert_eq!(gate.active_count(), 0);
    assert_eq!(
        gate.validate(&other, &current),
        Err(ConfirmationError::Cancelled)
    );
    assert_eq!(
        gate.consume(&other, &current),
        Err(ConfirmationError::Cancelled)
    );

    // Tokens are scoped to the gate that issued them.
    let mut foreign_gate = ConfirmationGate::new();
    let foreign = foreign_gate.open("file.delete", "/srv/b.txt", generation(3), 12);
    assert_eq!(
        foreign_gate.validate(&token, &current),
        Err(ConfirmationError::UnknownToken)
    );
    let foreign_binding = bind("file.delete", "/srv/b.txt", 3, 12);
    assert!(foreign_gate.consume(&foreign, &foreign_binding).is_ok());
    assert_eq!(
        gate.validate(&foreign, &foreign_binding),
        Err(ConfirmationError::UnknownToken)
    );

    // A fresh confirmation may be opened after a previous one was consumed.
    let fresh = gate.open("file.delete", "/srv/a.txt", generation(3), 12);
    assert!(gate.is_open(&fresh));
    assert_ne!(fresh.id(), token.id());
    let second_receipt = gate.consume(&fresh, &current).expect("fresh confirmation");
    assert_eq!(second_receipt.binding(), &current);
    assert_eq!(gate.active_count(), 0);
}

// ---------------------------------------------------------------------------
// Duplicate submission and cancellation scope
// ---------------------------------------------------------------------------

#[test]
fn repeated_submissions_create_only_one_operation_and_save_once() {
    let current = bind("settings.save", "settings:draft", 2, 5);
    let mut gate = SubmissionGate::new();
    let mut saves = 0u32;

    let first_id = match gate.begin(&current) {
        SubmissionDecision::Started(id) => {
            saves += 1;
            id
        }
        other => panic!("first submission should start: {other:?}"),
    };
    assert_eq!(saves, 1);
    assert!(gate.is_running(&first_id));
    assert_eq!(
        gate.state(&first_id),
        Some(OperationState::Running {
            past_cancel_boundary: false
        })
    );
    assert_eq!(gate.operation_id_for(&current), Some(&first_id));

    // Repeated clicks while in flight do not create operations.
    for _ in 0..8 {
        match gate.begin(&current) {
            SubmissionDecision::AlreadyInFlight(id) => assert_eq!(id, first_id),
            other => panic!("duplicate in-flight submission must not start: {other:?}"),
        }
    }
    assert_eq!(saves, 1);

    assert_eq!(gate.settle_success(&first_id), Ok(()));
    assert_eq!(
        gate.settle_success(&first_id),
        Err(OperationError::AlreadyFinished)
    );
    assert!(matches!(
        gate.settle_failure(&first_id, ErrorCategory::Timeout),
        Err(OperationError::AlreadyFinished)
    ));
    assert!(matches!(
        gate.cancel(&first_id),
        CancelOutcome::AlreadyFinished
    ));

    // Repeated clicks after success never save again.
    for _ in 0..8 {
        match gate.begin(&current) {
            SubmissionDecision::AlreadySucceeded(id) => assert_eq!(id, first_id),
            other => panic!("successful submission must not repeat: {other:?}"),
        }
    }
    assert_eq!(saves, 1);
    assert_eq!(gate.state(&first_id), Some(OperationState::Succeeded));
    assert_eq!(gate.state_for(&current), Some(OperationState::Succeeded));

    // A new version is a new logical submission and gets a new operation id.
    let next_version = bind("settings.save", "settings:draft", 2, 6);
    let second_id = match gate.begin(&next_version) {
        SubmissionDecision::Started(id) => {
            assert_ne!(id, first_id);
            saves += 1;
            id
        }
        other => panic!("new version should start a new operation: {other:?}"),
    };
    assert_eq!(saves, 2);
    assert_eq!(gate.settle_success(&second_id), Ok(()));
    assert_eq!(gate.operation_id_for(&next_version), Some(&second_id));
    assert_eq!(gate.state_for(&current), Some(OperationState::Succeeded));

    // A different action on the same target is independent.
    let other_action = bind("settings.reset", "settings:draft", 2, 6);
    let other_id = match gate.begin(&other_action) {
        SubmissionDecision::Started(id) => {
            assert_ne!(id, second_id);
            id
        }
        other => panic!("independent action should start: {other:?}"),
    };
    assert_eq!(gate.settle_success(&other_id), Ok(()));
    assert_eq!(gate.operation_id_for(&other_action), Some(&other_id));
}

#[test]
fn failures_with_unknown_effect_never_replay_and_definite_failures_need_explicit_new_submission() {
    for category in ErrorCategory::ALL {
        let key = bind("write.file", &format!("target-{}", category.code()), 1, 1);
        let mut gate = SubmissionGate::new();
        let first = match gate.begin(&key) {
            SubmissionDecision::Started(id) => id,
            other => panic!("first submission should start: {other:?}"),
        };
        assert_eq!(gate.settle_failure(&first, category), Ok(()));
        if category.may_have_applied() {
            assert_eq!(gate.state(&first), Some(OperationState::Unknown));
            for _ in 0..5 {
                match gate.begin(&key) {
                    SubmissionDecision::OutcomeUnknown(id) => assert_eq!(id, first),
                    other => panic!("unknown outcome must never auto replay: {other:?}"),
                }
            }
            assert_eq!(
                gate.settle_success(&first),
                Err(OperationError::AlreadyFinished)
            );
            assert_eq!(
                gate.resolve_unknown(&first, UnknownResolution::ConfirmedNotApplied),
                Ok(())
            );
            assert_eq!(
                gate.state(&first),
                Some(OperationState::Failed {
                    category: ErrorCategory::OutcomeUnknown
                })
            );
            let retry = match gate.begin(&key) {
                SubmissionDecision::Started(id) => {
                    assert_ne!(id, first, "reconciliation allows a new operation only");
                    id
                }
                other => panic!("explicit new submission after reconciliation: {other:?}"),
            };
            assert_eq!(gate.settle_success(&retry), Ok(()));
            assert_eq!(
                gate.resolve_unknown(&retry, UnknownResolution::ConfirmedNotApplied),
                Err(OperationError::NotAwaitingReconciliation)
            );
        } else {
            assert_eq!(
                gate.state(&first),
                Some(OperationState::Failed { category })
            );
            let retry = match gate.begin(&key) {
                SubmissionDecision::Started(id) => {
                    assert_ne!(id, first, "a retry is a new OperationId");
                    id
                }
                other => panic!("definite failure may be retried explicitly: {other:?}"),
            };
            assert_eq!(gate.settle_success(&retry), Ok(()));
            assert_eq!(
                gate.begin(&key),
                SubmissionDecision::AlreadySucceeded(retry)
            );
        }
    }

    // Explicit confirmation that a timed-out write took effect.
    let binding = bind("file.replace", "/srv/x", 2, 4);
    let mut gate = SubmissionGate::new();
    let id = match gate.begin(&binding) {
        SubmissionDecision::Started(id) => id,
        other => panic!("submission should start: {other:?}"),
    };
    assert_eq!(
        gate.resolve_unknown(&id, UnknownResolution::ConfirmedApplied),
        Err(OperationError::NotAwaitingReconciliation)
    );
    assert_eq!(gate.settle_failure(&id, ErrorCategory::Timeout), Ok(()));
    assert_eq!(gate.state(&id), Some(OperationState::Unknown));
    assert_eq!(
        gate.resolve_unknown(&id, UnknownResolution::ConfirmedApplied),
        Ok(())
    );
    assert_eq!(gate.state(&id), Some(OperationState::Succeeded));
    assert_eq!(
        gate.begin(&binding),
        SubmissionDecision::AlreadySucceeded(id)
    );

    let missing = OperationId::generate();
    assert_eq!(
        gate.settle_success(&missing),
        Err(OperationError::UnknownOperation)
    );
    assert_eq!(
        gate.settle_failure(&missing, ErrorCategory::Timeout),
        Err(OperationError::UnknownOperation)
    );
    assert_eq!(
        gate.mark_past_cancel_boundary(&missing),
        Err(OperationError::UnknownOperation)
    );
    assert_eq!(gate.cancel(&missing), CancelOutcome::UnknownOperation);
    assert_eq!(
        gate.resolve_unknown(&missing, UnknownResolution::ConfirmedApplied),
        Err(OperationError::UnknownOperation)
    );
}

#[test]
fn cancel_only_affects_the_addressed_operation_and_respects_the_irrevocable_boundary() {
    let mut gate = SubmissionGate::new();
    let a = bind("transfer.start", "/a", 1, 1);
    let b = bind("transfer.start", "/b", 1, 1);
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
        "cancelling A must not touch B"
    );
    assert!(gate.is_running(&id_b));

    // After a cancellation, a new explicit submission of the same binding is a
    // new OperationId; it must not revive or replace the cancelled one.
    let id_a2 = match gate.begin(&a) {
        SubmissionDecision::Started(id) => {
            assert_ne!(id, id_a);
            id
        }
        other => panic!("A should restart after cancel: {other:?}"),
    };
    assert_eq!(
        gate.begin(&b),
        SubmissionDecision::AlreadyInFlight(id_b.clone())
    );
    assert_eq!(gate.state(&id_a), Some(OperationState::Cancelled));
    assert_eq!(
        gate.state(&id_a2),
        Some(OperationState::Running {
            past_cancel_boundary: false
        })
    );

    // Cross the irrevocable boundary on C: cancel only reports AwaitingResult
    // and the operation keeps running until its real result arrives.
    let c = bind("transfer.start", "/c", 1, 1);
    let id_c = match gate.begin(&c) {
        SubmissionDecision::Started(id) => id,
        other => panic!("C should start: {other:?}"),
    };
    assert_eq!(gate.mark_past_cancel_boundary(&id_c), Ok(()));
    assert_eq!(gate.cancel(&id_c), CancelOutcome::AwaitingResult);
    assert_eq!(
        gate.state(&id_c),
        Some(OperationState::Running {
            past_cancel_boundary: true
        })
    );
    assert_eq!(
        gate.begin(&c),
        SubmissionDecision::AlreadyInFlight(id_c.clone())
    );
    assert_eq!(gate.settle_success(&id_c), Ok(()));
    assert_eq!(gate.cancel(&id_c), CancelOutcome::AlreadyFinished);

    // B is still running and can now be cancelled on its own; A2 and C are
    // unaffected by that cancellation.
    assert_eq!(gate.cancel(&id_b), CancelOutcome::Cancelled);
    assert_eq!(gate.state(&id_b), Some(OperationState::Cancelled));
    assert_eq!(
        gate.state(&id_a2),
        Some(OperationState::Running {
            past_cancel_boundary: false
        })
    );
    assert_eq!(gate.state(&id_c), Some(OperationState::Succeeded));
    assert_eq!(gate.settle_success(&id_a2), Ok(()));
    assert_eq!(gate.cancel(&id_a2), CancelOutcome::AlreadyFinished);
    assert_eq!(gate.cancel(&id_a), CancelOutcome::AlreadyFinished);
    assert_eq!(
        gate.mark_past_cancel_boundary(&id_a2),
        Err(OperationError::AlreadyFinished)
    );

    // OperationId validation is the shared M1 id layer.
    assert!(OperationId::new("").is_err());
    assert!(OperationId::new("   ").is_err());
    let manual = OperationId::new("op-manual-1").expect("non-empty id");
    assert_eq!(manual.as_str(), "op-manual-1");
    assert_eq!(gate.cancel(&manual), CancelOutcome::UnknownOperation);
}

// ---------------------------------------------------------------------------
// Dialog focus, dangerous default focus and fake buttons
// ---------------------------------------------------------------------------

#[test]
fn dangerous_buttons_are_never_default_focus_and_cancel_restores_focus_without_writing() {
    let dialog = DialogModel::new(
        "确认删除工作区",
        vec![
            ButtonModel::enabled("delete", "删除工作区", "workspace.delete").dangerous(),
            ButtonModel::enabled("cancel", "取消", "dialog.cancel"),
            ButtonModel::disabled("export", "导出日志", "导出功能尚未开放"),
            ButtonModel::enabled("hidden-fake", "隐藏按钮", "").hidden(),
        ],
    );
    assert_eq!(dialog.validate(), Ok(()));
    assert_eq!(
        dialog.initial_focus(),
        Some("cancel"),
        "the dangerous button is listed first but must not receive initial focus"
    );

    let mut focus = FocusModel::new("toolbar.delete");
    assert_eq!(focus.dialog_depth(), 0);
    assert_eq!(focus.open_dialog(&dialog), Ok(()));
    assert_eq!(focus.current(), "cancel");
    assert_eq!(focus.dialog_depth(), 1);

    // Esc/cancel produces no action and restores focus to the opener.
    let mut writes = 0u32;
    let outcome = dialog.cancel(&mut focus);
    assert_eq!(outcome, DialogOutcome::Cancelled);
    assert_eq!(writes, 0);
    assert_eq!(focus.current(), "toolbar.delete");
    assert_eq!(focus.dialog_depth(), 0);

    // A closed dialog cannot dispatch an action afterwards.
    assert_eq!(
        dialog.activate("delete", &mut focus),
        DialogOutcome::Unavailable
    );
    assert_eq!(writes, 0);

    // Disabled buttons give their explicit reason and keep the dialog open.
    assert_eq!(focus.open_dialog(&dialog), Ok(()));
    assert_eq!(focus.current(), "cancel");
    assert_eq!(
        dialog.activate("export", &mut focus),
        DialogOutcome::Blocked("导出功能尚未开放".to_string())
    );
    assert_eq!(writes, 0);
    assert_eq!(focus.current(), "cancel");
    assert_eq!(focus.dialog_depth(), 1);
    assert_eq!(
        dialog.activate("hidden-fake", &mut focus),
        DialogOutcome::Unavailable
    );
    assert_eq!(focus.dialog_depth(), 1);

    // Only an explicit activation of the dangerous button yields its action;
    // the caller is still responsible for executing it once (and for requiring
    // a fresh confirmation token beforehand).
    let activated = dialog.activate("delete", &mut focus);
    assert_eq!(
        activated,
        DialogOutcome::Action("workspace.delete".to_string())
    );
    assert_eq!(focus.current(), "toolbar.delete");
    assert_eq!(focus.dialog_depth(), 0);
    if let DialogOutcome::Action(action) = activated {
        if action == "workspace.delete" {
            writes += 1;
        }
    }
    assert_eq!(writes, 1);

    // The dialog closed on activation; a repeated activation cannot dispatch.
    assert_eq!(
        dialog.activate("delete", &mut focus),
        DialogOutcome::Unavailable
    );
    assert_eq!(writes, 1);
}

#[test]
fn dialog_validation_rejects_fake_buttons_and_dangerous_only_dialogs_never_focus_dangerous() {
    let mut focus = FocusModel::new("settings.edit");
    let fake = DialogModel::new(
        "不可用弹窗",
        vec![ButtonModel::enabled("noop", "看似可点", "   ")],
    );
    assert_eq!(fake.validate(), Err(vec![ButtonIssue::FakeButton(0)]));
    assert_eq!(fake.initial_focus(), None);
    assert_eq!(
        focus.open_dialog(&fake),
        Err(vec![ButtonIssue::FakeButton(0)])
    );
    assert_eq!(focus.current(), "settings.edit");
    assert_eq!(focus.dialog_depth(), 0);

    let no_reason = DialogModel::new(
        "不可用弹窗",
        vec![ButtonModel::disabled("off", "不可用", " \t")],
    );
    assert_eq!(
        no_reason.validate(),
        Err(vec![ButtonIssue::DisabledWithoutReason(0)])
    );

    let invalid = DialogModel::new(
        "坏弹窗",
        vec![
            ButtonModel::enabled("noop", "没有动作", ""),
            ButtonModel::disabled("off", "不可用", ""),
            ButtonModel {
                id: "missing-label".to_string(),
                label: " ".to_string(),
                action: Some("x".to_string()),
                enabled: true,
                disabled_reason: None,
                dangerous: false,
                visible: true,
            },
            ButtonModel::enabled("hidden-noop", "隐藏", "").hidden(),
        ],
    );
    assert_eq!(
        invalid.validate(),
        Err(vec![
            ButtonIssue::FakeButton(0),
            ButtonIssue::DisabledWithoutReason(1),
            ButtonIssue::MissingLabel(2),
        ])
    );
    let hidden_only = vec![ButtonModel::enabled("hidden-noop", "隐藏", "").hidden()];
    assert!(validate_visible_buttons(&hidden_only).is_empty());

    // A dialog whose only enabled button is dangerous has no safe button: the
    // modal container receives focus instead of the dangerous button.
    let dangerous_only = DialogModel::new(
        "确认删除",
        vec![
            ButtonModel::enabled("delete", "删除", "workspace.delete").dangerous(),
            ButtonModel::disabled("cancel", "取消", "后台正在保存，暂时不能取消"),
        ],
    );
    assert_eq!(dangerous_only.validate(), Ok(()));
    assert_eq!(dangerous_only.initial_focus(), None);
    let mut second_focus = FocusModel::new("sidebar.item");
    assert_eq!(second_focus.open_dialog(&dangerous_only), Ok(()));
    assert_eq!(second_focus.current(), "dialog:确认删除");
    assert_ne!(second_focus.current(), "delete");
    assert_eq!(
        dangerous_only.cancel(&mut second_focus),
        DialogOutcome::Cancelled
    );
    assert_eq!(second_focus.current(), "sidebar.item");
    assert_eq!(second_focus.dialog_depth(), 0);

    // Nested dialogs restore focus one level at a time.
    let mut nested = FocusModel::new("root.toolbar");
    let first = DialogModel::new(
        "第一层",
        vec![ButtonModel::enabled("first.ok", "确定", "first.action")],
    );
    let second = DialogModel::new(
        "第二层",
        vec![ButtonModel::enabled("second.ok", "确定", "second.action")],
    );
    assert_eq!(nested.open_dialog(&first), Ok(()));
    assert_eq!(nested.current(), "first.ok");
    assert_eq!(nested.open_dialog(&second), Ok(()));
    assert_eq!(nested.current(), "second.ok");
    assert_eq!(nested.dialog_depth(), 2);
    assert_eq!(
        second.activate("second.ok", &mut nested),
        DialogOutcome::Action("second.action".to_string())
    );
    assert_eq!(nested.current(), "first.ok");
    assert_eq!(nested.dialog_depth(), 1);
    assert_eq!(first.cancel(&mut nested), DialogOutcome::Cancelled);
    assert_eq!(nested.current(), "root.toolbar");
    assert_eq!(nested.dialog_depth(), 0);
    assert!(!nested.close_dialog());
    assert_eq!(nested.current(), "root.toolbar");
}

// ---------------------------------------------------------------------------
// Privacy defaults and credential fallback policy
// ---------------------------------------------------------------------------

#[test]
fn privacy_defaults_are_off_and_credentials_never_fall_back_to_plaintext() {
    let defaults = PrivacyDefaults::default();
    assert!(!defaults.telemetry_enabled);
    assert!(!defaults.login_required);
    assert!(!defaults.third_party_data_sharing);
    assert!(!DEFAULT_TELEMETRY_ENABLED);
    assert!(!DEFAULT_LOGIN_REQUIRED);
    assert!(!DEFAULT_THIRD_PARTY_DATA_SHARING);
    assert!(defaults.is_private_by_default());
    let mut opted_in = defaults;
    opted_in.telemetry_enabled = true;
    assert!(!opted_in.is_private_by_default());
    let defaults_roundtrip: PrivacyDefaults =
        serde_json::from_str(&serde_json::to_string(&defaults).unwrap()).unwrap();
    assert_eq!(defaults_roundtrip, defaults);

    let unavailable = credential_save_policy(false, false);
    assert!(!unavailable.persist_to_system_store);
    assert_eq!(unavailable.retention, CredentialRetention::ThisSessionOnly);
    assert!(unavailable.notice.contains("系统凭据库不可用"));
    assert!(unavailable.notice.contains("仅本次"));
    assert!(unavailable.notice.contains("不会保存"));

    // Even an explicit save request cannot force plaintext storage.
    let forced = credential_save_policy(false, true);
    assert_eq!(forced, unavailable);
    assert!(!forced.persist_to_system_store);

    let saved = credential_save_policy(true, true);
    assert!(saved.persist_to_system_store);
    assert_eq!(saved.retention, CredentialRetention::SystemCredentialStore);
    assert!(saved.notice.contains("系统凭据库"));
    assert!(!saved.notice.contains("明文"));

    let session = credential_save_policy(true, false);
    assert!(!session.persist_to_system_store);
    assert_eq!(session.retention, CredentialRetention::ThisSessionOnly);
    assert!(session.notice.contains("仅本次"));

    for policy in [&unavailable, &forced, &saved, &session] {
        assert_eq!(sanitize_text(&policy.notice), policy.notice);
        assert!(!contains_secret_material(&policy.notice));
        let roundtrip: CredentialSavePolicy =
            serde_json::from_str(&serde_json::to_string(policy).unwrap()).unwrap();
        assert_eq!(&roundtrip, policy);
    }
}

// ---------------------------------------------------------------------------
// Adversarial / idempotence checks
// ---------------------------------------------------------------------------

#[test]
fn sanitizer_is_idempotent_on_overlapping_and_malformed_secret_shapes() {
    let samples = [
        "password=secret password=secret2",
        "{\"password\":\"first\",\"nested\":{\"token\":\"second\"},\"note\":\"password=third\"}",
        "postgres://u:p@h/db?password=one&token=two",
        "Authorization: Basic dXNlcjpwYXNz\nlog line next",
        "-----BEGIN RSA PRIVATE KEY-----\nMIIESECRETDATA\n",
        "-----BEGIN PUBLIC KEY-----\nNOT-A-SECRET-PUBLIC\n-----END PUBLIC KEY-----",
        "password=\"unclosed secret then next line\npassword=another",
        "prefix password=[REDACTED] suffix",
        "token: [REDACTED]\nAuthorization: [REDACTED]",
        "a=1&password=p%40ss&x=2",
        "https://user@example.com/profile",
        "email alice@example.com and path C:\\Users\\alice\\file",
        "conn user:pass@host:22 and user:other@host:23",
        "ssh://deploy@example.com/repo",
        "{\"Authorization\":\"Bearer abcdefghijklmnopqrstuvwxyz0123456789\",\"Cookie\":\"a=b; c=d\"}",
    ];
    for raw in samples {
        let first = sanitize_text(raw);
        let second = sanitize_text(&first);
        assert_eq!(first, second, "sanitizer must be idempotent for {raw:?}");
        assert!(
            !contains_secret_material(&first),
            "sanitized output still flagged for {raw:?}: {first:?}"
        );
        assert!(scan_for_secrets(&first).is_clean());
        if raw.starts_with('{') {
            let parsed: Value = serde_json::from_str(&first).unwrap_or_else(|error| {
                panic!("redacted JSON should parse for {raw:?}: {error}; {first:?}")
            });
            assert!(parsed.is_object());
        }
    }

    let unclosed_pem = sanitize_text("-----BEGIN RSA PRIVATE KEY-----\nMIIESECRETDATA\n");
    assert_eq!(unclosed_pem, REDACTED_PRIVATE_KEY);
    assert!(!contains_secret_material(&unclosed_pem));

    let multiple = sanitize_text("password=secret password=secret2");
    assert_eq!(multiple, "password=[REDACTED] password=[REDACTED]");
    assert!(!multiple.contains("secret"));

    let truncated = sanitize_text("password=\"unclosed secret then next line\npassword=another");
    assert!(!truncated.contains("unclosed"));
    assert!(!truncated.contains("another"));
    assert_eq!(truncated.matches(REDACTED).count(), 2);

    let both_userinfo = sanitize_text("conn user:pass@host:22 and user:other@host:23");
    assert_eq!(both_userinfo.matches(REDACTED_CONNECTION_STRING).count(), 2);
    assert!(!both_userinfo.contains("pass"));
    assert!(!both_userinfo.contains("other"));

    let embedded_json = sanitize_text(
        "{\"password\":\"first\",\"nested\":{\"token\":\"second\"},\"note\":\"password=third\"}",
    );
    assert!(!embedded_json.contains("first"));
    assert!(!embedded_json.contains("second"));
    assert!(!embedded_json.contains("third"));
    assert!(serde_json::from_str::<Value>(&embedded_json).is_ok());
}
