//! The AI that files documents. Ollama on this Mac by default (most of this
//! comes from Recipe Box); cloud.rs has the alternatives. Every provider gets
//! the same instructions and JSON format, defined here.

use anyhow::{anyhow, bail, Result};
use base64::Engine;
use serde_json::{json, Value};
use std::time::Duration;

use crate::model::{Classified, Doc, Fact};

#[derive(Clone)]
pub struct Ai {
    pub url: String,
    http: reqwest::Client,
    caps: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, Vec<String>>>>,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct ModelInfo {
    pub name: String,
    pub caps: Vec<String>,
}

impl ModelInfo {
    pub fn has(&self, c: &str) -> bool {
        self.caps.iter().any(|x| x == c)
    }
}

/// For old Ollama versions that don't report capabilities.
fn guess_caps(name: &str) -> Vec<String> {
    let n = name.to_lowercase();
    if ["embed", "flux", "stable-diffusion", "sdxl", "whisper", "z-image", "x/"].iter().any(|k| n.contains(k)) {
        return vec![];
    }
    let mut c = vec!["completion".to_string()];
    if ["vision", "llava", "moondream", "minicpm-v", "qwen2.5vl", "qwen3-vl", "qwen3.5", "qwen3.6", "qwen4", "gemma3", "gemma4", "bakllava"].iter().any(|k| n.contains(k)) {
        c.push("vision".into());
    }
    c
}

/// What vision models are asked to do with a picture of a document.
pub const TRANSCRIBE: &str = "This is a photo or scan of a document. Transcribe ALL of its text exactly, top to bottom, keeping line breaks. Output only the transcribed text.";

/// The filing instructions. {TYPES} becomes the document types already in use.
pub const SYSTEM: &str = r####"You file household documents. You get the text of one document (from a PDF, a scan, a photo or a Word file) and describe it for a filing system. Reply with JSON only.

Rules:
- title: a short, specific title a person would search for, in Title Case. Examples: "Samsung Refrigerator Warranty", "2025 Federal Income Tax Return", "State Farm Auto Policy Renewal 2026", "Furnace Replacement Invoice". Include the year when it matters.
- doc_type: the kind of document, one to three words, Title Case. Use one of these existing types when it fits: {TYPES}. Make up a new type only if none of them fits.
- doc_date: the document's own date (issued, statement, purchase or signing date) as YYYY-MM-DD. If only a month and year are given, use the 1st. "" if there is no date.
- issuer: the company, agency or person the document comes from. "" if unclear.
- summary: one plain sentence saying what the document is.
- tags: 3 to 8 lowercase search keywords: product, brand, model, kind of account or coverage, people, place, year.
- facts: label/value pairs the document actually states that someone might look up later, such as Policy number, Serial number, Model number, Amount, Purchase price, Coverage, Phone, Account (last 4 digits only, never the full number). Never invent anything. Empty list if none.
- expires_on: the date the warranty, policy, coverage, contract, membership or ID ends, as YYYY-MM-DD. "" if none is stated. Never guess one from the document date."####;

pub fn schema() -> Value {
    json!({
      "type": "object",
      "properties": {
        "title": {"type": "string"},
        "doc_type": {"type": "string"},
        "doc_date": {"type": "string"},
        "issuer": {"type": "string"},
        "summary": {"type": "string"},
        "tags": {"type": "array", "items": {"type": "string"}},
        "facts": {"type": "array", "items": {"type": "object",
            "properties": {"label": {"type": "string"}, "value": {"type": "string"}},
            "required": ["label", "value"], "additionalProperties": false}},
        "expires_on": {"type": "string"}
      },
      "required": ["title", "doc_type", "doc_date", "issuer", "summary", "tags", "facts", "expires_on"],
      "additionalProperties": false
    })
}

/// The instructions with the current list of types filled in.
pub fn system(types: &[String]) -> String {
    SYSTEM.replace("{TYPES}", &types.join(", "))
}

/// What the AI is shown: the file name and (the start of) the text.
pub fn prompt(text: &str, file_name: &str) -> String {
    const MAX: usize = 14_000;
    let mut t = text;
    if t.len() > MAX {
        let mut cut = MAX;
        while !t.is_char_boundary(cut) {
            cut -= 1;
        }
        t = &t[..cut];
    }
    let today = chrono::Local::now().format("%Y-%m-%d");
    format!("Today is {today}. Copy every date exactly as the document writes it; never change a year.\n\nFile name: {file_name}\n\nDocument text:\n\n{t}")
}

impl Ai {
    pub fn new(url: &str) -> Self {
        Self {
            url: url.trim_end_matches('/').to_string(),
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(900)) // local models can be slow
                .build()
                .expect("http client"),
            caps: Default::default(),
        }
    }

