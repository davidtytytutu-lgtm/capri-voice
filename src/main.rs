use axum::{
    body::Body,
    extract::{Request, State},
    http::{header, HeaderValue, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    env,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tower_http::{cors::{Any, CorsLayer}, trace::TraceLayer};

const FISH_API_URL: &str = "https://api.fish.audio/v1/tts";
const FISH_MODEL: &str = "s2.1-pro-free";
const SAMPLE_RATE: u32 = 24_000;
const FISH_TIMEOUT: Duration = Duration::from_secs(18);

#[derive(Clone)]
struct AppState {
    http: reqwest::Client,
    fish_api_key: String,
    capri_token: String,
    reference_id: Option<String>,
    max_text_length: usize,
    speaks_per_minute: usize,
    rate_limits: Arc<Mutex<HashMap<String, RateEntry>>>,
}

struct RateEntry {
    started: Instant,
    count: usize,
}

#[derive(Deserialize)]
struct TtsRequest {
    text: String,
    reference_id: Option<String>,
    format: Option<String>,
    sample_rate: Option<u32>,
}

#[derive(Deserialize)]
struct LegacyRequest {
    text: String,
    reference_id: Option<String>,
}

#[derive(serde::Serialize)]
struct ErrorBody {
    error: String,
}

fn error(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(ErrorBody { error: message.into() })).into_response()
}

fn env_usize(name: &str, default: usize) -> usize {
    env::var(name)
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(default)
}

async fn root() -> &'static str {
    "CAPRI VOICE SERVER - online"
}

async fn health() -> Json<Value> {
    Json(json!({
        "status": "online",
        "service": "capri-voice-server",
        "provider": "fish-audio",
        "model": FISH_MODEL,
        "capri_compatible": true,
        "endpoint": "/v1/tts",
        "format": "wav",
        "sample_rate": SAMPLE_RATE
    }))
}

// Capri's Fish voice provider sends Authorization: Bearer <key>.
// The previous x-capri-token header remains accepted for legacy endpoints.
async fn authenticate(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    let headers = request.headers();
