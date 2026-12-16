use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Write;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use uuid::Uuid;

use crate::annotation::AnnotationObject;
use crate::document::{ImageDocument, RgbaImage};
use crate::geometry::{LogicalRect, RegionHistoryEntry};
use crate::pin::{HistoryEntry, PinContent, PinGroup, PinItem, DEFAULT_GROUP_ID};
use crate::settings::AppSettings;
use crate::{CoreError, CoreResult};

/// SQLite metadata store paired with an atomic file-based blob directory for large images.
///
/// Write ordering invariant:
/// 1. Write image blob to a temporary file inside `blobs/`, flush & sync, then atomically rename.
/// 2. Commit the SQLite index row referencing that blob filename.
/// 3. On startup, `gc_orphan_blobs()` removes any unreferenced or leftover temp files.
pub struct Storage {
    conn: Connection,
    blobs_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryCleanupPlan {
    pub keep: NonZeroU32,
    pub pinned_images: usize,
    entry_ids: Vec<String>,
}

impl HistoryCleanupPlan {
    pub fn removed_count(&self) -> usize {
        self.entry_ids.len()
    }
}

impl Storage {
    pub fn open(data_dir: impl AsRef<Path>) -> CoreResult<Self> {
        let root = data_dir.as_ref();
        let blobs_dir = root.join("blobs");
        fs::create_dir_all(&blobs_dir)?;

        let db_path = root.join("pxpaste.db");
        let conn = Connection::open(&db_path).map_err(|e| CoreError::Storage(e.to_string()))?;
        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        conn.pragma_update(None, "foreign_keys", "ON")
            .map_err(|e| CoreError::Storage(e.to_string()))?;

        let storage = Self { conn, blobs_dir };
        storage.init_schema()?;
        storage.ensure_default_group()?;
        Ok(storage)
    }

    fn init_schema(&self) -> CoreResult<()> {
        self.conn
            .execute_batch(
                r#"
                CREATE TABLE IF NOT EXISTS documents (
                    id TEXT PRIMARY KEY,
                    blob_name TEXT NOT NULL,
                    width INTEGER NOT NULL,
                    height INTEGER NOT NULL,
                    logical_x REAL NOT NULL,
                    logical_y REAL NOT NULL,
                    logical_w REAL NOT NULL,
                    logical_h REAL NOT NULL,
                    scale_factor REAL NOT NULL,
                    revision INTEGER NOT NULL,
                    annotations_json TEXT NOT NULL,
                    created_at TEXT NOT NULL
                );

                CREATE TABLE IF NOT EXISTS pin_groups (
                    id TEXT PRIMARY KEY,
                    name TEXT NOT NULL,
                    hidden INTEGER NOT NULL DEFAULT 0,
                    created_at TEXT NOT NULL
                );

                CREATE TABLE IF NOT EXISTS pins (
                    id TEXT PRIMARY KEY,
                    group_id TEXT NOT NULL,
                    content_json TEXT NOT NULL,
                    document_id TEXT,
                    x REAL NOT NULL,
                    y REAL NOT NULL,
                    base_width REAL NOT NULL,
                    base_height REAL NOT NULL,
                    zoom REAL NOT NULL,
                    opacity REAL NOT NULL,
                    click_through INTEGER NOT NULL DEFAULT 0,
                    hidden INTEGER NOT NULL DEFAULT 0,
                    closed_at TEXT,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL,
                    FOREIGN KEY (group_id) REFERENCES pin_groups(id)
                );

                CREATE TABLE IF NOT EXISTS history_entries (
                    id TEXT PRIMARY KEY,
                    document_id TEXT NOT NULL,
                    width INTEGER NOT NULL,
                    height INTEGER NOT NULL,
                    scale_factor REAL NOT NULL,
                    action TEXT NOT NULL,
                    created_at TEXT NOT NULL
                );
                CREATE INDEX IF NOT EXISTS history_entries_created_at ON history_entries(created_at);

                CREATE TABLE IF NOT EXISTS history_trash (
                    id TEXT PRIMARY KEY,
                    batch_id TEXT NOT NULL,
                    document_id TEXT NOT NULL,
                    width INTEGER NOT NULL,
                    height INTEGER NOT NULL,
                    scale_factor REAL NOT NULL,
                    action TEXT NOT NULL,
                    created_at TEXT NOT NULL
                );
                CREATE INDEX IF NOT EXISTS history_trash_batch ON history_trash(batch_id);

                CREATE TABLE IF NOT EXISTS settings (
                    key TEXT PRIMARY KEY,
                    value_json TEXT NOT NULL
                );

                CREATE TABLE IF NOT EXISTS region_history (
                    id TEXT PRIMARY KEY,
                    x REAL NOT NULL,
                    y REAL NOT NULL,
                    width REAL NOT NULL,
                    height REAL NOT NULL,
                    label TEXT NOT NULL,
                    created_at TEXT NOT NULL
                );
                "#,
            )
            .map_err(|e| CoreError::Storage(e.to_string()))
    }

