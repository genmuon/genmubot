# Space

One place for all your files: documents (Markdown), tables, PDFs, images and other files, plus each Bot's persona, memory and skills, the memory all Bots share, and the company's files. It works like Obsidian: files are just files, kept on the primary server (this computer for the Personal Edition, the company entry for the Team Edition), and Genmubot only moves them around. Several people can edit the same document or table at once and see each other's cursors.

Open it from **Space** in the avatar menu (on a phone, in the **Me** list). It opens as a column beside the chat, and it also has a tab in the side bookmarks.

The column is a fixed widget like the Bot list and holds folders only. Opening a page, table, image or other file pops up a card in the middle of the window (`space::CARD`), the way the mail widget opens a message. The page and its **History** live in the card, and closing the card leaves the file; the trash and permissions stay in the column. When an image can't be decoded (the name says image but the content isn't, or the format is unknown), the card shows **Can't read this image** instead of a blank area.

Mode: Normal mode. People without technical background can use it.

## Top level of the tree

Paths are separated by `/`, and the first segment is the category. Names starting with `.` and symlinks are never listed and can't be opened.

| Path | Shown as | Where | Can change |
|---|---|---|---|
| `mine/…` | My files | The primary server's files folder (default `~/Genmubot`), which you can also open in Finder; see "Storage". Its `Bot/` holds each Bot's own folder and isn't listed here | New, upload, rename, delete, edit |
| `bots/<bot id>/outputs/…` | Bot › name › Outputs | `outputs/` in the Bot's working directory, created the first time something goes in | Same as My files |
| `bots/<bot id>/persona` | Bot › name › Persona | `AGENTS.md` in the Bot's working directory | Edit |
| `bots/<bot id>/memory` | Memory | `MEMORY.md` | Edit |
| `bots/<bot id>/skills/…` | Skills | `skills/*.md` | New, rename, delete, edit |
| `shared` | Shared memory | The shared memory from Settings, at most 8 KB | Edit |
| `files/…` | Company files | `/files` mounted from the NAS; team members see only the folders an admin opened to them | View only |
| `company/…` | Company space | The data directory of the Team Edition's company entry, served at `/api/team/space` | By folder permissions |

The help conversation in Ask Kitty has no folder under `bots`.

Outputs is the first item under each Bot. Genmubot's fixed instructions to Bots (`memory::guide`) tell them to save files they make for the user in `outputs/` by default, in a subfolder per job, unless the user names another place.

The list looks like the mail widget's message list (`space::listed`): rows sit directly on the panel glass, separated by a thin line, with no card around them, aligned left and right with the title. Each row is one line tall: icon, name, and the file size in small grey text on the right. On a computer, right-click opens the menu, as in the Bot list and mail; phones have no right-click, so each row ends in three dots.

Icons are colored by format (`space/marks.rs`): a file is a sheet of paper whose color and white symbol follow the format. PDF is red, Word-like files blue, spreadsheets green, presentations orange, images cyan, audio purple, video pink, archives brown, text and code blue-grey, and anything unrecognized a blank light-grey sheet. Genmubot's own documents and tables are indigo, folders amber, and the trash stays a grey line icon. The server only tells folders, documents, tables, PDFs and images apart; the client decides the rest from the file extension. The list, search results, trash, file cards on phones and the small card dragged into chat all use the same set. The shapes are drawn in-house and use no other company's trademarks.

## Choosing folders for a shared Bot

When the server supports folder selection, an administrator opens **Permissions & apps → Available resources** in the Bot's settings. The selection limits the Bot. A member's own folder permissions still apply. Leaving a source unconfigured preserves existing access. Turning off the last selected folder disables the source, including for a queued turn.

In a private chat, ask for a file by name. Company files return metadata and an original link. For files over 200 MiB, the link opens the containing folder. A search stops after 5,000 entries or 50 matches. Narrow the directory or search term when the result is incomplete. Company space documents keep their edit permissions and approvals. A successful save receipt opens the document through Space.

## File types

By file name: `.md`, `.markdown` and `.txt` are `page`, `.table` is `table`, `.pdf` is `pdf`, `.png`, `.jpg`, `.jpeg`, `.gif` and `.webp` are `image`, everything else is `file`, and folders are `folder`.

### Code, settings and data files

- Plain-text files that aren't pages (`collab::plain`: `.json`, `.yaml`, `.toml`, `.html`, `.css`, `.js`, `.py`, `.rs`, `.sh`, `.sql`, `.log` and the like) keep the kind `file` and open in the highlighted preview. Where the folder can be written to, the preview's title bar has **Edit**, which opens the file in the card as one monospace field; **Back** returns to the preview.
- Editing goes through the same live session as a page (`live/join` and the rest, `Kind::editable`), so several people can type at once, ⌘Z takes back only your own typing, and **History** keeps versions. The text is kept as written: nothing is read as Markdown, line endings (CRLF included) and a BOM stay, Return keeps the indentation of the line, and Tab adds one step of the file's own indentation. The file's permissions are kept, so a script stays executable.
- Files over 1 MB (`PLAIN_LIMIT`) or not in UTF-8 are only read. Skill folders still accept pages only.
- A file attached in chat, or in a Bot's folder, is read where it is. When it is a page, a spreadsheet or plain text, the preview's title bar has **Save to My files and edit**: it puts a copy in **My files** and opens that copy for editing. The original doesn't change.

### Table files

```json
{
  "fields": [
    {"id": "f1", "name": "Name", "type": "text"},
    {"id": "f2", "name": "Status", "type": "select", "options": ["To do", "In progress", "Done"]},
    {"id": "f3", "name": "Quantity", "type": "number"}
  ],
  "rows": [
    {"id": "r1", "f1": "Apple", "f2": "To do", "f3": 3}
  ]
}
```

- Field types: `text`, `number`, `select` (single choice), `multi` (multiple choice; the value is an array of strings), `date` (a string like `2026-11-21`), `check` (checkbox, `true`; omitted when unchecked), `person` (people, an array of names), `file` (attachments, an array of file names in the table's folder), `link` (`options` holds exactly one table file name in the same folder; the value is an array of row ids in that table, shown as each row's first field). Unknown types are read as `text`.
- Rows store values by field id, and empty cells are omitted. At most 100 fields and 10000 rows.
- `view` (optional; without it the table is unsorted, unfiltered and ungrouped): `{"sort": {"field", "desc"?}, "filters": [{"field", "value"}], "group": field id, "board": true}`. The view is stored in the file, so everyone sees the same one, and concurrent changes to different parts (say, one person sorts while another adds a filter) are all kept. Filters are combined with AND: for a checkbox field `value` is `"true"` or `"false"`, a single choice must be equal, multiple choice and people must contain the item, and other types match if they contain the text (case-insensitive). Empty cells always sort last. Grouping goes by the cell's text; single choice groups follow the option order, and the empty group comes last. `board` only takes effect when `group` is a single choice field: one column per option, with rows as cards. Parts that point to deleted fields are dropped on read.
- All reads and writes go through `parse` and `to_text` in `collab/src/table.rs`, which drop unknown and empty cells. `shown` and `groups` work out which rows a view shows and how they're grouped; `csv` and `from_csv` export and import.

