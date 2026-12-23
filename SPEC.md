# DocBox — spec (agreed 2026-12-20)

A simple document manager, built from the Recipe Box template but simpler. Light use expected.

## What it does
- **Drop in a document** (drag and drop or file picker): PDF, Word (.docx/.doc), RTF, text, JPEG/PNG/HEIC.
- **Extract text**: PDF text layer; scanned PDFs and photos via macOS Vision OCR (gemma vision model as fallback); Word/RTF/text converted.
- **AI classifies** (local Ollama, provider pluggable like Recipe Box): suggested title, document type, document date,
  issuer/vendor, key dates and numbers (expiry, policy no., amounts), free tags. The AI picks the categories itself
  (as in Recipe Box); the user can override anything. AI guesses, user fixes — no prompts.
- **An AI is required**: it's picked and checked at first start; if it can't be reached later, new documents wait for it.
- **Duplicate check** at ingestion by file hash (SHA-256); warn.
- **Store the original** in the library folder (configurable; often a network share), in subfolders **by year ingested** only.
  The app must cope with a network share being unmounted (clear message, no crash, no lost drops).
- **Metadata in local SQLite** (database location configurable). Extracted text kept for searching.
- **Search on anything**: one box over title, type, tags, issuer, dates, notes and document text (SQLite FTS5), plus simple filters.
- **Retention manager**: a default rule per document type (e.g. tax 7 years, warranty until expiry + 1 year), and every document
  can override (other period, a set date, keep forever). Never deletes on its own: a "due for review" list where the user confirms disposal.
- **Thumbnail grid**; click to open the original with its metadata in a strip at the top. View is read-only; changes happen in Edit.

## Carried over from Recipe Box
Rust + eframe/egui, all settings in one place, pluggable AI provider (Ollama default; API keys local only, never in the DB),
the start-up "bootloader" for schema changes, updater, GitHub releases, show-password toggle on any password field.

## Not planned (YAGNI)
No web viewer, no database server, no folders by type, no sharing.
