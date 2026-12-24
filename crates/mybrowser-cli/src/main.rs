//! `mybrowser` — unified CLI + server launcher.

use std::fs::OpenOptions;
use std::io::Read;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use serde_json::{json, Value};

use mybrowser_core::config::Config;
use mybrowser_core::paths;

#[derive(Debug, Clone, Copy, ValueEnum, PartialEq, Eq)]
enum OutputFormat {
    Json,
    Text,
    Plain,
}

#[derive(Parser, Debug)]
#[command(
    name = "mybrowser",
    version,
    about = "Anti-detection browser CLI + server (Camoucat engine, rebranded as mybrowser)"
)]
struct Cli {
    /// Default user/profile id
    #[arg(
        long,
        global = true,
        env = "MYBROWSER_CLI_USER",
        default_value = "cli-default"
    )]
    user: String,

    /// Server port (overrides MYBROWSER_PORT)
    #[arg(long, global = true, env = "MYBROWSER_PORT")]
    port: Option<u16>,

    /// Server base URL, e.g. http://127.0.0.1:9377
    #[arg(long = "url", global = true, env = "MYBROWSER_URL")]
    server_url: Option<String>,

    /// Output format
    #[arg(long, global = true, value_enum, default_value = "text")]
    format: OutputFormat,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Open a URL in a new tab and make it the active tab
    Open {
        url: String,
        #[arg(long)]
        session_key: Option<String>,
        /// Viewport like 1280x720
        #[arg(long)]
        viewport: Option<String>,
        #[arg(long)]
        geo: Option<String>,
        #[arg(long)]
        locale: Option<String>,
        #[arg(long)]
        proxy_profile: Option<String>,
        #[arg(long)]
        proxy_host: Option<String>,
        #[arg(long)]
        proxy_port: Option<u16>,
        #[arg(long)]
        proxy_username: Option<String>,
        #[arg(long)]
        proxy_password: Option<String>,
        #[arg(long)]
        geo_mode: Option<String>,
    },
    /// Close a tab (defaults to the active tab)
    Close { tab_id: Option<String> },
    /// Navigate the active tab
    Navigate {
        url: String,
        #[arg(long)]
        tab: Option<String>,
    },
    /// Get an accessibility-style snapshot with eN refs
    Snapshot {
        #[arg(long)]
        tab: Option<String>,
        #[arg(long, default_value_t = 0)]
        offset: usize,
    },
    /// Click an element by ref (e.g. e5) or CSS selector
    Click {
        #[arg(long)]
        selector: Option<String>,
        #[arg(long)]
        tab: Option<String>,
        target: Option<String>,
    },
    /// Type text into an element by ref or CSS selector
    Type {
        #[arg(long)]
        selector: Option<String>,
        #[arg(long)]
        tab: Option<String>,
        target: String,
        text: String,
    },
    /// Fill multiple fields: e1=user e2=password
    Fill {
        expr: String,
        #[arg(long)]
        tab: Option<String>,
    },
    /// Press a keyboard key
    Press {
        key: String,
        #[arg(long)]
        tab: Option<String>,
    },
    /// Scroll up/down/left/right
    Scroll {
        direction: String,
        #[arg(long, default_value_t = 500.0)]
        amount: f64,
        #[arg(long)]
        tab: Option<String>,
    },
    /// Hover an element by ref or selector
    Hover {
        #[arg(long)]
        selector: Option<String>,
        #[arg(long)]
        tab: Option<String>,
        target: Option<String>,
    },
    /// Select an option from a <select> element
    Select {
        target: String,
        value: String,
        #[arg(long)]
        tab: Option<String>,
    },
    /// Wait for a selector to become visible
    Wait {
        selector: String,
        #[arg(long, default_value_t = 10000)]
        timeout: u64,
        #[arg(long, default_value = "visible")]
        state: String,
        #[arg(long)]
        tab: Option<String>,
    },
    /// Evaluate JavaScript in the page
    Eval {
        expression: String,
        #[arg(long)]
        tab: Option<String>,
    },
    /// Take a screenshot
    Screenshot {
        #[arg(long)]
        output: Option<String>,
        #[arg(long)]
        tab: Option<String>,
    },
    /// Print the current URL
    GetUrl {
        #[arg(long)]
        tab: Option<String>,
    },
    /// Print the page text
    GetText {
        #[arg(long)]
        tab: Option<String>,
    },
    /// Print links on the page
    GetLinks {
        #[arg(long)]
        tab: Option<String>,
    },
    /// List open tabs
    GetTabs,
    /// Go back
    Back,
    /// Go forward
    Forward,
    /// Reload the active tab
    Refresh,
    /// Extract structured JSON using a schema file (@schema.json)
    ExtractStructured {
        schema: String,
        #[arg(long)]
        tab: Option<String>,
    },
    /// Execute a pipeline script (one command per line)
    Run {
        file: String,
        #[arg(long)]
        continue_on_error: bool,
    },
    /// Server health report
    Health,
    /// Print configuration / engine info
    Info,
    /// Print version
    Version,
    /// Install or update the browser engine
    Install,
    /// Manage the server process
    Server {
        #[command(subcommand)]
        command: Option<ServerCommand>,
    },
    /// Internal: run the server in the foreground
    #[command(name = "__serve", hide = true)]
    Serve,
}

