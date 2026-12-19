use rusqlite::Connection;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use termpier::database::{
    self, export_csv, export_csv_to_file, split_sql_statements, sql_to_execute, DbChange,
    DbCommand, DbEditRequest, DbErrorKind, DbEvent, DbFault, DbValue, DbWorker, EditOutcome,
    QueryOutcome, QueryResult, RowIdentity, SavedQuery, TxOutcome, DEFAULT_ROW_LIMIT,
    MAX_ROW_LIMIT,
};
use termpier::store::{Profile, Store};

fn fixture_db(rows: usize) -> (TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("b06-test.sqlite");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE orders (id INTEGER PRIMARY KEY, status TEXT NOT NULL, amount REAL, note TEXT);\nCREATE TABLE notes (body TEXT, score INTEGER);\nCREATE TABLE wr (code TEXT PRIMARY KEY, body TEXT) WITHOUT ROWID;\nCREATE VIEW active_orders AS SELECT id, status FROM orders WHERE status != 'archived';\nCREATE INDEX idx_orders_status ON orders(status);",
    )
    .unwrap();
    let tx = conn.unchecked_transaction().unwrap();
    {
        let mut stmt = tx
            .prepare("INSERT INTO orders (id, status, amount, note) VALUES (?1, ?2, ?3, ?4)")
            .unwrap();
        for i in 1..=rows {
            let status = if i % 3 == 0 {
                "archived"
            } else if i % 2 == 0 {
                "paid"
            } else {
                "pending"
            };
            stmt.execute(rusqlite::params![
                i as i64,
                status,
                i as f64 * 1.5,
                format!("note-{i}")
            ])
            .unwrap();
        }
    }
    tx.commit().unwrap();
    conn.execute_batch(
        "INSERT INTO notes (body, score) VALUES ('alpha', 1), ('beta', NULL), ('', 0);\nINSERT INTO wr (code, body) VALUES ('A', 'one'), ('B', 'two');",
    )
    .unwrap();
    (dir, path)
}

