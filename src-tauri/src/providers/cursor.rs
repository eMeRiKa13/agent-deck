use std::{collections::HashMap, path::Path};

use super::quota;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use rusqlite::{types::ValueRef, Connection};
use serde_json::Value;
use zeroize::Zeroizing;

use crate::{
    domain::{
        ActivityGroup, ActivityItem, ActivityKind, ActivityStatus, AgentSession, ProviderId,
        ProviderQuota, ProviderSessionDetails, QuotaWindow, SessionMetrics, SessionStatus,
        TokenUsage, TokenUsageQuality, UiText, UsageCost,
    },
    providers::{
        partial_snapshot,
        quota::{QuotaError, Scope},
        ProviderSnapshot,
    },
    utils::{
        clamp_percent, event_timestamp_ms, home_dir, normalize_epoch_ms, project_name,
        reset_at_ms_from_iso, truncate,
    },
};

// Load local history off the async runtime and treat remote quota access as optional data.
pub(super) async fn load(include_quotas: bool) -> ProviderSnapshot {
    let (sessions, session_warning) = match tokio::task::spawn_blocking(load_sessions).await {
        Ok(Ok((sessions, warning))) => (Ok(sessions), warning),
        Ok(Err(error)) => (Err(error), None),
        Err(error) => (Err(format!("Lecture Cursor interrompue : {error}")), None),
    };
    let mut scope = Scope::default();
    let quota = if include_quotas {
        Some(load_quota(&mut scope).await)
    } else {
        None
    };
    let mut snapshot = partial_snapshot(sessions, quota, scope);
    snapshot.warning = session_warning.is_some();
    // Never resurrect a local subscription after logout or denial.
    if can_show_local_plan(&snapshot) {
        snapshot.quota = tokio::task::spawn_blocking(|| {
            let connection = open_db(&db_path().ok()?).ok()?;
            active_plan(&connection)
        })
        .await
        .ok()
        .flatten();
        if snapshot.quota.is_some() {
            snapshot.scope = Scope::default();
        }
    }
    snapshot
}

fn can_show_local_plan(snapshot: &ProviderSnapshot) -> bool {
    snapshot.scope != Scope::default()
        && matches!(
            snapshot.quota_error,
            Some(QuotaError::Temporary | QuotaError::Invalid)
        )
}

fn db_path() -> Result<std::path::PathBuf, String> {
    Ok(home_dir()?.join("Library/Application Support/Cursor/User/globalStorage/state.vscdb"))
}

fn open_db(path: &Path) -> Result<Connection, String> {
    let connection = Connection::open_with_flags(path, crate::utils::READ_ONLY)
        .map_err(|error| format!("Base Cursor illisible : {error}"))?;
    connection
        .busy_timeout(std::time::Duration::from_millis(500))
        .ok();
    Ok(connection)
}

struct HeaderRow {
    composer_id: String,
    workspace_id: String,
    created_at: i64,
    updated_at: i64,
    value: String,
}

// Read recent Composer headers and attach bounded local usage history.
fn load_sessions() -> Result<(Vec<AgentSession>, Option<String>), String> {
    let path = db_path()?;
    if !path.exists() {
        return Err("Aucun état local Cursor trouvé".to_string());
    }
    let connection = open_db(&path)?;
    let mut statement = connection
        .prepare(
            "SELECT composerId, substr(COALESCE(workspaceId, ''), 1, 4096), COALESCE(createdAt, 0),
                    COALESCE(lastUpdatedAt, createdAt, 0),
                    CASE WHEN length(CAST(value AS BLOB)) <= 2097152 THEN value
                         WHEN value IS NULL THEN '{}' END
             FROM composerHeaders
             WHERE COALESCE(isArchived, 0) = 0 AND COALESCE(isSubagent, 0) = 0
               AND length(composerId) BETWEEN 1 AND 512
             ORDER BY COALESCE(lastUpdatedAt, createdAt, 0) DESC
             LIMIT 10",
        )
        .map_err(|error| format!("Schéma Cursor incompatible : {error}"))?;
    let rows = statement
        .query_map([], |row| {
            Ok(HeaderRow {
                composer_id: row.get(0)?,
                workspace_id: row.get(1)?,
                created_at: row.get(2)?,
                updated_at: row.get(3)?,
                value: row.get(4)?,
            })
        })
        .map_err(|error| error.to_string())?;
    let mut headers = Vec::new();
    let mut warnings = Vec::new();
    for row in rows {
        match row {
            Ok(header) => headers.push(header),
            Err(error) => warnings.push(format!("En-tête Cursor illisible : {error}")),
        }
    }
    drop(statement);

    let (sessions, conversion_warning) = sessions_from_headers(&connection, headers)?;
    if let Some(warning) = conversion_warning {
        warnings.push(warning);
    }
    if sessions.is_empty() {
        Err(if warnings.is_empty() {
            "Aucune conversation Cursor trouvée".to_string()
        } else {
            warnings.join(" · ")
        })
    } else {
        Ok((
            sessions,
            (!warnings.is_empty()).then(|| warnings.join(" · ")),
        ))
    }
}

