use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiTaskKind {
    Translate,
    Document,
    Table,
    Formula,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiTaskStatus {
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiTaskRecord {
    pub task_id: String,
    pub kind: AiTaskKind,
    pub document_id: String,
    pub document_revision: u64,
    pub provider_label: String,
    pub status: AiTaskStatus,
    pub result_json: Option<serde_json::Value>,
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// M6 Section 5.4: Cancellable, revision-aware online/offline AI task coordinator.
/// - Discards late results arriving after cancellation.
/// - Caches completed outputs by `(kind, document_id, revision, extra_key)` for zero-cost retries.
#[derive(Debug, Default)]
pub struct AiTaskManager {
    tasks: HashMap<String, AiTaskRecord>,
    cache: HashMap<(AiTaskKind, String, u64, String), serde_json::Value>,
}

impl AiTaskManager {
    pub fn start_or_reuse(
        &mut self,
        kind: AiTaskKind,
        document_id: String,
        document_revision: u64,
        cache_key: String,
        provider_label: String,
    ) -> (AiTaskRecord, bool) {
        let key = (kind, document_id.clone(), document_revision, cache_key);
        let now = Utc::now();
        if let Some(cached) = self.cache.get(&key) {
            let record = AiTaskRecord {
                task_id: Uuid::new_v4().to_string(),
                kind,
                document_id,
                document_revision,
                provider_label: format!("{provider_label} (cached)"),
                status: AiTaskStatus::Succeeded,
                result_json: Some(cached.clone()),
                error: None,
                created_at: now,
                updated_at: now,
            };
            self.tasks.insert(record.task_id.clone(), record.clone());
            return (record, true);
        }

        let record = AiTaskRecord {
            task_id: Uuid::new_v4().to_string(),
            kind,
            document_id,
            document_revision,
            provider_label,
            status: AiTaskStatus::Running,
            result_json: None,
            error: None,
            created_at: now,
            updated_at: now,
        };
        self.tasks.insert(record.task_id.clone(), record.clone());
        (record, false)
    }

    pub fn cancel(&mut self, task_id: &str) -> Option<AiTaskRecord> {
        let rec = self.tasks.get_mut(task_id)?;
        if rec.status == AiTaskStatus::Running {
            rec.status = AiTaskStatus::Cancelled;
            rec.updated_at = Utc::now();
        }
        Some(rec.clone())
    }

    /// Commits a task result only if the task has NOT been cancelled (discards late results).
    pub fn complete(
        &mut self,
        task_id: &str,
        cache_key: String,
        result: Result<serde_json::Value, String>,
    ) -> Option<AiTaskRecord> {
        let rec = self.tasks.get_mut(task_id)?;
        if rec.status == AiTaskStatus::Cancelled {
            return Some(rec.clone());
        }
        rec.updated_at = Utc::now();
        match result {
            Ok(val) => {
                rec.status = AiTaskStatus::Succeeded;
                rec.result_json = Some(val.clone());
                rec.error = None;
                self.cache.insert(
                    (
                        rec.kind,
                        rec.document_id.clone(),
                        rec.document_revision,
                        cache_key,
                    ),
                    val,
                );
            }
            Err(err) => {
                rec.status = AiTaskStatus::Failed;
                rec.error = Some(err);
            }
        }
        Some(rec.clone())
    }

    pub fn get(&self, task_id: &str) -> Option<&AiTaskRecord> {
        self.tasks.get(task_id)
    }

    pub fn list_recent(&self) -> Vec<AiTaskRecord> {
        let mut list: Vec<_> = self.tasks.values().cloned().collect();
        list.sort_by_key(|a| std::cmp::Reverse(a.created_at));
        list.truncate(30);
        list
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discards_late_result_after_cancel_and_reuses_cache_on_retry() {
        let mut mgr = AiTaskManager::default();
        let (t1, hit1) = mgr.start_or_reuse(
            AiTaskKind::Formula,
            "doc-1".into(),
            1,
            "".into(),
            "offline_local".into(),
        );
        assert!(!hit1);
        mgr.cancel(&t1.task_id);
        let after = mgr
            .complete(
                &t1.task_id,
                "".into(),
                Ok(serde_json::json!({"latex": "x^2"})),
            )
            .unwrap();
        assert_eq!(after.status, AiTaskStatus::Cancelled);
        assert!(after.result_json.is_none());

        let (t2, hit2) = mgr.start_or_reuse(
            AiTaskKind::Formula,
            "doc-1".into(),
            1,
            "".into(),
            "offline_local".into(),
        );
        assert!(!hit2);
        mgr.complete(
            &t2.task_id,
            "".into(),
            Ok(serde_json::json!({"latex": "x^2"})),
        );

        // Retry with same doc + revision reuses cached output
        let (t3, hit3) = mgr.start_or_reuse(
            AiTaskKind::Formula,
            "doc-1".into(),
            1,
            "".into(),
            "offline_local".into(),
        );
        assert!(hit3);
        assert_eq!(t3.status, AiTaskStatus::Succeeded);
    }
}
