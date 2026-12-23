//! When a document is due for review (possible disposal).
//!
//! Each document type has a rule; any document can override it with its own
//! `retention` value:
//!   ""                  use the type's rule
//!   "forever"           never due
//!   "review"            never due (keep until I decide)
//!   "years:N"           N years after the document date
//!   "until:YYYY-MM-DD"  on that day
//! Nothing is ever deleted automatically: due documents just show up in Review.

use chrono::{Datelike, NaiveDate};

use crate::model::{Doc, Rule};

/// The rules a new database starts with (editable in Settings).
pub const DEFAULT_RULES: &[(&str, &str, i64)] = &[
    ("Tax Return", "years", 7),
    ("Tax Document", "years", 7),
    ("Bank Statement", "years", 7),
    ("Investment Statement", "years", 7),
    ("Pay Stub", "years", 1),
    ("Bill", "years", 1),
    ("Utility Bill", "years", 1),
    ("Receipt", "years", 3),
    ("Invoice", "years", 3),
    ("Warranty", "after_expiry", 1),
    ("Insurance Policy", "after_expiry", 1),
    ("Contract", "after_expiry", 7),
    ("Manual", "review", 0),
    ("Medical Record", "forever", 0),
    ("Legal Document", "forever", 0),
    ("Property Record", "forever", 0),
    ("Vehicle Record", "review", 0),
    ("Certificate", "forever", 0),
    ("Letter", "review", 0),
];

fn date(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s.get(..10)?, "%Y-%m-%d").ok()
}

fn add_years(d: NaiveDate, n: i64) -> NaiveDate {
    let y = d.year() + n as i32;
    d.with_year(y).unwrap_or_else(|| NaiveDate::from_ymd_opt(y, d.month(), 28).unwrap_or(d))
}

/// The rule for a type ("review" if it has none: new AI-made types never come due on their own).
pub fn rule_for<'a>(rules: &'a [Rule], doc_type: &str) -> Option<&'a Rule> {
    rules.iter().find(|r| r.doc_type.eq_ignore_ascii_case(doc_type.trim()))
}

/// The day this document comes due, if ever.
pub fn due(doc: &Doc, rules: &[Rule]) -> Option<NaiveDate> {
    let base = date(&doc.doc_date).or_else(|| date(&doc.added_at));
    let own = doc.retention.trim();
    if !own.is_empty() {
        if let Some(n) = own.strip_prefix("years:") {
            return add_years(base?, n.trim().parse().ok()?).into();
        }
        if let Some(d) = own.strip_prefix("until:") {
            return date(d.trim());
        }
        return None; // forever / review
    }
    let r = rule_for(rules, &doc.doc_type)?;
    match r.mode.as_str() {
        "years" => Some(add_years(base?, r.years)),
        "after_expiry" => Some(add_years(date(&doc.expires_on)?, r.years)),
        _ => None,
    }
}

/// Plain words for the viewer: "Kept until it's reviewed", "Due for review on 2031-04-15"...
pub fn describe(doc: &Doc, rules: &[Rule], today: NaiveDate) -> String {
    let own = doc.retention.trim();
    let whose = if own.is_empty() { "type rule" } else { "set for this document" };
    match due(doc, rules) {
        Some(d) if d <= today => format!("Due for review since {d} ({whose})"),
        Some(d) => format!("Keep until {d} ({whose})"),
        None => {
            if own == "forever" || (own.is_empty() && rule_for(rules, &doc.doc_type).is_some_and(|r| r.mode == "forever")) {
                format!("Keep forever ({whose})")
            } else if own.is_empty() && rule_for(rules, &doc.doc_type).is_some_and(|r| r.mode == "after_expiry") {
                "Keep until reviewed (no expiry date on file)".to_string()
            } else {
                format!("Keep until reviewed ({whose})")
            }
        }
    }
}

fn years(n: i64) -> String {
    if n == 1 { "1 year".into() } else { format!("{n} years") }
}

/// Words for a rule, for Settings and Edit.
pub fn rule_words(r: &Rule) -> String {
    match r.mode.as_str() {
        "years" => format!("{} after the document date", years(r.years)),
        "after_expiry" => format!("{} after it expires", years(r.years)),
        "forever" => "Keep forever".into(),
        _ => "Keep until reviewed".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rules() -> Vec<Rule> {
        DEFAULT_RULES.iter().map(|(t, m, y)| Rule { doc_type: t.to_string(), mode: m.to_string(), years: *y }).collect()
    }
    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }
    #[test]
    fn dues() {
        let r = rules();
        let mut doc = Doc { doc_type: "tax return".into(), doc_date: "2019-04-15".into(), added_at: "2026-12-20T10:00:00-06:00".into(), ..Default::default() };
        assert_eq!(due(&doc, &r), Some(d("2026-04-15")));
        doc.doc_date.clear();
        assert_eq!(due(&doc, &r), Some(d("2033-12-20")), "falls back to the day it was added");
        doc.doc_type = "Warranty".into();
        assert_eq!(due(&doc, &r), None, "no expiry date: never due");
        doc.expires_on = "2028-02-29".into();
        assert_eq!(due(&doc, &r), Some(d("2029-02-28")));
        doc.retention = "forever".into();
        assert_eq!(due(&doc, &r), None);
        doc.retention = "until:2030-01-01".into();
        assert_eq!(due(&doc, &r), Some(d("2030-01-01")));
        doc.retention = "years:2".into();
        doc.doc_date = "2020-05-05".into();
        assert_eq!(due(&doc, &r), Some(d("2022-05-05")));
        doc.retention.clear();
        doc.doc_type = "Something New".into();
        assert_eq!(due(&doc, &r), None, "unknown types never come due");
        assert!(describe(&doc, &r, d("2026-01-01")).contains("until reviewed"));
    }
}
