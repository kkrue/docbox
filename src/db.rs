//! The SQLite database: document details, retention rules, and a full-text
//! index over everything (FTS5).
//!
//! The "bootloader": before anything else uses the database, `open` brings it
//! up to date by numbered steps (STEPS). If an existing database needs
//! changing, a copy is saved in the backups folder first, and every step runs
//! inside one transaction, so a failure leaves the database as it was.
//! To change the structure: add a step at the end. Never edit an old step.

use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, Row};
use std::path::Path;

use crate::model::{Doc, Fact, Rule};

/// Each step takes the database from version N to N+1 (its position + 1).
const STEPS: &[&str] = &[
    // 1: the first structure.
    r#"
    CREATE TABLE documents(
        id INTEGER PRIMARY KEY,
        title TEXT NOT NULL DEFAULT '',
        doc_type TEXT NOT NULL DEFAULT '',
        doc_date TEXT NOT NULL DEFAULT '',
        issuer TEXT NOT NULL DEFAULT '',
        summary TEXT NOT NULL DEFAULT '',
        tags TEXT NOT NULL DEFAULT '',
        facts TEXT NOT NULL DEFAULT '[]',
        notes TEXT NOT NULL DEFAULT '',
        expires_on TEXT NOT NULL DEFAULT '',
        retention TEXT NOT NULL DEFAULT '',
        file_name TEXT NOT NULL DEFAULT '',
        stored_path TEXT NOT NULL DEFAULT '',
        file_hash TEXT NOT NULL UNIQUE,
        file_size INTEGER NOT NULL DEFAULT 0,
        added_at TEXT NOT NULL DEFAULT '',
        body TEXT NOT NULL DEFAULT '',
        ai_done INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX documents_type ON documents(doc_type);
    CREATE TABLE retention_rules(
        doc_type TEXT PRIMARY KEY COLLATE NOCASE,
        mode TEXT NOT NULL DEFAULT 'review',
        years INTEGER NOT NULL DEFAULT 0
    );
    CREATE VIRTUAL TABLE docs_fts USING fts5(
        title, doc_type, doc_date, issuer, summary, tags, facts, notes, expires_on, file_name, body,
        content='documents', content_rowid='id', tokenize='unicode61 remove_diacritics 2'
    );
    CREATE TRIGGER documents_ai AFTER INSERT ON documents BEGIN
        INSERT INTO docs_fts(rowid, title, doc_type, doc_date, issuer, summary, tags, facts, notes, expires_on, file_name, body)
        VALUES (new.id, new.title, new.doc_type, new.doc_date, new.issuer, new.summary, new.tags, new.facts, new.notes, new.expires_on, new.file_name, new.body);
    END;
    CREATE TRIGGER documents_ad AFTER DELETE ON documents BEGIN
        INSERT INTO docs_fts(docs_fts, rowid, title, doc_type, doc_date, issuer, summary, tags, facts, notes, expires_on, file_name, body)
        VALUES ('delete', old.id, old.title, old.doc_type, old.doc_date, old.issuer, old.summary, old.tags, old.facts, old.notes, old.expires_on, old.file_name, old.body);
    END;
    CREATE TRIGGER documents_au AFTER UPDATE ON documents BEGIN
        INSERT INTO docs_fts(docs_fts, rowid, title, doc_type, doc_date, issuer, summary, tags, facts, notes, expires_on, file_name, body)
        VALUES ('delete', old.id, old.title, old.doc_type, old.doc_date, old.issuer, old.summary, old.tags, old.facts, old.notes, old.expires_on, old.file_name, old.body);
        INSERT INTO docs_fts(rowid, title, doc_type, doc_date, issuer, summary, tags, facts, notes, expires_on, file_name, body)
        VALUES (new.id, new.title, new.doc_type, new.doc_date, new.issuer, new.summary, new.tags, new.facts, new.notes, new.expires_on, new.file_name, new.body);
    END;
    "#,
];

pub struct Db {
    conn: Connection,
}

const COLS: &str = "id, title, doc_type, doc_date, issuer, summary, tags, facts, notes, expires_on, retention, file_name, stored_path, file_hash, file_size, added_at, body, ai_done";

fn row_doc(r: &Row) -> rusqlite::Result<Doc> {
    let tags: String = r.get(6)?;
    let facts: String = r.get(7)?;
    Ok(Doc {
        id: r.get(0)?,
        title: r.get(1)?,
        doc_type: r.get(2)?,
        doc_date: r.get(3)?,
        issuer: r.get(4)?,
        summary: r.get(5)?,
        tags: tags.split(',').map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect(),
        facts: serde_json::from_str::<Vec<Fact>>(&facts).unwrap_or_default(),
        notes: r.get(8)?,
        expires_on: r.get(9)?,
        retention: r.get(10)?,
        file_name: r.get(11)?,
        stored_path: r.get(12)?,
        file_hash: r.get(13)?,
        file_size: r.get(14)?,
        added_at: r.get(15)?,
        body: r.get(16)?,
        ai_done: r.get::<_, i64>(17)? != 0,
    })
}

/// Search words -> an FTS5 query: every word must appear (as a word start).
pub fn fts_query(q: &str) -> String {
    q.split_whitespace()
        .map(|w| w.chars().filter(|c| c.is_alphanumeric() || *c == '-' || *c == '\'').collect::<String>())
        .filter(|w| !w.is_empty())
        .map(|w| format!("\"{}\"*", w.replace('"', "")))
        .collect::<Vec<_>>()
        .join(" ")
}

impl Db {
    /// Open (creating if needed) and bring up to date. Backups go in `backups`.
    pub fn open(path: &Path, backups: &Path) -> Result<Db> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("couldn't create {}", dir.display()))?;
        }
        let existed = path.exists() && std::fs::metadata(path).map(|m| m.len() > 0).unwrap_or(false);
        let mut conn = Connection::open(path).with_context(|| format!("couldn't open {}", path.display()))?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL").ok();
        conn.pragma_update(None, "foreign_keys", "ON")?;
        // Blank out deleted text in the file instead of only forgetting where it was.
        conn.pragma_update(None, "secure_delete", "ON").ok();
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        let latest = STEPS.len() as i64;
        if version > latest {
            bail!("This database was made by a newer DocBox (structure {version}; this one knows up to {latest}). Update DocBox.");
        }
        if version < latest {
            if existed && version > 0 {
                std::fs::create_dir_all(backups)?;
                let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
                let copy = backups.join(format!("docbox-{stamp}-v{version}.db"));
                conn.execute("VACUUM INTO ?1", [copy.display().to_string()]).context("saving a copy before upgrading the database")?;
            }
            let tx = conn.transaction()?;
            for (i, step) in STEPS.iter().enumerate().skip(version as usize) {
                tx.execute_batch(step).with_context(|| format!("upgrading the database (step {})", i + 1))?;
                if i == 0 {
                    for (t, m, y) in crate::retention::DEFAULT_RULES {
                        tx.execute("INSERT OR IGNORE INTO retention_rules(doc_type, mode, years) VALUES (?1, ?2, ?3)", params![t, m, y])?;
                    }
                }
            }
            tx.pragma_update(None, "user_version", latest)?;
            tx.commit()?;
        }
        Ok(Db { conn })
    }

    pub fn find_by_hash(&self, hash: &str) -> Result<Option<Doc>> {
        Ok(self.conn.query_row(&format!("SELECT {COLS} FROM documents WHERE file_hash = ?1"), [hash], row_doc).optional()?)
    }

    pub fn get(&self, id: i64) -> Result<Option<Doc>> {
        Ok(self.conn.query_row(&format!("SELECT {COLS} FROM documents WHERE id = ?1"), [id], row_doc).optional()?)
    }

    pub fn insert(&self, d: &Doc) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO documents(title, doc_type, doc_date, issuer, summary, tags, facts, notes, expires_on, retention, file_name, stored_path, file_hash, file_size, added_at, body, ai_done)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
            params![d.title, d.doc_type, d.doc_date, d.issuer, d.summary, d.tags.join(", "), serde_json::to_string(&d.facts)?, d.notes, d.expires_on, d.retention, d.file_name, d.stored_path, d.file_hash, d.file_size, d.added_at, d.body, d.ai_done as i64],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Save the editable details (not the file, hash or date added).
    pub fn update(&self, d: &Doc) -> Result<()> {
        self.conn.execute(
            "UPDATE documents SET title=?2, doc_type=?3, doc_date=?4, issuer=?5, summary=?6, tags=?7, facts=?8, notes=?9, expires_on=?10, retention=?11, body=?12, ai_done=?13, stored_path=?14 WHERE id=?1",
            params![d.id, d.title, d.doc_type, d.doc_date, d.issuer, d.summary, d.tags.join(", "), serde_json::to_string(&d.facts)?, d.notes, d.expires_on, d.retention, d.body, d.ai_done as i64, d.stored_path],
        )?;
        Ok(())
    }

    pub fn delete(&self, id: i64) -> Result<()> {
        self.conn.execute("DELETE FROM documents WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Documents matching the search words (all if none) and type ("" = any),
    /// best match first when searching, otherwise by `sort` ("added" or "date").
    /// Leaves out the text body (big); `get` has it.
    pub fn search(&self, words: &str, doc_type: &str, sort: &str) -> Result<Vec<Doc>> {
        let cols = COLS.split(", ").map(|c| if c == "body" { "'' AS body".to_string() } else { format!("d.{c}") }).collect::<Vec<_>>().join(", ");
        let order = if sort == "date" { "CASE WHEN d.doc_date = '' THEN substr(d.added_at,1,10) ELSE d.doc_date END DESC, d.id DESC" } else { "d.added_at DESC, d.id DESC" };
        let q = fts_query(words);
        let (sql, args): (String, Vec<String>) = if q.is_empty() {
            (format!("SELECT {cols} FROM documents d WHERE (?1 = '' OR d.doc_type = ?1 COLLATE NOCASE) ORDER BY {order}"), vec![doc_type.to_string()])
        } else {
            (
                format!("SELECT {cols} FROM docs_fts f JOIN documents d ON d.id = f.rowid WHERE docs_fts MATCH ?2 AND (?1 = '' OR d.doc_type = ?1 COLLATE NOCASE) ORDER BY bm25(docs_fts, 10.0, 5.0, 2.0, 4.0, 3.0, 6.0, 4.0, 3.0, 1.0, 2.0, 1.0)"),
                vec![doc_type.to_string(), q],
            )
        };
        let mut st = self.conn.prepare(&sql)?;
        let rows = st.query_map(rusqlite::params_from_iter(args.iter()), row_doc)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Every type in use or with a rule, with how many documents have it.
    /// Documents matching any of the words, best first (for questions).
    pub fn search_any(&self, words: &str, limit: usize) -> Result<Vec<Doc>> {
        let q = fts_query(words).split(' ').filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" OR ");
        if q.is_empty() {
            return Ok(vec![]);
        }
        let cols = COLS.split(", ").map(|c| format!("d.{c}")).collect::<Vec<_>>().join(", ");
        let mut st = self.conn.prepare(&format!(
            "SELECT {cols} FROM docs_fts f JOIN documents d ON d.id = f.rowid WHERE docs_fts MATCH ?1 ORDER BY bm25(docs_fts, 10.0, 5.0, 2.0, 4.0, 3.0, 6.0, 4.0, 3.0, 1.0, 2.0, 1.0) LIMIT {limit}"
        ))?;
        let rows = st.query_map([q], row_doc)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn types(&self) -> Result<Vec<(String, i64)>> {
        let mut st = self.conn.prepare(
            "SELECT t, SUM(n) FROM (SELECT doc_type AS t, COUNT(*) AS n FROM documents WHERE doc_type <> '' GROUP BY doc_type COLLATE NOCASE
                                  UNION ALL SELECT doc_type, 0 FROM retention_rules) GROUP BY t COLLATE NOCASE ORDER BY t COLLATE NOCASE",
        )?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn rules(&self) -> Result<Vec<Rule>> {
        let mut st = self.conn.prepare("SELECT doc_type, mode, years FROM retention_rules ORDER BY doc_type COLLATE NOCASE")?;
        let rows = st.query_map([], |r| Ok(Rule { doc_type: r.get(0)?, mode: r.get(1)?, years: r.get(2)? }))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn set_rule(&self, r: &Rule) -> Result<()> {
        self.conn.execute(
            "INSERT INTO retention_rules(doc_type, mode, years) VALUES (?1, ?2, ?3) ON CONFLICT(doc_type) DO UPDATE SET mode = excluded.mode, years = excluded.years",
            params![r.doc_type.trim(), r.mode, r.years],
        )?;
        Ok(())
    }

    pub fn delete_rule(&self, doc_type: &str) -> Result<()> {
        self.conn.execute("DELETE FROM retention_rules WHERE doc_type = ?1", [doc_type])?;
        Ok(())
    }

    /// Everything (without the text), for retention checks.
    pub fn all(&self) -> Result<Vec<Doc>> {
        self.search("", "", "added")
    }

    pub fn count(&self) -> Result<i64> {
        Ok(self.conn.query_row("SELECT COUNT(*) FROM documents", [], |r| r.get(0))?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deleted_means_gone() {
        let dir = std::env::temp_dir().join(format!("docbox-gone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (file, copy) = (dir.join("a.db"), dir.join("copy.db"));
        let db = Db::open(&file, &dir).unwrap();
        let doc = |t: &str, h: &str| Doc { title: t.into(), body: format!("{t} {}", "filler words here ".repeat(400)), file_hash: h.into(), ..Default::default() };
        db.insert(&doc("Garage door", "1")).unwrap();
        let id = db.insert(&doc("Zyxquibble card", "2")).unwrap();
        let mut d = db.get(id).unwrap().unwrap();
        d.title = "Wumplefritz card".into();
        db.update(&d).unwrap();
        db.delete(id).unwrap();
        db.tidy().unwrap();
        db.copy_to(&copy).unwrap();
        for f in [file.clone(), dir.join("a.db-wal"), copy] {
            let raw = String::from_utf8_lossy(&std::fs::read(&f).unwrap_or_default()).to_lowercase();
            for w in ["yxquibbl", "umplefrit"] {
                assert!(!raw.contains(w), "{w} is still in {}", f.display());
            }
        }
        assert_eq!(db.search("garage", "", "added").unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn store_and_search() {
        let dir = std::env::temp_dir().join(format!("docbox-db-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = Db::open(&dir.join("t.db"), &dir.join("backups")).unwrap();
        assert!(db.rules().unwrap().len() > 5);
        let mut d = Doc { title: "Samsung Refrigerator Warranty".into(), doc_type: "Warranty".into(), file_hash: "abc".into(), added_at: "2026-12-20T10:00:00".into(),
            tags: vec!["fridge".into()], facts: vec![Fact { label: "Serial".into(), value: "XJ-99".into() }], body: "Covers the compressor for ten years".into(), ..Default::default() };
        d.id = db.insert(&d).unwrap();
        assert_eq!(db.search("compress", "", "added").unwrap().len(), 1);
        assert_eq!(db.search("xj-99", "", "added").unwrap().len(), 1);
        assert_eq!(db.search("fridge samsung", "warranty", "added").unwrap().len(), 1);
        assert_eq!(db.search("fridge", "Tax Return", "added").unwrap().len(), 0);
        assert_eq!(db.search("toaster", "", "added").unwrap().len(), 0);
        assert_eq!(db.search_any("toaster compressor", 5).unwrap().len(), 1);
        d.title = "Toaster".into();
        db.update(&d).unwrap();
        assert_eq!(db.search("toaster", "", "added").unwrap().len(), 1);
        assert!(db.find_by_hash("abc").unwrap().is_some());
        assert!(db.types().unwrap().iter().any(|(t, n)| t == "Warranty" && *n == 1));
        db.delete(d.id).unwrap();
        assert_eq!(db.search("toaster", "", "added").unwrap().len(), 0);
        drop(db);
        // Reopening an up-to-date database changes nothing.
        let db = Db::open(&dir.join("t.db"), &dir.join("backups")).unwrap();
        assert_eq!(db.count().unwrap(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

impl Db {
    /// Save a complete copy of the database to a new file.
    /// Leave no trace of deleted or replaced text: drop dead words from the
    /// search index, blank unused space, and empty the side (WAL) file.
    pub fn tidy(&self) -> Result<()> {
        self.conn.execute("INSERT INTO docs_fts(docs_fts) VALUES ('optimize')", [])?;
        let unused: i64 = self.conn.query_row("PRAGMA freelist_count", [], |r| r.get(0))?;
        if unused > 0 {
            self.conn.execute_batch("VACUUM")?;
        }
        self.conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        Ok(())
    }

    pub fn copy_to(&self, path: &Path) -> Result<()> {
        self.conn.execute("VACUUM INTO ?1", [path.display().to_string()])?;
        Ok(())
    }
}