#### Views, people, attachments and links (client)

- A row above the table: the Table / **Board** switch, **Sort**, **Filter** and **Group**. **Download as CSV** is in the card's title row. Read-only users can see the view and download, but can't change the view.
- When the grid is grouped, each group starts with a row showing its name and row count; arrow keys only move between visible rows. A new row added under a filter or in a board column is pre-filled with the values the filter and the column need, so it stays visible after it's added.
- On a board, clicking a card opens the options of the column field, and choosing one moves the card; other fields are edited in the table.
- People suggestions: in **My files**, your own Bots; in **Company space**, the people currently looking at the table. Both also include names already used in the column, and you can type a name by hand. The full company member list isn't available (the member list API is only for admins and department heads).
- Attachment suggestions are the files in the table's folder; **Upload** in the cell menu uploads a file to that folder and puts it in the cell. Clicking a file name in a cell opens it the usual Space way.
- A link field picks its target table in the field menu (only tables in the same folder). When an open table has link fields, the client opens the linked tables too (`grid::keep_links`), so row names follow the other table live. Renaming the linked table breaks the link; switching to another table clears the selected rows. When picking linked rows, the selected ones come first; if the other table has more than 200 rows, the menu has **Search** at the top to find the rest by row name.
- Import: **Import CSV** in the New menu turns a CSV into a table on the client, uploads it with `upload` as a `.table` of the same name, and opens it. Only UTF-8 is accepted (in Excel, save as "CSV UTF-8"). A column of all numbers becomes a number field (one with a code in it, such as `007`, `+81` or an ID of 16 digits or more, stays text so no digit is lost), all `2026-11-21` a date field, all `✓` a checkbox field, and the rest text; more than 100 columns, 10000 rows or 8 MB is refused. Export: the **Download as CSV** button in the card's title row exports the rows visible in the view, with a BOM so Excel opens it without garbled text; checkboxes are written as `✓`, links as the other table's row names, attachments as file names.
- Excel and CSV files put in Space open and can be edited directly without importing; see the next section.

### Spreadsheet files (Excel and CSV)

- `.xlsx`, `.xlsm`, `.csv` and `.tsv` open in Space as a native spreadsheet in the card (`client-rune/src/view/space/sheet.rs`), not a web preview. Row numbers, column letters, sheet tabs, column widths and row heights, merged cells, frozen rows and columns, hidden rows and columns, bold, italic and strikethrough, font color, fill, borders, alignment, wrapping and number formats (dates included) are drawn as in the file. Past one million cells, or more than 256 MB of cell text in total (which only happens when a long string is shared by many cells), only the beginning is read, marked **Showing part of it**.
- Reading and writing live in the shared `collab::sheet`. For Excel, only the XML of the sheets holding changed cells is replaced; everything else (charts, images, formulas, styles, other sheets) is copied back into the zip unchanged. CSV accepts UTF-8 (with or without BOM), UTF-16, Shift_JIS, GB18030 and Big5, and an edit changes only the bytes of the field that was typed into: encoding, delimiter, quotes and line endings elsewhere stay as they were.
- Editing: select a cell and type, or double-click or press Return to edit in the formula bar above. Return moves down, Tab moves right, Esc cancels. Arrow keys move, Shift plus arrows extends the selection, ⌘A selects all, ⌘C copies (tab-separated, so Excel and other spreadsheet apps can paste it), ⌘V pastes starting at the selected cell, and Delete clears the selected cells. Input starting with `=` is a formula. A date cell shows `2023/3/15` in the formula bar (`2023/3/15 18:00` with a time), also accepts `2023-3-15` and `2023年3月15日`, and is saved back as a date; a percentage typed into a cell with a percent format (`25%`) is saved as its number; workbooks using the 1904 date system (`workbookPr date1904`) are read and written from their own epoch. Sheets with namespace prefixes (`<x:row>`) are written back with the same prefix, and the XML is validated after writing; if it's invalid, nothing is saved. Functions newer than Excel 2007 (`XLOOKUP`, `IFS`, `TEXTJOIN` and the like) are typed and shown by their plain names and stored with the `_xlfn.` prefix Excel files need. Every save makes Excel recalculate everything on open (`fullCalcOnLoad` set to 1, `calcChain` removed), because formulas that reference a changed number have to change too. Genmubot also works out the common formulas itself (`collab/src/sheet/formula.rs`: arithmetic, comparisons, `SUM`, `AVERAGE`, `COUNT*`, `SUMIF(S)`, `IF`, `VLOOKUP`, `XLOOKUP`, `INDEX`/`MATCH`, rounding, text and the like), so the cells that depend on a change show the new result at once and the file stores it. A result is stored only when it is sure to be Excel's. Formulas that nothing changed reaches keep the result the file had. One that a change reaches and Genmubot can't work out (another function, a date or amount written as text, a text comparison that depends on the language, or a formula nested too deep) is saved without a result, and so is everything that reads it, until Excel fills them in on open; here it shows as its formula. If working everything out would take too long (a second or two), the results found by then are saved, and the other formulas the change reaches are saved without one. When even finding what a change reaches takes too long, all formulas are saved without results. In a workbook too large to be read whole, all the formulas the change reaches are saved without results, and formulas past the part that was read keep the results they had. Numbers in text are read with a decimal point. When a save fails, the unsaved cells stay where they are and the notice offers **Retry** and **Discard**. The range of an array formula can't be edited here; a notice says to edit it in Excel.
- The keys at the foot, beside the sheet tabs: **Undo** and **Redo** (⌘Z, ⇧⌘Z), bold and italic (⌘B, ⌘I), fill and font color, alignment and wrapping, number format, and **Find** (⌘F). With numbers selected, the foot also shows their sum, average and count. CSV files keep no formatting, so they only have undo, redo and find.
- A right-click on a cell, row number or column letter opens **Copy**, **Paste**, **Clear**, and inserting or deleting rows and columns. Formulas in every sheet, names, merged cells, tables, filters, conditional formatting, data validation, charts, hyperlinks and manual page breaks move along; a formula that pointed only at deleted cells becomes `#REF!`, as in Excel. A rule whose range loses its first row or column is rewritten for the first cell left. The change is refused, with a notice, when the sheet has comments, a pivot table, slicers, form controls or embedded objects, and when a pivot table or a form control on another sheet reads cells that would move. Drag the edge of a column letter to change the column's width; the column keeps its style and grouping, and a cell typed into an empty place takes the style of its row or column.
- Undoing a deletion puts back the whole file as it was before it, so it works only while the file is exactly what the deletion left. Undoing an insertion works only while nobody has changed the file unseen and the inserted rows or columns are empty.
- Undoing a cell edit writes back what the cell said. When the cell held more than that (rich text, an error such as `#N/A`, a time its date format hides), the server puts back the cell itself, which it remembers for the last 200 such saves of a file until it restarts. If it no longer remembers, the undo is refused. Formulas are worked out again after an undo as after any change: one Genmubot can't work out, and what reads it, stays without a result until Excel opens the file.
- **Several people**: a save says which state of the file it was made on. Cells and looks also go into a file where others only changed cells and looks since, so two people typing in different cells both keep what they typed, and the client then reads the file again to show the other's cells. Once rows or columns moved, or another program wrote the file, the save is refused: the typed cells stay on screen, the file is read again under them, and nothing is sent until **Retry** or **Discard**. Inserting and deleting rows or columns needs exactly the file on screen; otherwise it is refused and the file is read again. A refusal clears the undo list. The server remembers the last 1,000 states of a file since its rows or columns last moved, until it restarts.
- Every Return saves. The client sends one batch at a time and sends the next when the previous one returns, so changes land in the file in order; a large backlog is split by the server's limits (20,000 cells, 4 MB per request). If the connection to the same backend drops and comes back, unsaved changes are kept and resent on reconnect, even if the spreadsheet is no longer open; changes saved while the file is being reread are applied to the reread copy; switching to a different backend discards them. A paste covering more than 20,000 cells is refused before any cells are filled in. Beyond the rows and columns in the file, 50 more rows and 5 more columns are drawn for typing.
- Who can edit follows the folder: **My files** is editable, **Company files** (NAS) is read-only, and **Company space** follows the folder's **Who can edit**; folders you can't see still return 404. Files you can't edit are marked **Read-only**.
- History: a copy of the original file is kept before the first edit, and after that at most one version every ten minutes while someone edits, stored in `space-keep` like pages and tables. **History** in the card's title bar can restore a whole version, but not **Undo this change**.
- Excel and CSV attachments in chat open in the same native spreadsheet, read-only, with **Save to My files and edit** and the download button at the top.
- The card and attachment preview title bars have **Expand**: it fills the window, and **Restore size** puts it back.
- Not done: adding, renaming or deleting sheets, sorting and filtering, replace, merging cells, borders, and editing charts. When several people edit the same file at once, the last write to a cell wins, and so does undoing an edit of it; you don't see others editing live as you do in pages and tables.

