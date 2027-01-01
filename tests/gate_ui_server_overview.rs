//! GATE-UI-H5-PRE: real 7-column server overview geometry, row actions,
//! address copy, group/tag/status/search/favorite filtering.

mod b02_support;

use b02_support::{ServerConfig, TestSshServer};
use eframe::App;
use egui::{pos2, vec2, Context, Event, Key, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use termpier::app::widgets;
use termpier::app::TermPierApp;
use termpier::cli::{CliOptions, RunConfig};
use termpier::config::ConfigState;
use termpier::model::{EnvTag, GroupKind, SshHostDraft};
use termpier::monitor::{DiskUsage, MonitorFastData, MonitorSystemData, MonitorUpdateState};
use termpier::ssh::SshEvent;
use termpier::store::{Profile, Store};

static UI_LOCK: Mutex<()> = Mutex::new(());

type OverviewRow = (String, String, bool, [Rect; 7], Rect);

struct Ui {
    ctx: Context,
    app: TermPierApp,
    frame: eframe::Frame,
    w: f32,
    h: f32,
    t: f64,
    labels: Vec<(String, Pos2)>,
    text_rects: Vec<(String, Rect)>,
    text_clips: Vec<Rect>,
    badges: Vec<Rect>,
    clipboard: Vec<String>,
    _dir: TempDir,
}

impl Ui {
    fn with_config(seed: impl FnOnce(&mut ConfigState)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let run = RunConfig::from_options(&CliOptions {
            demo: false,
            data_dir: Some(dir.path().into()),
            ..Default::default()
        });
        {
            let mut store = Store::open(&run.db_path, Profile::Normal).unwrap();
            let mut config = ConfigState::default();
            seed(&mut config);
            store.save_config(&config).unwrap();
        }
        let ctx = Context::default();
        let app =
            TermPierApp::new(&eframe::CreationContext::_new_kittest(ctx.clone()), run).unwrap();
        let mut s = Self {
            ctx,
            app,
            frame: eframe::Frame::_new_kittest(),
            w: 1440.0,
            h: 900.0,
            t: 1.0,
            labels: vec![],
            text_rects: vec![],
            text_clips: vec![],
            badges: vec![],
            clipboard: vec![],
            _dir: dir,
        };
        s.settle();
        s
    }

    fn step(&mut self, events: Vec<Event>, modifiers: Mods) {
        self.t += 0.025;
        let input = egui::RawInput {
            time: Some(self.t),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(self.w, self.h))),
            events,
            modifiers,
            ..Default::default()
        };
        let out = self
            .ctx
            .run(input, |ctx| self.app.update(ctx, &mut self.frame));
        for command in &out.platform_output.commands {
            if let egui::OutputCommand::CopyText(text) = command {
                self.clipboard.push(text.clone());
            }
        }
        self.labels.clear();
        self.text_rects.clear();
        self.text_clips.clear();
        self.badges.clear();
        for cs in out.shapes {
            if let egui::Shape::Rect(ref b) = cs.shape {
                if b.rect.size() == vec2(28.0, 28.0) && cs.clip_rect.contains_rect(b.rect) {
                    self.badges.push(b.rect);
                }
            }
            if let egui::Shape::Text(t) = cs.shape {
                if t.visual_bounding_rect().intersects(cs.clip_rect) {
                    let rect = t.visual_bounding_rect();
                    self.labels
                        .push((t.galley.text().to_owned(), rect.center()));
                    self.text_rects.push((t.galley.text().to_owned(), rect));
                    self.text_clips.push(cs.clip_rect);
                }
            }
        }
    }

    fn tick(&mut self, events: Vec<Event>) {
        self.step(events, Mods::default());
    }

    fn settle(&mut self) {
        for _ in 0..10 {
            self.tick(vec![]);
        }
    }

    fn click(&mut self, pos: Pos2, button: Btn) {
        self.tick(vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            self.tick(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers: Mods::default(),
                },
            ]);
        }
        self.settle();
    }

    fn rect(&self, key: &str) -> Rect {
        widgets::recorded_rect(&self.ctx, key).unwrap_or_else(|| {
            panic!(
                "missing recorded rect {key}; known keys: {:?}",
                widgets::ui_rects(&self.ctx)
                    .into_iter()
                    .map(|r| r.key)
                    .collect::<Vec<_>>()
            )
        })
    }

    fn click_key(&mut self, key: &str) {
        let center = self.rect(key).center();
        self.click(center, Btn::Primary);
    }

    fn has(&self, text: &str) -> bool {
        self.labels.iter().any(|(label, _)| label.contains(text))
    }

    fn visible(&self, text: &str) -> bool {
        self.labels.iter().any(|(label, _)| label == text)
    }

    fn left_exact(&mut self, text: &str) {
        let pos = self
            .labels
            .iter()
            .rev()
            .find(|(label, _)| label == text)
            .unwrap_or_else(|| {
                panic!(
                    "missing exact label {text}; visible tail: {:?}",
                    self.labels.iter().rev().take(30).collect::<Vec<_>>()
                )
            })
            .1;
        self.click(pos, Btn::Primary);
    }

    fn text(&mut self, text: &str) {
        self.tick(vec![Event::Text(text.into())]);
        self.settle();
    }

    fn key(&mut self, key: Key, modifiers: Mods) {
        for pressed in [true, false] {
            self.step(
                vec![Event::Key {
                    key,
                    physical_key: Some(key),
                    pressed,
                    repeat: false,
                    modifiers,
                }],
                Mods::default(),
            );
        }
        self.settle();
    }

    fn pump(&mut self, seconds: u64, mut predicate: impl FnMut(&Ui) -> bool) {
        let started = Instant::now();
        loop {
            self.tick(vec![]);
            if predicate(self) {
                return;
            }
            if started.elapsed() > Duration::from_secs(seconds) {
                panic!(
                    "UI did not reach expected state in {seconds}s; visible tail: {:?}",
                    self.labels.iter().rev().take(30).collect::<Vec<_>>()
                );
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    fn geometry(
        &self,
    ) -> (
        [Rect; 7],
        Vec<(String, String, bool, [Rect; 7], Rect)>,
        Rect,
    ) {
        self.app
            .ssh_overview_geometry()
            .expect("server overview must expose real geometry")
    }

    fn host_names(&self) -> Vec<String> {
        let Some((_, rows, _)) = self.app.ssh_overview_geometry() else {
            return vec![];
        };
        let mut names: Vec<String> = rows.into_iter().map(|(_, name, _, _, _)| name).collect();
        names.sort();
        names
    }

    fn text_left_in_band(&self, text: &str, y: f32) -> Option<f32> {
        self.text_rects
            .iter()
            .filter(|(t, r)| t == text && (r.center().y - y).abs() < 24.0)
            .map(|(_, r)| r.left())
            .next()
    }
    fn text_instances_matching_in_band(
        &self,
        predicate: impl Fn(&str) -> bool,
        y: f32,
    ) -> Vec<(String, Rect, Rect)> {
        self.text_rects
            .iter()
            .enumerate()
            .filter_map(|(index, (text, rect))| {
                if predicate(text) && (rect.center().y - y).abs() < 30.0 {
                    Some((text.clone(), *rect, self.text_clips[index]))
                } else {
                    None
                }
            })
            .collect()
    }

    fn content_rect(&self, cells: &[Rect; 7], column: usize) -> Rect {
        let pad = (self.w * 0.018).clamp(16.0, 24.0);
        let left_pad = if column == 0 { pad } else { 8.0 };
        let right_pad = if column == 6 { pad } else { 8.0 };
        Rect::from_min_max(
            pos2(cells[column].left() + left_pad, cells[column].top() + 12.0),
            pos2(
                cells[column].right() - right_pad,
                cells[column].bottom() - 12.0,
            ),
        )
    }

    /// The glyph bounding rect must be wholly inside both the cell content
    /// rect and the actual egui clip rect. An intersects-only check would let a
    /// 2px fragment of the old clipped second line pass; this rejects fragments.
    fn assert_text_fully_in_cell(&self, text: &str, row: &OverviewRow, column: usize) -> usize {
        self.assert_text_matching_fully_in_cell(
            |label| label == text,
            &format!("{text:?}"),
            row,
            column,
        )
    }

    fn assert_text_matching_fully_in_cell(
        &self,
        predicate: impl Fn(&str) -> bool,
        description: &str,
        row: &OverviewRow,
        column: usize,
    ) -> usize {
        let content = self.content_rect(&row.3, column);
        let found: Vec<(String, Rect, Rect)> = self
            .text_instances_matching_in_band(predicate, row.4.center().y)
            .into_iter()
            .filter(|(_, rect, _)| row.3[column].contains_rect(*rect))
            .collect();
        assert!(
            !found.is_empty(),
            "missing completely visible text {description} in column {column}; content {content:?}; row text rects: {:?}",
            self.text_rects
                .iter()
                .enumerate()
                .filter(|(_, (_, rect))| row.4.contains_rect(*rect))
                .map(|(index, (text, rect))| (text, *rect, self.text_clips[index]))
                .collect::<Vec<_>>()
        );
        // Subpixel layout rounding can leave a glyph edge ~0.05px outside the
        // computed content edge; allow only that rounding epsilon, never a
        // visible clipped fragment.
        let eps = 0.5_f32;
        let within = |inner: Rect, outer: Rect| {
            inner.left() >= outer.left() - eps
                && inner.right() <= outer.right() + eps
                && inner.top() >= outer.top() - eps
                && inner.bottom() <= outer.bottom() + eps
        };
        for (text, rect, clip) in &found {
            assert!(
                within(*rect, content),
                "clipped/glyph outside content for {description} in column {column}: text {text:?} rect {rect:?} content {content:?}"
            );
            assert!(
                within(*rect, *clip),
                "text {description} in column {column} is outside its egui clip: text {text:?} rect {rect:?} clip {clip:?}"
            );
        }
        found.len()
    }
}

struct Seed {
    group_a: String,
    group_b: String,
    tag_prod: String,
    tag_test: String,
    host_a: String,
    host_b: String,
}

fn seed(config: &mut ConfigState) -> Seed {
    let ga = config.add_group(GroupKind::Ssh, "生产组", None).unwrap();
    let gb = config.add_group(GroupKind::Ssh, "测试组", None).unwrap();
    let add_host = |config: &mut ConfigState,
                    name: &str,
                    address: &str,
                    port: u16,
                    username: &str,
                    env: EnvTag,
                    group: Option<String>,
                    favorite: bool,
                    credential: Option<&str>,
                    notes: &str| {
        let host = config
            .add_ssh_host(SshHostDraft {
                name: name.into(),
                address: address.into(),
                port,
                username: username.into(),
                env,
                group_id: group,
            })
            .unwrap();
        let stored = config
            .ssh_hosts
            .iter_mut()
            .find(|h| h.id == host.id)
            .unwrap();
        stored.favorite = favorite;
        stored.credential_ref = credential.map(str::to_string);
        stored.notes = notes.to_string();
        host.id
    };
    let host_a = add_host(
        config,
        "alpha-short",
        "192.0.2.5",
        22,
        "dev",
        EnvTag::Test,
        Some(ga.id.clone()),
        false,
        Some("keyring:termpier:normal:gate-ui:password"),
        "边缘节点备注",
    );
    let host_b = add_host(
        config,
        "bravo-medium-host",
        "10.20.30.40",
        2222,
        "deploy",
        EnvTag::Production,
        Some(ga.id.clone()),
        false,
        None,
        "GPU 节点备注",
    );
    let host_c = add_host(
        config,
        "charlie-very-long-host-name",
        "example.internal",
        2200,
        "ops",
        EnvTag::Test,
        Some(gb.id.clone()),
        true,
        None,
        "",
    );
    add_host(
        config,
        "delta",
        "203.0.113.9",
        22,
        "root",
        EnvTag::Test,
        None,
        false,
        None,
        "",
    );
    let prod = config.add_tag("生产").unwrap();
    let test = config.add_tag("测试").unwrap();
    config
        .set_ssh_host_tags(&host_a, &[prod.id.clone()])
        .unwrap();
    config
        .set_ssh_host_tags(&host_b, &[test.id.clone()])
        .unwrap();
    config
        .set_ssh_host_tags(&host_c, &[prod.id.clone(), test.id.clone()])
        .unwrap();
    Seed {
        group_a: ga.id,
        group_b: gb.id,
        tag_prod: prod.id.as_str().to_string(),
        tag_test: test.id.as_str().to_string(),
        host_a,
        host_b,
    }
}

fn assert_columns_match(header: &[Rect; 7], row: &[Rect; 7], context: &str) {
    for col in 0..7 {
        let left_delta = (header[col].left() - row[col].left()).abs();
        assert!(
            left_delta <= 2.0,
            "{context}: col {col} header left {:.2} vs data left {:.2} (delta {left_delta:.2})",
            header[col].left(),
            row[col].left()
        );
        let width_delta = (header[col].width() - row[col].width()).abs();
        assert!(
            width_delta <= 2.0,
            "{context}: col {col} width delta {width_delta:.2}"
        );
    }
}

fn seeded_ui() -> (Ui, Seed) {
    let mut ids: Option<Seed> = None;
    let u = Ui::with_config(|config| {
        ids = Some(seed(config));
    });
    (u, ids.unwrap())
}

#[test]
fn server_overview_7col_geometry_selection_actions_copy() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (mut u, ids) = seeded_ui();
    assert_eq!((u.w, u.h), (1440.0, 900.0));
    let (header, rows, header_rect) = u.geometry();
    assert_eq!(rows.len(), 4, "all four seeded hosts must render");
    assert!(
        (header_rect.height() - 36.0).abs() <= 0.5,
        "header strip must be 36px high"
    );
    let header_labels = [
        "系统",
        "延迟(ms)",
        "名称",
        "地址",
        "服务器信息",
        "标签",
        "操作",
    ];
    for (index, label) in header_labels.iter().enumerate() {
        let left = u
            .text_left_in_band(label, header_rect.center().y)
            .unwrap_or_else(|| panic!("missing header text {label}"));
        let expected_left = header[index].left()
            + if index == 0 {
                24.0
            } else if index == 6 {
                header[index].width() - 24.0 - 0.0
            } else {
                8.0
            };
        if index < 6 {
            assert!(
                (left - expected_left).abs() <= 2.0,
                "header {label} content left {left:.2} should follow shared cell inset {expected_left:.2}"
            );
        }
    }
    // H5 column proportions: 12/9/15/18/20/rest/~150+pad at 1440.
    let total = header.iter().map(|r| r.width()).sum::<f32>();
    for (index, expected_ratio) in [0.12_f32, 0.09, 0.15, 0.18, 0.20].iter().enumerate() {
        let ratio = header[index].width() / total;
        assert!(
            (ratio - expected_ratio).abs() < 0.002,
            "column {index} ratio {ratio:.4} should be {expected_ratio}"
        );
    }
    assert!(header[6].width() >= 150.0 + 24.0 - 1.0);
    assert!(header[5].width() > 80.0);

    let mut selected_before = Vec::new();
    let mut heights_before: Vec<(String, bool, f32)> = Vec::new();
    for (id, name, selected, cells, row_rect) in &rows {
        assert!(
            (row_rect.height() - 66.0).abs() <= 1.0,
            "{name} row height {:.2} should be 66px stable",
            row_rect.height()
        );
        assert_columns_match(&header, cells, name);
        if *selected {
            selected_before.push(id.clone());
        }
        heights_before.push((id.clone(), *selected, row_rect.height()));
    }
    assert_eq!(
        selected_before,
        vec![ids.host_a.clone()],
        "initial config host selected"
    );
    let selected_row = rows
        .iter()
        .find(|(id, _, _, _, _)| id == &ids.host_a)
        .unwrap();
    let unselected_row = rows
        .iter()
        .find(|(id, _, _, _, _)| id == &ids.host_b)
        .unwrap();
    assert!((selected_row.4.height() - unselected_row.4.height()).abs() <= 1.0);
    // Complete two-line visibility: neither the 14px name nor the 12px address
    // metadata line may be a clipped fragment. Check the full glyph bounds
    // against the 42px cell content rect and the actual egui clip rect.
    for (row, address_line) in [
        (selected_row, "dev · 22"),
        (unselected_row, "deploy · 2222"),
    ] {
        assert_eq!(u.assert_text_fully_in_cell("未连接", row, 2), 1);
        assert_eq!(u.assert_text_fully_in_cell(" · 生产组", row, 2), 1);
        assert_eq!(u.assert_text_fully_in_cell(address_line, row, 3), 1);
        assert_eq!(u.assert_text_fully_in_cell("待首次连接", row, 0), 1);
        assert_eq!(u.assert_text_fully_in_cell("—", row, 1), 1);
        assert_eq!(u.assert_text_fully_in_cell("—", row, 4), 1);
        for column in [2, 3] {
            let content = u.content_rect(&row.3, column);
            assert!(
                (content.top() - (row.3[column].top() + 12.0)).abs() <= 0.01
                    && (content.bottom() - (row.3[column].bottom() - 12.0)).abs() <= 0.01,
                "two-line checks must use the 12px vertical pad content rect"
            );
        }
    }
    let selected_y = selected_row.4.center().y;
    let unselected_y = unselected_row.4.center().y;
    let header_system_left = u.text_left_in_band("系统", header_rect.center().y).unwrap();
    let selected_system_left = u
        .text_left_in_band("待首次连接", selected_y)
        .expect("selected row system fallback text");
    let unselected_system_left = u
        .text_left_in_band("待首次连接", unselected_y)
        .expect("unselected row system fallback text");
    assert!(
        (header_system_left - selected_system_left).abs() <= 2.0,
        "first-column content start: header {header_system_left:.2} vs selected row {selected_system_left:.2}"
    );
    assert!(
        (header_system_left - unselected_system_left).abs() <= 2.0,
        "first-column content start: header {header_system_left:.2} vs unselected row {unselected_system_left:.2}"
    );
    assert!(
        (header_system_left - (header[0].left() + 24.0)).abs() <= 2.0,
        "first column left pad must be the shared var(--pad)=24 at 1440"
    );

    // Select another row by a real click on the row background. Every first-line
    // cell x/width and every row height must remain stable; selection only
    // changes the shallow selected background.
    let before_cells: Vec<(String, [Rect; 7], f32)> = rows
        .iter()
        .map(|(id, _, _, cells, row_rect)| (id.clone(), *cells, row_rect.height()))
        .collect();
    let row_b_rect = unselected_row.4;
    u.click(
        pos2(row_b_rect.left() + 4.0, row_b_rect.center().y),
        Btn::Primary,
    );
    let (header_after, rows_after, _) = u.geometry();
    let selected_after: Vec<String> = rows_after
        .iter()
        .filter(|(_, _, selected, _, _)| *selected)
        .map(|(id, _, _, _, _)| id.clone())
        .collect();
    assert_eq!(
        selected_after,
        vec![ids.host_b.clone()],
        "row click selects the host"
    );
    for (id, _, selected_after, cells, row_rect) in &rows_after {
        let before = before_cells
            .iter()
            .find(|(before_id, _, _)| before_id == id)
            .unwrap();
        for col in 0..7 {
            assert!(
                (before.1[col].left() - cells[col].left()).abs() <= 2.0,
                "{id} col {col} x moved after selection"
            );
            assert!(
                (before.1[col].width() - cells[col].width()).abs() <= 2.0,
                "{id} col {col} width moved after selection"
            );
        }
        assert!(
            (before.2 - row_rect.height()).abs() <= 1.0,
            "{id} row height changed after selection"
        );
        assert!((row_rect.height() - 66.0).abs() <= 1.0);
        assert_columns_match(&header_after, cells, id);
        let _ = selected_after;
    }
    let after_selected = rows_after
        .iter()
        .find(|(id, _, _, _, _)| id == &ids.host_b)
        .unwrap();
    let after_unselected = rows_after
        .iter()
        .find(|(id, _, _, _, _)| id == &ids.host_a)
        .unwrap();
    assert!(after_selected.2 && !after_unselected.2);
    assert!((after_selected.4.height() - after_unselected.4.height()).abs() <= 1.0);
    for (row, address_line) in [
        (after_selected, "deploy · 2222"),
        (after_unselected, "dev · 22"),
    ] {
        assert_eq!(u.assert_text_fully_in_cell("未连接", row, 2), 1);
        assert_eq!(u.assert_text_fully_in_cell(" · 生产组", row, 2), 1);
        assert_eq!(u.assert_text_fully_in_cell(address_line, row, 3), 1);
        assert_eq!(u.assert_text_fully_in_cell("待首次连接", row, 0), 1);
        assert_eq!(u.assert_text_fully_in_cell("—", row, 4), 1);
    }

    // Real edit icon click opens the existing edit dialog.
    u.click_key(&format!("ssh.host.edit:{}", ids.host_a));
    u.pump(4, |ui| ui.has("编辑 SSH 主机"));
    u.key(Key::Escape, Mods::default());
    u.pump(4, |ui| !ui.has("编辑 SSH 主机"));

    // The More icon opens the complete host menu (all prior actions + favorites/tags/forget).
    for label in ["移至分组…", "编辑标签…", "忘记已保存凭据"] {
        assert!(
            !u.visible(label),
            "no second-line actions may remain visible: {label}"
        );
    }
    u.click_key(&format!("ssh.host.more:{}", ids.host_a));
    u.pump(4, |ui| ui.has("查看主机配置"));
    for label in [
        "查看主机配置",
        "编辑主机配置…",
        "移至分组…",
        "收藏",
        "编辑标签…",
        "忘记已保存凭据",
        "删除主机配置…",
    ] {
        assert!(
            u.visible(label),
            "host More menu missing real action: {label}"
        );
    }
    // Each real sub-dialog opens from the More menu.
    u.left_exact("移至分组…");
    u.pump(4, |ui| ui.has("移动 SSH 主机"));
    u.key(Key::Escape, Mods::default());
    u.pump(2, |ui| !ui.has("移动 SSH 主机"));
    u.click_key(&format!("ssh.host.more:{}", ids.host_a));
    u.left_exact("编辑标签…");
    u.pump(4, |ui| ui.visible("编辑标签"));
    u.key(Key::Escape, Mods::default());
    u.pump(2, |ui| !ui.visible("编辑标签"));
    u.click_key(&format!("ssh.host.more:{}", ids.host_a));
    u.left_exact("忘记已保存凭据");
    u.pump(4, |ui| ui.has("删除已保存的凭据？"));
    u.key(Key::Escape, Mods::default());
    u.pump(2, |ui| !ui.has("删除已保存的凭据？"));
    u.click_key(&format!("ssh.host.more:{}", ids.host_a));
    u.left_exact("删除主机配置…");
    u.pump(4, |ui| ui.has("删除主机配置"));
    u.key(Key::Escape, Mods::default());
    u.pump(2, |ui| !ui.has("删除主机配置"));
    // Favorite toggles from the same menu; reopening shows the inverse action.
    u.click_key(&format!("ssh.host.more:{}", ids.host_a));
    u.left_exact("收藏");
    u.settle();
    u.click_key(&format!("ssh.host.more:{}", ids.host_a));
    u.pump(4, |ui| ui.visible("取消收藏"));
    u.key(Key::Escape, Mods::default());
    u.settle();

    // Copy address produces a real egui CopyText clipboard command and short toast.
    u.clipboard.clear();
    u.click_key(&format!("ssh.host.copy:{}", ids.host_a));
    u.settle();
    assert_eq!(
        u.clipboard.last().map(String::as_str),
        Some("192.0.2.5"),
        "copy icon must put the raw address on the clipboard"
    );
    assert!(u.has("已复制地址：192.0.2.5"));
    // No constructed second-line action strip appears.
    assert!(!u.visible("移至分组…") && !u.visible("编辑标签…"));
}

#[test]
fn server_overview_group_tag_status_search_favorite_filters_combine_and_clear() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (mut u, ids) = seeded_ui();
    let all = vec![
        "alpha-short",
        "bravo-medium-host",
        "charlie-very-long-host-name",
        "delta",
    ];
    let mut all_sorted = all.clone();
    all_sorted.sort();
    assert_eq!(u.host_names(), all_sorted);
    assert!(u.visible("显示 4 / 4 台"));
    assert_eq!(u.app.ssh_group_filter_key(), "all");
    assert_eq!(u.app.ssh_status_filter_key(), "all");
    assert!(u.app.ssh_tag_filter().is_none());
    assert!(!u.app.ssh_host_filters_active());

    // Real clicks on left group/tag rows: direct group membership/tag intersection.
    u.click_key(&format!("ssh.group.choice:{}", ids.group_a));
    assert_eq!(
        u.app.ssh_group_filter_key(),
        format!("group:{}", ids.group_a)
    );
    assert_eq!(u.host_names(), vec!["alpha-short", "bravo-medium-host"]);
    assert!(u.visible("显示 2 / 4 台"));
    u.click_key(&format!("ssh.tag.choice:{}", ids.tag_prod));
    assert_eq!(u.app.ssh_tag_filter(), Some("生产"));
    assert_eq!(u.host_names(), vec!["alpha-short"]);
    assert!(u.visible("显示 1 / 4 台"));
    // Click the same tag again clears only the tag filter.
    u.click_key(&format!("ssh.tag.choice:{}", ids.tag_prod));
    assert!(u.app.ssh_tag_filter().is_none());
    assert_eq!(
        u.app.ssh_group_filter_key(),
        format!("group:{}", ids.group_a)
    );
    assert_eq!(u.host_names(), vec!["alpha-short", "bravo-medium-host"]);
    // Tag caption mini-clear also clears only the tag side.
    u.click_key(&format!("ssh.tag.choice:{}", ids.tag_test));
    assert_eq!(u.host_names(), vec!["bravo-medium-host"]);
    u.click_key("清除");
    assert!(u.app.ssh_tag_filter().is_none());
    assert_eq!(
        u.app.ssh_group_filter_key(),
        format!("group:{}", ids.group_a)
    );

    u.click_key(&format!("ssh.group.choice:{}", ids.group_b));
    assert_eq!(u.host_names(), vec!["charlie-very-long-host-name"]);
    assert!(u.visible("显示 1 / 4 台"));
    u.click_key("ssh.group.choice:ungrouped");
    assert_eq!(u.host_names(), vec!["delta"]);
    u.click_key("ssh.group.choice:all");
    assert_eq!(u.host_names(), all_sorted);
    assert!(u.visible("显示 4 / 4 台"));

    // Search includes notes (GPU only exists in bravo's note), and group + search
    // intersects without leaking other rows.
    u.click_key("搜索 SSH 主机");
    u.text("GPU");
    assert_eq!(u.host_names(), vec!["bravo-medium-host"]);
    assert!(u.visible("显示 1 / 4 台"));
    u.click_key("ssh.group.choice:all");
    assert_eq!(u.host_names(), vec!["bravo-medium-host"]);
    u.click_key(&format!("ssh.group.choice:{}", ids.group_b));
    assert_eq!(u.host_names(), Vec::<String>::new());
    assert!(u.visible("没有符合当前筛选条件的主机"));
    assert!(u.visible("显示 0 / 4 台"));
    assert!(u.app.ssh_overview_geometry().is_none());
    u.click_key("清除筛选");
    assert!(u.app.ssh_host_filters_active() == false);
    assert_eq!(u.host_names(), all_sorted);
    assert!(u.visible("显示 4 / 4 台"));

    // Favorite star toggle is real state; combining it with a group with no
    // favorites produces an honest empty result and can be cleared.
    u.click_key("仅看收藏");
    assert_eq!(u.host_names(), vec!["charlie-very-long-host-name"]);
    u.click_key(&format!("ssh.group.choice:{}", ids.group_a));
    assert_eq!(u.host_names(), Vec::<String>::new());
    assert!(u.visible("没有符合当前筛选条件的主机"));
    assert!(u.visible("显示 0 / 4 台"));
    u.click_key("清除筛选");
    assert!(!u.app.ssh_host_filters_active());
    assert_eq!(u.host_names(), all_sorted);

    // Real status dropdown: no host is Connected in this fixture, so Connected is
    // an honest 0-result; Disconnected is all four; all non-connected states are
    // classified there (tooltip explains). Clear restores all.
    u.click_key("全部状态");
    u.settle();
    u.left_exact("已连接");
    assert_eq!(u.app.ssh_status_filter_key(), "connected");
    assert_eq!(u.host_names(), Vec::<String>::new());
    assert!(u.visible("显示 0 / 4 台"));
    assert!(u.visible("没有符合当前筛选条件的主机"));
    u.click_key("清除筛选");
    assert_eq!(u.app.ssh_status_filter_key(), "all");
    assert_eq!(u.host_names(), all_sorted);

    u.click_key("全部状态");
    u.settle();
    u.left_exact("未连接");
    assert_eq!(u.app.ssh_status_filter_key(), "disconnected");
    assert_eq!(u.host_names(), all_sorted);
    assert!(u.visible("显示 4 / 4 台"));
    u.click_key("清除筛选");
    assert_eq!(u.app.ssh_status_filter_key(), "all");
    assert_eq!(u.app.ssh_group_filter_key(), "all");
    assert!(u.app.ssh_tag_filter().is_none());
    assert!(!u.app.ssh_host_filters_active());
    assert_eq!(u.host_names(), all_sorted);

    // Group management stays reachable via both right-click and More icon.
    u.left_exact("生产组");
    assert_eq!(
        u.app.ssh_group_filter_key(),
        format!("group:{}", ids.group_a)
    );
    let name_pos = u
        .labels
        .iter()
        .rev()
        .find(|(text, pos)| text == "生产组" && pos.x < 250.0)
        .unwrap()
        .1;
    u.click(name_pos, Btn::Secondary);
    u.settle();
    assert!(u.visible("删除分组…"), "group right-click menu must remain");
    u.key(Key::Escape, Mods::default());
    u.settle();
    assert_eq!(
        u.app.ssh_group_filter_key(),
        format!("group:{}", ids.group_a)
    );
    u.click_key(&format!("ssh.group.more:{}", ids.group_a));
    u.settle();
    assert!(u.visible("删除分组…"), "group More menu must remain");
    u.key(Key::Escape, Mods::default());
    u.settle();
    assert_eq!(
        u.app.ssh_group_filter_key(),
        format!("group:{}", ids.group_a)
    );
    assert_eq!(u.host_names(), vec!["alpha-short", "bravo-medium-host"]);
}

