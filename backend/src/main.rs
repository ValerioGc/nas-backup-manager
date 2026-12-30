mod files;
mod launcher;
mod rules;
mod runs;

use aes_gcm::Aes256Gcm;
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::{get, post, put},
    Json, Router,
};
use nas_app_core::prepare_socket;
use serde_json::json;
use sqlx::{
    migrate::Migrator,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions},
};
use std::{
    env,
    ffi::OsString,
    fmt,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::net::UnixListener;

static MIGRATOR: Migrator = sqlx::migrate!("./migrations");

#[derive(Clone)]
struct AppState {
    ui_dir: PathBuf,
    database: SqlitePool,
    secret_cipher: Arc<Aes256Gcm>,
    runner: Arc<runs::runner::Runner>,
}

#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    fn bad_request(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: message.into(),
        }
    }

    fn not_found(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            message: message.into(),
        }
    }

    fn conflict(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            message: message.into(),
        }
    }

    fn internal(error: impl fmt::Display) -> Self {
        eprintln!("backup rules database error ({error})");
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: "Unable to access backup rules".to_owned(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "error": self.message }))).into_response()
    }
}

async fn volumes(State(state): State<AppState>) -> Json<Vec<files::storage::VolumeName>> {
    Json(
        state
            .runner
            .storage()
            .map(|storage| storage.names())
            .unwrap_or_default(),
    )
}

/// Whether rules can encrypt their copies, the engine being installed, running and active.
async fn encryption(State(state): State<AppState>) -> Json<serde_json::Value> {
    let ready = state.runner.launcher().cipher_ready().await.is_ok();
    Json(json!({ "ready": ready }))
}

/// The cloud disks a rule can use, and why there are none when the launcher does not list them.
async fn cloud_disks(State(state): State<AppState>) -> Json<serde_json::Value> {
    match state.runner.launcher().cloud_disks().await {
        Ok(disks) => Json(json!({ "disks": disks })),
        Err(refusal) => Json(json!({ "disks": [], "error": refusal.reason() })),
    }
}

async fn health() -> impl IntoResponse {
    Json(json!({"status":"ok","version":env!("CARGO_PKG_VERSION")}))
}

type Failure = Box<dyn std::error::Error + Send + Sync>;

