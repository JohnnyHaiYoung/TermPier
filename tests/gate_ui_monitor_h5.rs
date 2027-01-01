//! GATE-UI-H5-PRE right-hand monitor panel checks.
//!
//! Every assertion below runs against real egui frame output from the exact
//! monitor panel renderer. Fixture data uses only the public monitor data
//! structs; no fabricated product data is injected into the app itself.

use egui::epaint::ClippedShape;
use egui::{Color32, FontFamily, Rect, Shape};
use termpier::app::TermPierApp;
use termpier::monitor::{
    DockerContainer, DockerStat, MonitorContainersData, MonitorFastData, MonitorProcess,
    MonitorProcessesData, MonitorServicesData, MonitorSystemData, ServiceAvailability, ServiceUnit,
};
use termpier::theme::{contrast_ratio, BOLD_FAMILY_NAME};

#[test]
fn remote_metrics_missing_zero_and_paused_snapshot() {
    use termpier::monitor::{build_fast_diff, parse_fast, parse_system, ExecOutput};
    let sample = |body: &str| {
        ExecOutput{stdout:format!("#TP_STAT\ncpu 100 0 0 120\ncpu0 100 0 0 120\n#TP_MEM\nMemTotal: 50000 kB\nMemAvailable: 20000 kB\n#TP_BOOT\nboot-A\n{body}\n#TP_END\n"),..Default::default()}
    };
    let missing = sample("#TP_NET\n!MISS:denied\n#TP_DF\n!MISS:denied");
    let (empty, issues) = parse_fast(&missing).unwrap();
    let (fast, _) = build_fast_diff(Some(&empty), &empty, 1000);
    assert_eq!(fast.net_rx_bps, None);
    let mut h = TermPierApp::gate_ui_monitor_h5(false);
    let at = 1700000000000;
    h.set_size(317.0, 1150.0);
    h.fast_with_degradations(fast, at, issues);
    h.system_ok(parse_system(&missing).unwrap().0, at);
    h.settle();
    for text in [
        "网卡信息不可用",
        "挂载信息不可用",
        "运行时间不可用",
        "负载不可用",
    ] {
        assert!(h.has_text(text), "{text}");
    }
    for fake in ["运行 0 分", "负载 0.00", "0 B/s"] {
        assert!(!h.has_text(fake));
    }
    let output=sample("#TP_UPTIME\n0.0\n#TP_LOAD\n0 0 0\n#TP_NET\nheader\nheader\neth0: 100 0 0 0 0 0 0 0 100\neth1: 200 0 0 0 0 0 0 0 200\n#TP_DF\n/dev/vda 1024 512 512 50% /\n/dev/vdb 2048 512 1536 25% /data");
    let (prev, issues) = parse_fast(&output).unwrap();
    h.fast_with_degradations(build_fast_diff(None, &prev, 0).0, at, issues);
    h.system_ok(parse_system(&output).unwrap().0, at);
    h.settle();
    for text in [
        "运行 0 分",
        "负载 0.00 / 0.00 / 0.00",
        "eth0 · 等待相邻采样",
        "eth1 · 等待相邻采样",
        "/ · 512 KiB / 1.0 MiB (50%)",
        "/data · 512 KiB / 2.0 MiB (25%)",
    ] {
        assert!(h.has_text(text), "{text}");
    }
    let old = h
        .texts()
        .iter()
        .find(|t| t.text.starts_with("更新于 "))
        .unwrap()
        .text
        .clone();
    let mut cur = prev.clone();
    cur.net[0].1 += 1024;
    cur.net[1].2 += 2048;
    h.set_tab(1);
    h.processes_ok(processes_sample(2), at);
    h.settle();
    h.set_tab(0);
    // 120 seconds later the overview still refreshes Fast/System, while the
    // process snapshot from the Processes tab remains from the original time
    // and must be visibly marked paused (a stopped channel, not a live value).
    h.fast_ok(build_fast_diff(Some(&prev), &cur, 1000).0, at + 120_000);
    h.settle();
    for text in [
        "↓ 1.0 KiB/s  ↑ 2.0 KiB/s",
        "eth0 · ↓ 1.0 KiB/s  ↑ 0 B/s",
        "eth1 · ↓ 0 B/s  ↑ 2.0 KiB/s",
    ] {
        assert!(h.has_text(text), "{text}");
    }
    assert!(!h.has_text(&old));
    let snapshot = format!("进程快照 {} · 已暂停", old.strip_prefix("更新于 ").unwrap());
    assert!(
        h.has_text(&snapshot),
        "Overview must keep the original process snapshot time but mark it paused"
    );
    assert!(h
        .text_exact(&format!(
            "进程快照 {}",
            old.strip_prefix("更新于 ").unwrap()
        ))
        .is_none());
    // A failed process sample hides the old snapshot rather than presenting
    // it as live; ordinary overview blocks remain available.
    h.processes_error("paused/failed process sample", Some(6000), at + 120_500);
    h.settle();
    assert!(h.recorded("monitor.block.processes").is_empty());
    assert!(!h.has_text(&snapshot));
    assert_eq!(h.recorded("monitor.block.cpu").len(), 1);
    // Pausing hides ordinary metric blocks; only the paused state remains.
    h.set_paused(true);
    h.settle();
    assert_eq!(h.text_exact("采样已暂停").map(|_| 1).unwrap_or(0), 1);
    assert!(h.recorded("monitor.block.processes").is_empty());
}
fn fast_sample() -> MonitorFastData {
    MonitorFastData {
        cpu_percent: Some(50.0),
        cpu_count: 4,
        cpu_waiting: false,
        memory_total_kb: 1_000_000,
        memory_used_kb: 400_000,
        memory_percent: 40.0,
        load1: 0.50,
        load5: 0.40,
        load15: 0.30,
        uptime_secs: 1234.0,
        ..Default::default()
    }
}