#[test]
fn server_overview_real_os_two_line_rows_stay_fully_visible_selected_and_unselected() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let server = TestSshServer::start(ServerConfig::default());
    let mut data_id = String::new();
    let mut plain_id = String::new();
    let mut u = Ui::with_config(|config| {
        let group = config.add_group(GroupKind::Ssh, "监控组", None).unwrap();
        let data = config
            .add_ssh_host(SshHostDraft {
                name: "monitor-data".into(),
                address: "127.0.0.1".into(),
                port: server.port,
                username: "dev".into(),
                env: EnvTag::Production,
                group_id: Some(group.id),
            })
            .unwrap();
        data_id = data.id.clone();
        let plain = config
            .add_ssh_host(SshHostDraft {
                name: "plain-host".into(),
                address: "127.0.0.1".into(),
                port: server.port,
                username: "dev".into(),
                env: EnvTag::Test,
                group_id: None,
            })
            .unwrap();
        plain_id = plain.id.clone();
    });

    // Real login creates the only legal host monitor state owner: an existing
    // real workspace generation. The public event entry is the same handler
    // poll_real_ssh uses, so the overview reads genuine monitor data shapes.
    u.click_key(&format!("ssh.host.connect:{data_id}"));
    u.pump(8, |ui| ui.has("SSH 登录"));
    u.pump(8, |ui| ui.visible("输入 SSH 口令"));
    u.left_exact("输入 SSH 口令");
    u.text("test-secret");
    u.left_exact("连接");
    u.pump(8, |ui| ui.visible("首次连接：确认主机密钥"));
    u.left_exact("接受并继续");
    u.pump(8, |ui| {
        ui.visible("终端 1") && server.snapshot().shell_requests == 1
    });
    u.settle();

    // Switch to the unconnected plain host. H5 returns to the overview while
    // monitor-data's real connected workspace and monitor entry remain alive.
    u.click_key("hostSwitcher");
    u.pump(4, |ui| ui.visible("SSH 主机与分组"));
    u.left_exact("plain-host");
    u.pump(8, |ui| {
        ui.visible("SSH 服务器") && ui.visible("显示 2 / 2 台")
    });
    u.settle();

    let ctx = u.ctx.clone();
    let ok = MonitorUpdateState {
        captured_at_ms: 1,
        ok: true,
        error: None,
        degradations: Vec::new(),
        retry_after_ms: None,
    };
    u.app.apply_ssh_event(
        &ctx,
        SshEvent::MonitorFast {
            host_id: data_id.clone(),
            generation: 1,
            request_id: None,
            state: ok.clone(),
            data: Some(MonitorFastData {
                cpu_count: 4,
                memory_total_kb: 8 * 1024 * 1024,
                ..Default::default()
            }),
        },
    );
    u.app.apply_ssh_event(
        &ctx,
        SshEvent::MonitorSystem {
            host_id: data_id.clone(),
            generation: 1,
            request_id: None,
            state: ok.clone(),
            data: Some(MonitorSystemData {
                os: "Alpine 3.20".into(),
                kernel: "Linux 6.1-test".into(),
                disks: vec![DiskUsage {
                    filesystem: "/dev/vda1".into(),
                    mount: "/".into(),
                    total_kb: 100 * 1024 * 1024,
                    ..Default::default()
                }],
                ..Default::default()
            }),
        },
    );
    u.tick(vec![]);
    u.settle();
    assert!(u.app.ssh_host_is_connected(&data_id));

    let address_line = format!("dev · {}", server.port);
    let verify = |u: &Ui, data: &OverviewRow, plain: &OverviewRow| {
        assert_eq!(u.assert_text_fully_in_cell("已连接", data, 2), 1);
        assert_eq!(u.assert_text_fully_in_cell(" · 监控组", data, 2), 1);
        assert_eq!(u.assert_text_fully_in_cell(&address_line, data, 3), 1);
        // Both real OS lines and both server-info lines must be present in
        // full and fully inside their 42px content rects (not fragments).
        assert_eq!(u.assert_text_fully_in_cell("Alpine", data, 0), 1);
        assert_eq!(u.assert_text_fully_in_cell("3.20", data, 0), 1);
        assert!(!u.visible("Linux 6.1-test"));
        assert_eq!(
            u.badges
                .iter()
                .filter(|&&b| data.3[0].contains_rect(b))
                .count(),
            1
        );
        assert!(!u.badges.iter().any(|&b| plain.3[0].contains_rect(b)));
        assert_eq!(u.assert_text_fully_in_cell("Alpine 3.20", data, 4), 1);
        assert_eq!(
            u.assert_text_fully_in_cell("4 核 · 8 GB 内存 · 100 GB 磁盘", data, 4),
            1
        );
        assert_eq!(u.assert_text_fully_in_cell("未连接", plain, 2), 1);
        assert_eq!(u.assert_text_fully_in_cell(" · 未分组", plain, 2), 1);
        assert_eq!(u.assert_text_fully_in_cell(&address_line, plain, 3), 1);
        assert_eq!(u.assert_text_fully_in_cell("待首次连接", plain, 0), 1);
        assert_eq!(u.assert_text_fully_in_cell("—", plain, 1), 1);
        assert_eq!(u.assert_text_fully_in_cell("—", plain, 4), 1);
    };

    let (_, rows, _) = u.geometry();
    assert_eq!(rows.len(), 2);
    let data = rows
        .iter()
        .find(|(_, name, _, _, _)| name == "monitor-data")
        .unwrap()
        .clone();
    let plain = rows
        .iter()
        .find(|(_, name, _, _, _)| name == "plain-host")
        .unwrap()
        .clone();
    assert!(
        !data.2,
        "monitor-data is unselected after switcher chooses plain-host"
    );
    assert!(plain.2, "plain-host is selected after switcher chooses it");
    verify(&u, &data, &plain);

    // Selecting the monitor-data row (without opening its workspace) must keep
    // both real data lines visibly intact, and the former selected plain row
    // must still show its complete no-data lines.
    let data_rect = data.4;
    u.click(
        pos2(data_rect.left() + 4.0, data_rect.center().y),
        Btn::Primary,
    );
    u.settle();
    let (_, rows_after, _) = u.geometry();
    let data_after = rows_after
        .iter()
        .find(|(_, name, _, _, _)| name == "monitor-data")
        .unwrap()
        .clone();
    let plain_after = rows_after
        .iter()
        .find(|(_, name, _, _, _)| name == "plain-host")
        .unwrap()
        .clone();
    assert!(data_after.2, "monitor-data is selected after row click");
    assert!(!plain_after.2, "plain-host is unselected after row click");
    verify(&u, &data_after, &plain_after);
    assert_eq!(data_after.0, data_id);
    assert_eq!(plain_after.0, plain_id);
    u.app.apply_ssh_event(
        &ctx,
        SshEvent::MonitorSystem {
            host_id: data_id,
            generation: 1,
            request_id: None,
            state: ok,
            data: Some(MonitorSystemData {
                os: "ExtraordinarilyLongDistributionNameWithoutVersion".into(),
                kernel: "Linux 6.1-test".into(),
                ..Default::default()
            }),
        },
    );
    u.settle();
    assert_eq!(
        u.assert_text_matching_fully_in_cell(
            |text| text.starts_with("Ex") && text.ends_with('…'),
            "truncated distribution",
            &data_after,
            0
        ),
        1
    );
    assert_eq!(
        u.text_rects
            .iter()
            .filter(|(_, rect)| data_after.3[0].contains_rect(*rect))
            .count(),
        1,
        "no invented version or kernel line"
    );
}

