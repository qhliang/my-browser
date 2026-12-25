//! HTTP REST server exposing the mybrowser browser pool.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, Request, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

use mybrowser_core::config::{display_to_vnc_port, AuthMode, Config};
use mybrowser_core::error::{Error, Result};
use mybrowser_core::pool::{ContextPool, ProxyInput, SessionOptions};
use mybrowser_core::{engine, paths};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub pool: Arc<ContextPool>,
    pub started_at: Instant,
}

impl AppState {
    pub fn new(config: Config) -> Self {
        let config = Arc::new(config);
        let pool = Arc::new(ContextPool::new(config.clone()));
        Self {
            config,
            pool,
            started_at: Instant::now(),
        }
    }

    fn auth_required(&self) -> bool {
        match self.config.auth_mode {
            AuthMode::Disabled => false,
            AuthMode::Required => true,
            AuthMode::Auto => !self.config.is_loopback_bind() && self.config.api_key.is_some(),
        }
    }
}

/// Local newtype so the orphan rule allows an `IntoResponse` impl.
pub struct ApiError(pub Error);

impl From<Error> for ApiError {
    fn from(value: Error) -> Self {
        ApiError(value)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status =
            StatusCode::from_u16(self.0.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let body = Json(json!({ "error": self.0.to_string() }));
        (status, body).into_response()
    }
}

type ApiResult<T> = std::result::Result<Json<T>, ApiError>;

fn require_user(user_id: Option<String>) -> Result<String> {
    match user_id {
        Some(value) if !value.trim().is_empty() => Ok(value),
        _ => Err(Error::BadRequest("userId required".into())),
    }
}

fn auth_header_ok(headers: &HeaderMap, expected: &str) -> bool {
    let Some(value) = headers.get(axum::http::header::AUTHORIZATION) else {
        return false;
    };
    let Ok(text) = value.to_str() else {
        return false;
    };
    let Some(token) = text.strip_prefix("Bearer ") else {
        return false;
    };
    constant_time_eq(token.trim().as_bytes(), expected.as_bytes())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn is_public_path(path: &str) -> bool {
    matches!(path, "/" | "/health" | "/presets" | "/api/version")
}

async fn auth_middleware(
    State(state): State<AppState>,
    headers: HeaderMap,
    request: Request<axum::body::Body>,
    next: Next,
) -> Response {
    let path = request.uri().path().to_string();
    if is_public_path(&path) {
        return next.run(request).await;
    }
    // `/stop` uses the admin key when configured (checked in its handler).
    if path == "/stop" {
        return next.run(request).await;
    }
    if state.auth_required() {
        let Some(expected) = state.config.api_key.as_deref() else {
            return ApiError(Error::Unauthorized("API key not configured".into())).into_response();
        };
        if !auth_header_ok(&headers, expected) {
            return ApiError(Error::Unauthorized(
                "Unauthorized: missing or invalid bearer token".into(),
            ))
            .into_response();
        }
    }
    next.run(request).await
}

/// Builds the axum application (useful for tests).
pub fn build_app(state: AppState) -> Router {
    let max_body = state.config.max_body_bytes.max(1024);
    Router::new()
        .route("/", get(health))
        .route("/health", get(health))
        .route("/api/version", get(version))
        .route("/presets", get(presets))
        .route("/tabs", get(list_tabs).post(create_tab))
        .route("/tabs/{tab_id}", get(tab_stats).delete(close_tab))
        .route("/tabs/{tab_id}/navigate", post(navigate))
        .route("/tabs/{tab_id}/snapshot", get(snapshot))
        .route("/tabs/{tab_id}/click", post(click))
        .route("/tabs/{tab_id}/hover", post(hover))
        .route("/tabs/{tab_id}/type", post(type_text))
        .route("/tabs/{tab_id}/press", post(press))
        .route("/tabs/{tab_id}/scroll", post(scroll))
        .route("/tabs/{tab_id}/select", post(select_option))
        .route("/tabs/{tab_id}/wait", post(wait_for))
        .route("/tabs/{tab_id}/evaluate", post(evaluate))
        .route("/tabs/{tab_id}/screenshot", get(screenshot))
        .route("/tabs/{tab_id}/stats", get(tab_stats))
        .route("/tabs/{tab_id}/back", post(go_back))
        .route("/tabs/{tab_id}/forward", post(go_forward))
        .route("/tabs/{tab_id}/refresh", post(refresh))
        .route(
            "/tabs/{tab_id}/extract-structured",
            post(extract_structured),
        )
        .route(
            "/tabs/{tab_id}/cookies",
            get(export_cookies)
                .post(restore_cookies)
                .delete(clear_cookies),
        )
        .route("/tabs/{tab_id}/restore-cookies", post(restore_cookies))
        .route("/sessions/{user_id}/cookies", post(import_session_cookies))
        .route("/import-cookies", post(import_cookies_legacy))
        .route("/export-cookies", post(export_cookies_legacy))
        .route("/sessions/{user_id}", axum::routing::delete(close_user))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth_middleware,
        ))
        .layer(DefaultBodyLimit::max(max_body))
        .with_state(state)
}

