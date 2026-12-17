//! Debug-build-only screenshot/self-test scenarios.
//!
//! Enabled only when the debug binary is launched with TERMPIER_SELFTEST=<name>.
//! Release builds compile this module out. Scenarios call the same application
//! operations used by menu/dialog actions; they never touch the network.

use super::TermPierApp;
use crate::demo::*;
use crate::menu::MenuTarget;
use crate::model::*;

impl TermPierApp {
    fn build_demo_a_tabs(&mut self) {
        let host = DEMO_HOST_A_ID;
        let Some(first) = self
            .runtime
            .workspace(host)
            .and_then(|ws| ws.terminals.first().map(|t| t.id.clone()))
        else {
            return;
        };
        self.runtime.run_demo_command(host, &first, "pwd");
        self.runtime.run_demo_command(host, &first, "ls -a");
        let _t2 = self.runtime.copy_terminal(host);
        let t3 = self.runtime.copy_terminal(host);
        let Some(t4) = self.runtime.copy_terminal(host) else {
            return;
        };
        let _ = self.runtime.rename_terminal(host, &t4, "日志");
        self.runtime.close_terminal(host, &first);
        if let Some(t3) = &t3 {
            self.runtime.set_active_terminal(host, t3);
            self.runtime.run_demo_command(host, t3, "help");
        }
        if let Some(ws) = self.runtime.workspace_mut(host) {
            ws.file_dir = "/srv/orders/logs".to_string();
            ws.selected_file = Some("/srv/orders/logs/app.log".to_string());
            ws.file_scroll_y = 0.0;
        }
        self.active_host = Some(host.to_string());
        self.mode = Mode::Ssh;
        self.pending_focus_terminal = true;
    }