#[derive(Subcommand, Debug)]
enum ServerCommand {
    /// Start the server (foreground unless --background)
    Start {
        #[arg(long)]
        background: bool,
    },
    /// Stop the background server
    Stop,
    /// Show server status
    Status,
}

#[derive(Clone)]
struct Client {
    http: reqwest::Client,
    base: String,
    user: String,
}

impl Client {
    fn new(cli: &Cli) -> Self {
        let port = cli.port.unwrap_or(9377);
        let base = cli
            .server_url
            .clone()
            .unwrap_or_else(|| format!("http://127.0.0.1:{port}"));
        Self {
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(180))
                .build()
                .expect("http client"),
            base: base.trim_end_matches('/').to_string(),
            user: cli.user.clone(),
        }
    }

    async fn request(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value> {
        let url = format!("{}{}", self.base, path);
        let mut request = self.http.request(method, &url);
        if let Ok(key) = std::env::var("MYBROWSER_API_KEY") {
            if !key.trim().is_empty() {
                request = request.bearer_auth(key.trim());
            }
        }
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request
            .send()
            .await
            .with_context(|| format!("request failed: {url}"))?;
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        let parsed: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({ "raw": text }));
        if !status.is_success() {
            let message = parsed
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or(text.as_str())
                .to_string();
            if status.as_u16() == 401 {
                bail!("{message} (set MYBROWSER_API_KEY if the server requires auth)");
            }
            bail!("HTTP {}: {message}", status.as_u16());
        }
        Ok(parsed)
    }

    async fn get(&self, path: &str) -> Result<Value> {
        self.request(reqwest::Method::GET, path, None).await
    }

    async fn post(&self, path: &str, body: Value) -> Result<Value> {
        self.request(reqwest::Method::POST, path, Some(body)).await
    }

    async fn delete(&self, path: &str) -> Result<Value> {
        self.request(reqwest::Method::DELETE, path, None).await
    }

    fn active_tab_path(&self) -> PathBuf {
        paths::active_tab_file(&self.user)
    }

    fn read_active_tab(&self) -> Option<String> {
        std::fs::read_to_string(self.active_tab_path())
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    fn write_active_tab(&self, tab_id: &str) -> Result<()> {
        let path = self.active_tab_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, format!("{}\n", tab_id.trim()))?;
        Ok(())
    }

    fn clear_active_tab(&self) -> Result<()> {
        let path = self.active_tab_path();
        let _ = std::fs::remove_file(path);
        Ok(())
    }

    fn resolve_tab(&self, explicit: Option<&str>) -> Result<String> {
        if let Some(tab) = explicit {
            if !tab.trim().is_empty() {
                return Ok(tab.trim().to_string());
            }
        }
        self.read_active_tab()
            .ok_or_else(|| anyhow!("no active tab; run `mybrowser open <url>` first or pass --tab"))
    }
}

fn print_output(format: OutputFormat, value: &Value) -> Result<()> {
    match format {
        OutputFormat::Json => println!("{}", serde_json::to_string_pretty(value)?),
        OutputFormat::Text => {
            if let Some(snapshot) = value.get("snapshot").and_then(Value::as_str) {
                if let Some(url) = value.get("url").and_then(Value::as_str) {
                    println!("URL: {url}");
                }
                println!("{snapshot}");
                return Ok(());
            }
            println!("{}", serde_json::to_string_pretty(value)?);
        }
        OutputFormat::Plain => {
            let primary = value
                .get("url")
                .or_else(|| value.get("snapshot"))
                .or_else(|| value.get("text"))
                .or_else(|| value.get("result"))
                .or_else(|| value.get("tabId"))
                .or_else(|| value.get("path"))
                .cloned()
                .unwrap_or(Value::Null);
            match primary {
                Value::String(s) => println!("{s}"),
                Value::Null => {}
                other => println!("{}", serde_json::to_string(&other)?),
            }
        }
    }
    Ok(())
}

