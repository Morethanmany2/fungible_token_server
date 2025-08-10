// src/main.rs
use axum::{
    extract::{Path, State},
    http::StatusCode,
    routing::{get, post},
    Json, Router,
};
use axum::routing::get_service;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::HashMap,
    fs,
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tower_http::{cors::CorsLayer, services::ServeDir};
use uuid::Uuid;

use tokio::net::TcpListener;

#[derive(Serialize, Deserialize, Debug)]
struct PersistentData {
    token_name: String,
    token_symbol: String,
    total_supply: u64,
    creator: Option<String>,
    balances: HashMap<String, u64>,
}

impl Default for PersistentData {
    fn default() -> Self {
        Self {
            token_name: "MyToken".to_string(),
            token_symbol: "MTK".to_string(),
            total_supply: 0,
            creator: None,
            balances: HashMap::new(),
        }
    }
}

#[derive(Clone)]
struct AppState {
    data: Arc<Mutex<PersistentData>>,
    file_path: PathBuf,
}

impl AppState {
    fn load(path: &PathBuf) -> PersistentData {
        match fs::read_to_string(path) {
            Ok(s) => serde_json::from_str(&s).unwrap_or_default(),
            Err(_) => PersistentData::default(),
        }
    }

    fn save(&self) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let guard = self.data.lock().unwrap_or_else(|e| e.into_inner());
        let serialized = serde_json::to_string_pretty(&*guard)?;
        let tmp = self.file_path.with_extension("tmp");
        fs::write(&tmp, serialized)?;
        fs::rename(tmp, &self.file_path)?;
        Ok(())
    }
}

#[derive(Deserialize)]
struct InitRequest {
    token_name: String,
    token_symbol: String,
    creator_id: Option<String>, // optional: if provided, we use it as creator
    initial_supply: u64,
}

#[derive(Deserialize)]
struct CreateAccountResponse {} // not used

#[derive(Deserialize)]
struct MintRequest {
    creator_id: String,
    recipient: String,
    amount: u64,
}

#[derive(Deserialize)]
struct TransferRequest {
    from: String,
    to: String,
    amount: u64,
}

#[tokio::main]

async fn main() {
    let file_path = PathBuf::from("data.json");
    let loaded = AppState::load(&file_path);

    let state = AppState {
        data: Arc::new(Mutex::new(loaded)),
        file_path,
    };

    // static files (./static) served at root
    let serve_dir = get_service(ServeDir::new("./static"));

    let app = Router::new()
        .route("/init", post(init))
        .route("/create_account", post(create_account))
        .route("/meta", get(meta))
        .route("/total_supply", get(total_supply))
        .route("/mint", post(mint))
        .route("/transfer", post(transfer))
        .route("/balance/{account}", get(balance))
        .fallback_service(serve_dir) // <-- use fallback_service here
        .layer(CorsLayer::permissive())
        .with_state(state.clone());

    let addr = SocketAddr::from(([127, 0, 0, 1], 3000));
    println!("🚀 Server running on http://{}", addr);

    let listener = TcpListener::bind(addr).await.unwrap();

    // Graceful shutdown: save on ctrl+c
    let save_state = state.clone();
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            tokio::signal::ctrl_c()
                .await
                .expect("failed to install CTRL+C handler");
            println!("Signal received — saving data...");
            if let Err(e) = save_state.save() {
                eprintln!("Failed to save data on shutdown: {}", e);
            } else {
                println!("Data saved.");
            }
        })
        .await
        .unwrap();
}

// ---------- Handlers ----------

