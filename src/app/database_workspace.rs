//! B06 database workspaces: local SQLite object browsing, bounded SQL
//! execution, controlled row editing, transactions, CSV export, saved SQL and
//! session-only execution history. All SQLite work is delegated to DbWorker.

use super::widgets::*;
use super::*;
use crate::database::{
    self, export_csv_to_file, sql_to_execute, DbColumn, DbCommand, DbEditRequest, DbError, DbEvent,
    DbObjectTree, DbTxAction, DbValue, DbWorker, EditOutcome, QueryOutcome, QueryResult,
    RowIdentity, SavedQuery, TxOutcome, DEFAULT_QUERY_TIMEOUT_MS, DEFAULT_ROW_LIMIT, MAX_ROW_LIMIT,
    PAGE_SIZES, QUERY_HISTORY_LIMIT, SQLITE_SCHEMA_NAME,
};
use crate::theme::{font_bold, font_mono, font_ui, Palette};
use egui::Pos2;
use egui::{Align, CornerRadius, Frame, Id, Layout, Margin, RichText, ScrollArea, Stroke, Ui};
use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DbPendingKind {
    Execute,
    LoadTable,
    Edit,
    Begin,
    Commit,
    Rollback,
    Status,
}

#[derive(Clone, Debug)]
struct PendingDbUi {
    request_id: u64,
    kind: DbPendingKind,
    executed_sql: String,
    table: Option<String>,
    row_index: Option<usize>,
}

#[derive(Clone, Debug)]
struct QuerySessionUi {
    id: u64,
    opened: bool,
    error: Option<DbError>,
}

#[derive(Clone, Debug)]
struct DbBrowseUi {
    session_id: u64,
    opened: bool,
    error: Option<DbError>,
    pending_request: Option<u64>,
    objects: Option<DbObjectTree>,
    objects_error: Option<DbError>,
}

#[derive(Clone, Debug, Default)]
struct EditCellUi {
    text: String,
    set_null: bool,
}

#[derive(Clone, Debug)]
struct EditDraftUi {
    row_index: usize,
    cells: Vec<EditCellUi>,
}

#[derive(Clone, Debug)]
struct EditMessageUi {
    ok: bool,
    text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DbResultTab {
    Results,
    Messages,
    History,
}

#[derive(Clone, Debug)]
enum LastExecutionUi {
    Sql(String),
    Table(String),
}

#[derive(Clone, Debug)]
struct SavedTargetGateUi {
    saved_id: String,
    saved_target: String,
    saved_connection_id: Option<String>,
    exists: bool,
    reason: String,
}

#[derive(Clone, Debug)]
struct QueryTabUi {
    id: u64,
    name: String,
    editor_sql: String,
    original_sql: Option<String>,
    saved_query_id: Option<String>,
    saved_query_name: Option<String>,
    target_gate: Option<SavedTargetGateUi>,
    session: Option<QuerySessionUi>,
    pending: Option<PendingDbUi>,
    last_result: Option<QueryResult>,
    last_execution: Option<LastExecutionUi>,
    status_text: String,
    status_is_error: bool,
    elapsed_ms: u64,
    affected_rows: usize,
    row_count: usize,
    in_transaction: bool,
    commit_unknown: bool,
    commit_unknown_message: Option<String>,
    selected_row: Option<usize>,
    selected_rows: BTreeSet<usize>,
    edit_draft: Option<EditDraftUi>,
    edit_preview_open: bool,
    edit_message: Option<EditMessageUi>,
    page_size: usize,
    page_index: usize,
    has_more: bool,
    result_tab: DbResultTab,
    timeout_ms: u64,
}

impl QueryTabUi {
    fn new(id: u64, name: String, timeout_ms: u64) -> Self {
        Self {
            id,
            name,
            editor_sql: String::new(),
            original_sql: None,
            saved_query_id: None,
            saved_query_name: None,
            target_gate: None,
            session: None,
            pending: None,
            last_result: None,
            last_execution: None,
            status_text: String::new(),
            status_is_error: false,
            elapsed_ms: 0,
            affected_rows: 0,
            row_count: 0,
            in_transaction: false,
            commit_unknown: false,
            commit_unknown_message: None,
            selected_row: None,
            selected_rows: BTreeSet::new(),
            edit_draft: None,
            edit_preview_open: false,
            edit_message: None,
            page_size: DEFAULT_ROW_LIMIT,
            page_index: 0,
            has_more: false,
            result_tab: DbResultTab::Results,
            timeout_ms,
        }
    }

    fn busy(&self) -> bool {
        self.pending.is_some()
    }

    fn running_query(&self) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|p| matches!(p.kind, DbPendingKind::Execute | DbPendingKind::LoadTable))
    }

    fn session_open(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.opened)
    }
}

#[derive(Clone, Debug)]
struct DbWorkspaceUi {
    connected: bool,
    connecting: bool,
    read_only: bool,
    connection_error: Option<DbError>,
    browse: Option<DbBrowseUi>,
    tabs: Vec<QueryTabUi>,
    active_tab: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HistoryStatusUi {
    Success,
    Failed,
    Cancelled,
    Timeout,
}

impl HistoryStatusUi {
    fn label(self) -> &'static str {
        match self {
            HistoryStatusUi::Success => "成功",
            HistoryStatusUi::Failed => "失败",
            HistoryStatusUi::Cancelled => "已取消",
            HistoryStatusUi::Timeout => "超时",
        }
    }
}

#[derive(Clone, Debug)]
struct QueryHistoryUi {
    at_ms: i64,
    connection_id: Option<String>,
    connection_name: String,
    database: String,
    schema: String,
    sql: String,
    status: HistoryStatusUi,
    elapsed_ms: u64,
    affected_rows: usize,
    row_count: Option<usize>,
    error: Option<String>,
}

#[derive(Clone, Debug)]
struct SaveQueryDialogUi {
    name: String,
    sql: String,
    connection_id: Option<String>,
    connection_name: String,
    database: String,
    schema: String,
    editing_id: Option<String>,
    origin: String,
    origin_tab: Option<(String, usize)>,
    mark_original: bool,
    error: Option<String>,
    focus: bool,
}

#[derive(Clone, Debug)]
struct CsvDialogUi {
    connection_id: String,
    tab_index: usize,
    path: String,
    selected_only: bool,
    safe_text: bool,
    error: Option<String>,
    focus: bool,
}

pub(crate) struct DatabaseUi {
    worker: Option<DbWorker>,
    workspaces: HashMap<String, DbWorkspaceUi>,
    saved_queries: Vec<SavedQuery>,
    history: Vec<QueryHistoryUi>,
    save_query_dialog: Option<SaveQueryDialogUi>,
    csv_dialog: Option<CsvDialogUi>,
    record_history_sql: bool,
    next_session_id: u64,
    next_request_id: u64,
    next_tab_id: u64,
    next_local_query_id: u64,
}

impl DatabaseUi {
    pub(super) fn new(saved_queries: Vec<SavedQuery>) -> Self {
        Self {
            worker: None,
            workspaces: HashMap::new(),
            saved_queries,
            history: Vec::new(),
            save_query_dialog: None,
            csv_dialog: None,
            record_history_sql: true,
            next_session_id: 1,
            next_request_id: 1,
            next_tab_id: 1,
            next_local_query_id: 1,
        }
    }

    pub(super) fn has_modal(&self) -> bool {
        self.save_query_dialog.is_some() || self.csv_dialog.is_some()
    }

    pub(super) fn has_pending(&self) -> bool {
        self.workspaces.values().any(|ws| {
            ws.connecting
                || ws
                    .browse
                    .as_ref()
                    .is_some_and(|b| b.opened && b.pending_request.is_some())
                || ws.tabs.iter().any(|t| t.busy())
        })
    }

    fn ensure_workspace(&mut self, connection_id: &str) -> &mut DbWorkspaceUi {
        if !self.workspaces.contains_key(connection_id) {
            let id = self.next_tab_id;
            self.next_tab_id += 1;
            let tab = QueryTabUi::new(id, "查询 1".to_string(), DEFAULT_QUERY_TIMEOUT_MS);
            self.workspaces.insert(
                connection_id.to_string(),
                DbWorkspaceUi {
                    connected: false,
                    connecting: false,
                    read_only: false,
                    connection_error: None,
                    browse: None,
                    tabs: vec![tab],
                    active_tab: 0,
                },
            );
        }
        self.workspaces
            .get_mut(connection_id)
            .expect("workspace inserted")
    }

