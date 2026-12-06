//! Agent memory: the Relate-side graph where an AI agent learns, rehearses,
//! and records governed operations on a business that lives in Aura.
//!
//! Layout: one `memory.rl` store per project next to `graph.rl`. The Aura
//! migration scans `graph.rl` only, so memory (ontology cache, proven
//! queries, question history, rehearsal runs) never leaks into production.
//!
//! Schema:
//! - `MemoryConcept` — business ontology entries the agent has learned.
//! - `MemoryQuery` — proven Cypher statements, each `ADDRESSES` concepts.
//! - `MemoryEpisode` — question/decision/operation history, each optionally
//!   `ANSWERED_BY` the query that produced it.
//! - `MemoryRun` — rehearsal and governed-operation records, each optionally
//!   `ABOUT` the episode it rehearses or executes.
//!
//! All writes are `MERGE` on stable `uid` keys with bound parameters, and
//! every write reads its node back before returning.

use crate::error::MemoryError;
use relating_graph::GraphBackend;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Memory store filename inside the project directory.
pub const MEMORY_STORE_FILENAME: &str = "memory.rl";
/// Read bound for memory listings.
pub const MAX_MEMORY_LIMIT: u32 = 100;
/// Input caps (mirrors the portability test-query cap for Cypher text).
pub const MAX_CYPHER_LEN: usize = 20_000;
pub const MAX_TEXT_LEN: usize = 4_000;
pub const MAX_SUMMARY_LEN: usize = 2_000;

pub const DIALECT_RELATE: &str = "relate";
pub const DIALECT_AURA: &str = "aura";

pub const KIND_QUESTION: &str = "question";
pub const KIND_DECISION: &str = "decision";
pub const KIND_OPERATION: &str = "operation";

pub const RUN_REHEARSAL: &str = "rehearsal";
pub const RUN_OPERATION: &str = "operation";

pub const STATUS_PLANNED: &str = "planned";
pub const STATUS_PASSED: &str = "passed";
pub const STATUS_FAILED: &str = "failed";
pub const STATUS_APPROVED: &str = "approved";
pub const STATUS_EXECUTED: &str = "executed";

/// Memory store path for a project: `<data-dir>/projects/<id>/memory.rl`.
pub fn memory_store_path(data_dir: &Path, project_id: &relating_core::ProjectId) -> PathBuf {
    data_dir
        .join("projects")
        .join(project_id.to_string())
        .join(MEMORY_STORE_FILENAME)
}