// Preserve valid conversations while reporting malformed headers or bubble histories.
fn sessions_from_headers(
    connection: &Connection,
    headers: Vec<HeaderRow>,
) -> Result<(Vec<AgentSession>, Option<String>), String> {
    let mut sessions = Vec::new();
    let mut warnings = Vec::new();
    for header in headers {
        match header_to_session(connection, header) {
            Ok((session, skipped_bubbles)) => {
                sessions.push(session);
                if skipped_bubbles > 0 {
                    warnings.push(format!(
                        "{skipped_bubbles} bulles Cursor invalides ignorées"
                    ));
                }
            }
            Err(error) => warnings.push(error),
        }
    }
    if sessions.is_empty() && !warnings.is_empty() {
        return Err(warnings.join(" · "));
    }
    Ok((
        sessions,
        (!warnings.is_empty()).then(|| warnings.join(" · ")),
    ))
}

fn header_to_session(
    connection: &Connection,
    row: HeaderRow,
) -> Result<(AgentSession, usize), String> {
    let header: Value = serde_json::from_str(&row.value)
        .map_err(|error| format!("En-tête Cursor {} invalide : {error}", row.composer_id))?;
    let history = load_bubbles(connection, &row.composer_id)?;
    let name = header["name"]
        .as_str()
        .or_else(|| header["subtitle"].as_str())
        .filter(|value| !value.trim().is_empty())
        .unwrap_or("Conversation Cursor");
    let summary = history
        .latest_assistant
        .as_deref()
        .or_else(|| header["subtitle"].as_str())
        .unwrap_or(name);
    let workspace = header["workspaceIdentifier"]["uri"]
        .as_str()
        .or_else(|| header["workspaceIdentifier"]["id"].as_str())
        .map(|value| value.strip_prefix("file://").unwrap_or(value))
        .filter(|value| !value.is_empty())
        .unwrap_or(&row.workspace_id);
    let branch = header["trackedGitRepos"]
        .as_array()
        .and_then(|repos| repos.first())
        .and_then(|repo| repo["branches"].as_array())
        .and_then(|branches| branches.first())
        .and_then(|branch| branch["branchName"].as_str())
        .unwrap_or("—")
        .to_string();
    let age_seconds = (crate::utils::now_ms() - normalize_epoch_ms(row.updated_at)).max(0) / 1_000;
    let blocked = header["hasBlockingPendingActions"]
        .as_bool()
        .unwrap_or(false)
        || header["hasPendingPlan"].as_bool().unwrap_or(false);
    let status = if blocked {
        SessionStatus::Attention
    } else if age_seconds < 100 {
        SessionStatus::Working
    } else if history.last_type == Some(2) && age_seconds < 900 {
        SessionStatus::Waiting
    } else {
        SessionStatus::Completed
    };

    Ok((
        AgentSession {
            id: format!("cursor:{}", row.composer_id),
            provider: ProviderId::Cursor,
            title: if name == "Conversation Cursor" {
                UiText::message("generated.cursorConversation")
            } else {
                UiText::from(truncate(name, 74))
            },
            project: project_name(workspace),
            branch,
            model: history.model,
            status,
            started_at_ms: normalize_epoch_ms(row.created_at),
            updated_at_ms: normalize_epoch_ms(row.updated_at),
            token_usage: history.token_usage,
            metrics: SessionMetrics {
                turn_count: (!history.incomplete).then_some(history.turn_count),
                tool_call_count: (!history.incomplete).then_some(history.tool_call_count),
                tool_error_count: (!history.incomplete).then_some(history.tool_error_count),
                context_usage_percent: header["contextUsagePercent"].as_f64(),
                last_turn_duration_ms: history.last_turn_duration_ms,
                thinking_duration_ms: history.thinking_duration_ms,
                files_changed: header["filesChangedCount"]
                    .as_u64()
                    .map(|value| value as u32),
                lines_added: header["totalLinesAdded"].as_u64().map(|value| value as u32),
                lines_removed: header["totalLinesRemoved"]
                    .as_u64()
                    .map(|value| value as u32),
                ..SessionMetrics::default()
            },
            provider_details: ProviderSessionDetails::Cursor {
                force_mode: optional_string(header["forceMode"].as_str()),
                unified_mode: optional_string(header["unifiedMode"].as_str()),
            },
            summary: if summary == "Conversation Cursor" {
                UiText::message("generated.cursorConversation")
            } else {
                UiText::from(truncate(summary, 180))
            },
            activity_groups: history.activity_groups,
            activity_truncated: history.activity_truncated,
        },
        history.skipped_bubbles,
    ))
}

