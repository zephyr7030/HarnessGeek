//! What a failed model request ran into (architecture.md §4.1). The classes and the rules that
//! find them follow opencode's provider errors (packages/ai provider-error.ts, 2026-12-02): the
//! status code first, then the error code in the body, then words in its message.

use super::Completion;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Failure {
    RateLimit,
    /// The account's balance, quota or plan limit is used up.
    Quota,
    Auth,
    ContentFilter,
    ModelNotFound,
    /// The request is longer than the model's context window.
    ContextOverflow,
    InvalidRequest,
    /// The service failed or is overloaded (5xx, 529).
    Overloaded,
    /// The connection failed or dropped.
    Network,
    /// No network at all: the name did not resolve or there is no route.
    Unreachable,
    Timeout,
    /// The stream ended before its finish.
    Stream,
    /// The service sent something this client cannot read.
    BadOutput,
    Unknown,
}

impl Failure {
    /// The name the App shows a reason for.
    pub fn code(self) -> &'static str {
        match self {
            Self::RateLimit => "rate_limit",
            Self::Quota => "quota",
            Self::Auth => "auth",
            Self::ContentFilter => "content_filter",
            Self::ModelNotFound => "model_not_found",
            Self::ContextOverflow => "context_overflow",
            Self::InvalidRequest => "invalid_request",
            Self::Overloaded => "overloaded",
            Self::Network => "network",
            Self::Unreachable => "unreachable",
            Self::Timeout => "timeout",
            Self::Stream => "stream",
            Self::BadOutput => "bad_output",
            Self::Unknown => "unknown",
        }
    }

    /// Whether the same request can succeed later without the user changing anything.
    fn retryable(self) -> bool {
        matches!(
            self,
            Self::RateLimit
                | Self::Overloaded
                | Self::Network
                | Self::Unreachable
                | Self::Timeout
                | Self::Stream
                | Self::Unknown
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProviderError {
    pub failure: Failure,
    /// The class's own answer, unless the service said otherwise in `x-should-retry`.
    pub retryable: bool,
    /// How long the service asked to wait.
    pub retry_after: Option<Duration>,
    /// Whether the service surely never ran the request: refused for load, or never reached.
    pub never_ran: bool,
    pub message: String,
    /// What arrived before the failure: shown, recorded incomplete, never sent to a model.
    pub partial: Box<Completion>,
}

impl ProviderError {
    pub fn new(failure: Failure, message: impl Into<String>, partial: Completion) -> Self {
        Self {
            failure,
            retryable: failure.retryable(),
            retry_after: None,
            never_ran: false,
            message: message.into(),
            partial: Box::new(partial),
        }
    }

    pub(super) fn retryable(message: impl Into<String>, partial: Completion) -> Self {
        Self::new(Failure::Stream, message, partial)
    }

    pub(super) fn fatal(message: impl Into<String>) -> Self {
        Self::new(Failure::BadOutput, message, Completion::default())
    }
}

/// The class of an error the service reported, by HTTP status when there is one.
pub(super) fn classify(status: Option<u16>, code: &str, message: &str) -> Failure {
    let code = code.to_ascii_lowercase();
    let text = format!("{code} {}", message.to_lowercase());
    let has = |words: &[&str]| words.iter().any(|word| text.contains(word));
    let rate_limited = has(&[
        "rate limit",
        "rate_limit",
        "too many requests",
        "per minute",
        "tpm",
        "rpm",
    ]);
    if !rate_limited
        && (status == Some(413)
            || has(&[
                "context_length_exceeded",
                "context length",
                "context window",
                "maximum context",
                "prompt is too long",
                "prompt too long",
                "input is too long",
                "too many tokens",
                "too large for the model",
                "input limit",
                "exceeds the model",
                "超长",
                "上下文长度",
            ]))
    {
        return Failure::ContextOverflow;
    }
    if has(&[
        "insufficient_quota",
        "insufficient quota",
        "insufficient_balance",
        "insufficient balance",
        "quota_exceeded",
        "exceeded your current quota",
        "billing",
        "credit balance",
        "usagelimit",
        "usage limit",
        "余额不足",
    ]) {
        return Failure::Quota;
    }
    if matches!(status, Some(401 | 403))
        || has(&[
            "invalid_api_key",
            "authentication_error",
            "permission_error",
            "invalid api key",
            "incorrect api key",
        ])
    {
        return Failure::Auth;
    }
    if has(&[
        "content_filter",
        "content_policy",
        "content management policy",
        "safety",
        "data_inspection_failed",
    ]) {
        return Failure::ContentFilter;
    }
    if code == "model_not_found" || (status == Some(404) && text.contains("model")) {
        return Failure::ModelNotFound;
    }
    if status == Some(429) || rate_limited {
        return Failure::RateLimit;
    }
    match status {
        Some(408 | 504) => Failure::Timeout,
        Some(409) => Failure::Unknown,
        Some(status) if status == 529 || (500..600).contains(&status) => Failure::Overloaded,
        Some(_) => Failure::InvalidRequest,
        None if has(&[
            "overloaded",
            "server_error",
            "api_error",
            "service_unavailable",
            "internal",
        ]) =>
        {
            Failure::Overloaded
        }
        None if code.contains("invalid_request") => Failure::InvalidRequest,
        None => Failure::Unknown,
    }
}

/// An HTTP error with its causes: reqwest's own text ("error sending request") says nothing of
/// whether DNS, the connection or a timeout failed; its sources do.
pub(crate) fn error_chain(error: &reqwest::Error) -> String {
    let mut chain = error.to_string();
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        chain.push_str(": ");
        chain.push_str(&cause.to_string());
        source = cause.source();
    }
    if error.is_timeout() && !chain.to_lowercase().contains("timed out") {
        chain.push_str(" (timed out)");
    }
    chain
}

/// A request that failed before any response, or a stream whose connection dropped.
pub(super) fn transport(error: &reqwest::Error, partial: Completion) -> ProviderError {
    let chain = error_chain(error);
    let lower = chain.to_lowercase();
    let unreachable = [
        "dns error",
        "failed to lookup",
        "name or service not known",
        "no address associated",
        "network is unreachable",
        "no route to host",
        "network is down",
    ]
    .iter()
    .any(|word| lower.contains(word));
    let failure = if unreachable {
        Failure::Unreachable
    } else if error.is_timeout() {
        Failure::Timeout
    } else {
        Failure::Network
    };
    // The URL in the message is the configured base; the key travels in a header.
    let mut failure =
        ProviderError::new(failure, format!("model request failed: {chain}"), partial);
    failure.never_ran = error.is_connect() || unreachable;
    failure
}

/// The class, wait and retry verdict of an HTTP error response.
pub(super) fn from_status(
    status: u16,
    headers: &reqwest::header::HeaderMap,
    code: &str,
    reason: &str,
) -> ProviderError {
    let failure = classify(Some(status), code, reason);
    let mut error = ProviderError::new(
        failure,
        format!("model API returned {status}: {reason}"),
        Completion::default(),
    );
    let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
    match header("x-should-retry") {
        Some("true") => error.retryable = true,
        Some("false") => error.retryable = false,
        _ => {}
    }
    error.retry_after = header("retry-after-ms")
        .and_then(|value| value.trim().parse::<f64>().ok())
        .filter(|millis| millis.is_finite() && *millis >= 0.0)
        .and_then(|millis| Duration::try_from_secs_f64(millis / 1000.0).ok())
        .or_else(|| header("retry-after").and_then(retry_after));
    error.never_ran = matches!(status, 429 | 503 | 529);
    error
}

/// `Retry-After` as seconds or as an HTTP date.
fn retry_after(value: &str) -> Option<Duration> {
    let value = value.trim();
    if let Ok(seconds) = value.parse::<f64>() {
        return (seconds.is_finite() && seconds >= 0.0)
            .then(|| Duration::try_from_secs_f64(seconds).ok())
            .flatten();
    }
    let at = http_date(value)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    Some(Duration::from_secs(at.saturating_sub(now)))
}

/// Seconds since the epoch of an IMF-fixdate, `Sun, 06 Nov 1994 08:49:37 GMT`.
fn http_date(value: &str) -> Option<u64> {
    let parts: Vec<&str> = value.split_whitespace().collect();
    let [_, day, month, year, time, "GMT"] = parts.as_slice() else {
        return None;
    };
    let month = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .iter()
    .position(|name| name == month)? as i64
        + 1;
    let (day, year): (i64, i64) = (day.parse().ok()?, year.parse().ok()?);
    let clock: Vec<i64> = time
        .split(':')
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    let [hour, minute, second] = clock.as_slice() else {
        return None;
    };
    // Days from the civil date (Howard Hinnant's algorithm).
    let shifted = if month <= 2 { year - 1 } else { year };
    let era = shifted.div_euclid(400);
    let year_of_era = shifted - era * 400;
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    u64::try_from(days * 86_400 + hour * 3_600 + minute * 60 + second).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes_follow_status_code_and_words() {
        assert_eq!(
            classify(Some(429), "", "Rate limit reached"),
            Failure::RateLimit
        );
        assert_eq!(
            classify(
                Some(429),
                "insufficient_quota",
                "You exceeded your current quota"
            ),
            Failure::Quota
        );
        assert_eq!(
            classify(
                Some(400),
                "",
                "This model's maximum context length is 128000 tokens"
            ),
            Failure::ContextOverflow
        );
        assert_eq!(
            classify(
                Some(400),
                "invalid_request_error",
                "prompt is too long: 210000 tokens > 200000 maximum"
            ),
            Failure::ContextOverflow
        );
        assert_eq!(
            classify(Some(429), "", "Rate limit: too many tokens per minute"),
            Failure::RateLimit
        );
        assert_eq!(classify(Some(401), "", "bad key"), Failure::Auth);
        assert_eq!(
            classify(Some(400), "content_filter", "blocked"),
            Failure::ContentFilter
        );
        assert_eq!(
            classify(Some(404), "", "The model `x` does not exist"),
            Failure::ModelNotFound
        );
        assert_eq!(
            classify(Some(529), "overloaded_error", "Overloaded"),
            Failure::Overloaded
        );
        assert_eq!(classify(Some(503), "", ""), Failure::Overloaded);
        assert_eq!(
            classify(Some(422), "", "bad field"),
            Failure::InvalidRequest
        );
        assert_eq!(
            classify(None, "overloaded_error", "Overloaded"),
            Failure::Overloaded
        );
        assert_eq!(classify(None, "", "something odd"), Failure::Unknown);
        assert_eq!(classify(Some(402), "", "余额不足"), Failure::Quota);
    }

    #[test]
    fn retry_after_reads_seconds_and_http_dates() {
        assert_eq!(retry_after("7"), Some(Duration::from_secs(7)));
        assert_eq!(retry_after("1.5"), Some(Duration::from_millis(1500)));
        assert_eq!(
            http_date("Sun, 06 Nov 1994 08:49:37 GMT"),
            Some(784_111_777)
        );
        assert_eq!(
            retry_after("Sun, 06 Nov 1994 08:49:37 GMT"),
            Some(Duration::ZERO)
        );
        assert_eq!(retry_after("soon"), None);
    }

    #[test]
    fn the_service_may_overrule_the_retry_verdict() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("x-should-retry", "false".parse().unwrap());
        headers.insert("retry-after-ms", "250".parse().unwrap());
        let error = from_status(503, &headers, "", "busy");
        assert_eq!(error.failure, Failure::Overloaded);
        assert!(!error.retryable);
        assert!(error.never_ran);
        assert_eq!(error.retry_after, Some(Duration::from_millis(250)));
    }
}
