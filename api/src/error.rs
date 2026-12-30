use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use seraph_shared::SeraphError;
use serde_json::json;
use tracing::error;

/// Every failure leaves the API as `{"error": {"code", "message"}}`. `code` is
/// stable for programs; `message` is for people.
#[derive(Debug)]
pub enum ApiError {
    BadRequest {
        code: &'static str,
        message: String,
    },
    NotFound {
        code: &'static str,
        message: &'static str,
    },
    Internal(SeraphError),
}

impl From<SeraphError> for ApiError {
    fn from(e: SeraphError) -> Self {
        Self::Internal(e)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, code, message) = match self {
            Self::BadRequest { code, message } => (StatusCode::BAD_REQUEST, code, message),
            Self::NotFound { code, message } => (StatusCode::NOT_FOUND, code, message.to_owned()),
            Self::Internal(e) => {
                // The cause may name tables or hosts, so it goes to the log only.
                error!(error = %e, "request failed");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal",
                    "Seraph could not read its records. Try again shortly.".to_owned(),
                )
            }
        };
        (
            status,
            Json(json!({ "error": { "code": code, "message": message } })),
        )
            .into_response()
    }
}
