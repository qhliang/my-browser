//! Browser context pool, tabs, refs and tab operations.
//!
//! Each `(userId, sessionKey)` owns one persistent Camoucat process
//! (rebranded `mybrowser`) with its own profile directory. Tabs live inside
//! that process and all actions on one tab are serialized by a tab lock.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use camoufox_juggler::input::{Modifiers, MouseButton};
use camoufox_juggler::locator::ElementState;
use camoufox_juggler::{JugglerBrowser, JugglerPage};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::Mutex as AsyncMutex;
use tokio::sync::Semaphore;

use crate::config::Config;
use crate::engine::{self, LaunchSpec};
use crate::error::{Error, Result};
use crate::snapshot::{
    self, extract_refs, finalize_snapshot, parse_resolved, selector_resolve_expression, RefInfo,
    ResolvedElement, SnapshotResult,
};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SessionKey {
    pub user_id: String,
    pub session_key: String,
}

impl SessionKey {
    pub fn new(user_id: impl Into<String>, session_key: Option<&str>) -> Self {
        let session_key = session_key
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("default");
        Self {
            user_id: user_id.into(),
            session_key: session_key.to_string(),
        }
    }
}

pub struct TabState {
    pub id: String,
    pub page: Arc<JugglerPage>,
    pub refs: Mutex<HashMap<String, RefInfo>>,
    pub lock: AsyncMutex<()>,
    pub created_at: Instant,
    pub last_used: Mutex<Instant>,
}

impl TabState {
    fn touch(&self) {
        *self.last_used.lock() = Instant::now();
    }
}

pub struct BrowserSession {
    pub key: SessionKey,
    pub browser: AsyncMutex<JugglerBrowser>,
    pub tabs: Mutex<HashMap<String, Arc<TabState>>>,
    pub created_at: Instant,
    pub last_used: Mutex<Instant>,
}

impl BrowserSession {
    fn touch(&self) {
        *self.last_used.lock() = Instant::now();
    }

    /// Records interactive activity on the session (resets idle cleanup).
    pub fn touch_now(&self) {
        self.touch();
    }
}

/// Optional per-session proxy fields (from `POST /tabs`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProxyInput {
    pub host: Option<String>,
    pub port: Option<u16>,
    pub username: Option<String>,
    pub password: Option<String>,
}

impl ProxyInput {
    fn to_server_url(&self) -> Result<Option<String>> {
        let Some(host) = self
            .host
            .as_deref()
            .map(str::trim)
            .filter(|h| !h.is_empty())
        else {
            return Ok(None);
        };
        let port = self
            .port
            .ok_or_else(|| Error::BadRequest("proxy.port is required".into()))?;
        let auth = match (self.username.as_deref(), self.password.as_deref()) {
            (Some(user), Some(pass)) if !user.is_empty() => {
                format!("{}:{}@", urlencode(user), urlencode(pass))
            }
            _ => String::new(),
        };
        Ok(Some(format!("http://{auth}{host}:{port}")))
    }
}

fn urlencode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// Parameters accepted when creating a browser session.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionOptions {
    pub session_key: Option<String>,
    pub locale: Option<String>,
    pub preset: Option<String>,
    pub proxy: Option<ProxyInput>,
    pub proxy_profile: Option<String>,
    pub geo_mode: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct SessionIdentity {
    proxy: Option<String>,
    locale: Option<String>,
    #[serde(default)]
    session_key: String,
}

pub struct ContextPool {
    config: Arc<Config>,
    sessions: Mutex<HashMap<SessionKey, Arc<BrowserSession>>>,
    launch_gates: Mutex<HashMap<SessionKey, Arc<AsyncMutex<()>>>>,
    user_limits: Mutex<HashMap<String, Arc<Semaphore>>>,
}

impl ContextPool {
    pub fn new(config: Arc<Config>) -> Self {
        Self {
            config,
            sessions: Mutex::new(HashMap::new()),
            launch_gates: Mutex::new(HashMap::new()),
            user_limits: Mutex::new(HashMap::new()),
        }
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Runs a closure under the per-user concurrency limit.
    pub fn user_semaphore(&self, user_id: &str) -> Arc<Semaphore> {
        let mut map = self.user_limits.lock();
        map.entry(user_id.to_string())
            .or_insert_with(|| Arc::new(Semaphore::new(self.config.max_concurrent_per_user.max(1))))
            .clone()
    }

    pub fn pool_size(&self) -> usize {
        self.sessions.lock().len()
    }

    pub fn active_user_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .sessions
            .lock()
            .keys()
            .map(|k| k.user_id.clone())
            .collect();
        ids.sort();
        ids.dedup();
        ids
    }

