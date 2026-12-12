//! Keep the SDK's session, cancellation and version negotiation machinery.
//! Its default JSON path buffers an entire POST. Cap all POST replies before
//! JSON/SSE decoding and never propagate response bodies in transport errors.
use super::{Server, MAX_WIRE};
use anyhow::{Context, Result};
use futures_util::StreamExt;
use reqwest::header::{HeaderName, HeaderValue};
use rmcp::model::{ClientJsonRpcMessage, ClientRequest, ErrorData, ServerJsonRpcMessage};
use rmcp::transport::{
    common::client_side_sse::BoxedSseResponse,
    streamable_http_client::{
        StreamableHttpClient, StreamableHttpClientTransportConfig, StreamableHttpError,
        StreamableHttpPostResponse as Reply,
    },
    StreamableHttpClientTransport,
};
use std::{collections::HashMap, sync::Arc, time::Duration};

type Headers = HashMap<HeaderName, HeaderValue>;
type Error = StreamableHttpError<reqwest::Error>;
#[derive(Clone)]
pub(super) struct Bounded(reqwest::Client);

pub(super) fn transport(
    server: &Server,
    url: &str,
    token: Option<&str>,
) -> Result<StreamableHttpClientTransport<Bounded>> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(server.timeout_seconds))
        .build()
        .context("create MCP HTTP client")?;
    let mut cfg = StreamableHttpClientTransportConfig::with_uri(url);
    cfg.max_sse_event_size = MAX_WIRE;
    // A lost response is ambiguous. Never resubmit a possibly mutating call.
    cfg.reinit_on_expired_session = false;
    if let Some(token) = token {
        cfg = cfg.auth_header(token);
    }
    Ok(StreamableHttpClientTransport::with_client(
        Bounded(client),
        cfg,
    ))
}

impl StreamableHttpClient for Bounded {
    type Error = reqwest::Error;

    async fn post_message(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session: Option<Arc<str>>,
        token: Option<String>,
        headers: Headers,
    ) -> Result<Reply, Error> {
        let mut request = self
            .0
            .post(uri.as_ref())
            .header("accept", "application/json, text/event-stream");
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        if let Some(id) = &session {
            request = request.header("mcp-session-id", id.as_ref());
        }
        for (key, value) in headers {
            request = request.header(key, value);
        }
        let response = request.json(&message).send().await?;
        let status = response.status();
        let id = response
            .headers()
            .get("mcp-session-id")
            .and_then(|h| h.to_str().ok())
            .filter(|s| s.len() <= 4096)
            .map(str::to_owned);
        if status.as_u16() == 202 || status.as_u16() == 204 {
            return Ok(Reply::Accepted);
        }
        if !status.is_success() {
            // Some legacy endpoints reject discovery before a session exists.
            if session.is_none() && matches!(status.as_u16(), 400 | 404 | 405 | 406 | 415 | 422) {
                if let ClientJsonRpcMessage::Request(r) = &message {
                    if matches!(r.request, ClientRequest::DiscoverRequest(_)) {
                        return Ok(Reply::Json(
                            ServerJsonRpcMessage::error(
                                ErrorData::invalid_request("legacy discovery", None),
                                Some(r.id.clone()),
                            ),
                            None,
                        ));
                    }
                }
            }
            return Err(Error::UnexpectedServerResponse(
                format!("HTTP {status}").into(),
            ));
        }
        let mime = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let is_stream = mime.eq_ignore_ascii_case("text/event-stream");
        if !is_stream && !mime.eq_ignore_ascii_case("application/json") {
            return Err(Error::UnexpectedContentType(None));
        }
        let mut remaining = MAX_WIRE;
        let mut stream = response.bytes_stream().map(move |item| {
            let part = item.map_err(std::io::Error::other)?;
            remaining = remaining
                .checked_sub(part.len())
                .ok_or_else(|| std::io::Error::other("MCP response exceeds 2 MiB"))?;
            Ok::<_, std::io::Error>(part)
        });
        if is_stream {
            return Ok(Reply::Sse(
                sse_stream::SseStream::from_bytes_stream(stream).boxed(),
                id,
            ));
        }
        let mut bytes = Vec::new();
        while let Some(part) = stream.next().await {
            bytes.extend_from_slice(&part?);
        }
        if bytes.is_empty() && !matches!(message, ClientJsonRpcMessage::Request(_)) {
            return Ok(Reply::Accepted);
        }
        Ok(Reply::Json(serde_json::from_slice(&bytes)?, id))
    }

    async fn delete_session(
        &self,
        uri: Arc<str>,
        session: Arc<str>,
        token: Option<String>,
        headers: Headers,
    ) -> Result<(), Error> {
        self.0.delete_session(uri, session, token, headers).await
    }
    async fn get_stream(
        &self,
        uri: Arc<str>,
        session: Option<Arc<str>>,
        last: Option<String>,
        token: Option<String>,
        headers: Headers,
    ) -> Result<BoxedSseResponse, Error> {
        self.0
            .get_stream_with_max_sse_event_size(uri, session, last, token, headers, MAX_WIRE)
            .await
    }
}
