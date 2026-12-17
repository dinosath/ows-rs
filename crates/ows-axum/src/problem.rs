//! RFC 9457 `application/problem+json` responses.

use axum::response::{IntoResponse, Response};
use http::{header, HeaderValue, StatusCode};
use ows_core::{ErrorKind, ProblemDetails, StandardErrorType, WorkflowError, ERROR_TYPE_PREFIX};

/// The `application/problem+json` media type.
pub const PROBLEM_JSON: &str = "application/problem+json";

/// A problem details response.
#[derive(Debug, Clone)]
pub struct Problem(pub ProblemDetails);

impl Problem {
    /// Creates a problem with a status, title and detail.
    pub fn new(status: StatusCode, title: &str, detail: impl Into<String>) -> Self {
        Self(
            ProblemDetails::new(
                format!("about:blank#{}", status.as_u16()),
                title,
                status.as_u16(),
            )
            .with_detail(detail),
        )
    }

    /// 400 Bad Request.
    pub fn bad_request(detail: impl Into<String>) -> Self {
        let mut p = ProblemDetails::standard(StandardErrorType::Validation).with_detail(detail);
        p.status = 400;
        Self(p)
    }

    /// 404 Not Found.
    pub fn not_found(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "Not Found", detail)
    }

    /// 409 Conflict.
    pub fn conflict(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, "Conflict", detail)
    }

    /// 413 Payload Too Large.
    pub fn payload_too_large(limit: usize) -> Self {
        Self::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Payload Too Large",
            format!("request body exceeds the {limit} byte limit"),
        )
    }

    /// 415 Unsupported Media Type.
    pub fn unsupported_media_type(content_type: &str) -> Self {
        Self::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Unsupported Media Type",
            format!("content type `{content_type}` is not supported; send JSON or form data"),
        )
    }

    /// 501 Not Implemented.
    pub fn not_implemented(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_IMPLEMENTED, "Not Implemented", detail)
    }

    /// 500 Internal Server Error with a generic message.
    pub fn internal(detail: impl Into<String>) -> Self {
        Self(ProblemDetails::standard(StandardErrorType::Runtime).with_detail(detail))
    }

    /// The HTTP status.
    pub fn status(&self) -> StatusCode {
        StatusCode::from_u16(self.0.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
    }
}

impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        let status = self.status();
        // RFC 9457 extension members live at the top level of the object.
        let mut value = self.0.to_value();
        if let Some(serde_json::Value::Object(ext)) =
            value.as_object_mut().and_then(|o| o.remove("extensions"))
        {
            if let Some(obj) = value.as_object_mut() {
                for (k, v) in ext {
                    obj.entry(k).or_insert(v);
                }
            }
        }
        let body = serde_json::to_vec(&value).unwrap_or_default();
        let mut response = (status, body).into_response();
        response
            .headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static(PROBLEM_JSON));
        response
    }
}

/// How workflow errors are rendered as HTTP problems.
#[derive(Debug, Clone, Copy, Default)]
pub struct ErrorMapping {
    /// When `false` (the default), the `detail` of internal (5xx, non-fault)
    /// errors is replaced by a generic message so engine internals do not
    /// leak to clients.
    pub expose_internal_errors: bool,
}

impl ErrorMapping {
    /// Maps a [`WorkflowError`] to an HTTP problem.
    ///
    /// * An explicit status on the problem (e.g. a raised 404 / 409 / 422) is
    ///   honored.
    /// * Validation errors map to 400, authentication to 401, authorization to
    ///   403, timeouts to 504 and everything else to 500.
    pub fn problem(&self, error: &WorkflowError) -> Problem {
        let mut problem = error.problem.clone();
        let status = map_status(error);
        problem.status = status;
        if let Some(id) = &error.execution_id {
            problem = problem.with_extension("instanceId", serde_json::json!(id));
        }
        let explicit_fault = error.kind == ErrorKind::Fault;
        if status >= 500 && !explicit_fault && !self.expose_internal_errors {
            problem.detail = Some("the workflow failed with an internal error".to_string());
            problem.instance = None;
        }
        Problem(problem)
    }
}

