use ring::{
    pbkdf2,
    rand::{SecureRandom, SystemRandom},
};
use russh::{
    keys::{Algorithm, PrivateKey},
    server::{Auth, ChannelOpenHandle, Msg, Session},
    Channel, ChannelId, ChannelOpenFailure, Disconnect, MethodKind, MethodSet,
};
use russh_sftp::protocol::{
    Attrs, Data, File as SftpFile, FileAttributes, Handle, Name, OpenFlags, SftpHandle, SftpString,
    Status, StatusCode, Version,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, OpenOptions},
    io,
    net::SocketAddr,
    num::NonZeroU32,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{mpsc, Arc},
    thread::{self, JoinHandle},
    time::Duration,
};
use tokio::{
    fs as tokio_fs,
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
    process::Command,
    sync::{oneshot, watch, Semaphore},
    task::JoinSet,
};

pub const SSH_PORT: u16 = 2223;
pub const SSH_CONFIG_PATH: &str = "/var/local/easydu/ssh.json";
const LEGACY_SSH_CONFIG_PATH: &str = "/mnt/us/easydu/ssh.json";
const SSH_USER: &str = "root";
const PASSWORD_ROUNDS: NonZeroU32 = NonZeroU32::new(100_000).unwrap();
const PASSWORD_LEN: usize = 32;
/// Resource caps (H3). Conservative for a single-user Kindle: normal
/// ssh/scp/sftp clients use 1 connection, a handful of channels and
/// a handful of open handles, so these only bite runaway/abusive peers.
const MAX_CONNECTIONS: usize = 8;
const MAX_CHANNELS_PER_CONNECTION: usize = 32;
const MAX_SFTP_HANDLES: usize = 64;
/// Concurrent PBKDF2 verifications allowed service-wide. Excess
/// password attempts are rejected immediately instead of queueing
/// CPU work on the single-core reader.
const MAX_PASSWORD_VERIFIES: usize = 2;
/// After the shell child exits, keep draining its pipes (M6) but give up
/// if a grandchild holds a pipe open with no output for this long.
const SHELL_DRAIN_IDLE_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SshSettings {
    #[serde(skip)]
    pub allow_passwordless: bool,
    #[serde(default)]
    password_salt: Vec<u8>,
    #[serde(default)]
    password_hash: Vec<u8>,
    #[serde(default)]
    host_key_openssh: Option<String>,
}

impl SshSettings {
    pub fn load() -> Self {
        match fs::read_to_string(SSH_CONFIG_PATH) {
            Ok(raw) => match serde_json::from_str::<Self>(&raw) {
                Ok(cfg) => return cfg,
                Err(err) => {
                    eprintln!("[easydu] warning: failed to parse SSH config {SSH_CONFIG_PATH}: {err}");
                    // Do not fall back to legacy credentials when the new config exists but is corrupt.
                    return Self::default();
                }
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                eprintln!("[easydu] warning: failed to read SSH config {SSH_CONFIG_PATH}: {err}");
                return Self::default();
            }
        }
        if let Ok(raw) = fs::read_to_string(LEGACY_SSH_CONFIG_PATH) {
            match serde_json::from_str::<Self>(&raw) {
                Ok(cfg) => {
                    eprintln!("[easydu] migrating SSH config from {LEGACY_SSH_CONFIG_PATH} to {SSH_CONFIG_PATH}");
                    if cfg.save().is_ok() {
                        if let Err(err) = fs::remove_file(LEGACY_SSH_CONFIG_PATH) {
                            eprintln!(
                                "[easydu] warning: failed to remove legacy SSH config {LEGACY_SSH_CONFIG_PATH}: {err}"
                            );
                        }
                    }
                    return cfg;
                }
                Err(err) => {
                    eprintln!("[easydu] warning: failed to parse legacy SSH config {LEGACY_SSH_CONFIG_PATH}: {err}");
                }
            }
        }
        Self::default()
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Path::new(SSH_CONFIG_PATH);
        let parent = path.parent().ok_or("SSH config path has no parent")?;
        fs::create_dir_all(parent).map_err(|e| format!("创建 SSH 配置目录失败：{e}"))?;
        let data =
            serde_json::to_vec_pretty(self).map_err(|e| format!("序列化 SSH 配置失败：{e}"))?;
        let temp = path.with_extension("json.tmp");
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&temp)
            .map_err(|e| format!("写入 SSH 配置失败：{e}"))?;
        use std::io::Write;
        file.write_all(&data)
            .map_err(|e| format!("写入 SSH 配置失败：{e}"))?;
        file.sync_all()
            .map_err(|e| format!("同步 SSH 配置失败：{e}"))?;
        fs::set_permissions(&temp, fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("设置 SSH 配置权限失败：{e}"))?;
        fs::rename(&temp, path).map_err(|e| format!("保存 SSH 配置失败：{e}"))?;
        crate::state::sync_parent_dir(path);
        Ok(())
    }

    pub fn has_password(&self) -> bool {
        self.password_salt.len() == 16 && self.password_hash.len() == PASSWORD_LEN
    }

    pub fn set_password(&mut self, password: &str) -> Result<(), String> {
        if password.chars().count() < 8 {
            return Err("密码至少需要 8 个字符".into());
        }
        if password.len() > 128 {
            return Err("密码过长".into());
        }
        let rng = SystemRandom::new();
        let mut salt = vec![0; 16];
        rng.fill(&mut salt).map_err(|_| "生成密码盐失败")?;
        let mut hash = vec![0; PASSWORD_LEN];
        pbkdf2::derive(
            pbkdf2::PBKDF2_HMAC_SHA256,
            PASSWORD_ROUNDS,
            &salt,
            password.as_bytes(),
            &mut hash,
        );
        self.password_salt = salt;
        self.password_hash = hash;
        Ok(())
    }

    fn verify_password(&self, password: &str) -> bool {
        self.has_password()
            && pbkdf2::verify(
                pbkdf2::PBKDF2_HMAC_SHA256,
                PASSWORD_ROUNDS,
                &self.password_salt,
                password.as_bytes(),
                &self.password_hash,
            )
            .is_ok()
    }

    fn prepare_host_key(&mut self) -> Result<PrivateKey, String> {
        if let Some(encoded) = self.host_key_openssh.as_deref() {
            return PrivateKey::from_openssh(encoded)
                .map_err(|e| format!("读取 SSH 主机密钥失败：{e}"));
        }
        let key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519)
            .map_err(|e| format!("生成 SSH 主机密钥失败：{e}"))?;
        self.host_key_openssh = Some(
            key.to_openssh(russh::keys::ssh_key::LineEnding::LF)
                .map_err(|e| format!("编码 SSH 主机密钥失败：{e}"))?
                .to_string(),
        );
        self.save()?;
        Ok(key)
    }
}

