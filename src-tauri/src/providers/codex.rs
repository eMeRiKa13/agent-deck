use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Mutex, OnceLock},
    time::UNIX_EPOCH,
};

use chrono::DateTime;
use rusqlite::Connection;
use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader as TokioBufReader},
    process::Command,
    time::{timeout, Duration},
};

use crate::{
    domain::{
        ActivityGroup, ActivityItem, ActivityKind, ActivityStatus, AgentSession, ProviderId,
        ProviderQuota, ProviderSessionDetails, QuotaWindow, ResetOffer, SessionMetrics,
        SessionStatus, SubagentSummary, TokenUsage, TokenUsageQuality, UiText, UsageCost,
    },
    providers::{
        partial_snapshot,
        quota::{QuotaError, Scope},
        ProviderSnapshot,
    },
    utils::{
        clamp_percent, event_timestamp_ms, home_dir, normalize_epoch_ms, project_name,
        reset_at_ms_from_epoch, tail_lines, truncate,
    },
};

// Load local history off the async runtime and treat app-server quota access as optional data.
pub(super) async fn load(include_quotas: bool) -> ProviderSnapshot {
    let sessions = match tokio::task::spawn_blocking(load_sessions).await {
        Ok(result) => result,
        Err(error) => Err(format!("Lecture Codex interrompue : {error}")),
    };
    let mut scope = Scope::default();
    let quota = if include_quotas {
        Some(load_quota(&mut scope).await)
    } else {
        None
    };
    partial_snapshot(sessions, quota, scope)
}

#[derive(Clone, Debug)]
struct ThreadRow {
    id: String,
    rollout_path: String,
    created_at: i64,
    updated_at: i64,
    cwd: String,
    title: String,
    branch: String,
    model: String,
    reasoning_effort: String,
    token_count: u64,
    preview: String,
    first_user_message: String,
    parent_thread_id: Option<String>,
    agent_nickname: Option<String>,
    agent_role: Option<String>,
    agent_path: Option<String>,
    is_subagent: bool,
}

struct CodexHistory {
    activity_groups: Vec<ActivityGroup>,
    activity_truncated: bool,
    token_usage: Option<TokenUsage>,
    context_window_tokens: Option<u64>,
    last_turn_duration_ms: Option<u64>,
    collaboration_mode: Option<String>,
}

#[derive(Clone, Debug)]
struct IndexedThreadName {
    title: String,
    updated_at_ms: Option<i64>,
}

#[derive(Clone)]
struct CachedThreadNames {
    file_len: u64,
    file_modified_ns: u128,
    names: HashMap<String, String>,
}

static THREAD_NAME_CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedThreadNames>>> = OnceLock::new();

// Load the newest visible Codex threads from the most relevant local state database.
fn load_sessions() -> Result<Vec<AgentSession>, String> {
    sessions_at(&home_dir()?)
}

fn sessions_at(home: &Path) -> Result<Vec<AgentSession>, String> {
    let db_path = find_codex_state_db(home).ok_or("Aucun état local Codex trouvé")?;
    let indexed_thread_names = cached_thread_names(&home.join(".codex/session_index.jsonl"));

    let connection = Connection::open_with_flags(&db_path, crate::utils::READ_ONLY)
        .map_err(|error| format!("Base Codex illisible : {error}"))?;
    connection.busy_timeout(Duration::from_millis(400)).ok();

    let mut statement = connection
        .prepare(
            "SELECT id, COALESCE(rollout_path, ''),
                    COALESCE(created_at_ms, created_at * 1000, 0),
                    COALESCE(updated_at_ms, updated_at * 1000, 0),
                    substr(COALESCE(cwd, ''), 1, 4096), substr(COALESCE(title, ''), 1, 1024),
                    substr(COALESCE(git_branch, ''), 1, 512), substr(COALESCE(model, ''), 1, 256),
                    COALESCE(tokens_used, 0), substr(COALESCE(preview, ''), 1, 1024),
                    substr(COALESCE(first_user_message, ''), 1, 1024),
                    substr(COALESCE(reasoning_effort, ''), 1, 128),
                    substr(COALESCE(source, ''), 1, 16384), substr(agent_nickname, 1, 256),
                    substr(agent_role, 1, 256), substr(agent_path, 1, 4096),
                    substr(COALESCE(thread_source, ''), 1, 128)
             FROM threads
             WHERE COALESCE(archived, 0) = 0
               AND length(id) BETWEEN 1 AND 512 AND length(COALESCE(rollout_path, '')) <= 4096
               AND (COALESCE(title, '') <> '' OR COALESCE(first_user_message, '') <> '')
             ORDER BY COALESCE(updated_at_ms, updated_at * 1000, 0) DESC
             LIMIT 80",
        )
        .map_err(|error| format!("Schéma Codex incompatible : {error}"))?;

    let rows = statement
        .query_map([], |row| {
            Ok(ThreadRow {
                id: row.get(0)?,
                rollout_path: row.get(1)?,
                created_at: row.get(2)?,
                updated_at: row.get(3)?,
                cwd: row.get(4)?,
                title: row.get(5)?,
                branch: row.get(6)?,
                model: row.get(7)?,
                token_count: row.get::<_, i64>(8)?.max(0) as u64,
                preview: row.get(9)?,
                first_user_message: row.get(10)?,
                reasoning_effort: row.get(11)?,
                parent_thread_id: parent_thread_id(&row.get::<_, String>(12)?),
                agent_nickname: row.get(13)?,
                agent_role: row.get(14)?,
                agent_path: row.get(15)?,
                is_subagent: row.get::<_, String>(16)? == "subagent",
            })
        })
        .map_err(|error| error.to_string())?;

    let rows = rows
        .map(|row| row.map_err(|error| error.to_string()))
        .collect::<Result<Vec<_>, _>>()?;
    let roots = rows
        .iter()
        .filter(|row| !row.is_subagent)
        .take(10)
        .cloned()
        .collect::<Vec<_>>();
    roots
        .into_iter()
        .map(|row| {
            let subagents = rows
                .iter()
                .filter(|candidate| candidate.parent_thread_id.as_deref() == Some(row.id.as_str()))
                .map(subagent_summary)
                .collect();
            let indexed_title = indexed_thread_names.get(&row.id).map(String::as_str);
            thread_to_session(home, row, subagents, indexed_title)
        })
        .collect()
}