    fn gate_for(&self, key: &SessionKey) -> Arc<AsyncMutex<()>> {
        let mut gates = self.launch_gates.lock();
        gates
            .entry(key.clone())
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone()
    }

    /// Returns the existing session for `key` or launches the browser.
    pub async fn ensure_session(
        &self,
        user_id: &str,
        options: &SessionOptions,
    ) -> Result<Arc<BrowserSession>> {
        let key = SessionKey::new(user_id.to_string(), options.session_key.as_deref());
        if let Some(existing) = self.sessions.lock().get(&key).cloned() {
            existing.touch();
            return Ok(existing);
        }
        let gate = self.gate_for(&key);
        let _guard = gate.lock().await;
        if let Some(existing) = self.sessions.lock().get(&key).cloned() {
            existing.touch();
            return Ok(existing);
        }
        self.evict_lru_if_needed(&key).await?;

        let profile_dir = engine::profile_dir_for(&key.user_id, &key.session_key);
        std::fs::create_dir_all(&profile_dir)?;

        let proxy_url = options
            .proxy
            .as_ref()
            .map(ProxyInput::to_server_url)
            .transpose()?
            .flatten();
        let locale = options.locale.clone().or_else(|| {
            options
                .preset
                .as_ref()
                .and_then(|p| preset_locale(p).map(str::to_string))
        });

        // A persistent profile keeps one proxy identity for the same key.
        let identity_path = profile_dir.join("session.json");
        let identity = SessionIdentity {
            proxy: proxy_url.clone(),
            locale: locale.clone(),
            session_key: key.session_key.clone(),
        };
        if let Some(existing) = std::fs::read_to_string(&identity_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<SessionIdentity>(&raw).ok())
        {
            if existing.proxy != identity.proxy {
                return Err(Error::Conflict(format!(
                    "session '{}' is already bound to a different proxy; use a new sessionKey",
                    key.session_key
                )));
            }
        } else {
            std::fs::write(&identity_path, serde_json::to_string_pretty(&identity)?)?;
        }

        let mut os_list = Vec::new();
        if let Ok(value) = std::env::var("MYBROWSER_OS") {
            os_list = value
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
        }
        let launch_spec = LaunchSpec {
            profile_dir: Some(profile_dir.clone()),
            locale,
            os: os_list,
            proxy: proxy_url,
            window: None,
            display: self.config.display.clone(),
            fingerprint_seed: None,
            geoip: false,
            humanize: std::env::var("MYBROWSER_HUMANIZE").is_ok(),
            extra_args: Vec::new(),
        };
        // First run: fetch and rebrand the engine if it is not installed yet.
        if engine::installed_executable().is_err() {
            tracing::info!("engine not installed; downloading mybrowser engine");
            engine::ensure_installed().await?;
        }
        tracing::info!(
            user = %key.user_id,
            session = %key.session_key,
            display = ?self.config.display,
            "launching browser"
        );
        let launch_options = engine::build_launch_options(&self.config, &launch_spec)?;
        let browser = camoufox_juggler::launch_with_juggler(&launch_options)
            .await
            .map_err(|e| Error::Engine(format!("failed to launch browser: {e}")))?;

        let now = Instant::now();
        let session = Arc::new(BrowserSession {
            key: key.clone(),
            browser: AsyncMutex::new(browser),
            tabs: Mutex::new(HashMap::new()),
            created_at: now,
            last_used: Mutex::new(now),
        });
        self.sessions.lock().insert(key, session.clone());
        Ok(session)
    }

    async fn evict_lru_if_needed(&self, incoming: &SessionKey) -> Result<()> {
        let max = self.config.max_sessions.max(1);
        loop {
            let victim = {
                let sessions = self.sessions.lock();
                if sessions.len() < max || sessions.contains_key(incoming) {
                    None
                } else {
                    sessions
                        .iter()
                        .filter(|(k, _)| *k != incoming)
                        .min_by_key(|(_, s)| *s.last_used.lock())
                        .map(|(k, s)| (k.clone(), s.clone()))
                }
            };
            let Some((key, _session)) = victim else {
                if self.sessions.lock().len() >= max {
                    return Err(Error::Conflict(format!(
                        "maximum of {max} browser sessions reached; close one first"
                    )));
                }
                return Ok(());
            };
            tracing::info!(user = %key.user_id, session = %key.session_key, "evicting idle session");
            self.close_session(&key).await;
        }
    }