/// Runs the HTTP server until Ctrl-C, with idle cleanup in the background.
pub async fn serve(config: Config) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let state = AppState::new(config);
    let addr = state.config.listen_addr();
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    tracing::info!(
        "mybrowser server v{} listening on http://{} (engine: {}, loopback={})",
        VERSION,
        addr,
        if state.config.is_loopback_bind() {
            "loopback"
        } else {
            "exposed"
        },
        state.config.is_loopback_bind()
    );
    if let Some(status) = engine_status_if_installed() {
        tracing::info!("engine status: {status}");
    }
    let app = build_app(state.clone());

    // Idle session cleanup task.
    {
        let pool = state.pool.clone();
        let interval_secs = 30u64;
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(interval_secs));
            ticker.tick().await;
            loop {
                ticker.tick().await;
                let cleaned = pool.cleanup_idle().await;
                if cleaned > 0 {
                    tracing::info!("idle cleanup closed {cleaned} session(s)");
                }
            }
        });
    }

    let shutdown_pool = state.pool.clone();
    let shutdown = async move {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{signal, SignalKind};
            let mut sigterm = signal(SignalKind::terminate()).ok();
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = async {
                    match sigterm.as_mut() {
                        Some(stream) => { stream.recv().await; }
                        None => std::future::pending::<()>().await,
                    }
                } => {}
            }
        }
        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
        }
        tracing::info!("shutting down, closing browsers");
        shutdown_pool.close_all().await;
    };
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await?;
    Ok(())
}

fn engine_status_if_installed() -> Option<String> {
    let status = engine::status();
    if status.installed {
        Some(format!(
            "{} {}-{}",
            status
                .path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            status.version.unwrap_or_default(),
            status.release.unwrap_or_default()
        ))
    } else {
        None
    }
}

// ---- public endpoints ---------------------------------------------------

async fn health(State(state): State<AppState>) -> Json<Value> {
    let pool_size = state.pool.pool_size();
    Json(json!({
        "ok": true,
        "running": true,
        "engine": "mybrowser",
        "version": VERSION,
        "browserConnected": pool_size > 0,
        "poolSize": pool_size,
        "activeUserIds": state.pool.active_user_ids(),
        "uptimeSeconds": state.started_at.elapsed().as_secs(),
        "displayMode": state.config.headless.as_api_name(),
        "display": state.config.display,
        "vncPort": state
            .config
            .display
            .as_deref()
            .and_then(display_to_vnc_port),
    }))
}

async fn version() -> Json<Value> {
    Json(json!({
        "name": "mybrowser",
        "version": VERSION,
        "commit": option_env!("MYBROWSER_GIT_COMMIT").unwrap_or("unknown"),
    }))
}

