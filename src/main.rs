use axum::{
    body::Body,
    extract::{Request, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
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
use tokio::net::TcpListener;
use tower_http::cors::{Any, CorsLayer};

const DEFAULT_MODEL: &str = "s2.1-pro-free";
const DEFAULT_REFERENCE_ID: &str = "67777936f5f843788ac654cd1f6dbf33";
const FISH_TTS_URL: &str = "https://api.fish.audio/v1/tts";

#[derive(Clone)]
struct AppState {
    http: reqwest::Client,
    fish_api_key: String,
    capri_token: String,
    reference_id: String,
    max_text_length: usize,
    speaks_per_minute: usize,
    rate_state: Arc<Mutex<HashMap<String, Vec<Instant>>>>,
}

#[derive(Deserialize)]
struct TtsRequest {
    text: String,
    reference_id: Option<String>,
    format: Option<String>,
    sample_rate: Option<u32>,
}

fn env_usize(name: &str, default: usize) -> usize {
    env::var(name)
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(default)
}

fn json_error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"error": message}))).into_response()
}

fn bearer_token(headers: &HeaderMap) -> Option<String> {
    if let Some(value) = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) {
        if let Some(token) = value.strip_prefix("Bearer ") {
            return Some(token.trim().to_string());
        }
    }
    headers
        .get("x-capri-token")
        .and_then(|v| v.to_str().ok())
        .map(|v| v.to_string())
}

async fn authenticate(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    if state.capri_token.is_empty() {
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, "CAPRI_SERVER_TOKEN is not configured");
    }

    let supplied = bearer_token(request.headers());
    let valid = supplied
        .as_deref()
        .map(|token| token == state.capri_token)
        .unwrap_or(false);

    if !valid {
        return json_error(StatusCode::UNAUTHORIZED, "Invalid or missing Capri token");
    }

    next.run(request).await
}

fn check_rate_limit(state: &AppState) -> bool {
    let now = Instant::now();
    let mut guard = match state.rate_state.lock() {
        Ok(value) => value,
        Err(_) => return false,
    };
    let history = guard.entry("global".to_string()).or_default();
    history.retain(|instant| now.duration_since(*instant) < Duration::from_secs(60));
    if history.len() >= state.speaks_per_minute {
        return false;
    }
    history.push(now);
    true
}

async fn health(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "status": "online",
        "service": "capri-voice",
        "capri_compatible": true,
        "model": DEFAULT_MODEL,
        "format": "wav",
        "sample_rate": 24000,
        "fish_api_key_configured": !state.fish_api_key.is_empty(),
        "capri_token_configured": !state.capri_token.is_empty()
    }))
}

async fn root() -> Json<Value> {
    Json(json!({
        "name": "Capri Voice Server",
        "status": "online",
        "endpoints": ["/health", "/v1/tts", "/voices", "/speak"]
    }))
}

async fn voices(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "voices": [{
            "id": state.reference_id,
            "name": "Capri voice",
            "provider": "Fish Audio"
        }]
    }))
}