// ---- server lifecycle helpers ------------------------------------------

fn server_pid_file(port: u16) -> PathBuf {
    paths::runtime_dir().join(format!("server-{port}.pid"))
}

fn server_log_file(port: u16) -> PathBuf {
    paths::logs_dir().join(format!("server-{port}.log"))
}

async fn probe_health(base: &str) -> Option<Value> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_millis(1200))
        .build()
        .ok()?;
    let response = client.get(format!("{base}/health")).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    response.json::<Value>().await.ok()
}

async fn wait_ready(base: &str, timeout: Duration) -> Result<Value> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if let Some(health) = probe_health(base).await {
            return Ok(health);
        }
        if tokio::time::Instant::now() >= deadline {
            bail!("server did not become ready at {base} within {:?}", timeout);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

fn tail_log(port: u16, lines: usize) -> String {
    let path = server_log_file(port);
    let Ok(content) = std::fs::read_to_string(&path) else {
        return String::new();
    };
    let all: Vec<&str> = content.lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

/// Starts `mybrowser __serve` in the background, detached from the terminal.
fn spawn_daemon(port: u16, base: &str) -> Result<()> {
    std::fs::create_dir_all(paths::runtime_dir())?;
    std::fs::create_dir_all(paths::logs_dir())?;
    let exe = std::env::current_exe()?;
    let log_path = server_log_file(port);
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)?;
    let log_err = log.try_clone()?;

    let mut command = std::process::Command::new(exe);
    command
        .arg("__serve")
        .env("MYBROWSER_PORT", port.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err));
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            command.pre_exec(|| {
                // New session: keep the daemon alive after the CLI exits.
                let _ = nix::unistd::setsid();
                Ok(())
            });
        }
    }
    let child = command
        .spawn()
        .with_context(|| "failed to spawn mybrowser server")?;
    let pid = child.id();
    std::fs::write(server_pid_file(port), format!("{pid}\n"))?;
    tracing::debug!("started server pid {pid} on {base}");
    Ok(())
}

async fn ensure_server(cli: &Cli, client: &Client) -> Result<()> {
    if probe_health(&client.base).await.is_some() {
        return Ok(());
    }
    let port = cli.port.unwrap_or(9377);
    // An explicit --url pointing elsewhere cannot be auto-started locally.
    if cli.server_url.is_some() {
        bail!(
            "server not reachable at {}; start it with `mybrowser server` or omit --url",
            client.base
        );
    }
    eprintln!("mybrowser: starting background server on port {port}...");
    spawn_daemon(port, &client.base)?;
    match wait_ready(&client.base, Duration::from_secs(30)).await {
        Ok(_) => Ok(()),
        Err(error) => {
            let log = tail_log(port, 20);
            Err(anyhow!("{error}\n--- server log ---\n{log}"))
        }
    }
}