pub struct SshService {
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
    firewall_rule_added: bool,
}

impl SshService {
    pub fn start(settings: &mut SshSettings) -> Result<Self, String> {
        if !settings.allow_passwordless && !settings.has_password() {
            return Err("请先设置独立 SSH 密码，或打开免密码登录".into());
        }
        let host_key = settings.prepare_host_key()?;
        let settings = settings.clone();
        let (stop_tx, stop_rx) = oneshot::channel();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("easydu-ssh".into())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        let _ = ready_tx.send(Err(format!("创建 SSH 运行时失败：{error}")));
                        return;
                    }
                };
                runtime.block_on(async move {
                    let listener = match tokio::net::TcpListener::bind(("0.0.0.0", SSH_PORT)).await
                    {
                        Ok(listener) => listener,
                        Err(error) => {
                            let _ =
                                ready_tx.send(Err(format!("监听端口 {SSH_PORT} 失败：{error}")));
                            return;
                        }
                    };
                    let config = russh::server::Config {
                        // M12: only advertise what we actually implement
                        // (none for the passwordless/probe path, password).
                        // Publickey/hostbased/keyboard-interactive were
                        // advertised by default but always rejected, which
                        // makes clients waste attempts and misleads audits.
                        methods: MethodSet::from(
                            [MethodKind::None, MethodKind::Password].as_slice(),
                        ),
                        // Real password failures stay throttled at 1s, but
                        // the initial "none" probe every OpenSSH client
                        // sends must not be delayed (it is not a guess).
                        auth_rejection_time: Duration::from_secs(1),
                        auth_rejection_time_initial: Some(Duration::ZERO),
                        nodelay: true,
                        keepalive_interval: Some(Duration::from_secs(60)),
                        keepalive_max: 3,
                        keys: vec![host_key],
                        ..Default::default()
                    };
                    let config = Arc::new(config);
                    let settings = Arc::new(settings);
                    // H3: own accept loop (instead of run_on_socket, whose
                    // new_client cannot refuse) so excess connections are
                    // dropped before any SSH handshake work is spawned.
                    let connection_slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
                    let verify_slots = Arc::new(Semaphore::new(MAX_PASSWORD_VERIFIES));
                    let (shutdown_tx, shutdown_rx) = watch::channel(false);
                    let mut sessions: JoinSet<()> = JoinSet::new();
                    let _ = ready_tx.send(Ok(()));
                    let mut stop_rx = stop_rx;
                    loop {
                        // Reap finished sessions so the JoinSet cannot grow.
                        while sessions.try_join_next().is_some() {}
                        tokio::select! {
                            _ = &mut stop_rx => break,
                            accepted = listener.accept() => match accepted {
                                Ok((socket, peer)) => {
                                    let Ok(permit) =
                                        Arc::clone(&connection_slots).try_acquire_owned()
                                    else {
                                        eprintln!(
                                            "[easydu] ssh connection from {peer} rejected: \
                                             {MAX_CONNECTIONS} connections already open"
                                        );
                                        drop(socket);
                                        continue;
                                    };
                                    eprintln!("[easydu] ssh connection from {peer}");
                                    let config = Arc::clone(&config);
                                    let handler = EasyDuSshSession {
                                        settings: (*settings).clone(),
                                        peer: Some(peer),
                                        channels: HashMap::new(),
                                        open_channels: HashSet::new(),
                                        sftp_channels: HashSet::new(),
                                        verify_slots: Arc::clone(&verify_slots),
                                    };
                                    let mut shutdown_rx = shutdown_rx.clone();
                                    sessions.spawn(async move {
                                        let _permit = permit;
                                        // run_stream does not apply
                                        // config.nodelay (run_on_socket did).
                                        let _ = socket.set_nodelay(true);
                                        let session = match russh::server::run_stream(
                                            config, socket, handler,
                                        )
                                        .await
                                        {
                                            Ok(session) => session,
                                            Err(error) => {
                                                eprintln!(
                                                    "[easydu] ssh handshake from {peer} \
                                                     failed: {error}"
                                                );
                                                return;
                                            }
                                        };
                                        let handle = session.handle();
                                        tokio::select! {
                                            _ = shutdown_rx.changed() => {
                                                let _ = handle
                                                    .disconnect(
                                                        Disconnect::ByApplication,
                                                        "EasyDu SSH 已关闭".into(),
                                                        String::new(),
                                                    )
                                                    .await;
                                            }
                                            result = session => {
                                                if let Err(error) = result {
                                                    eprintln!(
                                                        "[easydu] ssh session from {peer} \
                                                         ended with error: {error}"
                                                    );
                                                }
                                            }
                                        }
                                    });
                                }
                                Err(error) => {
                                    // e.g. EMFILE: log and back off instead
                                    // of busy-spinning on accept.
                                    eprintln!("[easydu] ssh accept failed: {error}");
                                    tokio::time::sleep(Duration::from_millis(100)).await;
                                }
                            }
                        }
                    }
                    let _ = shutdown_tx.send(true);
                    // Give sessions a brief chance to disconnect cleanly,
                    // then abort stragglers (e.g. an idle SFTP subsystem
                    // whose handler is still awaited) so stop() cannot hang.
                    let drain = async {
                        while sessions.join_next().await.is_some() {}
                    };
                    if tokio::time::timeout(Duration::from_secs(2), drain)
                        .await
                        .is_err()
                    {
                        sessions.abort_all();
                        while sessions.join_next().await.is_some() {}
                    }
                });
            })
            .map_err(|e| format!("启动 SSH 服务线程失败：{e}"))?;

        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => {
                let mut service = Self {
                    stop: Some(stop_tx),
                    thread: Some(thread),
                    firewall_rule_added: false,
                };
                match add_firewall_rule() {
                    Ok(added) => {
                        service.firewall_rule_added = added;
                        Ok(service)
                    }
                    Err(error) => {
                        service.stop();
                        Err(error)
                    }
                }
            }
            Ok(Err(error)) => {
                let _ = thread.join();
                Err(error)
            }
            Err(error) => {
                let _ = stop_tx.send(());
                let _ = thread.join();
                Err(format!("等待 SSH 服务启动失败：{error}"))
            }
        }
    }

    /// Health check for the UI loop: false once the service
    /// thread has exited on its own (panic / runtime failure).
    pub fn is_running(&self) -> bool {
        self.thread
            .as_ref()
            .is_some_and(|t| !t.is_finished())
    }

    pub fn stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        if self.firewall_rule_added {
            match remove_firewall_rule() {
                Ok(()) => self.firewall_rule_added = false,
                Err(error) => eprintln!("[easydu] failed to remove its SSH firewall rule: {error}"),
            }
        }
    }
}

