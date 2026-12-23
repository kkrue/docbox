//! The shapes of things.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Fact {
    pub label: String,
    pub value: String,
}

/// What the AI says about a document.
#[derive(Debug, Clone, Default)]
pub struct Classified {
    pub title: String,
    pub doc_type: String,
    pub doc_date: String,
    pub issuer: String,
    pub summary: String,
    pub tags: Vec<String>,
    pub facts: Vec<Fact>,
    pub expires_on: String,
}

/// One document in the database.
#[derive(Debug, Clone, Default)]
pub struct Doc {
    pub id: i64,
    pub title: String,
    pub doc_type: String,
    /// YYYY-MM-DD or "".
    pub doc_date: String,
    pub issuer: String,
    pub summary: String,
    pub tags: Vec<String>,
    pub facts: Vec<Fact>,
    pub notes: String,
    /// When a warranty/policy/... ends (YYYY-MM-DD or "").
    pub expires_on: String,
    /// This document's own retention ("" = its type's rule); see retention.rs.
    pub retention: String,
    /// The name it came in with.
    pub file_name: String,
    /// Where it is, relative to the library folder, e.g. "2026/Warranty.pdf".
    pub stored_path: String,
    pub file_hash: String,
    pub file_size: i64,
    /// When it was added (RFC 3339, local time).
    pub added_at: String,
    /// The document's text (for searching).
    pub body: String,
    /// Whether the AI filed it (false = filed by file name only; "Ask AI again" in Edit).
    pub ai_done: bool,
}

impl Doc {
    pub fn added_day(&self) -> String {
        self.added_at.get(..10).unwrap_or("").to_string()
    }
    pub fn tags_text(&self) -> String {
        self.tags.join(", ")
    }
}

/// A document type's retention rule.
#[derive(Debug, Clone, PartialEq)]
pub struct Rule {
    pub doc_type: String,
    /// "years" (from the document date), "after_expiry" (years after expires_on),
    /// "forever", or "review" (keep until I look at it: never comes due).
    pub mode: String,
    pub years: i64,
}
