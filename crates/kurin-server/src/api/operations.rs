//! Operation submission, status, SSE and log queries (UI §7, WP-52).

use std::convert::Infallible;
use std::net::SocketAddr;
use std::time::Duration;

use axum::extract::connect_info::ConnectInfo;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::Extension;
use axum::Json;
use kurin_api::events as api_events;
use kurin_api::{
    EventsQuery, ListQuery, LogPageView, LogsQuery, OperationList, OperationView, SubmitBody,
};
use kurin_core::events as core_events;
use serde_json::Value;
use tokio_stream::wrappers::ReceiverStream;
use tokio_stream::{Stream, StreamExt};

use crate::api::actor;
use crate::error::ApiError;
use crate::ops::{LogFilter, SubmitRequest, DEFAULT_LIMIT, MAX_LIMIT};
use crate::state::AppState;
use crate::store::{OperationFilter, OperationRecord, OperationState};

fn operation_view(record: OperationRecord, stats: Option<(i64, u64)>) -> OperationView {
    OperationView {
        id: record.id,
        cluster: record.cluster,
        kind: record.kind,
        state: record.state.as_str().to_string(),
        config_rev: record.config_rev,
        result: record
            .result
            .as_deref()
            .and_then(|text| serde_json::from_str(text).ok()),
        params: serde_json::from_str(&record.params)
            .unwrap_or_else(|_| Value::Object(Default::default())),
        retry_of: record.retry_of,
        actor: record.actor,
        error: record.error,
        created_at: record.created_at,
        started_at: record.started_at,
        finished_at: record.finished_at,
        log_path: record.log_path,
        log_lines: record.log_lines,
        event_count: stats.map(|(count, _)| count),
        last_seq: stats.map(|(_, seq)| seq),
    }
}

fn api_envelope(envelope: core_events::Envelope) -> api_events::Envelope {
    let body = match envelope.body {
        core_events::Body::OpStarted {
            kind,
            cluster,
            plan_fingerprint,
            kurin,
        } => api_events::Body::OpStarted {
            kind: api_events::OpKind::new(kind.as_str()),
            cluster,
            plan_fingerprint,
            kurin,
        },
        core_events::Body::PhaseStarted { phase } => api_events::Body::PhaseStarted { phase },
        core_events::Body::PhaseDone { phase, ms } => api_events::Body::PhaseDone { phase, ms },
        core_events::Body::TaskStart { key, node, phase } => {
            api_events::Body::TaskStart { key, node, phase }
        }
        core_events::Body::TaskSkipped {
            key,
            node,
            phase,
            reason,
        } => api_events::Body::TaskSkipped {
            key,
            node,
            phase,
            reason,
        },
        core_events::Body::TaskDone {
            key,
            node,
            phase,
            ms,
        } => api_events::Body::TaskDone {
            key,
            node,
            phase,
            ms,
        },
        core_events::Body::TaskReconciled { key, node, phase } => {
            api_events::Body::TaskReconciled { key, node, phase }
        }
        core_events::Body::TaskFailed {
            key,
            node,
            phase,
            reason,
        } => api_events::Body::TaskFailed {
            key,
            node,
            phase,
            reason,
        },
        core_events::Body::TaskWarn { key, node, message } => {
            api_events::Body::TaskWarn { key, node, message }
        }
        core_events::Body::Log {
            level,
            node,
            task,
            stream,
            line,
        } => api_events::Body::Log {
            level: match level {
                core_events::Level::Trace => api_events::Level::Trace,
                core_events::Level::Debug => api_events::Level::Debug,
                core_events::Level::Info => api_events::Level::Info,
                core_events::Level::Warn => api_events::Level::Warn,
                core_events::Level::Error => api_events::Level::Error,
            },
            node,
            task,
            stream: match stream {
                core_events::Stream::Kurin => api_events::Stream::Kurin,
                core_events::Stream::Stdout => api_events::Stream::Stdout,
                core_events::Stream::Stderr => api_events::Stream::Stderr,
            },
            line,
        },
        core_events::Body::Resource {
            kind,
            namespace,
            name,
            ready,
            status,
        } => api_events::Body::Resource {
            kind,
            namespace,
            name,
            ready,
            status,
        },
        core_events::Body::ClusterReady => api_events::Body::ClusterReady,
        core_events::Body::OpFinished { result, ms, error } => api_events::Body::OpFinished {
            result: match result {
                core_events::OpResult::Succeeded => api_events::OpResult::Succeeded,
                core_events::OpResult::Failed => api_events::OpResult::Failed,
                core_events::OpResult::Cancelled => api_events::OpResult::Cancelled,
            },
            ms,
            error,
        },
    };
    api_events::Envelope {
        v: envelope.v,
        seq: envelope.seq,
        ts: api_events::Timestamp::from_millis(envelope.ts.millis()),
        op: envelope.op,
        body,
    }
}

