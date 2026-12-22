mod claude;
mod codex;
mod cursor;
mod quota;
#[cfg(target_os = "macos")]
mod safe_storage;

use quota::{History, QuotaError, Scope};
use serde_json::{Map, Value};

use crate::{
    domain::{
        fits_json, AgentSession, DashboardSnapshot, ProviderDefinition, ProviderId, ProviderQuota,
        UiText,
    },
    utils::now_ms,
};

// Keep static provider presentation metadata together when merging adapter results.
#[derive(Clone, Copy)]
struct ProviderIdentity {
    id: ProviderId,
    name: &'static str,
    short_name: &'static str,
    accent: &'static str,
}

const CODEX: ProviderIdentity = ProviderIdentity {
    id: ProviderId::Codex,
    name: "Codex",
    short_name: "CX",
    accent: "#111111",
};

const CLAUDE: ProviderIdentity = ProviderIdentity {
    id: ProviderId::Claude,
    name: "Claude",
    short_name: "CL",
    accent: "#d97757",
};

const CURSOR: ProviderIdentity = ProviderIdentity {
    id: ProviderId::Cursor,
    name: "Grok Build",
    short_name: "GB",
    accent: "#111111",
};

pub async fn dashboard_snapshot(include_quotas: bool) -> DashboardSnapshot {
    let (codex, claude, cursor) = tokio::join!(
        codex::load(include_quotas),
        claude::load(include_quotas),
        cursor::load(include_quotas)
    );

    let mut providers = Vec::with_capacity(3);
    let mut sessions = Vec::new();
    let mut quotas = Vec::new();

    let refreshed_at_ms = now_ms();
    static CODEX_HISTORY: History = History::new();
    static CLAUDE_HISTORY: History = History::new();
    static CURSOR_HISTORY: History = History::new();
    for (identity, mut snapshot, history) in [
        (CODEX, codex, &CODEX_HISTORY),
        (CLAUDE, claude, &CLAUDE_HISTORY),
        (CURSOR, cursor, &CURSOR_HISTORY),
    ] {
        let original = snapshot.sessions.len();
        snapshot.sessions.retain_mut(AgentSession::fit_history);
        snapshot.warning |= snapshot.sessions.len() != original;
        if snapshot
            .quota
            .as_ref()
            .is_some_and(|quota| !fits_json(quota, 64 * 1024))
        {
            snapshot.quota = None;
            snapshot.quota_error = Some(QuotaError::Invalid);
        }
        providers.push(snapshot.definition(identity, history, refreshed_at_ms));
        sessions.extend(snapshot.sessions);
        quotas.extend(snapshot.quota);
    }

    sessions.sort_by_key(|session| std::cmp::Reverse(session.updated_at_ms));

    DashboardSnapshot {
        providers,
        sessions,
        quotas,
        refreshed_at_ms,
    }
}

struct ProviderSnapshot {
    sessions: Vec<AgentSession>,
    sessions_loaded: bool,
    warning: bool,
    quota: Option<ProviderQuota>,
    quota_error: Option<QuotaError>,
    scope: Scope,
}

fn partial_snapshot(
    sessions: Result<Vec<AgentSession>, String>,
    quota: Option<Result<ProviderQuota, QuotaError>>,
    scope: Scope,
) -> ProviderSnapshot {
    let (quota, quota_error) = match quota {
        Some(Ok(value)) => (Some(value), None),
        Some(Err(error)) => (None, Some(error)),
        None => (None, None),
    };
    ProviderSnapshot {
        sessions_loaded: sessions.is_ok(),
        sessions: sessions.unwrap_or_default(),
        warning: false,
        quota,
        quota_error,
        scope,
    }
}

