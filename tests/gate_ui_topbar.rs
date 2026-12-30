//! GATE-UI-H5-PRE top bar / status bar / layout tests.
//!
//! These run the real `TermPierApp::update` in a headless egui context and
//! drive the real widgets through the rectangles recorded by the shared
//! widget layer (icons are painted as vector shapes, so text lookup is not
//! possible for them).

use eframe::App;
use egui::{vec2, Context, Event, Key, Modifiers as Mods, PointerButton as Btn, Pos2, Rect};
use std::path::PathBuf;
use tempfile::TempDir;
use termpier::app::widgets::{recorded_rect, recorded_rects, ui_rects};
use termpier::app::TermPierApp;
use termpier::cli::{CliOptions, RunConfig};
use termpier::config::ConfigState;
use termpier::layout::{
    compute_layout, default_width, dragged_width, Side, H5_LEFT_DEFAULT_WIDTH, H5_LEFT_MAX_WIDTH,
    H5_LEFT_MIN_WIDTH, H5_RIGHT_DEFAULT_WIDTH, H5_RIGHT_MAX_WIDTH, H5_RIGHT_MIN_WIDTH,
};
use termpier::model::{EnvTag, GroupKind, LayoutPrefs, Settings, SshHostDraft, ThemeSetting};
use termpier::store::{Profile, Store};

const TOP_BAR_HEIGHT: f32 = 56.0;
const STATUS_BAR_HEIGHT: f32 = 31.0;

struct Ui {
    ctx: Context,
    app: TermPierApp,
    frame: eframe::Frame,
    w: f32,
    h: f32,
    t: f64,
    labels: Vec<(String, Pos2)>,
    _dir: TempDir,
    db_path: PathBuf,
    profile: Profile,
}

impl Ui {
    fn from_run(run: RunConfig, dir: TempDir) -> Self {
        let db_path = run.db_path.clone();
        let profile = run.profile;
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
            _dir: dir,
            db_path,
            profile,
        };
        s.settle();
        s
    }

    fn normal_run(dir: &TempDir) -> RunConfig {
        RunConfig::from_options(&CliOptions {
            demo: false,
            data_dir: Some(dir.path().into()),
            ..Default::default()
        })
    }

    /// Real catalog state: a normal profile with one configured host and no
    /// runtime workspace, so the server overview is the active screen.
    fn catalog() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let run = Self::normal_run(&dir);
        {
            let mut store = Store::open(&run.db_path, Profile::Normal).unwrap();
            let mut config = ConfigState::default();
            let group = config.add_group(GroupKind::Ssh, "生产环境", None).unwrap();
            config
                .add_ssh_host(SshHostDraft {
                    name: "tp-dev-01".into(),
                    address: "10.20.30.40".into(),
                    port: 2222,
                    username: "deploy".into(),
                    env: EnvTag::Production,
                    group_id: Some(group.id),
                })
                .unwrap();
            store.save_config(&config).unwrap();
            // Pin the starting theme so the toggle target is deterministic in headless runs.
            store
                .save_settings(&Settings {
                    theme: ThemeSetting::Light,
                    ..Settings::default()
                })
                .unwrap();
        }
        Self::from_run(run, dir)
    }

    /// Fresh normal profile: catalog with no configured host at all.
    fn empty_catalog() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let run = Self::normal_run(&dir);
        Self::from_run(run, dir)
    }

    /// Explicit demo workspace: a real runtime workspace, simulated login.
    fn demo_workspace() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let run = RunConfig::from_options(&CliOptions {
            demo: true,
            data_dir: Some(dir.path().into()),
            ..Default::default()
        });
        {
            // Store::open seeds the demo hosts in the separate demo profile; also
            // pin the starting theme so the real toggle has a deterministic target.
            let mut store = Store::open(&run.db_path, Profile::Demo).unwrap();
            store
                .save_settings(&Settings {
                    theme: ThemeSetting::Light,
                    ..Settings::default()
                })
                .unwrap();
        }
        Self::from_run(run, dir)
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
        self.labels.clear();
        for cs in out.shapes {
            if let egui::Shape::Text(t) = cs.shape {
                if t.visual_bounding_rect().intersects(cs.clip_rect) {
                    self.labels.push((
                        t.galley.text().to_owned(),
                        t.visual_bounding_rect().center(),
                    ));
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

    fn click(&mut self, pos: Pos2) {
        self.tick(vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            self.tick(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: Btn::Primary,
                    pressed,
                    modifiers: Mods::default(),
                },
            ]);
        }
        self.settle();
    }

    fn rect(&self, key: &str) -> Rect {
        recorded_rect(&self.ctx, key).unwrap_or_else(|| {
            let mut keys: Vec<String> = ui_rects(&self.ctx).into_iter().map(|r| r.key).collect();
            keys.sort();
            keys.dedup();
            panic!("missing recorded rect `{key}`; recorded keys: {keys:?}")
        })
    }

    fn click_rect(&mut self, key: &str) {
        let pos = self.rect(key).center();
        self.click(pos);
    }

    fn labels_in(&self, area: Rect) -> Vec<(String, Pos2)> {
        self.labels
            .iter()
            .filter(|(_, pos)| area.contains(*pos))
            .cloned()
            .collect()
    }

    fn texts_in(&self, area: Rect) -> Vec<String> {
        self.labels_in(area)
            .into_iter()
            .map(|(text, _)| text)
            .collect()
    }

    fn top_texts(&self) -> Vec<String> {
        self.texts_in(self.rect("topbar"))
    }

    fn status_texts(&self) -> Vec<String> {
        self.texts_in(self.rect("statusbar"))
    }

    fn has(&self, text: &str) -> bool {
        self.labels.iter().any(|(label, _)| label.contains(text))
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
                modifiers,
            );
        }
        self.settle();
    }

    fn persisted_theme(&self) -> ThemeSetting {
        Store::open(&self.db_path, self.profile)
            .unwrap()
            .load_settings()
            .unwrap()
            .theme
    }
}