struct CursorHistory {
    activity_groups: Vec<ActivityGroup>,
    activity_truncated: bool,
    token_usage: Option<TokenUsage>,
    model: Option<String>,
    latest_assistant: Option<String>,
    last_type: Option<i64>,
    turn_count: u32,
    incomplete: bool,
    tool_call_count: u32,
    tool_error_count: u32,
    last_turn_duration_ms: Option<u64>,
    thinking_duration_ms: Option<u64>,
    skipped_bubbles: usize,
}

fn optional_string(value: Option<&str>) -> Option<String> {
    value
        .filter(|value| !value.trim().is_empty())
        .map(str::to_string)
}

fn cursor_item(
    id: String,
    kind: ActivityKind,
    title: UiText,
    body: UiText,
    timestamp_ms: i64,
) -> ActivityItem {
    ActivityItem {
        id,
        kind,
        title,
        body,
        timestamp_ms,
        status: None,
        duration_ms: None,
        count: None,
    }
}

fn cursor_group(id: String, timestamp_ms: i64) -> ActivityGroup {
    ActivityGroup {
        id,
        started_at_ms: timestamp_ms,
        completed_at_ms: None,
        status: None,
        items: Vec::new(),
    }
}

fn cursor_tool_status(value: Option<&str>) -> Option<ActivityStatus> {
    match value {
        Some("completed") => Some(ActivityStatus::Completed),
        Some("error") => Some(ActivityStatus::Error),
        Some("cancelled") => Some(ActivityStatus::Cancelled),
        Some(_) => Some(ActivityStatus::Running),
        None => None,
    }
}

