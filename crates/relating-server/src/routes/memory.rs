//! Agent memory: the Relate-side graph where an agent learns the business
//! ontology, keeps a proven-Cypher library, and records rehearsal runs and
//! governed operations.
//!
//! Memory lives in `memory.rl` next to `graph.rl`. Migration scans `graph.rl`
//! only, so memory never leaks into Aura; project deletion removes the whole
//! project directory, memory included.

use crate::error::AppError;
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use relating_core::ProjectId;
use relating_memory::{
    get_run, list_concepts, list_queries, list_runs, proven_queries_for_concept, recent_episodes,
    record_concept, record_episode, record_query, record_run, update_run_status, verify_query,
    ConceptInput, EpisodeInput, MemoryConcept, MemoryEpisode, MemoryQuery, MemoryRun, QueryInput,
    RunInput,
};
use relating_metadata::get_project as db_get_project;
use serde::Deserialize;

fn parse_project(id_str: &str) -> Result<ProjectId, AppError> {
    ProjectId::parse(id_str)
        .map_err(|e| AppError::BadRequest(format!("Invalid Project UUID '{}': {}", id_str, e)))
}

async fn require_project(state: &AppState, id: &ProjectId) -> Result<(), AppError> {
    db_get_project(&state.pool, id)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("Project with ID '{}' not found", id)))?;
    Ok(())
}

#[derive(Deserialize, Default)]
pub struct LimitQuery {
    #[serde(default)]
    pub limit: Option<u32>,
}

#[derive(Deserialize, Default)]
pub struct QueriesQuery {
    /// Concept uid: when set, only verified queries addressing it are
    /// returned, most-used first.
    #[serde(default)]
    pub concept: Option<String>,
    #[serde(default)]
    pub verified_only: bool,
    #[serde(default)]
    pub limit: Option<u32>,
}

#[derive(Deserialize, Default)]
pub struct EpisodesQuery {
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub limit: Option<u32>,
}

#[derive(Deserialize, Default)]
pub struct RunsQuery {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub limit: Option<u32>,
}

#[derive(Deserialize)]
pub struct RunStatusRequest {
    pub status: String,
}

pub async fn create_concept_handler(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
    Json(payload): Json<ConceptInput>,
) -> Result<(StatusCode, Json<MemoryConcept>), AppError> {
    let project_id = parse_project(&id_str)?;
    require_project(&state, &project_id).await?;
    let path = state.project_memory_path(&project_id);
    Ok((
        StatusCode::CREATED,
        Json(record_concept(state.graph.as_ref(), &path, &payload)?),
    ))
}

pub async fn list_concepts_handler(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
    Query(query): Query<LimitQuery>,
) -> Result<Json<Vec<MemoryConcept>>, AppError> {
    let project_id = parse_project(&id_str)?;
    require_project(&state, &project_id).await?;
    let path = state.project_memory_path(&project_id);
    Ok(Json(list_concepts(
        state.graph.as_ref(),
        &path,
        query.limit,
    )?))
}

pub async fn create_query_handler(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
    Json(payload): Json<QueryInput>,
) -> Result<(StatusCode, Json<MemoryQuery>), AppError> {
    let project_id = parse_project(&id_str)?;
    require_project(&state, &project_id).await?;
    let path = state.project_memory_path(&project_id);
    Ok((
        StatusCode::CREATED,
        Json(record_query(state.graph.as_ref(), &path, &payload)?),
    ))
}

pub async fn list_queries_handler(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
    Query(query): Query<QueriesQuery>,
) -> Result<Json<Vec<MemoryQuery>>, AppError> {
    let project_id = parse_project(&id_str)?;
    require_project(&state, &project_id).await?;
    let path = state.project_memory_path(&project_id);
    if let Some(concept) = query.concept.as_deref() {
        return Ok(Json(proven_queries_for_concept(
            state.graph.as_ref(),
            &path,
            concept,
            query.limit,
        )?));
    }
    Ok(Json(list_queries(
        state.graph.as_ref(),
        &path,
        query.verified_only,
        query.limit,
    )?))
}

pub async fn verify_query_handler(
    State(state): State<AppState>,
    Path((id_str, uid)): Path<(String, String)>,
) -> Result<Json<MemoryQuery>, AppError> {
    let project_id = parse_project(&id_str)?;
    require_project(&state, &project_id).await?;
    let path = state.project_memory_path(&project_id);
    Ok(Json(verify_query(state.graph.as_ref(), &path, &uid)?))
}

pub async fn create_episode_handler(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
    Json(payload): Json<EpisodeInput>,
) -> Result<(StatusCode, Json<MemoryEpisode>), AppError> {
    let project_id = parse_project(&id_str)?;
    require_project(&state, &project_id).await?;
    let path = state.project_memory_path(&project_id);
    Ok((
        StatusCode::CREATED,
        Json(record_episode(state.graph.as_ref(), &path, &payload)?),
    ))
}

pub async fn list_episodes_handler(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
    Query(query): Query<EpisodesQuery>,
) -> Result<Json<Vec<MemoryEpisode>>, AppError> {
    let project_id = parse_project(&id_str)?;
    require_project(&state, &project_id).await?;
    let path = state.project_memory_path(&project_id);
    Ok(Json(recent_episodes(
        state.graph.as_ref(),
        &path,
        query.kind.as_deref(),
        query.limit,
    )?))
}

pub async fn create_run_handler(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
    Json(payload): Json<RunInput>,
) -> Result<(StatusCode, Json<MemoryRun>), AppError> {
    let project_id = parse_project(&id_str)?;
    require_project(&state, &project_id).await?;
    let path = state.project_memory_path(&project_id);
    Ok((
        StatusCode::CREATED,
        Json(record_run(state.graph.as_ref(), &path, &payload)?),
    ))
}

pub async fn list_runs_handler(
    State(state): State<AppState>,
    Path(id_str): Path<String>,
    Query(query): Query<RunsQuery>,
) -> Result<Json<Vec<MemoryRun>>, AppError> {
    let project_id = parse_project(&id_str)?;
    require_project(&state, &project_id).await?;
    let path = state.project_memory_path(&project_id);
    Ok(Json(list_runs(
        state.graph.as_ref(),
        &path,
        query.status.as_deref(),
        query.limit,
    )?))
}

pub async fn get_run_handler(
    State(state): State<AppState>,
    Path((id_str, uid)): Path<(String, String)>,
) -> Result<Json<MemoryRun>, AppError> {
    let project_id = parse_project(&id_str)?;
    require_project(&state, &project_id).await?;
    let path = state.project_memory_path(&project_id);
    Ok(Json(get_run(state.graph.as_ref(), &path, &uid)?))
}

pub async fn update_run_status_handler(
    State(state): State<AppState>,
    Path((id_str, uid)): Path<(String, String)>,
    Json(payload): Json<RunStatusRequest>,
) -> Result<Json<MemoryRun>, AppError> {
    let project_id = parse_project(&id_str)?;
    require_project(&state, &project_id).await?;
    let path = state.project_memory_path(&project_id);
    Ok(Json(update_run_status(
        state.graph.as_ref(),
        &path,
        &uid,
        &payload.status,
    )?))
}