// Read optional app-level thread names without making the SQLite session source depend on them.
fn cached_thread_names(path: &Path) -> HashMap<String, String> {
    let Some((file_len, file_modified_ns)) = file_fingerprint(path) else {
        return HashMap::new();
    };
    let cache = THREAD_NAME_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(names) = cache.lock().ok().and_then(|cache| {
        cache
            .get(path)
            .filter(|cached| {
                cached.file_len == file_len && cached.file_modified_ns == file_modified_ns
            })
            .map(|cached| cached.names.clone())
    }) {
        return names;
    }

    let names = parse_thread_names(path).unwrap_or_default();
    let Some((current_len, current_modified_ns)) = file_fingerprint(path) else {
        return names;
    };
    if current_len != file_len || current_modified_ns != file_modified_ns {
        return names;
    }

    if let Ok(mut cache) = cache.lock() {
        if cache.len() >= 64 {
            cache.clear();
        }
        cache.insert(
            path.to_path_buf(),
            CachedThreadNames {
                file_len,
                file_modified_ns,
                names: names.clone(),
            },
        );
    }
    names
}

fn file_fingerprint(path: &Path) -> Option<(u64, u128)> {
    let metadata = crate::utils::regular_file(path).ok()?.metadata().ok()?;
    let modified_ns = metadata
        .modified()
        .ok()
        .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    Some((metadata.len(), modified_ns))
}

// Parse append-only name events and keep the newest valid timestamp for each thread.
fn parse_thread_names(path: &Path) -> Result<HashMap<String, String>, String> {
    let tail = tail_lines(path, 8 * 1024 * 1024, 32_768)?;
    let mut names = HashMap::<String, IndexedThreadName>::new();
    for line in tail.lines {
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(id) = value["id"]
            .as_str()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        else {
            continue;
        };
        let Some(title) = value["thread_name"]
            .as_str()
            .map(str::trim)
            .filter(|title| !title.is_empty())
        else {
            continue;
        };
        let updated_at_ms = value["updated_at"]
            .as_str()
            .and_then(|timestamp| DateTime::parse_from_rfc3339(timestamp).ok())
            .map(|timestamp| timestamp.timestamp_millis());
        let candidate = IndexedThreadName {
            title: title.to_string(),
            updated_at_ms,
        };
        let replace = names.get(id).is_none_or(|current| {
            match (current.updated_at_ms, candidate.updated_at_ms) {
                (Some(current), Some(candidate)) => candidate >= current,
                (None, Some(_)) => true,
                (Some(_), None) => false,
                (None, None) => true,
            }
        });
        if replace {
            names.insert(id.to_string(), candidate);
        }
    }
    Ok(names
        .into_iter()
        .map(|(id, entry)| (id, entry.title))
        .collect())
}

fn parent_thread_id(source: &str) -> Option<String> {
    serde_json::from_str::<Value>(source).ok()?["subagent"]["thread_spawn"]["parent_thread_id"]
        .as_str()
        .map(str::to_string)
}

fn status_from_updated_at(updated_at: i64) -> SessionStatus {
    let age_seconds = (crate::utils::now_ms() - normalize_epoch_ms(updated_at)).max(0) / 1_000;
    if age_seconds < 100 {
        SessionStatus::Working
    } else {
        SessionStatus::Completed
    }
}