    /// Closes and removes one session (browser process + tabs).
    pub async fn close_session(&self, key: &SessionKey) {
        let session = self.sessions.lock().remove(key);
        let Some(session) = session else { return };
        // Close tabs first so pages fire close events before browser exit.
        let tabs: Vec<Arc<TabState>> = session.tabs.lock().drain().map(|(_, t)| t).collect();
        for tab in tabs {
            let _ = tab.page.close().await;
        }
        let mut browser = session.browser.lock().await;
        if let Err(error) = browser.close().await {
            tracing::warn!("browser close failed: {error}");
            let _ = browser.kill().await;
        }
    }

    /// Closes all sessions belonging to `user_id`; returns how many were closed.
    pub async fn close_user_sessions(&self, user_id: &str) -> usize {
        let keys: Vec<SessionKey> = self
            .sessions
            .lock()
            .keys()
            .filter(|k| k.user_id == user_id)
            .cloned()
            .collect();
        let count = keys.len();
        for key in keys {
            self.close_session(&key).await;
        }
        count
    }

    /// Idle cleanup: closes sessions without activity for longer than the
    /// configured session timeout.
    pub async fn cleanup_idle(&self) -> usize {
        let timeout = Duration::from_secs(self.config.session_idle_timeout_secs);
        let now = Instant::now();
        let stale: Vec<SessionKey> = self
            .sessions
            .lock()
            .iter()
            .filter(|(_, session)| {
                now.duration_since(*session.last_used.lock()) > timeout
                    && now.duration_since(session.created_at) > timeout
            })
            .map(|(k, _)| k.clone())
            .collect();
        for key in &stale {
            tracing::info!(user = %key.user_id, session = %key.session_key, "idle session cleanup");
            self.close_session(key).await;
        }
        stale.len()
    }

    pub async fn close_all(&self) {
        let keys: Vec<SessionKey> = self.sessions.lock().keys().cloned().collect();
        for key in keys {
            self.close_session(&key).await;
        }
    }

    pub fn list_sessions_for_user(&self, user_id: &str) -> Vec<Arc<BrowserSession>> {
        self.sessions
            .lock()
            .values()
            .filter(|s| s.key.user_id == user_id)
            .cloned()
            .collect()
    }

    /// Finds a tab by id scoped to `user_id`.
    pub fn find_tab(
        &self,
        user_id: &str,
        tab_id: &str,
    ) -> Option<(Arc<BrowserSession>, Arc<TabState>)> {
        let sessions: Vec<Arc<BrowserSession>> = self.list_sessions_for_user(user_id);
        for session in sessions {
            let tab = session.tabs.lock().get(tab_id).cloned();
            if let Some(tab) = tab {
                return Some((session, tab));
            }
        }
        None
    }

