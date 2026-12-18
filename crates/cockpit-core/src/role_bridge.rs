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

fn tool_entry(spec: crate::ToolSpec) -> Value {
    json!({
        "name": spec.name,
        "description": spec.description,
        "inputSchema": spec.parameters,
    })
}

fn list_tools(team: &Team) -> Value {
    let mut tools = vec![tool_entry(team::spec())];
    if team.delegation_depth < team.max_delegation_depth {
        tools.push(tool_entry(team::dispatch_swarm_spec()));
    }
    json!({ "tools": tools })
}

fn validate_dispatch_swarm_args(args: &Value) -> Result<team::DispatchSwarmArgs, String> {
    if !args.is_object() {
        return Err("Expected JSON object arguments for dispatch_swarm".into());
    }
    let parsed: team::DispatchSwarmArgs = serde_json::from_value(args.clone())
        .map_err(|e| format!("Invalid dispatch_swarm arguments: {e}"))?;
    let task_chars = parsed.task.chars().count();
    if parsed.task.trim().is_empty() || task_chars > 8000 {
        return Err("dispatch_swarm task must be 1–8000 characters".into());
    }
    if parsed.workers.len() > 16 {
        return Err("dispatch_swarm workers must contain at most 16 items".into());
    }
    if parsed.verifiers.len() > 8 {
        return Err("dispatch_swarm verifiers must contain at most 8 items".into());
    }
    if parsed
        .coordinator
        .as_deref()
        .is_some_and(|c| c.trim().is_empty())
    {
        return Err("dispatch_swarm coordinator must be a non-empty role name".into());
    }
    if parsed
        .workers
        .iter()
        .chain(parsed.verifiers.iter())
        .any(|r| r.trim().is_empty())
    {
        return Err("dispatch_swarm role names must be non-empty".into());
    }
    Ok(parsed)
}