async fn stop_server(port: u16, base: &str) -> Result<bool> {
    let pid_path = server_pid_file(port);
    let pid = std::fs::read_to_string(&pid_path)
        .ok()
        .and_then(|s| s.trim().parse::<i32>().ok());
    let Some(pid) = pid else {
        if probe_health(base).await.is_some() {
            bail!(
                "server is running on port {port} but no pid file was found at {}; stop it manually",
                pid_path.display()
            );
        }
        return Ok(false);
    };
    #[cfg(unix)]
    {
        use nix::sys::signal::{kill, Signal};
        use nix::unistd::Pid;
        let _ = kill(Pid::from_raw(pid), Signal::SIGTERM);
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while tokio::time::Instant::now() < deadline {
        if probe_health(base).await.is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let _ = std::fs::remove_file(&pid_path);
    Ok(true)
}

fn effective_port(cli: &Cli) -> u16 {
    cli.port
        .or_else(|| {
            std::env::var("MYBROWSER_PORT")
                .ok()
                .and_then(|v| v.parse().ok())
        })
        .unwrap_or(9377)
}

fn effective_base(cli: &Cli) -> String {
    cli.server_url
        .clone()
        .unwrap_or_else(|| format!("http://127.0.0.1:{}", effective_port(cli)))
        .trim_end_matches('/')
        .to_string()
}

async fn run_foreground(cli: &Cli) -> Result<()> {
    // Propagate the effective port to Config::from_env via env.
    std::env::set_var("MYBROWSER_PORT", effective_port(cli).to_string());
    let config = Config::from_env().map_err(|e| anyhow!(e))?;
    mybrowser_server::serve(config)
        .await
        .map_err(|e| anyhow!("server error: {e}"))
}

// ---- command handlers ---------------------------------------------------

async fn dispatch(cli: Cli) -> Result<()> {
    let port = effective_port(&cli);
    let base = effective_base(&cli);
    let client = Client::new(&cli);

    match &cli.command {
        Commands::Server { command } => match command {
            None => run_foreground(&cli).await,
            Some(ServerCommand::Start { background: false }) => run_foreground(&cli).await,
            Some(ServerCommand::Start { background: true }) => {
                if probe_health(&base).await.is_some() {
                    println!("server already running at {base}");
                    return Ok(());
                }
                spawn_daemon(port, &base)?;
                let health = wait_ready(&base, Duration::from_secs(30)).await?;
                print_output(
                    cli.format,
                    &json!({"ok": true, "mode": "background", "port": port, "health": health}),
                )?;
                Ok(())
            }
            Some(ServerCommand::Stop) => {
                let stopped = stop_server(port, &base).await?;
                print_output(
                    cli.format,
                    &json!({"ok": true, "stopped": stopped, "port": port}),
                )?;
                Ok(())
            }
            Some(ServerCommand::Status) => {
                let health = probe_health(&base).await;
                let pid = std::fs::read_to_string(server_pid_file(port))
                    .ok()
                    .and_then(|s| s.trim().parse::<u32>().ok());
                let status = if health.is_some() {
                    "running"
                } else {
                    "stopped"
                };
                let out = json!({
                    "status": status,
                    "pid": pid,
                    "port": port,
                    "health": health,
                });
                if cli.format == OutputFormat::Plain {
                    println!("{status}");
                } else {
                    print_output(cli.format, &out)?;
                }
                Ok(())
            }
        },
        Commands::Serve => run_foreground(&cli).await,
        Commands::Version => {
            print_output(
                cli.format,
                &json!({"name": "mybrowser", "version": env!("CARGO_PKG_VERSION")}),
            )?;
            Ok(())
        }
        Commands::Install => {
            let status = mybrowser_core::engine::install()
                .await
                .map_err(|e| anyhow!(e.to_string()))?;
            print_output(cli.format, &serde_json::to_value(status)?)?;
            Ok(())
        }
        Commands::Info => {
            let engine = mybrowser_core::engine::status();
            let out = json!({
                "home": paths::home(),
                "engine": engine,
                "profiles": paths::profiles_dir(),
                "server": {"base": base, "running": probe_health(&base).await.is_some()},
                "activeTab": client.read_active_tab(),
                "user": cli.user,
            });
            print_output(cli.format, &out)?;
            Ok(())
        }
        Commands::Health => {
            let health = probe_health(&base)
                .await
                .ok_or_else(|| anyhow!("server not running at {base}"))?;
            print_output(cli.format, &health)?;
            Ok(())
        }
        Commands::Run {
            file,
            continue_on_error,
        } => run_pipeline(&cli, file, *continue_on_error).await,
        _ => {
            ensure_server(&cli, &client).await?;
            run_client_command(&cli, &client).await
        }
    }
}

async fn run_client_command(cli: &Cli, client: &Client) -> Result<()> {
    let user = &client.user;
    match &cli.command {
        Commands::Open {
            url,
            session_key,
            viewport,
            geo,
            locale,
            proxy_profile,
            proxy_host,
            proxy_port,
            proxy_username,
            proxy_password,
            geo_mode,
        } => {
            let viewport = match viewport {
                Some(raw) => {
                    let (w, h) = raw
                        .split_once(['x', 'X'])
                        .ok_or_else(|| anyhow!("invalid --viewport format, expected WxH"))?;
                    Some(json!({
                        "width": w.parse::<u32>().context("invalid viewport width")?,
                        "height": h.parse::<u32>().context("invalid viewport height")?,
                    }))
                }
                None => None,
            };
            let proxy = if proxy_host.is_some() || proxy_port.is_some() {
                Some(json!({
                    "host": proxy_host,
                    "port": proxy_port,
                    "username": proxy_username,
                    "password": proxy_password,
                }))
            } else {
                None
            };
            let mut body = json!({
                "userId": user,
                "url": url,
                "sessionKey": session_key.clone().unwrap_or_else(|| "default".into()),
                "preset": geo,
                "locale": locale,
                "proxyProfile": proxy_profile,
                "proxy": proxy,
                "geoMode": geo_mode,
            });
            if let Some(viewport) = viewport {
                body["viewport"] = viewport;
            }
            let response = client.post("/tabs", body).await?;
            let tab_id = response
                .get("tabId")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("server did not return tabId"))?
                .to_string();
            client.write_active_tab(&tab_id)?;
            if cli.format == OutputFormat::Plain {
                println!("{tab_id}");
            } else {
                print_output(cli.format, &response)?;
            }
            Ok(())
        }
        Commands::Close { tab_id } => {
            let tab = match tab_id {
                Some(t) if !t.trim().is_empty() => t.clone(),
                _ => client.resolve_tab(None)?,
            };
            let _ = client
                .delete(&format!("/tabs/{}?userId={}", enc(&tab), enc(user)))
                .await?;
            if client.read_active_tab().as_deref() == Some(tab.as_str()) {
                client.clear_active_tab()?;
            }
            print_output(cli.format, &json!({"ok": true, "tabId": tab}))?;
            Ok(())
        }
        Commands::Navigate { url, tab } => {
            let tab = client.resolve_tab(tab.as_deref())?;
            let response = client
                .post(
                    &format!("/tabs/{}/navigate", enc(&tab)),
                    json!({"userId": user, "url": url}),
                )
                .await?;
            print_output(cli.format, &response)?;
            Ok(())
        }
        Commands::Snapshot { tab, offset } => {
            let tab = client.resolve_tab(tab.as_deref())?;
            let response = client
                .get(&format!(
                    "/tabs/{}/snapshot?userId={}&offset={}",
                    enc(&tab),
                    enc(user),
                    offset
                ))
                .await?;
            print_output(cli.format, &response)?;
            Ok(())
        }
        Commands::Click {
            selector,
            tab,
            target,
        } => {
            let tab = client.resolve_tab(tab.as_deref())?;
            let (reference, selector) = match (target, selector) {
                (Some(t), _) if t.starts_with("e") => (Some(t.clone()), None),
                (Some(t), _) => (None, Some(t.clone())),
                (None, Some(s)) => (None, Some(s.clone())),
                (None, None) => bail!("click needs a ref/selector argument"),
            };
            let response = client
                .post(
                    &format!("/tabs/{}/click", enc(&tab)),
                    json!({"userId": user, "ref": reference, "selector": selector}),
                )
                .await?;
            print_output(cli.format, &response)?;
            Ok(())
        }
        Commands::Type {
            selector,
            tab,
            target,
            text,
        } => {
            let tab = client.resolve_tab(tab.as_deref())?;
            let (reference, selector) = if selector.is_some() {
                (None, selector.clone())
            } else if target.starts_with('e')
                && target.len() > 1
                && target[1..].chars().all(|c| c.is_ascii_digit())
            {
                (Some(target.clone()), None)
            } else {
                (None, Some(target.clone()))
            };
            let response = client
                .post(
                    &format!("/tabs/{}/type", enc(&tab)),
                    json!({"userId": user, "ref": reference, "selector": selector, "text": text}),
                )
                .await?;
            print_output(cli.format, &response)?;
            Ok(())
        }
        Commands::Fill { expr, tab } => {
            let tab = client.resolve_tab(tab.as_deref())?;
            let pairs = parse_fill_pairs(expr)?;
            let mut results = Vec::new();
            for (target, text) in pairs {
                let (reference, selector) = if target.starts_with('e')
                    && target.len() > 1
                    && target[1..].chars().all(|c| c.is_ascii_digit())
                {
                    (Some(target.clone()), None)
                } else {
                    (None, Some(target.clone()))
                };
                let response = client
                    .post(
                        &format!("/tabs/{}/type", enc(&tab)),
                        json!({"userId": user, "ref": reference, "selector": selector, "text": text}),
                    )
                    .await?;
                results.push(response);
            }
            print_output(cli.format, &json!({"ok": true, "filled": results.len()}))?;
            Ok(())
        }
        Commands::Press { key, tab } => {
            let tab = client.resolve_tab(tab.as_deref())?;
            let response = client
                .post(
                    &format!("/tabs/{}/press", enc(&tab)),
                    json!({"userId": user, "key": key}),
                )
                .await?;
            print_output(cli.format, &response)?;
            Ok(())
        }
        Commands::Scroll {
            direction,
            amount,
            tab,
        } => {
            let tab = client.resolve_tab(tab.as_deref())?;
            let response = client
                .post(
                    &format!("/tabs/{}/scroll", enc(&tab)),
                    json!({"userId": user, "direction": direction, "amount": amount}),
                )
                .await?;
            print_output(cli.format, &response)?;
            Ok(())
        }
        Commands::Hover {
            selector,
            tab,
            target,
        } => {
            let tab = client.resolve_tab(tab.as_deref())?;
            let (reference, selector) = match (target, selector) {
                (Some(t), _) if t.starts_with('e') => (Some(t.clone()), None),
                (Some(t), _) => (None, Some(t.clone())),
                (None, Some(s)) => (None, Some(s.clone())),
                (None, None) => bail!("hover needs a ref/selector argument"),
            };
            let response = client
                .post(
                    &format!("/tabs/{}/hover", enc(&tab)),
                    json!({"userId": user, "ref": reference, "selector": selector}),
                )
                .await?;
            print_output(cli.format, &response)?;
            Ok(())
        }
        Commands::Select { target, value, tab } => {
            let tab = client.resolve_tab(tab.as_deref())?;
            let (reference, selector) = if target.starts_with('e')
                && target.len() > 1
                && target[1..].chars().all(|c| c.is_ascii_digit())
            {
                (Some(target.clone()), None)
            } else {
                (None, Some(target.clone()))
            };
            let response = client
                .post(
                    &format!("/tabs/{}/select", enc(&tab)),
                    json!({"userId": user, "ref": reference, "selector": selector, "value": value}),
                )
                .await?;
            print_output(cli.format, &response)?;
            Ok(())
        }
        Commands::Wait {
            selector,
            timeout,
            state,
            tab,
        } => {
            let tab = client.resolve_tab(tab.as_deref())?;
            let response = client
                .post(
                    &format!("/tabs/{}/wait", enc(&tab)),
                    json!({"userId": user, "selector": selector, "timeout": timeout, "state": state}),
                )
                .await?;
            print_output(cli.format, &response)?;
            Ok(())
        }
        Commands::Eval { expression, tab } => {
            let tab = client.resolve_tab(tab.as_deref())?;
            let response = client
                .post(
                    &format!("/tabs/{}/evaluate", enc(&tab)),
                    json!({"userId": user, "expression": expression}),
                )
                .await?;
            if cli.format == OutputFormat::Plain {
                let value = response.get("result").cloned().unwrap_or(Value::Null);
                match value {
                    Value::String(s) => println!("{s}"),
                    other => println!("{}", serde_json::to_string(&other)?),
                }
            } else {
                print_output(cli.format, &response)?;
            }
            Ok(())
        }
        Commands::Screenshot { output, tab } => {
            let tab = client.resolve_tab(tab.as_deref())?;
            let response = client
                .get(&format!(
                    "/tabs/{}/screenshot?userId={}",
                    enc(&tab),
                    enc(user)
                ))
                .await?;
            use base64::Engine as _;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(
                    response
                        .get("base64")
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                )
                .context("invalid base64 in screenshot response")?;
            let path = match output {
                Some(path) => PathBuf::from(path),
                None => {
                    let dir = paths::home().join("screenshots");
                    std::fs::create_dir_all(&dir)?;
                    let ts = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis();
                    dir.join(format!("shot-{ts}.png"))
                }
            };
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)?;
                }
            }
            std::fs::write(&path, &bytes)?;
            let out = json!({"ok": true, "path": path.display().to_string(), "bytes": bytes.len()});
            if cli.format == OutputFormat::Plain {
                println!("{}", path.display());
            } else {
                print_output(cli.format, &out)?;
            }
            Ok(())
        }
        Commands::GetUrl { tab } => {
            let tab = client.resolve_tab(tab.as_deref())?;
            let response = client
                .post(
                    &format!("/tabs/{}/evaluate", enc(&tab)),
                    json!({"userId": user, "expression": "location.href"}),
                )
                .await?;
            let url = response
                .get("result")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let out = json!({"url": url});
            if cli.format == OutputFormat::Plain {
                println!("{url}");
            } else if cli.format == OutputFormat::Text {
                println!("URL: {url}");
            } else {
                print_output(cli.format, &out)?;
            }
            Ok(())
        }
        Commands::GetText { tab } => {
            let tab = client.resolve_tab(tab.as_deref())?;
            let response = client
                .post(
                    &format!("/tabs/{}/evaluate", enc(&tab)),
                    json!({"userId": user, "expression": "document.body ? document.body.innerText : ''"}),
                )
                .await?;
            let text = response
                .get("result")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let out = json!({"text": text});
            if cli.format == OutputFormat::Json {
                print_output(cli.format, &out)?;
            } else {
                println!("{text}");
            }
            Ok(())
        }
        Commands::GetLinks { tab } => {
            let tab = client.resolve_tab(tab.as_deref())?;
            let response = client
                .post(
                    &format!("/tabs/{}/evaluate", enc(&tab)),
                    json!({"userId": user, "expression": "Array.from(document.querySelectorAll('a[href]')).map(a => ({text: (a.innerText || a.textContent || '').replace(/\\s+/g, ' ').trim().slice(0, 200), href: a.href}))"}),
                )
                .await?;
            let links = response.get("result").cloned().unwrap_or_else(|| json!([]));
            let out = json!({"links": links});
            if cli.format == OutputFormat::Json {
                print_output(cli.format, &out)?;
            } else {
                if let Some(array) = links.as_array() {
                    for link in array {
                        println!(
                            "{}\t{}",
                            link.get("href").and_then(Value::as_str).unwrap_or_default(),
                            link.get("text").and_then(Value::as_str).unwrap_or_default()
                        );
                    }
                }
            }
            Ok(())
        }
        Commands::GetTabs => {
            let response = client.get(&format!("/tabs?userId={}", enc(user))).await?;
            if cli.format == OutputFormat::Json {
                print_output(cli.format, &response)?;
            } else {
                if let Some(tabs) = response.get("tabs").and_then(Value::as_array) {
                    for tab in tabs {
                        println!(
                            "{}\t{}\t{}",
                            tab.get("tabId").and_then(Value::as_str).unwrap_or_default(),
                            tab.get("url").and_then(Value::as_str).unwrap_or_default(),
                            tab.get("title").and_then(Value::as_str).unwrap_or_default()
                        );
                    }
                }
            }
            Ok(())
        }
        Commands::Back => {
            let tab = client.resolve_tab(None)?;
            let response = client
                .post(
                    &format!("/tabs/{}/back", enc(&tab)),
                    json!({"userId": user}),
                )
                .await?;
            print_output(cli.format, &response)?;
            Ok(())
        }
        Commands::Forward => {
            let tab = client.resolve_tab(None)?;
            let response = client
                .post(
                    &format!("/tabs/{}/forward", enc(&tab)),
                    json!({"userId": user}),
                )
                .await?;
            print_output(cli.format, &response)?;
            Ok(())
        }
        Commands::Refresh => {
            let tab = client.resolve_tab(None)?;
            let response = client
                .post(
                    &format!("/tabs/{}/refresh", enc(&tab)),
                    json!({"userId": user}),
                )
                .await?;
            print_output(cli.format, &response)?;
            Ok(())
        }
        Commands::ExtractStructured { schema, tab } => {
            let tab = client.resolve_tab(tab.as_deref())?;
            let raw = if let Some(path) = schema.strip_prefix('@') {
                std::fs::read_to_string(path)
                    .with_context(|| format!("cannot read schema file {path}"))?
            } else {
                schema.clone()
            };
            let schema: Value = serde_json::from_str(&raw).context("schema is not valid JSON")?;
            let response = client
                .post(
                    &format!("/tabs/{}/extract-structured", enc(&tab)),
                    json!({"userId": user, "schema": schema}),
                )
                .await?;
            print_output(cli.format, &response)?;
            Ok(())
        }
        _ => unreachable!("handled in dispatch"),
    }
}