fn subagent_summary(row: &ThreadRow) -> SubagentSummary {
    SubagentSummary {
        id: row.id.clone(),
        name: row
            .agent_nickname
            .clone()
            .or_else(|| {
                row.agent_path
                    .as_deref()
                    .and_then(|path| path.rsplit('/').next())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| "Sous-agent".to_string()),
        role: row.agent_role.clone(),
        model: non_empty(&row.model),
        reasoning_effort: non_empty(&row.reasoning_effort),
        status: status_from_updated_at(row.updated_at),
    }
}

// Prefer a readable database with the newest thread instead of relying on path order.
fn find_codex_state_db(home: &Path) -> Option<PathBuf> {
    [
        home.join(".codex/state_5.sqlite"),
        home.join(".codex/sqlite/state_5.sqlite"),
    ]
    .into_iter()
    .filter(|path| path.exists())
    .max_by_key(|path| codex_db_rank(path))
}

// Rank readable schemas first, then use latest thread activity and file modification as tie-breakers.
fn codex_db_rank(path: &Path) -> (bool, i64, u128) {
    let latest_thread_ms = Connection::open_with_flags(path, crate::utils::READ_ONLY)
        .ok()
        .and_then(|connection| {
            connection
                .query_row(
                    "SELECT MAX(COALESCE(updated_at_ms, updated_at * 1000, 0)) FROM threads",
                    [],
                    |row| row.get::<_, Option<i64>>(0),
                )
                .ok()
                .flatten()
        });
    let modified_ns = path
        .metadata()
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    (
        latest_thread_ms.is_some(),
        latest_thread_ms.unwrap_or_default(),
        modified_ns,
    )
}

// Only the documented history directories can supply activity. Never follow
// arbitrary paths from the SQLite row, even when they name a JSONL file.
fn rollout_allowed(home: &Path, path: &Path) -> bool {
    path.is_absolute()
        && path.extension().is_some_and(|ext| ext == "jsonl")
        && !path
            .components()
            .any(|c| c == std::path::Component::ParentDir)
        && [".codex/sessions", ".codex/archived_sessions"]
            .iter()
            .any(|root| path.starts_with(home.join(root)))
}

// Convert one database thread and its recent rollout events into the shared session model.
fn thread_to_session(
    home: &Path,
    row: ThreadRow,
    subagents: Vec<SubagentSummary>,
    indexed_title: Option<&str>,
) -> Result<AgentSession, String> {
    let path = PathBuf::from(&row.rollout_path);
    let history = rollout_allowed(home, &path)
        .then(|| parse_history(&path, row.updated_at).ok())
        .flatten()
        .unwrap_or_else(|| CodexHistory {
            activity_groups: Vec::new(),
            activity_truncated: !row.rollout_path.is_empty(),
            token_usage: TokenUsage::total_only(row.token_count),
            context_window_tokens: None,
            last_turn_duration_ms: None,
            collaboration_mode: None,
        });
    let summary_source = [&row.preview, &row.first_user_message, &row.title]
        .into_iter()
        .find(|value| !value.trim().is_empty())
        .map(|value| value.as_str());
    let age_seconds = (crate::utils::now_ms() - normalize_epoch_ms(row.updated_at)).max(0) / 1_000;
    let last_kind = history
        .activity_groups
        .last()
        .and_then(|group| group.items.last())
        .map(|item| item.kind);
    let status = if age_seconds < 100 {
        SessionStatus::Working
    } else if matches!(last_kind, Some(ActivityKind::User)) && age_seconds < 900 {
        SessionStatus::Attention
    } else if matches!(last_kind, Some(ActivityKind::Assistant)) && age_seconds < 900 {
        SessionStatus::Waiting
    } else {
        SessionStatus::Completed
    };

    Ok(AgentSession {
        id: format!("codex:{}", row.id),
        provider: ProviderId::Codex,
        title: session_title(indexed_title, &row.title, &row.first_user_message),
        project: project_name(&row.cwd),
        branch: if row.branch.is_empty() {
            "—".to_string()
        } else {
            row.branch
        },
        model: non_empty(&row.model),
        status,
        started_at_ms: normalize_epoch_ms(row.created_at),
        updated_at_ms: normalize_epoch_ms(row.updated_at),
        token_usage: history
            .token_usage
            .or_else(|| TokenUsage::total_only(row.token_count)),
        metrics: SessionMetrics {
            turn_count: Some(history.activity_groups.len() as u32),
            tool_call_count: Some(tool_call_count(&history.activity_groups)),
            context_window_tokens: history.context_window_tokens,
            last_turn_duration_ms: history.last_turn_duration_ms,
            ..SessionMetrics::default()
        },
        provider_details: ProviderSessionDetails::Codex {
            reasoning_effort: non_empty(&row.reasoning_effort),
            collaboration_mode: history.collaboration_mode,
            subagents,
        },
        summary: summary_source
            .map(|value| UiText::from(truncate(value, 180)))
            .unwrap_or_else(|| UiText::message("generated.codexConversation")),
        activity_groups: history.activity_groups,
        activity_truncated: history.activity_truncated,
    })
}

fn session_title(
    indexed_title: Option<&str>,
    sqlite_title: &str,
    first_user_message: &str,
) -> UiText {
    let source = indexed_title
        .filter(|title| !title.trim().is_empty())
        .or_else(|| (!sqlite_title.trim().is_empty()).then_some(sqlite_title))
        .or_else(|| (!first_user_message.trim().is_empty()).then_some(first_user_message));
    source
        .map(|title| UiText::from(truncate(title, 74)))
        .unwrap_or_else(|| UiText::message("generated.codexConversation"))
}

fn non_empty(value: &str) -> Option<String> {
    (!value.trim().is_empty()).then(|| value.to_string())
}

fn tool_call_count(groups: &[ActivityGroup]) -> u32 {
    groups
        .iter()
        .flat_map(|group| &group.items)
        .filter(|item| item.kind == ActivityKind::Tool)
        .map(|item| item.count.unwrap_or(1))
        .sum()
}

fn timestamp_ms(value: &Value, fallback_ms: i64) -> i64 {
    event_timestamp_ms(value["timestamp"].as_str(), fallback_ms)
}

fn activity_item(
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

fn ensure_group(groups: &mut Vec<ActivityGroup>, fallback_ms: i64, index: usize) -> usize {
    if groups.last().is_none_or(|group| {
        matches!(
            group.status,
            Some(ActivityStatus::Completed | ActivityStatus::Error | ActivityStatus::Cancelled)
        )
    }) {
        groups.push(ActivityGroup {
            id: format!("codex-turn-{index}"),
            started_at_ms: fallback_ms,
            completed_at_ms: None,
            status: None,
            items: Vec::new(),
        });
    }
    groups.len() - 1
}

fn parse_token_usage(info: &Value) -> Option<TokenUsage> {
    let usage = &info["total_token_usage"];
    let total = usage["total_tokens"].as_u64()?;
    (total > 0).then_some(TokenUsage {
        quality: TokenUsageQuality::Detailed,
        total,
        input: usage["input_tokens"].as_u64(),
        output: usage["output_tokens"].as_u64(),
        cached_input: usage["cached_input_tokens"].as_u64(),
        cache_write_input: usage["cache_write_input_tokens"].as_u64(),
        reasoning_output: usage["reasoning_output_tokens"].as_u64(),
    })
}

// Normalize the recent rollout stream into provider-agnostic activity groups.
fn parse_history(path: &Path, fallback_ms: i64) -> Result<CodexHistory, String> {
    let tail = tail_lines(path, 512 * 1024, 8192)
        .map_err(|error| format!("Historique Codex illisible ({}): {error}", path.display()))?;
    let mut groups = Vec::new();
    let mut pending_tools: HashMap<String, String> = HashMap::new();
    let mut token_usage = None;
    let mut context_window_tokens = None;
    let mut last_turn_duration_ms = None;
    let mut collaboration_mode = None;
    for (index, line) in tail.lines.iter().enumerate() {
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let payload = &value["payload"];
        let payload_type = payload["type"].as_str().unwrap_or_default();
        let event_ms = timestamp_ms(&value, fallback_ms);
        match payload_type {
            "task_started" => {
                groups.push(ActivityGroup {
                    id: payload["turn_id"]
                        .as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("codex-turn-{index}")),
                    started_at_ms: event_ms,
                    completed_at_ms: None,
                    status: Some(ActivityStatus::Running),
                    items: Vec::new(),
                });
            }
            "user_message" if value["type"] == "event_msg" => {
                if let Some(body) = payload["message"].as_str() {
                    let group = ensure_group(&mut groups, event_ms, index);
                    groups[group].status = None;
                    groups[group].items.push(activity_item(
                        format!("codex-user-{index}"),
                        ActivityKind::User,
                        UiText::message("generated.you"),
                        UiText::from(truncate(body, 360)),
                        event_ms,
                    ));
                }
            }
            "agent_message" if value["type"] == "event_msg" => {
                if let Some(body) = payload["message"].as_str() {
                    let group = ensure_group(&mut groups, event_ms, index);
                    groups[group].status = None;
                    groups[group].items.push(activity_item(
                        format!("codex-assistant-{index}"),
                        ActivityKind::Assistant,
                        UiText::from("Codex"),
                        UiText::from(truncate(body, 360)),
                        event_ms,
                    ));
                }
            }
            "custom_tool_call" | "function_call" => {
                let name = payload["name"].as_str().unwrap_or("Outil");
                let namespace = payload["namespace"].as_str();
                let label =
                    namespace.map_or_else(|| name.to_string(), |ns| format!("{ns} · {name}"));
                let call_id = payload["call_id"].as_str().unwrap_or(name).to_string();
                let group = ensure_group(&mut groups, event_ms, index);
                groups[group].status = None;
                if let Some(existing) = groups[group].items.iter_mut().find(|item| {
                    item.kind == ActivityKind::Tool && item.title.as_raw() == Some(label.as_str())
                }) {
                    existing.count = Some(existing.count.unwrap_or(1) + 1);
                    pending_tools.insert(call_id, existing.id.clone());
                } else {
                    let item_id = format!("codex-tool-{index}");
                    let mut item = activity_item(
                        item_id.clone(),
                        ActivityKind::Tool,
                        UiText::from(label),
                        UiText::message("generated.localToolExecution"),
                        event_ms,
                    );
                    item.status = Some(ActivityStatus::Running);
                    groups[group].items.push(item);
                    pending_tools.insert(call_id, item_id);
                }
            }
            "custom_tool_call_output" | "function_call_output" => {
                if let Some(call_id) = payload["call_id"].as_str() {
                    if let Some(item_id) = pending_tools.remove(call_id) {
                        if let Some(item) = groups
                            .iter_mut()
                            .flat_map(|group| &mut group.items)
                            .find(|item| item.id == item_id)
                        {
                            item.status = Some(ActivityStatus::Completed);
                        }
                    }
                }
            }
            "sub_agent_activity" => {
                let group = ensure_group(&mut groups, event_ms, index);
                groups[group].status = None;
                groups[group].items.push(activity_item(
                    format!("codex-subagent-{index}"),
                    ActivityKind::Subagent,
                    UiText::from(
                        payload["agent_path"]
                            .as_str()
                            .and_then(|path| path.rsplit('/').next())
                            .unwrap_or("Sous-agent"),
                    ),
                    UiText::message("generated.subagentActivity"),
                    event_ms,
                ));
            }
            "task_complete" | "turn_complete" => {
                let group = ensure_group(&mut groups, event_ms, index);
                groups[group].completed_at_ms = Some(event_ms);
                groups[group].status = Some(ActivityStatus::Completed);
                let duration = payload["duration_ms"].as_u64();
                last_turn_duration_ms = duration.or(last_turn_duration_ms);
                if let Some(duration) = duration {
                    if let Some(item) = groups[group].items.last_mut() {
                        item.duration_ms = Some(duration);
                    }
                }
            }
            "turn_aborted" => {
                let group = ensure_group(&mut groups, event_ms, index);
                groups[group].items.push(activity_item(
                    format!("codex-system-{index}"),
                    ActivityKind::System,
                    UiText::message("generated.taskCancelled"),
                    UiText::message("generated.taskCancelledBody"),
                    event_ms,
                ));
                groups[group].completed_at_ms = Some(event_ms);
                groups[group].status = Some(ActivityStatus::Cancelled);
            }
            "token_count" => {
                token_usage = parse_token_usage(&payload["info"]).or(token_usage);
                context_window_tokens = payload["info"]["model_context_window"]
                    .as_u64()
                    .or(context_window_tokens);
            }
            _ => {}
        }
        if value["type"] == "turn_context" {
            collaboration_mode = payload["collaboration_mode"]["mode"]
                .as_str()
                .map(str::to_string)
                .or(collaboration_mode);
        }
    }
    groups.retain(|group| !group.items.is_empty());
    let mut activity_truncated = tail.truncated;
    if groups.len() > 20 {
        groups.drain(..groups.len() - 20);
        activity_truncated = true;
    }
    Ok(CodexHistory {
        activity_groups: groups,
        activity_truncated,
        token_usage,
        context_window_tokens,
        last_turn_duration_ms,
        collaboration_mode,
    })
}

// Exchange the minimum RPC messages required to read the authenticated account and its limits.
async fn load_quota(scope: &mut Scope) -> Result<ProviderQuota, QuotaError> {
    let binary = find_codex_binary().ok_or(QuotaError::Invalid)?;
    let mut child = Command::new(&binary)
        .arg("app-server")
        .arg("--stdio")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| QuotaError::Temporary)?;

    let mut stdin = child.stdin.take().ok_or(QuotaError::Temporary)?;
    let stdout = child.stdout.take().ok_or(QuotaError::Temporary)?;
    let mut lines = TokioBufReader::new(stdout.take(2 * 1024 * 1024 + 1)).lines();

    async fn send(stdin: &mut tokio::process::ChildStdin, value: Value) -> Result<(), QuotaError> {
        stdin
            .write_all(format!("{value}\n").as_bytes())
            .await
            .map_err(|_| QuotaError::Temporary)
    }

    let exchange = async {
        send(
            &mut stdin,
            json!({
                "method": "initialize",
                "id": 0,
                "params": {"clientInfo": {"name": "agent-deck", "title": "Agent Deck", "version": "0.1.0"}}
            }),
        )
        .await?;

        let mut initialized = false;
        let mut account: Option<Value> = None;
        let mut rate_limits = None;
        let mut remaining = 2 * 1024 * 1024usize;
        while let Some(line) = lines.next_line().await.map_err(|_| QuotaError::Temporary)? {
            remaining = remaining
                .checked_sub(line.len() + 1)
                .ok_or(QuotaError::Invalid)?;
            let mut value: Value = serde_json::from_str(&line).map_err(|_| QuotaError::Invalid)?;
            if value["id"] == 0 && !initialized {
                if value.get("error").is_some() {
                    return Err(QuotaError::Access);
                }
                initialized = true;
                send(&mut stdin, json!({"method": "initialized", "params": {}})).await?;
                send(
                    &mut stdin,
                    json!({"method": "account/read", "id": 1, "params": {"refreshToken": false}}),
                )
                .await?;
                send(
                    &mut stdin,
                    json!({"method": "account/rateLimits/read", "id": 2, "params": {}}),
                )
                .await?;
            } else if initialized && value["id"] == 1 {
                let mut result = rpc_result(&mut value)?;
                bind_account(&result, scope)?;
                // Discard all other account fields before waiting for rate limits.
                let plan = result["account"].get_mut("planType").map(Value::take);
                account = Some(json!({"account": {"planType": plan}}));
            } else if initialized && value["id"] == 2 {
                // An out-of-order temporary error still needs the account reply.
                rate_limits = Some(rpc_result(&mut value));
            }
            if account.is_some() && rate_limits.is_some() {
                break;
            }
        }
        complete_quota_exchange(account, rate_limits.transpose()?)
    };

    let result = timeout(Duration::from_secs(12), exchange).await;
    child.kill().await.ok();
    let (account, limits) = result.map_err(|_| QuotaError::Temporary)??;
    parse_quota(&account, &limits).map_err(|_| QuotaError::Invalid)
}