    fn ensure_default_group(&self) -> CoreResult<()> {
        let existing: Option<String> = self
            .conn
            .query_row(
                "SELECT id FROM pin_groups WHERE id = ?1",
                params![DEFAULT_GROUP_ID],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| CoreError::Storage(e.to_string()))?;

        if existing.is_none() {
            let group = PinGroup::default_group();
            self.upsert_pin_group(&group)?;
        }
        Ok(())
    }

    pub fn blobs_dir(&self) -> &Path {
        &self.blobs_dir
    }

    /// Atomically writes a blob file (temp -> sync_all -> rename) before returning its filename.
    fn write_blob_atomic(&self, blob_name: &str, bytes: &[u8]) -> CoreResult<PathBuf> {
        let final_path = self.blobs_dir.join(blob_name);
        let temp_name = format!("{blob_name}.tmp.{}", Uuid::new_v4());
        let temp_path = self.blobs_dir.join(temp_name);

        {
            let mut file = File::create(&temp_path)?;
            file.write_all(bytes)?;
            file.sync_all()?;
        }

        // On Windows `fs::rename` fails if destination exists; remove existing first if updating.
        if final_path.exists() {
            let _ = fs::remove_file(&final_path);
        }
        fs::rename(&temp_path, &final_path)?;
        Ok(final_path)
    }

    /// Persists an `ImageDocument`: writes PNG blob atomically first, then commits SQLite metadata.
    pub fn save_document(&self, doc: &ImageDocument) -> CoreResult<()> {
        let blob_name = format!("{}.png", doc.id);
        let blob_path = self.blobs_dir.join(&blob_name);
        if !blob_path.exists() {
            let png = doc.source.to_png_bytes().map_err(CoreError::Image)?;
            self.write_blob_atomic(&blob_name, &png)?;
        }

        let annotations_json = serde_json::to_string(doc.annotations.objects())
            .map_err(|e| CoreError::Storage(e.to_string()))?;

        self.conn
            .execute(
                r#"
                INSERT INTO documents (
                    id, blob_name, width, height,
                    logical_x, logical_y, logical_w, logical_h,
                    scale_factor, revision, annotations_json, created_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                ON CONFLICT(id) DO UPDATE SET
                    revision = excluded.revision,
                    annotations_json = excluded.annotations_json
                "#,
                params![
                    doc.id,
                    blob_name,
                    doc.source.width as i64,
                    doc.source.height as i64,
                    doc.logical_bounds.x,
                    doc.logical_bounds.y,
                    doc.logical_bounds.width,
                    doc.logical_bounds.height,
                    doc.scale_factor,
                    doc.revision() as i64,
                    annotations_json,
                    doc.created_at.to_rfc3339(),
                ],
            )
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        Ok(())
    }

    pub fn load_document(&self, doc_id: &str) -> CoreResult<ImageDocument> {
        let row = self
            .conn
            .query_row(
                r#"
                SELECT blob_name, logical_x, logical_y, logical_w, logical_h,
                       scale_factor, revision, annotations_json, created_at
                FROM documents WHERE id = ?1
                "#,
                params![doc_id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, f64>(1)?,
                        r.get::<_, f64>(2)?,
                        r.get::<_, f64>(3)?,
                        r.get::<_, f64>(4)?,
                        r.get::<_, f64>(5)?,
                        r.get::<_, i64>(6)?,
                        r.get::<_, String>(7)?,
                        r.get::<_, String>(8)?,
                    ))
                },
            )
            .optional()
            .map_err(|e| CoreError::Storage(e.to_string()))?
            .ok_or_else(|| CoreError::DocumentNotFound(doc_id.to_string()))?;

        let (blob_name, lx, ly, lw, lh, scale_factor, revision, ann_json, created_str) = row;
        let bytes = fs::read(self.blobs_dir.join(blob_name))?;
        let source = RgbaImage::from_png_bytes(&bytes).map_err(CoreError::Image)?;
        let annotations: Vec<AnnotationObject> =
            serde_json::from_str(&ann_json).map_err(|e| CoreError::Storage(e.to_string()))?;
        let created_at = DateTime::parse_from_rfc3339(&created_str)
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());

