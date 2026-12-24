use ring::{
    pbkdf2,
    rand::{SecureRandom, SystemRandom},
};
use russh::{
    keys::{Algorithm, PrivateKey},
    server::{Auth, ChannelOpenHandle, Msg, Server as _, Session},
    Channel, ChannelId,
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
    sync::mpsc,
    thread::{self, JoinHandle},
    time::Duration,
};
use tokio::{
    fs as tokio_fs,
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
    process::Command,
    sync::oneshot,
};

pub const SSH_PORT: u16 = 2223;
pub const SSH_CONFIG_PATH: &str = "/mnt/us/easydu/ssh.json";
const SSH_USER: &str = "root";
const PASSWORD_ROUNDS: NonZeroU32 = NonZeroU32::new(100_000).unwrap();
const PASSWORD_LEN: usize = 32;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SshSettings {
    #[serde(default)]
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
        fs::read_to_string(SSH_CONFIG_PATH)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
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
        fs::rename(&temp, path).map_err(|e| format!("保存 SSH 配置失败：{e}"))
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
                        auth_rejection_time: Duration::from_secs(1),
                        keys: vec![host_key],
                        ..Default::default()
                    };
                    let mut server = EasyDuSshServer { settings };
                    let mut running = server.run_on_socket(std::sync::Arc::new(config), &listener);
                    let handle = running.handle();
                    let _ = ready_tx.send(Ok(()));
                    tokio::select! {
                        _ = &mut running => {},
                        _ = stop_rx => {
                            handle.shutdown("EasyDu SSH 已关闭".into());
                            let _ = running.await;
                        }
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
fn add_firewall_rule() -> Result<bool, String> {
    let rule = [
        "-i",
        "wlan0",
        "-p",
        "tcp",
        "--dport",
        "2223",
        "-m",
        "conntrack",
        "--ctstate",
        "NEW,ESTABLISHED",
        "-j",
        "ACCEPT",
    ];
    let exists = std::process::Command::new("iptables")
        .args(["-C", "INPUT"])
        .args(rule)
        .status()
        .map_err(|e| format!("检查 2223 防火墙规则失败：{e}"))?;
    if exists.success() {
        return Ok(false);
    }
    let inserted = std::process::Command::new("iptables")
        .args(["-I", "INPUT", "1"])
        .args(rule)
        .status()
        .map_err(|e| format!("添加 2223 防火墙规则失败：{e}"))?;
    if !inserted.success() {
        return Err("添加 wlan0 TCP 2223 防火墙规则失败".into());
    }
    eprintln!("[easydu] added wlan0 TCP 2223 firewall rule");
    Ok(true)
}

#[cfg(not(target_os = "linux"))]
fn add_firewall_rule() -> Result<bool, String> {
    Ok(false)
}

#[cfg(target_os = "linux")]
fn remove_firewall_rule() -> Result<(), String> {
    let removed = std::process::Command::new("iptables")
        .args([
            "-D",
            "INPUT",
            "-i",
            "wlan0",
            "-p",
            "tcp",
            "--dport",
            "2223",
            "-m",
            "conntrack",
            "--ctstate",
            "NEW,ESTABLISHED",
            "-j",
            "ACCEPT",
        ])
        .status()
        .map_err(|e| format!("删除 2223 防火墙规则失败：{e}"))?;
    if !removed.success() {
        return Err("删除 EasyDu wlan0 TCP 2223 防火墙规则失败".into());
    }
    eprintln!("[easydu] removed wlan0 TCP 2223 firewall rule");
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

struct EasyDuSshServer {
    settings: SshSettings,
}

impl russh::server::Server for EasyDuSshServer {
    type Handler = EasyDuSshSession;
    fn new_client(&mut self, _: Option<SocketAddr>) -> Self::Handler {
        EasyDuSshSession {
            settings: self.settings.clone(),
            channels: HashMap::new(),
            sftp_channels: HashSet::new(),
        }
    }
}

struct EasyDuSshSession {
    settings: SshSettings,
    channels: HashMap<ChannelId, Channel<Msg>>,
    sftp_channels: HashSet<ChannelId>,
}

impl russh::server::Handler for EasyDuSshSession {
    type Error = russh::Error;

    async fn auth_none(&mut self, user: &str) -> Result<Auth, Self::Error> {
        Ok(if user == SSH_USER && self.settings.allow_passwordless {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        Ok(
            if user == SSH_USER
                && (self.settings.allow_passwordless || self.settings.verify_password(password))
            {
                Auth::Accept
            } else {
                Auth::reject()
            },
        )
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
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
            session.channel_failure(id)?;
            return Ok(());
        }
        let Some(channel) = self.channels.remove(&id) else {
            session.channel_failure(id)?;
            return Ok(());
        };
        self.sftp_channels.insert(id);
        session.channel_success(id)?;
        russh_sftp::server::run(channel.into_stream(), RootSftp::default()).await;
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
        session.channel_success(id)?;
        let handle = session.handle();
        let command = String::from_utf8_lossy(command).into_owned();
        tokio::spawn(async move {
            let mut shell = Command::new("/bin/sh");
            shell.arg("-c").arg(command).kill_on_drop(true);
            let output = shell.output().await;
            match output {
                Ok(output) => {
                    if !output.stdout.is_empty() {
                        let _ = handle.data(id, output.stdout).await;
                    }
                    if !output.stderr.is_empty() {
                        let _ = handle.extended_data(id, 1, output.stderr).await;
                    }
                    let code = output.status.code().unwrap_or(128) as u32;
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
            drop(channel);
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
                    let code = loop {
                        tokio::select! {
                            result = stdout.read(&mut out_buf) => match result {
                                Ok(0) | Err(_) => {},
                                Ok(n) => { if handle.data(id, out_buf[..n].to_vec()).await.is_err() { break 255; } }
                            },
                            result = stderr.read(&mut err_buf) => match result {
                                Ok(0) | Err(_) => {},
                                Ok(n) => { if handle.extended_data(id, 1, err_buf[..n].to_vec()).await.is_err() { break 255; } }
                            },
                            status = child.wait() => break status.ok().and_then(|s| s.code()).unwrap_or(128) as u32,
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
    fn put(&mut self, handle: RootHandle) -> SftpHandle {
        self.next += 1;
        let id = self.next.to_string();
        self.handles.insert(id.clone(), handle);
        SftpHandle::from(id)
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
        let options: std::fs::OpenOptions = flags.into();
        let file = options
            .open(Self::resolve(filename.as_str()))
            .map_err(Self::io_error)?;
        Ok(Handle {
            id,
            handle: self.put(RootHandle::File(tokio_fs::File::from_std(file))),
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
        let dir = tokio_fs::read_dir(Self::resolve(path.as_str()))
            .await
            .map_err(Self::io_error)?;
        Ok(Handle {
            id,
            handle: self.put(RootHandle::Directory(dir)),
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
        for _ in 0..64 {
            let Some(entry) = dir.next_entry().await.map_err(Self::io_error)? else {
                break;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            let meta = entry.metadata().await.map_err(Self::io_error)?;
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
