# DocBox

A simple document manager for Mac and Windows. Drop in a PDF, Word file, scan or photo;
DocBox reads it, has an AI file it (title, type, date, who it's from, tags, key
details such as policy or serial numbers, expiry date), copies the original
into your library folder and makes everything searchable.

## What you need

- A Mac with an Apple chip (M1 or later; there's no version for Intel Macs), or a 64-bit Windows 10 or 11 PC.
- **An AI.** DocBox can't file documents without one. It asks which to use the first time it starts:
  - [Ollama](https://ollama.com), free, on your own computer. Install it, then get a model, for example
    `ollama pull gemma4:12b` (the one DocBox is developed with).
  - Google Gemini, Anthropic Claude or OpenAI ChatGPT, with your own API key. They may charge for use.
  - A local server that speaks OpenAI's protocol (LM Studio, llama.cpp and so on).

**Privacy:** with Ollama, your documents stay on your computer. With Gemini, Claude or ChatGPT, the text of every
document you add is sent to that company, and so are your questions with text from the documents they're about.
If you let the AI read pictures, those are sent too. If your documents are private, use Ollama.

If the AI can't be reached later, new documents wait and are filed when it's back.

## Installing

**Mac**

1. Download `DocBox-mac.zip` from the Releases page, open it, and move DocBox to your Applications folder.
2. Open DocBox. macOS will warn you, because DocBox isn't registered with Apple. Close the warning, open
   System Settings > Privacy & Security, scroll down, and click **Open Anyway** next to DocBox. That's needed only once.

**Windows**

1. Download `DocBox-Setup-<version>.exe` from the Releases page and run it.
2. Windows will probably warn you, because the installer isn't signed. Click **More info**, then **Run anyway**.

Text recognition uses the languages Windows has installed for it. If yours is missing, DocBox says how to add it.

DocBox looks for a new version on GitHub when it starts, and asks before installing it.

## What it does

- **Drop anything:** PDF, Word (.doc/.docx), RTF, OpenDocument, HTML, text, JPEG/PNG/HEIC/TIFF.
  Drop a folder to add everything in it. Files are copied into the library; Settings can have them moved instead.
- **Reads scans and photos** with the text recognition built into macOS or Windows. If that finds
  nothing, the AI can read the picture instead (Settings).
- **The AI picks the type** (Warranty, Receipt, Tax Return...) and reuses the types you already
  have. Everything can be changed in Edit. API keys live in the Keychain (Mac) or Windows Credential Manager.
- **No duplicates:** a file already in DocBox (same contents, any name) is caught and shown.
- **Library folder:** anywhere, including a network share. Files go in one folder per year added.
  If the share isn't connected, a Mac is asked to connect it (there's also a Connect button); documents wait and go in when it's back.
- **Database:** one SQLite file, wherever you like (Settings). Choosing a new file name moves
  your database there; choosing an existing DocBox database opens it.
- **Search everything:** one box searches titles, types, tags, details, notes and the full text.
- **Retention:** a rule per type (e.g. tax returns 7 years after their date, warranties 1 year
  after they expire); any document can override it. Nothing is ever deleted automatically:
  documents whose time is up appear in **Review**, where Dispose moves the file to the Trash (Recycle Bin on Windows).
- **Scan:** scan pages straight from a network scanner with a flatbed: Scan Page for each sheet, then
  Done files them as one PDF. Pages are turned upright automatically; the arrows under a page turn it by hand.
  The empty glass around the paper is trimmed off and crooked pages are straightened; if the edges aren't
  clear, the whole page is kept. Click a page to adjust the crop box. Cropping is for good once you click Done.
  Edit can turn or crop a document that's already filed. No driver needed.
  It uses eSCL (also called AirScan or AirPrint scanning), which most network scanners speak, but
  **only the Brother HL-L3290CDW has been tested**. Others may or may not work. Document feeders aren't supported.
  The scanner is found automatically, or type its address in Settings.
- **Inbox folder** (Settings): point a scanner or scanning app at it; anything saved there is filed
  automatically while DocBox is open.
- **Photos as one document:** Add > Photos as One Document, or hold Option (Alt on Windows) while dropping pictures,
  turns several photos (pages of one thing) into one PDF.
- **Expiring:** warranties, policies and the like ending in the next 60 days.
- **Ask:** ask a question ("When does the car insurance renew?") and the AI answers from your
  documents, with links to the ones it used.
- **Database backup:** a copy of the database is kept in the library folder as
  "DocBox database backup.db" ("DocBox database backup (Windows).db" from a PC) (saved a few seconds after any change, and on quit), so your documents
  and their details stay together. To use it on another computer, copy it there and pick it as the
  database file in Settings.
- **Thumbnails** in a grid; click one to see a large picture of its first page under a strip of its details (click the picture to open the whole document in its own app).

## Building

    ./make-app.sh             # builds, signs and installs /Applications/DocBox.app
    ./make-app.sh --no-install
    ./make-windows.sh         # the Windows program and installer, built on a Mac (see the top of the file for what it needs)

Needs Rust and the Xcode command-line tools (for `swiftc`). Cargo fetches the
[FlatterScan](https://github.com/kkrue/flatterscan) library, which finds and straightens the paper in scans. `helper/main.swift` is a small
program bundled in the app that does the Mac-specific work: PDF text, text recognition,
Quick Look thumbnails, page pictures and the Trash.

Command line (handy for testing): `docbox --add FILE...`, `docbox --search WORDS`,
`docbox --due`, `docbox --ask QUESTION`, `docbox --combine PICTURE...`, `docbox --backup`,
`docbox --scanners`,
`docbox --scan [--gray] [--a4] [--dpi N] [--to FILE.pdf]`, `docbox --watch SECONDS` (run the inbox watcher), `docbox --extract FILE...`. `DOCBOX_DATA`, `DOCBOX_DB` and `DOCBOX_LIBRARY`
point it at another settings folder, database or library.

## Where things are

On Windows, `~/Library/Application Support/DocBox` is `%APPDATA%\DocBox`.

- Settings: `~/Library/Application Support/DocBox/docbox.toml`
- Database (default): `~/Library/Application Support/DocBox/docbox.db`; a copy is saved in
  `backups/` before any upgrade of its structure.
- Thumbnails: cached in the same folder (`thumbs/`, a few dozen KB each). Previews are made fresh each time and not kept.
- Files still waiting to be added: `waiting.json` in the same folder.

MIT license. It comes with no warranty: keep your own backups of documents that matter.