fn rpc_result(value: &mut Value) -> Result<Value, QuotaError> {
    if let Some(error) = value.get("error") {
        // Never propagate provider messages or classify free-form text as retryable.
        return Err(match error["code"].as_i64() {
            Some(401 | 403) => QuotaError::Access,
            Some(408 | 429 | 500..=599) => QuotaError::Temporary,
            _ => QuotaError::Invalid,
        });
    }
    value
        .get_mut("result")
        .map(Value::take)
        .ok_or(QuotaError::Invalid)
}

fn bind_account(result: &Value, scope: &mut Scope) -> Result<(), QuotaError> {
    let account = result.get("account").ok_or(QuotaError::Invalid)?;
    if account.is_null() {
        return Err(QuotaError::Access);
    }
    if !account.is_object() {
        return Err(QuotaError::Invalid);
    }
    let id = account["accountId"].as_str().filter(|s| !s.is_empty());
    let email = account["email"].as_str().filter(|s| !s.is_empty());
    if id.is_some() || email.is_some() {
        scope.bind((id, email, account["planType"].as_str()));
    }
    Ok(())
}

fn complete_quota_exchange(
    account: Option<Value>,
    rate_limits: Option<Value>,
) -> Result<(Value, Value), QuotaError> {
    Ok((
        account.ok_or(QuotaError::Temporary)?,
        rate_limits.ok_or(QuotaError::Temporary)?,
    ))
}

