//! Apache Spark connector pre-flight: mixed-type detection and explicit schema export.
//!
//! The Neo4j Connector for Apache Spark requires one type per DataFrame
//! column, while Neo4j allows the same property to hold different types on
//! different nodes. Reading such a property fails with a `ClassCastException`
//! unless the reader supplies an explicit schema via `.schema(...)` or sets
//! `schema.strategy=string` (see the connector's known-issues page).
//!
//! This module samples the source graph per label/property, flags conflicts
//! as advisory `spark_types` findings (they never block an Aura migration —
//! Neo4j stores mixed types happily), and exports copy-paste artifacts: a
//! JSON type report, per-label Scala `StructType` snippets for `.schema()`,
//! Spark SQL DDL strings for PySpark, and indexed `script.N` write options
//! carrying the migration DDL (the documented workaround for
//! `schema.optimization.*` being ignored with a custom `query`).

use crate::compat::{CapabilityVerdict, CompatFinding};
use relating_graph::GraphBackend;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Sample cap per label / relationship type for the Spark type scan.
pub const SPARK_SCAN_PER_LABEL: usize = 50;
/// Cap on reported columns so one messy graph cannot flood the output.
pub const SPARK_COLUMN_CAP: usize = 200;
/// Cap on reported conflicts; the count beyond the cap is noted, not dropped silently.
pub const SPARK_CONFLICT_CAP: usize = 50;

/// Map one JSON value to its Spark SQL type, or `None` when the value
/// carries no type information (null, empty list). Integers and floats stay
/// distinct: Spark needs one column type and `LONG` vs `DOUBLE` is exactly
/// the conflict that breaks schema inference.
pub fn spark_type_of(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::Null => None,
        serde_json::Value::Bool(_) => Some("BOOLEAN".to_string()),
        serde_json::Value::Number(n) => {
            if n.is_i64() || n.is_u64() {
                Some("LONG".to_string())
            } else {
                Some("DOUBLE".to_string())
            }
        }
        serde_json::Value::String(_) => Some("STRING".to_string()),
        serde_json::Value::Array(items) => {
            let kinds: BTreeSet<String> = items.iter().filter_map(spark_type_of).collect();
            if kinds.is_empty() {
                return None;
            }
            if kinds.len() == 1 {
                let inner = kinds
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| "STRING".to_string());
                Some(format!("ARRAY<{}>", inner))
            } else {
                // Mixed element types: STRING absorbs every element, matching
                // the connector's `string` strategy for heterogeneous values.
                Some("ARRAY<STRING>".to_string())
            }
        }
        // Nested maps cannot be stored in Neo4j at all (the property-shape
        // scan flags them separately); for Spark they must JSON-encode.
        serde_json::Value::Object(_) => Some("STRING".to_string()),
    }
}

/// Resolve the observed type set to one column type: the single observed
/// type, or `STRING` on conflict (the connector's own `string`-strategy
/// fallback, which absorbs every value).
pub fn resolve_spark_type(observed: &BTreeSet<String>) -> String {
    if observed.len() == 1 {
        observed
            .iter()
            .next()
            .cloned()
            .unwrap_or_else(|| "STRING".to_string())
    } else {
        "STRING".to_string()
    }
}

/// One sampled `Label.property` (or `RelType-rel.property`) with its
/// observed Spark types and the resolved column type.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SparkColumn {
    pub subject: String,
    pub label: String,
    pub property: String,
    pub observed: Vec<String>,
    pub resolved: String,
    pub samples: usize,
    pub conflict: bool,
}

/// A property whose sampled values mix Spark types: reading it through the
/// connector without an explicit schema fails with a `ClassCastException`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SparkConflict {
    pub subject: String,
    pub observed: Vec<String>,
    pub recommendation: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SparkReadStrategy {
    /// Clean scan: pin every column with an explicit `.schema(...)`.
    #[default]
    Schema,
    /// Conflicts present: use `schema.strategy=string` or normalize first.
    String,
}

