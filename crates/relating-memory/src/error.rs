use thiserror::Error;

#[derive(Error, Debug)]
pub enum MemoryError {
    #[error("Graph error: {0}")]
    Graph(#[from] relating_graph::GraphError),

    #[error("Memory record not found: {0}")]
    NotFound(String),

    #[error("Invalid memory input: {0}")]
    Validation(String),

    #[error("Memory store error: {0}")]
    Storage(String),
}