// Normalize fragmented Cursor bubbles into recent user turns and provider-aware activity.
fn load_bubbles(connection: &Connection, composer_id: &str) -> Result<CursorHistory, String> {
    const MAX_ROWS: usize = 2048;
    const MAX_BYTES: usize = 16 * 1024 * 1024;
    // Fetch newest first. Project oversized values as NULL before copying them out of SQLite.
    let mut statement = connection
        .prepare(
            "SELECT CASE WHEN length(CAST(value AS BLOB)) <= 2097152 THEN value END
         FROM cursorDiskKV WHERE key >= ?1 AND key < ?2
         ORDER BY rowid DESC LIMIT ?3",
        )
        .map_err(|_| "Bulles Cursor indisponibles")?;
    let mut rows = statement
        .query(rusqlite::params![
            format!("bubbleId:{composer_id}:"),
            format!("bubbleId:{composer_id};"),
            MAX_ROWS as i64 + 1
        ])
        .map_err(|_| "Requête de bulles Cursor impossible")?;
    let mut remaining = MAX_BYTES;
    let mut skipped_bubbles = 0;
    let mut parsed = Vec::new();
    let mut incomplete = false;
    while let Some(row) = rows.next().map_err(|_| "Bulle Cursor illisible")? {
        if parsed.len() + skipped_bubbles == MAX_ROWS {
            incomplete = true;
            break;
        }
        let bytes = match row.get_ref(0) {
            Ok(ValueRef::Text(value) | ValueRef::Blob(value)) => value,
            _ => {
                skipped_bubbles += 1;
                continue;
            }
        };
        if bytes.len() > remaining {
            incomplete = true;
            break;
        }
        remaining -= bytes.len();
        match serde_json::from_slice::<Value>(bytes) {
            Ok(value) => parsed.push(value),
            Err(_) => skipped_bubbles += 1,
        }
    }
    incomplete |= skipped_bubbles != 0;
    // Preserve insertion order on equal timestamps before the stable sort.
    parsed.reverse();
    parsed.sort_by_key(|value| value["createdAt"].as_i64().unwrap_or_default());
    let input_tokens = parsed
        .iter()
        .map(|value| {
            value["tokenCount"]["inputTokens"]
                .as_u64()
                .unwrap_or_default()
        })
        .fold(0u64, u64::saturating_add);
    let output_tokens = parsed
        .iter()
        .map(|value| {
            value["tokenCount"]["outputTokens"]
                .as_u64()
                .unwrap_or_default()
        })
        .fold(0u64, u64::saturating_add);
    let total = input_tokens.saturating_add(output_tokens);
    let token_usage = (!incomplete && total > 0).then_some(TokenUsage {
        quality: TokenUsageQuality::Detailed,
        total,
        input: Some(input_tokens),
        output: Some(output_tokens),
        cached_input: None,
        cache_write_input: None,
        reasoning_output: None,
    });
    let last_type = parsed.last().and_then(|value| value["type"].as_i64());
    let mut groups: Vec<ActivityGroup> = Vec::new();
    let mut assistant_positions: HashMap<String, (usize, usize)> = HashMap::new();
    let mut tool_positions: HashMap<String, (usize, usize)> = HashMap::new();
    let mut model = None;
    let mut latest_assistant = None;
    let mut turn_count = 0;
    let mut last_turn_duration_ms = None;
    let mut thinking_duration_ms = None;
    for (index, value) in parsed.into_iter().enumerate() {
        let bubble_type = value["type"].as_i64();
        let timestamp = event_timestamp_ms(None, value["createdAt"].as_i64().unwrap_or_default());
        let bubble_id = value["bubbleId"].as_str().unwrap_or("bubble");
        if bubble_type == Some(1) {
            let Some(body) = value["text"]
                .as_str()
                .filter(|value| !value.trim().is_empty())
            else {
                continue;
            };
            groups.push(cursor_group(format!("cursor-turn-{bubble_id}"), timestamp));
            groups.last_mut().unwrap().items.push(cursor_item(
                format!("cursor-user-{bubble_id}"),
                ActivityKind::User,
                UiText::message("generated.you"),
                UiText::from(truncate(body, 360)),
                timestamp,
            ));
            turn_count += 1;
            continue;
        }
        if bubble_type != Some(2) {
            continue;
        }
        if groups.is_empty() {
            groups.push(cursor_group(format!("cursor-turn-{index}"), timestamp));
        }
        let group_index = groups.len() - 1;
        model = optional_string(value["modelInfo"]["modelName"].as_str()).or(model);
        last_turn_duration_ms = value["turnDurationMs"].as_u64().or(last_turn_duration_ms);
        thinking_duration_ms = value["thinkingDurationMs"]
            .as_u64()
            .or(thinking_duration_ms);
        if let Some(body) = value["text"]
            .as_str()
            .filter(|value| !value.trim().is_empty())
        {
            latest_assistant = Some(body.to_string());
            let key = value["requestId"].as_str().unwrap_or(bubble_id).to_string();
            if let Some(&(existing_group, item_index)) = assistant_positions.get(&key) {
                let item = &mut groups[existing_group].items[item_index];
                item.body = UiText::from(truncate(body, 360));
                item.timestamp_ms = timestamp;
            } else {
                let item_index = groups[group_index].items.len();
                groups[group_index].items.push(cursor_item(
                    format!("cursor-assistant-{bubble_id}"),
                    ActivityKind::Assistant,
                    UiText::from("Grok Build"),
                    UiText::from(truncate(body, 360)),
                    timestamp,
                ));
                assistant_positions.insert(key, (group_index, item_index));
            }
        }
        if value["toolFormerData"].is_object() {
            let tool = &value["toolFormerData"];
            let call_id = tool["toolCallId"].as_str().unwrap_or(bubble_id).to_string();
            let name = tool["name"]
                .as_str()
                .or_else(|| tool["tool"].as_str())
                .unwrap_or("Outil Grok Build");
            let status = cursor_tool_status(tool["status"].as_str());
            if let Some(&(existing_group, item_index)) = tool_positions.get(&call_id) {
                groups[existing_group].items[item_index].status = status;
            } else {
                let item_index = groups[group_index].items.len();
                let mut item = cursor_item(
                    call_id.clone(),
                    ActivityKind::Tool,
                    UiText::from(name),
                    UiText::message("generated.localToolExecution"),
                    timestamp,
                );
                item.status = status;
                groups[group_index].items.push(item);
                tool_positions.insert(call_id, (group_index, item_index));
            }
        }
    }
    for group in &mut groups {
        group.completed_at_ms = group.items.last().map(|item| item.timestamp_ms);
        group.status = Some(
            if group
                .items
                .iter()
                .any(|item| item.status == Some(ActivityStatus::Error))
            {
                ActivityStatus::Error
            } else {
                ActivityStatus::Completed
            },
        );
    }
    let tool_call_count = groups
        .iter()
        .flat_map(|group| &group.items)
        .filter(|item| item.kind == ActivityKind::Tool)
        .count() as u32;
    let tool_error_count = groups
        .iter()
        .flat_map(|group| &group.items)
        .filter(|item| item.status == Some(ActivityStatus::Error))
        .count() as u32;
    let mut activity_truncated = incomplete;
    if groups.len() > 20 {
        groups.drain(..groups.len() - 20);
        activity_truncated = true;
    }
    Ok(CursorHistory {
        incomplete,
        activity_groups: groups,
        activity_truncated,
        token_usage,
        model,
        latest_assistant,
        last_type,
        turn_count,
        tool_call_count,
        tool_error_count,
        last_turn_duration_ms,
        thinking_duration_ms,
        skipped_bubbles,
    })
}