    fn new_tab(&mut self, connection_id: &str) -> usize {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        let ws = self.ensure_workspace(connection_id);
        let n = ws.tabs.len() + 1;
        ws.tabs.push(QueryTabUi::new(
            id,
            format!("查询 {n}"),
            DEFAULT_QUERY_TIMEOUT_MS,
        ));
        ws.tabs.len() - 1
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn clock_utc(ms: i64) -> String {
    let total = (ms / 1000).max(0);
    let day = total % 86400;
    format!(
        "{:02}:{:02}:{:02} UTC",
        day / 3600,
        (day % 3600) / 60,
        day % 60
    )
}

fn quote_ui_ident(name: &str) -> String {
    database::quote_ident(name)
}

fn target_label(connection_name: &str, database: &str, schema: &str) -> String {
    format!("{connection_name} · 本地文件 {database} · Schema {schema}")
}

fn edit_draft_from_row(result: &QueryResult, row_index: usize) -> Option<EditDraftUi> {
    let row = result.rows.get(row_index)?;
    let cells = row
        .iter()
        .map(|v| EditCellUi {
            text: v.edit_text(),
            set_null: v.is_null(),
        })
        .collect();
    Some(EditDraftUi { row_index, cells })
}

fn edit_request_from_tab(tab: &QueryTabUi) -> Result<DbEditRequest, String> {
    let result = tab
        .last_result
        .as_ref()
        .ok_or_else(|| "没有可编辑的结果".to_string())?;
    let edit = result.edit.as_ref().ok_or_else(|| {
        result
            .read_only_reason
            .clone()
            .unwrap_or_else(|| "该结果仅只读".to_string())
    })?;
    let row_index = tab
        .selected_row
        .ok_or_else(|| "请先选择要编辑的行".to_string())?;
    let draft = tab
        .edit_draft
        .as_ref()
        .filter(|d| d.row_index == row_index)
        .ok_or_else(|| "当前行没有编辑草稿".to_string())?;
    let original = result
        .rows
        .get(row_index)
        .cloned()
        .ok_or_else(|| "所选行已不在当前结果中".to_string())?;
    let mut changes = Vec::new();
    for (idx, col) in result.columns.iter().enumerate() {
        if !col.editable || idx >= original.len() {
            continue;
        }
        let cell = draft.cells.get(idx);
        let new_value = match cell {
            Some(c) if c.set_null => DbValue::Null,
            Some(c) => DbValue::from_edit_text(&original[idx], &c.text, false),
            None => original[idx].clone(),
        };
        if new_value != original[idx] {
            changes.push(database::DbChange {
                column_index: idx,
                value: new_value,
            });
        }
    }
    if changes.is_empty() {
        return Err("没有待应用的修改".to_string());
    }
    if tab.in_transaction && !tab.commit_unknown {
        // no-op: edit will run inside the explicit transaction
    }
    Ok(DbEditRequest {
        table: edit.table.clone(),
        identity: edit.identity.clone(),
        columns: result.columns.clone(),
        original,
        changes,
    })
}

fn history_entry_from(
    now: i64,
    connection_id: &str,
    cfg: Option<&DbConfig>,
    pending: &PendingDbUi,
    outcome: &QueryOutcome,
    record_sql: bool,
) -> QueryHistoryUi {
    let connection_name = cfg
        .map(|c| c.name.clone())
        .unwrap_or_else(|| "目标已删除".to_string());
    let database = cfg.map(|c| c.database.clone()).unwrap_or_default();
    let (status, row_count, error) = match outcome {
        QueryOutcome::Rows(r) => (HistoryStatusUi::Success, Some(r.rows.len()), None),
        QueryOutcome::Executed { .. } => (HistoryStatusUi::Success, None, None),
        QueryOutcome::Cancelled { .. } => (HistoryStatusUi::Cancelled, None, None),
        QueryOutcome::Timeout { timeout_ms, .. } => (
            HistoryStatusUi::Timeout,
            None,
            Some(format!("查询超时（{timeout_ms} ms），当前语句已中断")),
        ),
        QueryOutcome::Failed { error, .. } => {
            (HistoryStatusUi::Failed, None, Some(error.message.clone()))
        }
    };
    let affected_rows = match outcome {
        QueryOutcome::Executed { affected_rows, .. } => *affected_rows,
        _ => 0,
    };
    QueryHistoryUi {
        at_ms: now,
        connection_id: Some(connection_id.to_string()),
        connection_name,
        database,
        schema: SQLITE_SCHEMA_NAME.to_string(),
        sql: if record_sql {
            pending.executed_sql.clone()
        } else {
            String::new()
        },
        status,
        elapsed_ms: outcome.elapsed_ms(),
        affected_rows,
        row_count,
        error,
    }
}

#[derive(Clone, Debug)]
enum DbSessionOwner {
    Browse(String),
    Tab(String, usize),
}

impl TermPierApp {
    fn db_find_owner(&self, session_id: u64) -> Option<DbSessionOwner> {
        for (cid, ws) in &self.database_ui.workspaces {
            if ws
                .browse
                .as_ref()
                .is_some_and(|b| b.session_id == session_id)
            {
                return Some(DbSessionOwner::Browse(cid.clone()));
            }
            for (idx, tab) in ws.tabs.iter().enumerate() {
                if tab.session.as_ref().is_some_and(|s| s.id == session_id) {
                    return Some(DbSessionOwner::Tab(cid.clone(), idx));
                }
            }
        }
        None
    }

    pub(super) fn db_ensure_worker(&mut self) {
        if self.database_ui.worker.is_none() {
            self.database_ui.worker = Some(DbWorker::spawn());
        }
    }

    fn db_worker_send(&self, command: DbCommand) -> bool {
        self.database_ui
            .worker
            .as_ref()
            .is_some_and(|worker| worker.send(command))
    }

    pub(super) fn poll_database(&mut self) {
        let mut events = Vec::new();
        if let Some(worker) = self.database_ui.worker.as_ref() {
            while let Some(event) = worker.try_recv() {
                events.push(event);
            }
        }
        for event in events {
            self.handle_database_event(event);
        }
    }

    fn current_db_cfg(&self, connection_id: &str) -> Option<DbConfig> {
        self.config.db_config(connection_id).cloned()
    }

    fn handle_database_event(&mut self, event: DbEvent) {
        match event {
            DbEvent::SessionOpened {
                session_id,
                ok,
                error,
                read_only,
                ..
            } => {
                let Some(owner) = self.db_find_owner(session_id) else {
                    return;
                };
                match owner {
                    DbSessionOwner::Browse(cid) => {
                        let mut list_request = None;
                        let mut req_id = self.database_ui.next_request_id;
                        {
                            let Some(ws) = self.database_ui.workspaces.get_mut(&cid) else {
                                return;
                            };
                            ws.connecting = false;
                            if ok {
                                ws.connected = true;
                                ws.connection_error = None;
                                let _ = read_only;
                                if let Some(browse) = ws.browse.as_mut() {
                                    browse.opened = true;
                                    browse.error = None;
                                }
                                if let Some(browse) = ws.browse.as_mut() {
                                    browse.pending_request = Some(req_id);
                                }
                                list_request = Some((req_id, browse_session_id(ws)));
                                req_id += 1;
                            } else {
                                ws.connected = false;
                                ws.connection_error = error.clone();
                                if let Some(browse) = ws.browse.as_mut() {
                                    browse.opened = false;
                                    browse.error = error.clone();
                                    browse.pending_request = None;
                                }
                            }
                        }
                        if list_request.is_some() {
                            self.database_ui.next_request_id = req_id;
                        }
                        if let Some((request_id, Some(browse_sid))) = list_request {
                            let _ = self.db_worker_send(DbCommand::ListObjects {
                                session_id: browse_sid,
                                request_id,
                            });
                        }
                    }
                    DbSessionOwner::Tab(cid, idx) => {
                        let Some(ws) = self.database_ui.workspaces.get_mut(&cid) else {
                            return;
                        };
                        let read_only_ws = ws.read_only;
                        let Some(tab) = ws.tabs.get_mut(idx) else {
                            return;
                        };
                        if let Some(session) = tab.session.as_mut() {
                            if session.id == session_id {
                                session.opened = ok;
                                session.error = error.clone();
                            }
                        }
                        if ok
                            && (tab.status_text.contains("正在打开")
                                || tab.status_text.contains("正在以只读"))
                        {
                            tab.status_text = if read_only_ws {
                                "只读 SQLite 查询页会话就绪（写入会被拒绝）".to_string()
                            } else {
                                "SQLite 查询页会话就绪（独立连接与事务）".to_string()
                            };
                        }
                        if !ok {
                            if let Some(err) = &error {
                                tab.status_text = format!("查询会话不可用：{}", err.message);
                                tab.status_is_error = true;
                            }
                            if let Some(pending) = tab.pending.take() {
                                if pending.kind == DbPendingKind::Edit {
                                    tab.edit_message = Some(EditMessageUi {
                                        ok: false,
                                        text: "会话未打开，编辑未发送".to_string(),
                                    });
                                }
                            }
                        }
                    }
                }
            }
            DbEvent::Objects {
                session_id,
                request_id,
                outcome,
            } => {
                let Some(DbSessionOwner::Browse(cid)) = self.db_find_owner(session_id) else {
                    return;
                };
                if let Some(ws) = self.database_ui.workspaces.get_mut(&cid) {
                    let mut conn_error = None;
                    if let Some(browse) = ws.browse.as_mut() {
                        if browse.session_id == session_id {
                            if browse.pending_request == Some(request_id) {
                                browse.pending_request = None;
                            }
                            match outcome {
                                Ok(tree) => {
                                    browse.objects = Some(tree);
                                    browse.objects_error = None;
                                }
                                Err(err) => {
                                    browse.objects_error = Some(err.clone());
                                    conn_error = Some(err);
                                }
                            }
                        }
                    }
                    if let Some(err) = conn_error {
                        ws.connection_error = Some(err);
                    }
                }
            }
            DbEvent::QueryFinished {
                session_id,
                request_id,
                outcome,
            } => {
                let Some(DbSessionOwner::Tab(cid, idx)) = self.db_find_owner(session_id) else {
                    return;
                };
                let cfg = self.current_db_cfg(&cid);
                let record_sql = self.database_ui.record_history_sql;
                let history;
                {
                    let Some(ws) = self.database_ui.workspaces.get_mut(&cid) else {
                        return;
                    };
                    let Some(tab) = ws.tabs.get_mut(idx) else {
                        return;
                    };
                    let Some(pending) = tab.pending.as_ref() else {
                        return;
                    };
                    if pending.request_id != request_id
                        || !matches!(
                            pending.kind,
                            DbPendingKind::Execute | DbPendingKind::LoadTable
                        )
                    {
                        return;
                    }
                    let pending = tab.pending.take().expect("checked");
                    tab.in_transaction = outcome.in_transaction();
                    tab.elapsed_ms = outcome.elapsed_ms();
                    tab.status_is_error = false;
                    tab.selected_row = None;
                    tab.selected_rows.clear();
                    tab.edit_draft = None;
                    tab.edit_preview_open = false;
                    tab.edit_message = None;
                    let source = match pending.kind {
                        DbPendingKind::LoadTable => {
                            LastExecutionUi::Table(pending.table.clone().unwrap_or_default())
                        }
                        _ => LastExecutionUi::Sql(pending.executed_sql.clone()),
                    };
                    match &outcome {
                        QueryOutcome::Rows(result) => {
                            let n = result.rows.len();
                            tab.row_count = n;
                            tab.affected_rows = 0;
                            tab.page_size = result.row_limit;
                            tab.page_index = if result.row_limit > 0 {
                                result.offset / result.row_limit
                            } else {
                                0
                            };
                            tab.has_more = result.has_more;
                            let limit = result.row_limit;
                            let elapsed = result.elapsed_ms;
                            let statements = result.statements_executed;
                            tab.last_result = Some(result.clone());
                            tab.last_execution = Some(source.clone());
                            tab.status_text = format!(
                                "执行成功：{} 行（每页/上限 {} 行{}）· 共 {} 条语句 · {} ms",
                                n,
                                limit,
                                if result.has_more {
                                    "，还有更多行"
                                } else {
                                    ""
                                },
                                statements,
                                elapsed
                            );
                            tab.result_tab = DbResultTab::Results;
                        }
                        QueryOutcome::Executed {
                            statements,
                            affected_rows,
                            elapsed_ms,
                            ..
                        } => {
                            tab.last_result = None;
                            tab.last_execution = Some(source.clone());
                            tab.row_count = 0;
                            tab.affected_rows = *affected_rows;
                            tab.page_index = 0;
                            tab.has_more = false;
                            tab.status_text = format!(
                                "执行成功：{} 条语句，影响 {} 行 · {} ms",
                                statements, affected_rows, elapsed_ms
                            );
                        }
                        QueryOutcome::Cancelled { elapsed_ms, .. } => {
                            tab.last_result = None;
                            tab.last_execution = None;
                            tab.row_count = 0;
                            tab.affected_rows = 0;
                            tab.page_index = 0;
                            tab.has_more = false;
                            tab.status_text = format!(
                                "已取消：当前语句已中断（{} ms）；事务状态保留，请核对后再操作",
                                elapsed_ms
                            );
                        }
                        QueryOutcome::Timeout {
                            timeout_ms,
                            elapsed_ms,
                            ..
                        } => {
                            tab.last_result = None;
                            tab.last_execution = None;
                            tab.row_count = 0;
                            tab.affected_rows = 0;
                            tab.page_index = 0;
                            tab.has_more = false;
                            tab.status_text = format!(
                                "查询超时（{} ms）：当前语句已中断（{} ms），不会自动重试",
                                timeout_ms, elapsed_ms
                            );
                            tab.status_is_error = true;
                        }
                        QueryOutcome::Failed { error, .. } => {
                            tab.last_result = None;
                            tab.last_execution = None;
                            tab.row_count = 0;
                            tab.affected_rows = 0;
                            tab.page_index = 0;
                            tab.has_more = false;
                            tab.status_text = format!("{}：{}", error.label(), error.message);
                            tab.status_is_error = true;
                        }
                    }
                    history = history_entry_from(
                        now_ms(),
                        &cid,
                        cfg.as_ref(),
                        &pending,
                        &outcome,
                        record_sql,
                    );
                }
                self.database_ui.history.push(history);
                while self.database_ui.history.len() > QUERY_HISTORY_LIMIT {
                    self.database_ui.history.remove(0);
                }
            }
            DbEvent::EditFinished {
                session_id,
                request_id,
                outcome,
            } => {
                let Some(DbSessionOwner::Tab(cid, idx)) = self.db_find_owner(session_id) else {
                    return;
                };
                let Some(ws) = self.database_ui.workspaces.get_mut(&cid) else {
                    return;
                };
                let Some(tab) = ws.tabs.get_mut(idx) else {
                    return;
                };
                let Some(pending) = tab.pending.as_ref() else {
                    return;
                };
                if pending.request_id != request_id || pending.kind != DbPendingKind::Edit {
                    return;
                }
                let pending = tab.pending.take().expect("checked");
                let row_index = pending.row_index.unwrap_or(0);
                match outcome {
                    EditOutcome::Applied {
                        fresh_row,
                        auto_committed,
                        in_transaction,
                    } => {
                        tab.in_transaction = in_transaction;
                        let mut found = false;
                        if let Some(fresh) = fresh_row {
                            if let Some(result) = tab.last_result.as_mut() {
                                if let Some(row) = result.rows.get_mut(row_index) {
                                    if fresh.len() == result.columns.len() {
                                        *row = fresh;
                                        found = true;
                                    }
                                }
                                if found {
                                    tab.edit_draft = edit_draft_from_row(result, row_index);
                                    tab.selected_row = Some(row_index);
                                }
                            }
                        }
                        if !found {
                            tab.selected_row = None;
                            tab.edit_draft = None;
                            tab.edit_message = Some(EditMessageUi {
                                ok: false,
                                text:
                                    "已应用，但按标识未找到新行（可能被触发器删除）；请重新查询核对"
                                        .to_string(),
                            });
                            tab.status_text = "已应用，但复查未找到原行；请重新查询".to_string();
                        } else {
                            let msg = if auto_committed {
                                "已应用并提交（自动提交模式）；已按标识复读实际值".to_string()
                            } else {
                                "已应用（待提交事务，未提交；可 COMMIT 或 ROLLBACK）；已按标识复读实际值"
                                    .to_string()
                            };
                            tab.edit_message = Some(EditMessageUi {
                                ok: true,
                                text: msg.clone(),
                            });
                            tab.status_text = msg;
                        }
                        tab.status_is_error = false;
                        tab.edit_preview_open = false;
                    }
                    EditOutcome::Conflict {
                        message,
                        in_transaction,
                    } => {
                        tab.in_transaction = in_transaction;
                        // Draft is deliberately retained; the grid must refresh
                        // explicitly and never silently overwrite the other writer.
                        tab.edit_message = Some(EditMessageUi {
                            ok: false,
                            text: format!("冲突：{message}"),
                        });
                        tab.status_text =
                            "应用冲突：原行已变化；未覆盖新值，草稿仍保留".to_string();
                        tab.status_is_error = true;
                    }
                    EditOutcome::Failed {
                        error,
                        in_transaction,
                    } => {
                        tab.in_transaction = in_transaction;
                        tab.edit_message = Some(EditMessageUi {
                            ok: false,
                            text: format!(
                                "应用失败（{}）：{}；草稿已保留",
                                error.label(),
                                error.message
                            ),
                        });
                        tab.status_text = format!("应用失败：{}", error.message);
                        tab.status_is_error = true;
                    }
                }
            }
            DbEvent::TxFinished {
                session_id,
                request_id,
                action,
                outcome,
            } => {
                let Some(DbSessionOwner::Tab(cid, idx)) = self.db_find_owner(session_id) else {
                    return;
                };
                let Some(ws) = self.database_ui.workspaces.get_mut(&cid) else {
                    return;
                };
                let Some(tab) = ws.tabs.get_mut(idx) else {
                    return;
                };
                let Some(pending) = tab.pending.as_ref() else {
                    return;
                };
                let expected = match action {
                    DbTxAction::Begin => DbPendingKind::Begin,
                    DbTxAction::Commit => DbPendingKind::Commit,
                    DbTxAction::Rollback => DbPendingKind::Rollback,
                };
                if pending.request_id != request_id || pending.kind != expected {
                    return;
                }
                tab.pending = None;
                tab.status_is_error = false;
                match (action, outcome) {
                    (DbTxAction::Begin, TxOutcome::Begun { in_transaction }) => {
                        tab.in_transaction = in_transaction;
                        tab.status_text =
                            "事务已开始（BEGIN）；未提交前其他查询页看不到本页改动".to_string();
                    }
                    (DbTxAction::Commit, TxOutcome::Committed { in_transaction }) => {
                        tab.in_transaction = in_transaction;
                        tab.commit_unknown = false;
                        tab.commit_unknown_message = None;
                        tab.status_text = "已提交（COMMIT 已确认）".to_string();
                    }
                    (DbTxAction::Commit, TxOutcome::CommitUnknown { message }) => {
                        tab.in_transaction = true;
                        tab.commit_unknown = true;
                        tab.commit_unknown_message = Some(message.clone());
                        tab.status_text = message;
                    }
                    (DbTxAction::Rollback, TxOutcome::RolledBack { in_transaction }) => {
                        tab.in_transaction = in_transaction;
                        tab.commit_unknown = false;
                        tab.commit_unknown_message = None;
                        tab.last_result = None;
                        tab.selected_row = None;
                        tab.edit_draft = None;
                        tab.edit_message = None;
                        tab.selected_rows.clear();
                        tab.status_text = "已回滚（ROLLBACK）；请重新运行查询核对数据".to_string();
                    }
                    (
                        _,
                        TxOutcome::Failed {
                            error,
                            in_transaction,
                        },
                    ) => {
                        tab.in_transaction = in_transaction;
                        tab.status_text = format!("{}：{}", action.label(), error.message);
                        tab.status_is_error = true;
                    }
                    _ => {}
                }
            }
            DbEvent::SessionStatus {
                session_id,
                request_id,
                in_transaction,
            } => {
                let Some(DbSessionOwner::Tab(cid, idx)) = self.db_find_owner(session_id) else {
                    return;
                };
                let Some(ws) = self.database_ui.workspaces.get_mut(&cid) else {
                    return;
                };
                let Some(tab) = ws.tabs.get_mut(idx) else {
                    return;
                };
                let Some(pending) = tab.pending.as_ref() else {
                    return;
                };
                if pending.request_id != request_id || pending.kind != DbPendingKind::Status {
                    return;
                }
                tab.pending = None;
                tab.in_transaction = in_transaction;
                if tab.commit_unknown {
                    tab.commit_unknown = false;
                    tab.commit_unknown_message = None;
                    tab.status_text = format!(
                        "核对完成：会话{}；提交结果请以重新查询的数据为准，未自动重发 COMMIT",
                        if in_transaction {
                            "仍在未提交事务中"
                        } else {
                            "当前不在事务中"
                        }
                    );
                } else {
                    tab.status_text = format!(
                        "会话状态：{}",
                        if in_transaction {
                            "有未提交事务"
                        } else {
                            "自动提交模式（无未提交事务）"
                        }
                    );
                }
                tab.status_is_error = false;
            }
        }
    }
}

fn browse_session_id(ws: &DbWorkspaceUi) -> Option<u64> {
    ws.browse.as_ref().map(|b| b.session_id)
}

impl TermPierApp {
    pub(super) fn db_connect(&mut self, cfg: &DbConfig, read_only: bool) {
        if cfg.engine != DbEngine::Sqlite {
            self.set_notice(
                NoticeKind::Info,
                "B06 仅支持本地 SQLite；其他数据库引擎将在 B07/B08 接入。",
            );
            return;
        }
        if cfg.database.trim().is_empty() {
            self.set_notice(
                NoticeKind::Warn,
                "SQLite 文件路径为空：请先编辑配置填写已存在的本地文件",
            );
            return;
        }
        self.db_ensure_worker();
        self.database_ui.ensure_workspace(&cfg.id);
        let mut next_sid = self.database_ui.next_session_id;
        let mut commands = Vec::new();
        {
            let ws = self
                .database_ui
                .workspaces
                .get_mut(&cfg.id)
                .expect("workspace ensured");
            if ws.connecting || ws.connected {
                return;
            }
            ws.connecting = true;
            ws.connected = false;
            ws.connection_error = None;
            ws.read_only = read_only;
            let browse_sid = next_sid;
            next_sid += 1;
            ws.browse = Some(DbBrowseUi {
                session_id: browse_sid,
                opened: false,
                error: None,
                pending_request: None,
                objects: None,
                objects_error: None,
            });
            commands.push(DbCommand::OpenSession {
                session_id: browse_sid,
                path: cfg.database.clone(),
                read_only: true,
            });
            for tab in &mut ws.tabs {
                let sid = if let Some(session) = tab.session.as_ref() {
                    session.id
                } else {
                    let sid = next_sid;
                    next_sid += 1;
                    tab.session = Some(QuerySessionUi {
                        id: sid,
                        opened: false,
                        error: None,
                    });
                    sid
                };
                tab.pending = None;
                tab.commit_unknown = false;
                tab.commit_unknown_message = None;
                tab.status_text = if read_only {
                    "正在以只读方式打开 SQLite 会话…".to_string()
                } else {
                    "正在打开 SQLite 会话…".to_string()
                };
                tab.status_is_error = false;
                commands.push(DbCommand::OpenSession {
                    session_id: sid,
                    path: cfg.database.clone(),
                    read_only,
                });
            }
        }
        self.database_ui.next_session_id = next_sid;
        for command in commands {
            let _ = self.db_worker_send(command);
        }
    }

    pub(super) fn db_disconnect(&mut self, cid: &str) {
        let mut commands = Vec::new();
        if let Some(ws) = self.database_ui.workspaces.get_mut(cid) {
            if let Some(browse) = ws.browse.take() {
                commands.push(DbCommand::CloseSession {
                    session_id: browse.session_id,
                });
            }
            for tab in &mut ws.tabs {
                if let Some(session) = tab.session.take() {
                    commands.push(DbCommand::CloseSession {
                        session_id: session.id,
                    });
                }
                tab.pending = None;
                tab.commit_unknown = false;
                tab.commit_unknown_message = None;
                tab.status_text =
                    "已断开 SQLite 会话；本地编辑器草稿与结果仍保留，重新连接后可继续".to_string();
                tab.status_is_error = false;
                tab.in_transaction = false;
            }
            ws.connected = false;
            ws.connecting = false;
            ws.connection_error = None;
            ws.browse = None;
        }
        for command in commands {
            let _ = self.db_worker_send(command);
        }
    }

    pub(super) fn db_new_query_tab(&mut self, cid: &str) {
        self.database_ui.ensure_workspace(cid);
        let Some(path) = self.config.db_config(cid).map(|c| c.database.clone()) else {
            return;
        };
        let mut next_sid = self.database_ui.next_session_id;
        let mut command = None;
        let idx = self.database_ui.new_tab(cid);
        {
            let ws = self
                .database_ui
                .workspaces
                .get_mut(cid)
                .expect("workspace ensured");
            ws.active_tab = idx;
            if ws.connected {
                let sid = next_sid;
                next_sid += 1;
                let read_only = ws.read_only;
                if let Some(tab) = ws.tabs.get_mut(idx) {
                    tab.session = Some(QuerySessionUi {
                        id: sid,
                        opened: false,
                        error: None,
                    });
                    tab.status_text = "正在打开新查询页的独立 SQLite 会话…".to_string();
                }
                command = Some(DbCommand::OpenSession {
                    session_id: sid,
                    path,
                    read_only,
                });
            }
        }
        self.database_ui.next_session_id = next_sid;
        if let Some(command) = command {
            let _ = self.db_worker_send(command);
        }
    }

    pub(super) fn db_refresh_objects(&mut self, cid: &str) {
        let Some(request_id) = self
            .database_ui
            .worker
            .as_ref()
            .map(|_| self.database_ui.next_request_id)
        else {
            return;
        };
        self.database_ui.next_request_id += 1;
        let mut sid = None;
        if let Some(ws) = self.database_ui.workspaces.get_mut(cid) {
            if ws.connected {
                if let Some(browse) = ws.browse.as_mut() {
                    if browse.opened && browse.pending_request.is_none() {
                        browse.pending_request = Some(request_id);
                        sid = Some(browse.session_id);
                    }
                }
            }
        }
        if let Some(session_id) = sid {
            let _ = self.db_worker_send(DbCommand::ListObjects {
                session_id,
                request_id,
            });
        }
    }

    fn db_tab_can_send(&mut self, cid: &str, tab_idx: usize) -> Option<u64> {
        let ws = self.database_ui.workspaces.get_mut(cid)?;
        if !ws.connected {
            return None;
        }
        let tab = ws.tabs.get_mut(tab_idx)?;
        if tab.pending.is_some() {
            return None;
        }
        if tab.commit_unknown {
            return None;
        }
        if tab.target_gate.is_some() {
            return None;
        }
        let session = tab.session.as_ref()?;
        if !session.opened {
            return None;
        }
        Some(session.id)
    }

    fn db_execute_sql_inner(
        &mut self,
        cid: &str,
        tab_idx: usize,
        sql: String,
        offset_rows: usize,
        history_sql: String,
    ) {
        if sql.trim().is_empty() {
            if let Some(ws) = self.database_ui.workspaces.get_mut(cid) {
                if let Some(tab) = ws.tabs.get_mut(tab_idx) {
                    tab.status_text = "SQL 为空：没有可执行内容".to_string();
                    tab.status_is_error = true;
                }
            }
            return;
        }
        let Some(session_id) = self.db_tab_can_send(cid, tab_idx) else {
            return;
        };
        let request_id = self.database_ui.next_request_id;
        self.database_ui.next_request_id += 1;
        let worker_cmd = {
            let Some(ws) = self.database_ui.workspaces.get_mut(cid) else {
                return;
            };
            let Some(tab) = ws.tabs.get_mut(tab_idx) else {
                return;
            };
            let max_rows = tab.page_size.clamp(1, MAX_ROW_LIMIT);
            tab.pending = Some(PendingDbUi {
                request_id,
                kind: DbPendingKind::Execute,
                executed_sql: history_sql,
                table: None,
                row_index: None,
            });
            tab.last_result = None;
            tab.last_execution = None;
            tab.selected_row = None;
            tab.selected_rows.clear();
            tab.edit_draft = None;
            tab.edit_preview_open = false;
            tab.edit_message = None;
            tab.row_count = 0;
            tab.affected_rows = 0;
            tab.has_more = false;
            tab.page_index = offset_rows / max_rows.max(1);
            tab.status_text = "正在执行 SQL（可取消）…".to_string();
            tab.status_is_error = false;
            tab.result_tab = DbResultTab::Results;
            DbCommand::Execute {
                session_id,
                request_id,
                sql,
                offset_rows,
                max_rows,
                timeout_ms: tab.timeout_ms,
            }
        };
        if !self.db_worker_send(worker_cmd) {
            let ws = self.database_ui.workspaces.get_mut(cid);
            if let Some(tab) = ws.and_then(|w| w.tabs.get_mut(tab_idx)) {
                tab.pending = None;
                tab.status_text = "数据库 worker 不可用，执行未发送".to_string();
                tab.status_is_error = true;
            }
        }
    }

    pub(super) fn db_execute_editor(
        &mut self,
        cid: &str,
        tab_idx: usize,
        selection: Option<(usize, usize)>,
        all: bool,
    ) {
        let Some(ws) = self.database_ui.workspaces.get(cid) else {
            return;
        };
        let Some(tab) = ws.tabs.get(tab_idx) else {
            return;
        };
        let sql = if all {
            tab.editor_sql.trim().to_string()
        } else {
            match sql_to_execute(&tab.editor_sql, selection) {
                Some(sql) => sql,
                None => {
                    if let Some(tab) = self
                        .database_ui
                        .workspaces
                        .get_mut(cid)
                        .and_then(|w| w.tabs.get_mut(tab_idx))
                    {
                        tab.status_text = "没有可执行的 SQL（编辑区为空或只有空白）".to_string();
                        tab.status_is_error = true;
                    }
                    return;
                }
            }
        };
        // Selection text is preserved verbatim as the history original; current
        // statement text comes from the trimmed SQLite-complete span.
        self.db_execute_sql_inner(cid, tab_idx, sql.clone(), 0, sql);
    }

    fn db_last_offset(
        &self,
        cid: &str,
        tab_idx: usize,
        page: usize,
    ) -> Option<(LastExecutionUi, usize)> {
        let ws = self.database_ui.workspaces.get(cid)?;
        let tab = ws.tabs.get(tab_idx)?;
        let source = tab.last_execution.clone()?;
        let size = tab.page_size.max(1);
        Some((source, page.saturating_mul(size)))
    }

    pub(super) fn db_run_page(&mut self, cid: &str, tab_idx: usize, page: usize) {
        let Some((source, offset)) = self.db_last_offset(cid, tab_idx, page) else {
            return;
        };
        if self.db_tab_can_send(cid, tab_idx).is_none() {
            return;
        }
        match source {
            LastExecutionUi::Sql(sql) => {
                self.db_execute_sql_inner(cid, tab_idx, sql.clone(), offset, sql);
            }
            LastExecutionUi::Table(table) => {
                self.db_load_table_inner(cid, tab_idx, table, offset);
            }
        }
    }

    fn db_load_table_inner(
        &mut self,
        cid: &str,
        tab_idx: usize,
        table: String,
        offset_rows: usize,
    ) {
        let Some(session_id) = self.db_tab_can_send(cid, tab_idx) else {
            return;
        };
        let request_id = self.database_ui.next_request_id;
        self.database_ui.next_request_id += 1;
        let worker_cmd = {
            let Some(ws) = self.database_ui.workspaces.get_mut(cid) else {
                return;
            };
            let Some(tab) = ws.tabs.get_mut(tab_idx) else {
                return;
            };
            let max_rows = tab.page_size.clamp(1, MAX_ROW_LIMIT);
            let display_sql = format!("SELECT * FROM {}", quote_ui_ident(&table));
            tab.pending = Some(PendingDbUi {
                request_id,
                kind: DbPendingKind::LoadTable,
                executed_sql: display_sql,
                table: Some(table.clone()),
                row_index: None,
            });
            tab.last_result = None;
            tab.last_execution = None;
            tab.selected_row = None;
            tab.selected_rows.clear();
            tab.edit_draft = None;
            tab.edit_preview_open = false;
            tab.edit_message = None;
            tab.row_count = 0;
            tab.affected_rows = 0;
            tab.has_more = false;
            tab.page_index = offset_rows / max_rows.max(1);
            tab.status_text = "正在加载表数据（默认最多 200 行，可取消）…".to_string();
            tab.status_is_error = false;
            tab.result_tab = DbResultTab::Results;
            DbCommand::LoadTable {
                session_id,
                request_id,
                table,
                offset_rows,
                max_rows,
                timeout_ms: tab.timeout_ms,
            }
        };
        let _ = self.db_worker_send(worker_cmd);
    }

    pub(super) fn db_load_table(&mut self, cid: &str, tab_idx: usize, table: &str) {
        let active = self
            .database_ui
            .workspaces
            .get_mut(cid)
            .map(|ws| {
                ws.active_tab = tab_idx;
            })
            .is_some();
        if !active {
            return;
        }
        self.db_load_table_inner(cid, tab_idx, table.to_string(), 0);
    }

    pub(super) fn db_cancel_tab(&mut self, cid: &str, tab_idx: usize) {
        let mut sid = None;
        if let Some(ws) = self.database_ui.workspaces.get_mut(cid) {
            if let Some(tab) = ws.tabs.get_mut(tab_idx) {
                if tab.running_query() {
                    if let Some(pending) = &tab.pending {
                        if matches!(
                            pending.kind,
                            DbPendingKind::Execute | DbPendingKind::LoadTable
                        ) {
                            sid = tab.session.as_ref().map(|s| s.id);
                            tab.status_text = "正在取消当前语句…".to_string();
                            tab.status_is_error = false;
                        }
                    }
                }
            }
        }
        if let Some(session_id) = sid {
            let _ = self.db_worker_send(DbCommand::Cancel { session_id });
        }
    }

    pub(super) fn db_transaction_action(&mut self, cid: &str, tab_idx: usize, action: DbTxAction) {
        let Some(session_id) = self.db_tab_can_send(cid, tab_idx) else {
            return;
        };
        let request_id = self.database_ui.next_request_id;
        self.database_ui.next_request_id += 1;
        let kind = match action {
            DbTxAction::Begin => DbPendingKind::Begin,
            DbTxAction::Commit => DbPendingKind::Commit,
            DbTxAction::Rollback => DbPendingKind::Rollback,
        };
        let mut send = true;
        {
            let Some(ws) = self.database_ui.workspaces.get_mut(cid) else {
                return;
            };
            let Some(tab) = ws.tabs.get_mut(tab_idx) else {
                return;
            };
            if action == DbTxAction::Begin && tab.in_transaction {
                tab.status_text = "已有未提交事务；请先 COMMIT 或 ROLLBACK".to_string();
                tab.status_is_error = true;
                send = false;
            } else if action != DbTxAction::Begin && !tab.in_transaction {
                tab.status_text = "当前没有未提交事务".to_string();
                tab.status_is_error = true;
                send = false;
            } else if tab.commit_unknown {
                tab.status_text = "提交结果未知：请先核对会话状态，不自动重发".to_string();
                tab.status_is_error = true;
                send = false;
            } else {
                tab.pending = Some(PendingDbUi {
                    request_id,
                    kind,
                    executed_sql: String::new(),
                    table: None,
                    row_index: None,
                });
                tab.status_text = format!("正在执行 {}…", action.label());
                tab.status_is_error = false;
            }
        }
        if send {
            let command = match action {
                DbTxAction::Begin => DbCommand::Begin {
                    session_id,
                    request_id,
                },
                DbTxAction::Commit => DbCommand::Commit {
                    session_id,
                    request_id,
                },
                DbTxAction::Rollback => DbCommand::Rollback {
                    session_id,
                    request_id,
                },
            };
            let _ = self.db_worker_send(command);
        }
    }

    pub(super) fn db_check_status(&mut self, cid: &str, tab_idx: usize) {
        let Some(session_id) = self.database_ui.workspaces.get(cid).and_then(|ws| {
            if !ws.connected {
                return None;
            }
            let tab = ws.tabs.get(tab_idx)?;
            if tab.pending.is_some() || tab.target_gate.is_some() {
                return None;
            }
            tab.session.as_ref().filter(|s| s.opened).map(|s| s.id)
        }) else {
            return;
        };
        let request_id = self.database_ui.next_request_id;
        self.database_ui.next_request_id += 1;
        {
            let Some(tab) = self
                .database_ui
                .workspaces
                .get_mut(cid)
                .and_then(|ws| ws.tabs.get_mut(tab_idx))
            else {
                return;
            };
            tab.pending = Some(PendingDbUi {
                request_id,
                kind: DbPendingKind::Status,
                executed_sql: String::new(),
                table: None,
                row_index: None,
            });
            tab.status_text = "正在核对会话状态…".to_string();
            tab.status_is_error = false;
        }
        let _ = self.db_worker_send(DbCommand::Status {
            session_id,
            request_id,
        });
    }

    pub(super) fn db_apply_edit(&mut self, cid: &str, tab_idx: usize) {
        let Some(session_id) = self.db_tab_can_send(cid, tab_idx) else {
            return;
        };
        let request = {
            let Some(tab) = self
                .database_ui
                .workspaces
                .get(cid)
                .and_then(|ws| ws.tabs.get(tab_idx))
            else {
                return;
            };
            match edit_request_from_tab(tab) {
                Ok(req) => req,
                Err(message) => {
                    if let Some(tab) = self
                        .database_ui
                        .workspaces
                        .get_mut(cid)
                        .and_then(|ws| ws.tabs.get_mut(tab_idx))
                    {
                        tab.edit_message = Some(EditMessageUi {
                            ok: false,
                            text: message.clone(),
                        });
                        tab.status_text = message;
                        tab.status_is_error = true;
                    }
                    return;
                }
            }
        };
        let request_id = self.database_ui.next_request_id;
        self.database_ui.next_request_id += 1;
        let selected = self
            .database_ui
            .workspaces
            .get(cid)
            .and_then(|ws| ws.tabs.get(tab_idx))
            .and_then(|t| t.selected_row);
        {
            let Some(tab) = self
                .database_ui
                .workspaces
                .get_mut(cid)
                .and_then(|ws| ws.tabs.get_mut(tab_idx))
            else {
                return;
            };
            tab.pending = Some(PendingDbUi {
                request_id,
                kind: DbPendingKind::Edit,
                executed_sql: String::new(),
                table: None,
                row_index: selected,
            });
            tab.status_text = "正在应用修改（唯一标识 + 原行条件，参数绑定）…".to_string();
            tab.status_is_error = false;
        }
        let _ = self.db_worker_send(DbCommand::ApplyEdit {
            session_id,
            request_id,
            edit: request,
        });
    }

    pub(super) fn db_open_saved_query(
        &mut self,
        current_cid: &str,
        tab_idx: usize,
        saved_id: &str,
    ) {
        let Some(saved) = self
            .database_ui
            .saved_queries
            .iter()
            .find(|q| q.id == saved_id)
            .cloned()
        else {
            return;
        };
        let Some(current_cfg) = self.current_db_cfg(current_cid) else {
            return;
        };
        let busy = self
            .database_ui
            .workspaces
            .get(current_cid)
            .and_then(|ws| ws.tabs.get(tab_idx))
            .is_some_and(|t| t.pending.is_some());
        if busy {
            self.set_notice(
                NoticeKind::Warn,
                "当前查询页正在执行，请先停止或等待完成后再打开保存的查询",
            );
            return;
        }
        let saved_cfg = saved
            .connection_id
            .as_deref()
            .and_then(|id| self.config.db_config(id).cloned())
            .filter(|c| c.engine == DbEngine::Sqlite);
        let saved_target = target_label(&saved.connection_name, &saved.database, &saved.schema);
        let gate = match &saved_cfg {
            Some(cfg) if cfg.id == current_cid => None,
            Some(cfg) => Some(SavedTargetGateUi {
                saved_id: saved.id.clone(),
                saved_target: saved_target.clone(),
                saved_connection_id: Some(cfg.id.clone()),
                exists: true,
                reason: format!(
                    "该已保存查询的目标为 {}；当前目标为 {}。运行前请重新确认目标。",
                    saved_target,
                    target_label(&current_cfg.name, &current_cfg.database, SQLITE_SCHEMA_NAME),
                ),
            }),
            None => Some(SavedTargetGateUi {
                saved_id: saved.id.clone(),
                saved_target,
                saved_connection_id: None,
                exists: false,
                reason: "未绑定：原目标连接已删除或不可用。请重新选择目标并确认；当前不会自动连接或执行。".to_string(),
            }),
        };
        let Some(tab) = self
            .database_ui
            .workspaces
            .get_mut(current_cid)
            .and_then(|ws| ws.tabs.get_mut(tab_idx))
        else {
            return;
        };
        tab.editor_sql = saved.sql.clone();
        tab.original_sql = Some(saved.sql.clone());
        tab.saved_query_id = Some(saved.id.clone());
        tab.saved_query_name = Some(saved.name.clone());
        tab.target_gate = gate.clone();
        tab.last_result = None;
        tab.last_execution = None;
        tab.selected_row = None;
        tab.selected_rows.clear();
        tab.edit_draft = None;
        tab.edit_message = None;
        tab.result_tab = DbResultTab::Results;
        tab.status_is_error = false;
        tab.status_text = if gate.is_some() {
            format!(
                "已打开已保存查询「{}」的文本（未执行）；运行前需重新确认目标",
                saved.name
            )
        } else {
            format!("已打开已保存查询「{}」（仅加载文本，不执行）", saved.name)
        };
    }

    pub(super) fn db_confirm_saved_target(&mut self, cid: &str, tab_idx: usize) {
        let gate = self
            .database_ui
            .workspaces
            .get(cid)
            .and_then(|ws| ws.tabs.get(tab_idx))
            .and_then(|t| t.target_gate.clone());
        let Some(gate) = gate else {
            return;
        };
        if gate.exists {
            if let Some(target_cid) = gate.saved_connection_id.clone() {
                if let Some(cfg) = self.current_db_cfg(&target_cid) {
                    self.selected_db = Some(target_cid.clone());
                    self.mode = Mode::Database;
                    self.database_ui.ensure_workspace(&target_cid);
                    let target_tab_idx = {
                        let ws = self
                            .database_ui
                            .workspaces
                            .get_mut(&target_cid)
                            .expect("ensured");
                        ws.active_tab.min(ws.tabs.len().saturating_sub(1))
                    };
                    if let Some(old_tab) = self
                        .database_ui
                        .workspaces
                        .get_mut(cid)
                        .and_then(|ws| ws.tabs.get_mut(tab_idx))
                    {
                        old_tab.target_gate = None;
                    }
                    if let Some(saved) = self
                        .database_ui
                        .saved_queries
                        .iter()
                        .find(|q| q.id == gate.saved_id)
                        .cloned()
                    {
                        if let Some(tab) = self
                            .database_ui
                            .workspaces
                            .get_mut(&target_cid)
                            .and_then(|ws| ws.tabs.get_mut(target_tab_idx))
                        {
                            tab.editor_sql = saved.sql.clone();
                            tab.original_sql = Some(saved.sql.clone());
                            tab.saved_query_id = Some(saved.id.clone());
                            tab.saved_query_name = Some(saved.name.clone());
                            tab.target_gate = None;
                            tab.status_text = format!(
                                "已确认切换目标：{}（仅加载文本，不执行；连接 SQLite 后才能运行）",
                                target_label(&cfg.name, &cfg.database, SQLITE_SCHEMA_NAME)
                            );
                            tab.status_is_error = false;
                        }
                    }
                }
            }
        } else {
            let Some(tab) = self
                .database_ui
                .workspaces
                .get_mut(cid)
                .and_then(|ws| ws.tabs.get_mut(tab_idx))
            else {
                return;
            };
            tab.target_gate = None;
            tab.status_text =
                "已确认使用当前目标；原目标已删除。运行查询前请确认当前 SQLite 连接。".to_string();
            tab.status_is_error = false;
        }
    }

    pub(super) fn db_dismiss_target_gate(&mut self, cid: &str, tab_idx: usize) {
        if let Some(tab) = self
            .database_ui
            .workspaces
            .get_mut(cid)
            .and_then(|ws| ws.tabs.get_mut(tab_idx))
        {
            tab.target_gate = None;
            tab.status_text = "已取消切换目标；查询未执行".to_string();
            tab.status_is_error = false;
        }
    }

    pub(super) fn db_open_save_dialog_new(
        &mut self,
        cid: &str,
        tab_idx: usize,
        from_history: Option<usize>,
    ) {
        if let Some(hidx) = from_history {
            let Some(entry) = self.database_ui.history.get(hidx).cloned() else {
                return;
            };
            if entry.sql.is_empty() {
                self.set_notice(
                    NoticeKind::Warn,
                    "该执行记录未保存原文（原文记录已关闭），无法从历史保存为查询",
                );
                return;
            }
            self.database_ui.save_query_dialog = Some(SaveQueryDialogUi {
                name: String::new(),
                sql: entry.sql,
                connection_id: entry.connection_id,
                connection_name: entry.connection_name,
                database: entry.database,
                schema: entry.schema,
                editing_id: None,
                origin: "来自执行历史（保存当时原文）".to_string(),
                origin_tab: None,
                mark_original: false,
                error: None,
                focus: true,
            });
            return;
        }
        let Some(tab) = self
            .database_ui
            .workspaces
            .get(cid)
            .and_then(|ws| ws.tabs.get(tab_idx))
        else {
            return;
        };
        let Some(cfg) = self.current_db_cfg(cid) else {
            return;
        };
        let editing = tab.saved_query_id.clone();
        let name = if editing.is_some() {
            tab.saved_query_name.clone().unwrap_or_default()
        } else {
            String::new()
        };
        self.database_ui.save_query_dialog = Some(SaveQueryDialogUi {
            name,
            sql: tab.editor_sql.clone(),
            connection_id: Some(cfg.id.clone()),
            connection_name: cfg.name.clone(),
            database: cfg.database.clone(),
            schema: SQLITE_SCHEMA_NAME.to_string(),
            editing_id: editing,
            origin: if tab.saved_query_id.is_some() {
                "保存修改当前已保存查询（不执行）".to_string()
            } else {
                "保存编辑器当前文本（不执行）".to_string()
            },
            origin_tab: Some((cid.to_string(), tab_idx)),
            mark_original: tab.original_sql.is_none(),
            error: None,
            focus: true,
        });
    }

    pub(super) fn db_save_dialog_commit(&mut self, force_overwrite: bool) {
        let Some(dialog) = self.database_ui.save_query_dialog.clone() else {
            return;
        };
        let name = dialog.name.trim().to_string();
        if name.is_empty() {
            if let Some(d) = self.database_ui.save_query_dialog.as_mut() {
                d.error = Some("查询名称不能为空".to_string());
            }
            return;
        }
        if name.chars().count() > 200 {
            if let Some(d) = self.database_ui.save_query_dialog.as_mut() {
                d.error = Some("查询名称最长 200 个字符".to_string());
            }
            return;
        }
        let duplicate = self
            .database_ui
            .saved_queries
            .iter()
            .find(|q| q.name == name)
            .cloned();
        let id = if let Some(d) = &dialog.editing_id {
            d.clone()
        } else if let Some(existing) = &duplicate {
            if !force_overwrite {
                if let Some(d) = self.database_ui.save_query_dialog.as_mut() {
                    d.error = Some(format!(
                        "已存在同名查询「{name}」：请改名，或点击「覆盖同名保存」"
                    ));
                }
                return;
            }
            existing.id.clone()
        } else {
            let id = format!("sq-{}-{}", now_ms(), self.database_ui.next_local_query_id);
            self.database_ui.next_local_query_id += 1;
            id
        };
        let created = self
            .database_ui
            .saved_queries
            .iter()
            .find(|q| q.id == id)
            .map(|q| q.created_at_ms)
            .unwrap_or_else(now_ms);
        let now = now_ms();
        let saved = SavedQuery {
            id: id.clone(),
            name: name.clone(),
            connection_id: dialog.connection_id.clone(),
            connection_name: dialog.connection_name.clone(),
            database: dialog.database.clone(),
            schema: dialog.schema.clone(),
            sql: dialog.sql.clone(),
            created_at_ms: created,
            updated_at_ms: now,
        };
        if let Err(err) = self.store.upsert_saved_query(&saved) {
            if let Some(d) = self.database_ui.save_query_dialog.as_mut() {
                d.error = Some(format!("保存查询失败：{err}"));
            }
            return;
        }
        match self.store.load_saved_queries() {
            Ok(list) => self.database_ui.saved_queries = list,
            Err(_) => {
                if let Some(pos) = self
                    .database_ui
                    .saved_queries
                    .iter()
                    .position(|q| q.id == id)
                {
                    self.database_ui.saved_queries[pos] = saved.clone();
                } else {
                    self.database_ui.saved_queries.push(saved.clone());
                }
            }
        }
        if let Some((cid, tab_idx)) = dialog.origin_tab.clone() {
            if let Some(tab) = self
                .database_ui
                .workspaces
                .get_mut(&cid)
                .and_then(|ws| ws.tabs.get_mut(tab_idx))
            {
                tab.saved_query_id = Some(id.clone());
                tab.saved_query_name = Some(name.clone());
                if dialog.mark_original {
                    tab.original_sql = Some(dialog.sql.clone());
                }
                tab.status_text = format!("已保存命名 SQL「{name}」（未执行、未提交任何事务）");
                tab.status_is_error = false;
            }
        }
        self.database_ui.save_query_dialog = None;
        self.set_notice(
            NoticeKind::Success,
            format!("已保存命名 SQL「{name}」（不执行、不连接数据库）"),
        );
    }

    pub(super) fn db_delete_saved_query(&mut self, id: &str) {
        if let Err(err) = self.store.delete_saved_query(id) {
            self.set_notice(NoticeKind::Warn, format!("删除已保存查询失败：{err}"));
            return;
        }
        self.database_ui.saved_queries.retain(|q| q.id != id);
        for ws in self.database_ui.workspaces.values_mut() {
            for tab in &mut ws.tabs {
                if tab.saved_query_id.as_deref() == Some(id) {
                    tab.saved_query_id = None;
                    tab.saved_query_name = None;
                }
            }
        }
        self.set_notice(
            NoticeKind::Info,
            "已移除已保存查询（仅移除查询库条目，不影响数据库与编辑器）",
        );
    }

    pub(super) fn db_open_csv_dialog(&mut self, cid: &str, tab_idx: usize) {
        let Some(tab) = self
            .database_ui
            .workspaces
            .get(cid)
            .and_then(|ws| ws.tabs.get(tab_idx))
        else {
            return;
        };
        let Some(result) = &tab.last_result else {
            self.set_notice(
                NoticeKind::Info,
                "当前没有可导出的结果；请先运行查询或打开表数据",
            );
            return;
        };
        let default_path = format!(
            "termpier-export-{}.csv",
            result.rows.len().min(MAX_ROW_LIMIT)
        );
        self.database_ui.csv_dialog = Some(CsvDialogUi {
            connection_id: cid.to_string(),
            tab_index: tab_idx,
            path: default_path,
            selected_only: !tab.selected_rows.is_empty(),
            safe_text: true,
            error: None,
            focus: true,
        });
    }

    pub(super) fn db_csv_commit(&mut self) {
        let Some(dialog) = self.database_ui.csv_dialog.clone() else {
            return;
        };
        let Some(tab) = self
            .database_ui
            .workspaces
            .get(&dialog.connection_id)
            .and_then(|ws| ws.tabs.get(dialog.tab_index))
        else {
            return;
        };
        let Some(result) = tab.last_result.clone() else {
            return;
        };
        let rows: Vec<usize> = if dialog.selected_only {
            if tab.selected_rows.is_empty() {
                if let Some(d) = self.database_ui.csv_dialog.as_mut() {
                    d.error = Some("当前未选择任何行；请选择行或改为导出当前结果".to_string());
                }
                return;
            }
            tab.selected_rows.iter().copied().collect()
        } else {
            Vec::new()
        };
        let path = dialog.path.trim();
        if path.is_empty() {
            if let Some(d) = self.database_ui.csv_dialog.as_mut() {
                d.error = Some("请填写 CSV 导出文件路径".to_string());
            }
            return;
        }
        match export_csv_to_file(Path::new(path), &result, &rows, dialog.safe_text) {
            Ok(n) => {
                self.database_ui.csv_dialog = None;
                self.set_notice(
                    NoticeKind::Success,
                    format!("已导出 CSV：{n} 行（原子写入；不含隐藏定位列）"),
                );
            }
            Err(err) => {
                if let Some(d) = self.database_ui.csv_dialog.as_mut() {
                    d.error = Some(err.message);
                }
            }
        }
    }

    pub(super) fn dismiss_database_modal(&mut self) -> bool {
        if self.database_ui.save_query_dialog.take().is_some() {
            return true;
        }
        if self.database_ui.csv_dialog.take().is_some() {
            return true;
        }
        false
    }
}

#[derive(Clone, Debug)]
enum DbUiAction {
    Connect {
        read_only: bool,
    },
    Disconnect,
    NewTab,
    RefreshObjects,
    LoadTable {
        tab_index: usize,
        table: String,
    },
    ExecuteEditor {
        tab_index: usize,
        selection: Option<(usize, usize)>,
        all: bool,
    },
    RunPage {
        tab_index: usize,
        page: usize,
    },
    Cancel {
        tab_index: usize,
    },
    Begin {
        tab_index: usize,
    },
    Commit {
        tab_index: usize,
    },
    Rollback {
        tab_index: usize,
    },
    CheckStatus {
        tab_index: usize,
    },
    ApplyEdit {
        tab_index: usize,
    },
    OpenSaved {
        tab_index: usize,
        saved_id: String,
    },
    DeleteSaved {
        id: String,
    },
    ConfirmTarget {
        tab_index: usize,
    },
    DismissTargetGate {
        tab_index: usize,
    },
    OpenSaveNew {
        tab_index: usize,
    },
    OpenCsv {
        tab_index: usize,
    },
    SaveFromHistory {
        tab_index: usize,
        history_index: usize,
    },
    ClearHistory,
    ToggleHistorySql,
    EditConfig,
}

fn select_db_row(tab: &mut QueryTabUi, result: &QueryResult, row_index: usize) {
    tab.selected_row = Some(row_index);
    tab.edit_draft = edit_draft_from_row(result, row_index);
    tab.edit_preview_open = false;
    tab.edit_message = None;
}

fn edit_has_changes(tab: &QueryTabUi) -> bool {
    let Some(result) = tab.last_result.as_ref() else {
        return false;
    };
    let Some(row_index) = tab.selected_row else {
        return false;
    };
    let Some(original) = result.rows.get(row_index) else {
        return false;
    };
    let Some(draft) = tab.edit_draft.as_ref() else {
        return false;
    };
    result.columns.iter().enumerate().any(|(idx, col)| {
        if !col.editable || idx >= original.len() {
            return false;
        }
        let Some(cell) = draft.cells.get(idx) else {
            return false;
        };
        let new_value = if cell.set_null {
            DbValue::Null
        } else {
            DbValue::from_edit_text(&original[idx], &cell.text, false)
        };
        new_value != original[idx]
    })
}

fn edit_preview_lines(tab: &QueryTabUi) -> Vec<String> {
    let Some(result) = tab.last_result.as_ref() else {
        return Vec::new();
    };
    let Some(row_index) = tab.selected_row else {
        return Vec::new();
    };
    let Some(original) = result.rows.get(row_index) else {
        return Vec::new();
    };
    let Some(draft) = tab.edit_draft.as_ref() else {
        return Vec::new();
    };
    let Some(edit) = result.edit.as_ref() else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    lines.push(format!(
        "最终目标：本地 SQLite · 表 {} · Schema {}",
        edit.table, SQLITE_SCHEMA_NAME
    ));
    let locator = match &edit.identity {
        RowIdentity::Rowid { column_index } => format!(
            "rowid = {}",
            original
                .get(*column_index)
                .map(|v| v.grid_text())
                .unwrap_or_else(|| "?".to_string())
        ),
        RowIdentity::PrimaryKey { column_indices } => column_indices
            .iter()
            .map(|i| format!("{} = {}", result.columns[*i].name, original[*i].grid_text()))
            .collect::<Vec<_>>()
            .join(" AND "),
    };
    lines.push(format!(
        "行的定位条件：{locator}；并要求原行所有已显示基表列仍保持快照值"
    ));
    let mut changes = Vec::new();
    for (idx, col) in result.columns.iter().enumerate() {
        if !col.editable || idx >= original.len() {
            continue;
        }
        let Some(cell) = draft.cells.get(idx) else {
            continue;
        };
        let new_value = if cell.set_null {
            DbValue::Null
        } else {
            DbValue::from_edit_text(&original[idx], &cell.text, false)
        };
        if new_value != original[idx] {
            changes.push(format!(
                "{}：{} → {}",
                col.name,
                original[idx].grid_text(),
                new_value.grid_text()
            ));
        }
    }
    if changes.is_empty() {
        lines.push("改动：尚未修改任何单元格".to_string());
    } else {
        lines.push(format!("改动：{}", changes.join("；")));
    }
    lines.push(if tab.in_transaction {
        "提交方式：当前未提交事务；应用后需 COMMIT 才落库，或 ROLLBACK 撤销".to_string()
    } else {
        "提交方式：自动提交模式（UPDATE 与保存点释放即提交）".to_string()
    });
    lines.push("异常处理：影响 0 行视为原行已变化，不覆盖，保留当前草稿".to_string());
    lines
}

impl TermPierApp {
    fn db_action_apply(&mut self, action: DbUiAction, cfg: &DbConfig) {
        match action {
            DbUiAction::Connect { read_only } => self.db_connect(cfg, read_only),
            DbUiAction::Disconnect => self.db_disconnect(&cfg.id),
            DbUiAction::NewTab => self.db_new_query_tab(&cfg.id),
            DbUiAction::RefreshObjects => self.db_refresh_objects(&cfg.id),
            DbUiAction::LoadTable { tab_index, table } => {
                self.db_load_table(&cfg.id, tab_index, &table)
            }
            DbUiAction::ExecuteEditor {
                tab_index,
                selection,
                all,
            } => self.db_execute_editor(&cfg.id, tab_index, selection, all),
            DbUiAction::RunPage { tab_index, page } => self.db_run_page(&cfg.id, tab_index, page),
            DbUiAction::Cancel { tab_index } => self.db_cancel_tab(&cfg.id, tab_index),
            DbUiAction::Begin { tab_index } => {
                self.db_transaction_action(&cfg.id, tab_index, DbTxAction::Begin)
            }
            DbUiAction::Commit { tab_index } => {
                self.db_transaction_action(&cfg.id, tab_index, DbTxAction::Commit)
            }
            DbUiAction::Rollback { tab_index } => {
                self.db_transaction_action(&cfg.id, tab_index, DbTxAction::Rollback)
            }
            DbUiAction::CheckStatus { tab_index } => self.db_check_status(&cfg.id, tab_index),
            DbUiAction::ApplyEdit { tab_index } => self.db_apply_edit(&cfg.id, tab_index),
            DbUiAction::OpenSaved {
                tab_index,
                saved_id,
            } => self.db_open_saved_query(&cfg.id, tab_index, &saved_id),
            DbUiAction::DeleteSaved { id } => self.db_delete_saved_query(&id),
            DbUiAction::ConfirmTarget { tab_index } => {
                self.db_confirm_saved_target(&cfg.id, tab_index)
            }
            DbUiAction::DismissTargetGate { tab_index } => {
                self.db_dismiss_target_gate(&cfg.id, tab_index)
            }
            DbUiAction::OpenSaveNew { tab_index } => {
                self.db_open_save_dialog_new(&cfg.id, tab_index, None)
            }
            DbUiAction::OpenCsv { tab_index } => self.db_open_csv_dialog(&cfg.id, tab_index),
            DbUiAction::SaveFromHistory {
                tab_index,
                history_index,
            } => self.db_open_save_dialog_new(&cfg.id, tab_index, Some(history_index)),
            DbUiAction::ClearHistory => {
                self.database_ui.history.clear();
                self.set_notice(
                    NoticeKind::Info,
                    "已清除本次会话的执行历史（本就不跨启动保存）",
                );
            }
            DbUiAction::ToggleHistorySql => {
                self.database_ui.record_history_sql = !self.database_ui.record_history_sql;
            }
            DbUiAction::EditConfig => self.open_db_dialog(Some(cfg.id.clone()), None),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_database_workspace_ui(
    ui: &mut Ui,
    p: &Palette,
    cfg: &DbConfig,
    ws: &mut DbWorkspaceUi,
    saved_queries: &[SavedQuery],
    history: &[QueryHistoryUi],
    record_sql: bool,
    actions: &mut Vec<DbUiAction>,
) {
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        let _ = chip(ui, p, "数据库 · 独立分组 · 本地 SQLite", p.ok, p.ok_soft);
        ui.label(RichText::new(&cfg.name).font(font_bold(15.0)).color(p.text));
        ui.label(
            RichText::new(format!(
                "本地文件 {} · Schema {}",
                cfg.database, SQLITE_SCHEMA_NAME
            ))
            .font(font_mono(10.4))
            .color(p.text_muted),
        );
        if ws.connecting {
            let _ = chip(ui, p, "连接中…", p.warn, p.warn_soft);
        } else if ws.connected {
            let _ = chip(
                ui,
                p,
                if ws.read_only {
                    "已连接 · 只读连接（写入被拒绝）"
                } else {
                    "已连接 SQLite（可写）"
                },
                if ws.read_only { p.warn } else { p.ok },
                if ws.read_only { p.warn_soft } else { p.ok_soft },
            );
        } else {
            let _ = chip(ui, p, "未连接", p.text_muted, p.surface);
        }
        if !ws.connected && !ws.connecting {
            if primary_button(ui, p, "连接 SQLite").clicked() {
                actions.push(DbUiAction::Connect { read_only: false });
            }
            if secondary_button(ui, p, "只读连接").clicked() {
                actions.push(DbUiAction::Connect { read_only: true });
            }
            if secondary_button(ui, p, "编辑配置").clicked() {
                actions.push(DbUiAction::EditConfig);
            }
        }
        if ws.connected && secondary_button(ui, p, "断开").clicked() {
            actions.push(DbUiAction::Disconnect);
        }
    });
    ui.label(
        RichText::new("手动连接 · 不自动扫描 · 不自动连接 · 不占用 SSH 会话；B06 仅打开已存在的本地 SQLite 文件，不创建数据库文件，不自动 sudo。")
            .font(font_ui(10.2))
            .color(p.text_muted),
    );
    if let Some(err) = &ws.connection_error {
        ui.add(
            egui::Label::new(
                RichText::new(format!(
                    "SQLite 连接失败（{}）：{}",
                    err.label(),
                    err.message
                ))
                .font(font_ui(11.0))
                .color(p.danger),
            )
            .wrap_mode(egui::TextWrapMode::Wrap),
        );
    }
    ui.add_space(4.0);
    ui.separator();
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_width(205.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("对象浏览（表 → 列）")
                        .font(font_bold(11.6))
                        .color(p.text),
                );
                if ui
                    .add_enabled(
                        ws.connected && !ws.connecting,
                        egui::Button::new("刷新对象"),
                    )
                    .clicked()
                {
                    actions.push(DbUiAction::RefreshObjects);
                }
            });
            if !ws.connected && !ws.connecting {
                ui.label(
                    RichText::new("尚未连接：连接前不读取文件、不扫描对象。")
                        .font(font_ui(10.2))
                        .color(p.text_muted),
                );
            } else if ws.connecting {
                ui.label(
                    RichText::new("正在打开 SQLite 会话…")
                        .font(font_ui(10.2))
                        .color(p.text_muted),
                );
            }
            if let Some(browse) = ws.browse.as_ref() {
                if let Some(err) = &browse.objects_error {
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!(
                                "对象不可用（{}）：{}",
                                err.label(),
                                err.message
                            ))
                            .font(font_ui(10.2))
                            .color(p.danger),
                        )
                        .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                }
                if let Some(tree) = &browse.objects {
                    if tree.tables.is_empty() {
                        ui.label(
                            RichText::new("无对象（已连接；sqlite_master 没有表或视图）")
                                .font(font_ui(10.2))
                                .color(p.text_muted),
                        );
                    } else {
                        for table in &tree.tables {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(if table.is_view { "◈" } else { "▦" })
                                        .font(font_ui(10.4))
                                        .color(p.text_muted),
                                );
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(&table.name)
                                                .font(font_ui(11.0))
                                                .color(p.accent_text),
                                        )
                                        .frame(false),
                                    )
                                    .clicked()
                                {
                                    actions.push(DbUiAction::LoadTable {
                                        tab_index: ws
                                            .active_tab
                                            .min(ws.tabs.len().saturating_sub(1)),
                                        table: table.name.clone(),
                                    });
                                }
                            });
                            for col in &table.columns {
                                ui.label(
                                    RichText::new(format!(
                                        "   {} · {}{}",
                                        col.name,
                                        if col.decl_type.is_empty() {
                                            "ANY"
                                        } else {
                                            &col.decl_type
                                        },
                                        if col.primary_key { " · PK" } else { "" }
                                    ))
                                    .font(font_mono(9.4))
                                    .color(p.text_muted),
                                );
                            }
                        }
                    }
                }
            }
            ui.add_space(8.0);
            ui.separator();
            ui.label(
                RichText::new("已保存查询")
                    .font(font_bold(11.6))
                    .color(p.text),
            );
            if saved_queries.is_empty() {
                ui.label(
                    RichText::new("尚未保存命名 SQL；保存不会执行。")
                        .font(font_ui(10.2))
                        .color(p.text_muted),
                );
            }
            for q in saved_queries {
                ui.horizontal(|ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(&q.name)
                                    .font(font_ui(10.8))
                                    .color(p.accent_text),
                            )
                            .frame(false),
                        )
                        .clicked()
                    {
                        actions.push(DbUiAction::OpenSaved {
                            tab_index: ws.active_tab.min(ws.tabs.len().saturating_sub(1)),
                            saved_id: q.id.clone(),
                        });
                    }
                    if ui.small_button("移除").clicked() {
                        actions.push(DbUiAction::DeleteSaved { id: q.id.clone() });
                    }
                });
                ui.add(
                    egui::Label::new(
                        RichText::new(format!(
                            "   {} · {}",
                            q.connection_name,
                            target_label(&q.connection_name, &q.database, &q.schema)
                        ))
                        .font(font_ui(9.4))
                        .color(p.text_faint),
                    )
                    .wrap_mode(egui::TextWrapMode::Wrap),
                );
            }
        });
        ui.separator();
        ui.vertical(|ui| {
            ui.set_width((ui.available_width() - 10.0).max(420.0));
            ui.horizontal_wrapped(|ui| {
                let active = ws.active_tab.min(ws.tabs.len().saturating_sub(1));
                for (idx, tab) in ws.tabs.iter().enumerate() {
                    let selected = idx == active;
                    if ui
                        .selectable_label(
                            selected,
                            RichText::new(&tab.name).font(if selected {
                                font_bold(11.4)
                            } else {
                                font_ui(11.4)
                            }),
                        )
                        .clicked()
                    {
                        ws.active_tab = idx;
                    }
                }
                if secondary_button(ui, p, "＋ 查询").clicked() {
                    actions.push(DbUiAction::NewTab);
                }
                ui.label(
                    RichText::new(format!(
                        "查询页 {} 个 · 各自独立 SQLite 连接/事务",
                        ws.tabs.len()
                    ))
                    .font(font_ui(10.0))
                    .color(p.text_muted),
                );
            });
            let active = ws.active_tab.min(ws.tabs.len().saturating_sub(1));
            let connected = ws.connected;
            let read_only = ws.read_only;
            if let Some(tab) = ws.tabs.get_mut(active) {
                render_db_query_tab(
                    ui, p, cfg, connected, read_only, tab, active, history, record_sql, actions,
                );
            }
        });
    });
}

