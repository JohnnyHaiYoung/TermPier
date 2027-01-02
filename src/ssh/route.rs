//! Resolve the entire saved route before opening a socket. Only a missing
//! ProxyJump setting means direct. A broken reference must stay broken.
use crate::config::{is_valid_host_address, ConfigState};
use crate::model::SshHostConfig;
use std::collections::HashSet;
use std::net::IpAddr;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProxyRoute {
    pub(super) target: SshHostConfig,
    pub(super) jumps: Vec<SshHostConfig>,
}

pub(super) fn socket_host(address: &str) -> &str {
    address
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(address)
}

fn normalized(address: &str) -> String {
    let address = socket_host(address);
    address
        .parse::<IpAddr>()
        .map(|ip| ip.to_canonical().to_string())
        .unwrap_or_else(|_| address.trim_end_matches('.').to_ascii_lowercase())
}

fn legacy_match(value: &str, h: &SshHostConfig) -> bool {
    if value == h.name || value == h.id {
        return true;
    }
    let endpoint = match value.rsplit_once('@') {
        Some((user, rest)) if user == h.username => rest,
        Some(_) => return false,
        None => value,
    };
    if endpoint == h.name || normalized(endpoint) == normalized(&h.address) {
        return true;
    }
    let Some((name, port)) = endpoint.rsplit_once(':') else {
        return false;
    };
    port.parse::<u16>() == Ok(h.port)
        && (name == h.name || normalized(name) == normalized(&h.address))
}

fn lookup<'a>(config: &'a ConfigState, key: &str) -> Result<&'a SshHostConfig, &'static str> {
    let key = key.trim();
    if key.is_empty() || key.contains("://") || key.chars().any(char::is_control) {
        return Err("跳板机配置无效，请重新选择。");
    }
    let mut candidates = config
        .ssh_hosts
        .iter()
        .filter(|h| match key.strip_prefix("id:") {
            Some(id) => h.id == id,
            None => legacy_match(key, h),
        });
    let found = candidates
        .next()
        .ok_or("找不到已保存的跳板机，请重新选择。")?;
    if candidates.next().is_some() {
        return Err("跳板机匹配到多台服务器，请按账号与地址重新选择。");
    }
    Ok(found)
}