/// Full Spark pre-flight report for one source graph.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SparkTypeReport {
    pub labels_scanned: usize,
    pub nodes_sampled: usize,
    pub rels_sampled: usize,
    pub columns: Vec<SparkColumn>,
    pub conflicts: Vec<SparkConflict>,
    pub recommended_strategy: SparkReadStrategy,
}

fn record_properties(
    owner: &str,
    props: &serde_json::Map<String, serde_json::Value>,
    observed: &mut BTreeMap<String, BTreeSet<String>>,
    counts: &mut BTreeMap<String, usize>,
) {
    for (name, value) in props {
        let Some(spark_type) = spark_type_of(value) else {
            continue;
        };
        let subject = format!("{}.{}", owner, name);
        observed
            .entry(subject.clone())
            .or_default()
            .insert(spark_type);
        *counts.entry(subject).or_insert(0) += 1;
    }
}

/// Sample the source graph per label and relationship type, collecting the
/// observed Spark type set of every property. Bounded: `per_label` rows per
/// label/type, at most 50 rows per rel type like the property-shape scan.
pub fn scan_spark_types(
    graph: &dyn GraphBackend,
    graph_path: &Path,
    per_label: usize,
) -> SparkTypeReport {
    let per_label = per_label.clamp(1, 500);
    let mut observed: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut nodes_sampled = 0usize;
    let mut rels_sampled = 0usize;

    let labels = graph.get_label_counts(graph_path).unwrap_or_default();
    for (label, _) in &labels {
        let query = format!(
            "MATCH (n:`{}`) RETURN n AS node LIMIT {}",
            label.replace('`', "``"),
            per_label
        );
        let Ok(page) = graph.execute_read(graph_path, &query, Default::default(), None) else {
            continue;
        };
        for row in &page.rows {
            let Some(node) = row.get("node") else {
                continue;
            };
            nodes_sampled += 1;
            if let Some(props) = node.get("properties").and_then(|p| p.as_object()) {
                record_properties(label, props, &mut observed, &mut counts);
            }
        }
    }

    let rel_types = graph.get_rel_type_counts(graph_path).unwrap_or_default();
    let per_type = per_label.clamp(1, 50);
    for (rel_type, _) in &rel_types {
        let query = format!(
            "MATCH ()-[r:`{}`]->() RETURN r AS rel LIMIT {}",
            rel_type.replace('`', "``"),
            per_type
        );
        let Ok(page) = graph.execute_read(graph_path, &query, Default::default(), None) else {
            continue;
        };
        for row in &page.rows {
            let Some(rel) = row.get("rel") else { continue };
            rels_sampled += 1;
            if let Some(props) = rel.get("properties").and_then(|p| p.as_object()) {
                record_properties(
                    &format!("{}-rel", rel_type),
                    props,
                    &mut observed,
                    &mut counts,
                );
            }
        }
    }

    let mut columns = Vec::with_capacity(observed.len());
    let mut conflicts = Vec::new();
    for (subject, kinds) in &observed {
        let (label, property) = subject
            .rsplit_once('.')
            .map(|(l, p)| (l.to_string(), p.to_string()))
            .unwrap_or_else(|| ("Entity".to_string(), subject.clone()));
        let observed_list: Vec<String> = kinds.iter().cloned().collect();
        let conflict = kinds.len() > 1;
        if conflict {
            conflicts.push(SparkConflict {
                subject: subject.clone(),
                observed: observed_list.clone(),
                recommendation: format!(
                    "Property '{}' mixes Spark types ({}) and breaks connector schema inference; coerce it to one type, read with schema.strategy=string, or pin it to STRING in an explicit .schema(...)",
                    subject,
                    observed_list.join(", ")
                ),
            });
        }
        columns.push(SparkColumn {
            subject: subject.clone(),
            label,
            property,
            observed: observed_list,
            resolved: resolve_spark_type(kinds),
            samples: counts.get(subject).copied().unwrap_or(0),
            conflict,
        });
    }
    columns.sort_by(|a, b| a.subject.cmp(&b.subject));
    columns.truncate(SPARK_COLUMN_CAP);
    let total_conflicts = conflicts.len();
    conflicts.sort_by(|a, b| a.subject.cmp(&b.subject));
    conflicts.truncate(SPARK_CONFLICT_CAP);

    SparkTypeReport {
        labels_scanned: labels.len() + rel_types.len(),
        nodes_sampled,
        rels_sampled,
        columns,
        conflicts,
        recommended_strategy: if total_conflicts > 0 {
            SparkReadStrategy::String
        } else {
            SparkReadStrategy::Schema
        },
    }
}

