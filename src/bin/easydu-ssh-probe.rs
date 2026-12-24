//! Local-only SSH/SFTP feasibility probe. This is not part of the EasyDu app.
//! It binds to 127.0.0.1 and uses a throwaway password supplied via env.

use std::os::unix::fs::PermissionsExt;
use std::{
    collections::HashMap,
    net::SocketAddr,
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use russh::{
    keys::{Algorithm, PrivateKey},
    server::{Auth, ChannelOpenHandle, Msg, Server as _, Session},
    Channel, ChannelId,
};
use russh_sftp::protocol::{
    Attrs, Data, FileAttributes, Handle, Name, SftpHandle, SftpString, Status, StatusCode, Version,
};
use tokio::{
    fs,
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
    sync::Mutex,
};

const USER: &str = "easydu";

#[derive(Clone)]
struct ProbeServer {
    password: Arc<String>,
}

impl russh::server::Server for ProbeServer {
    type Handler = ProbeSession;

    fn new_client(&mut self, _: Option<SocketAddr>) -> Self::Handler {
        ProbeSession {
            password: self.password.clone(),
            channels: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

struct ProbeSession {
    password: Arc<String>,
    channels: Arc<Mutex<HashMap<ChannelId, Channel<Msg>>>>,
}

impl russh::server::Handler for ProbeSession {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        Ok(if user == USER && password == self.password.as_str() {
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
        self.channels.lock().await.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn channel_eof(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.exit_status_request(channel, 0)?;
        session.close(channel)?;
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
        let Some(channel) = self.channels.lock().await.remove(&id) else {
            session.channel_failure(id)?;
            return Ok(());
        };
        session.channel_success(id)?;
        let root = std::env::var_os("EASYDU_PROBE_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("easydu-ssh-probe"));
        russh_sftp::server::run(
            channel.into_stream(),
            ProbeSftp {
                root,
                handles: HashMap::new(),
                next: 1,
            },
        )
        .await;
        Ok(())
    }
}

struct ProbeSftp {
    root: PathBuf,
    handles: HashMap<String, fs::File>,
    next: u64,
}

impl ProbeSftp {
    fn resolve(&self, input: &str) -> Result<PathBuf, StatusCode> {
        let mut out = self.root.clone();
        for part in Path::new(input).components() {
            match part {
                Component::Normal(s) => out.push(s),
                Component::CurDir | Component::RootDir => {}
                Component::ParentDir | Component::Prefix(_) => {
                    return Err(StatusCode::PermissionDenied)
                }
            }
        }
        Ok(out)
    }
    fn handle(&mut self, file: fs::File) -> Handle {
        let name = self.next.to_string();
        self.next += 1;
        self.handles.insert(name.clone(), file);
        Handle {
            id: 0,
            handle: SftpHandle::from(name),
        }
    }
}

impl russh_sftp::server::Handler for ProbeSftp {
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
        flags: russh_sftp::protocol::OpenFlags,
        _: FileAttributes,
    ) -> Result<Handle, Self::Error> {
        let path = self.resolve(filename.as_str()).map_err(|e| e)?;
        let options: std::fs::OpenOptions = flags.into();
        let file = options.open(path).map_err(|_| StatusCode::Failure)?;
        let mut result = self.handle(fs::File::from_std(file));
        result.id = id;
        Ok(result)
    }
    async fn close(&mut self, id: u32, handle: SftpHandle) -> Result<Status, Self::Error> {
        self.handles
            .remove(std::str::from_utf8(handle.as_bytes()).map_err(|_| StatusCode::Failure)?);
        Ok(Status {
            id,
            status_code: StatusCode::Ok,
            error_message: String::new(),
            language_tag: String::new(),
        })
    }
    async fn read(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        len: u32,
    ) -> Result<Data, Self::Error> {
        let file = self
            .handles
            .get_mut(std::str::from_utf8(handle.as_bytes()).map_err(|_| StatusCode::Failure)?)
            .ok_or(StatusCode::Failure)?;
        file.seek(std::io::SeekFrom::Start(offset))
            .await
            .map_err(|_| StatusCode::Failure)?;
        let mut data = vec![0; len.min(64 * 1024) as usize];
        let n = file
            .read(&mut data)
            .await
            .map_err(|_| StatusCode::Failure)?;
        if n == 0 {
            return Err(StatusCode::Eof);
        }
        data.truncate(n);
        Ok(Data { id, data })
    }
    async fn write(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, Self::Error> {
        let file = self
            .handles
            .get_mut(std::str::from_utf8(handle.as_bytes()).map_err(|_| StatusCode::Failure)?)
            .ok_or(StatusCode::Failure)?;
        file.seek(std::io::SeekFrom::Start(offset))
            .await
            .map_err(|_| StatusCode::Failure)?;
        file.write_all(&data)
            .await
            .map_err(|_| StatusCode::Failure)?;
        Ok(Status {
            id,
            status_code: StatusCode::Ok,
            error_message: String::new(),
            language_tag: String::new(),
        })
    }
    async fn fstat(&mut self, id: u32, handle: SftpHandle) -> Result<Attrs, Self::Error> {
        let file = self
            .handles
            .get(std::str::from_utf8(handle.as_bytes()).map_err(|_| StatusCode::Failure)?)
            .ok_or(StatusCode::Failure)?;
        let meta = file.metadata().await.map_err(|_| StatusCode::Failure)?;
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
        if let Some(mode) = attrs.permissions {
            let file = self
                .handles
                .get(std::str::from_utf8(handle.as_bytes()).map_err(|_| StatusCode::Failure)?)
                .ok_or(StatusCode::Failure)?;
            file.set_permissions(std::fs::Permissions::from_mode(mode & 0o777))
                .await
                .map_err(|_| StatusCode::Failure)?;
        }
        Ok(Status {
            id,
            status_code: StatusCode::Ok,
            error_message: String::new(),
            language_tag: String::new(),
        })
    }
    async fn setstat(
        &mut self,
        id: u32,
        path: SftpString,
        attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        if let Some(mode) = attrs.permissions {
            fs::set_permissions(
                self.resolve(path.as_str())?,
                std::fs::Permissions::from_mode(mode & 0o777),
            )
            .await
            .map_err(|_| StatusCode::Failure)?;
        }
        Ok(Status {
            id,
            status_code: StatusCode::Ok,
            error_message: String::new(),
            language_tag: String::new(),
        })
    }
    async fn realpath(&mut self, id: u32, _: SftpString) -> Result<Name, Self::Error> {
        Ok(Name {
            id,
            files: vec![russh_sftp::protocol::File::dummy("/")],
        })
    }
    async fn stat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        let meta = fs::metadata(self.resolve(path.as_str())?)
            .await
            .map_err(|_| StatusCode::NoSuchFile)?;
        Ok(Attrs {
            id,
            attrs: FileAttributes::from(&meta),
        })
    }
    async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        self.stat(id, path).await
    }
    async fn opendir(&mut self, _: u32, _: SftpString) -> Result<Handle, Self::Error> {
        Err(StatusCode::OpUnsupported)
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let password = std::env::var("EASYDU_PROBE_PASSWORD")
        .map_err(|_| "set EASYDU_PROBE_PASSWORD to a throwaway local password")?;
    let root = std::env::var_os("EASYDU_PROBE_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("easydu-ssh-probe"));
    fs::create_dir_all(&root).await?;
    let config = russh::server::Config {
        auth_rejection_time: Duration::from_millis(250),
        keys: vec![PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519)?],
        ..Default::default()
    };
    ProbeServer {
        password: Arc::new(password),
    }
    .run_on_address(Arc::new(config), ("127.0.0.1", 2223))
    .await?;
    Ok(())
}