#[cfg(target_os = "linux")]
const RFC1918_SUBNETS: &[&str] = &["192.168.0.0/16", "10.0.0.0/8", "172.16.0.0/12"];

#[cfg(target_os = "linux")]
fn add_firewall_rule() -> Result<bool, String> {
    // Only LAN (RFC1918) sources may reach the SSH port
    // (user-local restriction); each iptables call is time-boxed
    // so a hung iptables cannot wedge startup/shutdown.
    let port = SSH_PORT.to_string();
    let mut added_any = false;
    for subnet in RFC1918_SUBNETS {
        let rule = [
            "-i",
            "wlan0",
            "-s",
            subnet,
            "-p",
            "tcp",
            "--dport",
            &port,
            "-m",
            "conntrack",
            "--ctstate",
            "NEW,ESTABLISHED",
            "-j",
            "ACCEPT",
        ];
        let mut check_args = vec!["-C", "INPUT"];
        check_args.extend(rule);
        let exists = crate::device::run_command_timeout(
            "iptables",
            &check_args,
            Duration::from_secs(5),
        )
        .ok_or_else(|| format!("检查 {port} ({subnet}) 防火墙规则失败（超时或无法执行）"))?
        .status;
        if exists.success() {
            continue;
        }
        let mut insert_args = vec!["-I", "INPUT", "1"];
        insert_args.extend(rule);
        let inserted = crate::device::run_command_timeout(
            "iptables",
            &insert_args,
            Duration::from_secs(5),
        )
        .ok_or_else(|| format!("添加 {port} ({subnet}) 防火墙规则失败（超时或无法执行）"))?
        .status;
        if !inserted.success() {
            let _ = remove_firewall_rule();
            return Err(format!("添加 wlan0 TCP {port} ({subnet}) 防火墙规则失败"));
        }
        added_any = true;
    }
    if added_any {
        eprintln!("[easydu] added wlan0 TCP {port} RFC1918 firewall rules");
    }
    Ok(added_any)
}