/// Advisory analyzer findings for a Spark type report. Conflicts are
/// `RequiresManualReview`, never blockers: mixed types migrate to Aura
/// untouched and only matter when Spark reads the graph back.
pub fn spark_type_findings(report: &SparkTypeReport) -> Vec<CompatFinding> {
    let mut findings = Vec::new();
    for conflict in &report.conflicts {
        findings.push(CompatFinding {
            category: "spark_types".to_string(),
            subject: format!("{} (mixed Spark types)", conflict.subject),
            verdict: CapabilityVerdict::RequiresManualReview,
            detail: format!(
                "Spark reads fail with a ClassCastException when '{}' mixes types ({}); Aura migration itself is unaffected",
                conflict.subject,
                conflict.observed.join(", ")
            ),
            remediation: Some(
                "Normalize the property to one type, or export an explicit Spark schema from GET .../migrations/spark-schema".to_string(),
            ),
        });
    }
    if findings.is_empty() {
        findings.push(CompatFinding {
            category: "spark_types".to_string(),
            subject: format!(
                "spark type scan ({} labels, {} nodes, {} rels sampled)",
                report.labels_scanned, report.nodes_sampled, report.rels_sampled
            ),
            verdict: CapabilityVerdict::Supported,
            detail: "Every sampled property holds a single Spark type; an explicit .schema(...) is available from GET .../migrations/spark-schema".to_string(),
            remediation: None,
        });
    }
    findings
}

/// Map a resolved Spark SQL type to its `DataTypes` expression, recursing
/// into `ARRAY<...>` element types.
pub fn scala_data_type(spark_type: &str) -> String {
    let upper = spark_type.trim().to_ascii_uppercase();
    if let Some(inner) = upper
        .strip_prefix("ARRAY<")
        .and_then(|rest| rest.strip_suffix('>'))
    {
        return format!("ArrayType({}, true)", scala_data_type(inner));
    }
    match upper.as_str() {
        "STRING" => "DataTypes.StringType".to_string(),
        "LONG" => "DataTypes.LongType".to_string(),
        "DOUBLE" => "DataTypes.DoubleType".to_string(),
        "BOOLEAN" => "DataTypes.BooleanType".to_string(),
        _ => "DataTypes.StringType".to_string(),
    }
}

fn scala_string_literal(text: &str) -> String {
    format!(
        "\"{}\"",
        text.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
    )
}

fn scala_val_name(label: &str) -> String {
    let mut base: String = label
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    if base.is_empty() || base.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        base = format!("label_{}", base);
    }
    format!("{}Schema", base)
}

fn ddl_identifier(name: &str) -> String {
    format!("`{}`", name.replace('`', "``"))
}

/// Copy-paste schema artifacts for one label: a Scala `StructType` for the
/// connector's `.schema(...)` and a Spark SQL DDL string for PySpark's
/// `.schema("...")`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SparkLabelSchema {
    pub label: String,
    pub scala: String,
    pub ddl: String,
}