impl ProviderSnapshot {
    fn definition(
        &self,
        identity: ProviderIdentity,
        history: &History,
        at: i64,
    ) -> ProviderDefinition {
        let ProviderIdentity {
            id,
            name,
            short_name,
            accent,
        } = identity;
        let connected = self.sessions_loaded || self.quota.is_some();
        let error = match self.quota_error {
            Some(QuotaError::Access) => Some("errors.quotaAccess"),
            Some(QuotaError::Ambiguous) => Some("errors.quotaAmbiguous"),
            Some(QuotaError::Temporary) => Some("errors.quotaTemporary"),
            _ if !connected => Some("errors.providerUnavailable"),
            _ if self.warning || !self.sessions_loaded || self.quota_error.is_some() => {
                Some("errors.providerPartial")
            }
            _ => None,
        };
        // Lightweight session polls neither clear nor extend quota history.
        let reuse_quota_at_ms = if self.quota.is_some() || self.quota_error.is_some() {
            history.update(self.scope, self.quota_error, at)
        } else {
            None
        };
        ProviderDefinition {
            id,
            name,
            short_name,
            accent,
            connected,
            reuse_quota_at_ms,
            error: error.map(|key| provider_error(key, name)),
        }
    }
}

fn provider_error(key: &str, provider: &str) -> UiText {
    let mut params = Map::new();
    params.insert("provider".to_string(), Value::String(provider.to_string()));
    UiText::message_with(key, params)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quota() -> ProviderQuota {
        ProviderQuota {
            provider: ProviderId::Codex,
            plan: "Plus".to_string(),
            windows: Vec::new(),
            cost: None,
            reset_offers: Vec::new(),
        }
    }

    #[test]
    fn lightweight_polls_cannot_renew_or_invalidate_a_measurement() {
        let history = History::new();
        let mut scope = Scope::default();
        scope.bind("synthetic@example.test");
        let initial = partial_snapshot(Ok(vec![]), Some(Ok(quota())), scope);
        let light = partial_snapshot(Ok(vec![]), None, Scope::default());
        let outage = partial_snapshot(Ok(vec![]), Some(Err(QuotaError::Temporary)), scope);
        assert!(initial
            .definition(CODEX, &history, 100)
            .reuse_quota_at_ms
            .is_none());
        assert!(light
            .definition(CODEX, &history, 200)
            .reuse_quota_at_ms
            .is_none());
        let ipc = serde_json::to_value(outage.definition(CODEX, &history, 300)).unwrap();
        assert_eq!(ipc["reuseQuotaAtMs"], 100);
        assert_eq!(ipc["error"]["key"], "errors.quotaTemporary");
        assert!(!ipc.to_string().contains("synthetic@example.test"));
        let logout = partial_snapshot(Ok(vec![]), Some(Err(QuotaError::Access)), scope);
        logout.definition(CODEX, &history, 400);
        assert!(outage
            .definition(CODEX, &history, 500)
            .reuse_quota_at_ms
            .is_none());
    }

    #[test]
    fn keeps_quota_when_session_loading_fails() {
        let snapshot = partial_snapshot(
            Err("private path".into()),
            Some(Ok(quota())),
            Scope::default(),
        );
        let provider = snapshot.definition(CODEX, &History::new(), 1);
        assert!(snapshot.sessions.is_empty());
        assert!(snapshot.quota.is_some());
        assert!(provider.connected);
        assert!(provider.error.is_some());
        assert!(!serde_json::to_string(&provider)
            .unwrap()
            .contains("private path"));
    }

    #[test]
    fn preserves_access_failure_when_both_sources_fail_without_exposing_details() {
        let snapshot = partial_snapshot(
            Err("private path".into()),
            Some(Err(QuotaError::Access)),
            Scope::default(),
        );
        let provider = snapshot.definition(CODEX, &History::new(), 1);
        assert!(!provider.connected);
        let value = serde_json::to_value(provider).unwrap();
        assert_eq!(value["error"]["key"], "errors.quotaAccess");
        assert!(!value.to_string().contains("private path"));
    }

    #[test]
    fn accepts_an_empty_successful_session_result_without_quotas() {
        let snapshot = partial_snapshot(Ok(Vec::new()), None, Scope::default());
        let provider = snapshot.definition(CODEX, &History::new(), 1);
        assert!(provider.connected);
        assert!(provider.error.is_none());
    }
}