async fn presets() -> Json<Value> {
    Json(json!({
        "presets": {
            "us-east": {"locale": "en-US", "timezoneId": "America/New_York", "geolocation": {"latitude": 40.7128, "longitude": -74.0060}},
            "us-west": {"locale": "en-US", "timezoneId": "America/Los_Angeles", "geolocation": {"latitude": 34.0522, "longitude": -118.2437}},
            "japan": {"locale": "ja-JP", "timezoneId": "Asia/Tokyo", "geolocation": {"latitude": 35.6895, "longitude": 139.6917}},
            "uk": {"locale": "en-GB", "timezoneId": "Europe/London", "geolocation": {"latitude": 51.5074, "longitude": -0.1278}},
            "germany": {"locale": "de-DE", "timezoneId": "Europe/Berlin", "geolocation": {"latitude": 52.5200, "longitude": 13.4050}},
            "vietnam": {"locale": "vi-VN", "timezoneId": "Asia/Ho_Chi_Minh", "geolocation": {"latitude": 10.8231, "longitude": 106.6297}},
            "singapore": {"locale": "en-SG", "timezoneId": "Asia/Singapore", "geolocation": {"latitude": 1.3521, "longitude": 103.8198}},
            "australia": {"locale": "en-AU", "timezoneId": "Australia/Sydney", "geolocation": {"latitude": -33.8688, "longitude": 151.2093}}
        }
    }))
}

// ---- tabs ---------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct Viewport {
    width: u32,
    height: u32,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateTabBody {
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    session_key: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    preset: Option<String>,
    #[serde(default)]
    locale: Option<String>,
    #[serde(default)]
    proxy_profile: Option<String>,
    #[serde(default)]
    proxy: Option<ProxyInput>,
    #[serde(default)]
    geo_mode: Option<String>,
    #[serde(default)]
    viewport: Option<Viewport>,
}

async fn create_tab(
    State(state): State<AppState>,
    Json(body): Json<CreateTabBody>,
) -> ApiResult<Value> {
    let user_id = require_user(body.user_id)?;
    let _permit = state
        .pool
        .user_semaphore(&user_id)
        .acquire_owned()
        .await
        .map_err(|_| Error::Internal("semaphore closed".into()))?;
    let options = SessionOptions {
        session_key: body.session_key,
        locale: body.locale,
        preset: body.preset,
        proxy: body.proxy,
        proxy_profile: body.proxy_profile,
        geo_mode: body.geo_mode,
    };
    let viewport = body.viewport.map(|v| (v.width, v.height));
    let (_session, tab) = state
        .pool
        .create_tab(&user_id, &options, body.url.as_deref(), viewport)
        .await?;
    let url = tab.page.url().unwrap_or_default();
    Ok(Json(json!({
        "ok": true,
        "tabId": tab.id,
        "targetId": tab.id,
        "url": url,
        "listItemId": "default",
    })))
}

#[derive(Debug, Deserialize)]
struct UserQuery {
    #[serde(rename = "userId", default)]
    user_id: Option<String>,
    #[serde(default)]
    offset: Option<usize>,
}

async fn list_tabs(
    State(state): State<AppState>,
    Query(query): Query<UserQuery>,
) -> ApiResult<Value> {
    let user_id = require_user(query.user_id)?;
    let tabs = state.pool.list_tabs(&user_id).await;
    Ok(Json(json!({ "running": true, "tabs": tabs })))
}

fn find_tab(
    state: &AppState,
    user_id: &str,
    tab_id: &str,
) -> Result<(
    Arc<mybrowser_core::pool::BrowserSession>,
    Arc<mybrowser_core::pool::TabState>,
)> {
    state
        .pool
        .find_tab(user_id, tab_id)
        .ok_or_else(|| Error::NotFound("Tab not found".into()))
}

#[derive(Debug, Deserialize)]
struct TabQuery {
    #[serde(rename = "userId", default)]
    user_id: Option<String>,
}

async fn close_tab(
    State(state): State<AppState>,
    Path(tab_id): Path<String>,
    Query(query): Query<TabQuery>,
) -> ApiResult<Value> {
    let user_id = require_user(query.user_id)?;
    state.pool.close_tab(&user_id, &tab_id).await?;
    Ok(Json(json!({ "ok": true })))
}