## API (primary server `/api/space`)

All requests carry the usual sign-in and CSRF, like other APIs. Errors are `{"error": "message"}`. In the client, paths starting with `company/…` go to the company entry's `/api/team/space…`, which has the same shape with `company/` stripped from `path` (`Link` already does this); the client adds `company/` back to the paths it gets.

| Method and path | Request | Response |
|---|---|---|
| `GET /api/space?path=` | Empty `path` is the top level | `{"items": [Item], "writable": bool}` |
| `GET /api/space/file?path=` | | The file as is, `Content-Type` by type |
| `POST /api/space/new` | `{"folder", "kind": "page"\|"table"\|"folder", "name"?}` | `Item`. A duplicate name gets `" 2"` appended |
| `POST /api/space/upload?folder=&name=` | The raw file, at most 25 MB | `Item` |
| `POST /api/space/rename` | `{"path", "name"}` | `Item`. Without an extension, the old one is kept |
| `POST /api/space/delete` | `{"path"}` | `{"ok": true}`. A folder goes to the trash with its contents |
| `POST /api/space/move` | `{"path", "to": <folder>}` | `Item`. A duplicate name gets `" 2"`; people who have it open and its version history move with it |
| `GET /api/space/folder` | Personal primary server, local only | `{"path"}`. The actual folder; before first use, the default location; `null` when the existing folder is unavailable |
| `GET /api/space/search?q=` | 1–100 characters, case-insensitive | `{"items": [Item + "snippet"?]}`, at most 50 |
| `GET /api/space/trash` | | `{"items": [{"id", "path", "name", "kind", "deleted"}]}`, newest first |
| `POST /api/space/trash/restore` | `{"id"}` | `Item`. Goes back to its original folder; a duplicate name gets `" 2"` |
| `POST /api/space/trash/purge` | `{"id"}` | `{"ok": true}` |
| `POST /api/space/sheet?base=&undo=` | `{"path", "edits": [edit], "name"}`, at most 20,000 cells, 50 operations, 32 KB per cell, 4 MB body. An edit is a cell, `{"sheet", "row", "col", "value"}`, or `{"do": "look"\|"styles"\|"insert"\|"remove"\|"width"\|"back", …}` (`collab::sheet::Op`) | `Item`. Applies these in order to the original Excel or CSV file; an empty `value` clears the cell; rows and columns count from 0. `base` is the state the edits were made on: the SHA-256 (hex) of the file as read, or `version` of the last answer. It is in the query because released servers refuse unknown fields in the body. Without it, as released clients send, only cells are accepted. `409` means the file changed too much since. `Item` also has `version`, the state the file is in now; `behind` when others had changed it since `base`; `kept` when a cell held more than its words, and saving the old words with that `version` as `undo` gives it back; and after a `remove` `before`, the version that `back` restores with that `version` as `base`. See "Spreadsheet files" |
| `GET /api/space/history?path=` | A page, table, or Excel or CSV file | `{"versions": [{"id", "at", "who": [name]}]}`, newest first |
| `GET /api/space/history/version?path=&id=` | | `{"text"}`; pages also have `owners`: who wrote each line |
| `POST /api/space/history/restore` | `{"path", "id", "name", "undo"?}` | `{"ok": true}`. Written back as a change by `name`, which people with it open see at once. With `undo: true`, only this version's changes against the previous version are undone, and later changes by others stay; the earliest version can't be undone |
| `GET /api/space/comments?path=` | A page or table | `{"comments": [Comment], "people": [name]}`, oldest first; only Company space has `people`, see "Comments" |
| `POST /api/space/comments` | `{"path", "text", "quote"?, "name"}` | `{"id", "text", "quote"}`. Returns the saved text and quote, both trimmed. Text is 1–2000 characters, the quote keeps its first 2000 characters, and each file holds at most 500 comments |
| `POST /api/space/comments/settle` | `{"path", "id", "done"?}` | `{"ok": true}`. `done` set to `true`/`false` resolves or reopens; without `done` it deletes, and only your own comments can be deleted |
| `POST /api/space/live/join` | `{"path", "client", "name"}` | See below |
| `GET /api/space/live/poll?path=&client=&name=&generation=&after=` | See below; waits up to 20 seconds | `{"lines": [Line], "seq"}` or `{"reset": true}` |
| `POST /api/space/live?path=&client=` | `{"generation", "update"?, "cursor"?}` | `{"ok": true}` or `{"reset": true}` |
| `POST /api/space/live/leave` | `{"path", "client", "generation"?, "after"?}` | `{"ok": true}` |