// A single request supplies all the plan and usage fields displayed by the dashboard.
async fn load_quota(scope: &mut Scope) -> Result<ProviderQuota, QuotaError> {
    let stored = tokio::task::spawn_blocking(load_access_token)
        .await
        .map_err(|_| QuotaError::Access)?
        .map_err(|_| QuotaError::Access)?;
    let token = access_token(stored).await?;
    let cookie = session_cookie(&token, crate::utils::now_ms(), scope)?;
    drop(token);
    let request = quota::client()?
        .get("https://cursor.com/api/usage-summary")
        .header(reqwest::header::COOKIE, cookie);
    let summary = quota::get_json(request).await?;
    parse_quota(&summary).map_err(|_| QuotaError::Invalid)
}

fn session_cookie(
    token: &str,
    now: i64,
    scope: &mut Scope,
) -> Result<reqwest::header::HeaderValue, QuotaError> {
    #[derive(serde::Deserialize)]
    struct Claims<'a> {
        sub: &'a str,
        exp: Option<i64>,
    }
    let encoded = token.split('.').nth(1).ok_or(QuotaError::Access)?;
    let decoded = Zeroizing::new(
        URL_SAFE_NO_PAD
            .decode(encoded)
            .map_err(|_| QuotaError::Access)?,
    );
    let claims: Claims = serde_json::from_slice(&decoded).map_err(|_| QuotaError::Access)?;
    if claims.exp.is_some_and(|exp| exp <= now / 1000) {
        return Err(QuotaError::Access);
    }
    let user_id = claims
        .sub
        .rsplit('|')
        .next()
        .filter(|value| !value.is_empty())
        .ok_or(QuotaError::Access)?;
    if !user_id
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
    {
        return Err(QuotaError::Access);
    }
    scope.bind(claims.sub);
    let value = Zeroizing::new(format!("WorkosCursorSessionToken={user_id}%3A%3A{token}"));
    let mut cookie =
        reqwest::header::HeaderValue::from_str(&value).map_err(|_| QuotaError::Access)?;
    cookie.set_sensitive(true);
    Ok(cookie)
}

// Empty windows mean a local plan only, never a measured zero-percent quota.
fn active_plan(connection: &Connection) -> Option<ProviderQuota> {
    let membership: String = connection
        .query_row(
            "SELECT value FROM ItemTable WHERE key = 'cursorAuth/stripeMembershipType'
         AND EXISTS (SELECT 1 FROM ItemTable WHERE key = 'cursorAuth/stripeSubscriptionStatus'
                     AND value = 'active')",
            [],
            |row| row.get(0),
        )
        .ok()?;
    let plan = match membership.as_str() {
        "pro" | "pro_plus" | "business" | "enterprise" | "teams" | "ultra" => {
            format_membership(&membership)
        }
        _ => return None,
    };
    Some(ProviderQuota {
        provider: ProviderId::Cursor,
        plan,
        windows: Vec::new(),
        cost: None,
        reset_offers: Vec::new(),
    })
}

// Read Cursor's session token from its local state database without sending it to Vue.
fn load_access_token() -> Result<String, String> {
    let path = db_path()?;
    let connection = open_db(&path)?;
    let mut statement = connection
        .prepare("SELECT value FROM ItemTable WHERE key = 'cursorAuth/accessToken' LIMIT 1")
        .map_err(|error| error.to_string())?;
    let token = statement
        .query_row([], |row| {
            let value = row.get_ref(0)?;
            let bytes = match value {
                ValueRef::Text(value) | ValueRef::Blob(value) => value,
                _ => &[],
            };
            Ok(String::from_utf8_lossy(bytes).to_string())
        })
        .map_err(|_| "Jeton local Cursor introuvable".to_string())?;
    if token.trim().is_empty() {
        Err("Jeton local Cursor vide".to_string())
    } else {
        Ok(token)
    }
}