/// Uses `NAS_DB_PATH` when set, otherwise the first state directory of the systemd unit.
fn database_path(
    configured: Option<OsString>,
    state_directory: Option<OsString>,
) -> Result<PathBuf, String> {
    if let Some(path) = configured.filter(|value| !value.is_empty()) {
        return Ok(PathBuf::from(path));
    }
    if let Some(directory) = state_directory
        .and_then(|value| value.into_string().ok())
        .and_then(|value| value.split(':').next().map(str::to_owned))
        .filter(|value| !value.is_empty())
    {
        return Ok(PathBuf::from(directory).join("backup-manager.sqlite3"));
    }
    if cfg!(debug_assertions) {
        return Ok(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data/backup-manager.sqlite3"));
    }
    Err("Set NAS_DB_PATH or run under systemd with STATE_DIRECTORY.".to_owned())
}

async fn open_database(path: &Path) -> Result<(SqlitePool, Arc<Aes256Gcm>), Failure> {
    if let Some(directory) = path
        .parent()
        .filter(|directory| !directory.as_os_str().is_empty())
    {
        tokio::fs::create_dir_all(directory).await?;
    }
    let cipher = Arc::new(rules::secrets::secret_cipher(path)?);
    let options = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .foreign_keys(true)
        .journal_mode(SqliteJournalMode::Wal)
        .busy_timeout(Duration::from_secs(5));
    let pool = SqlitePoolOptions::new()
        .max_connections(5)
        .connect_with(options)
        .await?;
    MIGRATOR.run(&pool).await?;
    Ok((pool, cipher))
}

/// `NAS_UI_DIR`, then the packaged `dist` beside the binary, then the repository build.
fn ui_dir_for(
    configured: Option<PathBuf>,
    executable: Result<PathBuf, String>,
) -> Result<PathBuf, String> {
    if let Some(path) = configured {
        return Ok(path);
    }
    let executable = executable?;
    let binary_dir = executable.parent().ok_or("Invalid executable path")?;
    let packaged = binary_dir
        .parent()
        .ok_or("Invalid executable path")?
        .join("dist");
    if packaged.join("index.html").is_file() {
        Ok(packaged)
    } else {
        Ok(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../dist/axum"))
    }
}

async fn static_file(State(state): State<AppState>, uri: Uri, headers: HeaderMap) -> Response {
    nas_app_core::serve_static(&state.ui_dir, uri.path(), &headers).await
}

/// Reads the socket path from `--listen`, falling back to the one set by the launcher.
fn socket_path(args: Vec<OsString>, configured: Option<OsString>) -> Result<PathBuf, String> {
    let mut listen = configured;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if arg == "--listen" {
            listen = Some(args.next().ok_or("--listen requires a socket path")?);
        } else {
            return Err(format!("Unrecognized argument: {}", arg.to_string_lossy()));
        }
    }
    let path = PathBuf::from(listen.ok_or("Provide --listen or NAS_APP_SOCKET")?);
    if path.as_os_str().is_empty() {
        return Err("Empty socket path".into());
    }
    Ok(path)
}

async fn run(
    args: Vec<OsString>,
    configured_socket: Option<OsString>,
    configured_ui: Option<PathBuf>,
    database: PathBuf,
    shutdown_signal: impl std::future::Future<Output = ()> + Send + 'static,
) -> Result<(), Failure> {
    let path = socket_path(args, configured_socket)?;
    let ui_dir = ui_dir_for(
        configured_ui,
        env::current_exe().map_err(|error| error.to_string()),
    )?;
    if !ui_dir.join("index.html").is_file() {
        return Err(format!("Frontend not found: {}", ui_dir.display()).into());
    }
    let work = database
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let (database, secret_cipher) = open_database(&database).await?;
    let runner = Arc::new(runs::runner::Runner::new(
        database.clone(),
        Arc::clone(&secret_cipher),
        launcher::client::Launcher::from_env(),
        runs::runner::Disks::Granted,
        work,
    ));
    let state = AppState {
        ui_dir,
        database,
        secret_cipher,
        runner: Arc::clone(&runner),
    };

    prepare_socket(&path).await?;
    let listener = UnixListener::bind(&path)?;
    let app = router(state);
    println!("nas-backup-manager listening on {}", path.display());
    let scheduler = tokio::spawn(runs::scheduler::run(Arc::clone(&runner)));
    let watcher = tokio::spawn(runs::watcher::run(Arc::clone(&runner)));
    tokio::spawn({
        let runner = Arc::clone(&runner);
        async move { runner.declare_background().await }
    });
    let result = axum::serve(nas_app_core::LauncherOnly::new(listener), app)
        .with_graceful_shutdown(shutdown_signal)
        .await;
    scheduler.abort();
    watcher.abort();
    runner.shutdown().await;
    runner.database().close().await;
    if let Err(error) = tokio::fs::remove_file(&path).await {
        eprintln!("unable to remove the socket ({error})");
    }
    result?;
    Ok(())
}

fn router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route(
            "/api/rules",
            get(rules::list_rules).post(rules::create_rule),
        )
        .route("/api/rules/import", post(rules::transfer::add_rules))
        .route("/api/rules/check", post(rules::check_rules))
        .route(
            "/api/rules/{id}",
            put(rules::update_rule)
                .delete(rules::delete_rule)
                .patch(rules::switch_rule),
        )
        .route(
            "/api/rules/{id}/encryption/password",
            post(rules::change_key_password),
        )
        .route("/api/rules/{id}/run", post(rules::run_rule))
        .route("/api/rules/{id}/stop", post(rules::stop_rule))
        .route("/api/volumes", get(volumes))
        .route("/api/encryption", get(encryption))
        .route("/api/cloud", get(cloud_disks))
        .route(
            "/internal/config",
            get(rules::transfer::export_rules).post(rules::transfer::import_rules),
        )
        .fallback(get(static_file))
        .with_state(state)
}

#[tokio::main]
async fn main() -> Result<(), Failure> {
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    run(
        env::args_os().skip(1).collect(),
        env::var_os("NAS_APP_SOCKET"),
        env::var_os("NAS_UI_DIR").map(PathBuf::from),
        database_path(env::var_os("NAS_DB_PATH"), env::var_os("STATE_DIRECTORY"))?,
        async move {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {},
                _ = terminate.recv() => {},
            }
        },
    )
    .await
}

#[cfg(test)]
#[path = "../tests/unit/main.rs"]
mod tests;

#[cfg(test)]
#[path = "../tests/unit/support.rs"]
mod test_support;