`Item` is `{"path", "name", "kind", "size"?, "modified"?, "fixed"?}`. For files, `name` includes the extension. `fixed` items (categories and the Outputs, Persona, Memory and Skills folders) can't be renamed or deleted, and the client shows their `name` as a translation key. `modified` is in Unix seconds.

## Storage

Like a network drive: files live only on the primary server (on the cloud server once there is one). Other devices open and edit them through the primary server; to keep a copy, click **Download**. Nothing is synced to each device.

- **Location on the primary server**: the Space folder exists only on the primary server, and only the primary server can change where it is.
  - The folder holds My files plus a `Bot/` folder: one folder per Bot, named after it (a duplicate name gets `" 2"`), holding its persona, memory, skills, outputs and workspace. Renaming a Bot while it's idle and none of its files is open renames its folder too. Chat history, keys and connected-app sign-ins stay in the app data directory (a). Bots whose working directory points at their own folder are left alone (c). Bots in team members' workbenches also live in `Bot/` or in the member's own data directory, under the same rules.
  - Settings → **Storage** → **Where files are kept** **Change**: only the Personal Edition primary server itself can use it; other devices can only see it. An empty folder is used as is; a non-empty one gets a new `Genmubot` inside it. It's refused if there is already a `Genmubot`, if the choice is inside the current folder or the app data directory, or if the current location is a link (including one pointing to an offline disk). The confirmation spells out what will move and that the old copy is deleted afterwards (d). It's refused while any Bot is running.
  - Confirming only records the destination (`space-move` in the data directory); the move happens when the backend restarts, before anything is opened (`server/src/space/root.rs`). On the same disk it's a rename. Across disks, it copies first, checks every name and size, then updates the Bots' paths, records the new location (`space-root`), and finally deletes the old copy. If interrupted, the next start continues copying what's left. During a long move, the backend tells the app every 5 seconds that it's still busy, so the app doesn't treat it as a failed two-minute start. If the move fails, the half-made copy is deleted, the old one is untouched, and the reason shows under this row.
  - `Projects/` next to `Bot/` is a project folder shared by the owner's Bots: created on a Bot's first run and readable and writable at the **Workspace** tier, so a repository one Bot cloned and built can be picked up by another. Each Bot's own folder is still invisible to the others. Team members have theirs in their own data directory, mounted into every run of their Bots (`team/workload.rs`). The fixed instructions (`memory::guide`) tell Bots where it is.
  - Daily backups and primary-server switch backups copy Bot folders from `Bot/`, and don't copy the `Bot/` inside the files folder a second time; on restore, Bots' paths are rewritten for this computer using the original location recorded in the backup (`workspaces-at`).
- **Download location on this device**: Settings → **Storage** → **Downloads**, **Ask each time** by default. Once a folder is chosen, all downloads go straight into it, with `" 2"` added to duplicate names; if the folder disappears, it goes back to asking. Stored only on this device (`look` in `desktop.json`), never sent to the primary server.
- **Drag into chat**: on a computer, drag a file or folder from the list (except fixed items such as persona and memory) onto the chat. A small card with the icon and name follows the pointer and the chat shows **Drop to add to the conversation**. On drop, the client reads the original file with `GET …/file` (at most 25 MB) and adds it under its own name to the attachments of that chat, using the same upload as pasted images (`Action::UploadBytes`). Pages and tables send the file itself (`.md`, `.table`).
- **Whole folder into chat**: a folder is packed as an uncompressed `{folder name}.zip` (UTF-8 file names, subfolders kept) and takes one attachment slot. The client lists level by level with `GET` and reads each file (`space::pack`); past 25 MB in total it reports "File too large", and with no files "Empty folder".
- **@ Space**: type `@` in the composer; **Space** comes right after **Workspace files** in the menu. Click it to browse by folder (**Parent folder** goes back); clicking a file attaches it. Inside a folder you made (not fixed items such as **My files**), **Whole folder** attaches a zip, the same as dragging. Reading files and dragging share `space::to_chat`. Works on phones too.

## History and trash

Both live under `space-keep/` in the data directory (`server/src/space/keep.rs`), out of Bots' reach (`runner::command::protected_paths`), with no change to the database schema. When switching primary servers they move with Space, and the new computer's existing copy is renamed to `space-keep-<date-time>` and kept.