// Production never resolves an executable from the process PATH or a relative path.
fn find_codex_binary() -> Option<PathBuf> {
    #[cfg(debug_assertions)]
    if let Some(binary) = std::env::var_os("CODEX_PATH")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute() && path.is_file())
    {
        return Some(binary);
    }
    bundled_codex_binary(Path::new("/Applications"))
        .or_else(|| bundled_codex_binary(&home_dir().ok()?.join("Applications")))
}

fn bundled_codex_binary(applications: &Path) -> Option<PathBuf> {
    ["ChatGPT.app", "Codex.app"].into_iter().find_map(|app| {
        let resources = applications.join(app).join("Contents/Resources");
        if resources.canonicalize().ok()? != resources {
            return None;
        }
        [
            "codex-cli/bin/codex",
            "codex-cli/CodexCLI.app/Contents/MacOS/codex",
            "codex",
        ]
        .into_iter()
        .filter_map(|relative| resources.join(relative).canonicalize().ok())
        .find(|path| path.starts_with(&resources) && path.is_file())
    })
}

// Validate the private RPC response before translating it into the stable dashboard model.
fn parse_quota(account: &Value, response: &Value) -> Result<ProviderQuota, String> {
    let account = account
        .get("account")
        .filter(|value| value.is_object())
        .ok_or_else(|| "Réponse compte Codex incomplète".to_string())?;
    let snapshot = response
        .get("rateLimits")
        .filter(|value| value.is_object())
        .or_else(|| {
            response
                .get("rateLimitsByLimitId")?
                .get("codex")
                .filter(|value| value.is_object())
        })
        .ok_or_else(|| "Réponse quotas Codex incomplète".to_string())?;
    let source_windows = ["primary", "secondary"]
        .into_iter()
        .filter_map(|key| {
            snapshot
                .get(key)
                .filter(|window| window.is_object())
                .map(|window| (key, window))
        })
        .collect::<Vec<_>>();
    if source_windows.is_empty() {
        return Err("Réponse quotas Codex sans fenêtre d’utilisation".to_string());
    }
    if source_windows
        .iter()
        .any(|(_, window)| !window["usedPercent"].is_number())
    {
        return Err("Fenêtre de quota Codex sans pourcentage utilisé".to_string());
    }
    let has_single_window = source_windows.len() == 1;
    let mut windows = Vec::new();
    for (key, window) in source_windows {
        let duration_minutes = window["windowDurationMins"]
            .as_i64()
            .or_else(|| window["window_minutes"].as_i64());
        let (id, label) = codex_window_identity(key, duration_minutes, has_single_window);
        windows.push(QuotaWindow {
            id: id.to_string(),
            label: UiText::message(label),
            used_percent: clamp_percent(window["usedPercent"].as_f64().unwrap_or_default()),
            reset_at_ms: reset_at_ms_from_epoch(window["resetsAt"].as_i64()),
            reset_text: None,
        });
    }
    let credits = snapshot["credits"]["balance"]
        .as_str()
        .and_then(|balance| balance.parse::<f64>().ok())
        .map(|value| UsageCost::Credits { value });
    Ok(ProviderQuota {
        provider: ProviderId::Codex,
        plan: title_case(account["planType"].as_str().unwrap_or("Codex")),
        windows,
        cost: credits,
        reset_offers: parse_reset_offers(response, crate::utils::now_ms()),
    })
}

// Only project reset counts and expiry dates; redemption identifiers stay in the provider.
fn parse_reset_offers(response: &Value, now: i64) -> Vec<ResetOffer> {
    let summary = &response["rateLimitResetCredits"];
    let Some(count) = summary["availableCount"]
        .as_u64()
        .and_then(|count| u32::try_from(count).ok())
    else {
        return Vec::new();
    };
    if count == 0 {
        return Vec::new();
    }
    let Some(credits) = summary["credits"].as_array() else {
        return vec![ResetOffer {
            count,
            expires_at_ms: None,
        }];
    };
    let mut offers = credits
        .iter()
        .filter_map(|credit| {
            if credit["status"] != "available" || credit["resetType"] != "codexRateLimits" {
                return None;
            }
            let expires_at_ms = match credit.get("expiresAt") {
                Some(Value::Number(value)) => {
                    Some(reset_at_ms_from_epoch(value.as_i64()).filter(|expiry| *expiry > now)?)
                }
                Some(Value::Null) | None => None,
                _ => return None,
            };
            Some(ResetOffer {
                count: 1,
                expires_at_ms,
            })
        })
        .take(count as usize)
        .collect::<Vec<_>>();
    // The API may provide a count without the complete detail list.
    let unlisted = count.saturating_sub(credits.len().try_into().unwrap_or(u32::MAX));
    if unlisted > 0 {
        offers.push(ResetOffer {
            count: unlisted,
            expires_at_ms: None,
        });
    }
    offers
}

