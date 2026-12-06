use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use relating_graph::RelateBackend;
use relating_metadata::init_in_memory_db;
use relating_server::{create_router, AppState, AuthState};
use serde_json::{json, Value};
use std::sync::Arc;
use tempfile::tempdir;
use tower::ServiceExt;

async fn setup_test_app() -> (axum::Router, tempfile::TempDir) {
    let dir = tempdir().unwrap();
    let pool = init_in_memory_db().await.unwrap();
    let state = AppState {
        pool,
        graph: Arc::new(RelateBackend::new()),
        data_dir: dir.path().to_path_buf(),
        api_token: None,
        auth: AuthState::default(),
    };
    let app = create_router(state);
    (app, dir)
}

async fn post_json(app: &axum::Router, uri: String, payload: Value) -> (StatusCode, Value) {
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(uri)
                .header("Content-Type", "application/json")
                .body(Body::from(payload.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = res.status();
    let body = res.into_body().collect().await.unwrap().to_bytes();
    let json: Value = if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&body).unwrap()
    };
    (status, json)
}

async fn get_json(app: &axum::Router, uri: String) -> (StatusCode, Value) {
    let res = app
        .clone()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let body = res.into_body().collect().await.unwrap().to_bytes();
    let json: Value = serde_json::from_slice(&body).unwrap();
    (status, json)
}

#[tokio::test]
async fn test_memory_concept_query_episode_run_slice() {
    let (app, _dir) = setup_test_app().await;
    let (status, proj) = post_json(
        &app,
        "/api/v1/projects".to_string(),
        json!({"name": "Agent Memory"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let pid = proj["id"].as_str().unwrap().to_string();

    // Empty memory lists cleanly before anything is recorded.
    let (status, concepts) =
        get_json(&app, format!("/api/v1/projects/{}/memory/concepts", pid)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(concepts.as_array().unwrap().len(), 0);

    let (status, concept) = post_json(
        &app,
        format!("/api/v1/projects/{}/memory/concepts", pid),
        json!({"name": "CustomerOrder", "description": "An order a customer placed"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let concept_uid = concept["uid"].as_str().unwrap().to_string();

    // Unknown concept links fail without writing.
    let (status, _) = post_json(
        &app,
        format!("/api/v1/projects/{}/memory/queries", pid),
        json!({"name": "orphan", "cypher": "MATCH (n) RETURN n", "concepts": ["mc-nope"]}),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, query) = post_json(
        &app,
        format!("/api/v1/projects/{}/memory/queries", pid),
        json!({
            "name": "open orders",
            "cypher": "MATCH (o:Order) WHERE o.status = 'open' RETURN o",
            "concepts": [concept_uid]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let query_uid = query["uid"].as_str().unwrap().to_string();
    assert_eq!(query["verified"], false);

    // Concept-scoped listing only returns verified queries.
    let (status, proven) = get_json(
        &app,
        format!(
            "/api/v1/projects/{}/memory/queries?concept={}",
            pid, concept_uid
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(proven.as_array().unwrap().len(), 0);

    let (status, verified) = post_json(
        &app,
        format!(
            "/api/v1/projects/{}/memory/queries/{}/verify",
            pid, query_uid
        ),
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(verified["verified"], true);
    assert_eq!(verified["use_count"], 1);

    let (status, proven) = get_json(
        &app,
        format!(
            "/api/v1/projects/{}/memory/queries?concept={}",
            pid, concept_uid
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(proven.as_array().unwrap().len(), 1);

    let (status, episode) = post_json(
        &app,
        format!("/api/v1/projects/{}/memory/episodes", pid),
        json!({
            "kind": "question",
            "summary": "Which orders are still open?",
            "outcome": "14 open orders",
            "answered_by": query_uid
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let episode_uid = episode["uid"].as_str().unwrap().to_string();

    let (status, episodes) = get_json(
        &app,
        format!("/api/v1/projects/{}/memory/episodes?kind=question", pid),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(episodes.as_array().unwrap().len(), 1);

    let (status, run) = post_json(
        &app,
        format!("/api/v1/projects/{}/memory/runs", pid),
        json!({
            "kind": "rehearsal",
            "summary": "Rehearse fulfillment for open orders",
            "about_episode": episode_uid
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(run["status"], "planned");
    let run_uid = run["uid"].as_str().unwrap().to_string();

    let (status, run) = post_json(
        &app,
        format!("/api/v1/projects/{}/memory/runs/{}/status", pid, run_uid),
        json!({"status": "passed"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(run["status"], "passed");

    // Bad statuses are rejected; the run keeps its last good state.
    let (status, _) = post_json(
        &app,
        format!("/api/v1/projects/{}/memory/runs/{}/status", pid, run_uid),
        json!({"status": "teleported"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, run) = get_json(
        &app,
        format!("/api/v1/projects/{}/memory/runs/{}", pid, run_uid),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(run["status"], "passed");
}