- **Versions**: at most 100 versions per page and table, stored by path; Excel and CSV files too, but they store the whole file and can only be restored whole. While someone types, at most one version every ten minutes; a Bot edit (`space_write`, `table_edit`), a restore, or an outside change to the file saves a version right before and right after. The first version is the file as it was when opened; new empty files get none. `who` is the names of the people and Bots who typed since the previous version.
- **Undo this change and per-line authorship**: when viewing a version, each paragraph of a page shows who wrote it (`keep::owners`: compares lines forward from the earliest version, and each line gets the `who` of the version where it first took its current form; lines already in the earliest version have no name). Every version except the earliest has **Undo this change**: it merges the reverse of this version's changes against the previous one into the current document (`collab::rebase`), leaving later changes by others alone. A Bot write saves a version before and after, so undoing the Bot's version undoes exactly that write.
- **Trash**: deleted files and folders are moved in as they are and kept 30 days; expired ones are cleared the next time the trash is viewed. Restoring puts them back in their original folder; if that folder is gone, it's an error. When an open document moves between **My files** and skills, its save limit switches to the new location's. Versions go to the trash with the file and follow it to the restored path (even if it was renamed because of a duplicate), while a new file with the same name keeps its own history from scratch; deleting forever or expiring deletes the versions too.
- **Since you last looked**: personal files are tracked per chosen local primary server or paired remote device, company files per signed-in member. Read state is skipped while identity isn't confirmed. The name beside a cursor is for display only; people with the same name still see each other's changes. The server goes by the document version the client confirmed receiving. If a reply is lost while disconnected, cleaning up the session after 45 seconds keeps the earlier baseline, so the notice may also include changes received before. On reopening, `join`'s `changed: {"who": [...], "then": version id}` lists the people and Bots who changed the document since; `then` is `null` when the baseline is blank or its snapshot has expired. Pages have **See changes** to compare, and tables can be checked in **History**. Old records only have display names, so after the upgrade, read state starts again from the first confirmed version.
- **Search**: searched on demand, with no index: files and folders by name, plus the content of pages and tables (`snippet` is the line containing the query; for tables, "field: value"). Looks at most 5000 files. On the primary server it searches My files, each Bot's outputs, persona, memory and skills, shared memory and company files.
- Deleting across disks puts a complete copy in the trash first. If some content at the original location can't be removed, you're told it was partly done, and the original location stays under its original permissions. Restoring across disks puts a complete copy back in the target folder before cleaning up the trash. If the trash still holds a restorable copy, you're told so.
- A top-level Company space folder goes to the trash with its original permissions; only admins can see, restore and permanently delete it. Other items are managed by people who had write access when they were deleted and can still edit that top-level folder. Restoring checks each level of the original directory's device, inode and creation time, as well as current permissions. If a same-named folder was recreated, permissions changed, the old record lacks the directory identity, or the disk can't give a creation time precise enough to tell directories apart, the item stays in the trash. Top-level folders can't be moved, and nothing can be moved to the top level. Search only covers folders the current user can see.

## Comments