fn wait_event(
    worker: &DbWorker,
    seconds: u64,
    mut predicate: impl FnMut(&DbEvent) -> bool,
) -> DbEvent {
    let started = Instant::now();
    loop {
        while let Some(event) = worker.try_recv() {
            if predicate(&event) {
                return event;
            }
        }
        if started.elapsed() > Duration::from_secs(seconds) {
            panic!("timed out waiting for database worker event");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn open_session(worker: &DbWorker, sid: u64, path: &std::path::Path, read_only: bool) -> bool {
    assert!(worker.send(DbCommand::OpenSession {
        session_id: sid,
        path: path.to_string_lossy().to_string(),
        read_only,
    }));
    let event = wait_event(
        worker,
        5,
        |e| matches!(e, DbEvent::SessionOpened { session_id, .. } if *session_id == sid),
    );
    match event {
        DbEvent::SessionOpened { ok, error, .. } => {
            if !ok {
                eprintln!("open failed: {error:?}");
            }
            ok
        }
        _ => unreachable!(),
    }
}

fn execute(
    worker: &DbWorker,
    sid: u64,
    req: u64,
    sql: &str,
    offset: usize,
    max_rows: usize,
    timeout_ms: u64,
) -> QueryOutcome {
    assert!(worker.send(DbCommand::Execute {
        session_id: sid,
        request_id: req,
        sql: sql.to_string(),
        offset_rows: offset,
        max_rows,
        timeout_ms,
    }));
    let event = wait_event(
        worker,
        12,
        |e| matches!(e, DbEvent::QueryFinished { session_id, request_id, .. } if *session_id == sid && *request_id == req),
    );
    match event {
        DbEvent::QueryFinished { outcome, .. } => outcome,
        _ => unreachable!(),
    }
}

fn load_table(
    worker: &DbWorker,
    sid: u64,
    req: u64,
    table: &str,
    offset: usize,
    max_rows: usize,
) -> QueryOutcome {
    assert!(worker.send(DbCommand::LoadTable {
        session_id: sid,
        request_id: req,
        table: table.to_string(),
        offset_rows: offset,
        max_rows,
        timeout_ms: 3000,
    }));
    let event = wait_event(
        worker,
        10,
        |e| matches!(e, DbEvent::QueryFinished { session_id, request_id, .. } if *session_id == sid && *request_id == req),
    );
    match event {
        DbEvent::QueryFinished { outcome, .. } => outcome,
        _ => unreachable!(),
    }
}

fn edit_request(result: &QueryResult, row: usize, changes: &[(usize, DbValue)]) -> DbEditRequest {
    let info = result.edit.as_ref().expect("edit info");
    DbEditRequest {
        table: info.table.clone(),
        identity: info.identity.clone(),
        columns: result.columns.clone(),
        original: result.rows[row].clone(),
        changes: changes
            .iter()
            .map(|(i, v)| DbChange {
                column_index: *i,
                value: v.clone(),
            })
            .collect(),
    }
}

fn apply_edit(worker: &DbWorker, sid: u64, req: u64, edit: DbEditRequest) -> EditOutcome {
    assert!(worker.send(DbCommand::ApplyEdit {
        session_id: sid,
        request_id: req,
        edit,
    }));
    let event = wait_event(
        worker,
        8,
        |e| matches!(e, DbEvent::EditFinished { session_id, request_id, .. } if *session_id == sid && *request_id == req),
    );
    match event {
        DbEvent::EditFinished { outcome, .. } => outcome,
        _ => unreachable!(),
    }
}

fn tx(worker: &DbWorker, sid: u64, req: u64, action: &str) -> TxOutcome {
    let cmd = match action {
        "BEGIN" => DbCommand::Begin {
            session_id: sid,
            request_id: req,
        },
        "COMMIT" => DbCommand::Commit {
            session_id: sid,
            request_id: req,
        },
        _ => DbCommand::Rollback {
            session_id: sid,
            request_id: req,
        },
    };
    assert!(worker.send(cmd));
    let event = wait_event(
        worker,
        8,
        |e| matches!(e, DbEvent::TxFinished { session_id, request_id, .. } if *session_id == sid && *request_id == req),
    );
    match event {
        DbEvent::TxFinished { outcome, .. } => outcome,
        _ => unreachable!(),
    }
}

#[test]
fn saved_query_library_persists_without_changing_config_schema_or_running_sql() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("normal").join("termpier.sqlite3");
    let mut store = Store::open(&db_path, Profile::Normal).unwrap();
    assert_eq!(
        store.schema_version().unwrap(),
        3,
        "existing schema version remains pinned"
    );
    assert!(store.load_config().unwrap().db_configs.is_empty());
    assert!(store.load_saved_queries().unwrap().is_empty());
    let q = SavedQuery {
        id: "q-one".to_string(),
        name: "待处理订单".to_string(),
        connection_id: Some("db-1".to_string()),
        connection_name: "本地测试库".to_string(),
        database: "b06-test.sqlite".to_string(),
        schema: "main".to_string(),
        sql: "SELECT id, status FROM orders WHERE status = 'pending'".to_string(),
        created_at_ms: 1,
        updated_at_ms: 1,
    };
    store.upsert_saved_query(&q).unwrap();
    drop(store);
    let store = Store::open(&db_path, Profile::Normal).unwrap();
    assert_eq!(store.schema_version().unwrap(), 3);
    let loaded = store.load_saved_queries().unwrap();
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0], q);
    assert!(store.load_config().unwrap().db_configs.is_empty());
    // Opening the library never touches the test database.
    let conn = Connection::open(&db_path).unwrap();
    let count: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='orders'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 0);
}

#[test]
fn sqlite_completeness_split_selection_and_current_statement() {
    let sql = "SELECT ';' AS semi; -- first\nSELECT 2 AS two;\nCREATE TRIGGER trg AFTER INSERT ON t BEGIN UPDATE t SET x = 1; END;\nSELECT 3;";
    let spans = split_sql_statements(sql);
    assert_eq!(spans.len(), 4, "{spans:?}");
    assert!(spans[0].text.contains("';'"));
    assert!(spans[1].text.contains("SELECT 2"));
    assert!(spans[2].text.starts_with("CREATE TRIGGER"));
    assert!(spans[2].text.ends_with("END;"));
    assert_eq!(spans[3].text.trim(), "SELECT 3;");
    // Selection wins verbatim.
    assert_eq!(
        sql_to_execute(sql, Some((spans[1].start_char, spans[1].end_char))).as_deref(),
        Some(spans[1].text.as_str())
    );
    // No selection: cursor inside third statement -> current is the trigger.
    let cursor_inside_trigger = spans[2].start_char + 5;
    assert_eq!(
        sql_to_execute(sql, Some((cursor_inside_trigger, cursor_inside_trigger))).as_deref(),
        Some(spans[2].text.as_str())
    );
    // Whitespace-only selection falls back to current statement.
    let ws_pos = sql.find(" -- first").unwrap();
    let ws_chars = sql[..ws_pos].chars().count();
    let out = sql_to_execute(sql, Some((ws_chars, ws_chars + 1))).unwrap();
    assert!(out.contains("SELECT ';' AS semi;"), "{out}");
    assert!(sql_to_execute("  \n\t ", None).is_none());
}