#[allow(clippy::too_many_arguments)]
fn render_db_query_tab(
    ui: &mut Ui,
    p: &Palette,
    cfg: &DbConfig,
    connected: bool,
    read_only: bool,
    tab: &mut QueryTabUi,
    tab_index: usize,
    history: &[QueryHistoryUi],
    record_sql: bool,
    actions: &mut Vec<DbUiAction>,
) {
    let editor_id = Id::new(("tp_db_sql_editor", tab.id));
    let state = egui::TextEdit::load_state(ui.ctx(), editor_id);
    let cursor_range = state.and_then(|s| s.cursor.char_range());
    let cursor_char = cursor_range.map(|r| r.primary.index).unwrap_or(0);
    let selection = cursor_range.and_then(|r| {
        let [a, b] = r.sorted();
        if a.index < b.index {
            Some((a.index, b.index))
        } else {
            None
        }
    });
    let can_send = connected
        && tab.session_open()
        && !tab.busy()
        && !tab.commit_unknown
        && tab.target_gate.is_none();
    let mut restore_original = false;
    ui.horizontal_wrapped(|ui| {
        let run_label = if selection.is_some() {
            "运行选区"
        } else {
            "运行当前"
        };
        if ui
            .add_enabled(can_send, egui::Button::new(run_label))
            .clicked()
        {
            actions.push(DbUiAction::ExecuteEditor {
                tab_index,
                selection: selection.or(Some((cursor_char, cursor_char))),
                all: false,
            });
        }
        if ui
            .add_enabled(can_send, egui::Button::new("运行全部"))
            .clicked()
        {
            actions.push(DbUiAction::ExecuteEditor {
                tab_index,
                selection: None,
                all: true,
            });
        }
        if ui
            .add_enabled(tab.running_query(), egui::Button::new("停止"))
            .clicked()
        {
            actions.push(DbUiAction::Cancel { tab_index });
        }
        ui.separator();
        let tx_can = connected
            && tab.session_open()
            && !tab.busy()
            && tab.target_gate.is_none()
            && !tab.commit_unknown;
        if !tab.in_transaction {
            if ui
                .add_enabled(tx_can, egui::Button::new("开始事务"))
                .clicked()
            {
                actions.push(DbUiAction::Begin { tab_index });
            }
        } else {
            if ui
                .add_enabled(tx_can, egui::Button::new("COMMIT"))
                .clicked()
            {
                actions.push(DbUiAction::Commit { tab_index });
            }
            if ui
                .add_enabled(tx_can, egui::Button::new("ROLLBACK"))
                .clicked()
            {
                actions.push(DbUiAction::Rollback { tab_index });
            }
        }
        if tab.commit_unknown
            && ui
                .add_enabled(
                    connected && tab.session_open() && !tab.busy() && tab.target_gate.is_none(),
                    egui::Button::new("核对会话状态"),
                )
                .clicked()
        {
            actions.push(DbUiAction::CheckStatus { tab_index });
        }
        ui.separator();
        if ui.button("保存查询…").clicked() {
            actions.push(DbUiAction::OpenSaveNew { tab_index });
        }
        if tab.saved_query_id.is_some() && ui.button("保存修改").clicked() {
            actions.push(DbUiAction::OpenSaveNew { tab_index });
        }
        let can_restore = tab
            .original_sql
            .as_ref()
            .is_some_and(|original| *original != tab.editor_sql);
        if ui
            .add_enabled(can_restore, egui::Button::new("恢复原文"))
            .clicked()
        {
            restore_original = true;
        }
        if ui
            .add_enabled(tab.last_result.is_some(), egui::Button::new("导出 CSV…"))
            .clicked()
        {
            actions.push(DbUiAction::OpenCsv { tab_index });
        }
    });
    if restore_original {
        if let Some(original) = tab.original_sql.clone() {
            tab.editor_sql = original;
            tab.status_text = "已恢复原文（仅恢复编辑器文本，不执行）".to_string();
            tab.status_is_error = false;
        }
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(format!(
                "目标：{} · 本地文件 {} · Schema {} · {}",
                cfg.name,
                cfg.database,
                SQLITE_SCHEMA_NAME,
                if read_only {
                    "只读连接"
                } else {
                    "可写连接"
                }
            ))
            .font(font_ui(10.2))
            .color(p.text_muted),
        );
        let _ = chip(
            ui,
            p,
            if tab.commit_unknown {
                "事务：提交结果未知，请核对（不自动重发）"
            } else if tab.in_transaction {
                "事务：未提交（需 COMMIT / ROLLBACK）"
            } else {
                "事务：自动提交模式（应用即提交）"
            },
            if tab.commit_unknown {
                p.warn
            } else {
                p.text_muted
            },
            p.surface,
        );
        if let Some(saved) = &tab.saved_query_name {
            ui.label(
                RichText::new(format!("已保存查询：{saved}"))
                    .font(font_ui(10.0))
                    .color(p.accent_text),
            );
        }
        if !tab.session_open() && connected {
            ui.label(
                RichText::new("查询页会话尚未就绪；稍候或查看连接状态")
                    .font(font_ui(10.0))
                    .color(p.warn),
            );
        } else if !connected && tab.session.is_none() {
            ui.label(
                RichText::new("未连接：可编辑/保存 SQL，运行与事务操作禁用")
                    .font(font_ui(10.0))
                    .color(p.warn),
            );
        }
    });
    if let Some(gate) = tab.target_gate.clone() {
        Frame::new()
            .fill(p.warn_soft)
            .stroke(Stroke::new(1.0, p.warn))
            .corner_radius(CornerRadius::same(6))
            .inner_margin(Margin::same(8))
            .show(ui, |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(gate.reason.clone())
                            .font(font_ui(10.8))
                            .color(p.text),
                    )
                    .wrap_mode(egui::TextWrapMode::Wrap),
                );
                ui.label(
                    RichText::new(format!("保存目标：{}", gate.saved_target))
                        .font(font_ui(10.2))
                        .color(p.text_muted),
                );
                ui.horizontal(|ui| {
                    let confirm_label = if gate.exists {
                        "确认切换目标"
                    } else {
                        "确认使用当前目标"
                    };
                    if ui.button(confirm_label).clicked() {
                        actions.push(DbUiAction::ConfirmTarget { tab_index });
                    }
                    if ui.button("取消").clicked() {
                        actions.push(DbUiAction::DismissTargetGate { tab_index });
                    }
                });
            });
    }
    if tab.commit_unknown {
        Frame::new()
            .fill(p.warn_soft)
            .stroke(Stroke::new(1.0, p.warn))
            .corner_radius(CornerRadius::same(6))
            .inner_margin(Margin::same(8))
            .show(ui, |ui| {
                if let Some(msg) = &tab.commit_unknown_message {
                    ui.add(
                        egui::Label::new(RichText::new(msg).font(font_ui(11.0)).color(p.text))
                            .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                }
                ui.label(
                    RichText::new("请核对数据库实际数据后再决定下一步；应用不会自动重发 COMMIT。")
                        .font(font_ui(10.2))
                        .color(p.text_muted),
                );
            });
    }
    Frame::new()
        .fill(p.input_bg)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(6))
        .show(ui, |ui| {
            ScrollArea::vertical()
                .id_salt(("tp_db_editor_scroll", tab.id))
                .max_height(96.0)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut tab.editor_sql)
                            .id(editor_id)
                            .code_editor()
                            .desired_width(f32::INFINITY)
                            .desired_rows(6)
                            .font(egui::TextStyle::Monospace)
                            .hint_text("输入 SQLite SQL（Ctrl+Enter 不自动执行；选区优先，否则执行光标所在语句）"),
                    );
                });
        });
    if !tab.status_text.is_empty() {
        ui.add(
            egui::Label::new(RichText::new(&tab.status_text).font(font_ui(10.8)).color(
                if tab.status_is_error {
                    p.danger
                } else {
                    p.text
                },
            ))
            .wrap_mode(egui::TextWrapMode::Wrap),
        );
    }
    ui.horizontal(|ui| {
        for (kind, label) in [
            (DbResultTab::Results, "结果"),
            (DbResultTab::Messages, "消息"),
            (DbResultTab::History, "执行记录"),
        ] {
            let selected = tab.result_tab == kind;
            if ui
                .selectable_label(
                    selected,
                    RichText::new(label).font(if selected {
                        font_bold(11.0)
                    } else {
                        font_ui(11.0)
                    }),
                )
                .clicked()
            {
                tab.result_tab = kind;
            }
        }
        if let Some(result) = &tab.last_result {
            ui.label(
                RichText::new(format!(
                    "{} 行 · {} ms · 上限 {} 行{}",
                    result.rows.len(),
                    result.elapsed_ms,
                    result.row_limit,
                    if result.has_more {
                        " · 还有更多行（已截断）"
                    } else {
                        ""
                    }
                ))
                .font(font_ui(10.2))
                .color(p.text_muted),
            );
        }
    });
    ui.separator();
    match tab.result_tab {
        DbResultTab::Results => render_db_results(ui, p, tab, tab_index, read_only, actions),
        DbResultTab::Messages => {
            ui.label(RichText::new("消息").font(font_bold(11.0)).color(p.text));
            if tab.status_text.is_empty() {
                ui.label(
                    RichText::new("（尚无执行消息）")
                        .font(font_ui(10.6))
                        .color(p.text_muted),
                );
            } else {
                ui.add(
                    egui::Label::new(RichText::new(&tab.status_text).font(font_ui(11.0)).color(
                        if tab.status_is_error {
                            p.danger
                        } else {
                            p.text
                        },
                    ))
                    .wrap_mode(egui::TextWrapMode::Wrap),
                );
            }
            ui.label(
                RichText::new(format!(
                    "执行页：{} · 目标：{}",
                    tab.name,
                    target_label(&cfg.name, &cfg.database, SQLITE_SCHEMA_NAME)
                ))
                .font(font_ui(10.2))
                .color(p.text_muted),
            );
            ui.label(
                RichText::new("错误/取消/超时的语句可从「执行记录」回填编辑器后修订再运行。")
                    .font(font_ui(10.2))
                    .color(p.text_muted),
            );
            if let Some(err) = tab.session.as_ref().and_then(|s| s.error.as_ref()) {
                ui.label(
                    RichText::new(format!("会话错误（{}）：{}", err.label(), err.message))
                        .font(font_ui(10.4))
                        .color(p.danger),
                );
            }
        }
        DbResultTab::History => {
            render_db_history(ui, p, history, record_sql, tab, tab_index, actions)
        }
    }
}

