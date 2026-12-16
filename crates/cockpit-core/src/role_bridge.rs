//! Turn-scoped ACP stdio MCP server. Only the daemon holds the Team capability.
//! The relay has no daemon bearer token, provider credentials or HTTP endpoint.
use crate::team::{self, Team};
use serde_json::{json, Value};
use std::{
    io,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

pub(crate) struct Bridge {
    pub server: Value,
    ready: Arc<AtomicBool>,
    task: tokio::task::JoinHandle<()>,
    #[cfg(unix)]
    directory: std::path::PathBuf,
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.task.abort();
        #[cfg(unix)]
        {
            let _ = std::fs::remove_file(self.directory.join("requests"));
            let _ = std::fs::remove_file(self.directory.join("results"));
            let _ = std::fs::remove_dir(&self.directory);
        }
    }
}

fn nonce() -> io::Result<String> {
    let mut bytes = [0u8; 24];
    getrandom::getrandom(&mut bytes).map_err(|_| io::Error::other("No randomness"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

impl Bridge {
    pub fn ready(&self) -> bool {
        self.ready.load(Ordering::Acquire)
    }

    pub fn start(team: Team) -> io::Result<Self> {
        let key = nonce()?;
        let exe = std::env::current_exe()?;
        let ready = Arc::new(AtomicBool::new(false));
        let flag = ready.clone();
        #[cfg(unix)]
        let directory = {
            use std::os::unix::fs::DirBuilderExt;
            let dir = std::env::temp_dir().join(format!("cockpit-{}", &nonce()?[..24]));
            std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
            dir
        };
        #[cfg(unix)]
        let endpoint = directory.to_string_lossy().into_owned();
        #[cfg(windows)]
        let endpoint = format!(r"\\.\pipe\cockpit-{}", nonce()?);
        let server = json!({"name":"cockpit-board","command":exe,"args":["--role-mcp"],
            "env":[{"name":"COCKPIT_ROLE_PIPE","value":endpoint},{"name":"COCKPIT_ROLE_KEY","value":key}]});
        #[cfg(unix)]
        let (mut requests, guard, results) = (|| -> io::Result<_> {
            use std::os::unix::ffi::OsStrExt;
            for file in ["requests", "results"] {
                let path = std::ffi::CString::new(directory.join(file).as_os_str().as_bytes())?;
                // SAFETY: path is NUL-terminated and valid for the syscall.
                if unsafe { libc::mkfifo(path.as_ptr(), 0o600) } != 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            let opts = tokio::net::unix::pipe::OpenOptions::new();
            let requests = opts.open_receiver(directory.join("requests"))?;
            let guard = opts.open_sender(directory.join("requests"))?;
            Ok((requests, guard, directory.join("results")))
        })()
        .inspect_err(|_| {
            let _ = std::fs::remove_file(directory.join("requests"));
            let _ = std::fs::remove_file(directory.join("results"));
            let _ = std::fs::remove_dir(&directory);
        })?;
        #[cfg(windows)]
        let pipe = tokio::net::windows::named_pipe::ServerOptions::new()
            .first_pipe_instance(true)
            .reject_remote_clients(true)
            .create(&endpoint)?;
        let task = tokio::spawn(async move {
            #[cfg(unix)]
            let pipe = {
                // The relay opens its results reader before sending the key.
                let mut marker = [0u8; 1];
                if requests.read_exact(&mut marker).await.is_err() || marker != [1] {
                    return;
                }
                drop(guard);
                let Ok(writer) = tokio::net::unix::pipe::OpenOptions::new().open_sender(results)
                else {
                    return;
                };
                tokio::io::join(requests, writer)
            };
            #[cfg(windows)]
            if pipe.connect().await.is_err() {
                return;
            }
            let _ = serve(pipe, team, key, flag).await;
        });
        Ok(Self {
            server,
            ready,
            task,
            #[cfg(unix)]
            directory,
        })
    }
}

async fn serve<S: AsyncRead + AsyncWrite + Unpin>(
    mut pipe: S,
    team: Team,
    key: String,
    ready: Arc<AtomicBool>,
) -> io::Result<()> {
    let mut auth = vec![0; key.len()];
    pipe.read_exact(&mut auth).await?;
    if auth != key.as_bytes() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    #[cfg(unix)]
    pipe.write_all(&[1]).await?;
    let (reader, mut writer) = tokio::io::split(pipe);
    let mut input = BufReader::new(reader);
    let mut initialized = false;
    loop {
        let mut line = String::new();
        if (&mut input).take(65537).read_line(&mut line).await? == 0 || !line.ends_with('\n') {
            break;
        }
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            break;
        };
        let Some(id) = msg.get("id") else { continue };
        let method = msg["method"].as_str().unwrap_or("");
        let result = match method {
            "initialize" => {
                initialized = true;
                let version = match msg["params"]["protocolVersion"].as_str() {
                    Some(v @ ("2024-11-05" | "2025-03-26" | "2025-06-18" | "2025-11-25")) => v,
                    _ => "2025-06-18",
                };
                Some(
                    json!({"protocolVersion":version,"capabilities":{"tools":{}},"serverInfo":{"name":"cockpit-board","version":"1.0.0"}}),
                )
            }
            "ping" => Some(json!({})),
            "tools/list" if initialized => {
                let spec = team::spec();
                ready.store(true, Ordering::Release);
                Some(
                    json!({"tools":[{"name":spec.name,"description":spec.description,"inputSchema":spec.parameters}]}),
                )
            }
            "tools/call" if initialized && msg["params"]["name"] == team::TOOL => {
                let args = &msg["params"]["arguments"];
                let result = match serde_json::from_value::<team::Job>(args.clone()) {
                    Ok(job) if args.as_object().is_some_and(|a| a.len() == 2) => {
                        team.run(job).await
                    }
                    _ => crate::tools::ToolOutput::error("Expected only role and task"),
                };
                Some(
                    json!({"isError":result.is_error,"content":[{"type":"text","text":result.output}]}),
                )
            }
            _ => None,
        };
        let reply = match result {
            Some(result) => json!({"jsonrpc":"2.0","id":id,"result":result}),
            None => {
                json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Unsupported tool or method"}})
            }
        };
        writer.write_all(format!("{reply}\n").as_bytes()).await?;
    }
    Ok(())
}

/// Child entry point. AGY launches the installed daemon executable in relay mode.
pub async fn relay() -> io::Result<()> {
    let env = |name| std::env::var(name).map_err(|_| io::ErrorKind::InvalidInput);
    let endpoint = env("COCKPIT_ROLE_PIPE")?;
    let key = env("COCKPIT_ROLE_KEY")?;
    #[cfg(unix)]
    let (mut pipe, guard) = {
        let dir = std::path::Path::new(&endpoint);
        let opts = tokio::net::unix::pipe::OpenOptions::new();
        let reader = opts.open_receiver(dir.join("results"))?;
        let guard = opts.open_sender(dir.join("results"))?;
        let mut writer = opts.open_sender(dir.join("requests"))?;
        writer.write_all(&[1]).await?;
        (tokio::io::join(reader, writer), guard)
    };
    #[cfg(windows)]
    let mut pipe = tokio::net::windows::named_pipe::ClientOptions::new().open(endpoint)?;
    pipe.write_all(key.as_bytes()).await?;
    #[cfg(unix)]
    {
        if tokio::time::timeout(std::time::Duration::from_secs(5), pipe.read_u8()).await?? != 1 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        drop(guard);
    }
    let (mut read, mut write) = tokio::io::split(pipe);
    let mut input = tokio::io::stdin();
    let mut output = tokio::io::stdout();
    tokio::select! {
        r=tokio::io::copy(&mut input,&mut write)=>{r?;},
        r=tokio::io::copy(&mut read,&mut output)=>{r?;},
    }
    Ok(())
}