#[test]
fn worker_lists_tables_columns_views_and_rejects_missing_or_empty_paths() {
    let (_dir, path) = fixture_db(5);
    let worker = DbWorker::spawn();
    assert!(open_session(&worker, 1, &path, true));
    assert!(worker.send(DbCommand::ListObjects {
        session_id: 1,
        request_id: 11
    }));
    let event = wait_event(&worker, 6, |e| {
        matches!(e, DbEvent::Objects { request_id: 11, .. })
    });
    let DbEvent::Objects { outcome, .. } = event else {
        unreachable!()
    };
    let tree = outcome.unwrap();
    let names: Vec<&str> = tree.tables.iter().map(|t| t.name.as_str()).collect();
    assert!(names.contains(&"orders"));
    assert!(names.contains(&"notes"));
    assert!(names.contains(&"active_orders"));
    assert!(!names.iter().any(|n| n.starts_with("sqlite_")));
    let orders = tree.tables.iter().find(|t| t.name == "orders").unwrap();
    let cols: Vec<&str> = orders.columns.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(cols, vec!["id", "status", "amount", "note"]);
    assert!(orders.columns[0].primary_key);
    assert!(!orders.columns[1].primary_key);
    let view = tree
        .tables
        .iter()
        .find(|t| t.name == "active_orders")
        .unwrap();
    assert!(view.is_view);
    let wr = tree.tables.iter().find(|t| t.name == "wr").unwrap();
    assert!(wr.without_rowid);

    // Read-only browse connection still works and missing file is not created.
    let missing = path.parent().unwrap().join("does-not-exist.sqlite");
    assert!(!open_session(&worker, 2, &missing, false));
    assert!(
        !missing.exists(),
        "worker must not create a SQLite database file"
    );
    // Non-SQLite engines are not opened by the database worker at all (no path). Empty path fails.
    assert!(!open_session(&worker, 3, std::path::Path::new(""), true));
}

#[test]
fn query_results_are_bounded_default_200_with_50_100_200_500_paging() {
    let (_dir, path) = fixture_db(600);
    let worker = DbWorker::spawn();
    assert!(open_session(&worker, 1, &path, false));
    let outcome = execute(
        &worker,
        1,
        1,
        "SELECT id, status FROM orders ORDER BY id",
        0,
        DEFAULT_ROW_LIMIT,
        3000,
    );
    let QueryOutcome::Rows(first) = outcome else {
        panic!("expected rows: {outcome:?}");
    };
    assert_eq!(first.rows.len(), 200);
    assert_eq!(first.row_limit, 200);
    assert_eq!(first.offset, 0);
    assert!(first.has_more);
    assert!(first.edit.is_some());
    assert_eq!(first.columns.len(), 2);
    assert!(
        !first.columns[0].editable,
        "primary key column is the locator and not editable in place"
    );
    assert!(first.columns[1].editable);
    assert_eq!(first.rows[0][0], DbValue::Integer(1));
    assert_eq!(first.rows[199][0], DbValue::Integer(200));

    let QueryOutcome::Rows(page2) = execute(
        &worker,
        1,
        2,
        "SELECT id, status FROM orders ORDER BY id",
        200,
        50,
        3000,
    ) else {
        panic!()
    };
    assert_eq!(page2.rows.len(), 50);
    assert_eq!(page2.row_limit, 50);
    assert_eq!(page2.offset, 200);
    assert_eq!(page2.rows[0][0], DbValue::Integer(201));
    assert!(page2.has_more);

    let QueryOutcome::Rows(last) = execute(
        &worker,
        1,
        3,
        "SELECT id FROM orders ORDER BY id",
        500,
        500,
        3000,
    ) else {
        panic!()
    };
    assert_eq!(last.rows.len(), 100);
    assert!(!last.has_more, "last partial page must not claim more rows");
    let QueryOutcome::Rows(clamped) = execute(
        &worker,
        1,
        4,
        "SELECT id FROM orders ORDER BY id",
        0,
        1000,
        3000,
    ) else {
        panic!()
    };
    assert_eq!(clamped.rows.len(), MAX_ROW_LIMIT, "row cap clamps to 500");
}