async fn handle_request(
    team: &Team,
    msg: &Value,
    initialized: &mut bool,
    ready: &AtomicBool,
) -> Option<Value> {
    let method = msg["method"].as_str().unwrap_or("");
    match method {
        "initialize" => {
            *initialized = true;
            let version = match msg["params"]["protocolVersion"].as_str() {
                Some(v @ ("2024-11-05" | "2025-03-26" | "2025-06-18" | "2025-11-25")) => v,
                _ => "2025-06-18",
            };
            Some(
                json!({"protocolVersion":version,"capabilities":{"tools":{}},"serverInfo":{"name":"cockpit-board","version":"1.0.0"}}),
            )
        }
        "ping" => Some(json!({})),
        "tools/list" if *initialized => {
            ready.store(true, Ordering::Release);
            Some(list_tools(team))
        }
        "tools/call" if *initialized && msg["params"]["name"] == team::TOOL => {
            let args = &msg["params"]["arguments"];
            let result = match serde_json::from_value::<team::Job>(args.clone()) {
                Ok(job) if args.as_object().is_some_and(|a| a.len() == 2) => team.run(job).await,
                _ => crate::tools::ToolOutput::error("Expected only role and task"),
            };
            Some(
                json!({"isError":result.is_error,"content":[{"type":"text","text":result.output}]}),
            )
        }
        "tools/call" if *initialized && msg["params"]["name"] == team::DISPATCH_SWARM_TOOL => {
            let args = &msg["params"]["arguments"];
            let result = match validate_dispatch_swarm_args(args) {
                Ok(parsed) => team.dispatch_swarm(parsed).await,
                Err(message) => crate::tools::ToolOutput::error(message),
            };
            Some(
                json!({"isError":result.is_error,"content":[{"type":"text","text":result.output}]}),
            )
        }
        _ => None,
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
        let result = handle_request(&team, &msg, &mut initialized, &ready).await;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        store::knowledge::{Role, RoleWorkspaceAccess},
        team::{Adviser, Job},
        BackendFuture,
    };

    struct BridgeAdviser;
    impl Adviser for BridgeAdviser {
        fn target(&self, _role: &str) -> Option<(&str, &str)> {
            Some(("mock", "test"))
        }
        fn ask(&self, job: Job) -> BackendFuture<'_, String> {
            Box::pin(async move {
                match job.name.as_str() {
                    "coordinator_plan" => Ok(json!([
                        {"name":"w1","role":"WorkerA","task":"Build A"},
                        {"name":"w2","role":"WorkerB","task":"Build B"},
                        {"name":"v1","role":"Verifier","task":"Check","checks":["w1","w2"]}
                    ])
                    .to_string()),
                    "coordinator_synthesis" => Ok("Bridge swarm report".into()),
                    "v1" => Ok(json!({"summary":"ok","fixes":{}}).to_string()),
                    _ => Ok("worker done".into()),
                }
            })
        }
    }

    fn test_roles() -> Vec<Role> {
        ["Quartermaster", "WorkerA", "WorkerB", "Verifier"]
            .into_iter()
            .map(|name| Role {
                name: name.into(),
                provider: "mock".into(),
                model: "test".into(),
                instructions: "test".into(),
                workspace_access: RoleWorkspaceAccess::None,
                permission_profile: None,
            })
            .collect()
    }

    #[tokio::test]
    async fn tools_list_respects_delegation_depth_and_validates_dispatch_swarm_args() {
        let mut team = Team::new(&test_roles(), None, Arc::new(BridgeAdviser));
        team.delegation_depth = 0;
        team.max_delegation_depth = 2;

        let mut initialized = false;
        let ready = AtomicBool::new(false);
        assert!(handle_request(
            &team,
            &json!({"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
            &mut initialized,
            &ready,
        )
        .await
        .is_some());
        assert!(initialized);

        let listed = handle_request(
            &team,
            &json!({"method":"tools/list"}),
            &mut initialized,
            &ready,
        )
        .await
        .unwrap();
        let names: Vec<_> = listed["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, vec![team::TOOL, team::DISPATCH_SWARM_TOOL]);
        assert!(ready.load(Ordering::Acquire));

        // Invalid dispatch_swarm payloads are rejected by strict validation.
        for bad in [
            json!("not-an-object"),
            json!({}),
            json!({"task":""}),
            json!({"task":"x".repeat(8001)}),
            json!({"task":"ok","unknown":true}),
            json!({"task":"ok","coordinator":"  "}),
            json!({"task":"ok","workers":vec!["WorkerA"; 17]}),
            json!({"task":"ok","verifiers":vec!["Verifier"; 9]}),
        ] {
            let res = handle_request(
                &team,
                &json!({"method":"tools/call","params":{"name":team::DISPATCH_SWARM_TOOL,"arguments":bad}}),
                &mut initialized,
                &ready,
            )
            .await
            .unwrap();
            assert_eq!(res["isError"], true, "expected error for {bad}");
        }

        // Valid dispatch_swarm call succeeds.
        let ok = handle_request(
            &team,
            &json!({"method":"tools/call","params":{"name":team::DISPATCH_SWARM_TOOL,"arguments":{"task":"Implement feature","coordinator":"Quartermaster","workers":["WorkerA","WorkerB"],"verifiers":["Verifier"],"independent_review":true}}}),
            &mut initialized,
            &ready,
        )
        .await
        .unwrap();
        assert_eq!(ok["isError"], false);
        assert_eq!(ok["content"][0]["text"], "Bridge swarm report");

        // At max depth, tools/list omits dispatch_swarm and direct call returns structured error.
        team.delegation_depth = 2;
        let listed_at_max = handle_request(
            &team,
            &json!({"method":"tools/list"}),
            &mut initialized,
            &ready,
        )
        .await
        .unwrap();
        let max_names: Vec<_> = listed_at_max["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(max_names, vec![team::TOOL]);

        let blocked = handle_request(
            &team,
            &json!({"method":"tools/call","params":{"name":team::DISPATCH_SWARM_TOOL,"arguments":{"task":"Too deep"}}}),
            &mut initialized,
            &ready,
        )
        .await
        .unwrap();
        assert_eq!(blocked["isError"], true);
        assert!(blocked["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("delegation_depth_exceeded"));
    }
}
