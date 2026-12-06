//! Lakehouse file sources: CSV / JSON / JSONL exports in one directory.
//!
//! The zero-dependency bridge from data lakes to Relate: point at a directory
//! of lake exports (Spark `df.write.csv/json` output, Delta dump files,
//! vendor drops), sync them through the standard extract-and-load pipeline,
//! and migrate the resulting graph to Aura. Files read in sorted filename
//! order; the high-water filename is the incremental watermark, so
//! date-partitioned drops (`events-2026-01-01.csv`, ...) sync incrementally
//! with zero configuration.

use crate::error::ConnectorError;
use crate::mapping::RowMap;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LakehouseConfig {
    /// Directory holding lake files (absolute recommended). Flat layout
    /// only: subdirectories such as Hive `year=.../` partitions are not
    /// descended into — point at one partition directory per connector.
    pub path: String,
    /// Extension filter (case-insensitive). Default: csv, json, jsonl.
    #[serde(default)]
    pub formats: Option<Vec<String>>,
    /// Max files per sync. Default 100, at most 1000.
    #[serde(default)]
    pub max_files: Option<usize>,
    /// Max rows read per file; longer files truncate with a flag.
    /// Default 10_000, at most 100_000.
    #[serde(default)]
    pub max_rows_per_file: Option<usize>,
}

pub const DEFAULT_FORMATS: &[&str] = &["csv", "json", "jsonl"];
pub const DEFAULT_MAX_FILES: usize = 100;
pub const MAX_MAX_FILES: usize = 1000;
pub const DEFAULT_MAX_ROWS_PER_FILE: usize = 10_000;
pub const MAX_MAX_ROWS_PER_FILE: usize = 100_000;

impl LakehouseConfig {
    pub fn effective_formats(&self) -> Vec<String> {
        match self.formats.as_ref().filter(|f| !f.is_empty()) {
            Some(formats) => formats.iter().map(|f| f.to_ascii_lowercase()).collect(),
            None => DEFAULT_FORMATS.iter().map(|s| s.to_string()).collect(),
        }
    }

    pub fn effective_max_files(&self) -> usize {
        self.max_files
            .unwrap_or(DEFAULT_MAX_FILES)
            .clamp(1, MAX_MAX_FILES)
    }

    pub fn effective_max_rows_per_file(&self) -> usize {
        self.max_rows_per_file
            .unwrap_or(DEFAULT_MAX_ROWS_PER_FILE)
            .clamp(1, MAX_MAX_ROWS_PER_FILE)
    }

    pub fn validate(&self) -> Result<(), ConnectorError> {
        if self.path.trim().is_empty() {
            return Err(ConnectorError::Config(
                "lakehouse sources need a directory path".to_string(),
            ));
        }
        if let Some(formats) = self.formats.as_ref() {
            if formats.is_empty() {
                return Err(ConnectorError::Config(
                    "lakehouse formats cannot be an empty list".to_string(),
                ));
            }
            for format in formats {
                if !DEFAULT_FORMATS.contains(&format.trim().to_ascii_lowercase().as_str()) {
                    return Err(ConnectorError::Config(format!(
                        "Unknown lakehouse format '{}': use csv, json, or jsonl",
                        format
                    )));
                }
            }
        }
        if self.max_files.is_some_and(|n| n == 0 || n > MAX_MAX_FILES) {
            return Err(ConnectorError::Config(format!(
                "lakehouse max_files must be between 1 and {}",
                MAX_MAX_FILES
            )));
        }
        if self
            .max_rows_per_file
            .is_some_and(|n| n == 0 || n > MAX_MAX_ROWS_PER_FILE)
        {
            return Err(ConnectorError::Config(format!(
                "lakehouse max_rows_per_file must be between 1 and {}",
                MAX_MAX_ROWS_PER_FILE
            )));
        }
        // Fail fast on a bad directory: misconfigured paths 400 at create
        // time, never at 2am sync.
        if !std::path::Path::new(self.path.trim()).is_dir() {
            return Err(ConnectorError::Config(format!(
                "lakehouse path '{}' is not a readable directory",
                self.path.trim()
            )));
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct LakehouseFetch {
    pub rows: Vec<RowMap>,
    pub files_read: Vec<String>,
    pub new_watermark: Option<String>,
    pub truncated: bool,
}

fn config_error(file: &str, reason: impl std::fmt::Display) -> ConnectorError {
    ConnectorError::Config(format!("{}: {}", file, reason))
}

/// Coerce one CSV field: empty to null, then integer, float, boolean,
/// falling back to the raw string.
fn csv_value(field: &str) -> serde_json::Value {
    let trimmed = field.trim();
    if trimmed.is_empty() {
        return serde_json::Value::Null;
    }
    if let Ok(n) = trimmed.parse::<i64>() {
        return n.into();
    }
    if let Ok(f) = trimmed.parse::<f64>() {
        return serde_json::json!(f);
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "true" => return serde_json::Value::Bool(true),
        "false" => return serde_json::Value::Bool(false),
        _ => {}
    }
    serde_json::Value::String(field.to_string())
}

fn object_to_row(file: &str, value: serde_json::Value) -> Result<RowMap, ConnectorError> {
    match value {
        serde_json::Value::Object(map) => Ok(map.into_iter().collect()),
        other => Err(config_error(
            file,
            format!(
                "expected a JSON object per row, found {}",
                match other {
                    serde_json::Value::Null => "null",
                    serde_json::Value::Bool(_) => "boolean",
                    serde_json::Value::Number(_) => "number",
                    serde_json::Value::String(_) => "string",
                    serde_json::Value::Array(_) => "array",
                    serde_json::Value::Object(_) => "object",
                }
            ),
        )),
    }
}

fn read_csv_file(
    path: &std::path::Path,
    file: &str,
    row_cap: usize,
    rows: &mut Vec<RowMap>,
    truncated: &mut bool,
) -> Result<(), ConnectorError> {
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(true)
        .from_path(path)
        .map_err(|e| config_error(file, format!("cannot read CSV: {}", e)))?;
    let headers = reader
        .headers()
        .map_err(|e| config_error(file, format!("cannot read CSV headers: {}", e)))?
        .clone();
    for record in reader.records() {
        let record = record.map_err(|e| config_error(file, format!("bad CSV record: {}", e)))?;
        if rows.len() >= row_cap {
            *truncated = true;
            break;
        }
        let mut map = HashMap::with_capacity(headers.len());
        for (header, field) in headers.iter().zip(record.iter()) {
            map.insert(header.to_string(), csv_value(field));
        }
        rows.push(map);
    }
    Ok(())
}

fn read_json_file(
    path: &std::path::Path,
    file: &str,
    row_cap: usize,
    rows: &mut Vec<RowMap>,
    truncated: &mut bool,
) -> Result<(), ConnectorError> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| config_error(file, format!("cannot read file: {}", e)))?;
    let value: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| config_error(file, format!("invalid JSON: {}", e)))?;
    let items = match value {
        serde_json::Value::Array(items) => items,
        serde_json::Value::Object(_) => vec![value],
        _ => {
            return Err(config_error(
                file,
                "JSON files must hold an object or an array of objects",
            ));
        }
    };
    for item in items {
        if rows.len() >= row_cap {
            *truncated = true;
            break;
        }
        rows.push(object_to_row(file, item)?);
    }
    Ok(())
}