/// `POST /api/v1/clusters/{name}/operations` → 202 + operation.
pub(crate) async fn submit(
    State(state): State<AppState>,
    AxumPath(cluster): AxumPath<String>,
    headers: HeaderMap,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    body: Result<Json<SubmitBody>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Json(body) = body.map_err(|rejection| ApiError::bad_json(&rejection))?;
    if matches!(body.kind.as_str(), "delete-node" | "delete-cluster")
        && body.confirm.as_deref() != Some(cluster.as_str())
    {
        return Err(ApiError::BadRequest(format!(
            "破坏性操作需要 confirm 字段等于集群名 {cluster:?}"
        )));
    }
    let record = state.runner().submit(SubmitRequest {
        cluster,
        kind: body.kind,
        params: body.params,
        actor: actor(&headers, peer),
        retry_of: None,
    })?;
    Ok((
        StatusCode::ACCEPTED,
        Json(operation_view(record, None)),
    )
        .into_response())
}

/// `GET /api/v1/operations?cluster=&state=&kind=`.
pub(crate) async fn list(
    State(state): State<AppState>,
    Query(query): Query<ListQuery>,
) -> Result<Json<OperationList>, ApiError> {
    let state_filter = match query.state.as_deref() {
        Some(value) => Some(
            OperationState::parse(value)
                .ok_or_else(|| ApiError::BadRequest(format!("未知的操作状态 {value:?}")))?,
        ),
        None => None,
    };
    let operations = state.runner().list(&OperationFilter {
        cluster: query.cluster,
        state: state_filter,
        kind: query.kind,
        limit: query.limit,
        offset: query.offset,
    })?;
    Ok(Json(OperationList {
        operations: operations
            .into_iter()
            .map(|record| operation_view(record, None))
            .collect(),
    }))
}

/// `GET /api/v1/operations/{id}` — status plus event counters.
pub(crate) async fn detail(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<OperationView>, ApiError> {
    let record = state.runner().get(&id)?;
    let stats = state.store().operation_stats(&id).map(Some).unwrap_or(None);
    Ok(Json(operation_view(record, stats)))
}

/// `GET /api/v1/operations/{id}/events` — SSE (UI §6.8).
///
/// Subscribes first, then backfills `seq > Last-Event-ID`; a live gap means
/// the bounded channel dropped events, so the stream closes and the client
/// reconnects with the last id it saw.
pub(crate) async fn events(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<EventsQuery>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let operation = state.runner().get(&id)?;
    let after = last_event_id(&headers).or(query.after).unwrap_or(0);
    let receiver = state.runner().event_stream(operation, after);
    let stream = ReceiverStream::new(receiver).map(|envelope| {
        let data = serde_json::to_string(&envelope).unwrap_or_default();
        Ok(Event::default().id(envelope.seq.to_string()).data(data))
    });
    Ok(Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("heartbeat"),
    ))
}

/// `GET /api/v1/operations/{id}/logs?after=&before=&limit=&node=&level=&q=`.
pub(crate) async fn logs(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<LogsQuery>,
) -> Result<Json<LogPageView>, ApiError> {
    let operation = state.runner().get(&id)?;
    let min_level = match query.level.as_deref() {
        Some(value) => Some(
            core_events::Level::parse(value)
                .ok_or_else(|| ApiError::BadRequest(format!("未知的日志级别 {value:?}")))?,
        ),
        None => None,
    };
    let filter = LogFilter {
        min_level,
        node: query.node,
        q: query.q,
    };
    let limit = query.limit.unwrap_or(DEFAULT_LIMIT).min(MAX_LIMIT);
    let page = state.runner().log_page(
        &operation,
        query.after.unwrap_or(0),
        query.before,
        limit,
        &filter,
    )?;
    Ok(Json(LogPageView {
        items: page.items.into_iter().map(api_envelope).collect(),
        next_after: page.next_after,
        has_more: page.has_more,
    }))
}

/// `POST /api/v1/operations/{id}/cancel`.
pub(crate) async fn cancel(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<OperationView>, ApiError> {
    let record = state.runner().cancel(&id)?;
    Ok(Json(operation_view(record, None)))
}

/// `POST /api/v1/operations/{id}/retry` → 202 + the new operation.
pub(crate) async fn retry(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
) -> Result<Response, ApiError> {
    let record = state.runner().retry(&id, actor(&headers, peer))?;
    Ok((
        StatusCode::ACCEPTED,
        Json(operation_view(record, None)),
    )
        .into_response())
}

fn last_event_id(headers: &HeaderMap) -> Option<u64> {
    headers
        .get("last-event-id")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse().ok())
}