    /// Installed models with what each can do ("completion", "vision", ...),
    /// or an error if Ollama isn't reachable. Capabilities come from
    /// /api/show; they're cached since they never change for a given model.
    pub async fn models(&self) -> Result<Vec<ModelInfo>> {
        let v: Value = self
            .http
            .get(format!("{}/api/tags", self.url))
            .timeout(Duration::from_secs(3))
            .send()
            .await?
            .json()
            .await?;
        let names: Vec<String> = v["models"]
            .as_array()
            .map(|a| a.iter().filter_map(|m| m["name"].as_str().map(String::from)).collect())
            .unwrap_or_default();
        let mut out = vec![];
        for name in names {
            let cached = self.caps.lock().unwrap().get(&name).cloned();
            let caps = match cached {
                Some(c) => c,
                None => {
                    let c = self.show_caps(&name).await.unwrap_or_else(|| guess_caps(&name));
                    self.caps.lock().unwrap().insert(name.clone(), c.clone());
                    c
                }
            };
            out.push(ModelInfo { name, caps });
        }
        Ok(out)
    }


    async fn show_caps(&self, name: &str) -> Option<Vec<String>> {
        let v: Value = self
            .http
            .post(format!("{}/api/show", self.url))
            .json(&json!({ "model": name }))
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .ok()?
            .json()
            .await
            .ok()?;
        let caps: Vec<String> = v["capabilities"].as_array()?.iter().filter_map(|c| c.as_str().map(String::from)).collect();
        if caps.is_empty() { None } else { Some(caps) }
    }

    /// Use the configured model if it can do the job; otherwise the closest
    /// suitable one. Image generators and embedding models are never picked.
    pub fn pick(wanted: &str, installed: &[ModelInfo], vision: bool) -> Option<String> {
        let ok: Vec<&ModelInfo> = installed
            .iter()
            .filter(|m| m.has("completion") && (!vision || m.has("vision")))
            .collect();
        if let Some(m) = ok.iter().find(|m| m.name == wanted) {
            return Some(m.name.clone());
        }
        let base = |n: &str| n.split(':').next().unwrap_or(n).to_string();
        if let Some(m) = ok.iter().find(|m| base(&m.name) == base(wanted)) {
            return Some(m.name.clone());
        }
        // Families known to follow instructions and produce JSON well, best
        // first (newer Qwen and Gemma also read images well).
        let prefer = ["qwen4", "qwen3.6", "qwen3.5", "gemma4", "qwen3", "gemma3", "llama3.1", "qwen2.5", "llama3.2", "mistral", "phi4", "llama3", "gpt-oss", "deepseek"];
        for fam in prefer {
            if let Some(m) = ok.iter().find(|m| base(&m.name).ends_with(fam) || base(&m.name).contains(fam)) {
                return Some(m.name.clone());
            }
        }
        ok.first().map(|m| m.name.clone())
    }

    async fn chat(&self, model: &str, messages: Value, format: Option<Value>) -> Result<String> {
        let mut body = json!({
            "model": model,
            "stream": false,
            "messages": messages,
            "options": {"temperature": 0.1, "num_ctx": 16384}
        });
        if let Some(f) = format.clone() {
            body["format"] = f;
        }
        // Models that "think" first (Qwen, DeepSeek...) don't need to for
        // reading a recipe: it only costs time. Only sent to models that think,
        // since others may reject it.
        let thinks = self.caps.lock().unwrap().get(model).is_some_and(|c| c.iter().any(|x| x == "thinking"));
        if thinks {
            body["think"] = json!(false);
        }
        let resp = self.http.post(format!("{}/api/chat", self.url)).json(&body).send().await?;
        let status = resp.status();
        let v: Value = resp.json().await.unwrap_or(Value::Null);
        if !status.is_success() {
            // Older Ollama versions don't accept a JSON schema; retry with plain JSON mode.
            if format.as_ref().is_some_and(|f| f.is_object()) {
                body["format"] = json!("json");
                let v2: Value = self.http.post(format!("{}/api/chat", self.url)).json(&body).send().await?.json().await?;
                return v2["message"]["content"].as_str().map(String::from).ok_or_else(|| anyhow!("Ollama: {}", v2));
            }
            bail!("Ollama error {status}: {}", v["error"].as_str().unwrap_or(""));
        }
        v["message"]["content"].as_str().map(String::from).ok_or_else(|| anyhow!("Ollama gave no reply"))
    }

