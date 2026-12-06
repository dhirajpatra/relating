use crate::protocol::{dispatch_request, JsonRpcRequest, McpState};
use crate::tools::build_registry_with_options;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Json;
use relating_core::ProjectId;

pub const MCP_TOKEN_ENV_VAR: &str = "RELATING_MCP_TOKEN";
pub const MCP_WRITES_ENV_VAR: &str = "RELATING_MCP_WRITES";
pub const MCP_PROJECT_HEADER: &str = "x-relating-project";

/// Read the MCP HTTP token from the environment: trimmed, empty as unset.
/// Called once at router construction so tests stay hermetic.
pub fn mcp_token_from_env() -> Option<String> {
    std::env::var(MCP_TOKEN_ENV_VAR)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// Read the MCP write-tools switch: `1`/`true`/`yes`/`on` (any case)
/// enables `write_cypher` and `record_memory`. Anything else is read-only.
pub fn mcp_writes_from_env() -> bool {
    matches!(
        std::env::var(MCP_WRITES_ENV_VAR)
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "1" | "true" | "yes" | "on"
    )
}

pub fn create_mcp_router(state: McpState) -> axum::Router<()> {
    let registry = std::sync::Arc::new(build_registry_with_options(state.writes_enabled));
    axum::Router::new()
        .route("/mcp", post(mcp_post_handler))
        .route("/mcp/health", get(mcp_health_handler))
        .with_state((state, registry))
}

type McpRouterState = (McpState, std::sync::Arc<crate::protocol::ToolRegistry>);

/// Session access for one project as `(can_read, can_write)`: any grant
/// reads (fixing the old same-token-unlocks-all scoping for SSO callers),
/// while writes need an effective editor grant, mirroring the API's RBAC.
async fn session_access(state: &McpState, presented: &str, project: &ProjectId) -> (bool, bool) {
    let Ok(Some(session)) =
        relating_metadata::find_session_by_hash(&state.pool, &relating_core::sha256_hex(presented))
            .await
    else {
        return (false, false);
    };
    if session.expires_at <= chrono::Utc::now() {
        return (false, false);
    }
    let project_id = project.to_string();
    let global = relating_metadata::user_global_role(&state.pool, &session.user_id)
        .await
        .ok()
        .flatten();
    let scoped = relating_metadata::user_project_role(&state.pool, &session.user_id, &project_id)
        .await
        .ok()
        .flatten();
    let can_read = global.is_some() || scoped.is_some();
    let effective = relating_core::Role::max(global, scoped);
    let can_write = effective
        .map(|role| role.at_least(relating_core::Role::Editor))
        .unwrap_or(false);
    (can_read, can_write)
}

/// True when the JSON-RPC body calls a write tool. Unparseable bodies are
/// not write calls: the request parser below rejects them as 400 anyway.
fn is_write_tool_call(body: &str) -> bool {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(body) else {
        return false;
    };
    if value.get("method").and_then(|m| m.as_str()) != Some("tools/call") {
        return false;
    }
    matches!(
        value
            .get("params")
            .and_then(|p| p.get("name"))
            .and_then(|n| n.as_str()),
        Some("write_cypher") | Some("record_memory")
    )
}

pub async fn mcp_health_handler(
    State((state, registry)): State<McpRouterState>,
) -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "status": "ok",
        "server": crate::protocol::MCP_SERVER_NAME,
        "version": crate::protocol::MCP_SERVER_VERSION,
        "protocol_version": crate::protocol::MCP_PROTOCOL_VERSION,
        "tools": registry.definitions().len(),
        "mode": if state.writes_enabled { "read-write" } else { "read-only" },
    }))
}

fn bearer_token(headers: &HeaderMap) -> Option<String> {
    let value = headers
        .get(axum::http::header::AUTHORIZATION)?
        .to_str()
        .ok()?;
    value.strip_prefix("Bearer ").map(|s| s.to_string())
}