fn read_jsonl_file(
    path: &std::path::Path,
    file: &str,
    row_cap: usize,
    rows: &mut Vec<RowMap>,
    truncated: &mut bool,
) -> Result<(), ConnectorError> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| config_error(file, format!("cannot read file: {}", e)))?;
    for (line_no, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        if rows.len() >= row_cap {
            *truncated = true;
            break;
        }
        let value: serde_json::Value = serde_json::from_str(line).map_err(|e| {
            config_error(file, format!("invalid JSON on line {}: {}", line_no + 1, e))
        })?;
        rows.push(object_to_row(file, value)?);
    }
    Ok(())
}

/// List candidate lake files: regular files (no symlinks, no subdirs) with a
/// configured extension and a filename past the watermark, oldest first.
fn list_files(
    config: &LakehouseConfig,
    watermark: Option<&str>,
) -> Result<Vec<(String, std::path::PathBuf)>, ConnectorError> {
    let formats = config.effective_formats();
    let dir = std::path::Path::new(config.path.trim());
    let entries = std::fs::read_dir(dir)
        .map_err(|e| config_error(&config.path, format!("cannot list directory: {}", e)))?;
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let file_type = entry.file_type().ok();
        // Symlinks stay out: connectors must not escape their directory.
        if file_type.is_none_or(|t| t.is_symlink() || !t.is_file()) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if entry.file_name().to_str().is_none() {
            continue; // Filenames must round-trip for watermarking.
        }
        let extension = std::path::Path::new(&name)
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        if !formats.contains(&extension) {
            continue;
        }
        if watermark.is_some_and(|mark| name.as_str() <= mark) {
            continue;
        }
        files.push((name, entry.path()));
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    files.truncate(config.effective_max_files());
    Ok(files)
}