impl ProxyRoute {
    pub(crate) fn preview(config: &ConfigState, spec: &str) -> Result<String, &'static str> {
        let mut path = String::from("本机");
        for key in spec.split(',') {
            let host = lookup(config, key)?;
            let route = Self::resolve(config, &host.id)?;
            for h in route.jumps.iter().chain(std::iter::once(host)) {
                path.push_str(" → ");
                path.push_str(&h.name);
            }
        }
        Ok(path)
    }
    pub fn matches_target(&self, host: &str, port: u16, username: &str) -> bool {
        self.target.address == host && self.target.port == port && self.target.username == username
    }
    /// Recents, tags and other presentation metadata can change while credentials load.
    pub(crate) fn same_path(&self, other: &Self) -> bool {
        fn endpoints(r: &ProxyRoute) -> impl Iterator<Item = &SshHostConfig> {
            r.jumps.iter().chain(std::iter::once(&r.target))
        }
        self.jumps.len() == other.jumps.len()
            && endpoints(self).zip(endpoints(other)).all(|(a, b)| {
                a.id == b.id
                    && a.address == b.address
                    && a.port == b.port
                    && a.username == b.username
                    && a.auth_method == b.auth_method
                    && a.identity_file == b.identity_file
                    && a.credential_ref == b.credential_ref
            })
    }
    pub fn resolve(config: &ConfigState, target_id: &str) -> Result<Self, &'static str> {
        let target = config.host(target_id).ok_or("目标服务器已被删除。")?;
        // Explicit stack avoids recursion on malformed or deeply nested imports.
        // Expand dependencies before their owner and preserve comma-list order.
        let mut stack = vec![(target, false)];
        let mut ids = HashSet::new();
        let mut endpoints = HashSet::new();
        let mut jumps = Vec::new();
        while let Some((host, expanded)) = stack.pop() {
            if expanded {
                if host.id != target.id {
                    jumps.push(host.clone());
                }
                continue;
            }
            if host.port == 0
                || !is_valid_host_address(&host.address)
                || host.username.trim().is_empty()
                || host.address.trim() != host.address
            {
                return Err("SSH 路径中存在无效的地址、端口或账号。");
            }
            if !ids.insert(&host.id) || !endpoints.insert((normalized(&host.address), host.port)) {
                return Err("跳板机路径包含重复端点或形成循环。");
            }
            stack.push((host, true));
            if let Some(spec) = &host.proxy_jump {
                for key in spec.rsplit(',') {
                    let next = lookup(config, key)?;
                    if stack.len() > config.ssh_hosts.len() {
                        return Err("跳板机路径包含重复端点或形成循环。");
                    }
                    stack.push((next, false));
                }
            }
        }
        Ok(Self {
            target: target.clone(),
            jumps,
        })
    }

    pub fn jumps(&self) -> &[SshHostConfig] {
        &self.jumps
    }

    pub fn description(&self) -> String {
        std::iter::once("本机")
            .chain(self.jumps.iter().map(|h| h.name.as_str()))
            .chain(std::iter::once(self.target.name.as_str()))
            .collect::<Vec<_>>()
            .join(" → ")
    }

    pub(super) fn step(&self, index: usize) -> String {
        let host = self.jumps.get(index).unwrap_or(&self.target);
        let role = if index == self.jumps.len() {
            "目标服务器"
        } else {
            "跳板机"
        };
        format!(
            "第 {}/{} 跳 · {role} {} · {}@{}:{}",
            index + 1,
            self.jumps.len() + 1,
            host.name,
            host.username,
            host.address,
            host.port
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{EnvTag, SshHostDraft};

    fn sample() -> ConfigState {
        let mut c = ConfigState::default();
        for name in ["edge", "inner", "app"] {
            c.add_ssh_host(SshHostDraft {
                name: name.into(),
                address: format!("{name}.example"),
                port: 2222,
                username: "ops".into(),
                env: EnvTag::Test,
                group_id: None,
            })
            .unwrap();
        }
        c
    }
    #[test]
    fn pinned_id_survives_rename_and_nested_route_is_entry_first() {
        let mut c = sample();
        let id = c.ssh_hosts[2].id.clone();
        assert!(ProxyRoute::resolve(&c, &id).unwrap().jumps().is_empty());
        c.ssh_hosts[1].proxy_jump = Some(format!("id:{}", c.ssh_hosts[0].id));
        c.ssh_hosts[0].name = "new".into();
        c.ssh_hosts[2].proxy_jump = Some("ops@inner.example:2222".into());
        let route = ProxyRoute::resolve(&c, &id).unwrap();
        assert_eq!(route.description(), "本机 → new → inner → app");
        c.ssh_hosts.remove(0);
        assert!(ProxyRoute::resolve(&c, &id).is_err());
        assert_eq!(route.jumps().len(), 2);
    }
    #[test]
    fn changing_the_path_while_waiting_for_credentials_requires_a_new_login() {
        let mut c = sample();
        let id = c.ssh_hosts[2].id.clone();
        c.ssh_hosts[2].proxy_jump = Some("ops@inner".into());
        let shown = ProxyRoute::resolve(&c, &id).unwrap();
        c.ssh_hosts[1].last_used_at = Some(123);
        assert!(shown.same_path(&ProxyRoute::resolve(&c, &id).unwrap()));
        c.ssh_hosts[1].port += 1;
        assert!(!shown.same_path(&ProxyRoute::resolve(&c, &id).unwrap()));
        c.ssh_hosts[2].proxy_jump = None;
        assert!(!shown.same_path(&ProxyRoute::resolve(&c, &id).unwrap()));
    }
    #[test]
    fn explicit_chain_and_broken_routes_never_resolve_as_direct() {
        let mut c = sample();
        let id = c.ssh_hosts[2].id.clone();
        c.ssh_hosts[2].proxy_jump = Some("edge,inner".into());
        assert_eq!(
            ProxyRoute::resolve(&c, &id).unwrap().description(),
            "本机 → edge → inner → app"
        );
        for bad in [
            "",
            "missing",
            "edge,",
            ",inner",
            "app",
            "edge,edge",
            "ops@edge.example:22",
            "ssh://secret@edge",
        ] {
            c.ssh_hosts[2].proxy_jump = Some(bad.into());
            assert!(ProxyRoute::resolve(&c, &id).is_err());
        }
        c.ssh_hosts[2].proxy_jump = Some("inner".into());
        c.ssh_hosts[1].proxy_jump = Some("edge".into());
        c.ssh_hosts[0].proxy_jump = Some("app".into());
        assert!(ProxyRoute::resolve(&c, &id).is_err());
    }
    #[test]
    fn ambiguous_alias_and_same_endpoint_under_different_ids_are_blocked() {
        let mut c = sample();
        let id = c.ssh_hosts[2].id.clone();
        c.ssh_hosts[2].proxy_jump = Some("edge".into());
        c.ssh_hosts[1].name = "edge".into();
        assert!(ProxyRoute::resolve(&c, &id).is_err());
        c.ssh_hosts[2].proxy_jump = Some(format!("id:{}", c.ssh_hosts[1].id));
        assert!(ProxyRoute::resolve(&c, &id).is_ok());
        c.ssh_hosts[1].address = "APP.example.".into();
        assert!(ProxyRoute::resolve(&c, &id).is_err());
        c.ssh_hosts[1].address = "[::1]".into();
        c.ssh_hosts[2].address = "::1".into();
        assert!(ProxyRoute::resolve(&c, &id).is_err());
    }
}
