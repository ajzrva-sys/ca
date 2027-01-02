#[cfg(test)]
mod tests {
    use crate::agent::client::{AgentClient, ChatMessage, FunctionCall, ToolCallMsg};
    use crate::agent::provider::ProviderProtocol;
    use crate::config::{ProviderConfig, ProviderTimeoutConfig};
    use crate::image_content::ModelContent;
    use crate::outbound_redaction::{self, PrivacyConfig};
    use crate::request::{PreparedModelRequest, RequestKind};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const SECRET: &str = "sk-abcdefghijklmnopqrstuvwxyz123456";

    fn protocols() -> [ProviderProtocol; 4] {
        [
            ProviderProtocol::ChatCompletions,
            ProviderProtocol::OpenAiResponses,
            ProviderProtocol::AnthropicMessages,
            ProviderProtocol::GoogleGenerateContent,
        ]
    }

    fn message(role: &str, content: ModelContent) -> ChatMessage {
        ChatMessage {
            role: role.into(),
            content,
            tool_calls: None,
            tool_call_id: None,
            response_items: Vec::new(),
        }
    }

    fn sse_body(protocol: ProviderProtocol, text: &str) -> String {
        match protocol {
            ProviderProtocol::ChatCompletions => format!(
                "data: {{\"choices\":[{{\"delta\":{{\"content\":{text:?}}},\"finish_reason\":\"stop\"}}]}}\n\ndata: [DONE]\n\n"
            ),
            ProviderProtocol::OpenAiResponses => format!(
                "data: {{\"type\":\"response.output_text.delta\",\"output_index\":0,\"content_index\":0,\"delta\":{text:?}}}\n\ndata: {{\"type\":\"response.completed\",\"response\":{{\"id\":\"resp\",\"status\":\"completed\"}}}}\n\n"
            ),
            ProviderProtocol::AnthropicMessages => format!(
                "event: content_block_delta\ndata: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"text_delta\",\"text\":{text:?}}}}}\n\nevent: message_stop\ndata: {{\"type\":\"message_stop\"}}\n\n"
            ),
            ProviderProtocol::GoogleGenerateContent => format!(
                "data: {{\"candidates\":[{{\"content\":{{\"parts\":[{{\"text\":{text:?}}}]}},\"finishReason\":\"STOP\"}}]}}\n\n"
            ),
        }
    }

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
                if let Some(header_end) = request.windows(4).position(|bytes| bytes == b"\r\n\r\n")
                {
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

    async fn serve_once(
        protocol: ProviderProtocol,
        streaming: bool,
        reply: &str,
    ) -> (String, tokio::task::JoinHandle<Option<Vec<u8>>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let body = if streaming {
            sse_body(protocol, reply)
        } else {
            format!("{{\"reply\":{reply:?}}}")
        };
        let content_type = if streaming {
            "text/event-stream"
        } else {
            "application/json"
        };
        let server = tokio::spawn(async move {
            let accepted =
                tokio::time::timeout(std::time::Duration::from_millis(800), listener.accept())
                    .await;
            let Ok(Ok((mut stream, _))) = accepted else {
                return None;
            };
            let request = read_http_request(&mut stream).await;
            let headers = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(headers.as_bytes()).await;
            let _ = stream.write_all(body.as_bytes()).await;
            Some(request)
        });
        (address.to_string(), server)
    }

    fn client(protocol: ProviderProtocol, address: &str) -> AgentClient {
        let base = if protocol == ProviderProtocol::GoogleGenerateContent {
            format!("http://{address}/v1beta")
        } else {
            format!("http://{address}/v1")
        };
        AgentClient::new(
            &ProviderConfig {
                google: None,
                tool_schema_policy: Default::default(),
                base_url: base,
                api_key: "fixture-key".into(),
                protocol,
                prompt_cache_mode: Default::default(),
                models: vec!["fixture-model".into()],
                timeout: ProviderTimeoutConfig {
                    connect_timeout_secs: Some(2),
                    headers_timeout_secs: Some(2),
                    first_event_timeout_secs: Some(2),
                    no_progress_timeout_secs: Some(2),
                    max_attempts: Some(1),
                    ..Default::default()
                },
            },
            "fixture-model",
        )
    }

    fn prepared(kind: RequestKind, messages: Vec<ChatMessage>) -> PreparedModelRequest {
        PreparedModelRequest::new(
            kind,
            "fixture",
            "fixture-model",
            messages,
            Vec::new(),
            Default::default(),
        )
    }

    async fn drain(client: &AgentClient, request: &PreparedModelRequest) -> Result<(), String> {
        let mut stream = client
            .stream_prepared(request)
            .await
            .map_err(|error| error.to_string())?;
        while let Some(item) = stream.recv().await {
            if let Err(error) = item {
                return Err(error.to_string());
            }
        }
        Ok(())
    }

    fn secret_request(kind: RequestKind) -> PreparedModelRequest {
        prepared(
            kind,
            vec![
                message("system", ModelContent::text(format!("system {SECRET}"))),
                message(
                    "user",
                    ModelContent::text(format!("please inspect {SECRET}")),
                ),
            ],
        )
    }

    #[tokio::test]
    async fn every_protocol_keeps_vault_originals_off_the_socket() {
        let mut config = PrivacyConfig::default();
        config.outbound_redaction = true;
        let _guard = outbound_redaction::lock_for_test();
        outbound_redaction::begin_test(config);
        for streaming in [true, false] {
            for protocol in protocols() {
                let (address, server) = serve_once(protocol, streaming, "OK").await;
                let client = client(protocol, &address);
                let _ = drain(&client, &secret_request(RequestKind::MainTurn)).await;
                let bytes = server
                    .await
                    .unwrap()
                    .expect("request reached the mock server");
                let text = String::from_utf8_lossy(&bytes);
                assert!(
                    !text.contains(SECRET),
                    "{protocol:?} streaming={streaming} leaked"
                );
                assert!(text.contains("__CA_SECRET_"), "{text}");
            }
        }
        outbound_redaction::end_test();
    }

    #[tokio::test]
    async fn tool_image_subagent_summary_and_keepalive_omit_the_secret() {
        let mut config = PrivacyConfig::default();
        config.outbound_redaction = true;
        let _guard = outbound_redaction::lock_for_test();
        outbound_redaction::begin_test(config);
        let cases = [
            (
                RequestKind::ToolContinuation,
                vec![
                    message("user", ModelContent::text("read it")),
                    ChatMessage {
                        role: "assistant".into(),
                        content: ModelContent::text(""),
                        tool_calls: Some(vec![ToolCallMsg {
                            id: "call_1".into(),
                            call_type: "function".into(),
                            function: FunctionCall {
                                name: "read_file".into(),
                                arguments: "{\"path\":\"notes.txt\"}".into(),
                                arguments_retrieved_spans: Vec::new(),
                            },
                        }]),
                        tool_call_id: None,
                        response_items: Vec::new(),
                    },
                    ChatMessage {
                        role: "tool".into(),
                        content: ModelContent::text(format!("file holds {SECRET}")),
                        tool_calls: None,
                        tool_call_id: Some("call_1".into()),
                        response_items: Vec::new(),
                    },
                ],
            ),
            (
                RequestKind::MainTurn,
                vec![message(
                    "user",
                    ModelContent::text(format!("attachment caption {SECRET}")),
                )],
            ),
            (
                RequestKind::Subagent,
                vec![message(
                    "user",
                    ModelContent::text(format!("subagent task mentions {SECRET}")),
                )],
            ),
            (
                RequestKind::ContextCheckpoint,
                vec![message(
                    "user",
                    ModelContent::text(format!("summarize the turn that used {SECRET}")),
                )],
            ),
            (
                RequestKind::Compatibility,
                vec![message(
                    "user",
                    ModelContent::text(format!("cache keep-alive replay {SECRET}")),
                )],
            ),
        ];
        for (kind, messages) in cases {
            let (address, server) = serve_once(ProviderProtocol::ChatCompletions, true, "OK").await;
            let client = client(ProviderProtocol::ChatCompletions, &address);
            let _ = drain(&client, &prepared(kind, messages)).await;
            let bytes = server
                .await
                .unwrap()
                .expect("request reached the mock server");
            let text = String::from_utf8_lossy(&bytes);
            assert!(!text.contains(SECRET), "{kind:?} leaked {text}");
        }
        outbound_redaction::end_test();
    }

    #[tokio::test]
    async fn keyword_stop_writes_no_request_bytes() {
        let filter: crate::provider_filter::ProviderFilterConfig =
            toml::from_str("enabled = true\nphrases = [\"stop-phrase-sample\"]\n").unwrap();
        crate::provider_filter::with_test_filter(&filter, || {});
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            tokio::time::timeout(std::time::Duration::from_millis(600), listener.accept())
                .await
                .ok()
                .and_then(Result::ok)
                .map(|(stream, _)| stream)
        });
        let client = client(ProviderProtocol::ChatCompletions, &address.to_string())
            .with_filter_for_test(std::sync::Arc::new(
                crate::provider_filter::ProviderFilter::compile(&filter).unwrap(),
            ));
        let request = prepared(
            RequestKind::MainTurn,
            vec![message(
                "user",
                ModelContent::text("please stop-phrase-sample now"),
            )],
        );
        let error = drain(&client, &request).await.unwrap_err();
        assert!(error.contains("keyword filter stopped"), "{error}");
        assert!(!error.contains("stop-phrase-sample"), "{error}");
        assert!(server.await.unwrap().is_none());
    }

    #[tokio::test]
    async fn response_stop_aborts_the_stream() {
        let filter: crate::provider_filter::ProviderFilterConfig =
            toml::from_str("enabled = true\nphrases = [\"stop-phrase-sample\"]\n").unwrap();
        let (address, server) = serve_once(
            ProviderProtocol::ChatCompletions,
            true,
            "stop-phrase-sample",
        )
        .await;
        let client = client(ProviderProtocol::ChatCompletions, &address).with_filter_for_test(
            std::sync::Arc::new(crate::provider_filter::ProviderFilter::compile(&filter).unwrap()),
        );
        let request = prepared(
            RequestKind::MainTurn,
            vec![message("user", ModelContent::text("hello"))],
        );
        let error = drain(&client, &request).await.unwrap_err();
        assert!(error.contains("keyword filter stopped"), "{error}");
        assert!(server.await.unwrap().is_some());
    }
}