async fn close_user(
    State(state): State<AppState>,
    Path(user_id): Path<String>,
) -> ApiResult<Value> {
    let closed = state.pool.close_user_sessions(&user_id).await;
    Ok(Json(json!({ "ok": true, "closed": closed })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NavigateBody {
    #[serde(default)]
    user_id: Option<String>,
    url: String,
}

async fn navigate(
    State(state): State<AppState>,
    Path(tab_id): Path<String>,
    Json(body): Json<NavigateBody>,
) -> ApiResult<Value> {
    let user_id = require_user(body.user_id)?;
    let (session, tab) = find_tab(&state, &user_id, &tab_id)?;
    let url = state.pool.navigate_tab(&tab, &body.url).await?;
    session.touch_now();
    Ok(Json(json!({ "ok": true, "url": url })))
}

async fn snapshot(
    State(state): State<AppState>,
    Path(tab_id): Path<String>,
    Query(query): Query<UserQuery>,
) -> ApiResult<Value> {
    let user_id = require_user(query.user_id)?;
    let (_session, tab) = find_tab(&state, &user_id, &tab_id)?;
    let raw = state.pool.snapshot_tab(&tab).await?;
    let offset = query.offset.unwrap_or(0);
    let total_chars = raw.snapshot.chars().count();
    let offset = offset.min(total_chars);
    let snapshot: String = raw.snapshot.chars().skip(offset).collect();
    Ok(Json(json!({
        "url": raw.url,
        "title": raw.title,
        "snapshot": snapshot,
        "refsCount": raw.refs_count,
        "offset": offset,
        "truncated": raw.truncated,
        "totalChars": total_chars,
        "hasMore": false,
        "nextOffset": null,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TargetBody {
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    r#ref: Option<String>,
    #[serde(default)]
    selector: Option<String>,
}

async fn click(
    State(state): State<AppState>,
    Path(tab_id): Path<String>,
    Json(body): Json<TargetBody>,
) -> ApiResult<Value> {
    let user_id = require_user(body.user_id)?;
    let (session, tab) = find_tab(&state, &user_id, &tab_id)?;
    let result = state
        .pool
        .click(&tab, body.r#ref.as_deref(), body.selector.as_deref())
        .await?;
    session.touch_now();
    Ok(Json(result))
}

async fn hover(
    State(state): State<AppState>,
    Path(tab_id): Path<String>,
    Json(body): Json<TargetBody>,
) -> ApiResult<Value> {
    let user_id = require_user(body.user_id)?;
    let (_session, tab) = find_tab(&state, &user_id, &tab_id)?;
    Ok(Json(
        state
            .pool
            .hover(&tab, body.r#ref.as_deref(), body.selector.as_deref())
            .await?,
    ))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TypeBody {
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    r#ref: Option<String>,
    #[serde(default)]
    selector: Option<String>,
    #[serde(default)]
    text: String,
}

async fn type_text(
    State(state): State<AppState>,
    Path(tab_id): Path<String>,
    Json(body): Json<TypeBody>,
) -> ApiResult<Value> {
    let user_id = require_user(body.user_id)?;
    let (_session, tab) = find_tab(&state, &user_id, &tab_id)?;
    Ok(Json(
        state
            .pool
            .type_text(
                &tab,
                body.r#ref.as_deref(),
                body.selector.as_deref(),
                &body.text,
            )
            .await?,
    ))
}

async fn press(
    State(state): State<AppState>,
    Path(tab_id): Path<String>,
    Json(body): Json<serde_json::Value>,
) -> ApiResult<Value> {
    let user_id = require_user(
        body.get("userId")
            .and_then(Value::as_str)
            .map(str::to_string),
    )?;
    let (_session, tab) = find_tab(&state, &user_id, &tab_id)?;
    let key = body
        .get("key")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::BadRequest("key is required".into()))?;
    Ok(Json(state.pool.press(&tab, key).await?))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ScrollBody {
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    direction: Option<String>,
    #[serde(default)]
    amount: Option<f64>,
}

async fn scroll(
    State(state): State<AppState>,
    Path(tab_id): Path<String>,
    Json(body): Json<ScrollBody>,
) -> ApiResult<Value> {
    let user_id = require_user(body.user_id)?;
    let (_session, tab) = find_tab(&state, &user_id, &tab_id)?;
    Ok(Json(
        state
            .pool
            .scroll(
                &tab,
                body.direction.as_deref().unwrap_or("down"),
                body.amount,
            )
            .await?,
    ))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SelectBody {
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    r#ref: Option<String>,
    #[serde(default)]
    selector: Option<String>,
    #[serde(default)]
    value: String,
}

async fn select_option(
    State(state): State<AppState>,
    Path(tab_id): Path<String>,
    Json(body): Json<SelectBody>,
) -> ApiResult<Value> {
    let user_id = require_user(body.user_id)?;
    let (_session, tab) = find_tab(&state, &user_id, &tab_id)?;
    Ok(Json(
        state
            .pool
            .select_option(
                &tab,
                body.r#ref.as_deref(),
                body.selector.as_deref(),
                &body.value,
            )
            .await?,
    ))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WaitBody {
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    selector: Option<String>,
    #[serde(default)]
    timeout: Option<u64>,
    #[serde(default)]
    state: Option<String>,
}

async fn wait_for(
    State(state): State<AppState>,
    Path(tab_id): Path<String>,
    Json(body): Json<WaitBody>,
) -> ApiResult<Value> {
    let user_id = require_user(body.user_id)?;
    let (_session, tab) = find_tab(&state, &user_id, &tab_id)?;
    Ok(Json(
        state
            .pool
            .wait_for(
                &tab,
                body.selector.as_deref(),
                body.timeout,
                body.state.as_deref(),
            )
            .await?,
    ))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EvaluateBody {
    #[serde(default)]
    user_id: Option<String>,
    expression: String,
}

async fn evaluate(
    State(state): State<AppState>,
    Path(tab_id): Path<String>,
    Json(body): Json<EvaluateBody>,
) -> ApiResult<Value> {
    let user_id = require_user(body.user_id)?;
    let (_session, tab) = find_tab(&state, &user_id, &tab_id)?;
    let result = state.pool.evaluate(&tab, &body.expression).await?;
    Ok(Json(json!({ "ok": true, "result": result })))
}

async fn screenshot(
    State(state): State<AppState>,
    Path(tab_id): Path<String>,
    Query(query): Query<TabQuery>,
) -> ApiResult<Value> {
    let user_id = require_user(query.user_id)?;
    let (_session, tab) = find_tab(&state, &user_id, &tab_id)?;
    Ok(Json(state.pool.screenshot(&tab).await?))
}

async fn tab_stats(
    State(state): State<AppState>,
    Path(tab_id): Path<String>,
    Query(query): Query<TabQuery>,
) -> ApiResult<Value> {
    let user_id = require_user(query.user_id)?;
    let (_session, tab) = find_tab(&state, &user_id, &tab_id)?;
    let url = state.pool.get_url(&tab).await;
    let title = state.pool.get_title(&tab).await;
    Ok(Json(json!({
        "ok": true,
        "tabId": tab_id,
        "url": url.get("url").cloned().unwrap_or(Value::Null),
        "title": title.get("title").cloned().unwrap_or(Value::Null),
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HistoryBody {
    #[serde(default)]
    user_id: Option<String>,
}

async fn go_back(
    State(state): State<AppState>,
    Path(tab_id): Path<String>,
    Json(body): Json<HistoryBody>,
) -> ApiResult<Value> {
    let user_id = require_user(body.user_id)?;
    let (session, tab) = find_tab(&state, &user_id, &tab_id)?;
    Ok(Json(state.pool.go_back(&session, &tab).await?))
}

async fn go_forward(
    State(state): State<AppState>,
    Path(tab_id): Path<String>,
    Json(body): Json<HistoryBody>,
) -> ApiResult<Value> {
    let user_id = require_user(body.user_id)?;
    let (session, tab) = find_tab(&state, &user_id, &tab_id)?;
    Ok(Json(state.pool.go_forward(&session, &tab).await?))
}

async fn refresh(
    State(state): State<AppState>,
    Path(tab_id): Path<String>,
    Json(body): Json<HistoryBody>,
) -> ApiResult<Value> {
    let user_id = require_user(body.user_id)?;
    let (_session, tab) = find_tab(&state, &user_id, &tab_id)?;
    Ok(Json(state.pool.refresh(&tab).await?))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StructuredBody {
    #[serde(default)]
    user_id: Option<String>,
    schema: Value,
}

async fn extract_structured(
    State(state): State<AppState>,
    Path(tab_id): Path<String>,
    Json(body): Json<StructuredBody>,
) -> ApiResult<Value> {
    let user_id = require_user(body.user_id)?;
    let (_session, tab) = find_tab(&state, &user_id, &tab_id)?;
    Ok(Json(
        state.pool.extract_structured(&tab, &body.schema).await?,
    ))
}

// ---- cookies ------------------------------------------------------------

async fn export_cookies(
    State(state): State<AppState>,
    Path(tab_id): Path<String>,
    Query(query): Query<TabQuery>,
) -> ApiResult<Value> {
    let user_id = require_user(query.user_id)?;
    let (_session, tab) = find_tab(&state, &user_id, &tab_id)?;
    let cookies = state.pool.cookies(&tab).await?;
    Ok(Json(json!(cookies)))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CookiesBody {
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    tab_id: Option<String>,
    cookies: Vec<Value>,
}

async fn restore_cookies(
    State(state): State<AppState>,
    Path(tab_id): Path<String>,
    Json(body): Json<CookiesBody>,
) -> ApiResult<Value> {
    let user_id = require_user(body.user_id)?;
    let (session, tab) = find_tab(&state, &user_id, &tab_id)?;
    let count = state.pool.import_cookies(&tab, &body.cookies).await?;
    session.touch_now();
    Ok(Json(json!({
        "ok": true,
        "tabId": tab_id,
        "count": count,
    })))
}

async fn clear_cookies(
    State(state): State<AppState>,
    Path(tab_id): Path<String>,
    Query(query): Query<TabQuery>,
) -> ApiResult<Value> {
    let user_id = require_user(query.user_id)?;
    let (_session, tab) = find_tab(&state, &user_id, &tab_id)?;
    state.pool.clear_cookies(&tab).await?;
    Ok(Json(json!({ "ok": true, "tabId": tab_id })))
}

async fn import_session_cookies(
    State(state): State<AppState>,
    Path(user_id): Path<String>,
    Json(body): Json<CookiesBody>,
) -> ApiResult<Value> {
    let (session, tab) = state
        .pool
        .resolve_user_tab(&user_id, body.tab_id.as_deref())?;
    let count = state.pool.import_cookies(&tab, &body.cookies).await?;
    session.touch_now();
    Ok(Json(json!({
        "ok": true,
        "userId": user_id,
        "tabId": tab.id,
        "count": count,
    })))
}

async fn import_cookies_legacy(
    State(state): State<AppState>,
    Json(body): Json<CookiesBody>,
) -> ApiResult<Value> {
    let user_id = require_user(body.user_id)?;
    let tab_id = body
        .tab_id
        .as_deref()
        .ok_or_else(|| Error::BadRequest("tabId required".into()))?;
    let (_session, tab) = find_tab(&state, &user_id, tab_id)?;
    let count = state.pool.import_cookies(&tab, &body.cookies).await?;
    Ok(Json(json!({ "ok": true, "tabId": tab_id, "count": count })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExportCookiesLegacyBody {
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    tab_id: Option<String>,
}

async fn export_cookies_legacy(
    State(state): State<AppState>,
    Json(body): Json<ExportCookiesLegacyBody>,
) -> ApiResult<Value> {
    let user_id = require_user(body.user_id)?;
    let tab_id = body
        .tab_id
        .as_deref()
        .ok_or_else(|| Error::BadRequest("tabId required".into()))?;
    let (_session, tab) = find_tab(&state, &user_id, tab_id)?;
    let cookies = state.pool.cookies(&tab).await?;
    Ok(Json(json!(cookies)))
}

/// Default path helpers used by the CLI's active-tab logic.
pub fn active_tab_path(user: &str) -> std::path::PathBuf {
    paths::active_tab_file(user)
}