// Preserve stable window IDs while supporting both current and legacy rate-limit payloads.
fn codex_window_identity(
    key: &str,
    duration_minutes: Option<i64>,
    has_single_window: bool,
) -> (&'static str, &'static str) {
    match duration_minutes {
        Some(300) => ("codex-session", "quota.fiveHours"),
        Some(10_080) => ("codex-global", "quota.weekly"),
        Some(minutes) if minutes >= 24 * 60 => ("codex-global", "quota.global"),
        _ if has_single_window => ("codex-global", "quota.global"),
        _ if key == "primary" => ("codex-session", "quota.session"),
        _ => ("codex-global", "quota.global"),
    }
}

fn title_case(value: &str) -> String {
    value
        .split('_')
        .map(|part| {
            let mut chars = part.chars();
            chars
                .next()
                .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use std::{fs, time::SystemTime};

    use super::*;

    struct TemporaryHome(PathBuf);

    impl TemporaryHome {
        fn new(name: &str) -> Self {
            let unique = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock after Unix epoch")
                .as_nanos();
            let path = crate::utils::test_dir().join(format!(
                "agent-deck-codex-{name}-{}-{unique}",
                std::process::id()
            ));
            fs::create_dir_all(path.join(".codex/sqlite")).expect("create temporary Codex home");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn create_state_db(&self, nested: bool, updated_at_ms: i64) -> PathBuf {
            let path = if nested {
                self.0.join(".codex/sqlite/state_5.sqlite")
            } else {
                self.0.join(".codex/state_5.sqlite")
            };
            let connection = Connection::open(&path).expect("create state database");
            connection
                .execute(
                    "CREATE TABLE threads (updated_at_ms INTEGER, updated_at INTEGER)",
                    [],
                )
                .expect("create threads table");
            connection
                .execute(
                    "INSERT INTO threads (updated_at_ms, updated_at) VALUES (?1, 0)",
                    [updated_at_ms],
                )
                .expect("insert thread timestamp");
            path
        }

        fn write_session_index(&self, content: &str) -> PathBuf {
            let path = self.0.join(".codex/session_index.jsonl");
            fs::write(&path, content).expect("write session index");
            path
        }
    }

    impl Drop for TemporaryHome {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).ok();
        }
    }

    #[test]
    fn reads_only_confined_rollouts_and_keeps_other_headers_in_read_only_mode() {
        let home = TemporaryHome::new("confined");
        let path = home.path().join(".codex/state_5.sqlite");
        let db = Connection::open(&path).unwrap();
        db.execute_batch("CREATE TABLE threads (
            id TEXT, rollout_path TEXT, created_at_ms INTEGER, created_at INTEGER, updated_at_ms INTEGER,
            updated_at INTEGER, cwd TEXT, title TEXT, git_branch TEXT, model TEXT, tokens_used INTEGER,
            preview TEXT, first_user_message TEXT, reasoning_effort TEXT, source TEXT,
            agent_nickname TEXT, agent_role TEXT, agent_path TEXT, thread_source TEXT, archived INTEGER
        );").unwrap();
        std::fs::create_dir(home.path().join(".codex/sessions")).unwrap();
        for (id, name) in [
            ("local", ".codex/sessions/sample.jsonl"),
            ("outside", "other.jsonl"),
        ] {
            let file = home.path().join(name);
            std::fs::write(
                &file,
                json!({"type":"event_msg","payload":{"type":"user_message","message":id}})
                    .to_string(),
            )
            .unwrap();
            db.execute(
                "INSERT INTO threads (id,title,rollout_path) VALUES (?1,?1,?2)",
                rusqlite::params![id, file.to_str().unwrap()],
            )
            .unwrap();
        }
        drop(db);
        let sessions = sessions_at(home.path()).unwrap();
        assert_eq!(sessions.len(), 2);
        let local = sessions.iter().find(|s| s.id == "codex:local").unwrap();
        assert_eq!(local.activity_groups.len(), 1);
        let outside = sessions.iter().find(|s| s.id == "codex:outside").unwrap();
        assert!(outside.activity_groups.is_empty() && outside.activity_truncated);
        let reader = Connection::open_with_flags(path, crate::utils::READ_ONLY).unwrap();
        assert!(reader.is_readonly(rusqlite::MAIN_DB).unwrap());
    }

    #[test]
    fn confines_rollouts_to_session_directories() {
        let root = TemporaryHome::new("paths");
        let allowed = |name: &str| rollout_allowed(root.path(), &root.path().join(name));
        assert!(allowed(".codex/sessions/2030/01/01/example.jsonl"));
        assert!(allowed(".codex/archived_sessions/example.jsonl"));
        for path in [
            ".codex/sessions/../other.jsonl",
            ".codex/sessions-other/test.jsonl",
            ".codex/sessions/test.txt",
            ".codex/session_index.jsonl",
            "unrelated.jsonl",
        ] {
            assert!(!allowed(path));
        }
    }

    #[test]
    fn logout_and_account_changes_disallow_previous_limits() {
        let mut a = Scope::default();
        let mut b = Scope::default();
        bind_account(&json!({"account":{"email":"a@example.test"}}), &mut a).unwrap();
        bind_account(&json!({"account":{"email":"b@example.test"}}), &mut b).unwrap();
        assert!(a != b);
        assert_eq!(
            bind_account(&json!({"account":null}), &mut b),
            Err(QuotaError::Access)
        );
        assert_eq!(
            rpc_result(&mut json!({"error":{"message":"private","code":401}})),
            Err(QuotaError::Access)
        );
        assert_eq!(
            rpc_result(&mut json!({"error":{"message":"private","code":503}})),
            Err(QuotaError::Temporary)
        );
    }

    #[test]
    fn maps_current_single_global_rate_limit_response() {
        let account =
            json!({"account": {"type": "chatgpt", "email": "a@example.com", "planType": "pro"}});
        let limits = json!({"rateLimits": {
            "primary": {
                "usedPercent": 39,
                "resetsAt": 2_000_000_000,
                "windowDurationMins": 10_080
            },
            "secondary": null,
            "credits": {"balance": "12.50"}
        }});
        let quota = parse_quota(&account, &limits).expect("valid current quota");
        let serialized = serde_json::to_string(&quota).unwrap();
        assert!(!serialized.contains("a@example.com"));
        assert!(!serialized.contains("account"));

        assert_eq!(quota.windows.len(), 1);
        assert_eq!(quota.windows[0].id, "codex-global");
        assert!(matches!(
            &quota.windows[0].label,
            UiText::Message { key, .. } if key == "quota.weekly"
        ));
        assert_eq!(quota.windows[0].used_percent, 39);
        assert_eq!(quota.plan, "Pro");
        assert!(matches!(
            quota.cost,
            Some(UsageCost::Credits { value }) if value == 12.5
        ));
    }

    #[test]
    fn keeps_legacy_dual_rate_limit_response_compatible() {
        let account =
            json!({"account": {"type": "chatgpt", "email": "a@example.com", "planType": "pro"}});
        let limits = json!({"rateLimits": {
            "primary": {
                "usedPercent": 41,
                "resetsAt": 2_000_000_000,
                "windowDurationMins": 300
            },
            "secondary": {
                "usedPercent": 68,
                "resetsAt": 2_000_086_400,
                "windowDurationMins": 10_080
            }
        }});
        let quota = parse_quota(&account, &limits).expect("valid legacy quota");

        assert_eq!(quota.windows.len(), 2);
        assert!(matches!(
            &quota.windows[0].label,
            UiText::Message { key, .. } if key == "quota.fiveHours"
        ));
        assert!(matches!(
            &quota.windows[1].label,
            UiText::Message { key, .. } if key == "quota.weekly"
        ));
    }

    #[test]
    fn reads_the_codex_bucket_when_the_legacy_rate_limit_field_is_missing() {
        let quota = parse_quota(
            &json!({"account":{"planType":"plus"}}),
            &json!({
                "rateLimits":null,
                "rateLimitsByLimitId":{
                    "codex":{"primary":{"usedPercent":54,"windowDurationMins":10080}},
                    "other":{"primary":{"usedPercent":99}}
                }
            }),
        )
        .unwrap();
        assert_eq!(quota.windows.len(), 1);
        assert_eq!(quota.windows[0].used_percent, 54);
    }

    #[test]
    fn exposes_only_available_unexpired_reset_credits() {
        let offers = parse_reset_offers(
            &json!({"rateLimitResetCredits":{
                "availableCount":3,"credits":[
                    {"status":"available","resetType":"codexRateLimits","expiresAt":2000},
                    {"status":"available","resetType":"codexRateLimits","expiresAt":999},
                    {"status":"redeemed","resetType":"codexRateLimits","expiresAt":2000}
                ]
            }}),
            1_000_000,
        );
        assert_eq!(offers.len(), 1);
        assert_eq!(offers[0].count, 1);
        assert_eq!(offers[0].expires_at_ms, Some(2_000_000));
        let count_only = parse_reset_offers(
            &json!({"rateLimitResetCredits":{"availableCount":2,"credits":null}}),
            1_000_000,
        );
        assert_eq!(count_only[0].count, 2);
        assert!(count_only[0].expires_at_ms.is_none());
        assert!(parse_reset_offers(&json!({}), 1_000_000).is_empty());
    }

    #[test]
    fn selects_database_with_the_newest_thread() {
        let home = TemporaryHome::new("database-recency");
        home.create_state_db(false, 1_000);
        let expected = home.create_state_db(true, 2_000);

        assert_eq!(find_codex_state_db(home.path()), Some(expected));
    }

    #[test]
    fn prefers_a_readable_state_database_over_an_invalid_candidate() {
        let home = TemporaryHome::new("database-validity");
        let expected = home.create_state_db(false, 1_000);
        fs::write(
            home.path().join(".codex/sqlite/state_5.sqlite"),
            b"not a sqlite database",
        )
        .expect("write invalid database");

        assert_eq!(find_codex_state_db(home.path()), Some(expected));
    }

    #[test]
    fn selects_indexed_names_by_timestamp_then_line_order() {
        let home = TemporaryHome::new("indexed-name-order");
        let path = home.write_session_index(
            &[
                json!({"id":"dated","thread_name":"Newest","updated_at":"2030-01-02T10:00:00Z"}).to_string(),
                json!({"id":"dated","thread_name":"Older but later line","updated_at":"2030-01-01T10:00:00Z"}).to_string(),
                json!({"id":"tie","thread_name":"First","updated_at":"2030-01-01T10:00:00Z"}).to_string(),
                json!({"id":"tie","thread_name":"Second","updated_at":"2030-01-01T10:00:00Z"}).to_string(),
                json!({"id":"undated","thread_name":"First"}).to_string(),
                json!({"id":"undated","thread_name":"Second","updated_at":"invalid"}).to_string(),
                json!({"id":"mixed","thread_name":"Valid","updated_at":"2030-01-01T10:00:00Z"}).to_string(),
                json!({"id":"mixed","thread_name":"Invalid later line","updated_at":"invalid"}).to_string(),
            ]
            .join("\n"),
        );

        let names = parse_thread_names(&path).expect("parse session index");

        assert_eq!(names.get("dated").map(String::as_str), Some("Newest"));
        assert_eq!(names.get("tie").map(String::as_str), Some("Second"));
        assert_eq!(names.get("undated").map(String::as_str), Some("Second"));
        assert_eq!(names.get("mixed").map(String::as_str), Some("Valid"));
    }

    #[test]
    fn ignores_malformed_index_rows_and_empty_names() {
        let home = TemporaryHome::new("invalid-index-rows");
        let path = home.write_session_index(
            &[
                "not json".to_string(),
                json!({"thread_name":"Missing id","updated_at":"2030-01-01T10:00:00Z"}).to_string(),
                json!({"id":"missing-name","updated_at":"2030-01-01T10:00:00Z"}).to_string(),
                json!({"id":"empty-name","thread_name":"   ","updated_at":"2030-01-01T10:00:00Z"}).to_string(),
                json!({"id":"valid","thread_name":"  Visible title  ","updated_at":"2030-01-01T10:00:00Z"}).to_string(),
            ]
            .join("\n"),
        );

        let names = parse_thread_names(&path).expect("parse partial session index");

        assert_eq!(names.len(), 1);
        assert_eq!(
            names.get("valid").map(String::as_str),
            Some("Visible title")
        );
    }

    #[test]
    fn applies_the_documented_title_fallback_order() {
        assert_eq!(
            session_title(Some("Indexed"), "SQLite", "First message").as_raw(),
            Some("Indexed")
        );
        assert_eq!(
            session_title(Some("  "), "SQLite", "First message").as_raw(),
            Some("SQLite")
        );
        assert_eq!(
            session_title(None, "", "First message").as_raw(),
            Some("First message")
        );
        assert!(matches!(
            session_title(None, "", ""),
            UiText::Message { key, .. } if key == "generated.codexConversation"
        ));
    }

    #[test]
    fn reuses_and_invalidates_the_thread_name_cache() {
        let home = TemporaryHome::new("thread-name-cache");
        let path = home.write_session_index(
            &json!({"id":"thread","thread_name":"First","updated_at":"2030-01-01T10:00:00Z"})
                .to_string(),
        );

        let first = cached_thread_names(&path);
        let initial_fingerprint = {
            let cache = THREAD_NAME_CACHE
                .get()
                .expect("initialized cache")
                .lock()
                .expect("available cache");
            let cached = cache.get(&path).expect("cached index");
            (cached.file_len, cached.file_modified_ns)
        };
        let second = cached_thread_names(&path);

        assert_eq!(first, second);
        assert_eq!(first.get("thread").map(String::as_str), Some("First"));
        assert_eq!(file_fingerprint(&path), Some(initial_fingerprint));

        home.write_session_index(
            &json!({"id":"thread","thread_name":"A longer second title","updated_at":"2030-01-02T10:00:00Z"})
                .to_string(),
        );
        let refreshed = cached_thread_names(&path);
        let refreshed_fingerprint = file_fingerprint(&path).expect("updated fingerprint");

        assert_eq!(
            refreshed.get("thread").map(String::as_str),
            Some("A longer second title")
        );
        assert_ne!(refreshed_fingerprint, initial_fingerprint);
    }

    #[test]
    fn missing_session_index_is_an_empty_optional_source() {
        let home = TemporaryHome::new("missing-session-index");

        assert!(cached_thread_names(&home.path().join(".codex/session_index.jsonl")).is_empty());
    }

    #[test]
    fn incomplete_quota_exchange_reports_the_missing_response() {
        let account = Some(json!({"account": {"planType": "pro"}}));

        let error = complete_quota_exchange(account, None).expect_err("missing rate limits");

        assert_eq!(error, QuotaError::Temporary);
    }

    #[test]
    fn normalizes_rollout_activity_and_detailed_token_usage() {
        let home = TemporaryHome::new("rollout-history");
        let path = home.path().join("rollout.jsonl");
        let rows = [
            json!({"type":"event_msg","timestamp":"2030-01-01T10:00:00Z","payload":{"type":"user_message","message":"Inspect the project"}}),
            json!({"type":"response_item","timestamp":"2030-01-01T10:00:01Z","payload":{"type":"function_call","name":"read_file","call_id":"call-1"}}),
            json!({"type":"response_item","timestamp":"2030-01-01T10:00:02Z","payload":{"type":"function_call_output","call_id":"call-1"}}),
            json!({"type":"event_msg","timestamp":"2030-01-01T10:00:03Z","payload":{"type":"agent_message","message":"Inspection complete"}}),
            json!({"type":"event_msg","timestamp":"2030-01-01T10:00:04Z","payload":{"type":"token_count","info":{"model_context_window":200000,"total_token_usage":{"total_tokens":120,"input_tokens":80,"output_tokens":40,"cached_input_tokens":20}}}}),
            json!({"type":"turn_context","payload":{"collaboration_mode":{"mode":"default"}}}),
            json!({"type":"event_msg","timestamp":"2030-01-01T10:00:05Z","payload":{"type":"turn_complete","duration_ms":5000}}),
        ];
        fs::write(
            &path,
            rows.iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n"),
        )
        .expect("write rollout fixture");

        let history = parse_history(&path, 0).expect("normalized rollout");
        let group = &history.activity_groups[0];
        let tool = group
            .items
            .iter()
            .find(|item| item.kind == ActivityKind::Tool)
            .expect("tool activity");

        assert_eq!(history.activity_groups.len(), 1);
        assert_eq!(tool.status, Some(ActivityStatus::Completed));
        assert_eq!(history.token_usage.expect("token usage").total, 120);
        assert_eq!(history.context_window_tokens, Some(200_000));
        assert_eq!(history.last_turn_duration_ms, Some(5_000));
        assert_eq!(history.collaboration_mode.as_deref(), Some("default"));
    }

    #[test]
    fn rejects_quota_without_required_structure() {
        let account = json!({"account": {"planType": "pro"}});

        let missing_limits = parse_quota(&account, &json!({})).expect_err("missing rateLimits");
        let missing_windows =
            parse_quota(&account, &json!({"rateLimits": {}})).expect_err("missing quota window");
        let missing_percent = parse_quota(
            &account,
            &json!({"rateLimits": {"primary": {"windowDurationMins": 10_080}}}),
        )
        .expect_err("missing used percentage");

        assert!(missing_limits.contains("incomplète"));
        assert!(missing_windows.contains("sans fenêtre"));
        assert!(missing_percent.contains("pourcentage"));
    }

    #[test]
    #[ignore = "dépend des données Codex installées sur la machine"]
    fn reads_local_threads() {
        let sessions = load_sessions().expect("état Codex local");
        let latest = sessions.first().expect("au moins une tâche Codex");
        assert!(
            crate::utils::now_ms() - latest.updated_at_ms < 24 * 60 * 60 * 1_000,
            "la tâche Codex la plus récente devrait dater de moins de 24 h"
        );
    }

    #[test]
    #[ignore = "dépend des données Codex installées sur la machine"]
    fn reads_local_codex_renames() {
        let sessions = load_sessions().expect("local Codex sessions");
        let title = |id: &str| {
            sessions
                .iter()
                .find(|session| session.id == format!("codex:{id}"))
                .and_then(|session| session.title.as_raw())
        };

        assert_eq!(
            title("019f80b3-9d60-7311-9c00-79950b18c590"),
            Some("Agent Deck : debug")
        );
        assert_eq!(
            title("019f8528-0828-7181-8283-693fdbb715c7"),
            Some("Évaluer la publication du repo")
        );
    }
    #[test]
    fn discovers_current_and_legacy_desktop_bundles() {
        let root = crate::utils::test_dir().join(format!(
            "agent-deck-codex-bundle-{}-{}",
            std::process::id(),
            crate::utils::now_ms()
        ));
        let resources = root.join("ChatGPT.app/Contents/Resources");
        let current = resources.join("codex-cli/bin/codex");
        std::fs::create_dir_all(current.parent().unwrap()).unwrap();
        let legacy = resources.join("codex");
        std::fs::write(&legacy, "test binary").unwrap();
        assert_eq!(bundled_codex_binary(&root), Some(legacy));
        std::fs::write(&current, "test binary").unwrap();
        assert_eq!(bundled_codex_binary(&root), Some(current));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    #[ignore = "requiert la session Codex et son accès réseau authentifié"]
    async fn reads_live_account_quota() {
        let quota = load_quota(&mut Scope::default())
            .await
            .expect("quota Codex actuel");
        assert!(!quota.windows.is_empty());
    }
}
