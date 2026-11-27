use axum::{
    body::Body,
    extract::{ConnectInfo, Request, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    env,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tower_http::{
    cors::{Any, CorsLayer},
    trace::TraceLayer,
};

const FISH_API_URL: &str = "https://api.fish.audio/v1/tts";
const FISH_MODEL: &str = "s2.1-pro-free";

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
struct SpeakRequest {
    text: String,
    reference_id: Option<String>,
}

#[derive(Serialize)]
struct ErrorResponse {
    error: String,
}

fn error(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(ErrorResponse { error: message.into() })).into_response()
}

fn env_usize(name: &str, default: usize) -> usize {
    env::var(name)
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(default)
}

async fn health() -> Json<Value> {
    Json(json!({
        "status": "online",
        "service": "capri-voice-server",
        "tts_provider": "fish-audio",
        "model": FISH_MODEL
    }))
}

async fn root() -> &'static str {
    "CAPRI VOICE SERVER - Rust / online"
}

async fn authenticate(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    let supplied = request
        .headers()
        .get("x-capri-token")
        .and_then(|v| v.to_str().ok());

    if supplied != Some(state.capri_token.as_str()) {
        return error(StatusCode::UNAUTHORIZED, "Authentification Capri invalide.");
    }

    next.run(request).await
}

async fn voices(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "provider": "fish-audio",
        "configured_reference_id": state.reference_id,
        "model": FISH_MODEL,
        "note": "Un reference_id peut être envoyé dans la requête /speak pour choisir une voix."
    }))
}

fn check_rate_limit(state: &AppState, key: &str) -> bool {
    let now = Instant::now();
    let mut limits = match state.rate_limits.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };

    let entry = limits.entry(key.to_owned()).or_insert(RateEntry {
        started: now,
        count: 0,
    });

    if now.duration_since(entry.started) >= Duration::from_secs(60) {
        entry.started = now;
        entry.count = 0;
    }

    if entry.count >= state.speaks_per_minute {
        return false;
    }

    entry.count += 1;

    // Nettoyage occasionnel pour éviter que la table grossisse sans limite.
    if limits.len() > 2_000 {
        limits.retain(|_, value| now.duration_since(value.started) < Duration::from_secs(300));
    }

    true
}

async fn speak(
    State(state): State<AppState>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(input): Json<SpeakRequest>,
) -> Response {
    let text = input.text.trim();

    if text.is_empty() {
        return error(StatusCode::BAD_REQUEST, "Le champ 'text' est obligatoire.");
    }
    if text.chars().count() > state.max_text_length {
        return error(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("Texte trop long. Maximum : {} caractères.", state.max_text_length),
        );
    }

    let client_ip = headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| {
            // ConnectInfo est utilisé si aucun proxy header n'est présent.
            // Le proxy Render fournit normalement x-forwarded-for.
            Box::leak(addr.ip().to_string().into_boxed_str())
        })
        .to_owned();

    if !check_rate_limit(&state, &client_ip) {
        return error(
            StatusCode::TOO_MANY_REQUESTS,
            "Trop de demandes. Réessaie dans une minute.",
        );
    }

    let reference_id = input.reference_id.or_else(|| state.reference_id.clone());
    let mut payload = json!({
        "text": text,
        "format": "mp3"
    });

    if let Some(reference) = reference_id {
        if let Some(object) = payload.as_object_mut() {
            object.insert("reference_id".to_string(), Value::String(reference));
        }
    }

    let fish_response = match state
        .http
        .post(FISH_API_URL)
        .bearer_auth(&state.fish_api_key)
        .header("Content-Type", "application/json")
        .header("model", FISH_MODEL)
        .json(&payload)
        .timeout(Duration::from_secs(90))
        .send()
        .await
    {
        Ok(response) => response,
        Err(err) => {
            eprintln!("Fish Audio request failed: {err}");
            return error(
                StatusCode::BAD_GATEWAY,
                "Impossible de joindre Fish Audio.",
            );
        }
    };

    let provider_status = fish_response.status();
    if !provider_status.is_success() {
        let details = fish_response.text().await.unwrap_or_default();
        eprintln!(
            "Fish Audio error {}: {}",
            provider_status,
            details.chars().take(1200).collect::<String>()
        );

        let (status, message) = match provider_status.as_u16() {
            402 => (
                StatusCode::PAYMENT_REQUIRED,
                "Fish Audio refuse le modèle gratuit ou demande un crédit.",
            ),
            429 => (
                StatusCode::TOO_MANY_REQUESTS,
                "Limite Fish Audio atteinte. Réessaie plus tard.",
            ),
            _ => (
                StatusCode::BAD_GATEWAY,
                "Erreur du fournisseur vocal.",
            ),
        };
        return error(status, message);
    }

    let content_type = fish_response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("audio/mpeg")
        .to_owned();

    let audio = match fish_response.bytes().await {
        Ok(bytes) if !bytes.is_empty() => bytes,
        Ok(_) => return error(StatusCode::BAD_GATEWAY, "Fish Audio a renvoyé un audio vide."),
        Err(err) => {
            eprintln!("Unable to read Fish Audio response: {err}");
            return error(StatusCode::BAD_GATEWAY, "Impossible de lire la réponse audio.");
        }
    };

    let mut response = Response::new(Body::from(audio));
    *response.status_mut() = StatusCode::OK;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(&content_type)
            .unwrap_or_else(|_| HeaderValue::from_static("audio/mpeg")),
    );
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store"),
    );
    response.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("inline; filename=\"capri.mp3\""),
    );
    response
}

#[tokio::main]
async fn main() {
    let fish_api_key = env::var("FISH_API_KEY")
        .expect("La variable FISH_API_KEY est obligatoire.");
    let capri_token = env::var("CAPRI_SERVER_TOKEN")
        .expect("La variable CAPRI_SERVER_TOKEN est obligatoire.");

    let state = AppState {
        http: reqwest::Client::builder()
            .user_agent("capri-voice-server/1.0")
            .build()
            .expect("Impossible de créer le client HTTP."),
        fish_api_key,
        capri_token,
        reference_id: env::var("FISH_REFERENCE_ID").ok().filter(|v| !v.is_empty()),
        max_text_length: env_usize("MAX_TEXT_LENGTH", 5000),
        speaks_per_minute: env_usize("SPEAKS_PER_MINUTE", 10),
        rate_limits: Arc::new(Mutex::new(HashMap::new())),
    };

    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any);

    let protected_routes = Router::new()
        .route("/voices", get(voices))
        .route("/speak", post(speak))
        .route_layer(middleware::from_fn_with_state(state.clone(), authenticate));

    let app = Router::new()
        .route("/", get(root))
        .route("/health", get(health))
        .merge(protected_routes)
        .with_state(state)
        .layer(cors)
        .layer(TraceLayer::new_for_http());

    let port = env::var("PORT")
        .ok()
        .and_then(|v| v.parse::<u16>().ok())
        .unwrap_or(3000);
    let address = SocketAddr::from(([0, 0, 0, 0], port));

    let listener = tokio::net::TcpListener::bind(address)
        .await
        .expect("Impossible d'ouvrir le port du serveur.");

    println!("CAPRI VOICE SERVER listening on {address}");

    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    .expect("Erreur du serveur HTTP.");
}