fn any_contains(texts: &[String], needle: &str) -> bool {
    texts.iter().any(|text| text.contains(needle))
}

fn assert_no_internal_counts(texts: &[String], where_: &str) {
    for needle in [
        "代际",
        "个终端",
        "TermPier 0.",
        "正式配置",
        "演示模式 · 未联网",
        "profile",
    ] {
        assert!(
            !any_contains(texts, needle),
            "{where_} must not show internal status text `{needle}`: {texts:?}"
        );
    }
}

fn assert_single_status_expression(top: &[String]) {
    for needle in ["已连接", "未连接", "· "] {
        assert!(
            !any_contains(top, needle),
            "top bar must not repeat status text `{needle}` (status lives in the switcher dot / status bar): {top:?}"
        );
    }
}

#[test]
fn catalog_top_bar_has_no_switcher_or_layout_group_and_real_theme_settings_icons() {
    let mut u = Ui::catalog();
    assert_eq!(
        u.app.active_real_host_id(),
        None,
        "catalog has no active workspace"
    );

    let top = u.rect("topbar");
    assert!(
        (top.height() - TOP_BAR_HEIGHT).abs() <= 0.51,
        "top bar height {} != 56",
        top.height()
    );
    assert!((top.width() - 1440.0).abs() <= 0.51);

    let top_texts = u.top_texts();
    assert!(top_texts.iter().any(|t| t == "TermPier"), "{top_texts:?}");
    assert!(top_texts.iter().any(|t| t == "SSH"), "{top_texts:?}");
    assert!(!any_contains(&top_texts, "栈港"));
    assert!(!any_contains(&top_texts, "SSH 终端"));
    assert!(!any_contains(&top_texts, "本地终端"));
    assert_single_status_expression(&top_texts);
    assert!(!any_contains(&top_texts, "deploy@"));
    assert!(!any_contains(&top_texts, "10.20.30.40"));

    // Catalog: no hostSwitcher / layout group, but theme + settings icons remain.
    assert!(recorded_rect(&u.ctx, "hostSwitcher").is_none());
    for toggle in ["文件", "系统", "专注"] {
        assert!(
            recorded_rects(&u.ctx, toggle).is_empty(),
            "catalog must not render the `{toggle}` layout toggle"
        );
    }
    let theme = u.rect("主题切换");
    let settings = u.rect("设置");
    assert_eq!((theme.width(), theme.height()), (32.0, 32.0));
    assert_eq!((settings.width(), settings.height()), (32.0, 32.0));
    assert!(
        theme.right() < settings.left(),
        "theme sits left of settings"
    );
    assert!(
        (settings.right() - (top.right() - 16.0)).abs() <= 0.51,
        "settings right edge {} should keep 16px right padding in {top:?}",
        settings.right()
    );

    // H5 `.catalog-view .vline {display:none}`: no vline at all in the catalog.
    let vlines = recorded_rects(&u.ctx, "topbar.vline");
    assert!(
        vlines.is_empty(),
        "catalog must not render a vline (only theme + settings on the right): {vlines:?}"
    );

    // Logo/wordmark + segmented SSH only; left padding is 16 and block gap 12.
    let logo = u.rect("topbar.logo");
    let seg = u.rect("topbar.seg");
    let ssh = u.rect("topbar.seg.ssh");
    assert!(
        (logo.left() - top.left() - 16.0).abs() <= 0.51,
        "logo {logo:?}"
    );
    assert!(
        (seg.left() - logo.right() - 12.0).abs() <= 0.51,
        "seg gap {seg:?} {logo:?}"
    );
    assert_eq!((seg.height(), ssh.height()), (34.0, 28.0));
    assert!(top.contains_rect(seg));
    assert!(top.contains_rect(theme) && top.contains_rect(settings));

    // Real settings gear: the registered action opens the real settings modal.
    u.click_rect("设置");
    assert!(
        u.app.settings_draft().is_some(),
        "clicking the gear must open the real settings draft"
    );
    assert!(u.has("恢复默认设置…"), "settings modal content is visible");
    u.key(Key::Escape, Mods::default());
    assert!(
        u.app.settings_draft().is_none(),
        "Esc discards/closes the settings draft"
    );
    assert!(!u.has("恢复默认设置…"));

    // Real theme switch: single-setting save pipeline (persist + apply).
    assert_eq!(u.app.effective_settings().theme, ThemeSetting::Light);
    u.click_rect("主题切换");
    assert_eq!(u.app.effective_settings().theme, ThemeSetting::Dark);
    assert_eq!(u.persisted_theme(), ThemeSetting::Dark);
    assert_eq!(u.rect("主题切换").size(), vec2(32.0, 32.0));
    u.click_rect("主题切换");
    assert_eq!(u.app.effective_settings().theme, ThemeSetting::Light);
    assert_eq!(u.persisted_theme(), ThemeSetting::Light);

    // Disconnected catalog status bar: real selected host's address:port, no invented host.
    let status = u.rect("statusbar");
    assert!(
        (status.height() - STATUS_BAR_HEIGHT).abs() <= 0.51,
        "status bar height {} != 31",
        status.height()
    );
    let status_texts = u.status_texts();
    assert!(
        status_texts.iter().any(|t| t == "未连接"),
        "{status_texts:?}"
    );
    assert!(
        status_texts.iter().any(|t| t == "deploy@10.20.30.40:2222"),
        "{status_texts:?}"
    );
    assert!(
        status_texts.iter().any(|t| t == "UTF-8"),
        "{status_texts:?}"
    );
    assert_eq!(
        status_texts
            .iter()
            .filter(|t| t.contains("已连接") || t.contains("未连接"))
            .count(),
        1,
        "status must be expressed exactly once: {status_texts:?}"
    );
    assert!(!any_contains(&status_texts, "· "));
    assert_no_internal_counts(&status_texts, "catalog status bar");
    assert!(recorded_rect(&u.ctx, "statusbar.disconnected").is_some());
    assert!(recorded_rect(&u.ctx, "statusbar.connected").is_none());
    assert!(
        recorded_rect(&u.ctx, "statusbar.size").is_none(),
        "no active terminal size in catalog"
    );

    // A fresh catalog without any host stays compact and does not invent a host.
    let empty = Ui::empty_catalog();
    let empty_texts = empty.status_texts();
    assert!(empty_texts.iter().any(|t| t == "未连接"), "{empty_texts:?}");
    assert!(empty_texts.iter().any(|t| t == "UTF-8"), "{empty_texts:?}");
    assert!(
        !any_contains(&empty_texts, "@"),
        "must not invent a host: {empty_texts:?}"
    );
    assert!(recorded_rect(&empty.ctx, "hostSwitcher").is_none());
}