    pub(super) fn apply_selftest_scenario(&mut self, scenario: &str) {
        match scenario {
            "normal_empty" => {}
            "normal_db_empty" => {
                self.mode = Mode::Database;
            }
            "normal_db_dialog" => {
                self.mode = Mode::Database;
                self.open_db_dialog(None, None);
            }
            "normal_db_existing" => {
                self.mode = Mode::Database;
                self.selected_db = self.config.db_configs.first().map(|c| c.id.clone());
            }
            "demo_persist_write" => {
                self.settings.theme = ThemeSetting::Dark;
                self.settings.terminal_font_size = 18;
                self.settings.show_hidden_files = true;
                self.save_settings();
                let host = DEMO_HOST_A_ID;
                let prefs = LayoutPrefs {
                    left_visible: false,
                    right_visible: true,
                    left_width: 310.0,
                    right_width: 300.0,
                };
                self.set_layout_in_memory(host, prefs);
                self.persist_layout(host);
                self.active_host = Some(host.to_string());
            }
            "normal_db_added" => {
                self.mode = Mode::Database;
                let _ = self.apply_config(|cfg| {
                    cfg.add_group(GroupKind::Database, "业务库", None)?;
                    let id = cfg
                        .add_db_config(DbConfigDraft {
                            name: "orders-pg".into(),
                            engine: DbEngine::PostgreSql,
                            host: "db.internal".into(),
                            port: Some(5432),
                            username: "app".into(),
                            database: "orders".into(),
                            group_id: None,
                        })?
                        .id;
                    Ok(id)
                });
                self.selected_db = self.config.db_configs.first().map(|c| c.id.clone());
            }
            "normal_ssh_dialog" => {
                self.open_ssh_host_dialog(None, None);
            }
            "normal_ssh_added" => {
                let _ = self.apply_config(|cfg| {
                    let g = cfg.add_group(GroupKind::Ssh, "测试环境", None)?;
                    let h = cfg.add_ssh_host(SshHostDraft {
                        name: "api-01".into(),
                        address: "192.0.2.10".into(),
                        port: 22,
                        username: "dev".into(),
                        env: EnvTag::Test,
                        group_id: Some(g.id),
                    })?;
                    Ok(h.id)
                });
                self.selected_ssh_host = self.config.ssh_hosts.first().map(|h| h.id.clone());
            }
            "normal_group_dialog" => {
                self.open_group_dialog(GroupKind::Ssh, None, None);
            }
            "demo_initial" => {}
            "demo_tabs" => self.build_demo_a_tabs(),
            "demo_b" => {
                self.open_ssh_host(DEMO_HOST_B_ID);
            }
            "demo_restore_a" => {
                self.build_demo_a_tabs();
                self.open_ssh_host(DEMO_HOST_B_ID);
                self.open_ssh_host(DEMO_HOST_A_ID);
            }
            "demo_focus" => {
                self.build_demo_a_tabs();
                self.focus_hosts.insert(DEMO_HOST_A_ID.to_string());
            }
            "demo_focus_restored" => {
                self.build_demo_a_tabs();
                self.focus_hosts.insert(DEMO_HOST_A_ID.to_string());
                self.focus_hosts.remove(DEMO_HOST_A_ID);
            }
            "demo_delete_group_confirm" => {
                self.build_demo_a_tabs();
                self.open_delete_group_confirm(GroupKind::Ssh, DEMO_GROUP_TEST_ID.to_string());
            }
            "demo_light" => {
                self.settings.theme = ThemeSetting::Light;
                self.build_demo_a_tabs();
            }
            "demo_dark" => {
                self.settings.theme = ThemeSetting::Dark;
                self.build_demo_a_tabs();
            }
            "demo_settings" => {
                self.build_demo_a_tabs();
                self.settings_open = true;
            }
            "demo_menu_terminal" => {
                let host = DEMO_HOST_A_ID;
                let Some(first) = self
                    .runtime
                    .workspace(host)
                    .and_then(|ws| ws.terminals.first().map(|t| t.id.clone()))
                else {
                    return;
                };
                self.open_menu(
                    MenuTarget::TerminalBody {
                        host_id: host.to_string(),
                        terminal_id: first,
                    },
                    [430.0, 190.0],
                );
            }
            "demo_menu_tab" => {
                let host = DEMO_HOST_A_ID;
                let Some(first) = self
                    .runtime
                    .workspace(host)
                    .and_then(|ws| ws.terminals.first().map(|t| t.id.clone()))
                else {
                    return;
                };
                self.open_menu(
                    MenuTarget::TerminalTab {
                        host_id: host.to_string(),
                        terminal_id: first,
                    },
                    [250.0, 60.0],
                );
            }
            "demo_menu_file" => {
                let host = DEMO_HOST_A_ID;
                let first_id = self
                    .runtime
                    .workspace(host)
                    .and_then(|ws| ws.terminals.first().map(|t| t.id.clone()));
                if let Some(first_id) = first_id {
                    self.runtime.run_demo_command(host, &first_id, "ls");
                }
                self.open_menu(
                    MenuTarget::FileRow {
                        host_id: host.to_string(),
                        path: "/srv/orders/app.toml".into(),
                    },
                    [230.0, 350.0],
                );
            }
            "demo_menu_group" => {
                self.open_menu(
                    MenuTarget::Group {
                        kind: GroupKind::Ssh,
                        id: DEMO_GROUP_TEST_ID.to_string(),
                    },
                    [300.0, 96.0],
                );
            }
            "demo_reconnect" => {
                self.simulate_reconnect_for_selftest();
            }
            _ => {}
        }
    }

    fn simulate_reconnect_for_selftest(&mut self) {
        let host = DEMO_HOST_A_ID;
        if let Some(ws) = self.runtime.workspace(host) {
            if let Some(tid) = ws.terminals.first().map(|t| t.id.clone()) {
                self.runtime.run_demo_command(host, &tid, "ping demo-host");
                self.runtime.simulate_reconnect(host);
            }
        }
    }
}
