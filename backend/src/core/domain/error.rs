use uuid::Uuid;

#[derive(Debug)]
pub enum DomainError {
    Database(String),
    Provider(String),
    NotFound(Uuid),
    /// A measurement addressed by its surrogate key was not found. Measurement
    /// ids are `bigint` identities, so [`DomainError::NotFound`] (which carries a
    /// [`Uuid`]) cannot describe them.
    MeasurementNotFound(i64),
    /// A query parameter or filter value is invalid (mapped to HTTP 400).
    InvalidQuery(String),
    /// The requested resolution cannot be served for the requested period: the
    /// period does not offer that token, or the source's native width is coarser
    /// than the requested buckets (mapped to HTTP 409). The body names the
    /// period and the tokens the period/source can serve.
    ResolutionUnavailable {
        period: String,
        resolution: String,
        supported: Vec<String>,
    },
    /// A read-only capability the deployment cannot provide (e.g. the database
    /// role may not read the Postgres storage catalogs). Mapped to HTTP 503 with
    /// a fixed sentence: the UI shows "unavailable" instead of an internal error.
    Unavailable(String),
    /// Internal control-flow signal used by the job worker loops to stop
    /// gracefully when a cooperative cancellation was requested. It is handled
    /// inside the application layer and should never reach the REST boundary.
    Cancelled,
}