pub async fn mcp_post_handler(
    State((state, registry)): State<McpRouterState>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let project = match headers
        .get(MCP_PROJECT_HEADER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| ProjectId::parse(s).ok())
    {
        Some(project) => project,
        None => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error": "Missing or invalid x-relating-project header"})),
            )
                .into_response();
        }
    };

    // Static token (constant-time) is a global admin with full access;
    // login session tokens are scoped to the caller's grants: any grant
    // reads, but write-tool calls need an effective editor grant.
    let presented = bearer_token(&headers).unwrap_or_default();
    let write_call = is_write_tool_call(&body);
    let mut authorized = matches!(
        state.mcp_token.as_deref(),
        Some(expected) if relating_core::constant_time_eq(&presented, expected)
    );
    if !authorized && !presented.is_empty() {
        let (can_read, can_write) = session_access(&state, &presented, &project).await;
        if can_read && !(write_call && !can_write) {
            authorized = true;
        } else if can_read && write_call {
            return (
                StatusCode::FORBIDDEN,
                Json(serde_json::json!({
                    "error": "Write tools need an editor grant for this project"
                })),
            )
                .into_response();
        }
    }
    if !authorized {
        let (status, message) = match &state.mcp_token {
            None if presented.is_empty() => (
                StatusCode::FORBIDDEN,
                "MCP HTTP transport is disabled: set RELATING_MCP_TOKEN to enable it",
            ),
            _ => (StatusCode::UNAUTHORIZED, "Invalid or missing bearer token"),
        };
        return (status, Json(serde_json::json!({"error": message}))).into_response();
    }

    let req: JsonRpcRequest = match serde_json::from_str(&body) {
        Ok(req) => req,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error": format!("Invalid JSON-RPC body: {}", e)})),
            )
                .into_response();
        }
    };

    match dispatch_request(&state, &project, &registry, req).await {
        Some(response) => Json(response).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use relating_graph::RelateBackend;
    use relating_metadata::init_in_memory_db;
    use std::sync::Arc;
    use tower::ServiceExt;

    async fn test_router() -> (axum::Router, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let pool = init_in_memory_db().await.unwrap();
        let state = McpState {
            pool,
            graph: Arc::new(RelateBackend::new()),
            data_dir: dir.path().to_path_buf(),
            // Hermetic: no static token here regardless of process env.
            mcp_token: None,
            writes_enabled: false,
        };
        (create_mcp_router(state), dir)
    }

    #[tokio::test]
    async fn test_mcp_health_is_public() {
        let (app, _dir) = test_router().await;
        let res = app
            .oneshot(
                Request::builder()
                    .uri("/mcp/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
    }

    #[test]
    fn test_is_write_tool_call() {
        assert!(is_write_tool_call(
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"write_cypher"}}"#
        ));
        assert!(is_write_tool_call(
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"record_memory"}}"#
        ));
        assert!(!is_write_tool_call(
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"read_cypher"}}"#
        ));
        assert!(!is_write_tool_call(
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#
        ));
        assert!(!is_write_tool_call("not json"));
    }

    #[tokio::test]
    async fn test_session_write_calls_need_editor_grant() {
        use relating_core::{AiProviderConfig, Project, ProjectId};
        use relating_metadata::{find_or_create_user, insert_project};

        let dir = tempfile::tempdir().unwrap();
        let pool = init_in_memory_db().await.unwrap();
        let project = Project {
            id: ProjectId::new(),
            name: "RBAC".to_string(),
            description: String::new(),
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            ai_config: AiProviderConfig::mock(),
        };
        insert_project(&pool, &project).await.unwrap();
        let pid = project.id.to_string();

        async fn session_for(
            pool: &relating_metadata::DbPool,
            email: &str,
            project_id: &str,
            role: relating_core::Role,
            token: &str,
        ) {
            let user = find_or_create_user(pool, email, None).await.unwrap();
            relating_metadata::create_grant(pool, &user.id, Some(project_id), role, "test")
                .await
                .unwrap();
            relating_metadata::create_session(
                pool,
                &user.id,
                &relating_core::sha256_hex(token),
                &(chrono::Utc::now() + chrono::Duration::hours(1)),
            )
            .await
            .unwrap();
        }
        session_for(
            &pool,
            "viewer@example.com",
            &pid,
            relating_core::Role::Viewer,
            "viewer-token",
        )
        .await;
        session_for(
            &pool,
            "editor@example.com",
            &pid,
            relating_core::Role::Editor,
            "editor-token",
        )
        .await;

        let state = McpState {
            pool,
            graph: Arc::new(RelateBackend::new()),
            data_dir: dir.path().to_path_buf(),
            mcp_token: None,
            writes_enabled: true,
        };
        let app = create_mcp_router(state);

        async fn post(
            app: &axum::Router,
            pid: &str,
            token: &str,
            body: &str,
        ) -> (StatusCode, serde_json::Value) {
            let res = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/mcp")
                        .header("Content-Type", "application/json")
                        .header("Authorization", format!("Bearer {}", token))
                        .header("x-relating-project", pid)
                        .body(Body::from(body.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = res.status();
            let bytes = http_body_util::BodyExt::collect(res.into_body())
                .await
                .unwrap()
                .to_bytes();
            (status, serde_json::from_slice(&bytes).unwrap())
        }

        let write_body = serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "write_cypher",
                "arguments": {"query": "CREATE (n:Secret)", "confirm": true}}
        })
        .to_string();
        // Viewer sessions read but cannot write.
        let (status, _) = post(&app, &pid, "viewer-token", &write_body).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let read_body = serde_json::json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {"name": "list_projects", "arguments": {}}
        })
        .to_string();
        let (status, resp) = post(&app, &pid, "viewer-token", &read_body).await;
        assert_eq!(status, StatusCode::OK);
        assert!(resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("RBAC"));
        // Editor sessions write.
        let (status, resp) = post(&app, &pid, "editor-token", &write_body).await;
        assert_eq!(status, StatusCode::OK);
        assert!(resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("nodes_created"));
    }

    #[tokio::test]
    async fn test_mcp_post_rejects_missing_token() {
        let (app, _dir) = test_router().await;
        // With no RELATING_MCP_TOKEN configured the transport stays disabled.
        let res = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("Content-Type", "application/json")
                    .header("Authorization", "Bearer anything")
                    .header("x-relating-project", "00000000-0000-0000-0000-000000000000")
                    .body(Body::from(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(
            res.status() == StatusCode::FORBIDDEN || res.status() == StatusCode::UNAUTHORIZED,
            "status was {}",
            res.status()
        );
    }
}
