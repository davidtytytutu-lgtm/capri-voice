        return error(StatusCode::BAD_REQUEST, "Capri doit demander le format wav.");
    }
    let sample_rate = input.sample_rate.unwrap_or(SAMPLE_RATE);
    if sample_rate != SAMPLE_RATE {
        return error(StatusCode::BAD_REQUEST, "Le serveur prend en charge 24000 Hz.");
    }

    if let Some(model) = headers.get("model").and_then(|v| v.to_str().ok()) {
        if model != FISH_MODEL {
            return error(StatusCode::BAD_REQUEST, "Modèle non pris en charge. Utilise s2.1-pro-free.");
        }
    }

    let key = client_key(&headers);
    if !check_rate_limit(&state, &key) {
        return error(StatusCode::TOO_MANY_REQUESTS, "Trop de demandes. Réessaie dans une minute.");
    }

    let reference = input.reference_id.or_else(|| state.reference_id.clone());
    match request_fish(&state, text, reference, "wav", Some(SAMPLE_RATE)).await {
        Ok(response) => response,
        Err(response) => response,
    }
}

// Backward compatibility: old clients can continue using /speak for MP3.
async fn legacy_speak(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Json(input): Json<LegacyRequest>,
) -> Response {
    let text = input.text.trim();
    if text.is_empty() {
        return error(StatusCode::BAD_REQUEST, "Le champ text est obligatoire.");
    }
    if text.chars().count() > state.max_text_length {
        return error(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("Texte trop long. Maximum : {} caractères.", state.max_text_length),
        );
    }

    let key = client_key(&headers);
    if !check_rate_limit(&state, &key) {
        return error(StatusCode::TOO_MANY_REQUESTS, "Trop de demandes. Réessaie dans une minute.");
    }

    let reference = input.reference_id.or_else(|| state.reference_id.clone());
    match request_fish(&state, text, reference, "mp3", None).await {
        Ok(response) => response,
        Err(response) => response,
    }
}

#[tokio::main]
async fn main() {
    let fish_api_key = env::var("FISH_API_KEY")
        .expect("La variable FISH_API_KEY est obligatoire.");
    let capri_token = env::var("CAPRI_SERVER_TOKEN")
        .expect("La variable CAPRI_SERVER_TOKEN est obligatoire.");

    let state = AppState {
        http: reqwest::Client::builder()
            .user_agent("capri-voice-server/1.1")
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

    let protected = Router::new()
        .route("/voices", get(voices))
        .route("/speak", post(legacy_speak))
        .route("/v1/tts", post(capri_tts))
        .route_layer(middleware::from_fn_with_state(state.clone(), authenticate));

    let app = Router::new()
        .route("/", get(root))
        .route("/health", get(health))
        .merge(protected)
        .with_state(state)
        .layer(cors)
        .layer(TraceLayer::new_for_http());

    let port = env::var("PORT")
        .ok()
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(3000);
    let address = std::net::SocketAddr::from(([0, 0, 0, 0], port));
    let listener = tokio::net::TcpListener::bind(address)
        .await
        .expect("Impossible d'ouvrir le port du serveur.");

    println!("CAPRI VOICE SERVER listening on {address}");
    axum::serve(listener, app)
        .await
        .expect("Erreur du serveur HTTP.");
}