fn system_sample() -> MonitorSystemData {
    MonitorSystemData {
        hostname: "edge-test".to_string(),
        kernel: "Linux 6.1.0-test x86_64".to_string(),
        os: "Alpine Linux 3.20".to_string(),
        services: MonitorServicesData {
            availability: ServiceAvailability::Ok,
            units: vec![ServiceUnit {
                name: "ssh.service".to_string(),
                load: "loaded".to_string(),
                active: "active".to_string(),
                sub: "running".to_string(),
                description: "OpenSSH server".to_string(),
            }],
            message: None,
        },
        ..Default::default()
    }
}

fn processes_sample(count: usize) -> MonitorProcessesData {
    let processes = (0..count)
        .map(|i| MonitorProcess {
            pid: 1000 + i as u32,
            ppid: 1,
            name: format!("proc-{i:02}"),
            uid: 1000,
            state: "S".to_string(),
            start_ticks: 100 + i as u64,
            utime_ticks: 10,
            stime_ticks: 5,
            rss_pages: 1000 + i as u64 * 10,
            cpu_single_percent: Some(i as f32),
            args: format!("proc-{i:02} --worker"),
        })
        .collect();
    MonitorProcessesData {
        processes,
        total: count,
        truncated: false,
        boot_id: Some("11111111-2222-3333-4444-555555555555".to_string()),
        clk_tck: 100,
        waiting_for_delta: false,
    }
}

fn containers_sample() -> MonitorContainersData {
    MonitorContainersData {
        availability: Default::default(),
        context: Some("unix:///var/run/docker.sock".to_string()),
        containers: vec![DockerContainer {
            id: "abc123def456".to_string(),
            name: "web".to_string(),
            image: "nginx:latest".to_string(),
            state: "running".to_string(),
            status: "Up 2 minutes".to_string(),
            ports: "0.0.0.0:8080->80/tcp".to_string(),
        }],
        message: None,
    }
}

fn stats_sample() -> Vec<DockerStat> {
    vec![DockerStat {
        id: "abc123def456".to_string(),
        name: "web".to_string(),
        cpu_percent: 1.25,
        mem_usage: "12MiB / 1GiB".to_string(),
        mem_percent: 1.17,
        net_io: "1kB / 2kB".to_string(),
        block_io: "0B / 0B".to_string(),
    }]
}

fn text_format(shapes: &[ClippedShape], exact: &str) -> Option<(f32, FontFamily, Color32)> {
    for clipped in shapes {
        if let Shape::Text(text_shape) = &clipped.shape {
            if text_shape.galley.text() == exact {
                let section = text_shape.galley.job.sections.first()?;
                return Some((
                    section.format.font_id.size,
                    section.format.font_id.family.clone(),
                    section.format.color,
                ));
            }
        }
    }
    None
}

