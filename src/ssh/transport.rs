//! Every routed connection owns a single TCP socket. Each later SSH transport
//! runs on a direct-tcpip channel of its authenticated predecessor.
use super::*;
use crate::model::SshHostConfig;
use std::net::Shutdown;
use tokio::net::TcpStream;

type Handle = client::Handle<ClientHandler>;
type Failure = (SshErrorKind, String);

pub(super) struct Endpoint<'a> {
    pub address: &'a str,
    pub port: u16,
    pub user: &'a str,
    pub method: AuthMethod,
    pub identity: Option<&'a str>,
}

impl<'a> From<&'a SshHostConfig> for Endpoint<'a> {
    fn from(host: &'a SshHostConfig) -> Self {
        Self {
            address: &host.address,
            port: host.port,
            user: &host.username,
            method: host.auth_method,
            identity: host.identity_file.as_deref(),
        }
    }
}

// russh owns spawned session tasks even if a handshake future is dropped.
// Closing the root socket tears down all child transports on every exit path.
#[derive(Default)]
pub(super) struct Chain {
    root: Option<std::net::TcpStream>,
    jumps: Vec<Handle>,
}
impl Drop for Chain {
    fn drop(&mut self) {
        if let Some(root) = &self.root {
            let _ = root.shutdown(Shutdown::Both);
        }
    }
}

fn connection_error(error: russh::Error) -> Failure {
    match error {
        russh::Error::UnknownKey => (
            SshErrorKind::HostKeyRejected,
            "主机密钥未被接受或无法核实本地信任记录，连接已取消。".into(),
        ),
        russh::Error::ConnectionTimeout
        | russh::Error::InactivityTimeout
        | russh::Error::KeepaliveTimeout => (SshErrorKind::Timeout, "SSH 连接超时。".into()),
        other => (SshErrorKind::Network, format!("SSH 连接失败：{other}")),
    }
}

impl Chain {
    async fn open(
        &mut self,
        endpoint: &Endpoint<'_>,
        handler: ClientHandler,
        config: Arc<client::Config>,
    ) -> Result<Handle, Failure> {
        let host = route::socket_host(endpoint.address);
        if let Some(gateway) = self.jumps.last() {
            let channel = gateway
                .channel_open_direct_tcpip(host, u32::from(endpoint.port), "127.0.0.1", 0)
                .await
                .map_err(|_| {
                    (
                        SshErrorKind::OpenRejected,
                        "跳板机无法打开到下一跳的通道，已停止连接。".to_string(),
                    )
                })?;
            return client::connect_stream(config, channel.into_stream(), handler)
                .await
                .map_err(connection_error);
        }
        let socket = TcpStream::connect((host, endpoint.port))
            .await
            .and_then(|s| s.into_std())
            .map_err(|e| (SshErrorKind::Network, format!("SSH 连接失败：{e}")))?;
        if config.nodelay {
            let _ = socket.set_nodelay(true);
        }
        let io_error = |_| (SshErrorKind::Network, "无法建立 SSH 传输。".to_string());
        self.root = Some(socket.try_clone().map_err(io_error)?);
        client::connect_stream(
            config,
            TcpStream::from_std(socket).map_err(io_error)?,
            handler,
        )
        .await
        .map_err(connection_error)
    }
}

pub(super) struct Setup<'a> {
    pub workspace: &'a str,
    pub generation: u64,
    pub events: &'a std::sync::mpsc::SyncSender<SshEvent>,
    pub commands: &'a mut mpsc::UnboundedReceiver<ConnCommand>,
    pub pending: Arc<PendingKey>,
    pub counter: Arc<AtomicU64>,
    pub db_path: PathBuf,
    pub profile: Profile,
    pub keepalive_secs: u32,
}