// The IDE kept its original storage keys after the Grok Build rename.
async fn access_token(stored: String) -> Result<Zeroizing<String>, QuotaError> {
    let stored = Zeroizing::new(stored);
    let token = if let Some(encoded) = stored.strip_prefix("cursor-safe-storage:v1:") {
        #[cfg(target_os = "macos")]
        {
            use super::safe_storage::{self, DesktopApp};
            let mut data = Zeroizing::new(
                base64::engine::general_purpose::STANDARD
                    .decode(encoded)
                    .map_err(|_| QuotaError::Invalid)?,
            );
            if !data.starts_with(b"v10") || data.len() < 19 || !(data.len() - 3).is_multiple_of(16)
            {
                return Err(QuotaError::Invalid);
            }
            let key = safe_storage::key(DesktopApp::Cursor).await?;
            let plain = safe_storage::decrypt(&mut data, &key).map_err(|_| QuotaError::Access)?;
            Zeroizing::new(
                std::str::from_utf8(plain)
                    .map_err(|_| QuotaError::Access)?
                    .to_owned(),
            )
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = encoded;
            return Err(QuotaError::Invalid);
        }
    } else {
        stored
    };
    if token.split('.').count() != 3
        || !token.split('.').all(|segment| {
            !segment.is_empty()
                && segment
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        })
    {
        return Err(QuotaError::Invalid);
    }
    Ok(token)
}

// Validate the private API shape before converting it into UI quota values.
fn parse_quota(summary: &Value) -> Result<ProviderQuota, String> {
    if !summary.is_object() {
        return Err("Réponse de quota Cursor invalide".to_string());
    }
    let plan = &summary["individualUsage"]["plan"];
    let overall = &summary["individualUsage"]["overall"];
    let pooled = &summary["teamUsage"]["pooled"];
    let ratio = |value: &Value| {
        let used = value["used"].as_f64()?;
        let limit = value["limit"].as_f64()?;
        (limit > 0.0).then_some((used / limit) * 100.0)
    };
    if !plan.is_object() && !overall.is_object() && !pooled.is_object() {
        return Err("Réponse de quota Cursor sans données d’utilisation".to_string());
    }
    let plan_percent = plan["totalPercentUsed"]
        .as_f64()
        .or_else(|| ratio(plan))
        .or_else(|| ratio(overall))
        .or_else(|| ratio(pooled))
        .filter(|value| value.is_finite());

    let reset_at_ms = match summary.get("billingCycleEnd") {
        Some(Value::String(value)) => reset_at_ms_from_iso(Some(value))
            .ok_or("Date de cycle Cursor invalide")
            .map(Some)?,
        Some(Value::Null) | None => None,
        Some(_) => return Err("Date de cycle Cursor invalide".to_string()),
    };

    // Independent model allowances cannot be averaged to infer the total.
    let mut windows = Vec::new();
    for (id, label, percent, reset) in [
        (
            "cursor-plan",
            "quota.included",
            plan_percent,
            "quota.resetUnknown",
        ),
        (
            "cursor-auto",
            "quota.autoModel",
            plan["autoPercentUsed"].as_f64(),
            "quota.billingCycle",
        ),
        (
            "cursor-api",
            "quota.apiModels",
            plan["apiPercentUsed"].as_f64(),
            "quota.billingCycle",
        ),
    ] {
        if let Some(percent) = percent.filter(|value| *value >= 0.0) {
            windows.push(QuotaWindow {
                id: id.into(),
                label: UiText::message(label),
                used_percent: clamp_percent(percent),
                reset_at_ms,
                reset_text: Some(UiText::message(reset)),
            });
        }
    }
    if windows.is_empty() {
        return Err("Réponse de quota Grok Build sans pourcentage exploitable".into());
    }
    let used_cents = plan["used"]
        .as_f64()
        .or_else(|| overall["used"].as_f64())
        .or_else(|| pooled["used"].as_f64());
    let on_demand_cents = summary["individualUsage"]["onDemand"]["used"].as_f64();
    let cost = used_cents
        .or(on_demand_cents)
        .map(|_| UsageCost::IncludedOnDemand {
            included: used_cents.unwrap_or_default() / 100.0,
            on_demand: on_demand_cents.unwrap_or_default() / 100.0,
        });
    Ok(ProviderQuota {
        provider: ProviderId::Cursor,
        plan: summary["membershipType"]
            .as_str()
            .map(format_membership)
            .unwrap_or_else(|| "Grok Build".to_string()),
        windows,
        cost,
        reset_offers: Vec::new(),
    })
}

