# DocBox: to do

## Ideas, not started
- [ ] Document feeders, and scanning from the scanner's own buttons.

## Decided
- An AI is required. Without it, new documents wait; nothing is filed by its file name.
- New installs copy added files; moving them is a setting.
- AI-made types without a retention rule are "kept until reviewed" (never come due) until a rule is added in Settings.
- Dispose and Delete move the file to the Trash and delete the record. On a drive with no Trash, the file goes to the Mac's own.
- A crop is permanent: the rest is discarded on Done / Save, and the text is read again.
- Messages are brief and close themselves (3.5 s, problems 7 s). None has to be dismissed.
- High-contrast look (look.rs): never use ui.weak(); use look::soft().
- Adds, edits and deletes go into the same backup snapshot right after the work settles, so it matches the library's files.
  tidy() before each one removes traces of deleted text (search index leftovers, free pages, the write-ahead log).

## Good to know
- The Brother HL-L3290CDW only honors resolution and area if the request matches Apple's Image Capture (see scanner.rs);
  otherwise it silently sends a full page at 200 dpi.
- To test without a scanner: a pretend one on localhost, and `scanner_address` in a scratch DOCBOX_DATA.
- macOS can spend about a minute preparing text recognition for each new copy of docbox-helper. make-app.sh and
  start-up run `docbox-helper warmup`; a slow first read after an install is not a hang.
- docbox-helper `orient` (direction of the text lines) runs on scanned pages only. Turns are kept beside waiting pages
  as .turn files and written as /Rotate in the PDF. file_hash stays the original's.
- FlatterScan finds the paper (find_edges) and cuts it out (cut_page); crop.rs is the crop box, pages.rs takes filed scans apart.
- Some server names only resolve through the router, not over a VPN, so the .local name is tried too.
- Files waiting for the library or the AI are remembered in waiting.json, so quitting doesn't lose track of them.