#[test]
fn demo_workspace_topbar_switcher_layout_theme_and_host_menu_are_real() {
    let mut u = Ui::demo_workspace();
    assert_eq!(u.app.active_real_host_id(), Some("demo-host-api-01"));

    let top = u.rect("topbar");
    assert!((top.height() - TOP_BAR_HEIGHT).abs() <= 0.51);
    let top_texts = u.top_texts();
    assert!(top_texts.iter().any(|t| t == "dev@api-01"), "{top_texts:?}");
    assert!(
        top_texts.iter().any(|t| t == "测试"),
        "env tagBadge: {top_texts:?}"
    );
    assert!(
        !any_contains(&top_texts, "10.0.0.21"),
        "top identity must be hostName, not address:port: {top_texts:?}"
    );
    assert!(!any_contains(&top_texts, "dev@api-01:22"));
    assert!(!any_contains(&top_texts, "栈港"));
    assert!(!any_contains(&top_texts, "SSH 终端"));
    assert_single_status_expression(&top_texts);

    // Single hostSwitcher: 32h, 8x8 green status dot, user@hostName + chevron + tagBadge.
    let switcher = u.rect("hostSwitcher");
    let dot = u.rect("hostSwitcher.status_dot");
    assert!(
        (switcher.height() - 32.0).abs() <= 0.51,
        "switcher {switcher:?}"
    );
    assert_eq!((dot.width(), dot.height()), (8.0, 8.0));
    assert!(switcher.contains_rect(dot));
    assert!(recorded_rect(&u.ctx, "hostSwitcher.connected").is_some());
    assert!(recorded_rect(&u.ctx, "hostSwitcher.disconnected").is_none());
    let badge = u.rect("hostSwitcher.badge");
    assert!(switcher.contains_rect(badge));
    assert!(
        badge.height() <= 20.0 && badge.width() < 80.0,
        "compact tagBadge {badge:?}"
    );

    // Seg then vline then switcher; overall order logo | seg | vline | switcher | layout | vline | theme | settings.
    let seg = u.rect("topbar.seg");
    let vlines = recorded_rects(&u.ctx, "topbar.vline");
    assert_eq!(vlines.len(), 2, "workspace has two 1x18 vlines: {vlines:?}");
    assert!(vlines
        .iter()
        .all(|r| r.width() == 1.0 && r.height() == 18.0));
    let mut vlines_sorted = vlines.clone();
    vlines_sorted.sort_by(|a, b| a.left().total_cmp(&b.left()));
    assert!(
        (vlines_sorted[0].left() - seg.right() - 12.0).abs() <= 0.51,
        "seg-vline gap"
    );
    assert!(
        (switcher.left() - vlines_sorted[0].right() - 12.0).abs() <= 0.51,
        "vline-switcher gap"
    );

    let files = u.rect("文件");
    let system = u.rect("系统");
    let focus = u.rect("专注");
    for (label, rect) in [("文件", files), ("系统", system), ("专注", focus)] {
        assert!(
            (rect.height() - 32.0).abs() <= 0.51,
            "{label} toggle {rect:?}"
        );
        assert!(
            rect.width() > 56.0,
            "{label} toggle has 16px icon + text: {rect:?}"
        );
        assert!(top.contains_rect(rect));
    }
    assert!(switcher.right() < files.left());
    assert!(files.right() < system.left());
    assert!(system.right() < focus.left());
    assert!(focus.right() < vlines_sorted[1].left());
    let theme = u.rect("主题切换");
    let settings = u.rect("设置");
    assert!(vlines_sorted[1].right() < theme.left());
    assert!(theme.right() < settings.left());
    assert!((settings.right() - (top.right() - 16.0)).abs() <= 0.51);
    assert!((settings.right() - settings.left() - 32.0).abs() <= 0.51);
    assert!((theme.right() - theme.left() - 32.0).abs() <= 0.51);

    // Initial active state: files + system visible, focus off.
    assert!(recorded_rect(&u.ctx, "topbar.toggle.文件.active").is_some());
    assert!(recorded_rect(&u.ctx, "topbar.toggle.系统.active").is_some());
    assert!(recorded_rect(&u.ctx, "topbar.toggle.专注.inactive").is_some());
    assert!(u.has("远程文件"), "left files panel is visible initially");
    assert!(u.has("系统信息"), "right system panel is visible initially");

    // 文件 toggle really hides the left panel and flips its active state.
    u.click_rect("文件");
    assert!(recorded_rect(&u.ctx, "topbar.toggle.文件.inactive").is_some());
    assert!(!u.has("远程文件"), "left panel hidden after clicking 文件");
    u.click_rect("文件");
    assert!(recorded_rect(&u.ctx, "topbar.toggle.文件.active").is_some());
    assert!(
        u.has("远程文件"),
        "left panel restored after clicking 文件 again"
    );

    // 系统 toggle really hides the right system panel.
    u.click_rect("系统");
    assert!(recorded_rect(&u.ctx, "topbar.toggle.系统.inactive").is_some());
    assert!(!u.has("系统信息"), "right panel hidden after clicking 系统");
    u.click_rect("系统");
    assert!(recorded_rect(&u.ctx, "topbar.toggle.系统.active").is_some());
    assert!(
        u.has("系统信息"),
        "right panel restored after clicking 系统 again"
    );

    // 专注 toggle really enters focus (both sides gone) and exits back to the prior state.
    u.click_rect("专注");
    assert!(recorded_rect(&u.ctx, "topbar.toggle.专注.active").is_some());
    assert!(!u.has("远程文件") && !u.has("系统信息"));
    u.click_rect("专注");
    assert!(recorded_rect(&u.ctx, "topbar.toggle.专注.inactive").is_some());
    assert!(u.has("远程文件") && u.has("系统信息"));

    // Connected status bar: one status expression, address:port identity, UTF-8, real size;
    // no generation / terminal count / profile / version.
    let status = u.rect("statusbar");
    assert!((status.height() - STATUS_BAR_HEIGHT).abs() <= 0.51);
    let status_texts = u.status_texts();
    assert!(
        status_texts.iter().any(|t| t == "已连接"),
        "{status_texts:?}"
    );
    assert!(
        status_texts.iter().any(|t| t == "dev@10.0.0.21:22"),
        "{status_texts:?}"
    );
    assert!(
        status_texts.iter().any(|t| t == "UTF-8"),
        "{status_texts:?}"
    );
    let size_text = status_texts
        .iter()
        .find(|t| {
            let mut parts = t.split('×');
            matches!((parts.next(), parts.next(), parts.next()), (Some(a), Some(b), None)
                if a.chars().all(|c| c.is_ascii_digit()) && b.chars().all(|c| c.is_ascii_digit()))
        })
        .unwrap_or_else(|| panic!("real terminal size missing in status bar: {status_texts:?}"));
    assert!(size_text.len() <= 9);
    assert_eq!(
        status_texts
            .iter()
            .filter(|t| t.contains("已连接") || t.contains("未连接"))
            .count(),
        1,
        "status must be expressed exactly once: {status_texts:?}"
    );
    assert!(!any_contains(&status_texts, "· "));
    assert_no_internal_counts(&status_texts, "connected status bar");
    assert!(recorded_rect(&u.ctx, "statusbar.connected").is_some());
    assert!(recorded_rect(&u.ctx, "statusbar.size").is_some());
    assert!(recorded_rect(&u.ctx, "statusbar.disconnected").is_none());

    // Real theme switch from the workspace topbar.
    u.click_rect("主题切换");
    assert_eq!(u.app.effective_settings().theme, ThemeSetting::Dark);
    u.click_rect("主题切换");
    assert_eq!(u.app.effective_settings().theme, ThemeSetting::Light);

    // Real host switcher menu: click opens the existing host/group menu, then pick db-01.
    u.click_rect("hostSwitcher");
    assert!(u.has("SSH 主机与分组"), "host switcher menu must open");
    let db_pos = u
        .labels
        .iter()
        .rev()
        .find(|(text, _)| text == "db-01")
        .unwrap_or_else(|| panic!("db-01 not listed in host switcher menu: {:?}", u.labels))
        .1;
    u.click(db_pos);
    assert_eq!(u.app.active_real_host_id(), Some("demo-host-db-01"));
    let switched_top = u.top_texts();
    assert!(
        switched_top.iter().any(|t| t == "ops@db-01"),
        "{switched_top:?}"
    );
    assert!(
        switched_top.iter().any(|t| t == "生产"),
        "env badge follows host: {switched_top:?}"
    );
    assert!(!any_contains(&switched_top, "api-01"));
    let switched_status = u.status_texts();
    assert!(
        switched_status.iter().any(|t| t == "ops@10.0.0.32:22"),
        "{switched_status:?}"
    );
    assert!(
        switched_status.iter().any(|t| t == "已连接"),
        "{switched_status:?}"
    );

    // Real gear from the workspace opens the existing settings pipeline too.
    u.click_rect("设置");
    assert!(u.app.settings_draft().is_some());
    assert!(u.has("恢复默认设置…"));
    u.key(Key::Escape, Mods::default());
    assert!(u.app.settings_draft().is_none());
}