fn format_membership(value: &str) -> String {
    let mut chars = value.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
        .unwrap_or_else(|| "Grok Build".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bounds_bubble_history_without_losing_the_latest_turn_or_fabricating_totals() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE cursorDiskKV (key TEXT, value BLOB);
            WITH RECURSIVE seq(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM seq WHERE x<2050)
            INSERT INTO cursorDiskKV SELECT 'bubbleId:test:' || x, '{}' FROM seq;
            INSERT INTO cursorDiskKV VALUES ('bubbleId:test:large', zeroblob(2097153));",
        )
        .unwrap();
        db.execute(
            "INSERT INTO cursorDiskKV VALUES ('bubbleId:test:last', ?1)",
            [json!({"type":2,"text":"recent","tokenCount":{"inputTokens":3}}).to_string()],
        )
        .unwrap();
        let history = load_bubbles(&db, "test").unwrap();
        assert!(history.activity_truncated && history.incomplete);
        assert_eq!(history.skipped_bubbles, 1);
        assert_eq!(history.latest_assistant.as_deref(), Some("recent"));
        assert!(history.token_usage.is_none());
    }

    #[test]
    fn local_plan_requires_a_session_and_no_access_denial() {
        let mut scope = Scope::default();
        for error in [QuotaError::Invalid, QuotaError::Temporary] {
            let missing = partial_snapshot(Ok(vec![]), Some(Err(error)), scope);
            assert!(!can_show_local_plan(&missing));
        }
        scope.bind("test");
        let denied = partial_snapshot(Ok(vec![]), Some(Err(QuotaError::Access)), scope);
        assert!(!can_show_local_plan(&denied));
        let outage = partial_snapshot(Ok(vec![]), Some(Err(QuotaError::Temporary)), scope);
        assert!(can_show_local_plan(&outage));
    }

    #[test]
    fn rejects_expired_sessions_and_keeps_cookie_headers_sensitive() {
        let claims = URL_SAFE_NO_PAD.encode(br#"{"sub":"test|local","exp":10}"#);
        let token = format!("fixture.{claims}.synthetic");
        let mut scope = Scope::default();
        assert!(session_cookie(&token, 9999, &mut scope)
            .unwrap()
            .is_sensitive());
        assert_eq!(
            session_cookie(&token, 10000, &mut scope).unwrap_err(),
            QuotaError::Access
        );
    }

    #[tokio::test]
    async fn supports_legacy_tokens_and_rejects_malformed_sessions_before_keychain_access() {
        assert!(access_token("header.e30.signature".into()).await.is_ok());
        for invalid in [
            "cursor-safe-storage:v2:test",
            "cursor-safe-storage:v1:!!!",
            "cursor-safe-storage:v1:djEx",
            "cursor-safe-storage:v1:djEw",
            "a..b",
            "a.b.c;other",
        ] {
            assert!(access_token(invalid.into()).await.is_err());
        }
    }

    #[test]
    fn only_reports_active_local_plans_without_inventing_usage() {
        let db = Connection::open_in_memory().unwrap();
        assert!(active_plan(&db).is_none());
        db.execute_batch(
            "CREATE TABLE ItemTable (key TEXT PRIMARY KEY, value TEXT);
            INSERT INTO ItemTable VALUES ('cursorAuth/stripeMembershipType', 'pro'),
                ('cursorAuth/stripeSubscriptionStatus', 'canceled');",
        )
        .unwrap();
        assert!(active_plan(&db).is_none());
        db.execute("UPDATE ItemTable SET value = 'active' WHERE key = 'cursorAuth/stripeSubscriptionStatus'", []).unwrap();
        let local = active_plan(&db).unwrap();
        assert_eq!(local.plan, "Pro");
        assert!(local.windows.is_empty());
        assert!(local.cost.is_none());
        db.execute(
            "UPDATE ItemTable SET value = 'unknown' WHERE key = 'cursorAuth/stripeMembershipType'",
            [],
        )
        .unwrap();
        assert!(active_plan(&db).is_none());
    }

    #[test]
    fn keeps_reported_zeroes_and_never_averages_different_allowances() {
        let mut summary = json!({"individualUsage": {"plan": {"limit": 2000}}});
        assert!(parse_quota(&summary).is_err());
        summary["individualUsage"]["plan"]["autoPercentUsed"] = json!(0);
        summary["individualUsage"]["plan"]["apiPercentUsed"] = json!(60);
        let quota = parse_quota(&summary).unwrap();
        assert_eq!(quota.windows.len(), 2);
        assert_eq!(quota.windows[0].id, "cursor-auto");
        assert_eq!(quota.windows[0].used_percent, 0);
        assert_eq!(quota.windows[1].used_percent, 60);
    }

    #[test]
    fn parses_usage_summary() {
        let quota = parse_quota(&json!({
            "membershipType": "pro",
            "billingCycleEnd": "2030-01-31T00:00:00Z",
            "individualUsage": {"plan": {"used": 1250, "limit": 2000, "totalPercentUsed": 62.5}}
        }))
        .expect("valid Cursor quota");
        assert_eq!(quota.windows[0].used_percent, 63);
        assert_eq!(quota.plan, "Pro");
    }

    #[test]
    fn rejects_empty_usage_summary() {
        assert!(parse_quota(&json!({})).is_err());
    }

    #[test]
    fn groups_all_bubbles_into_user_turns() {
        let connection = Connection::open_in_memory().expect("in-memory database");
        connection
            .execute(
                "CREATE TABLE cursorDiskKV (key TEXT UNIQUE, value BLOB)",
                [],
            )
            .expect("Cursor bubble table");
        for index in 0..8 {
            let value = json!({
                "bubbleId": format!("bubble-{index}"),
                "type": if index % 2 == 0 { 1 } else { 2 },
                "text": format!("message-{index}"),
                "createdAt": 1_000 + index,
                "tokenCount": {"inputTokens": 10, "outputTokens": 2}
            });
            connection
                .execute(
                    "INSERT INTO cursorDiskKV (key, value) VALUES (?1, ?2)",
                    rusqlite::params![format!("bubbleId:composer:{index}"), value.to_string()],
                )
                .expect("bubble row");
        }

        let history = load_bubbles(&connection, "composer").expect("bubble history");
        assert_eq!(history.token_usage.expect("token usage").total, 8 * 12);
        assert_eq!(history.activity_groups.len(), 4);
        assert_eq!(
            history.activity_groups[1].items[0].body.as_raw(),
            Some("message-2")
        );
        assert_eq!(history.last_type, Some(2));
    }

    #[test]
    fn reports_invalid_bubble_json() {
        let connection = Connection::open_in_memory().expect("in-memory database");
        connection
            .execute(
                "CREATE TABLE cursorDiskKV (key TEXT UNIQUE, value BLOB)",
                [],
            )
            .expect("Cursor bubble table");
        connection
            .execute(
                "INSERT INTO cursorDiskKV (key, value) VALUES (?1, ?2)",
                rusqlite::params!["bubbleId:composer:broken", "not-json"],
            )
            .expect("invalid bubble row");

        let history = load_bubbles(&connection, "composer").expect("partial bubble history");
        assert_eq!(history.skipped_bubbles, 1);
    }

    #[test]
    fn preserves_session_headers_when_one_conversation_is_corrupt() {
        let connection = Connection::open_in_memory().expect("in-memory database");
        connection
            .execute(
                "CREATE TABLE cursorDiskKV (key TEXT UNIQUE, value BLOB)",
                [],
            )
            .expect("Cursor bubble table");
        connection
            .execute(
                "INSERT INTO cursorDiskKV (key, value) VALUES (?1, ?2)",
                rusqlite::params![
                    "bubbleId:good:one",
                    json!({
                        "bubbleId": "one",
                        "type": 1,
                        "text": "valid session",
                        "createdAt": 1_000
                    })
                    .to_string()
                ],
            )
            .expect("valid bubble row");
        connection
            .execute(
                "INSERT INTO cursorDiskKV (key, value) VALUES (?1, ?2)",
                rusqlite::params!["bubbleId:broken:one", "not-json"],
            )
            .expect("invalid bubble row");
        let headers = ["good", "broken"]
            .into_iter()
            .map(|composer_id| HeaderRow {
                composer_id: composer_id.to_string(),
                workspace_id: "workspace".to_string(),
                created_at: 1_000,
                updated_at: 1_000,
                value: json!({"name": composer_id}).to_string(),
            })
            .collect();

        let (sessions, warning) =
            sessions_from_headers(&connection, headers).expect("partial Cursor sessions");

        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].id, "cursor:good");
        assert_eq!(sessions[1].id, "cursor:broken");
        assert!(sessions[1].activity_groups.is_empty());
        assert!(warning.is_some());
    }

    #[tokio::test]
    #[ignore = "requiert la session Grok Build, le Trousseau et une lecture authentifiée"]
    async fn reads_live_build_quota() {
        let quota = load_quota(&mut Scope::default())
            .await
            .expect("lecture du quota Grok Build");
        assert!(!quota.windows.is_empty());
    }

    #[test]
    #[ignore = "dépend des données Cursor installées sur la machine"]
    fn reads_local_composers() {
        assert!(!load_sessions()
            .expect("historique Cursor local")
            .0
            .is_empty());
    }
}