#[cfg(not(target_os = "linux"))]
fn add_firewall_rule() -> Result<bool, String> {
    Ok(false)
}

#[cfg(target_os = "linux")]
fn remove_firewall_rule() -> Result<(), String> {
    let port = SSH_PORT.to_string();
    let mut last_err = None;
    for subnet in RFC1918_SUBNETS {
        // A missing rule (non-zero status) is fine: it may never
        // have been added, or cleanup already removed it. Only a
        // spawn failure / timeout is reported.
        let res = crate::device::run_command_timeout(
            "iptables",
            &[
                "-D",
                "INPUT",
                "-i",
                "wlan0",
                "-s",
                subnet,
                "-p",
                "tcp",
                "--dport",
                &port,
                "-m",
                "conntrack",
                "--ctstate",
                "NEW,ESTABLISHED",
                "-j",
                "ACCEPT",
            ],
            Duration::from_secs(5),
        );
        if res.is_none() {
            last_err = Some(format!(
                "删除 {port} ({subnet}) 防火墙规则失败（超时或无法执行）"
            ));
        }
    }
    if let Some(err) = last_err {
        return Err(err);
    }
    eprintln!("[easydu] removed wlan0 TCP {port} RFC1918 firewall rules");
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn remove_firewall_rule() -> Result<(), String> {
    Ok(())
}

impl Drop for SshService {
    fn drop(&mut self) {
        self.stop();
    }
}

struct EasyDuSshSession {
    settings: SshSettings,
    peer: Option<SocketAddr>,
    channels: HashMap<ChannelId, Channel<Msg>>,
    /// Every accepted session channel not yet closed by the peer, including
    /// ones already handed to a shell/exec/SFTP task (H3 accounting).
    open_channels: HashSet<ChannelId>,
    sftp_channels: HashSet<ChannelId>,
    verify_slots: Arc<Semaphore>,
}

impl EasyDuSshSession {
    fn peer_label(&self) -> String {
        self.peer
            .map(|peer| peer.to_string())
            .unwrap_or_else(|| "unknown".into())
    }

    /// M13: log who authenticated and how. Never log the password, the
    /// attempted username (attacker-controlled, log-injection risk) or
    /// any command line.
    fn log_auth(&self, method: &str, accepted: bool) {
        eprintln!(
            "[easydu] ssh auth {} peer={} method={method}",
            if accepted { "accepted" } else { "rejected" },
            self.peer_label()
        );
    }

    /// M13: log the channel type only, with fixed strings (never the
    /// client-supplied subsystem name or exec command).
    fn log_channel(&self, kind: &str, id: ChannelId) {
        eprintln!(
            "[easydu] ssh channel peer={} type={kind} id={id:?}",
            self.peer_label()
        );
    }
}

impl russh::server::Handler for EasyDuSshSession {
    type Error = russh::Error;

    async fn auth_none(&mut self, user: &str) -> Result<Auth, Self::Error> {
        // Note: OpenSSH sends this as a probe before password auth, so a
        // "rejected method=none" line followed by password success is the
        // normal password login, not an attack.
        let accepted = user == SSH_USER && self.settings.allow_passwordless;
        self.log_auth("none", accepted);
        Ok(if accepted {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        // set_password caps at 128 bytes; longer guesses can never
        // match and must not cost a PBKDF2 run.
        let accepted = if user != SSH_USER || password.len() > 128 {
            false
        } else if self.settings.allow_passwordless {
            true
        } else {
            // PBKDF2 (100k rounds) on the blocking pool, capped
            // service-wide: it must not stall the current-thread
            // runtime (accept loop + every other connection), and
            // excess attempts are rejected instead of queued.
            match Arc::clone(&self.verify_slots).try_acquire_owned() {
                Ok(_permit) => {
                    let settings = self.settings.clone();
                    let password = password.to_string();
                    tokio::task::spawn_blocking(move || {
                        settings.verify_password(&password)
                    })
                    .await
                    .unwrap_or(false)
                }
                Err(_) => {
                    eprintln!(
                        "[easydu] ssh auth rejected peer={} method=password reason=verify-limit",
                        self.peer_label()
                    );
                    false
                }
            }
        };
        self.log_auth("password", accepted);
        Ok(if accepted {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        if self.open_channels.len() >= MAX_CHANNELS_PER_CONNECTION {
            eprintln!(
                "[easydu] ssh channel rejected peer={} reason=channel-limit \
                 ({MAX_CHANNELS_PER_CONNECTION} already open)",
                self.peer_label()
            );
            reply.reject(ChannelOpenFailure::ResourceShortage).await;
            return Ok(());
        }
        self.open_channels.insert(channel.id());
        self.channels.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn pty_request(
        &mut self,
        id: ChannelId,
        _: &str,
        _: u32,
        _: u32,
        _: u32,
        _: u32,
        _: &[(russh::Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.log_channel("pty", id);
        session.channel_success(id)?;
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        id: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if name != "sftp" {
            self.log_channel("subsystem-rejected", id);
            session.channel_failure(id)?;
            return Ok(());
        }
        let Some(channel) = self.channels.remove(&id) else {
            session.channel_failure(id)?;
            return Ok(());
        };
        self.log_channel("sftp", id);
        self.sftp_channels.insert(id);
        session.channel_success(id)?;
        // Spawn like shell/exec: awaiting here would block the
        // handler (and thus every other channel request on this
        // connection) for the whole SFTP session, and channel_eof
        // could never be processed to reclaim the channel.
        // `russh_sftp::server::run` spawns internally and returns immediately,
        // so closing the channel here would tear down SFTP before the client
        // can send its first request. Closing happens in `channel_eof`.
        tokio::spawn(async move {
            russh_sftp::server::run(channel.into_stream(), RootSftp::default()).await;
        });
        Ok(())
    }

    async fn exec_request(
        &mut self,
        id: ChannelId,
        command: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let Some(channel) = self.channels.remove(&id) else {
            session.channel_failure(id)?;
            return Ok(());
        };
        // Type only: the command itself is never logged (M13).
        self.log_channel("exec", id);
        session.channel_success(id)?;
        let handle = session.handle();
        let command = String::from_utf8_lossy(command).into_owned();
        tokio::spawn(async move {
            // Stream output instead of buffering it whole:
            // `cat /dev/zero`-style commands must not OOM the
            // reader, and clients see output as it is produced.
            let mut shell = Command::new("/bin/sh");
            shell
                .arg("-c")
                .arg(command)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);
            match shell.spawn() {
                Ok(mut child) => {
                    let (Some(mut child_stdin), Some(mut stdout), Some(mut stderr)) = (
                        child.stdin.take(),
                        child.stdout.take(),
                        child.stderr.take(),
                    ) else {
                        let _ = handle.exit_status_request(id, 127).await;
                        let _ = handle.eof(id).await;
                        let _ = handle.close(id).await;
                        return;
                    };
                    let (mut reader, _writer) = tokio::io::split(channel.into_stream());
                    let input_task = tokio::spawn(async move {
                        let _ = tokio::io::copy(&mut reader, &mut child_stdin).await;
                        drop(child_stdin);
                    });
                    let mut out_buf = [0u8; 8192];
                    let mut err_buf = [0u8; 8192];
                    let mut stdout_open = true;
                    let mut stderr_open = true;
                    let mut exit_code: Option<u32> = None;
                    let code = loop {
                        if let Some(code) = exit_code {
                            if !stdout_open && !stderr_open {
                                break code;
                            }
                        }
                        tokio::select! {
                            result = stdout.read(&mut out_buf), if stdout_open => match result {
                                Ok(0) | Err(_) => stdout_open = false,
                                Ok(n) => {
                                    if handle.data(id, out_buf[..n].to_vec()).await.is_err() {
                                        break 255;
                                    }
                                }
                            },
                            result = stderr.read(&mut err_buf), if stderr_open => match result {
                                Ok(0) | Err(_) => stderr_open = false,
                                Ok(n) => {
                                    if handle
                                        .extended_data(id, 1, err_buf[..n].to_vec())
                                        .await
                                        .is_err()
                                    {
                                        break 255;
                                    }
                                }
                            },
                            status = child.wait(), if exit_code.is_none() => {
                                exit_code = Some(
                                    status.ok().and_then(|s| s.code()).unwrap_or(128) as u32,
                                );
                            },
                            _ = tokio::time::sleep(SHELL_DRAIN_IDLE_TIMEOUT),
                                if exit_code.is_some() =>
                            {
                                break exit_code.unwrap_or(128);
                            }
                        }
                    };
                    input_task.abort();
                    let _ = handle.exit_status_request(id, code).await;
                }
                Err(error) => {
                    let _ = handle
                        .extended_data(id, 1, format!("EasyDu shell 启动失败：{error}\n"))
                        .await;
                    let _ = handle.exit_status_request(id, 127).await;
                }
            }
            let _ = handle.eof(id).await;
            let _ = handle.close(id).await;
        });
        Ok(())
    }

    async fn shell_request(
        &mut self,
        id: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let Some(channel) = self.channels.remove(&id) else {
            session.channel_failure(id)?;
            return Ok(());
        };
        self.log_channel("shell", id);
        session.channel_success(id)?;
        let handle = session.handle();
        tokio::spawn(async move {
            let mut command = Command::new("/bin/sh");
            command
                .arg("-i")
                .current_dir("/")
                .env("HOME", "/root")
                .env("USER", "root")
                .env("SHELL", "/bin/sh")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);
            match command.spawn() {
                Ok(mut child) => {
                    let Some(mut child_stdin) = child.stdin.take() else {
                        return;
                    };
                    let Some(mut stdout) = child.stdout.take() else {
                        return;
                    };
                    let Some(mut stderr) = child.stderr.take() else {
                        return;
                    };
                    let (mut reader, _writer) = tokio::io::split(channel.into_stream());
                    let input_task = tokio::spawn(async move {
                        let _ = tokio::io::copy(&mut reader, &mut child_stdin).await;
                    });
                    let mut out_buf = [0u8; 4096];
                    let mut err_buf = [0u8; 4096];
                    // H1: once a pipe hits EOF/error its read is ready
                    // immediately forever, so the branch must be disabled
                    // or select! busy-spins. M6: child exit alone must not
                    // end the loop either, or output still buffered in the
                    // pipes is truncated; exit-status is sent only after
                    // both pipes are drained (or go idle, see below).
                    let mut stdout_open = true;
                    let mut stderr_open = true;
                    let mut exit_code: Option<u32> = None;
                    let code = loop {
                        if let Some(code) = exit_code {
                            if !stdout_open && !stderr_open {
                                break code;
                            }
                        }
                        tokio::select! {
                            result = stdout.read(&mut out_buf), if stdout_open => match result {
                                Ok(0) | Err(_) => stdout_open = false,
                                Ok(n) => {
                                    if handle.data(id, out_buf[..n].to_vec()).await.is_err() {
                                        break 255;
                                    }
                                }
                            },
                            result = stderr.read(&mut err_buf), if stderr_open => match result {
                                Ok(0) | Err(_) => stderr_open = false,
                                Ok(n) => {
                                    if handle
                                        .extended_data(id, 1, err_buf[..n].to_vec())
                                        .await
                                        .is_err()
                                    {
                                        break 255;
                                    }
                                }
                            },
                            status = child.wait(), if exit_code.is_none() => {
                                exit_code = Some(
                                    status.ok().and_then(|s| s.code()).unwrap_or(128) as u32,
                                );
                            },
                            // A grandchild may inherit a pipe and hold it
                            // open after the shell exits; do not wait for
                            // its EOF forever. This future is recreated
                            // each iteration, so it measures output idle
                            // time since the last chunk, not total drain.
                            _ = tokio::time::sleep(SHELL_DRAIN_IDLE_TIMEOUT),
                                if exit_code.is_some() =>
                            {
                                break exit_code.unwrap_or(128);
                            }
                        }
                    };
                    input_task.abort();
                    let _ = handle.exit_status_request(id, code).await;
                    let _ = handle.eof(id).await;
                    let _ = handle.close(id).await;
                }
                Err(error) => {
                    let _ = handle
                        .extended_data(id, 1, format!("EasyDu shell 启动失败：{error}\n"))
                        .await;
                    let _ = handle.exit_status_request(id, 127).await;
                    let _ = handle.close(id).await;
                }
            }
        });
        Ok(())
    }

    async fn channel_eof(
        &mut self,
        id: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if self.sftp_channels.remove(&id) {
            session.exit_status_request(id, 0)?;
            session.close(id)?;
        }
        Ok(())
    }

    async fn channel_close(&mut self, id: ChannelId, _: &mut Session) -> Result<(), Self::Error> {
        self.channels.remove(&id);
        self.open_channels.remove(&id);
        self.sftp_channels.remove(&id);
        Ok(())
    }
}

#[derive(Default)]
struct RootSftp {
    handles: HashMap<String, RootHandle>,
    next: u64,
}

enum RootHandle {
    File(tokio_fs::File),
    Directory(tokio_fs::ReadDir),
}

impl RootSftp {
    fn resolve(path: &str) -> PathBuf {
        if Path::new(path).is_absolute() {
            PathBuf::from(path)
        } else {
            PathBuf::from("/").join(path)
        }
    }
    /// H3: refuse new handles past the cap instead of letting a client
    /// exhaust file descriptors / directory streams.
    fn ensure_handle_capacity(&self) -> Result<(), StatusCode> {
        if self.handles.len() >= MAX_SFTP_HANDLES {
            eprintln!(
                "[easydu] sftp handle rejected reason=handle-limit \
                 ({MAX_SFTP_HANDLES} already open)"
            );
            return Err(StatusCode::Failure);
        }
        Ok(())
    }
    fn put(&mut self, handle: RootHandle) -> Result<SftpHandle, StatusCode> {
        self.ensure_handle_capacity()?;
        self.next += 1;
        let id = self.next.to_string();
        self.handles.insert(id.clone(), handle);
        Ok(SftpHandle::from(id))
    }
    fn key(handle: &SftpHandle) -> Result<String, StatusCode> {
        std::str::from_utf8(handle.as_bytes())
            .map(str::to_owned)
            .map_err(|_| StatusCode::Failure)
    }
    fn status(id: u32) -> Status {
        Status {
            id,
            status_code: StatusCode::Ok,
            error_message: String::new(),
            language_tag: String::new(),
        }
    }
    fn io_error(error: io::Error) -> StatusCode {
        match error.kind() {
            io::ErrorKind::NotFound => StatusCode::NoSuchFile,
            io::ErrorKind::PermissionDenied => StatusCode::PermissionDenied,
            _ => StatusCode::Failure,
        }
    }
}

impl russh_sftp::server::Handler for RootSftp {
    type Error = StatusCode;
    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported
    }

    async fn init(&mut self, _: u32, _: HashMap<String, String>) -> Result<Version, Self::Error> {
        Ok(Version::new())
    }
    async fn open(
        &mut self,
        id: u32,
        filename: SftpString,
        flags: OpenFlags,
        _: FileAttributes,
    ) -> Result<Handle, Self::Error> {
        self.ensure_handle_capacity()?;
        // M8: async open (tokio runs it on the blocking pool). A blocking
        // std open of a FIFO/device with no peer would stall the whole
        // current-thread SSH runtime, including every other connection.
        let options: std::fs::OpenOptions = flags.into();
        let file = tokio_fs::OpenOptions::from(options)
            .open(Self::resolve(filename.as_str()))
            .await
            .map_err(Self::io_error)?;
        Ok(Handle {
            id,
            handle: self.put(RootHandle::File(file))?,
        })
    }
    async fn close(&mut self, id: u32, handle: SftpHandle) -> Result<Status, Self::Error> {
        self.handles
            .remove(&Self::key(&handle)?)
            .ok_or(StatusCode::Failure)?;
        Ok(Self::status(id))
    }
    async fn read(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        len: u32,
    ) -> Result<Data, Self::Error> {
        let RootHandle::File(file) = self
            .handles
            .get_mut(&Self::key(&handle)?)
            .ok_or(StatusCode::Failure)?
        else {
            return Err(StatusCode::Failure);
        };
        file.seek(std::io::SeekFrom::Start(offset))
            .await
            .map_err(Self::io_error)?;
        let mut data = vec![0; len.min(64 * 1024) as usize];
        let size = file.read(&mut data).await.map_err(Self::io_error)?;
        if size == 0 {
            return Err(StatusCode::Eof);
        }
        data.truncate(size);
        Ok(Data { id, data })
    }
    async fn write(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, Self::Error> {
        let RootHandle::File(file) = self
            .handles
            .get_mut(&Self::key(&handle)?)
            .ok_or(StatusCode::Failure)?
        else {
            return Err(StatusCode::Failure);
        };
        file.seek(std::io::SeekFrom::Start(offset))
            .await
            .map_err(Self::io_error)?;
        file.write_all(&data).await.map_err(Self::io_error)?;
        Ok(Self::status(id))
    }
    async fn fstat(&mut self, id: u32, handle: SftpHandle) -> Result<Attrs, Self::Error> {
        let RootHandle::File(file) = self
            .handles
            .get(&Self::key(&handle)?)
            .ok_or(StatusCode::Failure)?
        else {
            return Err(StatusCode::Failure);
        };
        let meta = file.metadata().await.map_err(Self::io_error)?;
        Ok(Attrs {
            id,
            attrs: FileAttributes::from(&meta),
        })
    }
    async fn fsetstat(
        &mut self,
        id: u32,
        handle: SftpHandle,
        attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        let RootHandle::File(file) = self
            .handles
            .get(&Self::key(&handle)?)
            .ok_or(StatusCode::Failure)?
        else {
            return Err(StatusCode::Failure);
        };
        if let Some(size) = attrs.size {
            file.set_len(size).await.map_err(Self::io_error)?;
        }
        if let Some(mode) = attrs.permissions {
            file.set_permissions(fs::Permissions::from_mode(mode & 0o777))
                .await
                .map_err(Self::io_error)?;
        }
        Ok(Self::status(id))
    }
    async fn stat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        let meta = tokio_fs::metadata(Self::resolve(path.as_str()))
            .await
            .map_err(Self::io_error)?;
        Ok(Attrs {
            id,
            attrs: FileAttributes::from(&meta),
        })
    }
    async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        let meta = tokio_fs::symlink_metadata(Self::resolve(path.as_str()))
            .await
            .map_err(Self::io_error)?;
        Ok(Attrs {
            id,
            attrs: FileAttributes::from(&meta),
        })
    }
    async fn setstat(
        &mut self,
        id: u32,
        path: SftpString,
        attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        if let Some(mode) = attrs.permissions {
            tokio_fs::set_permissions(
                Self::resolve(path.as_str()),
                fs::Permissions::from_mode(mode & 0o777),
            )
            .await
            .map_err(Self::io_error)?;
        }
        if let Some(size) = attrs.size {
            tokio_fs::OpenOptions::new()
                .write(true)
                .open(Self::resolve(path.as_str()))
                .await
                .map_err(Self::io_error)?
                .set_len(size)
                .await
                .map_err(Self::io_error)?;
        }
        Ok(Self::status(id))
    }
    async fn opendir(&mut self, id: u32, path: SftpString) -> Result<Handle, Self::Error> {
        self.ensure_handle_capacity()?;
        let dir = tokio_fs::read_dir(Self::resolve(path.as_str()))
            .await
            .map_err(Self::io_error)?;
        Ok(Handle {
            id,
            handle: self.put(RootHandle::Directory(dir))?,
        })
    }
    async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Result<Name, Self::Error> {
        let RootHandle::Directory(dir) = self
            .handles
            .get_mut(&Self::key(&handle)?)
            .ok_or(StatusCode::Failure)?
        else {
            return Err(StatusCode::Failure);
        };
        let mut files = Vec::new();
        while files.len() < 64 {
            let entry = match dir.next_entry().await {
                Ok(Some(entry)) => entry,
                Ok(None) => break,
                // Keep what was already collected rather than failing
                // the whole batch; only surface the error if empty.
                Err(error) if files.is_empty() => return Err(Self::io_error(error)),
                Err(_) => break,
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            // M8: one entry whose metadata fails (e.g. deleted between
            // listing and stat) is skipped, not a whole-batch failure.
            // The cursor has already advanced past it, so the loop still
            // terminates at the end of the directory.
            let Ok(meta) = entry.metadata().await else {
                continue;
            };
            files.push(SftpFile::new(name, FileAttributes::from(&meta)));
        }
        if files.is_empty() {
            return Err(StatusCode::Eof);
        }
        Ok(Name { id, files })
    }
    async fn realpath(&mut self, id: u32, path: SftpString) -> Result<Name, Self::Error> {
        let resolved = Self::resolve(path.as_str());
        let canonical = tokio_fs::canonicalize(resolved)
            .await
            .map_err(Self::io_error)?;
        Ok(Name {
            id,
            files: vec![SftpFile::dummy(canonical.to_string_lossy().to_string())],
        })
    }
    async fn remove(&mut self, id: u32, path: SftpString) -> Result<Status, Self::Error> {
        tokio_fs::remove_file(Self::resolve(path.as_str()))
            .await
            .map_err(Self::io_error)?;
        Ok(Self::status(id))
    }
    async fn mkdir(
        &mut self,
        id: u32,
        path: SftpString,
        attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        tokio_fs::create_dir(Self::resolve(path.as_str()))
            .await
            .map_err(Self::io_error)?;
        if let Some(mode) = attrs.permissions {
            tokio_fs::set_permissions(
                Self::resolve(path.as_str()),
                fs::Permissions::from_mode(mode & 0o777),
            )
            .await
            .map_err(Self::io_error)?;
        }
        Ok(Self::status(id))
    }
    async fn rmdir(&mut self, id: u32, path: SftpString) -> Result<Status, Self::Error> {
        tokio_fs::remove_dir(Self::resolve(path.as_str()))
            .await
            .map_err(Self::io_error)?;
        Ok(Self::status(id))
    }
    async fn rename(
        &mut self,
        id: u32,
        oldpath: SftpString,
        newpath: SftpString,
    ) -> Result<Status, Self::Error> {
        tokio_fs::rename(
            Self::resolve(oldpath.as_str()),
            Self::resolve(newpath.as_str()),
        )
        .await
        .map_err(Self::io_error)?;
        Ok(Self::status(id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allow_passwordless_is_never_persisted() {
        let cfg = SshSettings {
            allow_passwordless: true,
            ..Default::default()
        };
        let json = serde_json::to_string(&cfg).unwrap();
        assert!(!json.contains("allow_passwordless"));
        let roundtrip: SshSettings = serde_json::from_str(&json).unwrap();
        assert!(!roundtrip.allow_passwordless);

        let from_disk: SshSettings =
            serde_json::from_str(r#"{"allow_passwordless": true}"#).unwrap();
        assert!(!from_disk.allow_passwordless);
    }
}