fn render_db_results(
    ui: &mut Ui,
    p: &Palette,
    tab: &mut QueryTabUi,
    tab_index: usize,
    read_only: bool,
    actions: &mut Vec<DbUiAction>,
) {
    let Some(result) = tab.last_result.clone() else {
        ui.label(
            RichText::new("尚无结果。点击对象树中的表查看数据，或输入 SQL 后运行。")
                .font(font_ui(10.8))
                .color(p.text_muted),
        );
        return;
    };
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new("分页/每页上限：")
                .font(font_ui(10.2))
                .color(p.text_muted),
        );
        for size in PAGE_SIZES {
            let selected = tab.page_size == size;
            if ui
                .selectable_label(
                    selected,
                    RichText::new(format!("每页 {size}")).font(font_ui(10.2)),
                )
                .clicked()
                && tab.page_size != size
            {
                tab.page_size = size;
                tab.page_index = 0;
                actions.push(DbUiAction::RunPage { tab_index, page: 0 });
            }
        }
        if ui
            .add_enabled(
                tab.page_index > 0 && !tab.busy(),
                egui::Button::new("上一页"),
            )
            .clicked()
        {
            actions.push(DbUiAction::RunPage {
                tab_index,
                page: tab.page_index.saturating_sub(1),
            });
        }
        if ui
            .add_enabled(tab.has_more && !tab.busy(), egui::Button::new("下一页"))
            .clicked()
        {
            actions.push(DbUiAction::RunPage {
                tab_index,
                page: tab.page_index + 1,
            });
        }
        ui.label(
            RichText::new(format!(
                "第 {} 页 · 上限 {} 行",
                tab.page_index + 1,
                result.row_limit
            ))
            .font(font_ui(10.2))
            .color(p.text_muted),
        );
        if read_only {
            let _ = chip(
                ui,
                p,
                "只读连接：UPDATE/INSERT 会被 SQLite 拒绝",
                p.warn,
                p.warn_soft,
            );
        }
    });
    let visible: Vec<usize> = result.visible_column_indexes();
    if result.rows.is_empty() {
        ui.label(
            RichText::new("查询成功，返回 0 行（结果集为空）。")
                .font(font_ui(10.8))
                .color(p.text_muted),
        );
    } else {
        ui.horizontal_wrapped(|ui| {
            if ui.small_button("全选").clicked() {
                tab.selected_rows = (0..result.rows.len()).collect();
            }
            if ui.small_button("清除选区").clicked() {
                tab.selected_rows.clear();
            }
            ui.label(
                RichText::new(format!(
                    "已选 {} 行（仅供 CSV 导出；单击行选择编辑对象）",
                    tab.selected_rows.len()
                ))
                .font(font_ui(10.0))
                .color(p.text_muted),
            );
        });
        let selected_for_ui = tab.selected_row;
        ScrollArea::both()
            .id_salt(("tp_db_grid", tab.id, tab.page_index))
            .max_height(105.0)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [24.0, 18.0],
                        egui::Label::new(
                            RichText::new("选").font(font_ui(9.6)).color(p.text_muted),
                        ),
                    );
                    ui.add_sized(
                        [52.0, 18.0],
                        egui::Label::new(
                            RichText::new("行").font(font_ui(9.6)).color(p.text_muted),
                        ),
                    );
                    for ci in &visible {
                        ui.add_sized(
                            [128.0, 18.0],
                            egui::Label::new(
                                RichText::new(&result.columns[*ci].name)
                                    .font(font_bold(10.2))
                                    .color(p.text_muted),
                            ),
                        );
                    }
                });
                for (ri, row) in result.rows.iter().enumerate() {
                    ui.horizontal(|ui| {
                        let selected_csv = tab.selected_rows.contains(&ri);
                        if ui
                            .small_button(if selected_csv { "☑" } else { "☐" })
                            .clicked()
                        {
                            if selected_csv {
                                tab.selected_rows.remove(&ri);
                            } else {
                                tab.selected_rows.insert(ri);
                            }
                        }
                        let is_selected = selected_for_ui == Some(ri);
                        if ui
                            .selectable_label(
                                is_selected,
                                RichText::new(format!("行 {}", ri + 1)).font(font_ui(10.0)),
                            )
                            .clicked()
                        {
                            select_db_row(tab, &result, ri);
                        }
                        for ci in &visible {
                            let value = row.get(*ci).map(|v| v.grid_text()).unwrap_or_default();
                            let truncated: String = value.chars().take(80).collect();
                            if ui
                                .selectable_label(
                                    is_selected,
                                    RichText::new(truncated).font(font_mono(9.6)),
                                )
                                .clicked()
                            {
                                select_db_row(tab, &result, ri);
                            }
                        }
                    });
                }
            });
    }
    ui.add_space(4.0);
    if result.edit.is_none() {
        ui.add(
            egui::Label::new(
                RichText::new(format!(
                    "行编辑已禁用：{}",
                    result.read_only_reason.clone().unwrap_or_else(|| {
                        "结果没有可靠唯一标识（主键/rowid），仅只读".to_string()
                    })
                ))
                .font(font_ui(10.6))
                .color(p.warn),
            )
            .wrap_mode(egui::TextWrapMode::Wrap),
        );
    } else if tab.selected_row.is_none() {
        ui.label(
            RichText::new(
                "行编辑：单击结果中的一行后进入受控编辑；仅含可靠主键/rowid 的结果可编辑。",
            )
            .font(font_ui(10.2))
            .color(p.text_muted),
        );
    } else if let Some(row_index) = tab.selected_row {
        if tab.edit_draft.is_none() {
            tab.edit_draft = edit_draft_from_row(&result, row_index);
        }
        let editable_cols: Vec<(usize, DbColumn)> = result
            .columns
            .iter()
            .enumerate()
            .filter(|(idx, c)| c.editable && !c.hidden && *idx < result.columns.len())
            .map(|(i, c)| (i, c.clone()))
            .collect();
        Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(6))
            .inner_margin(Margin::same(8))
            .show(ui, |ui| {
                ui.label(RichText::new(format!("编辑所选行（第 {} 行）· 表 {}", row_index + 1, result.edit.as_ref().map(|e| e.table.as_str()).unwrap_or("?"))).font(font_bold(11.0)).color(p.text));
                ui.label(RichText::new("先改本地草稿 → 预览修改 → 应用修改；冲突时不会覆盖且保留草稿。").font(font_ui(10.0)).color(p.text_muted));
                if let Some(draft) = tab.edit_draft.as_mut() {
                    for (ci, col) in &editable_cols {
                        if let Some(cell) = draft.cells.get_mut(*ci) {
                            ui.horizontal(|ui| {
                                ui.add_sized([110.0, 22.0], egui::Label::new(RichText::new(&col.name).font(font_mono(10.0)).color(p.text)));
                                ui.add(egui::TextEdit::singleline(&mut cell.text).id(Id::new(("tp_db_edit_cell", tab.id, row_index, *ci))).desired_width(260.0).font(egui::TextStyle::Monospace));
                                ui.checkbox(&mut cell.set_null, "NULL");
                            });
                        }
                    }
                }
                ui.horizontal(|ui| {
                    if ui.button("预览修改").clicked() {
                        tab.edit_preview_open = !tab.edit_preview_open;
                    }
                    let can_apply = !tab.busy() && !tab.commit_unknown && tab.session_open() && edit_has_changes(tab);
                    if ui.add_enabled(can_apply, egui::Button::new("应用修改")).clicked() {
                        actions.push(DbUiAction::ApplyEdit { tab_index });
                    }
                    if tab.edit_preview_open || edit_has_changes(tab) {
                        let _ = chip(ui, p, if tab.in_transaction { "待提交（事务内）" } else { "自动提交模式" }, p.text_muted, p.surface);
                    }
                });
                if let Some(msg) = &tab.edit_message {
                    ui.add(
                        egui::Label::new(
                            RichText::new(&msg.text)
                                .font(font_ui(10.4))
                                .color(if msg.ok { p.ok } else { p.danger }),
                        )
                        .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                }
                if tab.edit_preview_open || edit_has_changes(tab) {
                    for line in edit_preview_lines(tab) {
                        ui.add(
                            egui::Label::new(RichText::new(line).font(font_ui(10.0)).color(p.text_muted))
                                .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                    }
                }
                if tab.in_transaction && !tab.commit_unknown {
                    ui.label(RichText::new("当前事务尚未提交：应用修改只进入事务；COMMIT 后才落库，ROLLBACK 可撤销。").font(font_ui(10.0)).color(p.warn));
                }
                if read_only {
                    ui.label(RichText::new("只读连接：点击应用会被 SQLite 拒绝（不会修改数据，草稿保留）。").font(font_ui(10.0)).color(p.warn));
                }
            });
    }
}