#[test]
fn layout_at_1440_uses_h5_default_widths_and_clamp_ranges() {
    let plan = compute_layout(1440.0, LayoutPrefs::default(), false, 656.0);
    assert!(plan.left_inline && plan.right_inline);
    assert!((plan.left_width - H5_LEFT_DEFAULT_WIDTH).abs() < 0.01);
    assert!((plan.right_width - H5_RIGHT_DEFAULT_WIDTH).abs() < 0.01);
    assert!((plan.left_width - 288.0).abs() < 0.01);
    assert!((plan.right_width - 317.0).abs() < 0.01);
    assert!((plan.terminal_width - 835.0).abs() < 0.01, "{plan:?}");
    assert!((H5_LEFT_MIN_WIDTH..=H5_LEFT_MAX_WIDTH).contains(&plan.left_width));
    assert!((H5_RIGHT_MIN_WIDTH..=H5_RIGHT_MAX_WIDTH).contains(&plan.right_width));

    assert_eq!(default_width(Side::Left), 288.0);
    assert_eq!(default_width(Side::Right), 317.0);

    // H5 clamp ranges: wide prefs cannot exceed 340/370, narrow prefs stay >=266/294.
    let wide = LayoutPrefs {
        left_width: 999.0,
        right_width: 999.0,
        ..LayoutPrefs::default()
    };
    let wide_plan = compute_layout(1440.0, wide, false, 656.0);
    assert_eq!(wide_plan.left_width, H5_LEFT_MAX_WIDTH);
    assert_eq!(wide_plan.left_width, 340.0);
    assert_eq!(wide_plan.right_width, H5_RIGHT_MAX_WIDTH);
    assert_eq!(wide_plan.right_width, 370.0);
    let narrow_plan = compute_layout(
        1440.0,
        LayoutPrefs {
            left_width: 1.0,
            right_width: 1.0,
            ..LayoutPrefs::default()
        },
        false,
        656.0,
    );
    assert_eq!(narrow_plan.left_width, H5_LEFT_MIN_WIDTH);
    assert_eq!(narrow_plan.left_width, 266.0);
    assert_eq!(narrow_plan.right_width, H5_RIGHT_MIN_WIDTH);
    assert_eq!(narrow_plan.right_width, 294.0);

    // A drag from the legacy 256/280 default starts at the H5 on-screen width.
    let legacy = LayoutPrefs::default();
    let base = compute_layout(1440.0, legacy, false, 656.0);
    let dragged_left = dragged_width(Side::Left, &base, legacy, 256.0, 20.0, 1440.0, 656.0);
    assert_eq!(dragged_left, 308.0);
    let dragged_right = dragged_width(Side::Right, &base, legacy, 280.0, -20.0, 1440.0, 656.0);
    assert_eq!(dragged_right, 337.0);

    // Focus only changes presentation, never the saved prefs or effective widths.
    let focused = compute_layout(1440.0, legacy, true, 656.0);
    assert!(focused.focus && !focused.left_inline && !focused.right_inline);
    assert_eq!(focused.terminal_width, 1440.0);
    assert_eq!(focused.left_width, 288.0);
    assert_eq!(focused.right_width, 317.0);
    assert_eq!(legacy, LayoutPrefs::default());
}