/// Fetch lake rows past the filename watermark. Deterministic: sorted
/// filenames, per-file row caps, and the high-water filename out.
pub fn fetch_lakehouse_rows(
    config: &LakehouseConfig,
    watermark: Option<&str>,
) -> Result<LakehouseFetch, ConnectorError> {
    config.validate()?;
    let files = list_files(config, watermark)?;
    let row_cap = config.effective_max_rows_per_file();
    let mut rows = Vec::new();
    let mut files_read = Vec::with_capacity(files.len());
    let mut truncated = false;
    for (name, path) in &files {
        let extension = std::path::Path::new(name)
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        // Per-file budget: the cap applies within each file, not across the
        // sync, so one huge file cannot starve the rest of the directory.
        let mut file_rows: Vec<RowMap> = Vec::new();
        let mut file_truncated = false;
        match extension.as_str() {
            "csv" => read_csv_file(path, name, row_cap, &mut file_rows, &mut file_truncated)?,
            "json" => read_json_file(path, name, row_cap, &mut file_rows, &mut file_truncated)?,
            _ => read_jsonl_file(path, name, row_cap, &mut file_rows, &mut file_truncated)?,
        }
        truncated |= file_truncated;
        rows.extend(file_rows);
        files_read.push(name.clone());
    }
    Ok(LakehouseFetch {
        rows,
        new_watermark: files_read.last().cloned(),
        files_read,
        truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lake_dir() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("a.csv"),
            "uid,name,age,active\np-1,Ada,36,true\np-2,Bob,,false\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("b.json"),
            r#"[{"uid": "p-3", "name": "Chen", "age": 41}]"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("c.jsonl"),
            "{\"uid\": \"p-4\", \"name\": \"Dee\"}\n\n{\"uid\": \"p-5\", \"name\": \"Eli\"}\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("d.txt"), "not a lake file\n").unwrap();
        std::fs::create_dir(dir.path().join("year=2026")).unwrap();
        std::fs::write(dir.path().join("year=2026").join("e.csv"), "uid\np-6\n").unwrap();
        dir
    }

    fn config_for(dir: &tempfile::TempDir) -> LakehouseConfig {
        LakehouseConfig {
            path: dir.path().to_string_lossy().to_string(),
            formats: None,
            max_files: None,
            max_rows_per_file: None,
        }
    }

    #[test]
    fn test_fetch_reads_all_formats_in_order() {
        let dir = lake_dir();
        let fetch = fetch_lakehouse_rows(&config_for(&dir), None).unwrap();
        assert_eq!(fetch.files_read, vec!["a.csv", "b.json", "c.jsonl"]);
        assert_eq!(fetch.new_watermark.as_deref(), Some("c.jsonl"));
        assert!(!fetch.truncated);
        assert_eq!(fetch.rows.len(), 5);

        // CSV coercion: ints, bools, and empty-to-null.
        let ada = fetch
            .rows
            .iter()
            .find(|r| r.get("uid") == Some(&serde_json::json!("p-1")))
            .unwrap();
        assert_eq!(ada.get("age"), Some(&serde_json::json!(36)));
        assert_eq!(ada.get("active"), Some(&serde_json::Value::Bool(true)));
        let bob = fetch
            .rows
            .iter()
            .find(|r| r.get("uid") == Some(&serde_json::json!("p-2")))
            .unwrap();
        assert_eq!(bob.get("age"), Some(&serde_json::Value::Null));
    }

    #[test]
    fn test_fetch_respects_filename_watermark() {
        let dir = lake_dir();
        let fetch = fetch_lakehouse_rows(&config_for(&dir), Some("a.csv")).unwrap();
        assert_eq!(fetch.files_read, vec!["b.json", "c.jsonl"]);
        assert_eq!(fetch.rows.len(), 3);
        let fetch = fetch_lakehouse_rows(&config_for(&dir), Some("c.jsonl")).unwrap();
        assert!(fetch.rows.is_empty());
        assert!(fetch.new_watermark.is_none());
    }

    #[test]
    fn test_fetch_caps_rows_per_file_with_flag() {
        let dir = lake_dir();
        let mut config = config_for(&dir);
        config.max_rows_per_file = Some(1);
        let fetch = fetch_lakehouse_rows(&config, None).unwrap();
        // One row per file across all three files.
        assert_eq!(fetch.rows.len(), 3);
        assert!(fetch.truncated);
    }

    #[test]
    fn test_fetch_rejects_bad_rows_naming_the_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("bad.jsonl"), "{\"uid\": 1}\nnope\n").unwrap();
        let config = LakehouseConfig {
            path: dir.path().to_string_lossy().to_string(),
            formats: None,
            max_files: None,
            max_rows_per_file: None,
        };
        let err = fetch_lakehouse_rows(&config, None).unwrap_err();
        assert!(err.to_string().contains("bad.jsonl"), "{}", err);
        assert!(err.to_string().contains("line 2"), "{}", err);

        std::fs::write(dir.path().join("bad.json"), "[1, 2]").unwrap();
        std::fs::remove_file(dir.path().join("bad.jsonl")).unwrap();
        let err = fetch_lakehouse_rows(&config, None).unwrap_err();
        assert!(err.to_string().contains("bad.json"), "{}", err);
    }

    #[test]
    fn test_validate_rejects_bad_config() {
        let dir = lake_dir();
        let mut config = config_for(&dir);
        assert!(config.validate().is_ok());

        config.path = "   ".to_string();
        assert!(config.validate().is_err());
        config.path = "/nonexistent-lake-dir-xyz".to_string();
        assert!(config.validate().is_err());

        let mut config = config_for(&dir);
        config.formats = Some(vec!["parquet".to_string()]);
        assert!(config.validate().is_err());
        config.formats = Some(vec![]);
        assert!(config.validate().is_err());

        let mut config = config_for(&dir);
        config.max_files = Some(0);
        assert!(config.validate().is_err());
        config.max_rows_per_file = Some(1_000_000);
        assert!(config.validate().is_err());
    }
}