fn has_curve_shape_in(shapes: &[ClippedShape], area: Rect) -> bool {
    shapes.iter().any(|clipped| {
        let shape = &clipped.shape;
        let bounds = shape.visual_bounding_rect();
        bounds.intersects(area)
            && matches!(
                shape,
                Shape::Path(_)
                    | Shape::LineSegment { .. }
                    | Shape::CubicBezier(_)
                    | Shape::QuadraticBezier(_)
                    | Shape::Mesh(_)
            )
    })
}

fn check_local_clock(label: &str) {
    let rest = label
        .strip_prefix("更新于 ")
        .unwrap_or_else(|| panic!("not an update timestamp: {label}"));
    assert_eq!(rest.len(), 8, "HH:MM:SS is 8 chars: {label}");
    assert!(
        !label.contains("UTC"),
        "local timestamp must not be UTC: {label}"
    );
    let parts: Vec<&str> = rest.split(':').collect();
    assert_eq!(parts.len(), 3, "HH:MM:SS shape: {label}");
    for part in &parts {
        assert_eq!(part.len(), 2, "two digits per clock component: {label}");
        assert!(
            part.chars().all(|c| c.is_ascii_digit()),
            "digits only: {label}"
        );
    }
    let hour: u32 = parts[0].parse().unwrap();
    let minute: u32 = parts[1].parse().unwrap();
    let second: u32 = parts[2].parse().unwrap();
    assert!(
        hour < 24 && minute < 60 && second < 60,
        "valid local clock: {label}"
    );
}