fn map_status(error: &WorkflowError) -> u16 {
    let problem = &error.problem;
    let type_ = problem.type_.as_str();
    let standard = standard_type(type_);
    let default_for_type = standard.map(|s| s.default_status());

    if error.kind == ErrorKind::Timeout || standard == Some(StandardErrorType::Timeout) {
        // 408 is the OWS default for timeouts; over HTTP a workflow timeout is
        // a gateway timeout unless the author chose another status.
        if problem.status == 408 || !(400..=599).contains(&problem.status) {
            return 504;
        }
        return problem.status;
    }
    if (400..=599).contains(&problem.status) && default_for_type != Some(problem.status) {
        // An explicit, non-default status chosen by the workflow author.
        return problem.status;
    }
    match standard {
        Some(StandardErrorType::Validation) => 400,
        Some(StandardErrorType::Authentication) => 401,
        Some(StandardErrorType::Authorization) => 403,
        Some(_) => 500,
        None if (400..=599).contains(&problem.status) => problem.status,
        None => 500,
    }
}

fn standard_type(type_: &str) -> Option<StandardErrorType> {
    let slug = type_
        .strip_prefix(ERROR_TYPE_PREFIX)?
        .trim_start_matches('/');
    Some(match slug {
        "configuration" => StandardErrorType::Configuration,
        "validation" => StandardErrorType::Validation,
        "expression" => StandardErrorType::Expression,
        "authentication" => StandardErrorType::Authentication,
        "authorization" => StandardErrorType::Authorization,
        "timeout" => StandardErrorType::Timeout,
        "communication" => StandardErrorType::Communication,
        "runtime" => StandardErrorType::Runtime,
        _ => return None,
    })
}

/// A [`WorkflowError`] that renders as `application/problem+json` using the
/// default [`ErrorMapping`].
///
/// (`IntoResponse` cannot be implemented on `WorkflowError` directly because
/// both live in other crates; wrap it with `?` via the `From` impl.)
#[derive(Debug)]
pub struct WorkflowErrorResponse(pub WorkflowError);

impl From<WorkflowError> for WorkflowErrorResponse {
    fn from(e: WorkflowError) -> Self {
        Self(e)
    }
}

impl IntoResponse for WorkflowErrorResponse {
    fn into_response(self) -> Response {
        ErrorMapping::default().problem(&self.0).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn err(kind: ErrorKind, t: StandardErrorType, status: Option<u16>) -> WorkflowError {
        let mut p = ProblemDetails::standard(t);
        if let Some(s) = status {
            p.status = s;
        }
        WorkflowError::new(kind, p)
    }

    #[test]
    fn maps_statuses() {
        let m = ErrorMapping::default();
        let s = |e: &WorkflowError| m.problem(e).0.status;
        assert_eq!(
            s(&err(ErrorKind::Schema, StandardErrorType::Validation, None)),
            400
        );
        assert_eq!(
            s(&err(ErrorKind::Timeout, StandardErrorType::Timeout, None)),
            504
        );
        assert_eq!(
            s(&err(
                ErrorKind::Fault,
                StandardErrorType::Authorization,
                None
            )),
            403
        );
        assert_eq!(
            s(&err(ErrorKind::Runtime, StandardErrorType::Runtime, None)),
            500
        );
        assert_eq!(
            s(&err(
                ErrorKind::Fault,
                StandardErrorType::Runtime,
                Some(404)
            )),
            404
        );
        assert_eq!(
            s(&err(
                ErrorKind::Fault,
                StandardErrorType::Runtime,
                Some(409)
            )),
            409
        );
        assert_eq!(
            s(&err(
                ErrorKind::Fault,
                StandardErrorType::Validation,
                Some(422)
            )),
            422
        );
        let custom = WorkflowError::new(
            ErrorKind::Fault,
            ProblemDetails::new("https://example.com/errors/x", "X", 0),
        );
        assert_eq!(s(&custom), 500);
    }

    #[test]
    fn hides_internal_details_by_default() {
        let mut e = err(ErrorKind::Runtime, StandardErrorType::Runtime, None);
        e.problem.detail = Some("panicked at src/engine.rs:42".into());
        let p = ErrorMapping::default().problem(&e);
        assert!(!p.0.detail.unwrap().contains("engine.rs"));
        let p = ErrorMapping {
            expose_internal_errors: true,
        }
        .problem(&e);
        assert!(p.0.detail.unwrap().contains("engine.rs"));
    }
}