#[test]
fn load_table_uses_hidden_rowid_or_primary_key_and_disables_edit_without_identity() {
    let (_dir, path) = fixture_db(3);
    let worker = DbWorker::spawn();
    assert!(open_session(&worker, 1, &path, false));
    let QueryOutcome::Rows(orders) = load_table(&worker, 1, 1, "orders", 0, 200) else {
        panic!()
    };
    assert_eq!(orders.rows.len(), 3);
    assert!(orders.columns[0].hidden);
    assert!(orders.columns[0].base_name.is_none());
    assert!(orders.edit.is_some());
    assert_eq!(orders.edit.as_ref().unwrap().table, "orders");
    assert_eq!(
        orders.edit.as_ref().unwrap().identity,
        RowIdentity::Rowid { column_index: 0 }
    );
    assert!(
        !orders.columns[1].editable,
        "INTEGER PRIMARY KEY alias column stays read-only"
    );
    assert!(orders.columns[2].editable);
    assert!(orders.visible_column_indexes().iter().all(|i| *i != 0));

    let QueryOutcome::Rows(wr) = load_table(&worker, 1, 2, "wr", 0, 200) else {
        panic!()
    };
    assert!(wr.edit.is_some());
    let info = wr.edit.as_ref().unwrap();
    assert!(matches!(info.identity, RowIdentity::PrimaryKey { .. }));
    assert!(
        !wr.columns[0].editable,
        "WITHOUT ROWID primary key is identity"
    );
    assert!(wr.columns[1].editable);

    let QueryOutcome::Rows(view) = load_table(&worker, 1, 3, "active_orders", 0, 200) else {
        panic!()
    };
    assert!(view.edit.is_none());
    assert!(view.read_only_reason.as_deref().unwrap().contains("视图"));

    let QueryOutcome::Rows(notes) = load_table(&worker, 1, 4, "notes", 0, 200) else {
        panic!()
    };
    assert!(
        notes.edit.is_some(),
        "table without declared PK still has a hidden rowid"
    );
    assert!(matches!(
        notes.edit.unwrap().identity,
        RowIdentity::Rowid { .. }
    ));

    let QueryOutcome::Rows(no_id) =
        execute(&worker, 1, 5, "SELECT body, score FROM notes", 0, 200, 3000)
    else {
        panic!()
    };
    assert!(no_id.edit.is_none());
    assert!(no_id
        .read_only_reason
        .as_deref()
        .unwrap()
        .contains("唯一标识"));

    let QueryOutcome::Rows(join) = execute(
        &worker,
        1,
        6,
        "SELECT o.id, n.body FROM orders o JOIN notes n ON n.score = o.id",
        0,
        200,
        3000,
    ) else {
        panic!()
    };
    assert!(join.edit.is_none());
    assert!(
        join.read_only_reason.as_deref().unwrap().contains("联表")
            || join.read_only_reason.as_deref().unwrap().contains("唯一")
    );

    let QueryOutcome::Rows(rowid_query) = execute(
        &worker,
        1,
        7,
        "SELECT rowid, body FROM notes ORDER BY rowid",
        0,
        200,
        3000,
    ) else {
        panic!()
    };
    assert!(rowid_query.edit.is_some());
    assert!(matches!(
        rowid_query.edit.unwrap().identity,
        RowIdentity::Rowid { column_index: 0 }
    ));
    let QueryOutcome::Rows(aggregate) = execute(
        &worker,
        1,
        8,
        "SELECT count(*) AS n FROM orders",
        0,
        200,
        3000,
    ) else {
        panic!()
    };
    assert!(
        aggregate.edit.is_none(),
        "aggregate has no reliable row identity"
    );
}