#[test]
fn min_width_host_actions_hit_target() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (mut u, ids) = seeded_ui();
    u.w = 720.0;
    u.h = 440.0;
    u.settle();
    for action in ["edit", "more"] {
        let rect = u.rect(&format!("ssh.host.{action}:{}", ids.host_a));
        assert!(
            Rect::from_min_size(Pos2::ZERO, vec2(u.w, u.h)).contains_rect(rect),
            "{action}: {rect:?}"
        );
        u.click(rect.center(), Btn::Primary);
        if action == "more" {
            u.pump(3, |ui| ui.visible("编辑主机配置…"));
            u.left_exact("编辑主机配置…");
        }
        u.pump(3, |ui| ui.has("编辑 SSH 主机") && ui.visible("192.0.2.5"));
        u.key(Key::Escape, Mods::default());
        u.settle();
    }
}

#[test]
fn server_overview_independent_workspace_counts_filters_and_enters() {
    let _guard = UI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let server = TestSshServer::start(ServerConfig {
        max_sessions: 1,
        ..Default::default()
    });
    let mut group_id = String::new();
    let mut data_id = String::new();
    let mut plain_id = String::new();
    let mut u = Ui::with_config(|config| {
        let group = config.add_group(GroupKind::Ssh, "监控组", None).unwrap();
        group_id = group.id.clone();
        let data = config
            .add_ssh_host(SshHostDraft {
                name: "monitor-data".into(),
                address: "127.0.0.1".into(),
                port: server.port,
                username: "dev".into(),
                env: EnvTag::Production,
                group_id: Some(group.id),
            })
            .unwrap();
        data_id = data.id.clone();
        let plain = config
            .add_ssh_host(SshHostDraft {
                name: "plain-host".into(),
                address: "127.0.0.1".into(),
                port: server.port,
                username: "dev".into(),
                env: EnvTag::Test,
                group_id: None,
            })
            .unwrap();
        plain_id = plain.id.clone();
    });

    // Real login creates the only legal host monitor state owner: an existing
    // real workspace generation. The public event entry is the same handler
    // poll_real_ssh uses, so the overview reads genuine monitor data shapes.
    u.click_key(&format!("ssh.host.connect:{data_id}"));
    u.pump(8, |ui| ui.has("SSH 登录"));
    u.pump(8, |ui| ui.visible("输入 SSH 口令"));
    u.left_exact("输入 SSH 口令");
    u.text("test-secret");
    u.left_exact("连接");
    u.pump(8, |ui| ui.visible("首次连接：确认主机密钥"));
    u.left_exact("接受并继续");
    u.pump(8, |ui| {
        ui.visible("终端 1") && server.snapshot().shell_requests == 1
    });
    u.settle();

    u.click_key("terminal.tab.new");
    u.pump(6, |ui| ui.visible("另开独立连接…"));
    u.left_exact("另开独立连接…");
    u.pump(8, |ui| ui.visible("输入 SSH 口令"));
    u.left_exact("输入 SSH 口令");
    u.text("test-secret");
    u.left_exact("连接");
    u.pump(8, |ui| {
        ui.visible("终端 1") && server.snapshot().shell_requests == 2
    });
    u.settle();
    // monitor-data's real connected workspace and monitor entry remain alive.
    u.click_key("hostSwitcher");
    u.pump(4, |ui| ui.visible("SSH 主机与分组"));
    u.left_exact("plain-host");
    u.pump(8, |ui| {
        ui.visible("SSH 服务器") && ui.visible("显示 2 / 2 台")
    });
    u.settle();
    assert!(u.visible("2 台 · 1 已连接"));
    assert!(u.app.close_real_workspace_for_generation(&data_id, 1));
    u.settle();
    assert!(u.visible("2 台 · 1 已连接"));
    assert!(u.app.ssh_host_is_connected(&data_id));
    assert!(!u.app.ssh_host_is_connected(&plain_id));
    u.click_key(&format!("ssh.group.choice:{group_id}"));
    u.click_key("搜索 SSH 主机");
    u.text("monitor");
    u.click_key("全部状态");
    u.settle();
    u.left_exact("已连接");
    assert_eq!(u.app.ssh_status_filter_key(), "connected");
    assert_eq!(u.host_names(), vec!["monitor-data"]);
    u.click_key("清除筛选");
    assert!(!u.app.ssh_host_filters_active());
    assert_eq!(u.host_names().len(), 2);
    u.click_key("全部状态");
    u.settle();
    u.left_exact("未连接");
    assert_eq!(u.host_names(), vec!["plain-host"]);
    u.click_key("清除筛选");
    assert!(u.visible("进入"));
    u.click_key(&format!("ssh.host.connect:{data_id}"));
    u.pump(4, |ui| ui.visible("终端 1"));
    assert!(!u.has("SSH 登录"));
    assert_eq!(server.snapshot().auth_successes, 2);
}