#[test]
fn header_and_underline_tabs_keep_identical_geometry_and_readable_tokens() {
    for dark in [false, true] {
        let mut h = TermPierApp::gate_ui_monitor_h5(dark);
        h.set_host_name("gate-edge-01");
        h.settle();
        let p = h.palette();
        assert_eq!(p.dark, dark);

        // 44px pane header, host name 14/600, panel-right icon button.
        let header = h.recorded("monitor.header")[0];
        assert!(
            (header.height() - 44.0).abs() < 0.6,
            "header height 44: {header:?}"
        );
        assert_eq!(h.text_exact("gate-edge-01").map(|t| t.color), Some(p.text));
        let (size, family, color) = text_format(h.shapes(), "gate-edge-01").unwrap();
        assert_eq!(size, 14.0);
        assert_eq!(family, FontFamily::Name(BOLD_FAMILY_NAME.into()));
        assert_eq!(color, p.text);
        assert!(
            !h.has_text("系统信息"),
            "old fixed header title must be gone"
        );
        let collapse = h.recorded("收起系统面板");
        assert_eq!(collapse.len(), 1);
        assert!(collapse[0].width() >= 24.0 && collapse[0].width() <= 32.0);
        assert!(collapse[0].height() >= 24.0 && collapse[0].height() <= 32.0);
        assert!(header.contains_rect(collapse[0]));
        h.click_recorded("收起系统面板");
        assert_eq!(
            h.collapse_count, 1,
            "panel-right must invoke the real collapse action"
        );

        // 43px underline tab bar with exactly the four real tabs.
        let tabbar = h.recorded("monitor.tabbar")[0];
        assert!(
            (tabbar.height() - 43.0).abs() < 0.6,
            "tab bar height 43: {tabbar:?}"
        );
        assert!((tabbar.top() - header.bottom()).abs() < 0.6);
        let labels = ["概览", "进程", "Docker", "服务"];
        for fake in ["网络", "诊断"] {
            assert!(!h.has_text(fake), "no unimplemented fake tab: {fake}");
        }
        let mut rects = Vec::new();
        for label in labels {
            assert!(h.text_exact(label).is_some(), "tab label {label}");
            let recorded = h.recorded(&format!("monitor.tab.{label}"));
            assert_eq!(recorded.len(), 1);
            rects.push(recorded[0]);
        }
        for (index, rect) in rects.iter().enumerate() {
            assert!((rect.height() - 43.0).abs() < 0.6);
            assert!((rect.top() - rects[0].top()).abs() < 0.01);
            assert!((rect.bottom() - rects[0].bottom()).abs() < 0.01);
            if index > 0 {
                assert!(
                    (rect.left() - rects[index - 1].right()).abs() < 0.01,
                    "consistent tab gaps"
                );
            }
        }
        // Every tab shares the same 12px UI font and line box. Tight ink bounds
        // differ between CJK glyphs and Latin letters, so compare the common font
        // and vertical centering rather than per-glyph ink height.
        let text_centers: Vec<f32> = labels
            .iter()
            .map(|label| h.text_exact(label).unwrap().rect.center().y)
            .collect();
        let max_center = text_centers.iter().cloned().fold(f32::MIN, f32::max);
        let min_center = text_centers.iter().cloned().fold(f32::MAX, f32::min);
        assert!(
            max_center - min_center <= 0.75,
            "tab text baselines/centers must align: {text_centers:?}"
        );
        for (index, label) in labels.iter().enumerate() {
            let (font_size, family, _) = text_format(h.shapes(), label).unwrap();
            assert_eq!(font_size, 12.0, "tab font size 12: {label}");
            assert_eq!(family, FontFamily::Proportional, "same UI family: {label}");
            let rect = h.text_exact(label).unwrap().rect;
            assert!(rect.top() >= tabbar.top() && rect.bottom() <= tabbar.bottom());
            assert!(
                (text_centers[index] - rects[index].center().y).abs() <= 1.0,
                "tab text vertically centered in its 43px rect: {label}"
            );
        }
        assert_eq!(h.text_exact("概览").unwrap().color, p.blue);
        assert_eq!(h.text_exact("进程").unwrap().color, p.faint);

        // Hover darkens an inactive tab; no background block/capsule is painted.
        h.hover_text("进程");
        h.step();
        assert_eq!(
            h.text_exact("进程").unwrap().color,
            p.text,
            "hover tab text darkens"
        );
        h.step();
        h.hover_text("gate-edge-01");
        h.step();

        // Select each tab and verify the 2px blue underline shares one y/height.
        let mut underline_top: Option<f32> = None;
        let mut underline_bottom: Option<f32> = None;
        for index in [1usize, 2, 3, 0] {
            let label = labels[index];
            assert!(h.click_recorded(&format!("monitor.tab.{label}")));
            h.step();
            assert_eq!(
                h.text_exact(label).unwrap().color,
                p.blue,
                "selected {label} blue"
            );
            let underline = h.recorded(&format!("monitor.tab.underline.{label}"));
            assert_eq!(underline.len(), 1, "one underline for {label}");
            let u = underline[0];
            assert!((u.height() - 2.0).abs() < 0.05, "underline 2px high: {u:?}");
            assert!((u.top() - (tabbar.bottom() - 2.0)).abs() < 0.6);
            assert!((u.left() - rects[index].left()).abs() < 0.01);
            assert!((u.right() - rects[index].right()).abs() < 0.01);
            if let Some(top) = underline_top {
                assert!((top - u.top()).abs() < 0.01, "underline y must not move");
            } else {
                underline_top = Some(u.top());
            }
            if let Some(bottom) = underline_bottom {
                assert!((bottom - u.bottom()).abs() < 0.01);
            } else {
                underline_bottom = Some(u.bottom());
            }
            for (other_index, other) in labels.iter().enumerate() {
                if other_index != index {
                    assert_eq!(
                        h.text_exact(other).unwrap().color,
                        p.faint,
                        "inactive {other} faint"
                    );
                }
            }
        }
        assert_eq!(h.tab_changes, 4);

        // H5 palette tokens used by the monitor panel stay readable in both themes.
        for (name, color) in [
            ("text", p.text),
            ("muted", p.muted),
            ("faint", p.faint),
            ("blue", p.blue),
            ("danger", p.danger),
            ("warn", p.warn),
        ] {
            let ratio = contrast_ratio(color, p.panel);
            assert!(
                ratio >= 4.5,
                "{name} contrast {ratio:.2} on panel in dark={dark}"
            );
        }
    }
}