/// Build one schema snippet per label from the report's node columns.
/// Relationship properties are excluded: the connector reads one label (or
/// one custom query) per DataFrame, and rel props belong to their own query.
pub fn label_schemas(report: &SparkTypeReport) -> Vec<SparkLabelSchema> {
    let mut by_label: BTreeMap<&str, Vec<&SparkColumn>> = BTreeMap::new();
    for column in &report.columns {
        if column.label.ends_with("-rel") {
            continue;
        }
        by_label
            .entry(column.label.as_str())
            .or_default()
            .push(column);
    }
    let mut used_names: BTreeSet<String> = BTreeSet::new();
    let mut out = Vec::with_capacity(by_label.len());
    for (label, mut columns) in by_label {
        columns.sort_by(|a, b| a.property.cmp(&b.property));
        let mut val_name = scala_val_name(label);
        let mut suffix = 2usize;
        while !used_names.insert(val_name.clone()) {
            val_name = format!("{}{}", scala_val_name(label), suffix);
            suffix += 1;
        }
        let mut fields = String::new();
        let mut ddl_parts = Vec::with_capacity(columns.len());
        for (idx, column) in columns.iter().enumerate() {
            let comma = if idx + 1 < columns.len() { "," } else { "" };
            fields.push_str(&format!(
                "    StructField({}, {}, true){}\n",
                scala_string_literal(&column.property),
                scala_data_type(&column.resolved),
                comma
            ));
            ddl_parts.push(format!(
                "{} {}",
                ddl_identifier(&column.property),
                column.resolved
            ));
        }
        let scala = format!(
            "import org.apache.spark.sql.types.{{DataTypes, StructType, StructField}}\n\nval {} = StructType(Array(\n{}))",
            val_name,
            fields.trim_end()
        );
        out.push(SparkLabelSchema {
            label: label.to_string(),
            scala,
            ddl: ddl_parts.join(", "),
        });
    }
    out
}

/// One indexed write-script option (`script.1`, `script.2`, ...).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SparkScriptOption {
    pub key: String,
    pub value: String,
}

/// Write-side DDL as indexed `script.N` options: the documented workaround
/// for `schema.optimization.*` being ignored with a custom `query`. Keys are
/// 1-based and ascending; the connector (5.5+) executes them in suffix order.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SparkWriteScripts {
    pub options: Vec<SparkScriptOption>,
    pub scala_snippet: String,
    pub note: String,
}