fn enc(value: &str) -> String {
    let mut out = String::new();
    for byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// Parses `e1=user e2=password` or `e1="user name" '[e2]="pw"'`.
fn parse_fill_pairs(expr: &str) -> Result<Vec<(String, String)>> {
    let mut pairs = Vec::new();
    let chars: Vec<char> = expr.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        let start = i;
        while i < chars.len() && chars[i] != '=' && !chars[i].is_whitespace() {
            i += 1;
        }
        let target: String = chars[start..i]
            .iter()
            .collect::<String>()
            .trim_matches(|c| c == '[' || c == ']' || c == '"' || c == '\'')
            .to_string();
        if target.is_empty() || i >= chars.len() || chars[i] != '=' {
            bail!(
                "invalid fill expression near '{}'",
                chars[start..].iter().collect::<String>()
            );
        }
        i += 1;
        let mut value = String::new();
        if i < chars.len() && (chars[i] == '"' || chars[i] == '\'') {
            let quote = chars[i];
            i += 1;
            while i < chars.len() && chars[i] != quote {
                if chars[i] == '\\' && i + 1 < chars.len() {
                    i += 1;
                }
                value.push(chars[i]);
                i += 1;
            }
            if i < chars.len() {
                i += 1;
            }
        } else {
            while i < chars.len() && !chars[i].is_whitespace() {
                value.push(chars[i]);
                i += 1;
            }
        }
        pairs.push((target, value));
    }
    if pairs.is_empty() {
        bail!("no fields found; example: mybrowser fill 'e1=user e2=password'");
    }
    Ok(pairs)
}