#[test]
fn overview_renders_only_real_blocks_without_teaching_copy_or_fake_trends() {
    for dark in [false, true] {
        let mut h = TermPierApp::gate_ui_monitor_h5(dark);
        h.set_host_name("edge-test");
        let at = 1_700_000_000_000i64;
        h.fast_ok(fast_sample(), at);
        h.system_ok(system_sample(), at);
        h.processes_ok(processes_sample(40), at);
        h.step();
        h.settle();
        let p = h.palette();

        for banned in [
            "实时 Linux 监控",
            "独立只读 exec",
            "独立 SSH exec",
            "刷新采样",
            "只读采样",
            "本次采样时间",
            "上次成功采样",
            "UTC",
            "退避",
            "采样失败",
        ] {
            assert!(
                !h.has_text(banned),
                "removed monitor copy must stay absent: {banned}"
            );
        }
        assert!(!h.has_text("系统信息"));

        // OS summary comes only from the real system + fast data.
        assert!(h.has_text("Alpine Linux 3.20"));
        assert!(h.has_text("edge-test"));
        assert!(h.has_text("Linux 6.1.0-test x86_64"));
        assert!(h.has_text("运行 20 分"));
        assert_eq!(h.recorded("monitor.block.os").len(), 1);

        // CPU: 13/600 title, mono 12 percent, 5px rounded meter, load/cores small.
        let (cpu_size, cpu_family, _) = text_format(h.shapes(), "CPU").unwrap();
        assert_eq!(cpu_size, 13.0);
        assert_eq!(cpu_family, FontFamily::Name(BOLD_FAMILY_NAME.into()));
        assert!(h.text_exact("50.0%").is_some());
        let (pct_size, pct_family, _) = text_format(h.shapes(), "50.0%").unwrap();
        assert_eq!(pct_size, 12.0);
        assert_eq!(pct_family, FontFamily::Monospace);
        assert!(h.has_text("负载 0.50 / 0.40 / 0.30 · 4 核"));
        let cpu_meter = h.recorded("monitor.meter.cpu");
        assert_eq!(cpu_meter.len(), 1);
        assert!((cpu_meter[0].height() - 5.0).abs() < 0.05);
        assert!(cpu_meter[0].width() > 50.0);

        // Memory: real used/total/percent and 5px meter; no swap fabrication.
        assert!(h.text_exact("内存").is_some());
        assert!(h.text_exact("390.6 MiB / 976.6 MiB (40.0%)").is_some());
        let mem_meter = h.recorded("monitor.meter.memory");
        assert_eq!(mem_meter.len(), 1);
        assert!((mem_meter[0].height() - 5.0).abs() < 0.05);
        assert!(!h.has_text("交换"));
        assert!(!h.has_text("Swap"));
        assert!(!h.has_text("swap"));

        // Occupied processes: only real processes, sorted by CPU, 26-30 rows at 26-30px.
        assert!(h.text_exact("占用进程").is_some());
        assert!(h.text_exact("名称").is_some());
        assert!(h.text_exact("CPU %").is_some());
        let rows: Vec<&termpier::app::widgets::UiRectRecord> = h
            .rects()
            .iter()
            .filter(|record| record.key.starts_with("monitor.process.row."))
            .collect();
        assert!(
            rows.len() >= 26 && rows.len() <= 30,
            "26-30 overview process rows: {}",
            rows.len()
        );
        assert_eq!(rows.len(), 28);
        for row in &rows {
            assert!(row.rect.height() >= 26.0 && row.rect.height() <= 30.0);
        }
        let top = h.text_exact("proc-39").expect("highest CPU process first");
        let second = h
            .text_exact("proc-38")
            .expect("second highest CPU process second");
        assert!(top.rect.center().y < second.rect.center().y);
        assert!(h.text_exact("39.0%").is_some());

        // No history samples are retained: no trend path may be painted in CPU block.
        let cpu_block = h.recorded("monitor.block.cpu")[0];
        assert!(
            !has_curve_shape_in(h.shapes(), cpu_block),
            "CPU block must not paint a fake trend without history samples"
        );
        assert!(!h.has_text("趋势"));

        // Healthy state only shows a local update time.
        let updated: Vec<_> = h
            .texts()
            .iter()
            .filter(|item| item.text.starts_with("更新于 "))
            .collect();
        assert_eq!(updated.len(), 1);
        check_local_clock(&updated[0].text);
        assert_eq!(updated[0].color, p.faint);

        // The small refresh icon is the real retry entry point.
        assert!(h.recorded("刷新采样").iter().any(|rect| {
            rect.width() >= 20.0
                && rect.width() <= 28.0
                && rect.height() >= 20.0
                && rect.height() <= 28.0
        }));
        let before = h.refresh_count;
        assert!(h.click_recorded("刷新采样"));
        assert_eq!(h.refresh_count, before + 1);
    }
}

