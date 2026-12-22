//! Only a previously displayed timestamp may cross IPC on a transient failure.
//! The Rust process keeps neither credentials nor a copy of the measurements.
use std::{
    hash::{BuildHasher, Hash, RandomState},
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

use reqwest::{Client, RequestBuilder, StatusCode};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum QuotaError {
    Access,
    Ambiguous,
    Temporary,
    Invalid,
}

#[derive(Default, PartialEq, Eq, Clone, Copy)]
pub(super) struct Scope(Option<u64>);

impl Scope {
    // Random per-process comparison only. Never log, serialize or persist this value.
    pub fn bind(&mut self, identity: impl Hash) {
        static HASHER: LazyLock<RandomState> = LazyLock::new(RandomState::new);
        self.0 = Some(HASHER.hash_one(identity));
    }
}

const MAX_AGE: Duration = Duration::from_secs(600);

#[derive(Default)]
pub(super) struct History(Mutex<Option<(Scope, i64, Instant)>>);

impl History {
    pub const fn new() -> Self {
        Self(Mutex::new(None))
    }

    pub fn update(&self, scope: Scope, error: Option<QuotaError>, at: i64) -> Option<i64> {
        let mut last = self.0.lock().ok()?;
        if scope.0.is_some() {
            if error.is_none() {
                *last = Some((scope, at, Instant::now()));
                return None;
            }
            if let (Some(QuotaError::Temporary), Some((previous, measured, time))) = (error, *last)
            {
                if previous == scope
                    && time.elapsed() < MAX_AGE
                    && (0..MAX_AGE.as_millis() as i64).contains(&at.saturating_sub(measured))
                {
                    return Some(measured);
                }
            }
        }
        *last = None;
        None
    }
}

pub(super) fn client() -> Result<Client, QuotaError> {
    Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|_| QuotaError::Invalid)
}

fn check_status(status: StatusCode) -> Result<(), QuotaError> {
    match status.as_u16() {
        200..=299 => Ok(()),
        401 | 403 => Err(QuotaError::Access),
        408 | 429 | 500..=599 => Err(QuotaError::Temporary),
        _ => Err(QuotaError::Invalid),
    }
}

pub(super) async fn get_json(request: RequestBuilder) -> Result<Value, QuotaError> {
    let response = request
        .header("accept", "application/json")
        .send()
        .await
        .map_err(|error| {
            if error.is_builder() {
                QuotaError::Invalid
            } else {
                QuotaError::Temporary
            }
        })?;
    read_json(response).await
}

async fn read_json(mut response: reqwest::Response) -> Result<Value, QuotaError> {
    check_status(response.status())?;
    const MAX_BODY: usize = 2 * 1024 * 1024;
    if response
        .content_length()
        .is_some_and(|size| size > MAX_BODY as u64)
    {
        return Err(QuotaError::Invalid);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| QuotaError::Temporary)? {
        if chunk.len() > MAX_BODY - bytes.len() {
            return Err(QuotaError::Invalid);
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| QuotaError::Invalid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn bounds_quota_payloads_without_relying_on_content_length() {
        let reply = |body: Vec<u8>| reqwest::Response::from(tauri::http::Response::new(body));
        let mut bytes = br#"{"percent":0}"#.to_vec();
        assert_eq!(read_json(reply(bytes.clone())).await.unwrap()["percent"], 0);
        bytes.resize(2 * 1024 * 1024 + 1, b' ');
        assert_eq!(read_json(reply(bytes)).await, Err(QuotaError::Invalid));
    }

    #[test]
    fn distinguishes_denials_redirects_and_temporary_failures() {
        for (code, expected) in [
            (401, QuotaError::Access),
            (403, QuotaError::Access),
            (302, QuotaError::Invalid),
            (307, QuotaError::Invalid),
            (400, QuotaError::Invalid),
            (408, QuotaError::Temporary),
            (429, QuotaError::Temporary),
            (503, QuotaError::Temporary),
        ] {
            assert_eq!(
                check_status(StatusCode::from_u16(code).unwrap()),
                Err(expected)
            );
        }
    }

    #[test]
    fn only_reuses_the_original_measurement_for_a_confirmed_scope() {
        let history = History::new();
        let mut a = Scope::default();
        a.bind(("desktop", "test-session", "org-1"));
        let mut b = Scope::default();
        b.bind(("desktop", "test-session", "org-2"));
        let transient = Some(QuotaError::Temporary);
        for (scope, failure) in [
            (b, transient),
            (Scope::default(), transient),
            (a, Some(QuotaError::Access)),
            (a, Some(QuotaError::Ambiguous)),
            (a, Some(QuotaError::Invalid)),
        ] {
            history.update(a, None, 1);
            assert_eq!(history.update(a, transient, 30), Some(1));
            assert_eq!(history.update(scope, failure, 60), None);
            assert_eq!(history.update(a, transient, 90), None);
        }
        history.update(a, None, 1);
        assert_eq!(history.update(a, transient, 600_000), Some(1));
        assert_eq!(history.update(a, transient, 600_001), None);
    }
}