/// Splits a shell-like pipeline line into arguments.
fn split_script_line(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut has_token = false;
    for ch in line.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            has_token = true;
            continue;
        }
        if ch == '\\' && quote != Some('\'') {
            escaped = true;
            continue;
        }
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            None => {
                if ch == '"' || ch == '\'' {
                    quote = Some(ch);
                    has_token = true;
                } else if ch.is_whitespace() {
                    if has_token {
                        tokens.push(std::mem::take(&mut current));
                        has_token = false;
                    }
                } else {
                    current.push(ch);
                    has_token = true;
                }
            }
        }
    }
    if has_token {
        tokens.push(current);
    }
    tokens
}

async fn run_pipeline(cli: &Cli, file: &str, continue_on_error: bool) -> Result<()> {
    let content = if file == "-" {
        let mut buffer = String::new();
        std::io::stdin().read_to_string(&mut buffer)?;
        buffer
    } else {
        std::fs::read_to_string(file).with_context(|| format!("cannot read script {file}"))?
    };
    let exe = std::env::current_exe()?;
    let mut failed = false;
    for (index, line) in content.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let tokens = split_script_line(trimmed);
        if tokens.is_empty() {
            continue;
        }
        let mut command = std::process::Command::new(&exe);
        command
            .arg("--user")
            .arg(&cli.user)
            .arg("--format")
            .arg(match cli.format {
                OutputFormat::Json => "json",
                OutputFormat::Text => "text",
                OutputFormat::Plain => "plain",
            })
            .arg("--port")
            .arg(effective_port(cli).to_string());
        if let Some(url) = &cli.server_url {
            command.arg("--url").arg(url);
        }
        command
            .args(&tokens)
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());
        let status = command
            .status()
            .with_context(|| format!("failed to run pipeline line {}: {trimmed}", index + 1))?;
        if !status.success() {
            eprintln!("pipeline line {} failed: {trimmed}", index + 1);
            failed = true;
            if !continue_on_error {
                bail!("pipeline stopped at line {}", index + 1);
            }
        }
    }
    if failed {
        bail!("pipeline finished with errors");
    }
    Ok(())
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
                tracing_subscriber::EnvFilter::new(
                    "warn,mybrowser_cli=info,mybrowser_core=info,mybrowser_server=info",
                )
            }),
        )
        .with_writer(std::io::stderr)
        .init();

    let cli = Cli::parse();
    if let Err(error) = dispatch(cli).await {
        eprintln!("error: {error:#}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_pairs_parse_quotes() {
        let pairs = parse_fill_pairs("[e1]=\"user name\" e2=pw").unwrap();
        assert_eq!(
            pairs,
            vec![
                ("e1".into(), "user name".into()),
                ("e2".into(), "pw".into())
            ]
        );
    }

    #[test]
    fn script_line_splits_quotes() {
        let tokens = split_script_line("type e3 \"hello world\" # notatoken");
        assert_eq!(tokens, vec!["type", "e3", "hello world", "#", "notatoken"]);
    }
}