    /// Read the text off a picture (JPEG bytes).
    pub async fn transcribe_image(&self, model: &str, bytes: &[u8]) -> Result<String> {
        let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
        let msgs = json!([{"role": "user", "content": TRANSCRIBE, "images": [b64]}]);
        Ok(strip_thinking(&self.chat(model, msgs, None).await?).trim().to_string())
    }

    pub async fn json_task(&self, model: &str, system: &str, schema: Value, prompt: &str) -> Result<String> {
        let msgs = json!([{"role": "system", "content": system}, {"role": "user", "content": prompt}]);
        self.chat(model, msgs, Some(schema)).await
    }
}

/// The AI's JSON reply -> cleaned-up filing details. Shared by every provider.
pub fn parse_reply(reply: &str) -> Result<Classified> {
    let reply = strip_thinking(reply);
    let v: Value = serde_json::from_str(reply.trim())
        .or_else(|_| {
            let (a, b) = (reply.find('{'), reply.rfind('}'));
            match (a, b) {
                (Some(a), Some(b)) if b > a => serde_json::from_str(&reply[a..=b]),
                _ => serde_json::from_str::<Value>("x"),
            }
        })
        .map_err(|_| anyhow!("The AI reply wasn't valid JSON"))?;
    let s = |k: &str| v[k].as_str().unwrap_or("").trim().to_string();
    let mut tags: Vec<String> = v["tags"].as_array().map(|a| a.iter().filter_map(|t| t.as_str().map(|x| x.trim().to_lowercase())).filter(|t| !t.is_empty()).collect()).unwrap_or_default();
    tags.dedup();
    let facts = v["facts"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|f| Fact { label: f["label"].as_str().unwrap_or("").trim().into(), value: f["value"].as_str().unwrap_or("").trim().into() })
                .filter(|f| !f.label.is_empty() && !f.value.is_empty())
                .filter(|f| {
                    let v = f.value.to_lowercase();
                    !["not specified", "not stated", "unknown", "n/a", "none", "-"].contains(&v.as_str()) && !v.starts_with("not ")
                })
                .collect()
        })
        .unwrap_or_default();
    let c = Classified {
        title: s("title"),
        doc_type: title_case(&s("doc_type")),
        doc_date: clean_date(&s("doc_date")),
        issuer: s("issuer"),
        summary: s("summary"),
        tags,
        facts,
        expires_on: clean_date(&s("expires_on")),
    };
    if c.title.is_empty() && c.doc_type.is_empty() {
        bail!("The AI gave an empty answer.");
    }
    Ok(c)
}

/// What the AI is told when you ask DocBox a question.
pub const ASK: &str = r####"You answer questions about a family's own household documents (warranties, bills, insurance, tax papers, receipts...). Use only the documents given; each starts with its number in [brackets]. Reply with JSON only.
- answer: a short, direct answer in plain words (a sentence or three). Quote numbers, dates and amounts exactly as the documents give them. If the documents don't answer the question, say so plainly; never guess.
- documents: the numbers of the documents the answer came from (empty if none)."####;

pub fn ask_schema() -> Value {
    json!({
      "type": "object",
      "properties": {
        "answer": {"type": "string"},
        "documents": {"type": "array", "items": {"type": "integer"}}
      },
      "required": ["answer", "documents"],
      "additionalProperties": false
    })
}

pub fn parse_answer(reply: &str) -> Result<(String, Vec<i64>)> {
    let reply = strip_thinking(reply);
    let v: Value = serde_json::from_str(reply.trim())
        .or_else(|_| match (reply.find('{'), reply.rfind('}')) {
            (Some(a), Some(b)) if b > a => serde_json::from_str(&reply[a..=b]),
            _ => serde_json::from_str::<Value>("x"),
        })
        .map_err(|_| anyhow!("The AI reply wasn't valid JSON"))?;
    let answer = v["answer"].as_str().unwrap_or("").trim().to_string();
    if answer.is_empty() {
        bail!("The AI gave no answer.");
    }
    let ids = v["documents"].as_array().map(|a| a.iter().filter_map(|x| x.as_i64().or_else(|| x.as_str().and_then(|s| s.trim_matches(['[', ']']).parse().ok()))).collect()).unwrap_or_default();
    Ok((answer, ids))
}

