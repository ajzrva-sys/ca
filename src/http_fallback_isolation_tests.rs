use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn read_http_request(stream: &mut tokio::net::TcpStream) -> Vec<u8> {
    let mut request = Vec::new();
    let mut buffer = [0_u8; 4096];
    let mut required = None;
    loop {
        let read = stream.read(&mut buffer).await.unwrap();
        if read == 0 {
            break;
        }
        request.extend_from_slice(&buffer[..read]);
        if required.is_none() {
            if let Some(header_end) = request.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&request[..header_end]);
                let content_length = headers
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                required = Some(header_end + 4 + content_length);
            }
        }
        if required.is_some_and(|required| request.len() >= required) {
            break;
        }
    }
    request
}

fn short_timeout() -> config::ProviderTimeoutConfig {
    config::ProviderTimeoutConfig {
        connect_timeout_secs: Some(1),
        headers_timeout_secs: Some(1),
        first_event_timeout_secs: Some(1),
        max_attempts: Some(1),
        ..Default::default()
    }
}

fn provider_config(base_url: String, model: &str) -> config::ProviderConfig {
    config::ProviderConfig {
        google: None,
        tool_schema_policy: Default::default(),
        base_url,
        api_key: String::new(),
        protocol: agent::ProviderProtocol::default(),
        prompt_cache_mode: crate::config::PromptCacheMode::Implicit,
        models: vec![model.into()],
        timeout: short_timeout(),
    }
}

#[tokio::test]
async fn http_fallback_401_ignores_a_foreign_429_cooldown_on_a_reused_loopback_port() {
    let held = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = held.local_addr().unwrap();
    let reused_url = format!("http://{addr}/v1");
    let foreign = provider_config(reused_url.clone(), "one");
    provider_cooldown::record_http(
        provider_cooldown::RouteKey::configured("primary", "one", &foreign)
            .await
            .unwrap(),
        429,
        &reqwest::header::HeaderMap::new(),
    )
    .expect("429 records a process-global cooldown");
    drop(held);

    let primary = tokio::net::TcpListener::bind(addr).await.unwrap();
    let primary_server = tokio::spawn(async move {
        let (mut stream, _) = primary.accept().await.unwrap();
        let request = read_http_request(&mut stream).await;
        stream
            .write_all(
                b"HTTP/1.1 401 Unauthorized\r\nContent-Type: text/event-stream\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await
            .unwrap();
        request
    });

    let fallback = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fallback_url = format!("http://{}/v1", fallback.local_addr().unwrap());
    let case_id = uuid::Uuid::new_v4();
    let primary_provider = format!("iso-primary-{case_id}");
    let fallback_provider = format!("iso-backup-{case_id}");
    let primary_model = format!("iso-one-{case_id}");
    let fallback_model = format!("iso-two-{case_id}");

    let mut config = CaConfig::default();
    config.providers = std::collections::HashMap::from([
        (
            primary_provider.clone(),
            provider_config(reused_url, &primary_model),
        ),
        (
            fallback_provider.clone(),
            provider_config(fallback_url, &fallback_model),
        ),
    ]);
    config.defaults.provider = primary_provider.clone();
    config.defaults.model = primary_model.clone();
    config.fallbacks = vec![fallback::ProviderFallbackRule {
        provider: primary_provider.clone(),
        model: primary_model.clone(),
        fallback_provider,
        fallback_model,
        causes: fallback::default_fallback_causes(),
    }];

    let mut state = AppState::new(context::ShellHistory::in_memory());
    state.cwd = ".".into();
    state.current_model = Some(ModelInfo {
        provider: primary_provider.clone(),
        id: primary_model.clone(),
        display_name: primary_model,
    });
    state.messages.push(Message {
        retrieved_spans: Some(Vec::new()),
        role: Role::User,
        content: "status".into(),
        tool_calls: None,
        thinking: None,
        timestamp: chrono::Utc::now(),
        response_items: Vec::new(),
    });
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut handle = None;
    start_llm_turn(&mut state, &config, &tx, &mut handle);
    handle.take().unwrap().await.unwrap();
    let events = std::iter::from_fn(|| rx.try_recv().ok()).collect::<Vec<_>>();
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, StreamMsg::FallbackActivated { .. })),
        "a foreign route cooldown must not activate fallback for this 401"
    );
    assert!(events.iter().any(
        |event| matches!(event, StreamMsg::Error { provider, .. } if provider == &primary_provider)
    ));
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(75), fallback.accept())
            .await
            .is_err()
    );
    assert!(!primary_server.await.unwrap().is_empty());
}