#[test]
fn failure_and_backoff_are_one_compact_summary_with_one_retry() {
    let mut h = TermPierApp::gate_ui_monitor_h5(false);
    h.set_host_name("bad-edge");
    let at = 1_700_000_000_000i64;
    h.fast_error(
        "fast channel: permission denied secret-detail",
        Some(6_000),
        at,
    );
    h.system_error("system channel: exec failed other-detail", Some(9_000), at);
    h.step();
    h.settle();

    assert_eq!(h.count_text("采样失败 · 约 6 秒后重试"), 1);
    assert_eq!(h.count_text("采样失败"), 1, "failure summary only once");
    assert_eq!(
        h.text_exact("重试").map(|_| 1).unwrap_or(0),
        1,
        "one retry action"
    );
    assert_eq!(h.recorded("重试").len(), 1);
    assert!(
        (h.recorded("重试")[0].height() - 28.0).abs() < 0.05,
        "retry is a 28px mini button"
    );
    for banned in [
        "退避",
        "等待首次采样",
        "等待采样",
        "采样中…",
        "只读采样",
        "上次成功采样",
        "本次采样时间",
        "系统信息",
    ] {
        assert!(
            !h.has_text(banned),
            "conflicting/duplicated state text: {banned}"
        );
    }
    assert!(!h.has_text("permission denied"));
    assert!(!h.has_text("exec failed"));
    assert!(!h.has_text("UTC"));
    assert!(h.recorded("monitor.block.cpu").is_empty());
    assert!(h.recorded("monitor.block.os").is_empty());

    // More failing sections and repeated frames never duplicate the summary.
    h.system_error("system changed detail", Some(9_000), at + 1_000);
    h.processes_error("process channel failed", Some(3_000), at + 1_000);
    h.containers_error("docker channel failed", Some(3_000), at + 1_000);
    for _ in 0..3 {
        h.step();
        assert_eq!(h.count_text("采样失败"), 1);
        assert_eq!(h.count_text_exact("重试"), 1);
        assert_eq!(h.count_text("退避"), 0);
    }
    let before = h.refresh_count;
    assert!(h.click_recorded("重试"));
    assert_eq!(
        h.refresh_count,
        before + 1,
        "retry invokes the real refresh action"
    );

    // An in-flight retry is one sampling state, not failure + waiting together.
    h.set_refresh_in_flight(true);
    h.step();
    assert_eq!(h.text_exact("采样中…").map(|_| 1).unwrap_or(0), 1);
    assert_eq!(h.count_text("采样失败"), 0);
    assert_eq!(h.count_text_exact("重试"), 0);
    assert!(!h.has_text("等待首次采样"));
    h.set_refresh_in_flight(false);

    // Partial failure keeps the successful fast blocks and the failed section summary.
    h.reset_data();
    h.fast_ok(fast_sample(), at);
    h.system_error("system channel down detail", Some(9_000), at);
    h.settle();
    assert_eq!(h.count_text("部分失败 · 约 9 秒后重试"), 1);
    assert_eq!(h.count_text("部分失败"), 1);
    assert!(!h.has_text("采样失败"));
    let visible: Vec<String> = h.texts().iter().map(|item| item.text.clone()).collect();
    let keys: Vec<String> = h.rects().iter().map(|record| record.key.clone()).collect();
    assert!(
        h.text_exact("50.0%").is_some(),
        "visible: {visible:?} keys: {keys:?}"
    );
    assert_eq!(h.recorded("monitor.block.cpu").len(), 1);
    assert!(
        h.recorded("monitor.block.os").is_empty(),
        "no OS block without a real system sample"
    );
    assert_eq!(h.count_text_exact("重试"), 1);

    // Failure after prior success does not show stale data, only one failure row.
    h.system_ok(system_sample(), at + 5_000);
    h.step();
    h.fast_error("fast now failed", Some(3_000), at + 8_000);
    h.system_error("system now failed", Some(4_000), at + 8_000);
    h.step();
    assert_eq!(h.count_text("采样失败 · 约 3 秒后重试"), 1);
    assert!(!h.has_text("50.0%"));
    assert!(!h.has_text("Alpine Linux 3.20"));
    assert!(h.recorded("monitor.block.cpu").is_empty());
    assert!(h.recorded("monitor.block.os").is_empty());
    let updated: Vec<_> = h
        .texts()
        .iter()
        .filter(|item| item.text.starts_with("更新于 "))
        .collect();
    assert_eq!(
        updated.len(),
        1,
        "last success time still local and shown once"
    );
    check_local_clock(&updated[0].text);
}