/// The words worth searching for in a question ("when does the car insurance renew?" -> car insurance renew).
pub fn question_words(q: &str) -> String {
    const SKIP: &[&str] = &[
        "a", "an", "the", "is", "are", "was", "were", "be", "do", "does", "did", "what", "whats", "when", "where", "which", "who", "how", "why", "my", "our",
        "i", "we", "me", "us", "of", "for", "to", "in", "on", "at", "by", "it", "its", "this", "that", "and", "or", "with", "from", "have", "has", "had",
        "can", "could", "should", "will", "would", "any", "about", "there", "much", "many", "number", "please", "tell", "find", "show", "get", "you",
    ];
    q.split(|c: char| !c.is_alphanumeric() && c != '-')
        .map(|w| w.to_lowercase())
        .filter(|w| w.len() > 1 && !SKIP.contains(&w.as_str()))
        .collect::<Vec<_>>()
        .join(" ")
}

/// One document, written out for a question.
pub fn doc_for_question(d: &Doc) -> String {
    let facts: Vec<String> = d.facts.iter().map(|f| format!("{}: {}", f.label, f.value)).collect();
    let mut body = d.body.as_str();
    if body.len() > 2500 {
        let mut cut = 2500;
        while !body.is_char_boundary(cut) {
            cut -= 1;
        }
        body = &body[..cut];
    }
    format!(
        "[{}] {}\nType: {} | Date: {} | From: {} | Expires: {} | Tags: {}\nDetails: {}\nSummary: {}\nNotes: {}\nText:\n{}\n---\n",
        d.id, d.title, d.doc_type, d.doc_date, d.issuer, d.expires_on, d.tags.join(", "), facts.join("; "), d.summary, d.notes, body
    )
}

/// Accept YYYY-MM-DD (or YYYY-MM, YYYY); anything else becomes "".
pub fn clean_date(s: &str) -> String {
    let s = s.trim();
    if chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok() {
        return s.to_string();
    }
    if chrono::NaiveDate::parse_from_str(&format!("{s}-01"), "%Y-%m-%d").is_ok() {
        return format!("{s}-01");
    }
    if s.len() == 4 && s.chars().all(|c| c.is_ascii_digit()) {
        return format!("{s}-01-01");
    }
    String::new()
}

pub fn title_case(s: &str) -> String {
    s.split_whitespace()
        .map(|w| {
            if w.chars().all(|c| c.is_uppercase() || !c.is_alphabetic()) && w.len() > 1 {
                return w.to_string(); // keep acronyms: IRS, HOA
            }
            let mut c = w.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + &c.as_str().to_lowercase(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Some servers pass a model's thinking along, wrapped in <think>...</think>. Drop it.
pub fn strip_thinking(reply: &str) -> &str {
    match reply.rfind("</think>") {
        Some(i) => &reply[i + "</think>".len()..],
        None => reply,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parse() {
        let c = parse_reply(r#"<think>hm</think>```json
{"title":"Samsung Fridge Warranty","doc_type":"warranty","doc_date":"2024-03","issuer":"Samsung","summary":"x","tags":["Fridge","samsung"],"facts":[{"label":"Serial","value":"N/A"},{"label":"Model","value":"RF28"}],"expires_on":"soon"}
```"#).unwrap();
        assert_eq!(c.doc_type, "Warranty");
        assert_eq!(c.doc_date, "2024-03-01");
        assert_eq!(c.expires_on, "");
        assert_eq!(c.tags, vec!["fridge", "samsung"]);
        assert_eq!(c.facts.len(), 1);
        assert_eq!(title_case("IRS tax form"), "IRS Tax Form");
        assert_eq!(question_words("When does the car insurance renew?"), "car insurance renew");
        let (a, ids) = parse_answer(r#"{"answer":"June 15, 2027.","documents":[3,"[4]"]}"#).unwrap();
        assert_eq!((a.as_str(), ids), ("June 15, 2027.", vec![3, 4]));
    }
}