    /// Creates a new tab in the user's session and optionally navigates.
    pub async fn create_tab(
        &self,
        user_id: &str,
        options: &SessionOptions,
        url: Option<&str>,
        viewport: Option<(u32, u32)>,
    ) -> Result<(Arc<BrowserSession>, Arc<TabState>)> {
        if let Some(url) = url {
            self.check_navigation_url(url).await?;
        }
        let session = self.ensure_session(user_id, options).await?;
        if session.tabs.lock().len() >= self.config.max_tabs_per_session {
            return Err(Error::Conflict(format!(
                "maximum of {} tabs per session reached",
                self.config.max_tabs_per_session
            )));
        }
        let page = {
            let browser = session.browser.lock().await;
            browser.new_page().await?
        };
        let id = format!("tab-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let now = Instant::now();
        let tab = Arc::new(TabState {
            id: id.clone(),
            page,
            refs: Mutex::new(HashMap::new()),
            lock: AsyncMutex::new(()),
            created_at: now,
            last_used: Mutex::new(now),
        });
        session.tabs.lock().insert(id, tab.clone());
        session.touch();

        if let Some((w, h)) = viewport {
            if let Err(error) = tab.page.set_viewport(w, h).await {
                tracing::warn!("set_viewport failed: {error}");
            }
        }
        if let Some(url) = url {
            if let Err(error) = self.navigate_tab(&tab, url).await {
                session.tabs.lock().remove(&tab.id);
                let _ = tab.page.close().await;
                return Err(error);
            }
        }
        Ok((session, tab))
    }

    /// Closes one tab; closes the browser when the last tab is gone.
    pub async fn close_tab(&self, user_id: &str, tab_id: &str) -> Result<bool> {
        let Some((session, tab)) = self.find_tab(user_id, tab_id) else {
            return Ok(false);
        };
        session.tabs.lock().remove(tab_id);
        let _ = tab.page.close().await;
        if session.tabs.lock().is_empty() {
            self.close_session(&session.key).await;
        }
        Ok(true)
    }

    /// Lists tabs for a user (all sessions).
    pub async fn list_tabs(&self, user_id: &str) -> Vec<TabInfo> {
        let mut out = Vec::new();
        for session in self.list_sessions_for_user(user_id) {
            let tabs: Vec<Arc<TabState>> = session.tabs.lock().values().cloned().collect();
            for tab in tabs {
                let title = tab
                    .page
                    .evaluate("document.title")
                    .await
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_default();
                out.push(TabInfo {
                    tab_id: tab.id.clone(),
                    target_id: tab.id.clone(),
                    url: tab.page.url().unwrap_or_default(),
                    title,
                    session_key: session.key.session_key.clone(),
                });
            }
        }
        out
    }

    // ---- URL safety -------------------------------------------------------

    /// Rejects non-http(s) URLs (except about:blank) and private network
    /// targets when the server is exposed and not explicitly allowed.
    pub async fn check_navigation_url(&self, url: &str) -> Result<()> {
        let trimmed = url.trim();
        if trimmed.is_empty() {
            return Err(Error::BadRequest("url is required".into()));
        }
        let parsed = url::Url::parse(trimmed)?;
        match parsed.scheme() {
            "http" | "https" => {}
            "about" if trimmed == "about:blank" => return Ok(()),
            other => {
                return Err(Error::BadRequest(format!(
                    "unsupported URL scheme '{other}' (http/https only)"
                )))
            }
        }
        if self.config.allow_private_network {
            return Ok(());
        }
        let host = parsed
            .host_str()
            .ok_or_else(|| Error::BadRequest("url has no host".into()))?;
        let lower = host.to_ascii_lowercase();
        if lower == "localhost" || lower.ends_with(".localhost") || lower.ends_with(".local") {
            return Err(Error::Forbidden(
                "private network targets are blocked".into(),
            ));
        }
        if let Ok(ip) = host.trim_matches(['[', ']']).parse::<std::net::IpAddr>() {
            if !is_public_ip(&ip) {
                return Err(Error::Forbidden(
                    "private network targets are blocked".into(),
                ));
            }
            return Ok(());
        }
        let port = parsed.port_or_known_default().unwrap_or(80);
        let lookup = tokio::net::lookup_host((host, port))
            .await
            .map_err(|e| Error::BadRequest(format!("cannot resolve {host}: {e}")))?;
        for addr in lookup {
            if !is_public_ip(&addr.ip()) {
                return Err(Error::Forbidden(
                    "private network targets are blocked".into(),
                ));
            }
        }
        Ok(())
    }

    // ---- navigation / inspection -----------------------------------------

    pub async fn navigate_tab(&self, tab: &Arc<TabState>, url: &str) -> Result<String> {
        self.check_navigation_url(url).await?;
        tab.touch();
        let _lock = tab.lock.lock().await;
        let result = tab.page.goto(url).await?;
        tab.refs.lock().clear();
        Ok(result)
    }

    pub async fn snapshot_tab(&self, tab: &Arc<TabState>) -> Result<SnapshotResult> {
        tab.touch();
        let _lock = tab.lock.lock().await;
        let value = tab.page.evaluate(&snapshot::snapshot_expression()).await?;
        let refs = extract_refs(&value);
        let mut map = HashMap::new();
        for r in refs {
            map.insert(r.id.clone(), r);
        }
        *tab.refs.lock() = map;
        finalize_snapshot(value, self.config.max_snapshot_chars)
    }

    async fn resolve_target(
        &self,
        tab: &Arc<TabState>,
        reference: Option<&str>,
        selector: Option<&str>,
    ) -> Result<(RefInfo, ResolvedElement)> {
        if let Some(reference) = reference {
            let reference = reference.trim();
            let info = tab.refs.lock().get(reference).cloned().ok_or_else(|| {
                Error::BadRequest(format!("Unknown ref: {reference}. Call snapshot first."))
            })?;
            let value = tab
                .page
                .evaluate(&snapshot::resolve_ref_expression(&info)?)
                .await?;
            let resolved = parse_resolved(value)?;
            if !resolved.found {
                return Err(Error::BadRequest(format!(
                    "Ref {reference} is stale (element no longer present); call snapshot again"
                )));
            }
            if !resolved.visible {
                return Err(Error::BadRequest(format!(
                    "Element for {reference} is not visible"
                )));
            }
            return Ok((info, resolved));
        }
        if let Some(selector) = selector {
            let selector = selector.trim();
            if selector.is_empty() {
                return Err(Error::BadRequest("ref or selector required".into()));
            }
            let value = tab
                .page
                .evaluate(&selector_resolve_expression(selector))
                .await?;
            let resolved = parse_resolved(value)?;
            if !resolved.found {
                return Err(Error::NotFound(format!(
                    "No element matches selector: {selector}"
                )));
            }
            if !resolved.visible {
                return Err(Error::BadRequest("Element is not visible".into()));
            }
            return Ok((
                RefInfo {
                    id: selector.to_string(),
                    role: "css".into(),
                    name: selector.to_string(),
                    nth: 0,
                },
                resolved,
            ));
        }
        Err(Error::BadRequest("ref or selector required".into()))
    }

    pub async fn click(
        &self,
        tab: &Arc<TabState>,
        reference: Option<&str>,
        selector: Option<&str>,
    ) -> Result<Value> {
        tab.touch();
        let _lock = tab.lock.lock().await;
        let (_info, resolved) = self.resolve_target(tab, reference, selector).await?;
        let locator = tab
            .page
            .locator(&resolved.selector)
            .with_timeout(Duration::from_secs(5));
        if locator.click().await.is_err() {
            tab.page.mouse_move(resolved.x, resolved.y).await?;
            tokio::time::sleep(Duration::from_millis(40)).await;
            tab.page.click(resolved.x, resolved.y).await?;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
        Ok(json!({
            "ok": true,
            "url": tab.page.url().unwrap_or_default(),
            "ref": reference,
            "selector": resolved.selector,
        }))
    }

    pub async fn hover(
        &self,
        tab: &Arc<TabState>,
        reference: Option<&str>,
        selector: Option<&str>,
    ) -> Result<Value> {
        tab.touch();
        let _lock = tab.lock.lock().await;
        let (_info, resolved) = self.resolve_target(tab, reference, selector).await?;
        if tab
            .page
            .locator(&resolved.selector)
            .with_timeout(Duration::from_secs(5))
            .hover()
            .await
            .is_err()
        {
            tab.page.mouse_move(resolved.x, resolved.y).await?;
        }
        Ok(json!({ "ok": true }))
    }

    pub async fn type_text(
        &self,
        tab: &Arc<TabState>,
        reference: Option<&str>,
        selector: Option<&str>,
        text: &str,
    ) -> Result<Value> {
        tab.touch();
        let _lock = tab.lock.lock().await;
        let (_info, resolved) = self.resolve_target(tab, reference, selector).await?;
        let locator = tab
            .page
            .locator(&resolved.selector)
            .with_timeout(Duration::from_secs(10));
        locator.fill(text).await?;
        Ok(json!({ "ok": true }))
    }

    pub async fn press(&self, tab: &Arc<TabState>, key: &str) -> Result<Value> {
        if key.trim().is_empty() {
            return Err(Error::BadRequest("key is required".into()));
        }
        tab.touch();
        let _lock = tab.lock.lock().await;
        tab.page.press_key(key).await?;
        Ok(json!({ "ok": true }))
    }

    pub async fn scroll(
        &self,
        tab: &Arc<TabState>,
        direction: &str,
        amount: Option<f64>,
    ) -> Result<Value> {
        let amount = amount.unwrap_or(500.0).abs();
        let (dx, dy) = match direction {
            "up" => (0.0, -amount),
            "down" => (0.0, amount),
            "left" => (-amount, 0.0),
            "right" => (amount, 0.0),
            other => {
                return Err(Error::BadRequest(format!(
                    "invalid scroll direction: {other}"
                )))
            }
        };
        tab.touch();
        let _lock = tab.lock.lock().await;
        let viewport: Value = tab
            .page
            .evaluate("({w: window.innerWidth, h: window.innerHeight})")
            .await?;
        let x = viewport.get("w").and_then(Value::as_f64).unwrap_or(800.0) / 2.0;
        let y = viewport.get("h").and_then(Value::as_f64).unwrap_or(600.0) / 2.0;
        tab.page.wheel(x, y, dx, dy).await?;
        tokio::time::sleep(Duration::from_millis(300)).await;
        Ok(json!({ "ok": true }))
    }

    pub async fn select_option(
        &self,
        tab: &Arc<TabState>,
        reference: Option<&str>,
        selector: Option<&str>,
        value: &str,
    ) -> Result<Value> {
        tab.touch();
        let _lock = tab.lock.lock().await;
        let (_info, resolved) = self.resolve_target(tab, reference, selector).await?;
        let selector_json = serde_json::to_string(&resolved.selector)?;
        let value_json = serde_json::to_string(value)?;
        let expression = format!(
            r#"(() => {{
  const el = document.querySelector({selector_json});
  if (!el || el.tagName.toLowerCase() !== 'select') return {{ ok: false, error: 'not a select element' }};
  const wanted = {value_json};
  let matched = false;
  for (const opt of Array.from(el.options)) {{
    const hit = opt.value === wanted || (opt.label || '').trim() === wanted || (opt.textContent || '').trim() === wanted;
    opt.selected = hit;
    if (hit) matched = true;
  }}
  el.dispatchEvent(new Event('input', {{ bubbles: true }}));
  el.dispatchEvent(new Event('change', {{ bubbles: true }}));
  return {{ ok: matched, value: el.value }};
}})()"#
        );
        let result = tab.page.evaluate(&expression).await?;
        Ok(result)
    }

    pub async fn wait_for(
        &self,
        tab: &Arc<TabState>,
        selector: Option<&str>,
        timeout_ms: Option<u64>,
        state: Option<&str>,
    ) -> Result<Value> {
        let timeout = Duration::from_millis(timeout_ms.unwrap_or(10_000).clamp(100, 120_000));
        tab.touch();
        let _lock = tab.lock.lock().await;
        if let Some(selector) = selector {
            let state = match state.unwrap_or("visible") {
                "attached" => ElementState::Attached,
                "detached" => ElementState::Detached,
                "hidden" => ElementState::Hidden,
                _ => ElementState::Visible,
            };
            tab.page
                .locator(selector)
                .with_timeout(timeout)
                .wait_for(state)
                .await?;
        } else {
            tokio::time::sleep(timeout.min(Duration::from_secs(2))).await;
        }
        Ok(json!({ "ok": true, "ready": true }))
    }

    pub async fn evaluate(&self, tab: &Arc<TabState>, expression: &str) -> Result<Value> {
        tab.touch();
        let _lock = tab.lock.lock().await;
        Ok(tab.page.evaluate(expression).await?)
    }

    pub async fn get_url(&self, tab: &Arc<TabState>) -> Value {
        json!({ "url": tab.page.url().unwrap_or_default() })
    }

    pub async fn get_title(&self, tab: &Arc<TabState>) -> Value {
        let title = tab
            .page
            .evaluate("document.title")
            .await
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default();
        json!({ "title": title })
    }

    pub async fn get_text(&self, tab: &Arc<TabState>) -> Result<Value> {
        tab.touch();
        let _lock = tab.lock.lock().await;
        let text = tab
            .page
            .evaluate("document.body ? document.body.innerText : ''")
            .await?;
        Ok(json!({ "text": text.as_str().unwrap_or_default() }))
    }

    pub async fn get_links(&self, tab: &Arc<TabState>) -> Result<Value> {
        tab.touch();
        let _lock = tab.lock.lock().await;
        let links = tab
            .page
            .evaluate(
                r#"Array.from(document.querySelectorAll('a[href]')).map(a => ({ text: (a.innerText || a.textContent || '').replace(/\s+/g, ' ').trim().slice(0, 200), href: a.href }))"#,
            )
            .await?;
        Ok(json!({ "links": links }))
    }

    pub async fn screenshot(&self, tab: &Arc<TabState>) -> Result<Value> {
        tab.touch();
        let _lock = tab.lock.lock().await;
        let dir = crate::paths::runtime_dir().join("screenshots");
        std::fs::create_dir_all(&dir)?;
        let path = dir.join(format!("{}.png", uuid::Uuid::new_v4().simple()));
        tab.page.screenshot(&path).await?;
        let bytes = std::fs::read(&path)?;
        let _ = std::fs::remove_file(&path);
        use base64::Engine as _;
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        Ok(json!({
            "ok": true,
            "format": "png",
            "base64": b64,
            "bytes": bytes.len(),
        }))
    }

    /// `Page.goBack` / `Page.goForward` via a raw Juggler command.
    async fn history_step(
        &self,
        session: &Arc<BrowserSession>,
        tab: &Arc<TabState>,
        method: &str,
    ) -> Result<Value> {
        tab.touch();
        let _lock = tab.lock.lock().await;
        let frame_id = tab
            .page
            .main_frame_id()
            .ok_or_else(|| Error::BadRequest("page has no main frame yet".into()))?;
        let before = tab.page.url();
        let connection = session.browser.lock().await.connection();
        let result = connection
            .send_command(
                Some(&tab.session_id()),
                method,
                json!({ "frameId": frame_id }),
                Duration::from_secs(15),
            )
            .await?;
        let success = result.get("success").and_then(Value::as_bool);
        if success == Some(true) {
            for _ in 0..50 {
                if tab.page.url() != before {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
        tab.refs.lock().clear();
        Ok(json!({
            "ok": true,
            "url": tab.page.url().unwrap_or_default(),
            "navigated": success.unwrap_or(false),
        }))
    }

    pub async fn go_back(
        &self,
        session: &Arc<BrowserSession>,
        tab: &Arc<TabState>,
    ) -> Result<Value> {
        self.history_step(session, tab, "Page.goBack").await
    }

    pub async fn go_forward(
        &self,
        session: &Arc<BrowserSession>,
        tab: &Arc<TabState>,
    ) -> Result<Value> {
        self.history_step(session, tab, "Page.goForward").await
    }

    pub async fn refresh(&self, tab: &Arc<TabState>) -> Result<Value> {
        tab.touch();
        let _lock = tab.lock.lock().await;
        tab.page.reload().await?;
        tab.refs.lock().clear();
        Ok(json!({ "ok": true, "url": tab.page.url().unwrap_or_default() }))
    }

    // ---- cookies ---------------------------------------------------------

    /// Exports the browser context cookies for a tab (Playwright JSON shape).
    pub async fn cookies(&self, tab: &Arc<TabState>) -> Result<Vec<Value>> {
        tab.touch();
        let _lock = tab.lock.lock().await;
        let cookies = tab.page.cookies().await?;
        Ok(cookies)
    }

    /// Imports Playwright-style cookies into the tab's browser context.
    pub async fn import_cookies(&self, tab: &Arc<TabState>, cookies: &[Value]) -> Result<usize> {
        let normalized = crate::cookies::normalize_cookies(cookies)?;
        tab.touch();
        let _lock = tab.lock.lock().await;
        tab.page.add_cookies(&normalized).await?;
        Ok(normalized.len())
    }

    /// Deletes every cookie in the tab's browser context.
    pub async fn clear_cookies(&self, tab: &Arc<TabState>) -> Result<()> {
        tab.touch();
        let _lock = tab.lock.lock().await;
        tab.page.clear_cookies().await?;
        Ok(())
    }

    /// Resolves a tab for a user: explicit `tabId`, or the user's only open
    /// tab. Zero or multiple tabs without an explicit id are rejected (same
    /// semantics as camofox-browser's session cookie import).
    pub fn resolve_user_tab(
        &self,
        user_id: &str,
        tab_id: Option<&str>,
    ) -> Result<(Arc<BrowserSession>, Arc<TabState>)> {
        if let Some(tab_id) = tab_id.map(str::trim).filter(|s| !s.is_empty()) {
            return self
                .find_tab(user_id, tab_id)
                .ok_or_else(|| Error::NotFound("Tab not found".into()));
        }
        let mut tabs: Vec<(Arc<BrowserSession>, Arc<TabState>)> = Vec::new();
        for session in self.list_sessions_for_user(user_id) {
            for tab in session.tabs.lock().values() {
                tabs.push((session.clone(), tab.clone()));
            }
        }
        match tabs.len() {
            0 => Err(Error::Conflict(
                "No active session: create a tab via POST /tabs first".into(),
            )),
            1 => Ok(tabs.remove(0)),
            _ => Err(Error::Conflict(
                "Multiple active browser contexts exist for this user; provide tabId".into(),
            )),
        }
    }

    /// Structured extraction without arbitrary JS (phase 2 lightweight form).
    pub async fn extract_structured(&self, tab: &Arc<TabState>, schema: &Value) -> Result<Value> {
        tab.touch();
        let _lock = tab.lock.lock().await;
        let schema_json = serde_json::to_string(schema)?;
        let expression = format!(
            r#"(() => {{
  const schema = {schema_json};
  function pick(el) {{
    if (!el) return null;
    return {{ text: (el.innerText || el.textContent || '').replace(/\s+/g, ' ').trim(), href: el.getAttribute ? el.getAttribute('href') : null }};
  }}
  function extract(node, root) {{
    if (!node || typeof node !== 'object') return null;
    if (node.kind === 'object') {{
      const out = {{}};
      for (const [key, field] of Object.entries(node.fields || {{}})) {{
        out[key] = extract(field, root);
        if (out[key] === null && field.required) throw new Error('required field missing: ' + key);
      }}
      return out;
    }}
    if (node.kind === 'list') {{
      const items = Array.from(root.querySelectorAll(node.selector || '*')).map((el) => extract(node.item, el)).filter((x) => x !== null);
      return items;
    }}
    const el = node.selector ? root.querySelector(node.selector) : root;
    if (!el) {{
      if (node.required) throw new Error('required selector missing: ' + node.selector);
      return null;
    }}
    switch (node.kind) {{
      case 'text': return node.trim === false ? (el.innerText || '') : (el.innerText || el.textContent || '').replace(/\s+/g, ' ').trim();
      case 'url': return el.getAttribute(node.attr || 'href');
      case 'html': return el.innerHTML;
      default: return pick(el);
    }}
  }}
  try {{ return {{ ok: true, data: extract(schema, document) }}; }}
  catch (e) {{ return {{ ok: false, error: String(e && e.message || e) }}; }}
}})()"#
        );
        let result = tab.page.evaluate(&expression).await?;
        if result.get("ok").and_then(Value::as_bool) == Some(false) {
            let message = result
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("extraction failed");
            return Err(Error::BadRequest(message.to_string()));
        }
        Ok(json!({ "ok": true, "data": result.get("data").cloned().unwrap_or(Value::Null) }))
    }
}