#[test]
fn controlled_edit_uses_identity_and_original_row_conflict_keeps_new_value_and_fresh_read() {
    let (_dir, path) = fixture_db(3);
    let worker = DbWorker::spawn();
    assert!(open_session(&worker, 1, &path, false));
    let QueryOutcome::Rows(before) = execute(
        &worker,
        1,
        1,
        "SELECT id, status, amount, note FROM orders ORDER BY id",
        0,
        200,
        3000,
    ) else {
        panic!()
    };
    assert_eq!(before.rows[0][1], DbValue::Text("pending".into()));
    let req = edit_request(&before, 0, &[(1, DbValue::Text("reviewed".into()))]);
    let EditOutcome::Applied {
        fresh_row,
        auto_committed,
        in_transaction,
    } = apply_edit(&worker, 1, 2, req)
    else {
        panic!()
    };
    assert!(auto_committed);
    assert!(!in_transaction);
    let fresh = fresh_row.unwrap();
    assert_eq!(
        fresh[1],
        DbValue::Text("reviewed".into()),
        "fresh row is re-read by identity"
    );
    let raw = Connection::open(&path).unwrap();
    let status: String = raw
        .query_row("SELECT status FROM orders WHERE id=1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(status, "reviewed");

    // Another writer changes the row after this query snapshot.
    raw.execute("UPDATE orders SET status='paid' WHERE id=1", [])
        .unwrap();
    let req = edit_request(&before, 0, &[(1, DbValue::Text("reviewed-again".into()))]);
    let EditOutcome::Conflict {
        message,
        in_transaction,
    } = apply_edit(&worker, 1, 3, req)
    else {
        panic!("expected conflict")
    };
    assert!(!in_transaction);
    assert!(
        message.contains("原行已变化") || message.contains("0 行"),
        "{message}"
    );
    let status: String = raw
        .query_row("SELECT status FROM orders WHERE id=1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        status, "paid",
        "conflict must not overwrite the other writer"
    );
    // Worker remains usable and can load the newer value.
    let QueryOutcome::Rows(after) = execute(
        &worker,
        1,
        4,
        "SELECT status FROM orders WHERE id=1",
        0,
        200,
        3000,
    ) else {
        panic!()
    };
    assert_eq!(after.rows[0][0], DbValue::Text("paid".into()));

    // Editing a locator column or non-editable expression is rejected locally.
    let bad = DbEditRequest {
        table: "orders".into(),
        identity: before.edit.as_ref().unwrap().identity.clone(),
        columns: before.columns.clone(),
        original: before.rows[0].clone(),
        changes: vec![DbChange {
            column_index: 0,
            value: DbValue::Integer(99),
        }],
    };
    let EditOutcome::Failed { error, .. } = apply_edit(&worker, 1, 5, bad) else {
        panic!()
    };
    assert_eq!(error.kind, DbErrorKind::Invalid);
}

#[test]
fn read_only_connection_fails_writes_explicitly_and_stays_usable() {
    let (_dir, path) = fixture_db(2);
    let worker = DbWorker::spawn();
    assert!(open_session(&worker, 1, &path, true));
    let QueryOutcome::Rows(result) = execute(
        &worker,
        1,
        1,
        "SELECT id, status FROM orders ORDER BY id",
        0,
        200,
        3000,
    ) else {
        panic!()
    };
    assert_eq!(result.rows.len(), 2);
    let QueryOutcome::Failed { error, .. } = execute(
        &worker,
        1,
        2,
        "UPDATE orders SET status='should-not-write' WHERE id=1",
        0,
        200,
        3000,
    ) else {
        panic!("read-only write should fail")
    };
    assert_eq!(error.kind, DbErrorKind::ReadOnly, "{error:?}");
    assert!(error.label().contains("只读"));
    let outcome = apply_edit(
        &worker,
        1,
        3,
        edit_request(&result, 0, &[(1, DbValue::Text("x".into()))]),
    );
    let EditOutcome::Failed {
        error,
        in_transaction,
    } = outcome
    else {
        panic!("read-only edit should fail")
    };
    assert_eq!(error.kind, DbErrorKind::ReadOnly, "{error:?}");
    assert!(!in_transaction);
    let raw = Connection::open(&path).unwrap();
    let status: String = raw
        .query_row("SELECT status FROM orders WHERE id=1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(status, "pending");
    let QueryOutcome::Rows(still) = execute(
        &worker,
        1,
        4,
        "SELECT count(*) AS n FROM orders",
        0,
        200,
        3000,
    ) else {
        panic!()
    };
    assert_eq!(still.rows[0][0], DbValue::Integer(2));
}

#[test]
fn two_sessions_keep_transactions_and_views_isolated_and_rollback_restores() {
    let (_dir, path) = fixture_db(2);
    let worker = DbWorker::spawn();
    assert!(open_session(&worker, 1, &path, false));
    assert!(open_session(&worker, 2, &path, false));
    let QueryOutcome::Rows(initial) = execute(
        &worker,
        1,
        10,
        "SELECT status FROM orders WHERE id=1",
        0,
        200,
        3000,
    ) else {
        panic!()
    };
    assert_eq!(initial.rows[0][0], DbValue::Text("pending".into()));
    let TxOutcome::Begun { in_transaction } = tx(&worker, 1, 11, "BEGIN") else {
        panic!()
    };
    assert!(in_transaction);
    let QueryOutcome::Executed {
        affected_rows,
        in_transaction,
        ..
    } = execute(
        &worker,
        1,
        12,
        "UPDATE orders SET status='in-tx-one' WHERE id=1",
        0,
        200,
        3000,
    )
    else {
        panic!()
    };
    assert_eq!(affected_rows, 1);
    assert!(in_transaction);
    let QueryOutcome::Rows(own) = execute(
        &worker,
        1,
        13,
        "SELECT status FROM orders WHERE id=1",
        0,
        200,
        3000,
    ) else {
        panic!()
    };
    assert_eq!(own.rows[0][0], DbValue::Text("in-tx-one".into()));
    let QueryOutcome::Rows(other) = execute(
        &worker,
        2,
        14,
        "SELECT status FROM orders WHERE id=1",
        0,
        200,
        3000,
    ) else {
        panic!()
    };
    assert_eq!(
        other.rows[0][0],
        DbValue::Text("pending".into()),
        "query tab 2 must not see tab 1 uncommitted transaction"
    );
    let TxOutcome::Committed { in_transaction } = tx(&worker, 1, 15, "COMMIT") else {
        panic!()
    };
    assert!(!in_transaction);
    let raw = Connection::open(&path).unwrap();
    let status: String = raw
        .query_row("SELECT status FROM orders WHERE id=1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(status, "in-tx-one");
    // Second tab now sees the committed value, still with its own autocommit state.
    let QueryOutcome::Rows(other2) = execute(
        &worker,
        2,
        16,
        "SELECT status FROM orders WHERE id=1",
        0,
        200,
        3000,
    ) else {
        panic!()
    };
    assert_eq!(other2.rows[0][0], DbValue::Text("in-tx-one".into()));
    let TxOutcome::Begun { in_transaction } = tx(&worker, 1, 17, "BEGIN") else {
        panic!()
    };
    assert!(in_transaction);
    let QueryOutcome::Executed { .. } = execute(
        &worker,
        1,
        18,
        "UPDATE orders SET status='rolled-back' WHERE id=1",
        0,
        200,
        3000,
    ) else {
        panic!()
    };
    let TxOutcome::RolledBack { in_transaction } = tx(&worker, 1, 19, "ROLLBACK") else {
        panic!()
    };
    assert!(!in_transaction);
    let status: String = raw
        .query_row("SELECT status FROM orders WHERE id=1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        status, "in-tx-one",
        "ROLLBACK must restore the pre-transaction value"
    );
    // A transaction edit only applies in the transaction and rolls back.
    let QueryOutcome::Rows(snapshot) = execute(
        &worker,
        1,
        20,
        "SELECT id, status FROM orders ORDER BY id",
        0,
        200,
        3000,
    ) else {
        panic!()
    };
    let _ = tx(&worker, 1, 21, "BEGIN");
    let outcome = apply_edit(
        &worker,
        1,
        22,
        edit_request(&snapshot, 0, &[(1, DbValue::Text("edit-rollback".into()))]),
    );
    let EditOutcome::Applied {
        auto_committed,
        in_transaction,
        fresh_row,
        ..
    } = outcome
    else {
        panic!()
    };
    assert!(!auto_committed);
    assert!(in_transaction);
    assert_eq!(fresh_row.unwrap()[1], DbValue::Text("edit-rollback".into()));
    let status: String = raw
        .query_row("SELECT status FROM orders WHERE id=1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        status, "in-tx-one",
        "uncommitted edit must not be visible outside the transaction"
    );
    let TxOutcome::RolledBack { .. } = tx(&worker, 1, 23, "ROLLBACK") else {
        panic!()
    };
    let status: String = raw
        .query_row("SELECT status FROM orders WHERE id=1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(status, "in-tx-one");
    let _ = raw;
}

const LONG_SQL: &str = "WITH RECURSIVE cnt(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM cnt WHERE x < 200000000) SELECT count(*) FROM cnt";

#[test]
fn long_query_cancel_and_timeout_are_independent_between_sessions_and_reusable() {
    let (_dir, path) = fixture_db(1);
    let worker = DbWorker::spawn();
    assert!(open_session(&worker, 1, &path, false));
    assert!(open_session(&worker, 2, &path, false));
    // Start a long query in tab 1.
    assert!(worker.send(DbCommand::Execute {
        session_id: 1,
        request_id: 100,
        sql: LONG_SQL.to_string(),
        offset_rows: 0,
        max_rows: 200,
        timeout_ms: 30000,
    }));
    std::thread::sleep(Duration::from_millis(90));
    // Tab 2 must remain responsive while tab 1 is busy.
    let started = Instant::now();
    let QueryOutcome::Rows(quick) = execute(&worker, 2, 101, "SELECT 42 AS answer", 0, 200, 3000)
    else {
        panic!()
    };
    assert_eq!(quick.rows[0][0], DbValue::Integer(42));
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "tab 2 was blocked behind tab 1"
    );
    // Cancel only tab 1; outcome must be exactly Cancelled (not success/timeout).
    assert!(worker.send(DbCommand::Cancel { session_id: 1 }));
    let cancelled = wait_event(&worker, 8, |e| {
        matches!(
            e,
            DbEvent::QueryFinished {
                session_id: 1,
                request_id: 100,
                ..
            }
        )
    });
    let DbEvent::QueryFinished { outcome, .. } = cancelled else {
        unreachable!()
    };
    assert!(
        matches!(outcome, QueryOutcome::Cancelled { .. }),
        "cancel outcome: {outcome:?}"
    );
    let QueryOutcome::Rows(reused) = execute(&worker, 1, 102, "SELECT 5 AS five", 0, 200, 3000)
    else {
        panic!("tab 1 should be reusable after cancel")
    };
    assert_eq!(reused.rows[0][0], DbValue::Integer(5));

    // Timeout is a distinct status and leaves the session usable afterwards.
    let timed_started = Instant::now();
    let outcome = execute(&worker, 2, 103, LONG_SQL, 0, 200, 120);
    let QueryOutcome::Timeout {
        timeout_ms,
        in_transaction,
        ..
    } = outcome
    else {
        panic!("expected timeout: {outcome:?}")
    };
    assert_eq!(timeout_ms, 120);
    assert!(!in_transaction);
    assert!(timed_started.elapsed() < Duration::from_secs(4));
    let QueryOutcome::Rows(after) = execute(&worker, 2, 104, "SELECT 7 AS seven", 0, 200, 3000)
    else {
        panic!()
    };
    assert_eq!(after.rows[0][0], DbValue::Integer(7));
}

#[test]
fn lost_commit_response_reports_unknown_and_never_auto_retries_commit() {
    let (_dir, path) = fixture_db(2);
    let worker = DbWorker::spawn();
    assert!(open_session(&worker, 1, &path, false));
    let _ = tx(&worker, 1, 10, "BEGIN");
    let QueryOutcome::Executed { affected_rows, in_transaction, .. } = execute(&worker, 1, 11, "INSERT INTO orders (id, status, amount, note) VALUES (999, 'pending', 1.0, 'unknown-commit-test')", 0, 200, 3000) else {
        panic!()
    };
    assert_eq!(affected_rows, 1);
    assert!(in_transaction);
    assert!(worker.send(DbCommand::InjectFault {
        session_id: 1,
        fault: DbFault::LoseCommitResponseOnce
    }));
    assert!(worker.send(DbCommand::Commit {
        session_id: 1,
        request_id: 12
    }));
    let event = wait_event(&worker, 6, |e| {
        matches!(e, DbEvent::TxFinished { request_id: 12, .. })
    });
    let DbEvent::TxFinished { outcome, .. } = event else {
        unreachable!()
    };
    let TxOutcome::CommitUnknown { message } = outcome else {
        panic!("commit should be reported unknown, got {outcome:?}");
    };
    assert!(
        message.contains("结果未知") && message.contains("不会自动重发"),
        "{message}"
    );
    // Simulate the actual commit having reached the database; verify the user
    // can reconcile and that no second COMMIT was issued by the worker.
    let raw = Connection::open(&path).unwrap();
    let count: i64 = raw
        .query_row("SELECT count(*) FROM orders WHERE id=999", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 1);
    assert!(worker.send(DbCommand::Status {
        session_id: 1,
        request_id: 13
    }));
    let status = wait_event(&worker, 5, |e| {
        matches!(e, DbEvent::SessionStatus { request_id: 13, .. })
    });
    assert!(matches!(
        status,
        DbEvent::SessionStatus {
            in_transaction: false,
            ..
        }
    ));
    // Next explicit COMMIT is rejected (no transaction), never silently replayed.
    let TxOutcome::Failed { error, .. } = tx(&worker, 1, 14, "COMMIT") else {
        panic!()
    };
    assert_eq!(error.kind, DbErrorKind::Invalid);
    let QueryOutcome::Rows(after) = execute(
        &worker,
        1,
        15,
        "SELECT count(*) FROM orders WHERE id=999",
        0,
        200,
        3000,
    ) else {
        panic!()
    };
    assert_eq!(after.rows[0][0], DbValue::Integer(1));
}

#[test]
fn csv_export_selects_rows_excludes_hidden_columns_distinguishes_null_and_empty_and_guards_formulas(
) {
    let result = QueryResult {
        sql: "SELECT rowid, name, note FROM t".into(),
        columns: vec![
            database::DbColumn {
                name: "__termpier_rowid".into(),
                base_name: None,
                editable: false,
                hidden: true,
            },
            database::DbColumn {
                name: "name".into(),
                base_name: Some("name".into()),
                editable: true,
                hidden: false,
            },
            database::DbColumn {
                name: "note".into(),
                base_name: Some("note".into()),
                editable: true,
                hidden: false,
            },
        ],
        rows: vec![
            vec![
                DbValue::Integer(1),
                DbValue::Text("=SUM(A1)".into()),
                DbValue::Null,
            ],
            vec![
                DbValue::Integer(2),
                DbValue::Text("a,b\"c".into()),
                DbValue::Text(String::new()),
            ],
            vec![
                DbValue::Integer(3),
                DbValue::Text("line\nnext".into()),
                DbValue::Text("plain".into()),
            ],
        ],
        offset: 0,
        row_limit: 200,
        has_more: false,
        edit: None,
        read_only_reason: None,
        elapsed_ms: 0,
        statements_executed: 1,
        in_transaction: false,
    };
    let all = export_csv(&result, &[], true);
    assert!(
        !all.contains("__termpier_rowid"),
        "hidden locator must not be exported"
    );
    let lines: Vec<&str> = all.lines().collect();
    assert_eq!(lines[0], "name,note");
    assert!(
        all.contains("'=SUM(A1),"),
        "formula-risk text must be prefixed in safe mode: {all:?}"
    );
    assert!(
        all.contains("\"a,b\"\"c\",\"\""),
        "comma/quote and empty text quoting: {all:?}"
    );
    let selected = export_csv(&result, &[1], false);
    assert_eq!(
        selected.lines().count(),
        2,
        "selected rows include header + only chosen row"
    );
    assert!(selected.contains("a,b"));
    assert!(!selected.contains("=SUM"));
    assert!(
        all.contains("\"line\nnext\""),
        "newline fields quoted: {all:?}"
    );
    assert!(!all.contains("=SUM(A1),NULL") || !export_csv(&result, &[], false).contains("'=SUM"));
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("export.csv");
    let rows = export_csv_to_file(&out, &result, &[], true).unwrap();
    assert_eq!(rows, 3);
    let read = std::fs::read_to_string(&out).unwrap();
    assert_eq!(read, all);
    let entries: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .collect();
    assert_eq!(
        entries.len(),
        1,
        "atomic export leaves no temp sibling behind"
    );
}