async fn init(
    State(state): State<AppState>,
    Json(req): Json<InitRequest>,
) -> (StatusCode, Json<serde_json::Value>) {
    let mut guard = state.data.lock().unwrap_or_else(|e| e.into_inner());
    if guard.creator.is_some() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Already initialized" })),
        );
    }

    let creator_id = req.creator_id.unwrap_or_else(|| Uuid::new_v4().to_string());
    guard.token_name = req.token_name;
    guard.token_symbol = req.token_symbol;
    guard.total_supply = req.initial_supply;
    guard.creator = Some(creator_id.clone());
    guard.balances.insert(creator_id.clone(), req.initial_supply);
    drop(guard);

    if let Err(e) = state.save() {
        eprintln!("Failed to save after init: {}", e);
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("Failed to save: {}", e) })),
        );
    }

    (
        StatusCode::OK,
        Json(json!({
            "creator": creator_id,
            "total_supply": req.initial_supply
        })),
    )
}

async fn create_account(State(state): State<AppState>) -> (StatusCode, Json<serde_json::Value>) {
    let account_id = Uuid::new_v4().to_string();
    {
        let mut guard = state.data.lock().unwrap_or_else(|e| e.into_inner());
        guard.balances.entry(account_id.clone()).or_insert(1000);
    }

    if let Err(e) = state.save() {
        eprintln!("Failed to save after create_account: {}", e);
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("Failed to save: {}", e) })),
        );
    }

    (StatusCode::OK, Json(json!({ "account_id": account_id })))
}

async fn meta(State(state): State<AppState>) -> (StatusCode, Json<serde_json::Value>) {
    let guard = state.data.lock().unwrap_or_else(|e| e.into_inner());
    let token_name = guard.token_name.clone();
    let token_symbol = guard.token_symbol.clone();
    let total_supply = guard.total_supply;
    let creator = guard.creator.clone();
    drop(guard);

    (
        StatusCode::OK,
        Json(json!({
            "token_name": token_name,
            "token_symbol": token_symbol,
            "total_supply": total_supply,
            "creator": creator
        })),
    )
}

async fn total_supply(State(state): State<AppState>) -> (StatusCode, Json<serde_json::Value>) {
    let guard = state.data.lock().unwrap_or_else(|e| e.into_inner());
    let total = guard.total_supply;
    (StatusCode::OK, Json(json!({ "total_supply": total })))
}

async fn mint(
    State(state): State<AppState>,
    Json(req): Json<MintRequest>,
) -> (StatusCode, Json<serde_json::Value>) {
    let mut guard = state.data.lock().unwrap_or_else(|e| e.into_inner());
    match &guard.creator {
        Some(c) if c == &req.creator_id => {
            let entry = guard.balances.entry(req.recipient.clone()).or_insert(0);
            *entry += req.amount;
            guard.total_supply = guard.total_supply.saturating_add(req.amount);
        }
        _ => {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({ "error": "Only the creator may mint tokens" })),
            )
        }
    }
    drop(guard);

    if let Err(e) = state.save() {
        eprintln!("Failed to save after mint: {}", e);
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("Failed to save: {}", e) })),
        );
    }

    (StatusCode::OK, Json(json!({ "ok": true })))
}

async fn transfer(
    State(state): State<AppState>,
    Json(req): Json<TransferRequest>,
) -> (StatusCode, Json<serde_json::Value>) {
    let mut guard = state.data.lock().unwrap_or_else(|e| e.into_inner());

    let from_bal = guard.balances.get_mut(&req.from);
    if let Some(fb) = from_bal {
        if *fb >= req.amount {
            *fb -= req.amount;
            *guard.balances.entry(req.to.clone()).or_insert(0) += req.amount;
        } else {
            return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Insufficient balance" })));
        }
    } else {
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Sender not found" })));
    }

    drop(guard);
    if let Err(e) = state.save() {
        eprintln!("Failed to save after transfer: {}", e);
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("Failed to save: {}", e) })),
        );
    }

    (StatusCode::OK, Json(json!({ "ok": true })))
}

async fn balance(
    Path(account): Path<String>,
    State(state): State<AppState>,
) -> (StatusCode, Json<serde_json::Value>) {
    let guard = state.data.lock().unwrap_or_else(|e| e.into_inner());
    let bal = guard.balances.get(&account).cloned().unwrap_or(0);
    (StatusCode::OK, Json(json!({ "account": account, "balance": bal })))
}