fn render_db_history(
    ui: &mut Ui,
    p: &Palette,
    history: &[QueryHistoryUi],
    record_sql: bool,
    tab: &mut QueryTabUi,
    tab_index: usize,
    actions: &mut Vec<DbUiAction>,
) {
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(format!(
                "本会话执行历史：{} / {}",
                history.len(),
                QUERY_HISTORY_LIMIT
            ))
            .font(font_bold(11.0))
            .color(p.text),
        );
        if ui
            .button(if record_sql {
                "原文记录：开（点击关闭）"
            } else {
                "原文记录：关（点击开启）"
            })
            .clicked()
        {
            actions.push(DbUiAction::ToggleHistorySql);
        }
        if ui
            .add_enabled(!history.is_empty(), egui::Button::new("清除历史"))
            .clicked()
        {
            actions.push(DbUiAction::ClearHistory);
        }
    });
    ui.label(
        RichText::new(
            "仅当前会话、最多 50 条、默认不跨启动；不记录结果集与参数值。关闭原文后仅剩摘要。",
        )
        .font(font_ui(10.0))
        .color(p.text_muted),
    );
    if history.is_empty() {
        ui.label(
            RichText::new("尚无执行记录；运行选区/当前语句后在此查看，可从历史保存为已保存查询。")
                .font(font_ui(10.6))
                .color(p.text_muted),
        );
        return;
    }
    ScrollArea::vertical()
        .id_salt(("tp_db_history", tab.id))
        .max_height(250.0)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (idx, entry) in history.iter().enumerate().rev() {
                Frame::new()
                    .fill(p.surface)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::same(7))
                    .show(ui, |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!(
                                    "{} · {} · {} · {} ms",
                                    clock_utc(entry.at_ms),
                                    entry.status.label(),
                                    target_label(
                                        &entry.connection_name,
                                        &entry.database,
                                        &entry.schema
                                    ),
                                    entry.elapsed_ms
                                ))
                                .font(font_ui(10.2))
                                .color(
                                    if entry.status == HistoryStatusUi::Success {
                                        p.ok
                                    } else if entry.status == HistoryStatusUi::Cancelled {
                                        p.warn
                                    } else {
                                        p.danger
                                    },
                                ),
                            )
                            .wrap_mode(egui::TextWrapMode::Wrap),
                        );
                        ui.label(
                            RichText::new(format!(
                                "影响 {} 行 · 结果 {} · {}",
                                entry.affected_rows,
                                entry
                                    .row_count
                                    .map(|n| n.to_string())
                                    .unwrap_or_else(|| "不适用".to_string()),
                                entry.sql.chars().take(700).collect::<String>()
                            ))
                            .font(font_mono(9.6))
                            .color(p.text),
                        );
                        if let Some(err) = &entry.error {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("错误：{err}"))
                                        .font(font_ui(10.0))
                                        .color(p.danger),
                                )
                                .wrap_mode(egui::TextWrapMode::Wrap),
                            );
                        }
                        if entry.sql.is_empty() {
                            ui.label(
                                RichText::new("（原文未记录；仅剩摘要）")
                                    .font(font_ui(10.0))
                                    .color(p.text_muted),
                            );
                        }
                        ui.horizontal(|ui| {
                            if ui
                                .add_enabled(!entry.sql.is_empty(), egui::Button::new("回填编辑器"))
                                .clicked()
                            {
                                tab.editor_sql = entry.sql.clone();
                                tab.status_text = format!(
                                    "已从执行记录回填当时原文（{}）到编辑器；未执行，可修订后运行",
                                    clock_utc(entry.at_ms)
                                );
                                tab.status_is_error = false;
                            }
                            if ui
                                .add_enabled(!entry.sql.is_empty(), egui::Button::new("保存为查询"))
                                .clicked()
                            {
                                actions.push(DbUiAction::SaveFromHistory {
                                    tab_index,
                                    history_index: idx,
                                });
                            }
                        });
                    });
                ui.add_space(3.0);
            }
        });
}