async fn tts(
    State(state): State<AppState>,
    Json(payload): Json<TtsRequest>,
) -> Response {
    let text = payload.text.trim();
    if text.is_empty() {
        return json_error(StatusCode::BAD_REQUEST, "Text cannot be empty");
    }
    if text.len() > state.max_text_length {
        return json_error(StatusCode::PAYLOAD_TOO_LARGE, "Text is too long");
    }
    if !check_rate_limit(&state) {
        return json_error(StatusCode::TOO_MANY_REQUESTS, "Too many requests. Please wait a minute.");
    }
    if state.fish_api_key.is_empty() {
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, "FISH_API_KEY is not configured");
    }

    let requested_format = payload.format.as_deref().unwrap_or("wav");
    if requested_format != "wav" {
        return json_error(StatusCode::BAD_REQUEST, "Only WAV output is supported by this Capri endpoint");
    }
    let sample_rate = payload.sample_rate.unwrap_or(24000);
    let reference_id = payload
        .reference_id
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| state.reference_id.clone());

    let request_body = json!({
        "text": text,
        "reference_id": reference_id,
        "format": "wav",
        "sample_rate": sample_rate
    });

    let upstream = state
        .http
        .post(FISH_TTS_URL)
        .header(header::AUTHORIZATION, format!("Bearer {}", state.fish_api_key))
        .header("model", DEFAULT_MODEL)
        .header(header::CONTENT_TYPE, "application/json")
        .json(&request_body)
        .timeout(Duration::from_secs(18))
        .send()
        .await;

    let upstream = match upstream {
        Ok(response) => response,
        Err(error) => {
            eprintln!("Fish Audio request failed: {error}");
            return json_error(StatusCode::BAD_GATEWAY, "Could not reach Fish Audio");
        }
    };

    let status = upstream.status();
    if !status.is_success() {
        let code = status.as_u16();
        let details = upstream.text().await.unwrap_or_default();
        eprintln!("Fish Audio returned HTTP {code}: {details}");
        let message = if code == 402 {
            "Fish Audio rejected the request (HTTP 402). Check that the model is s2.1-pro-free and that your account's free quota is available."
        } else if code == 401 || code == 403 {
            "Fish Audio API key is invalid or does not have permission"
        } else if code == 429 {
            "Fish Audio rate limit reached"
        } else {
            "Fish Audio returned an upstream error"
        };
        return json_error(StatusCode::BAD_GATEWAY, message);
    }

    let audio = match upstream.bytes().await {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("Could not read Fish Audio response: {error}");
            return json_error(StatusCode::BAD_GATEWAY, "Could not read audio from Fish Audio");
        }
    };

    if audio.len() < 12 || &audio[0..4] != b"RIFF" || &audio[8..12] != b"WAVE" {
        eprintln!("Fish Audio response was not a valid RIFF/WAVE file ({} bytes)", audio.len());
        return json_error(StatusCode::BAD_GATEWAY, "Fish Audio did not return WAV audio");
    }

    let mut response = Response::new(Body::from(audio));
    *response.status_mut() = StatusCode::OK;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("audio/wav"),
    );
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store"),
    );
    response
}

// Compatibility endpoint for older clients that send {"text":"..."} to /speak.
async fn speak(
    State(state): State<AppState>,
    Json(payload): Json<TtsRequest>,
) -> Response {
    tts(State(state), Json(payload)).await
}

#[tokio::main]
async fn main() {
    let fish_api_key = env::var("FISH_API_KEY").unwrap_or_default();
    let capri_token = env::var("CAPRI_SERVER_TOKEN").unwrap_or_default();
    let reference_id = env::var("FISH_REFERENCE_ID")
        .unwrap_or_else(|_| DEFAULT_REFERENCE_ID.to_string());
    let max_text_length = env_usize("MAX_TEXT_LENGTH", 5000);
    let speaks_per_minute = env_usize("SPEAKS_PER_MINUTE", 10);
    let port = env::var("PORT").unwrap_or_else(|_| "10000".to_string());

    let http = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(18))
        .build()
        .expect("Failed to create HTTP client");

    let state = AppState {
        http,
        fish_api_key,
        capri_token,
        reference_id,
        max_text_length,
        speaks_per_minute,
        rate_state: Arc::new(Mutex::new(HashMap::new())),
    };

    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any);

    let protected = Router::new()
        .route("/v1/tts", post(tts))
        .route("/speak", post(speak))
        .route("/voices", get(voices))
        .route_layer(middleware::from_fn_with_state(state.clone(), authenticate));

    let app = Router::new()
        .route("/", get(root))
        .route("/health", get(health))
        .merge(protected)
        .layer(cors)
        .with_state(state);

    let address = format!("0.0.0.0:{port}");
    let listener = TcpListener::bind(&address)
        .await
        .expect("Failed to bind server port");
    println!("Capri Voice Server listening on {address}");
    if let Err(error) = axum::serve(listener, app).await {
        eprintln!("Server error: {error}");
    }
}