pub fn ensure_memory_store(graph: &dyn GraphBackend, path: &Path) -> Result<(), MemoryError> {
    graph.ensure_store(path)?;
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryConcept {
    pub uid: String,
    pub name: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_ontology_id: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryQuery {
    pub uid: String,
    pub name: String,
    pub cypher: String,
    pub dialect: String,
    pub verified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_verified_at: Option<String>,
    pub use_count: i64,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryEpisode {
    pub uid: String,
    pub kind: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryRun {
    pub uid: String,
    pub kind: String,
    pub status: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_json: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ConceptInput {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub source_ontology_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct QueryInput {
    pub name: String,
    pub cypher: String,
    /// `relate` (default) or `aura`: which engine the statement is proven on.
    #[serde(default)]
    pub dialect: Option<String>,
    /// Concept uids this query addresses; every one must already exist.
    #[serde(default)]
    pub concepts: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EpisodeInput {
    /// `question`, `decision`, or `operation`.
    pub kind: String,
    pub summary: String,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub outcome: Option<String>,
    /// Query uid that answered this episode, when there is one.
    #[serde(default)]
    pub answered_by: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RunInput {
    /// `rehearsal` or `operation`. New runs always start `planned`.
    pub kind: String,
    pub summary: String,
    #[serde(default)]
    pub plan_json: Option<String>,
    /// Episode uid this run rehearses or executes, when there is one.
    #[serde(default)]
    pub about_episode: Option<String>,
}

fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339()
}

fn new_uid(prefix: &str) -> String {
    format!("{}-{}", prefix, uuid::Uuid::new_v4())
}

fn required_text(value: &str, field: &str, max: usize) -> Result<String, MemoryError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(MemoryError::Validation(format!(
            "'{}' cannot be empty",
            field
        )));
    }
    if trimmed.len() > max {
        return Err(MemoryError::Validation(format!(
            "'{}' exceeds {} characters",
            field, max
        )));
    }
    Ok(trimmed.to_string())
}

fn optional_text(
    value: Option<&str>,
    field: &str,
    max: usize,
) -> Result<Option<String>, MemoryError> {
    match value.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(trimmed) => {
            if trimmed.len() > max {
                return Err(MemoryError::Validation(format!(
                    "'{}' exceeds {} characters",
                    field, max
                )));
            }
            Ok(Some(trimmed.to_string()))
        }
    }
}

fn one_of(value: &str, field: &str, allowed: &[&str]) -> Result<String, MemoryError> {
    let normalized = value.trim().to_ascii_lowercase();
    if allowed.contains(&normalized.as_str()) {
        Ok(normalized)
    } else {
        Err(MemoryError::Validation(format!(
            "'{}' must be one of: {}",
            field,
            allowed.join(", ")
        )))
    }
}

fn node_props(
    row: &HashMap<String, serde_json::Value>,
) -> Result<&serde_json::Map<String, serde_json::Value>, MemoryError> {
    row.get("node")
        .and_then(|n| n.get("properties"))
        .and_then(|p| p.as_object())
        .ok_or_else(|| {
            MemoryError::Storage("Memory read did not return node properties".to_string())
        })
}

/// Read one memory node back after a write (writes return counts only).
fn read_node_props(
    graph: &dyn GraphBackend,
    path: &Path,
    label: &str,
    uid: &str,
) -> Result<serde_json::Map<String, serde_json::Value>, MemoryError> {
    let page = graph.execute_read(
        path,
        &format!("MATCH (n:`{}` {{uid: $uid}}) RETURN n AS node", label),
        HashMap::from([("uid".to_string(), serde_json::json!(uid))]),
        Some(1),
    )?;
    let row = page.rows.first().ok_or_else(|| {
        MemoryError::Storage(format!(
            "Memory write to {} '{}' did not persist",
            label, uid
        ))
    })?;
    Ok(node_props(row)?.clone())
}

fn get_string(
    props: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<String, MemoryError> {
    props
        .get(key)
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .ok_or_else(|| MemoryError::Storage(format!("Stored memory record lacks '{}'", key)))
}

fn get_optional_string(
    props: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Option<String> {
    props
        .get(key)
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn concept_from_props(
    props: &serde_json::Map<String, serde_json::Value>,
) -> Result<MemoryConcept, MemoryError> {
    Ok(MemoryConcept {
        uid: get_string(props, "uid")?,
        name: get_string(props, "name")?,
        description: props
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        source_ontology_id: get_optional_string(props, "source_ontology_id"),
        created_at: get_string(props, "created_at")?,
    })
}

fn query_from_props(
    props: &serde_json::Map<String, serde_json::Value>,
) -> Result<MemoryQuery, MemoryError> {
    Ok(MemoryQuery {
        uid: get_string(props, "uid")?,
        name: get_string(props, "name")?,
        cypher: get_string(props, "cypher")?,
        dialect: props
            .get("dialect")
            .and_then(|v| v.as_str())
            .unwrap_or(DIALECT_RELATE)
            .to_string(),
        verified: props
            .get("verified")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        last_verified_at: get_optional_string(props, "last_verified_at"),
        use_count: props.get("use_count").and_then(|v| v.as_i64()).unwrap_or(0),
        created_at: get_string(props, "created_at")?,
    })
}

fn episode_from_props(
    props: &serde_json::Map<String, serde_json::Value>,
) -> Result<MemoryEpisode, MemoryError> {
    Ok(MemoryEpisode {
        uid: get_string(props, "uid")?,
        kind: get_string(props, "kind")?,
        summary: get_string(props, "summary")?,
        detail: get_optional_string(props, "detail"),
        outcome: get_optional_string(props, "outcome"),
        created_at: get_string(props, "created_at")?,
    })
}

fn run_from_props(
    props: &serde_json::Map<String, serde_json::Value>,
) -> Result<MemoryRun, MemoryError> {
    Ok(MemoryRun {
        uid: get_string(props, "uid")?,
        kind: get_string(props, "kind")?,
        status: get_string(props, "status")?,
        summary: get_string(props, "summary")?,
        plan_json: get_optional_string(props, "plan_json"),
        created_at: get_string(props, "created_at")?,
    })
}

fn clamp_limit(limit: Option<u32>) -> u32 {
    limit.unwrap_or(25).clamp(1, MAX_MEMORY_LIMIT)
}

fn node_exists(
    graph: &dyn GraphBackend,
    path: &Path,
    label: &str,
    uid: &str,
) -> Result<bool, MemoryError> {
    let page = graph.execute_read(
        path,
        &format!("MATCH (n:`{}` {{uid: $uid}}) RETURN n.uid AS uid", label),
        HashMap::from([("uid".to_string(), serde_json::json!(uid))]),
        Some(1),
    )?;
    Ok(!page.rows.is_empty())
}

fn require_node(
    graph: &dyn GraphBackend,
    path: &Path,
    label: &str,
    uid: &str,
) -> Result<(), MemoryError> {
    if node_exists(graph, path, label, uid)? {
        Ok(())
    } else {
        Err(MemoryError::NotFound(format!(
            "{} '{}' does not exist",
            label, uid
        )))
    }
}

/// Record a learned business concept (idempotent on `uid` when supplied via
/// `ConceptInput` reuse; fresh inputs always mint a new uid).
pub fn record_concept(
    graph: &dyn GraphBackend,
    path: &Path,
    input: &ConceptInput,
) -> Result<MemoryConcept, MemoryError> {
    ensure_memory_store(graph, path)?;
    let name = required_text(&input.name, "name", MAX_SUMMARY_LEN)?;
    let description = optional_text(input.description.as_deref(), "description", MAX_TEXT_LEN)?
        .unwrap_or_default();
    let source_ontology_id = optional_text(
        input.source_ontology_id.as_deref(),
        "source_ontology_id",
        128,
    )?;
    let uid = new_uid("mc");
    graph.execute_write(
        path,
        "MERGE (c:MemoryConcept {uid: $uid}) ON CREATE SET c.name = $name, c.description = $description, c.source_ontology_id = $source, c.created_at = $now",
        HashMap::from([
            ("uid".to_string(), serde_json::json!(uid)),
            ("name".to_string(), serde_json::json!(name)),
            ("description".to_string(), serde_json::json!(description)),
            (
                "source".to_string(),
                source_ontology_id
                    .map(serde_json::Value::String)
                    .unwrap_or(serde_json::Value::Null),
            ),
            ("now".to_string(), serde_json::json!(now_rfc3339())),
        ]),
    )?;
    let props = read_node_props(graph, path, "MemoryConcept", &uid)?;
    concept_from_props(&props)
}

/// Record a proven Cypher statement and link it to its concepts. Every
/// concept uid must already exist; nothing is written when one is missing.
pub fn record_query(
    graph: &dyn GraphBackend,
    path: &Path,
    input: &QueryInput,
) -> Result<MemoryQuery, MemoryError> {
    ensure_memory_store(graph, path)?;
    let name = required_text(&input.name, "name", MAX_SUMMARY_LEN)?;
    let cypher = required_text(&input.cypher, "cypher", MAX_CYPHER_LEN)?;
    let dialect = one_of(
        input.dialect.as_deref().unwrap_or(DIALECT_RELATE),
        "dialect",
        &[DIALECT_RELATE, DIALECT_AURA],
    )?;
    for concept_uid in &input.concepts {
        require_node(graph, path, "MemoryConcept", concept_uid)?;
    }
    let uid = new_uid("mq");
    graph.execute_write(
        path,
        "MERGE (q:MemoryQuery {uid: $uid}) ON CREATE SET q.name = $name, q.cypher = $cypher, q.dialect = $dialect, q.verified = false, q.use_count = 0, q.created_at = $now",
        HashMap::from([
            ("uid".to_string(), serde_json::json!(uid)),
            ("name".to_string(), serde_json::json!(name)),
            ("cypher".to_string(), serde_json::json!(cypher)),
            ("dialect".to_string(), serde_json::json!(dialect)),
            ("now".to_string(), serde_json::json!(now_rfc3339())),
        ]),
    )?;
    let props = read_node_props(graph, path, "MemoryQuery", &uid)?;
    let query = query_from_props(&props)?;
    for concept_uid in &input.concepts {
        graph.execute_write(
            path,
            "MATCH (q:MemoryQuery {uid: $q}), (c:MemoryConcept {uid: $c}) MERGE (q)-[:ADDRESSES]->(c)",
            HashMap::from([
                ("q".to_string(), serde_json::json!(query.uid)),
                ("c".to_string(), serde_json::json!(concept_uid)),
            ]),
        )?;
    }
    Ok(query)
}

/// Mark a query verified (it ran successfully) and bump its use count.
pub fn verify_query(
    graph: &dyn GraphBackend,
    path: &Path,
    uid: &str,
) -> Result<MemoryQuery, MemoryError> {
    let current = get_query(graph, path, uid)?;
    graph.execute_write(
        path,
        "MATCH (q:MemoryQuery {uid: $uid}) SET q.verified = true, q.last_verified_at = $now, q.use_count = $count",
        HashMap::from([
            ("uid".to_string(), serde_json::json!(uid)),
            ("now".to_string(), serde_json::json!(now_rfc3339())),
            ("count".to_string(), serde_json::json!(current.use_count + 1)),
        ]),
    )?;
    get_query(graph, path, uid)
}

pub fn get_query(
    graph: &dyn GraphBackend,
    path: &Path,
    uid: &str,
) -> Result<MemoryQuery, MemoryError> {
    let page = graph.execute_read(
        path,
        "MATCH (q:MemoryQuery {uid: $uid}) RETURN q AS node",
        HashMap::from([("uid".to_string(), serde_json::json!(uid))]),
        Some(1),
    )?;
    let row = page
        .rows
        .first()
        .ok_or_else(|| MemoryError::NotFound(format!("MemoryQuery '{}' does not exist", uid)))?;
    query_from_props(node_props(row)?)
}

/// Proven queries for one concept: verified only, most-used first.
pub fn proven_queries_for_concept(
    graph: &dyn GraphBackend,
    path: &Path,
    concept_uid: &str,
    limit: Option<u32>,
) -> Result<Vec<MemoryQuery>, MemoryError> {
    require_node(graph, path, "MemoryConcept", concept_uid)?;
    let page = graph.execute_read(
        path,
        &format!(
            "MATCH (q:MemoryQuery)-[:ADDRESSES]->(c:MemoryConcept {{uid: $uid}}) WHERE q.verified = true RETURN q AS node ORDER BY q.use_count DESC LIMIT {}",
            clamp_limit(limit)
        ),
        HashMap::from([("uid".to_string(), serde_json::json!(concept_uid))]),
        None,
    )?;
    page.rows
        .iter()
        .map(|row| query_from_props(node_props(row)?))
        .collect()
}

pub fn list_concepts(
    graph: &dyn GraphBackend,
    path: &Path,
    limit: Option<u32>,
) -> Result<Vec<MemoryConcept>, MemoryError> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let page = graph.execute_read(
        path,
        &format!(
            "MATCH (c:MemoryConcept) RETURN c AS node ORDER BY c.created_at DESC LIMIT {}",
            clamp_limit(limit)
        ),
        HashMap::new(),
        None,
    )?;
    page.rows
        .iter()
        .map(|row| concept_from_props(node_props(row)?))
        .collect()
}

pub fn list_queries(
    graph: &dyn GraphBackend,
    path: &Path,
    verified_only: bool,
    limit: Option<u32>,
) -> Result<Vec<MemoryQuery>, MemoryError> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let filter = if verified_only {
        "WHERE q.verified = true "
    } else {
        ""
    };
    let page = graph.execute_read(
        path,
        &format!(
            "MATCH (q:MemoryQuery) {}RETURN q AS node ORDER BY q.created_at DESC LIMIT {}",
            filter,
            clamp_limit(limit)
        ),
        HashMap::new(),
        None,
    )?;
    page.rows
        .iter()
        .map(|row| query_from_props(node_props(row)?))
        .collect()
}

/// Record a question/decision/operation episode, optionally answered by a
/// proven query (which must already exist).
pub fn record_episode(
    graph: &dyn GraphBackend,
    path: &Path,
    input: &EpisodeInput,
) -> Result<MemoryEpisode, MemoryError> {
    ensure_memory_store(graph, path)?;
    let kind = one_of(
        &input.kind,
        "kind",
        &[KIND_QUESTION, KIND_DECISION, KIND_OPERATION],
    )?;
    let summary = required_text(&input.summary, "summary", MAX_SUMMARY_LEN)?;
    let detail = optional_text(input.detail.as_deref(), "detail", MAX_TEXT_LEN)?;
    let outcome = optional_text(input.outcome.as_deref(), "outcome", MAX_TEXT_LEN)?;
    if let Some(query_uid) = input.answered_by.as_deref() {
        require_node(graph, path, "MemoryQuery", query_uid)?;
    }
    let uid = new_uid("me");
    graph.execute_write(
        path,
        "MERGE (e:MemoryEpisode {uid: $uid}) ON CREATE SET e.kind = $kind, e.summary = $summary, e.detail = $detail, e.outcome = $outcome, e.created_at = $now",
        HashMap::from([
            ("uid".to_string(), serde_json::json!(uid)),
            ("kind".to_string(), serde_json::json!(kind)),
            ("summary".to_string(), serde_json::json!(summary)),
            (
                "detail".to_string(),
                detail.map(serde_json::Value::String).unwrap_or(serde_json::Value::Null),
            ),
            (
                "outcome".to_string(),
                outcome.map(serde_json::Value::String).unwrap_or(serde_json::Value::Null),
            ),
            ("now".to_string(), serde_json::json!(now_rfc3339())),
        ]),
    )?;
    let props = read_node_props(graph, path, "MemoryEpisode", &uid)?;
    let episode = episode_from_props(&props)?;
    if let Some(query_uid) = input.answered_by.as_deref() {
        graph.execute_write(
            path,
            "MATCH (e:MemoryEpisode {uid: $e}), (q:MemoryQuery {uid: $q}) MERGE (e)-[:ANSWERED_BY]->(q)",
            HashMap::from([
                ("e".to_string(), serde_json::json!(episode.uid)),
                ("q".to_string(), serde_json::json!(query_uid)),
            ]),
        )?;
    }
    Ok(episode)
}

pub fn recent_episodes(
    graph: &dyn GraphBackend,
    path: &Path,
    kind: Option<&str>,
    limit: Option<u32>,
) -> Result<Vec<MemoryEpisode>, MemoryError> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let normalized_kind = match kind {
        Some(k) => Some(one_of(
            k,
            "kind",
            &[KIND_QUESTION, KIND_DECISION, KIND_OPERATION],
        )?),
        None => None,
    };
    let (filter, params) = match normalized_kind {
        Some(k) => (
            "WHERE e.kind = $kind ".to_string(),
            HashMap::from([("kind".to_string(), serde_json::json!(k))]),
        ),
        None => ("".to_string(), HashMap::new()),
    };
    let page = graph.execute_read(
        path,
        &format!(
            "MATCH (e:MemoryEpisode) {}RETURN e AS node ORDER BY e.created_at DESC LIMIT {}",
            filter,
            clamp_limit(limit)
        ),
        params,
        None,
    )?;
    page.rows
        .iter()
        .map(|row| episode_from_props(node_props(row)?))
        .collect()
}

/// Record a rehearsal or governed-operation run. New runs always start
/// `planned`; terminal states arrive through [`update_run_status`].
pub fn record_run(
    graph: &dyn GraphBackend,
    path: &Path,
    input: &RunInput,
) -> Result<MemoryRun, MemoryError> {
    ensure_memory_store(graph, path)?;
    let kind = one_of(&input.kind, "kind", &[RUN_REHEARSAL, RUN_OPERATION])?;
    let summary = required_text(&input.summary, "summary", MAX_SUMMARY_LEN)?;
    let plan_json = optional_text(input.plan_json.as_deref(), "plan_json", MAX_CYPHER_LEN)?;
    if let Some(episode_uid) = input.about_episode.as_deref() {
        require_node(graph, path, "MemoryEpisode", episode_uid)?;
    }
    let uid = new_uid("mr");
    graph.execute_write(
        path,
        "MERGE (r:MemoryRun {uid: $uid}) ON CREATE SET r.kind = $kind, r.status = $status, r.summary = $summary, r.plan_json = $plan, r.created_at = $now",
        HashMap::from([
            ("uid".to_string(), serde_json::json!(uid)),
            ("kind".to_string(), serde_json::json!(kind)),
            ("status".to_string(), serde_json::json!(STATUS_PLANNED)),
            ("summary".to_string(), serde_json::json!(summary)),
            (
                "plan".to_string(),
                plan_json.map(serde_json::Value::String).unwrap_or(serde_json::Value::Null),
            ),
            ("now".to_string(), serde_json::json!(now_rfc3339())),
        ]),
    )?;
    let props = read_node_props(graph, path, "MemoryRun", &uid)?;
    let run = run_from_props(&props)?;
    if let Some(episode_uid) = input.about_episode.as_deref() {
        graph.execute_write(
            path,
            "MATCH (r:MemoryRun {uid: $r}), (e:MemoryEpisode {uid: $e}) MERGE (r)-[:ABOUT]->(e)",
            HashMap::from([
                ("r".to_string(), serde_json::json!(run.uid)),
                ("e".to_string(), serde_json::json!(episode_uid)),
            ]),
        )?;
    }
    Ok(run)
}

pub fn get_run(graph: &dyn GraphBackend, path: &Path, uid: &str) -> Result<MemoryRun, MemoryError> {
    let page = graph.execute_read(
        path,
        "MATCH (r:MemoryRun {uid: $uid}) RETURN r AS node",
        HashMap::from([("uid".to_string(), serde_json::json!(uid))]),
        Some(1),
    )?;
    let row = page
        .rows
        .first()
        .ok_or_else(|| MemoryError::NotFound(format!("MemoryRun '{}' does not exist", uid)))?;
    run_from_props(node_props(row)?)
}

pub fn update_run_status(
    graph: &dyn GraphBackend,
    path: &Path,
    uid: &str,
    status: &str,
) -> Result<MemoryRun, MemoryError> {
    let normalized = one_of(
        status,
        "status",
        &[
            STATUS_PLANNED,
            STATUS_PASSED,
            STATUS_FAILED,
            STATUS_APPROVED,
            STATUS_EXECUTED,
        ],
    )?;
    require_node(graph, path, "MemoryRun", uid)?;
    graph.execute_write(
        path,
        "MATCH (r:MemoryRun {uid: $uid}) SET r.status = $status",
        HashMap::from([
            ("uid".to_string(), serde_json::json!(uid)),
            ("status".to_string(), serde_json::json!(normalized)),
        ]),
    )?;
    get_run(graph, path, uid)
}

pub fn list_runs(
    graph: &dyn GraphBackend,
    path: &Path,
    status: Option<&str>,
    limit: Option<u32>,
) -> Result<Vec<MemoryRun>, MemoryError> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let normalized = match status {
        Some(s) => Some(one_of(
            s,
            "status",
            &[
                STATUS_PLANNED,
                STATUS_PASSED,
                STATUS_FAILED,
                STATUS_APPROVED,
                STATUS_EXECUTED,
            ],
        )?),
        None => None,
    };
    let (filter, params) = match normalized {
        Some(s) => (
            "WHERE r.status = $status ".to_string(),
            HashMap::from([("status".to_string(), serde_json::json!(s))]),
        ),
        None => ("".to_string(), HashMap::new()),
    };
    let page = graph.execute_read(
        path,
        &format!(
            "MATCH (r:MemoryRun) {}RETURN r AS node ORDER BY r.created_at DESC LIMIT {}",
            filter,
            clamp_limit(limit)
        ),
        params,
        None,
    )?;
    page.rows
        .iter()
        .map(|row| run_from_props(node_props(row)?))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use relating_graph::RelateBackend;

    fn test_store() -> (tempfile::TempDir, RelateBackend, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memory.rl");
        (dir, RelateBackend::new(), path)
    }

    fn concept_input(name: &str) -> ConceptInput {
        ConceptInput {
            name: name.to_string(),
            description: Some("A learned business concept".to_string()),
            source_ontology_id: None,
        }
    }

    #[test]
    fn test_concept_query_proven_flow() {
        let (_dir, backend, path) = test_store();
        let concept = record_concept(&backend, &path, &concept_input("CustomerOrder")).unwrap();
        assert!(concept.uid.starts_with("mc-"));
        assert_eq!(concept.name, "CustomerOrder");

        let query = record_query(
            &backend,
            &path,
            &QueryInput {
                name: "open orders".to_string(),
                cypher: "MATCH (o:Order) WHERE o.status = 'open' RETURN o".to_string(),
                dialect: None,
                concepts: vec![concept.uid.clone()],
            },
        )
        .unwrap();
        assert_eq!(query.dialect, DIALECT_RELATE);
        assert!(!query.verified);

        // Unverified queries are not proven yet.
        assert!(
            proven_queries_for_concept(&backend, &path, &concept.uid, None)
                .unwrap()
                .is_empty()
        );

        let verified = verify_query(&backend, &path, &query.uid).unwrap();
        assert!(verified.verified);
        assert_eq!(verified.use_count, 1);
        let verified = verify_query(&backend, &path, &query.uid).unwrap();
        assert_eq!(verified.use_count, 2);

        let proven = proven_queries_for_concept(&backend, &path, &concept.uid, None).unwrap();
        assert_eq!(proven.len(), 1);
        assert_eq!(proven[0].uid, query.uid);
    }

    #[test]
    fn test_episode_and_run_flow() {
        let (_dir, backend, path) = test_store();
        let query = record_query(
            &backend,
            &path,
            &QueryInput {
                name: "stock".to_string(),
                cypher: "MATCH (i:Inventory) RETURN i".to_string(),
                dialect: Some(DIALECT_AURA.to_string()),
                concepts: vec![],
            },
        )
        .unwrap();
        assert_eq!(query.dialect, DIALECT_AURA);

        let episode = record_episode(
            &backend,
            &path,
            &EpisodeInput {
                kind: KIND_QUESTION.to_string(),
                summary: "What is low on stock?".to_string(),
                detail: None,
                outcome: Some("3 SKUs flagged".to_string()),
                answered_by: Some(query.uid.clone()),
            },
        )
        .unwrap();
        assert_eq!(episode.kind, KIND_QUESTION);

        let episodes = recent_episodes(&backend, &path, Some(KIND_QUESTION), None).unwrap();
        assert_eq!(episodes.len(), 1);
        assert!(recent_episodes(&backend, &path, Some(KIND_DECISION), None)
            .unwrap()
            .is_empty());

        let run = record_run(
            &backend,
            &path,
            &RunInput {
                kind: RUN_REHEARSAL.to_string(),
                summary: "Rehearse reorder for flagged SKUs".to_string(),
                plan_json: Some(r#"{"skus":3}"#.to_string()),
                about_episode: Some(episode.uid.clone()),
            },
        )
        .unwrap();
        assert_eq!(run.status, STATUS_PLANNED);

        let run = update_run_status(&backend, &path, &run.uid, STATUS_PASSED).unwrap();
        assert_eq!(run.status, STATUS_PASSED);
        let filtered = list_runs(&backend, &path, Some(STATUS_PASSED), None).unwrap();
        assert_eq!(filtered.len(), 1);
        assert!(list_runs(&backend, &path, Some(STATUS_FAILED), None)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn test_unknown_links_and_bad_input_fail_without_writing() {
        let (_dir, backend, path) = test_store();

        // Unknown concept: the query is never written.
        let err = record_query(
            &backend,
            &path,
            &QueryInput {
                name: "orphan".to_string(),
                cypher: "MATCH (n) RETURN n".to_string(),
                dialect: None,
                concepts: vec!["mc-nope".to_string()],
            },
        )
        .unwrap_err();
        assert!(matches!(err, MemoryError::NotFound(_)), "{}", err);
        assert!(list_queries(&backend, &path, false, None)
            .unwrap()
            .is_empty());

        // Unknown query link on episodes.
        let err = record_episode(
            &backend,
            &path,
            &EpisodeInput {
                kind: KIND_QUESTION.to_string(),
                summary: "orphan episode".to_string(),
                detail: None,
                outcome: None,
                answered_by: Some("mq-nope".to_string()),
            },
        )
        .unwrap_err();
        assert!(matches!(err, MemoryError::NotFound(_)), "{}", err);

        // Bad enums and empty text.
        for bad in [
            EpisodeInput {
                kind: "rumor".to_string(),
                summary: "x".to_string(),
                detail: None,
                outcome: None,
                answered_by: None,
            },
            EpisodeInput {
                kind: KIND_QUESTION.to_string(),
                summary: "   ".to_string(),
                detail: None,
                outcome: None,
                answered_by: None,
            },
        ] {
            assert!(
                matches!(
                    record_episode(&backend, &path, &bad).unwrap_err(),
                    MemoryError::Validation(_)
                ),
                "{:?}",
                bad.kind
            );
        }
        assert!(matches!(
            record_run(
                &backend,
                &path,
                &RunInput {
                    kind: "daydream".to_string(),
                    summary: "x".to_string(),
                    plan_json: None,
                    about_episode: None,
                },
            )
            .unwrap_err(),
            MemoryError::Validation(_)
        ));
        assert!(matches!(
            update_run_status(&backend, &path, "mr-nope", STATUS_PASSED).unwrap_err(),
            MemoryError::NotFound(_)
        ));
        assert!(matches!(
            proven_queries_for_concept(&backend, &path, "mc-nope", None).unwrap_err(),
            MemoryError::NotFound(_)
        ));
    }

    #[test]
    fn test_memory_stores_are_isolated_and_list_missing_as_empty() {
        let (_dir, backend, path) = test_store();
        // Listing a store that was never created is empty, not an error.
        assert!(list_concepts(&backend, &path, None).unwrap().is_empty());

        record_concept(&backend, &path, &concept_input("A")).unwrap();
        let other = path.with_file_name("other-memory.rl");
        assert!(list_concepts(&backend, &other, None).unwrap().is_empty());
        assert_eq!(list_concepts(&backend, &path, None).unwrap().len(), 1);
    }

    #[test]
    fn test_memory_store_path_layout() {
        let id = relating_core::ProjectId::new();
        let path = memory_store_path(Path::new("/data"), &id);
        assert_eq!(
            path,
            Path::new("/data")
                .join("projects")
                .join(id.to_string())
                .join("memory.rl")
        );
    }
}