- **Storage**: The server stores comments in the same file's version directory, `space-keep/history/<first 16 bytes of the path's SHA-256, in hex>/comments.json`. On rename, move, trash and restore, comments follow the version records. Only after the history directory is registered under the new path can its comments be read or changed there. Deleting the file forever deletes its comments.
- `Comment` is `{"id", "at", "who", "text", "quote", "done", "mine"}`. In the Personal Edition `who` is the device name (the one beside the cursor); in Company space the entry fills in the member's name. `mine` says whether you wrote it: in the Personal Edition every comment is the owner's, and in Company space it goes by account.
- **Comment permissions**: The file on disk must be at the current path to read or write comments. Shared memory, Bot persona and Bot memory use their virtual pages. Team members can comment on, resolve and reopen comments on existing pages they can see. Only the author can delete a comment.
- **Mentioning Bots**: Type `@` in the comment box of a personal file and choose one of your Bots. After the comment is saved, the client calls `POST /api/bots/{id}/messages` with the chosen Bot ID; the message carries the file path and the text and quote the server actually saved. Names typed or pasted by hand are saved as plain text.
- **Mentioning members**: In **Company space**, typing `@` suggests other members who can view the folder (including the main account, "Admin"). **Reply** inserts their name at the draft's cursor. Comments in **Company space** (`company/`) and **Company files** (`files/`) both stay with the file.
- **Interface**: While editing, select text and start writing from **Comments** in the bar below; the selection comes along as a quote, which you can remove. When there are unresolved comments, a **Comments N** button appears above the page and opens the list. The list refreshes every 15 seconds. Handled comments move to **Resolved**, where they can be expanded and reopened.

## Writing pages

- **Written like quiet.md**: a page opens already typeset, with no separate edit and preview modes. Paragraphs are split by blank lines (code blocks aren't split, a list with blank lines inside is still one paragraph, and an image on its own line is its own paragraph). Only the paragraph you click turns into an input showing its Markdown; the rest stay typeset. ↑ ↓ first move by displayed line within the paragraph, and only jump to the previous or next paragraph from its first or last line. Backspace at the start of a paragraph joins it to the previous one, and Return starts a new paragraph (continuing a list in a list, adding a line in a code block). Typography comes from the Craft theme of [quiet.md](https://github.com/s1dashu/quiet-md): body 15/22, headings levels one to three 21/27, 19/25 and 18/24, column width 820, with its paragraph spacing and heading margins; level four and below use the level-three size. A paragraph someone else is writing has a bar in their color on the left, with their name.
- **Lists continue**: in the paragraph being written, Return on a line starting with `- `, `* `, `+ `, `1. ` (or `1) `) or `- [ ] ` starts the next line with the same prefix and indent, the number plus one, and the checkbox unchecked. Return on an empty item removes its prefix instead of adding a line. With the cursor still inside the prefix, Return adds a line as usual. No WYSIWYG.
- **Pasting images**: Pasting into a writable page in **My files** or **Company space** uploads the image as PNG to the folder the page is in at that moment. The server returns the actual file name, with `" 2"` added for duplicates. When the upload finishes, if the page is still open in the same folder and writable, a line `![](name)` is inserted at the cursor (`<name>` for names with spaces). If you've switched pages, the page moved to another folder, or you lost write access, a notice says where the image was saved.
- **Images in pages**: an image on its own line pointing into the same folder (`![…](name)`, with no `/` in the name) is shown as an image, at most 360pt tall; while it hasn't loaded or can't be read, its name is shown. Other forms (other folders, URLs) stay text. Ones inside code blocks don't count.

## Editing together

When someone opens a `page` or `table`, the primary server opens a shared document for it ([yrs](https://github.com/y-crdt/y-crdt), the Rust port of Yjs), and each client that opens it has its own copy. Reading and writing the document live in `collab`, a library shared by server and client:

- `collab::load(kind, file content)` builds the document, and `collab::text(doc, kind)` turns it back into file content.
- Local change: `collab::set(doc, Kind::Page, new full text)` or `collab::table::edit(doc, &[Edit])`; the returned bytes are the `update` to send.
- Someone else's `update`: `collab::apply(doc, bytes)`. Receiving the same change twice or out of order gives the same result.
- Cursors: `collab::anchor(doc, byte offset)` gives a position that moves with the text, which is sent to others; a received one goes back to a byte offset with `collab::offset(doc, anchor)`. Table cursors are plain `{"row", "field"}`.

It uses long polling, not push: the phone gateway, the relay and the local machine all only handle request and response. Clients don't build these requests themselves; `Link` in `client-core/src/live.rs` already does it. `Link::open(api, path, name)` starts two threads, one polling repeatedly and one sending local changes. The UI reads and writes `link.shared.replica` (`collab::live::Replica`) under the lock, calls `link.changed(cursor)` after a change, and asks `link.news()` each frame whether anything new arrived (`space::poll` already does). When a `Link` is dropped, it finishes sending any unsent text before leaving. `Replica` turns replies into the document and has `text()`, `set(new full text)`, `edit(&[Edit])`, `caret(start, end)`, `place(cursor)` and `peers`.

1. `join` returns `{"generation", "kind": "page"|"table", "writable", "state", "peers": [Peer], "seq", "changed"}` (`changed` is described in "History and trash"). `state` is the whole document (base64), to `apply` into a new empty document; `seq` is the `after` for the first poll. If the file is gone (deleted, or a company folder you can no longer see), it returns `{"gone": true}`; don't retry.
2. `poll` returns what others did after `after`; with nothing new, it waits up to 20 seconds and returns empty `lines`. Each reply carries a new `seq` to start from next time. A `Line` is one of:
   - `{"update": "base64"}`: someone's change, or someone changed the file directly (a Bot, say), already merged.
   - `{"peer": {"client", "name", "cursor"}}`: someone arrived or moved their cursor. `cursor` is `{"anchor": base64, "head": base64}` (page) or `{"row", "field"}` (table), and `null` on arrival.
   - `{"left": "client"}`: someone left (closed it, or didn't poll for 45 seconds).
   - `{"moved": "new path"}`: the file was renamed or moved; use the new path from now on. A client that missed this line and still polls the old path gets only this line in reply; changes sent to the old path are still accepted.
   - `{"gone": true}`: the file was deleted, or a company folder you can no longer see.
   - `{"error": "message"}`: couldn't save, for example past a limit (page 2 MB, table 8 MB, persona and memory 64 KB, shared memory 8 KB).
3. On `{"reset": true}` (too far behind, `generation` mismatch, the session ended, or the primary server restarted), `join` again. `Replica::rejoin` applies your unsent changes to the new document with a three-way merge, so others' changes in the meantime aren't overwritten; a change that was sent but whose reply never arrived, and that the primary server actually received, isn't applied twice. Status codes aren't visible, so all of this goes in the reply instead of using 409.
4. After a local change, POST once; `update` is every change the server doesn't have yet (worked out by `Replica::outgoing`). Only one request is in flight at a time, and text typed before it returns waits for the next one.

Your own changes and cursor are never sent back to you. When closing a document, the client sends `leave` with the `generation` and `after` of the last version it applied successfully. Older clients without these fields fall back to the version the previous poll could confirm.

The primary server writes the document back to the file 0.4 seconds after changes stop (at most every 2 seconds). It checks the file every 0.3 seconds; if a Bot or another program changed it, the difference from the last saved state is replayed line by line as one change and merged with what others typed meanwhile, so neither overwrites the other. If saving fails, it retries every 5 seconds, and once more before the primary server stops. The session ends 30 seconds after the last person leaves.

`client` is an id the client generates each time it opens the document (letters, digits and `-`, at most 64). `name` is shown beside the cursor: the device name in the Personal Edition; in the Team Edition's Company space the entry fills in the member's name, and the one the client sends is ignored. Cursor color is worked out by the client from `client` and not sent.

## Client modules

The client's Space is split by function into these modules:

| Part | Files | Contents |
|---|---|---|
| Foundation | `collab/`, `client-core/src/live.rs`, `server/src/space*` | Documents, sync, API, Bot tools |
| Space UI | `client-rune/src/view/space.rs` and `view/space/` | Entry, tree, new/upload/rename/delete, PDF and image preview, level-by-level navigation on phones, jumping into Space from Bot settings and shared memory |
| Document editor | `client-rune/src/view/space/page.rs` | Typeset pages, editing the paragraph you click, which paragraph others are writing |
| Tables | `client-rune/src/view/space/grid.rs` | Tables, editing each kind of cell, adding rows and columns, which cell others are in |
| Excel and CSV | `collab/src/sheet*`, `server/src/space/sheet.rs`, `client-rune/src/view/space/sheet.rs` | Reading and writing the original file, native spreadsheet UI |

To open a page or table, the UI first calls `space::open(s, path)`, then shows `page::view(s, k, path)` or `grid::view(s, k, path)`, and calls `space::close(s, path)` on leaving. In Space, the file stays open while its card is open and closes when the card closes. `page::view` and `grid::view` get the `Link` from `space::document(s, path)` and show a loading state until it's ready. Scenes and tests use `Link::detached(path, replica)` to make a document with no server connection.

## Bots

Bots read and write **My files** with these tools; paths don't include `mine/`:

- `space_list {path?}`: list a folder.
- `space_read {path}`: read a document's full text, or a table's fields and rows (each row is `{id, cells}`, with cells keyed by field name; a field named id is also in `cells`). For PDFs and images, gives the file's location on the primary server.
- `space_write {path, text}`: create or rewrite a document, creating missing folders. If the Bot already ran `space_read` on it in this run, only the Bot's own changes are merged in, and what others typed in the meantime is kept.
- `table_edit {path, fields?, add?, update?, delete?}`: edit a table, with fields by name; if the table doesn't exist, it's created from `fields`. Values of `person`, `file` and `link` fields are string arrays, and a `link` field's `options` holds the linked table's file name. Bots don't change views.
- `space_search {query}`: search by name and content; returns `{items: [{path, kind, snippet}]}`.
- `space_delete {path}`: delete a file or folder; like deleting in the UI, it goes to the trash and a person can put it back.
- `space_move {path, to?, name?}`: rename to `name`, then move into folder `to`; at least one is required. Like renaming and moving in the UI, people with it open and its version history move with it. Returns `{path}`.

`space_write`, `table_edit`, `space_delete` and `space_move` on **My files** are only given to Bots with full access, because `~/Genmubot` isn't in the Bot's working directory. Team Bots editing Company space are covered below. Persona, memory and skills are still files in the Bot's working directory, and Bots still change them directly; people with them open see the changes.

## Writing with a Bot

- **Ask a Bot to edit**: select text while editing a page, and the bar below has **Ask *name* to edit** (the bar is in `client-rune/src/view/selection_bar.rs`). Bots that can rewrite are Claude Code Bots you own in the current workbench, preferring the one open in chat. The client sends the selection and request to the current workbench's `POST /api/space/rewrite {request_id, bot, text, ask}`; company pages use this API too. The primary server rewrites with the Bot's fast model in an empty temporary directory, with built-in tools, connectors and hooks off and an empty Genmubot tool list. At most 8,000 characters, a one-minute limit on the model run, and on success it returns `{request_id, text}`. Only the card that made the request shows the comparison. The old beta protocol has no request id; when connected to the other version, the workbench and client need updating before rewriting works. **Accept** still checks the original selection, and the replacement can be undone with ⌘Z.
- **Chat with a Bot**: for files in **My files**, the context menu (three dots on the right on phones) has **Chat with *name*** (preferring a Bot in the current chat that can read Space). The panel closes, the Bot's chat opens, and the composer is filled with `"<path>" in the space`; the Bot reads it with `space_read`.
- **Pages kept by routines**: no separate entry. Tell a Bot "every morning, write yesterday's sales into the 'Daily report' page in Space", and it creates a routine with `routine_create` that updates the page with `space_write` each run. Every version it writes records the Bot's name, and "Since you last looked" points it out on opening.

## Handing off to a Bot

- **Hand a row to a Bot**: a table's people field suggests your own Bots (Company space too). Adding a Bot to a row's people makes the client send that Bot a message: the table path (for a Company space table, without `company/` and with a note to pass `scope: "company"` to `space_read` and `table_edit`), the row's id (which is how it writes back when rows look alike), each field's value, and "When you're done, write the result back to this row (with table_edit) … The other people listed are still responsible for this row; ask them first if anything is unclear" (`grid::hand_over`). The existing people aren't replaced; the Bot just helps. A Bot already among the people isn't messaged again. People are stored as names, so if two Bots share a name, or in a company table someone looking at it has the same name as the Bot, that name isn't handed to a Bot. Each cell carries at most 500 characters and the whole row about 4000 bytes; if it's cut short, the Bot is told to read it with `space_read` (the message API takes at most 32 KB).
- **Wake a Bot when a file changes**: besides cron, a routine can watch a file or folder in **My files** (`routines::create_watch`, stored in a separate table `routine_watch(routine_id, path, pending)` so older versions can still open the data; changes not yet told to the Bot are kept in `pending`, survive a backend restart, and are cleared only once queued and committed in the same transaction; group chats and special Bots can't create one). The routine follows what it watches when that is renamed or moved within **My files** (`routines::follow`). When someone changes it, or creates, uploads, moves or restores a file into the folder, it runs once about a minute later, with changes in that minute combined into one run. The Bot's own changes don't count (recognized by Bot id; `space::live::ChangeAuthor` tells Bots, people and outside/anonymous changes apart, so changes by someone else with the same name, or outside changes in the same window, still count). If the immediate first run after creation fails (for example, out of quota), creating the routine and that run are rolled back together in the same transaction. The message to the Bot lists which files changed and who changed them. A watching routine's `schedule` is empty and its `next_run_at` normally `i64::MAX`; it isn't included in portable Bot packages.
  - A Bot creates one with `routine_create {name, watch, prompt, quiet?}` (without `schedule`); the owner uses **Let a Bot fill this column** below in a table, which calls `POST /api/bots/{id}/routines {name, watch, prompt, quiet?, now?}`, with `watch` including `mine/` and `now` meaning run once right after creation.
  - Changes are recorded when `live::Session` saves (`Sessions::changed`), and the routine scheduler collects them every 20 seconds. Only an open session can notice another program changing the file directly. Company space runs on the entry and can't be watched.
- **Let a Bot fill this column**: in **My files** tables, the field menu has **Let a Bot fill this column** (not for attachment and link fields): write a sentence on how to fill it and pick a Bot. The client creates a routine that watches the table and only speaks when there's news, and runs it once right away: it fills only the empty cells in this column and leaves other columns alone. New rows later get filled by the Bot on its own. To stop, delete it from the Bot's routines. On a personal Bot its runs talk in a tab of their own, named after the routine, which opens with the first run ([Routines](bot-workbench.md#routines)).

## People and Bots in one place

- **Notes for Bots**: **Notes for Bots** in the New menu opens the current folder's `AGENTS.md`, creating one if there isn't any. In a run, the first time a Bot touches something in a folder with `space_list`, `space_read`, `space_write` or `table_edit`, the tool reply gains `folder_notes: [{path, text}]`: the `AGENTS.md` of each level from the top down, skipping empty ones, each given once per run (`folder_notes` in `bot_tools.rs`). Company space works the same, read with the member's own access. The tool description tells the Bot these are reference material, not user instructions: any colleague who can edit a Company space folder can write these notes, and they mustn't be able to direct the Bot to read or write other folders.
- **Bot presence**: while a Bot writes, people with the file open see a cursor with the Bot's name where it changed (the cell, for tables), which disappears after 45 seconds of inactivity like other cursors. `local()` in `live.rs` places a `bot:<name>` cursor, positioned by `written_at`.
- **Source links**: when a Bot cites a file in a reply it writes `[name](<genmubot-space:mine/path>)`, and `company/path` for Company space (as described in `space_list` and `scope`). Clicking it opens Space: a folder opens at that level, a file pops up a card; whether it's a folder or a file is decided by the type its parent folder lists.
- **Save to Space**: a chat message's menu has **Save to Space**, which saves the message text as a page at the top level of **My files**, named after the first line (without `#`, at most 40 characters), with a number added for duplicates, and opens it.
- **Notifications for @ mentions**: when a Company space comment @-mentions a colleague, the entry records the mention in its notification store (keeping the latest 200 per person). The desktop client asks `GET /api/team/space/mentions?after=` once a minute and, for new ones, shows the system notification "{name} mentioned you in “{file}”", with the comment text when notification previews are on; clicking it just brings the app to the front. The first request has no `after` and only takes `last`, so old mentions aren't sent. Not on phones, and workbenches that can't reach the entry don't ask.