impl TabState {
    /// Juggler session id (field lives on the page handle).
    pub fn session_id(&self) -> String {
        self.page.session_id.clone()
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TabInfo {
    pub tab_id: String,
    pub target_id: String,
    pub url: String,
    pub title: String,
    pub session_key: String,
}

fn is_public_ip(ip: &std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || v4.octets()[0] == 100 && (v4.octets()[1] & 0b1100_0000) == 64)
        }
        std::net::IpAddr::V6(v6) => {
            let first = v6.segments()[0];
            !(v6.is_loopback()
                || v6.is_unspecified()
                || (first & 0xfe00) == 0xfc00
                || (first & 0xffc0) == 0xfe80)
        }
    }
}

fn preset_locale(name: &str) -> Option<&'static str> {
    match name {
        "us-east" | "us-west" => Some("en-US"),
        "japan" => Some("ja-JP"),
        "uk" => Some("en-GB"),
        "germany" => Some("de-DE"),
        "vietnam" => Some("vi-VN"),
        "singapore" => Some("en-SG"),
        "australia" => Some("en-AU"),
        _ => None,
    }
}

// Keep unused imports explicit for phases that use them later.
#[allow(dead_code)]
fn _unused(_: MouseButton, _: Modifiers) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AuthMode, Headless};

    fn test_config(allow_private: bool) -> Arc<Config> {
        Arc::new(Config {
            host: "0.0.0.0".into(),
            port: 9377,
            auth_mode: AuthMode::Disabled,
            api_key: None,
            admin_key: None,
            allow_private_network: allow_private,
            headless: Headless::On,
            display: None,
            max_sessions: 2,
            max_tabs_per_session: 2,
            session_idle_timeout_secs: 60,
            handler_timeout_secs: 60,
            max_concurrent_per_user: 2,
            max_snapshot_chars: 1000,
            max_snapshot_nodes: 100,
            max_body_bytes: 1024,
            download_ttl_secs: 60,
            max_download_size_mb: 10,
            profile_root: std::env::temp_dir(),
        })
    }

    #[test]
    fn proxy_url_encodes_credentials() {
        let proxy = ProxyInput {
            host: Some("proxy.example.com".into()),
            port: Some(8080),
            username: Some("user name".into()),
            password: Some("p@ss".into()),
        };
        assert_eq!(
            proxy.to_server_url().unwrap().as_deref(),
            Some("http://user%20name:p%40ss@proxy.example.com:8080")
        );
        assert!(ProxyInput {
            host: None,
            ..Default::default()
        }
        .to_server_url()
        .unwrap()
        .is_none());
    }

    #[tokio::test]
    async fn private_network_targets_are_blocked_when_disallowed() {
        let pool = ContextPool::new(test_config(false));
        assert!(pool
            .check_navigation_url("http://localhost:8080/")
            .await
            .is_err());
        assert!(pool
            .check_navigation_url("http://127.0.0.1/")
            .await
            .is_err());
        assert!(pool
            .check_navigation_url("http://169.254.169.254/latest/meta-data")
            .await
            .is_err());
        assert!(pool
            .check_navigation_url("file:///etc/passwd")
            .await
            .is_err());
        assert!(pool.check_navigation_url("about:blank").await.is_ok());

        let open = ContextPool::new(test_config(true));
        assert!(open
            .check_navigation_url("http://127.0.0.1:8080/")
            .await
            .is_ok());
    }
}
