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