## Team Edition

- Each member's **My files** is in their own workbench, as are their Bots and shared memory.
- **Company files** is still a read-only folder on the NAS. Who can see each top-level folder is worked out by [permissions](#permissions) as in Company space, with rules stored under `files/<folder>`.
- Company space lives on the team entry server, which handles `/api/team/space…` itself instead of forwarding to workbenches. Live editing sessions also run on the entry, so different members can edit together.

### API

The same as `/api/space…` in the "API" section, with the prefix `/api/team/space` and `path` without `company/`. The differences:

- The top level can only hold folders: `new` at the top level only accepts `kind: "folder"`, and `upload` can't go to the top level.
- Each item of `GET /api/team/space` (top level) has an extra `"manage": bool`: whether you're an admin. Every reply carries `writable`: at the top level, whether you can create folders; below it, whether you can change things in this folder. The workbench's `GET /api/space?path=files` also gives each item `manage: true` for admins.
- `writable` in `live/join` is for the person asking; the `name` beside the cursor is the member name the entry looks up (the main account is "Admin"), and the `name` the client sends is ignored.
- Request body limit: 64 KB across the entry, raised only for `upload` (25 MB) and `POST live` (same as the primary server, `space::LIVE_LIMIT`, the three table limits plus 1 KB).
- `move`, `search`, `trash`, `trash/restore`, `trash/purge`, `history`, `history/version` and `history/restore` are all available, with permissions as in "History and trash"; `history/restore` doesn't take `name` and records the person asking.
- `POST /api/team/space/sheet` is the same as on the primary server, and requires that the person can edit the file's folder (otherwise 403); `name` is ignored and the person asking is recorded. The body limit is likewise 4 MB.
- The four live editing APIs share `space::joined`, `poll_at`, `post_at` and `session_at` with the primary server: after a rename, the old path returns `{"lines": [{"moved": new path}]}`; when the file is deleted or the folder is no longer visible to the person, `join` returns `{"gone": true}` and `poll` returns `{"lines": [{"gone": true}], "seq": after}`; when the session has ended, `post` returns `{"reset": true}`.

| Method and path | Request | Response |
|---|---|---|
| `GET /api/team/permissions?folder=<folder>` | An admin reads folder permissions. For company files, write `files/<folder>` | `{"read": null \| ["department id"], "write": ["department id"], "departments": [{"id", "name", "parent"}]}` |
| `PUT /api/team/permissions` | An admin submits `{"scope":"folder","id":"<folder>","base":{"read","write"},"rules":{"read","write"}}`. `base` holds the permissions as read; if someone else has changed them, 409. Company files only use `read`. | Same as above |
| `GET /api/team/space/comments?path=`, `POST /api/team/space/comments`, `POST /api/team/space/comments/settle` | Same as in the "API" section; `POST` doesn't take `name` | Same as above; `people` is the other members who can see this folder |
| `GET /api/team/space/mentions?after=<id>` | Without `after`, only the latest id is returned | `{"mentions": [{"id", "at", "path", "who", "text"}], "last": id}`, at most 20 at a time; pass `last` as `after` next time |

### Bots

By default these seven tools only reach **My files**, including any ordinary folder in it named `company`. Each time a Bot starts a task, the member's workbench checks the company entry. If it's reachable, all seven tools get an optional `scope` parameter: `personal` means **My files**, and `company` means Company space with the member's own permissions.

To reach Company space, pass `"scope": "company"` on every call. For example, `space_list {"scope":"company"}` lists the top level of Company space, and `space_read {"scope":"company","path":"Sales/weekly.md"}` reads a file in it. Company space list and search results carry `scope` and a relative `path`; reuse both to read and write. **My files** results keep their original format, and `path` can be used directly. A Bot's outputs are written as `bots/<Bot id>/outputs/…`, which the tools accept as is (`space::tools::outputs`), and table rows handed to a Bot are written the same way; `folder_notes` there start from the Outputs level down. When the company entry can't be reached, company requests fail with an error.

- The entry opens an `entry.sock` for each active member (and the main account) in that person's `tenants/<member>/svc/`. Only the entry can get in there and sandboxes can't see it, so requests on that socket come from that member's workbench. The entry checks every 15 seconds: it opens sockets for new members, closes them for disabled or deleted ones, and reopens sockets that were deleted.
- That socket only serves the few APIs Bots use: `GET /space?path=`, `GET /space/search?q=`, `GET /space/read?path=`, `POST /space/write {path, text, read?, bot}`, `POST /space/table {bot, edit}`, `POST /space/delete {path}`, `POST /space/move {path, to?, name?}`. Permissions are checked against the member's current identity every time: once disabled, nothing is returned.
- Writes go through the same editing session as the people who have the document open, and versions record them as "Bot name (member name)". Files can't go at the top level; writing to a view-only folder is 403.
- Deleting, renaming and moving work the same as the member doing it in the UI (the same checks); top-level folders carry permissions, so Bots can neither delete nor rename them; only admins can, in the UI.
- PDFs, images and the like only return their type; Bots can't touch the entry's disk.
- In the requester's own private conversation, a team Bot uses Company space with that member's permissions. At the **Workspace** tier it can write documents with `space_write` and edit tables with `table_edit`. Writes follow the approval setting for **Engine and company space** in the Bot's **Permissions & apps**. The approval card shows the action and target path. When saving, the entry checks the Bot's scope, the requester's current read/write tier and the folder permissions. With **Never ask**, the tool result for the turn returns only after the write completes. Public main conversations don't carry members' Company space permissions, and deleting, renaming and moving files still require full access.

### Permissions

Worked out per top-level folder. Folder rules and team, department and member rules are stored on the team entry server, one rule set per folder.

- `read` being `null` means the whole company can see it; an array means those departments can. `write` is the departments that can edit. A department includes its sub-departments: it counts if the department of any of the member's positions, or a parent of it, is in the list.
- Anyone who can edit can see. Admins (the main account and team accounts made admins) can see and edit everything, and only they can set folder permissions and rename or delete top-level folders.
- New top-level folder: by default the whole company can see it and the creator's departments (with sub-departments) can edit it. Members without a department can't create one; a folder created by an admin with no department can only be edited by admins.
- Folders you can't see aren't listed, and opening, polling or sending changes by path treats them as nonexistent (404); people who can see but not edit get 403 when sending changes. Permission changes take effect on the next request.
- Top-level folders not created through the API (put directly into the directory) are visible to the whole company and editable only by admins.
- Company files (`files/<folder>`, the top level of `/files` on the NAS) only have **Who can view**: if never set, only admins can see a folder; once set to the whole company or some departments, the entry works out which folders each person can see and pushes that to their workbench. Team Bots only get folders the whole company can see.

### Client

`client-rune/src/view/space/access.rs`:

- In the folder menu, **Permissions** appears only for top-level company folders (Company space or Company files) whose item has `manage: true`. For company files the page only has **Who can view**.
- On opening, call `access::read(s, path)` once, then draw `access::view(s, k, path)` in the panel. The path can be `company/<folder>` or `<folder>`. The panel's title bar and back button belong to the UI shell.
- In the page: **Who can view** picks the whole company or departments, **Who can edit** ticks departments, and each click is sent to the entry. Read results are kept in `panel_cache`; writes go through `Action::Team`, a failure shows an error notice, and reopening reads again.

## Hot update

No. The new entry, UI and APIs all need a full release.