#[test]
fn waiting_refreshing_paused_and_success_states_stay_consistent() {
    let mut h = TermPierApp::gate_ui_monitor_h5(false);
    h.set_host_name("edge-test");
    h.step();

    // Waiting for the first sample: one concise sentence, no fake block/meter.
    assert_eq!(h.text_exact("等待首次采样…").map(|_| 1).unwrap_or(0), 1);
    assert!(!h.has_text("采样失败"));
    assert!(!h.has_text("等待采样"));
    assert!(!h.has_text("采样中…"));
    assert!(!h.has_text("更新于"));
    assert!(h.recorded("monitor.block.cpu").is_empty());
    assert!(h.recorded("monitor.block.os").is_empty());
    assert!(h.recorded("monitor.block.memory").is_empty());
    assert!(h.recorded("monitor.meter.cpu").is_empty());
    assert!(h.recorded("monitor.meter.memory").is_empty());
    let before = h.refresh_count;
    assert!(h.click_recorded("刷新采样"));
    assert_eq!(h.refresh_count, before + 1);

    // In flight: only 采样中…; retry/refresh is disabled while sampling.
    h.set_refresh_in_flight(true);
    h.step();
    assert_eq!(h.text_exact("采样中…").map(|_| 1).unwrap_or(0), 1);
    assert!(!h.has_text("等待首次采样"));
    assert!(!h.has_text("采样失败"));
    let before = h.refresh_count;
    let _ = h.click_recorded("刷新采样");
    assert_eq!(
        h.refresh_count, before,
        "refresh icon disabled while in flight"
    );
    h.set_refresh_in_flight(false);

    // Success: real blocks + one local update time, no state badge.
    let at = 1_700_000_000_000i64;
    h.fast_ok(fast_sample(), at);
    h.system_ok(system_sample(), at);
    h.step();
    assert!(!h.has_text("等待首次采样"));
    assert!(!h.has_text("采样中…"));
    assert!(!h.has_text("采样失败"));
    assert!(!h.has_text("采样已暂停"));
    let updated: Vec<_> = h
        .texts()
        .iter()
        .filter(|item| item.text.starts_with("更新于 "))
        .collect();
    assert_eq!(updated.len(), 1);
    check_local_clock(&updated[0].text);
    assert!(h.text_exact("50.0%").is_some());
    assert_eq!(h.recorded("monitor.meter.cpu").len(), 1);
    let before = h.refresh_count;
    assert!(h.click_recorded("刷新采样"));
    assert_eq!(h.refresh_count, before + 1);

    // Paused: only the paused state, old values/meters are not presented as live.
    h.set_paused(true);
    h.step();
    assert_eq!(h.text_exact("采样已暂停").map(|_| 1).unwrap_or(0), 1);
    assert!(!h.has_text("采样失败"));
    assert!(!h.has_text("等待首次采样"));
    assert!(!h.has_text("采样中…"));
    assert!(!h.has_text("50.0%"));
    assert!(h.recorded("monitor.block.cpu").is_empty());
    assert!(h.recorded("monitor.block.memory").is_empty());
    assert!(h.recorded("monitor.block.os").is_empty());
    assert!(h.recorded("monitor.meter.cpu").is_empty());
    let before = h.refresh_count;
    let _ = h.click_recorded("刷新采样");
    assert_eq!(
        h.refresh_count, before,
        "refresh icon disabled while paused"
    );

    // Paused wins over failure; no failure/waiting conflict after resuming.
    h.reset_data();
    h.fast_error("failed while paused", Some(6_000), at + 1_000);
    h.step();
    assert_eq!(h.text_exact("采样已暂停").map(|_| 1).unwrap_or(0), 1);
    assert!(!h.has_text("采样失败"));
    assert!(!h.has_text("重试"));
    h.set_paused(false);
    h.step();
    assert_eq!(h.count_text("采样失败 · 约 6 秒后重试"), 1);
    assert!(!h.has_text("等待首次采样"));
    h.set_refresh_in_flight(true);
    h.step();
    assert_eq!(h.text_exact("采样中…").map(|_| 1).unwrap_or(0), 1);
    assert!(!h.has_text("采样失败"));
    assert!(!h.has_text("采样已暂停"));
}