        Ok(ImageDocument::with_id(
            doc_id.to_string(),
            source,
            LogicalRect::new(lx, ly, lw, lh),
            scale_factor,
            annotations,
            revision.max(1) as u64,
            created_at,
        ))
    }

    pub fn upsert_pin_group(&self, group: &PinGroup) -> CoreResult<()> {
        self.conn
            .execute(
                r#"
                INSERT INTO pin_groups (id, name, hidden, created_at)
                VALUES (?1, ?2, ?3, ?4)
                ON CONFLICT(id) DO UPDATE SET
                    name = excluded.name,
                    hidden = excluded.hidden
                "#,
                params![
                    group.id,
                    group.name,
                    if group.hidden { 1i64 } else { 0i64 },
                    group.created_at.to_rfc3339(),
                ],
            )
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        Ok(())
    }

    /// Move both open and recoverable pins before removing the group.
    pub fn delete_pin_group(&mut self, id: &str) -> CoreResult<()> {
        if id == DEFAULT_GROUP_ID {
            return Err(CoreError::Storage("Cannot remove default group".into()));
        }
        let tx = self
            .conn
            .transaction()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        tx.execute(
            "UPDATE pins SET group_id=?1 WHERE group_id=?2",
            params![DEFAULT_GROUP_ID, id],
        )
        .map_err(|e| CoreError::Storage(e.to_string()))?;
        let deleted = tx
            .execute("DELETE FROM pin_groups WHERE id=?1", params![id])
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        if deleted != 1 {
            return Err(CoreError::Storage("Unknown group".into()));
        }
        tx.execute("UPDATE settings SET value_json=json_set(value_json,'$.active_group_id',?1) WHERE key='app_settings' AND json_extract(value_json,'$.active_group_id')=?2",params![DEFAULT_GROUP_ID,id]).map_err(|e|CoreError::Storage(e.to_string()))?;
        tx.commit().map_err(|e| CoreError::Storage(e.to_string()))
    }

    pub fn list_pin_groups(&self) -> CoreResult<Vec<PinGroup>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, name, hidden, created_at FROM pin_groups ORDER BY created_at ASC")
            .map_err(|e| CoreError::Storage(e.to_string()))?;

        let rows = stmt
            .query_map([], |r| {
                let created_str: String = r.get(3)?;
                let created_at = DateTime::parse_from_rfc3339(&created_str)
                    .map(|dt| dt.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now());
                Ok(PinGroup {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    hidden: r.get::<_, i64>(2)? != 0,
                    created_at,
                })
            })
            .map_err(|e| CoreError::Storage(e.to_string()))?;

        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| CoreError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    pub fn upsert_pin(&self, pin: &PinItem) -> CoreResult<()> {
        let content_json =
            serde_json::to_string(&pin.content).map_err(|e| CoreError::Storage(e.to_string()))?;
        let closed_str = pin.closed_at.map(|dt| dt.to_rfc3339());

        self.conn
            .execute(
                r#"
                INSERT INTO pins (
                    id, group_id, content_json, document_id,
                    x, y, base_width, base_height, zoom, opacity,
                    click_through, hidden, closed_at, created_at, updated_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
                ON CONFLICT(id) DO UPDATE SET
                    group_id = excluded.group_id,
                    content_json = excluded.content_json,
                    x = excluded.x,
                    y = excluded.y,
                    base_width = excluded.base_width,
                    base_height = excluded.base_height,
                    zoom = excluded.zoom,
                    opacity = excluded.opacity,
                    click_through = excluded.click_through,
                    hidden = excluded.hidden,
                    closed_at = excluded.closed_at,
                    updated_at = excluded.updated_at
                "#,
                params![
                    pin.id,
                    pin.group_id,
                    content_json,
                    pin.document_id(),
                    pin.x,
                    pin.y,
                    pin.base_width,
                    pin.base_height,
                    pin.zoom,
                    pin.opacity,
                    if pin.click_through { 1i64 } else { 0i64 },
                    if pin.hidden { 1i64 } else { 0i64 },
                    closed_str,
                    pin.created_at.to_rfc3339(),
                    pin.updated_at.to_rfc3339(),
                ],
            )
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        Ok(())
    }

    pub fn get_pin(&self, pin_id: &str) -> CoreResult<PinItem> {
        self.conn
            .query_row(
                r#"
                SELECT id, group_id, content_json, x, y, base_width, base_height,
                       zoom, opacity, click_through, hidden, closed_at, created_at, updated_at
                FROM pins WHERE id = ?1
                "#,
                params![pin_id],
                Self::map_pin_row,
            )
            .optional()
            .map_err(|e| CoreError::Storage(e.to_string()))?
            .ok_or_else(|| CoreError::PinNotFound(pin_id.to_string()))
    }

    /// Native window IDs belong to one session and may be reused by other apps.
    pub fn close_session_pins(&self, restore: bool) -> CoreResult<()> {
        for mut pin in self.list_pins(false)? {
            if !restore || matches!(pin.content, PinContent::LiveWindow { .. }) {
                pin.updated_at = Utc::now();
                pin.closed_at = Some(pin.updated_at);
                self.upsert_pin(&pin)?;
            }
        }
        Ok(())
    }

    pub fn list_pins(&self, include_closed: bool) -> CoreResult<Vec<PinItem>> {
        let sql = if include_closed {
            r#"
            SELECT id, group_id, content_json, x, y, base_width, base_height,
                   zoom, opacity, click_through, hidden, closed_at, created_at, updated_at
            FROM pins ORDER BY updated_at DESC
            "#
        } else {
            r#"
            SELECT id, group_id, content_json, x, y, base_width, base_height,
                   zoom, opacity, click_through, hidden, closed_at, created_at, updated_at
            FROM pins WHERE closed_at IS NULL ORDER BY created_at ASC
            "#
        };
        let mut stmt = self
            .conn
            .prepare(sql)
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map([], Self::map_pin_row)
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let mut pins = Vec::new();
        for row in rows {
            pins.push(row.map_err(|e| CoreError::Storage(e.to_string()))?);
        }
        Ok(pins)
    }

    /// Restores the most recently closed pin inside `group_id` (PixPin recovery semantics).
    pub fn restore_last_closed_pin(&self, group_id: &str) -> CoreResult<PinItem> {
        let mut pin = self
            .conn
            .query_row(
                r#"
                SELECT id, group_id, content_json, x, y, base_width, base_height,
                       zoom, opacity, click_through, hidden, closed_at, created_at, updated_at
                FROM pins
                WHERE group_id = ?1 AND closed_at IS NOT NULL
                ORDER BY closed_at DESC
                LIMIT 1
                "#,
                params![group_id],
                Self::map_pin_row,
            )
            .optional()
            .map_err(|e| CoreError::Storage(e.to_string()))?
            .ok_or_else(|| CoreError::NoClosedPin(group_id.to_string()))?;

        pin.closed_at = None;
        pin.hidden = false;
        pin.updated_at = Utc::now();
        self.upsert_pin(&pin)?;
        Ok(pin)
    }

    pub fn delete_pin(&self, pin_id: &str) -> CoreResult<()> {
        self.conn
            .execute("DELETE FROM pins WHERE id = ?1", params![pin_id])
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        Ok(())
    }

    fn map_pin_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<PinItem> {
        let content_json: String = r.get(2)?;
        let content: PinContent = serde_json::from_str(&content_json).unwrap_or(PinContent::Text {
            text: String::new(),
            font_size: 14.0,
        });
        let closed_str: Option<String> = r.get(11)?;
        let closed_at = closed_str.and_then(|s| {
            DateTime::parse_from_rfc3339(&s)
                .ok()
                .map(|dt| dt.with_timezone(&Utc))
        });
        let created_str: String = r.get(12)?;
        let updated_str: String = r.get(13)?;
        let created_at = DateTime::parse_from_rfc3339(&created_str)
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());
        let updated_at = DateTime::parse_from_rfc3339(&updated_str)
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());

        Ok(PinItem {
            id: r.get(0)?,
            group_id: r.get(1)?,
            content,
            x: r.get(3)?,
            y: r.get(4)?,
            base_width: r.get(5)?,
            base_height: r.get(6)?,
            zoom: r.get(7)?,
            opacity: r.get(8)?,
            click_through: r.get::<_, i64>(9)? != 0,
            hidden: r.get::<_, i64>(10)? != 0,
            closed_at,
            created_at,
            updated_at,
        })
    }

    pub fn add_history_entry(&self, entry: &HistoryEntry) -> CoreResult<()> {
        self.conn
            .execute(
                r#"
                INSERT INTO history_entries (id, document_id, width, height, scale_factor, action, created_at)
                VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                "#,
                params![
                    entry.id,
                    entry.document_id,
                    entry.width as i64,
                    entry.height as i64,
                    entry.scale_factor,
                    entry.action,
                    entry.created_at.to_rfc3339(),
                ],
            )
            .map(|_| ())
            .map_err(|e| CoreError::Storage(e.to_string()))
    }

    pub fn plan_history_cleanup(&self, keep: NonZeroU32) -> CoreResult<HistoryCleanupPlan> {
        let mut stmt = self
            .conn
            .prepare(
                r#"
                SELECT h.id, h.document_id,
                    EXISTS (SELECT 1 FROM pins p WHERE p.document_id = h.document_id)
                FROM history_entries h
                ORDER BY h.created_at DESC, h.rowid DESC
                LIMIT -1 OFFSET ?1
                "#,
            )
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map([i64::from(keep.get())], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, bool>(2)?,
                ))
            })
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let mut entry_ids = Vec::new();
        let mut pinned = HashSet::new();
        for row in rows {
            let (id, document_id, is_pinned) =
                row.map_err(|e| CoreError::Storage(e.to_string()))?;
            entry_ids.push(id);
            if is_pinned {
                pinned.insert(document_id);
            }
        }
        Ok(HistoryCleanupPlan {
            keep,
            pinned_images: pinned.len(),
            entry_ids,
        })
    }

    /// Snapshot the database and its image blobs before moving a confirmed batch to trash.
    /// A failed backup leaves the active history untouched.
    pub fn backup_and_cleanup_history(&mut self, plan: &HistoryCleanupPlan) -> CoreResult<PathBuf> {
        if plan.removed_count() == 0 || &self.plan_history_cleanup(plan.keep)? != plan {
            return Err(CoreError::Storage(
                "Capture history changed; preview cleanup again.".into(),
            ));
        }
        let backup = self.backup_history_store()?;
        let tx = self
            .conn
            .transaction()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let batch_id = Uuid::new_v4().to_string();
        for id in plan.entry_ids.iter().rev() {
            Self::trash_history_row(&tx, id, &batch_id)?;
        }
        tx.commit().map_err(|e| CoreError::Storage(e.to_string()))?;
        Ok(backup)
    }

    fn backup_history_store(&self) -> CoreResult<PathBuf> {
        let root = self.blobs_dir.with_file_name("history-backups");
        fs::create_dir_all(&root)?;
        let name = format!("{}-{}", Utc::now().format("%Y%m%d-%H%M%S"), Uuid::new_v4());
        let pending = root.join(format!(".{name}.tmp"));
        let completed = root.join(name);
        fs::create_dir(&pending)?;
        let result = (|| -> CoreResult<()> {
            let database = pending.join("pxpaste.db");
            let database = database
                .to_str()
                .ok_or_else(|| CoreError::Storage("Backup path is not valid UTF-8".into()))?;
            self.conn
                .execute("VACUUM INTO ?1", [database])
                .map_err(|e| CoreError::Storage(e.to_string()))?;
            File::options().write(true).open(database)?.sync_all()?;
            let backup_blobs = pending.join("blobs");
            fs::create_dir(&backup_blobs)?;
            let mut stmt = self
                .conn
                .prepare("SELECT DISTINCT blob_name FROM documents")
                .map_err(|e| CoreError::Storage(e.to_string()))?;
            let rows = stmt
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(|e| CoreError::Storage(e.to_string()))?;
            for name in rows {
                let name = name.map_err(|e| CoreError::Storage(e.to_string()))?;
                if !matches!(Path::new(&name).file_name(), Some(value) if value == std::ffi::OsStr::new(&name))
                {
                    return Err(CoreError::Storage(
                        "Invalid image filename in backup".into(),
                    ));
                }
                let target = backup_blobs.join(&name);
                fs::copy(self.blobs_dir.join(&name), &target)?;
                File::options().write(true).open(&target)?.sync_all()?;
            }
            fs::rename(&pending, &completed)?;
            Ok(())
        })();
        if let Err(error) = result {
            let _ = fs::remove_dir_all(&pending);
            return Err(error);
        }
        Ok(completed)
    }

    fn trash_history_row(conn: &Connection, entry_id: &str, batch_id: &str) -> CoreResult<usize> {
        conn.execute(
            r#"
            INSERT INTO history_trash (id, batch_id, document_id, width, height, scale_factor, action, created_at)
            SELECT id, ?2, document_id, width, height, scale_factor, action, created_at
            FROM history_entries WHERE id = ?1
            "#,
            params![entry_id, batch_id],
        )
        .map_err(|e| CoreError::Storage(e.to_string()))?;
        conn.execute("DELETE FROM history_entries WHERE id = ?1", [entry_id])
            .map_err(|e| CoreError::Storage(e.to_string()))
    }

    pub fn undo_history_removal(&mut self) -> CoreResult<usize> {
        let tx = self
            .conn
            .transaction()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let batch: Option<String> = tx
            .query_row(
                "SELECT batch_id FROM history_trash ORDER BY rowid DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let Some(batch) = batch else { return Ok(0) };
        let restored = tx
            .execute(
                r#"
                INSERT INTO history_entries (id, document_id, width, height, scale_factor, action, created_at)
                SELECT id, document_id, width, height, scale_factor, action, created_at
                FROM history_trash WHERE batch_id = ?1 ORDER BY rowid
                "#,
                [&batch],
            )
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        tx.execute("DELETE FROM history_trash WHERE batch_id = ?1", [&batch])
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        tx.commit().map_err(|e| CoreError::Storage(e.to_string()))?;
        Ok(restored)
    }

    /// Newest removal first; existing trash records need no schema migration.
    pub fn list_recently_deleted(&self) -> CoreResult<Vec<HistoryEntry>> {
        self.query_history(
            "SELECT id, document_id, width, height, scale_factor, action, created_at
             FROM history_trash ORDER BY rowid DESC",
            [],
        )
    }

    /// Restore just this capture without consuming the rest of its removal batch.
    pub fn restore_deleted_history_entry(&mut self, entry_id: &str) -> CoreResult<usize> {
        let document_id: Option<String> = self
            .conn
            .query_row(
                "SELECT document_id FROM history_trash WHERE id = ?1",
                [entry_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let Some(document_id) = document_id else {
            return Ok(0);
        };
        // Keep the trash record if its backing image was lost or is unreadable.
        self.load_document(&document_id)?;

        let tx = self
            .conn
            .transaction()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let restored = tx
            .execute(
                "INSERT INTO history_entries (id, document_id, width, height, scale_factor, action, created_at)
                 SELECT id, document_id, width, height, scale_factor, action, created_at
                 FROM history_trash WHERE id = ?1",
                [entry_id],
            )
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        tx.execute("DELETE FROM history_trash WHERE id = ?1", [entry_id])
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        tx.commit().map_err(|e| CoreError::Storage(e.to_string()))?;
        Ok(restored)
    }

    pub fn list_history(&self, limit: usize) -> CoreResult<Vec<HistoryEntry>> {
        self.query_history(
            "SELECT id, document_id, width, height, scale_factor, action, created_at
             FROM history_entries ORDER BY created_at DESC, rowid DESC LIMIT ?1",
            [limit as i64],
        )
    }

    fn query_history(
        &self,
        sql: &str,
        params: impl rusqlite::Params,
    ) -> CoreResult<Vec<HistoryEntry>> {
        let mut stmt = self
            .conn
            .prepare(sql)
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map(params, |r| {
                let created_str: String = r.get(6)?;
                let created_at = DateTime::parse_from_rfc3339(&created_str)
                    .map(|dt| dt.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now());
                Ok(HistoryEntry {
                    id: r.get(0)?,
                    document_id: r.get(1)?,
                    width: r.get::<_, i64>(2)? as u32,
                    height: r.get::<_, i64>(3)? as u32,
                    scale_factor: r.get(4)?,
                    action: r.get(5)?,
                    created_at,
                })
            })
            .map_err(|e| CoreError::Storage(e.to_string()))?;

        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| CoreError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    pub fn delete_history_entry(&mut self, entry_id: &str) -> CoreResult<usize> {
        let tx = self
            .conn
            .transaction()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let deleted = Self::trash_history_row(&tx, entry_id, &Uuid::new_v4().to_string())?;
        tx.commit().map_err(|e| CoreError::Storage(e.to_string()))?;
        Ok(deleted)
    }

    pub fn add_region_history(&self, entry: &RegionHistoryEntry) -> CoreResult<()> {
        self.conn
            .execute(
                r#"
                INSERT INTO region_history (id, x, y, width, height, label, created_at)
                VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                "#,
                params![
                    entry.id,
                    entry.bounds.x,
                    entry.bounds.y,
                    entry.bounds.width,
                    entry.bounds.height,
                    entry.label,
                    entry.created_at.to_rfc3339(),
                ],
            )
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        Ok(())
    }

    pub fn list_region_history(&self, limit: usize) -> CoreResult<Vec<RegionHistoryEntry>> {
        let mut stmt = self
            .conn
            .prepare(
                r#"
                SELECT id, x, y, width, height, label, created_at
                FROM region_history
                ORDER BY created_at DESC
                LIMIT ?1
                "#,
            )
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map(params![limit as i64], |r| {
                let created_str: String = r.get(6)?;
                let created_at = DateTime::parse_from_rfc3339(&created_str)
                    .map(|dt| dt.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now());
                Ok(RegionHistoryEntry {
                    id: r.get(0)?,
                    bounds: LogicalRect::new(r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?),
                    label: r.get(5)?,
                    created_at,
                })
            })
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| CoreError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    pub fn clear_region_history(&self) -> CoreResult<()> {
        self.conn
            .execute("DELETE FROM region_history", [])
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        Ok(())
    }

    pub fn load_settings(&self) -> CoreResult<AppSettings> {
        let json: Option<String> = self
            .conn
            .query_row(
                "SELECT value_json FROM settings WHERE key = 'app_settings'",
                [],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| CoreError::Storage(e.to_string()))?;

        match json {
            Some(raw) => Ok(serde_json::from_str(&raw).unwrap_or_default()),
            None => Ok(AppSettings::default()),
        }
    }

    pub fn save_settings(&mut self, settings: &AppSettings) -> CoreResult<()> {
        let raw = serde_json::to_string(settings).map_err(|e| CoreError::Storage(e.to_string()))?;
        let tx = self
            .conn
            .transaction()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        tx.execute(
            r#"
                INSERT INTO settings (key, value_json)
                VALUES ('app_settings', ?1)
                ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json
                "#,
            params![raw],
        )
        .map_err(|e| CoreError::Storage(e.to_string()))?;
        tx.commit().map_err(|e| CoreError::Storage(e.to_string()))
    }

    /// Removes unreferenced document rows and orphan/temp blob files on startup.
    pub fn gc_orphan_blobs(&self) -> CoreResult<usize> {
        // Delete document rows not referenced by any pin or history entry
        self.conn
            .execute(
                r#"
                DELETE FROM documents
                WHERE id NOT IN (
                    SELECT document_id FROM pins WHERE document_id IS NOT NULL
                    UNION
                    SELECT document_id FROM history_entries
                    UNION
                    SELECT document_id FROM history_trash
                )
                "#,
                [],
            )
            .map_err(|e| CoreError::Storage(e.to_string()))?;

        let mut stmt = self
            .conn
            .prepare("SELECT blob_name FROM documents")
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let referenced: HashSet<String> = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| CoreError::Storage(e.to_string()))?
            .filter_map(|r| r.ok())
            .collect();

        let mut removed = 0usize;
        if let Ok(entries) = fs::read_dir(&self.blobs_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if !referenced.contains(name) && fs::remove_file(&path).is_ok() {
                    removed += 1;
                }
            }
        }
        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_data_dir(prefix: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pxpaste_test_{prefix}_{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn history_only_moves_on_explicit_cleanup_and_can_be_restored_after_restart() {
        let dir = temp_data_dir("capture_history");
        let storage = Storage::open(&dir).unwrap();
        let mut old_settings = serde_json::to_value(AppSettings::default()).unwrap();
        old_settings
            .as_object_mut()
            .unwrap()
            .remove("capture_history_limit");
        storage
            .conn
            .execute(
                "INSERT INTO settings (key, value_json) VALUES ('app_settings', ?1)",
                params![old_settings.to_string()],
            )
            .unwrap();

        let new_document = || {
            ImageDocument::new(
                RgbaImage::new_filled(16, 12, [40, 120, 220, 255]),
                LogicalRect::new(0.0, 0.0, 16.0, 12.0),
                1.0,
                vec![],
            )
        };
        let pinned = new_document();
        let older = new_document();
        let recent = new_document();
        for doc in [&pinned, &older, &recent] {
            storage.save_document(doc).unwrap();
        }
        let pin = PinItem::new_image(
            DEFAULT_GROUP_ID,
            pinned.id.clone(),
            16,
            12,
            1.0,
            0.0,
            0.0,
            1.0,
        );
        storage.upsert_pin(&pin).unwrap();

        let captured_at = Utc::now();
        let entry = |index: i64| {
            let doc = match index {
                0 => &pinned,
                1 => &older,
                _ => &recent,
            };
            HistoryEntry {
                id: index.to_string(),
                document_id: doc.id.clone(),
                width: 16,
                height: 12,
                scale_factor: 1.0,
                action: "copy".into(),
                created_at: captured_at + chrono::TimeDelta::seconds(index),
            }
        };
        for index in 0..=500 {
            storage.add_history_entry(&entry(index)).unwrap();
        }
        drop(storage);
        let mut storage = Storage::open(&dir).unwrap();
        assert_eq!(
            storage.load_settings().unwrap().capture_history_limit.get(),
            500
        );
        storage.gc_orphan_blobs().unwrap();
        assert_eq!(storage.list_history(1_000).unwrap().len(), 501);

        let mut settings = storage.load_settings().unwrap();
        settings.capture_history_limit = NonZeroU32::new(3).unwrap();
        storage.save_settings(&settings).unwrap();
        assert_eq!(storage.list_history(1_000).unwrap().len(), 501);
        let stale = storage
            .plan_history_cleanup(settings.capture_history_limit)
            .unwrap();
        storage.add_history_entry(&entry(501)).unwrap();
        assert!(storage.backup_and_cleanup_history(&stale).is_err());
        assert_eq!(storage.list_history(1_000).unwrap().len(), 502);

        let plan = storage
            .plan_history_cleanup(settings.capture_history_limit)
            .unwrap();
        assert_eq!(plan.removed_count(), 499);
        assert_eq!(plan.pinned_images, 1);

        // A backup failure must not change active history.
        let backup_root = dir.join("history-backups");
        fs::write(&backup_root, b"not a folder").unwrap();
        assert!(storage.backup_and_cleanup_history(&plan).is_err());
        assert_eq!(storage.list_history(1_000).unwrap().len(), 502);
        fs::remove_file(backup_root).unwrap();

        let backup = storage.backup_and_cleanup_history(&plan).unwrap();
        let restored_store = Storage::open(backup).unwrap();
        assert_eq!(restored_store.list_history(1_000).unwrap().len(), 502);
        assert!(restored_store.load_document(&older.id).is_ok());
        drop(restored_store);
        assert_eq!(storage.list_history(1_000).unwrap().len(), 3);
        assert_eq!(storage.delete_history_entry("501").unwrap(), 1);
        drop(storage);
        let mut storage = Storage::open(&dir).unwrap();
        assert_eq!(storage.gc_orphan_blobs().unwrap(), 0);
        assert!(storage.load_document(&pinned.id).is_ok());
        assert!(storage.load_document(&older.id).is_ok());
        assert_eq!(storage.undo_history_removal().unwrap(), 1);
        assert_eq!(storage.undo_history_removal().unwrap(), 499);
        assert_eq!(storage.undo_history_removal().unwrap(), 0);
        assert_eq!(storage.list_history(1_000).unwrap().len(), 502);
        drop(storage);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn recently_deleted_restores_one_capture_without_consuming_other_removals() {
        let dir = temp_data_dir("recently-deleted");
        let mut storage = Storage::open(&dir).unwrap();
        let captured_at = Utc::now();
        let mut docs = Vec::new();
        for index in 0..4 {
            let source = RgbaImage::new_filled(16, 12, [index as u8, 120, 220, 255]);
            let doc =
                ImageDocument::new(source, LogicalRect::new(0.0, 0.0, 16.0, 12.0), 1.0, vec![]);
            storage.save_document(&doc).unwrap();
            storage
                .add_history_entry(&HistoryEntry {
                    id: index.to_string(),
                    document_id: doc.id.clone(),
                    width: 16,
                    height: 12,
                    scale_factor: 1.0,
                    action: "copy".into(),
                    created_at: captured_at + chrono::TimeDelta::seconds(index),
                })
                .unwrap();
            docs.push(doc);
        }

        let plan = storage
            .plan_history_cleanup(NonZeroU32::new(2).unwrap())
            .unwrap();
        storage.backup_and_cleanup_history(&plan).unwrap();
        storage.delete_history_entry("3").unwrap();
        drop(storage);

        let mut storage = Storage::open(&dir).unwrap();
        assert_eq!(storage.gc_orphan_blobs().unwrap(), 0);
        let trash_ids = |store: &Storage| {
            store
                .list_recently_deleted()
                .unwrap()
                .into_iter()
                .map(|entry| entry.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(trash_ids(&storage), ["3", "1", "0"]);

        assert_eq!(storage.restore_deleted_history_entry("1").unwrap(), 1);
        assert_eq!(storage.restore_deleted_history_entry("1").unwrap(), 0);
        assert_eq!(trash_ids(&storage), ["3", "0"]);
        let restored = storage
            .list_history(10)
            .unwrap()
            .into_iter()
            .find(|entry| entry.id == "1")
            .unwrap();
        assert_eq!(
            restored.created_at,
            captured_at + chrono::TimeDelta::seconds(1)
        );
        assert_eq!(restored.document_id, docs[1].id);
        assert_eq!(
            storage.load_document(&restored.document_id).unwrap().source,
            docs[1].source,
        );

        assert_eq!(storage.undo_history_removal().unwrap(), 1);
        assert_eq!(trash_ids(&storage), ["0"]);
        assert_eq!(storage.undo_history_removal().unwrap(), 1);
        assert!(trash_ids(&storage).is_empty());
        assert_eq!(storage.list_history(10).unwrap().len(), 4);
        drop(storage);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn deleting_group_preserves_pins_and_resets_selection() {
        let dir = temp_data_dir("remove-group");
        let mut storage = Storage::open(&dir).unwrap();
        let group = PinGroup::new("work");
        storage.upsert_pin_group(&group).unwrap();
        storage
            .save_settings(&AppSettings {
                active_group_id: group.id.clone(),
                ..AppSettings::default()
            })
            .unwrap();
        let pin = PinItem::new_text(group.id.clone(), "active".into(), 0.0, 0.0, 1.0);
        let mut closed = PinItem::new_text(group.id.clone(), "closed".into(), 0.0, 0.0, 1.0);
        closed.closed_at = Some(Utc::now());
        storage.upsert_pin(&pin).unwrap();
        storage.upsert_pin(&closed).unwrap();
        assert!(storage.delete_pin_group(DEFAULT_GROUP_ID).is_err());
        storage.delete_pin_group(&group.id).unwrap();
        assert_eq!(storage.list_pin_groups().unwrap().len(), 1);
        assert_eq!(
            storage.load_settings().unwrap().active_group_id,
            DEFAULT_GROUP_ID
        );
        assert_eq!(storage.get_pin(&pin.id).unwrap().group_id, DEFAULT_GROUP_ID);
        assert_eq!(
            storage
                .restore_last_closed_pin(DEFAULT_GROUP_ID)
                .unwrap()
                .id,
            closed.id
        );
        drop(storage);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn session_cleanup_preserves_only_restorable_pins() {
        let dir = temp_data_dir("pin-session");
        let storage = Storage::open(&dir).unwrap();
        let live = PinItem::new_live_window(
            DEFAULT_GROUP_ID,
            7,
            "source".into(),
            0,
            0,
            1920,
            1080,
            0.0,
            0.0,
            1.0,
        );
        let image = PinItem::new_image(DEFAULT_GROUP_ID, "doc".into(), 120, 80, 1.0, 0.0, 0.0, 1.0);
        storage.upsert_pin(&live).unwrap();
        storage.upsert_pin(&image).unwrap();
        storage.close_session_pins(true).unwrap();
        assert!(!storage.get_pin(&live.id).unwrap().is_open());
        assert!(storage.get_pin(&image.id).unwrap().is_open());
        storage.close_session_pins(false).unwrap();
        assert!(storage.list_pins(false).unwrap().is_empty());
        assert_eq!(storage.list_pins(true).unwrap().len(), 2);
    }

    #[test]
    fn document_pin_group_recovery_and_orphan_gc() {
        let dir = temp_data_dir("storage");
        let storage = Storage::open(&dir).unwrap();

        let img = RgbaImage::new_filled(16, 12, [40, 120, 220, 255]);
        let doc = ImageDocument::new(img, LogicalRect::new(0.0, 0.0, 16.0, 12.0), 1.0, vec![]);
        storage.save_document(&doc).unwrap();

        let mut pin = PinItem::new_image(
            DEFAULT_GROUP_ID,
            doc.id.clone(),
            16,
            12,
            1.0,
            100.0,
            120.0,
            0.9,
        );
        storage.upsert_pin(&pin).unwrap();

        // Close pin, then restore last closed pin in default group
        pin.closed_at = Some(Utc::now());
        storage.upsert_pin(&pin).unwrap();
        assert_eq!(storage.list_pins(false).unwrap().len(), 0);

        let restored = storage.restore_last_closed_pin(DEFAULT_GROUP_ID).unwrap();
        assert_eq!(restored.id, pin.id);
        assert!(restored.is_open());

        // Create an orphan blob and verify GC removes it while keeping referenced doc blob
        let orphan_path = storage.blobs_dir().join("orphan.png.tmp.123");
        fs::write(&orphan_path, b"stale").unwrap();
        let removed = storage.gc_orphan_blobs().unwrap();
        assert_eq!(removed, 1);
        assert!(!orphan_path.exists());

        let reloaded = storage.load_document(&doc.id).unwrap();
        assert_eq!(reloaded.source.width, 16);
        assert_eq!(reloaded.source.height, 12);

        // Verify separate region history persistence
        storage
            .add_region_history(&RegionHistoryEntry {
                id: "reg-1".into(),
                bounds: LogicalRect::new(10.0, 20.0, 300.0, 200.0),
                label: "300x200".into(),
                created_at: Utc::now(),
            })
            .unwrap();
        let regions = storage.list_region_history(10).unwrap();
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0].bounds.width, 300.0);

        let _ = fs::remove_dir_all(&dir);
    }
}