impl Setup<'_> {
    fn status(&self, status: SshStatus) {
        let _ = self.events.send(SshEvent::Status {
            host_id: self.workspace.into(),
            generation: self.generation,
            status,
        });
    }

    async fn hop_secret(&mut self, hop: &SshHostConfig) -> Result<Zeroizing<String>, Failure> {
        let reference = crate::credentials::credential_ref(
            self.profile.dir_name(),
            &hop.id,
            hop.auth_method.db_str(),
        );
        if hop.credential_ref.as_ref() == Some(&reference) {
            let loaded =
                tokio::task::spawn_blocking(move || crate::credentials::load_secret(&reference))
                    .await;
            if let Ok(Ok(Some(secret))) = loaded {
                return Ok(secret);
            }
        }
        let prompt_id = self.counter.fetch_add(1, Ordering::Relaxed);
        let field = if hop.auth_method == AuthMethod::PublicKey {
            "私钥口令（未加密可留空）"
        } else {
            "密码"
        };
        self.events
            .send(SshEvent::KeyboardInteractivePrompt {
                local_jump_credential: true,
                host_id: self.workspace.into(),
                generation: self.generation,
                prompt_id,
                name: String::new(),
                instructions: format!(
                    "{} · {}@{}:{}",
                    hop.name, hop.username, hop.address, hop.port
                ),
                prompts: vec![(field.into(), false)],
            })
            .map_err(|_| (SshErrorKind::Cancelled, "已取消跳板机认证。".to_string()))?;
        let mut answers = keyboard_answers(self.commands, prompt_id, 1).await?;
        Ok(answers.remove(0))
    }

    async fn authenticate(
        &mut self,
        handle: &mut Handle,
        endpoint: &Endpoint<'_>,
        secret: &str,
    ) -> Result<(), Failure> {
        match endpoint.method {
            AuthMethod::Password => authenticate_password(handle, endpoint.user, secret).await,
            AuthMethod::PublicKey => {
                authenticate_public_key_file(handle, endpoint.user, endpoint.identity, secret).await
            }
            AuthMethod::Agent => authenticate_agent(handle, endpoint.user).await,
            AuthMethod::KeyboardInteractive => {
                authenticate_keyboard_interactive(
                    handle,
                    endpoint.user,
                    self.workspace,
                    self.generation,
                    self.events,
                    self.commands,
                    &self.counter,
                )
                .await
            }
        }
    }

    async fn step(
        &mut self,
        chain: &mut Chain,
        endpoint: &Endpoint<'_>,
        hop: Option<&SshHostConfig>,
        target_secret: &str,
    ) -> Result<Handle, Failure> {
        self.status(SshStatus::VerifyingHostKey);
        let handler = ClientHandler {
            host_id: self.workspace.into(),
            generation: self.generation,
            host: endpoint.address.into(),
            port: endpoint.port,
            events: self.events.clone(),
            pending: Arc::downgrade(&self.pending),
            prompt_counter: self.counter.clone(),
            db_path: self.db_path.clone(),
            profile: self.profile,
        };
        let secs = hop
            .and_then(|h| h.connection_overrides.keepalive_secs)
            .unwrap_or(self.keepalive_secs);
        let config = Arc::new(client::Config {
            inactivity_timeout: None,
            keepalive_interval: (secs > 0).then(|| Duration::from_secs(u64::from(secs))),
            ..Default::default()
        });
        let mut handle = tokio::time::timeout(
            Duration::from_secs(120),
            chain.open(endpoint, handler, config),
        )
        .await
        .map_err(|_| {
            (
                SshErrorKind::Timeout,
                "SSH 连接或主机校验超时。".to_string(),
            )
        })??;
        self.status(SshStatus::Authenticating);
        if let Some(h) = hop {
            // A jump never receives the target's password or save preference.
            let secret = match h.auth_method {
                AuthMethod::Password | AuthMethod::PublicKey => self.hop_secret(h).await?,
                _ => Zeroizing::new(String::new()),
            };
            self.authenticate(&mut handle, endpoint, &secret).await?;
        } else {
            self.authenticate(&mut handle, endpoint, target_secret)
                .await?;
        }
        Ok(handle)
    }

    pub async fn establish(
        mut self,
        route: Option<ProxyRoute>,
        target: Endpoint<'_>,
        password: &str,
    ) -> Result<(Handle, Chain), Failure> {
        let mut chain = Chain::default();
        if let Some(route) = route.filter(|r| !r.jumps.is_empty()) {
            for index in 0..=route.jumps.len() {
                let label = route.step(index);
                let _ = self.events.send(SshEvent::RouteStep {
                    host_id: self.workspace.into(),
                    generation: self.generation,
                    label: label.clone(),
                });
                let hop = route.jumps.get(index);
                let endpoint = hop.map(Endpoint::from);
                let handle = self
                    .step(
                        &mut chain,
                        endpoint.as_ref().unwrap_or(&target),
                        hop,
                        password,
                    )
                    .await
                    .map_err(|(kind, message)| (kind, format!("{label}：{message}")))?;
                if hop.is_none() {
                    return Ok((handle, chain));
                }
                chain.jumps.push(handle);
            }
            unreachable!("a route always ends with its target");
        }
        let handle = self.step(&mut chain, &target, None, password).await?;
        Ok((handle, chain))
    }
}