impl TermPierApp {
    pub(super) fn database_sqlite_workspace(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        area: Rect,
        cfg: &DbConfig,
    ) {
        self.database_ui.ensure_workspace(&cfg.id);
        let mut ws = self
            .database_ui
            .workspaces
            .remove(&cfg.id)
            .expect("workspace ensured");
        let saved = self.database_ui.saved_queries.clone();
        let history = self.database_ui.history.clone();
        let record_sql = self.database_ui.record_history_sql;
        let mut actions: Vec<DbUiAction> = Vec::new();
        let inner = Rect::from_min_max(
            Pos2::new(area.left() + 10.0, area.top()),
            Pos2::new(area.right() - 8.0, area.bottom()),
        );
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(inner)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(inner);
                ui.set_width((inner.width() - 8.0).max(520.0));
                ScrollArea::vertical()
                    .id_salt(("tp_db_workspace_scroll", cfg.id.clone()))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        render_database_workspace_ui(
                            ui,
                            p,
                            cfg,
                            &mut ws,
                            &saved,
                            &history,
                            record_sql,
                            &mut actions,
                        );
                    });
            },
        );
        self.database_ui.workspaces.insert(cfg.id.clone(), ws);
        for action in actions {
            self.db_action_apply(action, cfg);
        }
    }

    pub(super) fn show_database_modals(&mut self, ctx: &egui::Context, p: &Palette) {
        if let Some(mut dialog) = self.database_ui.save_query_dialog.take() {
            let mut cancel = false;
            let mut save = false;
            let mut overwrite = false;
            let is_edit = dialog.editing_id.is_some();
            let duplicate = self.database_ui.saved_queries.iter().any(|q| {
                q.name == dialog.name.trim() && Some(q.id.as_str()) != dialog.editing_id.as_deref()
            });
            egui::Window::new(if is_edit {
                "保存修改 · 已保存查询"
            } else {
                "保存命名 SQL"
            })
            .id(Id::new("tp_db_save_query_dialog"))
            .order(egui::Order::Foreground)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_width(540.0);
                ui.label(RichText::new(&dialog.origin).font(font_ui(10.8)).color(p.text_muted));
                ui.label(
                    RichText::new(format!(
                        "目标：{} · 本地文件 {} · Schema {}",
                        dialog.connection_name, dialog.database, dialog.schema
                    ))
                    .font(font_ui(10.6))
                    .color(p.text),
                );
                ui.add_space(5.0);
                ui.label(RichText::new("查询名称").font(font_ui(11.0)).color(p.text_muted));
                let name_id = Id::new("tp_db_save_query_name");
                let name_response = ui.add(
                    egui::TextEdit::singleline(&mut dialog.name)
                        .id(name_id)
                        .desired_width(f32::INFINITY)
                        .hint_text("例如：待处理订单"),
                );
                if dialog.focus {
                    name_response.request_focus();
                    dialog.focus = false;
                }
                ui.add_space(4.0);
                ui.label(RichText::new("SQL 原文（保存不执行、不连接数据库、不提交事务）").font(font_ui(11.0)).color(p.text_muted));
                egui::ScrollArea::vertical()
                    .id_salt("tp_db_save_preview_scroll")
                    .max_height(150.0)
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(if dialog.sql.is_empty() {
                                "（SQL 为空：仍可保存空文本，但运行前需补充）".to_string()
                            } else {
                                dialog.sql.clone()
                            })
                            .font(font_mono(10.0))
                            .color(p.text),
                        );
                    });
                ui.label(
                    RichText::new("提示：手动保存的 SQL 可能包含敏感字面量；历史保存只保留当时执行的原文，打开也不会执行。")
                        .font(font_ui(10.0))
                        .color(p.warn),
                );
                if let Some(err) = &dialog.error {
                    ui.label(RichText::new(err).font(font_ui(11.0)).color(p.danger));
                }
                ui.add_space(5.0);
                ui.horizontal(|ui| {
                    if ui.button("取消").clicked() {
                        cancel = true;
                    }
                    if ui.button(if is_edit { "保存修改" } else { "保存查询" }).clicked() {
                        save = true;
                    }
                    if duplicate && !is_edit && ui.button("覆盖同名保存").clicked() {
                        overwrite = true;
                    }
                });
            });
            if cancel {
                // Dropped: no save, no execute.
            } else if overwrite {
                self.database_ui.save_query_dialog = Some(dialog);
                self.db_save_dialog_commit(true);
            } else if save {
                self.database_ui.save_query_dialog = Some(dialog);
                self.db_save_dialog_commit(false);
            } else {
                self.database_ui.save_query_dialog = Some(dialog);
            }
        }
        if let Some(mut dialog) = self.database_ui.csv_dialog.take() {
            let mut cancel = false;
            let mut export = false;
            let preview = self
                .database_ui
                .workspaces
                .get(&dialog.connection_id)
                .and_then(|ws| ws.tabs.get(dialog.tab_index))
                .and_then(|tab| {
                    tab.last_result.as_ref().map(|r| {
                        (
                            r.rows.len(),
                            r.visible_column_indexes().len(),
                            tab.selected_rows.len(),
                            r.has_more,
                        )
                    })
                });
            egui::Window::new("导出 CSV（当前结果）")
                .id(Id::new("tp_db_csv_dialog"))
                .order(egui::Order::Foreground)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.set_width(520.0);
                    if let Some((rows, cols, selected, has_more)) = preview {
                        ui.label(
                            RichText::new(format!(
                                "当前结果：{rows} 行 × {cols} 列{}；已选行 {selected}",
                                if has_more {
                                    "（已截断，仅导出已加载行）"
                                } else {
                                    ""
                                }
                            ))
                            .font(font_ui(11.0))
                            .color(p.text),
                        );
                    }
                    ui.label(
                        RichText::new(
                            "隐藏的 rowid 定位列不会导出；NULL 输出为空字段，空字符串加引号区分。",
                        )
                        .font(font_ui(10.2))
                        .color(p.text_muted),
                    );
                    ui.radio_value(&mut dialog.selected_only, false, "当前结果全部行");
                    ui.radio_value(&mut dialog.selected_only, true, "已选行（按结果顺序）");
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("导出文件路径")
                            .font(font_ui(11.0))
                            .color(p.text_muted),
                    );
                    let path_id = Id::new("tp_db_csv_path");
                    let path_response = ui.add(
                        egui::TextEdit::singleline(&mut dialog.path)
                            .id(path_id)
                            .desired_width(f32::INFINITY)
                            .hint_text("例如：C:\\temp\\orders.csv"),
                    );
                    if dialog.focus {
                        path_response.request_focus();
                        dialog.focus = false;
                    }
                    ui.checkbox(
                        &mut dialog.safe_text,
                        "安全文本：对以 = + - @ 等开头的文本单元格加单引号，降低电子表格公式风险",
                    );
                    ui.label(
                        RichText::new(
                            "临时文件写入同目录后原子改名发布；失败不会在目标路径留下半截文件。",
                        )
                        .font(font_ui(10.0))
                        .color(p.text_muted),
                    );
                    if let Some(err) = &dialog.error {
                        ui.label(RichText::new(err).font(font_ui(11.0)).color(p.danger));
                    }
                    ui.add_space(5.0);
                    ui.horizontal(|ui| {
                        if ui.button("取消").clicked() {
                            cancel = true;
                        }
                        if ui.button("导出 CSV").clicked() {
                            export = true;
                        }
                    });
                });
            if cancel {
                // no file written
            } else if export {
                self.database_ui.csv_dialog = Some(dialog);
                self.db_csv_commit();
            } else {
                self.database_ui.csv_dialog = Some(dialog);
            }
        }
    }
}