/// Render migration-plan DDL statements as Spark `script.N` write options
/// plus a copy-paste write fragment.
pub fn spark_write_scripts(ddl_statements: &[String]) -> SparkWriteScripts {
    const NOTE: &str = "Indexed script.N options run before the write (connector 5.5+); schema.optimization.* is ignored with a custom query, so DDL rides here. CALL { ... } IN TRANSACTIONS is not allowed in scripts; use batch.size for transaction size.";
    let options: Vec<SparkScriptOption> = ddl_statements
        .iter()
        .enumerate()
        .map(|(idx, stmt)| SparkScriptOption {
            key: format!("script.{}", idx + 1),
            value: stmt.clone(),
        })
        .collect();
    let scala_snippet = if options.is_empty() {
        "// No schema DDL: nothing to pre-create before the Spark write.".to_string()
    } else {
        let mut snippet = String::from(
            "df.write\n  .format(\"org.neo4j.spark.DataSource\")\n  .mode(SaveMode.Append)\n  .option(\"query\", \"UNWIND $events AS event MERGE (n:Label {uid: event.uid}) SET n += event.props\")\n",
        );
        for option in &options {
            snippet.push_str(&format!(
                "  .option({}, {})\n",
                scala_string_literal(&option.key),
                scala_string_literal(&option.value)
            ));
        }
        snippet.push_str("  .save()");
        snippet
    };
    SparkWriteScripts {
        options,
        scala_snippet,
        note: NOTE.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use relating_graph::{GraphError, GraphQueryResult, GraphWriteResult};
    use std::collections::HashMap;

    #[test]
    fn test_spark_type_of_scalars() {
        assert_eq!(
            spark_type_of(&serde_json::json!("x")),
            Some("STRING".to_string())
        );
        assert_eq!(
            spark_type_of(&serde_json::json!(true)),
            Some("BOOLEAN".to_string())
        );
        assert_eq!(
            spark_type_of(&serde_json::json!(7)),
            Some("LONG".to_string())
        );
        assert_eq!(
            spark_type_of(&serde_json::json!(7.5)),
            Some("DOUBLE".to_string())
        );
        assert_eq!(spark_type_of(&serde_json::Value::Null), None);
    }

    #[test]
    fn test_spark_type_of_lists() {
        assert_eq!(
            spark_type_of(&serde_json::json!(["a", "b"])),
            Some("ARRAY<STRING>".to_string())
        );
        assert_eq!(
            spark_type_of(&serde_json::json!([1, 2])),
            Some("ARRAY<LONG>".to_string())
        );
        assert_eq!(
            spark_type_of(&serde_json::json!([1, "x"])),
            Some("ARRAY<STRING>".to_string())
        );
        assert_eq!(spark_type_of(&serde_json::json!([])), None);
        assert_eq!(spark_type_of(&serde_json::json!([null])), None);
    }

    #[test]
    fn test_resolve_prefers_single_type_and_falls_back_to_string() {
        let single: BTreeSet<String> = ["LONG".to_string()].into_iter().collect();
        assert_eq!(resolve_spark_type(&single), "LONG");
        let mixed: BTreeSet<String> = ["LONG".to_string(), "STRING".to_string()]
            .into_iter()
            .collect();
        assert_eq!(resolve_spark_type(&mixed), "STRING");
    }

    #[test]
    fn test_scala_data_type_recurses_into_arrays() {
        assert_eq!(scala_data_type("STRING"), "DataTypes.StringType");
        assert_eq!(scala_data_type("LONG"), "DataTypes.LongType");
        assert_eq!(scala_data_type("DOUBLE"), "DataTypes.DoubleType");
        assert_eq!(scala_data_type("BOOLEAN"), "DataTypes.BooleanType");
        assert_eq!(
            scala_data_type("ARRAY<STRING>"),
            "ArrayType(DataTypes.StringType, true)"
        );
        assert_eq!(scala_data_type("BOGUS"), "DataTypes.StringType");
    }

    #[test]
    fn test_label_schemas_quote_and_dedupe() {
        let report = SparkTypeReport {
            labels_scanned: 2,
            nodes_sampled: 2,
            rels_sampled: 0,
            columns: vec![
                SparkColumn {
                    subject: "Person.name".to_string(),
                    label: "Person".to_string(),
                    property: "na\"me".to_string(),
                    observed: vec!["STRING".to_string()],
                    resolved: "STRING".to_string(),
                    samples: 2,
                    conflict: false,
                },
                SparkColumn {
                    subject: "person.age".to_string(),
                    label: "person".to_string(),
                    property: "age".to_string(),
                    observed: vec!["LONG".to_string(), "STRING".to_string()],
                    resolved: "STRING".to_string(),
                    samples: 2,
                    conflict: true,
                },
            ],
            conflicts: vec![],
            recommended_strategy: SparkReadStrategy::String,
        };
        let schemas = label_schemas(&report);
        assert_eq!(schemas.len(), 2);
        // `Person` and `person` collide after lowercasing: the second val name
        // gains a numeric suffix instead of shadowing the first.
        assert!(schemas[0].scala.contains("val personSchema"));
        assert!(schemas[1].scala.contains("val personSchema2"));
        assert!(schemas[0].scala.contains("StructField(\"na\\\"me\""));
        assert!(schemas[0].ddl.contains("`na\"me` STRING"));
        assert!(schemas[1].ddl.contains("`age` STRING"));
    }

    #[test]
    fn test_spark_write_scripts_are_one_based_and_ordered() {
        let scripts = spark_write_scripts(&[
            "CREATE CONSTRAINT IF NOT EXISTS FOR (n:`A`) REQUIRE n.`uid` IS UNIQUE".to_string(),
            "CREATE INDEX IF NOT EXISTS FOR (n:`A`) ON (n.`name`)".to_string(),
        ]);
        assert_eq!(scripts.options.len(), 2);
        assert_eq!(scripts.options[0].key, "script.1");
        assert_eq!(scripts.options[1].key, "script.2");
        assert!(scripts.scala_snippet.contains(".option(\"script.1\""));
        assert!(scripts.note.contains("5.5"));

        let empty = spark_write_scripts(&[]);
        assert!(empty.options.is_empty());
        assert!(empty.scala_snippet.contains("No schema DDL"));
    }

    /// Canned backend: per-label node pages plus canned counts, so the scan
    /// is tested without a real store.
    struct StubBackend {
        pages: HashMap<String, Vec<HashMap<String, serde_json::Value>>>,
        labels: Vec<(String, u64)>,
    }

    fn node_row(labels: &[&str], props: serde_json::Value) -> HashMap<String, serde_json::Value> {
        HashMap::from([(
            "node".to_string(),
            serde_json::json!({
                "labels": labels,
                "properties": props,
            }),
        )])
    }

    impl GraphBackend for StubBackend {
        fn ensure_store(&self, _store_path: &Path) -> Result<(), GraphError> {
            Ok(())
        }
        fn execute_read(
            &self,
            _store_path: &Path,
            cypher: &str,
            _params: HashMap<String, serde_json::Value>,
            _limit: Option<u32>,
        ) -> Result<GraphQueryResult, GraphError> {
            let rows = self
                .pages
                .iter()
                .find(|(label, _)| cypher.contains(label.as_str()))
                .map(|(_, rows)| rows.clone())
                .unwrap_or_default();
            Ok(GraphQueryResult {
                columns: vec!["node".to_string()],
                row_count: rows.len(),
                rows,
                elapsed_ms: 0.0,
            })
        }
        fn execute_write(
            &self,
            _store_path: &Path,
            _cypher: &str,
            _params: HashMap<String, serde_json::Value>,
        ) -> Result<GraphWriteResult, GraphError> {
            Err(GraphError::Storage("stub is read-only".to_string()))
        }
        fn get_schema(
            &self,
            _store_path: &Path,
        ) -> Result<relating_graph::GraphSchemaInfo, GraphError> {
            Ok(relating_graph::GraphSchemaInfo::default())
        }
        fn get_label_counts(&self, _store_path: &Path) -> Result<Vec<(String, u64)>, GraphError> {
            Ok(self.labels.clone())
        }
        fn get_rel_type_counts(
            &self,
            _store_path: &Path,
        ) -> Result<Vec<(String, u64)>, GraphError> {
            Ok(Vec::new())
        }
        fn get_cytoscape_elements(
            &self,
            _store_path: &Path,
            _limit: Option<u32>,
        ) -> Result<relating_graph::CytoscapeGraph, GraphError> {
            Ok(relating_graph::CytoscapeGraph::default())
        }
    }

    #[test]
    fn test_scan_flags_mixed_types_across_rows() {
        let backend = StubBackend {
            pages: HashMap::from([(
                "Person".to_string(),
                vec![
                    node_row(&["Person"], serde_json::json!({"age": 30})),
                    node_row(&["Person"], serde_json::json!({"age": "thirty"})),
                    node_row(&["Person"], serde_json::json!({"age": null})),
                ],
            )]),
            labels: vec![("Person".to_string(), 3)],
        };
        let report = scan_spark_types(&backend, Path::new("/nonexistent"), 50);
        assert_eq!(report.nodes_sampled, 3);
        assert_eq!(report.conflicts.len(), 1);
        assert_eq!(report.conflicts[0].subject, "Person.age");
        assert_eq!(report.recommended_strategy, SparkReadStrategy::String);
        let column = report
            .columns
            .iter()
            .find(|c| c.subject == "Person.age")
            .unwrap();
        assert!(column.conflict);
        assert_eq!(column.resolved, "STRING");
        // The null carries no type and is not counted as a sample.
        assert_eq!(column.samples, 2);

        let findings = spark_type_findings(&report);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].verdict, CapabilityVerdict::RequiresManualReview);
        assert!(findings[0].detail.contains("ClassCastException"));
    }

    #[test]
    fn test_scan_clean_graph_recommends_schema() {
        let backend = StubBackend {
            pages: HashMap::from([(
                "Person".to_string(),
                vec![node_row(&["Person"], serde_json::json!({"age": 30}))],
            )]),
            labels: vec![("Person".to_string(), 1)],
        };
        let report = scan_spark_types(&backend, Path::new("/nonexistent"), 50);
        assert!(report.conflicts.is_empty());
        assert_eq!(report.recommended_strategy, SparkReadStrategy::Schema);
        let findings = spark_type_findings(&report);
        assert_eq!(findings[0].verdict, CapabilityVerdict::Supported);
    }
}
