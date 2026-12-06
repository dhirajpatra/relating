use regex::Regex;
use std::sync::OnceLock;

fn periodic_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)USING\s+PERIODIC\s+COMMIT\s*(\d+)?\s*").expect("valid regex")
    })
}

fn legacy_constraint_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)CREATE\s+CONSTRAINT\s+(?:IF\s+NOT\s+EXISTS\s+)?ON\s*\(\s*\w+\s*:\s*(`?\w+`?)\s*\)\s*ASSERT\s+\w+\s*\.\s*(`?\w+`?)\s+IS\s+UNIQUE",
        )
        .expect("valid regex")
    })
}

/// Rewrite `USING PERIODIC COMMIT` into an explicit UNWIND batch pattern.
/// Returns explanatory text with the corrected candidate.
pub fn rewrite_periodic_commit(query: &str) -> String {
    let stripped = periodic_re().replace(query, "").trim().to_string();
    format!(
        "Remove USING PERIODIC COMMIT and batch explicitly, e.g.:\nUNWIND $batch AS row\n{}",
        stripped
    )
}

/// Rewrite legacy `ASSERT ... IS UNIQUE` constraints to Neo4j 5 `REQUIRE`.
/// Returns None when the pattern does not match.
pub fn rewrite_legacy_constraint(query: &str) -> Option<String> {
    let caps = legacy_constraint_re().captures(query)?;
    let label = caps.get(1)?.as_str();
    let prop = caps.get(2)?.as_str();
    Some(format!(
        "CREATE CONSTRAINT IF NOT EXISTS FOR (n:{}) REQUIRE n.{} IS UNIQUE",
        label.trim_matches('`'),
        prop.trim_matches('`')
    ))
}

/// Suggest the `stream` variant of a GDS `write`/`mutate` procedure: the
/// Spark connector rejects those modes in read queries, so callers must
/// stream, join in Spark, and write the results back. Returns None for
/// procedures that are already stream-safe (or not GDS at all).
pub fn suggest_gds_stream(procedure: &str) -> Option<String> {
    let trimmed = procedure.trim().trim_end_matches(';');
    if !trimmed.to_ascii_lowercase().starts_with("gds.") {
        return None;
    }
    let mut segments: Vec<&str> = trimmed.split('.').collect();
    let last = segments.last()?.to_ascii_lowercase();
    if last != "write" && last != "mutate" {
        return None;
    }
    segments.pop();
    segments.push("stream");
    Some(format!(
        "Rewrite to stream mode (`{}`), join the result in Spark, and write it back with the connector — GDS write/mutate modes are rejected in connector read queries and GDS reads support a single partition only",
        segments.join(".")
    ))
}

/// True for GDS in-memory projection constructors (`gds.graph.create*` and
/// `gds.graph.project*`): the Spark connector runs the query twice (schema
/// inference plus fetch), so the second run fails with "already exists".
pub fn is_gds_projection(procedure: &str) -> bool {
    let mut segments = procedure.trim().split('.');
    matches!(
        (
            segments.next().map(str::to_ascii_lowercase),
            segments.next().map(str::to_ascii_lowercase),
            segments.next().map(str::to_ascii_lowercase),
        ),
        (Some(a), Some(b), Some(c))
            if a == "gds" && b == "graph" && (c == "create" || c == "project")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_periodic_rewrite_suggests_unwind() {
        let out = rewrite_periodic_commit(
            "USING PERIODIC COMMIT 500 LOAD CSV FROM 'file:///x.csv' AS row CREATE (n:N)",
        );
        assert!(out.contains("UNWIND $batch AS row"));
        let candidate = out.split("e.g.:\n").nth(1).unwrap_or("");
        assert!(!candidate.contains("PERIODIC"));
        assert!(candidate.contains("LOAD CSV"));
    }

    #[test]
    fn test_legacy_constraint_rewrite() {
        let out =
            rewrite_legacy_constraint("CREATE CONSTRAINT ON (n:Person) ASSERT n.uid IS UNIQUE")
                .unwrap();
        assert_eq!(
            out,
            "CREATE CONSTRAINT IF NOT EXISTS FOR (n:Person) REQUIRE n.uid IS UNIQUE"
        );
    }

    #[test]
    fn test_legacy_rewrite_rejects_non_match() {
        assert!(rewrite_legacy_constraint("MATCH (n) RETURN n").is_none());
    }

    #[test]
    fn test_gds_stream_suggestion() {
        let out = suggest_gds_stream("gds.pageRank.write").unwrap();
        assert!(out.contains("gds.pageRank.stream"), "{}", out);
        assert!(out.contains("single partition"), "{}", out);
        let out = suggest_gds_stream("gds.louvain.mutate").unwrap();
        assert!(out.contains("gds.louvain.stream"), "{}", out);
        assert!(suggest_gds_stream("gds.pageRank.stream").is_none());
        assert!(suggest_gds_stream("gds.graph.project").is_none());
        assert!(suggest_gds_stream("apoc.meta.schema").is_none());
    }

    #[test]
    fn test_gds_projection_detection() {
        for proc in [
            "gds.graph.project",
            "gds.graph.create",
            "gds.graph.create.cypher",
            "GDS.GRAPH.PROJECT",
        ] {
            assert!(is_gds_projection(proc), "{}", proc);
        }
        for proc in [
            "gds.pageRank.stream",
            "gds.graph.exists",
            "gds.graph.drop",
            "apoc.meta.schema",
            "db.labels",
        ] {
            assert!(!is_gds_projection(proc), "{}", proc);
        }
    }
}