#[test]
fn processes_docker_and_services_keep_real_actions_and_fail_cleanly() {
    let mut h = TermPierApp::gate_ui_monitor_h5(false);
    h.set_host_name("edge-test");
    let at = 1_700_000_000_000i64;
    h.fast_ok(fast_sample(), at);
    h.system_ok(system_sample(), at);
    h.processes_ok(processes_sample(6), at);
    h.containers_ok(containers_sample(), at);
    h.set_docker_stats(stats_sample(), at);
    h.step();
    assert_eq!(h.recorded("monitor.block.processes").len(), 1);

    // Processes tab: existing real rows and detail entry stay available.
    assert!(h.click_text("进程"));
    h.step();
    assert!(h.has_text("进程 CPU 口径"));
    assert!(h.has_text("proc-05"));
    assert!(!h.has_text("采样失败"));
    let updated: Vec<_> = h
        .texts()
        .iter()
        .filter(|item| item.text.starts_with("更新于 "))
        .collect();
    assert_eq!(updated.len(), 1);
    check_local_clock(&updated[0].text);

    // A failing processes section shows one failure row, no stale list.
    h.processes_error("process list failed detail", Some(4_500), at + 5_000);
    h.step();
    assert_eq!(h.count_text("采样失败 · 约 5 秒后重试"), 1);
    assert_eq!(h.count_text_exact("重试"), 1);
    assert!(!h.has_text("proc-05"));
    assert!(!h.has_text("process list failed"));
    let before = h.refresh_count;
    assert!(h.click_recorded("重试"));
    assert_eq!(h.refresh_count, before + 1);

    // Docker tab: existing real data, stats and log entry are preserved.
    assert!(h.click_text("Docker"));
    h.step();
    assert!(h.has_text("容器（1）"));
    assert!(h.has_text("web"));
    assert!(h.has_text("Docker 上下文端点"));
    assert!(h.has_text("unix:///var/run/docker.sock"));
    assert!(h.has_text("日志：web"));
    assert!(h.has_text("CPU 1.25%"));
    let stat_line = h
        .texts()
        .iter()
        .find(|item| item.text.starts_with("统计采样时间："))
        .expect("docker stats local time line");
    assert!(
        !stat_line.text.contains("UTC"),
        "docker stats time must be local: {}",
        stat_line.text
    );
    check_local_clock(&stat_line.text.replacen("统计采样时间：", "更新于 ", 1));
    let before = h.docker_stats_count;
    assert!(h.click_text("刷新容器统计（按需）"));
    assert_eq!(h.docker_stats_count, before + 1);

    // Services tab: existing real unit list and log entry are preserved.
    assert!(h.click_text("服务"));
    h.step();
    assert!(h.has_text("systemd 服务（1）"));
    assert!(h.has_text("ssh.service"));
    assert!(h.has_text("日志：ssh.service"));
    assert!(h.has_text("active / running"));
    assert!(!h.has_text("采样失败"));

    // Failing services hide stale unit data behind the single compact failure row.
    h.system_error("service listing failed detail", Some(6_000), at + 9_000);
    h.step();
    assert_eq!(h.count_text("采样失败 · 约 6 秒后重试"), 1);
    assert_eq!(h.count_text_exact("重试"), 1);
    assert!(!h.has_text("ssh.service"));
    assert!(!h.has_text("service listing failed"));
    assert!(!h.has_text("systemd 服务（1）"));
}
