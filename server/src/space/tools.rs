//! The Bot tools for My files (docs/space.md), by paths below `mine`. Writes go through the
//! document session, so whoever has the file open sees them merge in, and are saved before the
//! tool returns.
use super::*;
use collab::table::{Edit, Field, Table};

/// `bots/<id>/outputs/…`: a Bot's Outputs, which keeps its own path (a row handed over from a
/// table there names it so).
pub fn outputs_owner(path: &str) -> Option<&str> {
    let mut parts = path.trim().trim_matches('/').split('/');
    let bots = parts.next()?;
    let id = parts.next()?;
    let outputs = parts.next()?;
    (bots == "bots" && !id.is_empty() && outputs == "outputs").then_some(id)
}

pub fn outputs(path: &str) -> bool {
    outputs_owner(path).is_some()
}

pub fn mine(path: &str) -> String {
    let path = path.trim().trim_matches('/');
    if outputs(path) {
        path.into()
    } else if path.is_empty() {
        "mine".into()
    } else {
        format!("mine/{path}")
    }
}

fn below_mine(path: &str) -> String {
    if outputs(path) {
        return path.to_owned();
    }
    path.strip_prefix("mine/").unwrap_or("").to_owned()
}

fn said(error: ApiError) -> String {
    error.1
}

pub fn list(a: &App, path: &str) -> Result<Value, String> {
    let key = mine(path);
    let view = {
        let c = a.read_db();
        SpaceDbView::for_paths(&c, &[&key]).map_err(said)?
    };
    let listing =
        finish_listing(plan_listing_with_view(a, &view, &key).map_err(said)?).map_err(said)?;
    let items: Vec<Value> = listing["items"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| {
            let path = below_mine(item["path"].as_str().unwrap_or(""));
            json!({"path": path, "name": item["name"], "kind": item["kind"]})
        })
        .collect();
    Ok(json!({"items": items}))
}

/// A table as a Bot reads it: fields and cells by name, each row's id beside its cells, where
/// a field named `id` can't take its place.
pub fn by_name(table: &Table) -> Value {
    let rows: Vec<Value> = table
        .rows
        .iter()
        .map(|row| {
            let mut cells = serde_json::Map::new();
            for field in &table.fields {
                if let Some(value) = row.cells.get(&field.id) {
                    cells.insert(field.name.clone(), value.clone());
                }
            }
            json!({"id": row.id, "cells": cells})
        })
        .collect();
    let fields: Vec<Value> = table
        .fields
        .iter()
        .map(|f| {
            let mut field = json!({"name": f.name, "type": f.kind});
            if !f.options.is_empty() {
                field["options"] = f.options.clone().into();
            }
            field
        })
        .collect();
    json!({"fields": fields, "rows": rows})
}

pub fn find(a: &App, query: &str) -> Result<Value, String> {
    let mut search = search::Search::new(query).map_err(said)?;
    search.mine(&a.space.root, "");
    let items: Vec<Value> = search
        .found()
        .into_iter()
        .map(|item| json!({"path": item["path"], "kind": item["kind"], "snippet": item["snippet"]}))
        .collect();
    Ok(json!({"items": items}))
}

pub fn delete(a: &App, path: &str) -> Result<Value, String> {
    let (file, key) = movable(a, &a.read_db(), &mine(path)).map_err(said)?;
    let _ = delete_file(&a.space.live, &file, &key, Value::Null).map_err(said)?;
    Ok(json!({"deleted": below_mine(&key)}))
}

/// The file or folder at `path` renamed to `name`, then moved into the folder `to`.
#[cfg(test)]
pub fn moved(a: &App, path: &str, to: Option<&str>, name: Option<&str>) -> Result<Value, String> {
    moved_by(a, path, to, name, live::ChangeAuthor::Other)
}

/// Renames `path` to `name` and/or moves it into `to` on behalf of `who`; a Bot that moves what
/// its routine watches does not wake that routine.
pub fn moved_by(
    a: &App,
    path: &str,
    to: Option<&str>,
    name: Option<&str>,
    who: live::ChangeAuthor,
) -> Result<Value, String> {
    if to.is_none() && name.is_none() {
        return Err("给出 to 或 name".into());
    }
    let mut key = mine(path);
    if let Some(name) = name {
        let renamed = rename_at(a, &a.db.lock().unwrap(), &key, name).map_err(said)?;
        key = renamed["path"].as_str().unwrap_or_default().to_owned();
    }
    if let Some(to) = to {
        // Renamed already: the error says where it is now, for the Bot to go on from there.
        let failed = |error: ApiError| match name {
            Some(_) => format!("已改名为 {}，但没能移动：{}", below_mine(&key), error.1),
            None => error.1,
        };
        let ((file, from), (dir, prefix, skills)) = {
            let c = a.db.lock().unwrap();
            (
                movable(a, &c, &key).map_err(failed)?,
                writable_folder(a, &c, &mine(to)).map_err(failed)?,
            )
        };
        let moved = move_into(a, &file, &from, (&dir, &prefix, skills)).map_err(failed)?;
        key = moved["path"].as_str().unwrap_or_default().to_owned();
        if key.starts_with("mine/") {
            a.space.live.touched_by(&key, who);
        }
    }
    Ok(json!({"path": below_mine(&key)}))
}

/// A page or table formatted for Bot space-read tools.
pub fn bot_doc(kind: Kind, text: &str) -> Result<Value, String> {
    match kind {
        Kind::Page => Ok(json!({"text": text})),
        Kind::Table => Ok(by_name(&collab::table::parse(text)?)),
    }
}

pub fn read(a: &App, path: &str) -> Result<Value, String> {
    let key = mine(path);
    let place = place(a, &a.read_db(), &key).map_err(said)?;
    let Place::Mine(file, depth) = place else {
        return Err("找不到这份资料".into());
    };
    let name = file_name(&file);
    if depth == 0 || workspace_fs::metadata_no_follow(&file).map_or(true, |m| !m.is_file()) {
        return Err("这不是文件，用 space_list 看文件夹".into());
    }
    // An open document may hold what was typed in the last moment.
    let text = read_open_text(&a.space.live, &key, &file);
    match (Kind::of(&name), text) {
        (Some(kind), Some(text)) => bot_doc(kind, &text),
        _ => Ok(json!({"kind": kind_name(&name, false), "file": file.display().to_string()})),
    }
}

pub async fn file_checksum(a: &App, path: &str) -> Result<String, String> {
    let given = FsPath::new(path);
    let path = if given.is_absolute() {
        given
            .strip_prefix(&a.space.root)
            .ok()
            .and_then(FsPath::to_str)
            .ok_or_else(|| said(not_found()))?
            .replace(std::path::MAIN_SEPARATOR, "/")
    } else {
        path.to_owned()
    };
    let found = place(a, &a.read_db(), &mine(&path)).map_err(said)?;
    let Place::Mine(file, 1..) = found else {
        return Err(said(not_found()));
    };
    tokio::task::spawn_blocking(move || {
        // It is opened through no link at all, and in the Personal Edition the files folder itself
        // may be one. `under` let none through below it.
        let file = if workspace_fs::shared_fs() {
            file
        } else {
            file.canonicalize().unwrap_or(file)
        };
        crate::attachments::file_checksum(&file)
    })
    .await
    .map_err(|_| said(not_found()))?
    .map_err(said)
}

/// Opens the document for `path`, making an empty file first when there is none, and whether it
/// was made.
fn session(a: &App, key: &str) -> Result<(Arc<live::Session>, bool), String> {
    let (document, made) = {
        let c = a.db.lock().unwrap();
        not_returning(a, &c, key).map_err(said)?;
        match place(a, &c, key).map_err(said)? {
            Place::Mine(file, depth) if depth > 0 => {
                let made = workspace_fs::metadata_no_follow(&file).is_err();
                if made {
                    let parent = file.parent().ok_or("找不到这份资料")?;
                    make_dir(parent).map_err(said)?;
                    write_new(&file, b"").map_err(said)?;
                }
                (document(a, &c, key).map_err(said)?, made)
            }
            _ => return Err("只能写我的资料里的文件".into()),
        }
    };
    let (key, kind, store, writable) = document;
    let session = a.space.live.open(&key, kind, store, writable, &a.db);
    Ok((session.map_err(said)?, made))
}

/// Writes the page at `path` to say `text`. With `read`, what the Bot read there before, only
/// its own changes since go in, and what others typed meanwhile stays.
pub fn write(
    a: &App,
    path: &str,
    text: &str,
    read: Option<&str>,
    who: impl Into<live::LocalAuthor>,
) -> Result<Value, String> {
    let key = mine(path);
    if Kind::of(&key) != Some(Kind::Page) {
        return Err("文档要以 .md 结尾".into());
    }
    if text.len() > PAGE_LIMIT {
        return Err(format!("太长了，最多 {} KB", PAGE_LIMIT / 1024));
    }
    let (session, made) = session(a, &key)?;
    write_into(&session, made, text, read, who)?;
    Ok(json!({"saved": below_mine(&key)}))
}

/// What `write` does to an open page, here and in the company space.
pub fn write_into(
    session: &live::Session,
    made: bool,
    text: &str,
    read: Option<&str>,
    who: impl Into<live::LocalAuthor>,
) -> Result<(), String> {
    if text.len() > PAGE_LIMIT {
        return Err(format!("太长了，最多 {} KB", PAGE_LIMIT / 1024));
    }
    session.local(who, |doc| match read.filter(|_| !made) {
        Some(read) => collab::rebase(Kind::Page, read, text, doc),
        None => collab::set(doc, Kind::Page, text),
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TableEdit {
    pub path: String,
    #[serde(default)]
    fields: Vec<FieldSpec>,
    #[serde(default)]
    add: Vec<serde_json::Map<String, Value>>,
    #[serde(default)]
    update: Vec<RowUpdate>,
    #[serde(default)]
    delete: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FieldSpec {
    name: String,
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    options: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RowUpdate {
    id: String,
    values: serde_json::Map<String, Value>,
}

pub fn table_edit(
    a: &App,
    arguments: Value,
    who: impl Into<live::LocalAuthor>,
) -> Result<Value, String> {
    let edit = TableEdit::parse(arguments)?;
    let key = mine(&edit.path);
    let (session, made) = session(a, &key)?;
    let added = edit.apply(&session, who).inspect_err(|_| {
        // Nothing went in, so the blank file made for it goes again.
        if made {
            // Not in the `if let`: the database would stay locked while the file goes.
            let place = place(a, &a.read_db(), &key);
            if let Ok(Place::Mine(file, _)) = place {
                let _ = a.space.live.delete(&key, || {
                    let file = workspace_fs::PinnedPath::entry(&file)?;
                    match file.as_path().symlink_metadata()?.len() {
                        0 => std::fs::remove_file(file.as_path()),
                        _ => Ok(()),
                    }
                });
            }
        }
    })?;
    Ok(json!({"saved": below_mine(&key), "added": added}))
}

impl TableEdit {
    pub fn parse(arguments: Value) -> Result<TableEdit, String> {
        let edit: TableEdit =
            serde_json::from_value(arguments).map_err(|e| format!("Invalid arguments: {e}"))?;
        if Kind::of(&edit.path) != Some(Kind::Table) {
            return Err("表格要以 .table 结尾".into());
        }
        Ok(edit)
    }

    /// The change made to an open table, here and in the company space; the ids of rows added.
    pub fn apply(
        &self,
        session: &live::Session,
        who: impl Into<live::LocalAuthor>,
    ) -> Result<Vec<String>, String> {
        let edit = self;
        let mut added = Vec::new();
        session.local(who, |doc| {
        let table = collab::table::read(doc);
        if table.rows.len() + edit.add.len() > collab::table::ROW_LIMIT {
            return Err(format!("表格最多 {} 行", collab::table::ROW_LIMIT));
        }
        let mut edits = Vec::new();
        let mut fields = table.fields;
        for spec in &edit.fields {
            let name = spec.name.trim();
            if name.is_empty() {
                continue;
            }
            let field = match fields.iter_mut().find(|f| f.name == name) {
                Some(field) => field,
                None => {
                    fields.push(Field {
                        id: collab::table::new_id('f'),
                        name: name.to_owned(),
                        kind: "text".into(),
                        options: Vec::new(),
                    });
                    fields.last_mut().expect("just pushed")
                }
            };
            if let Some(kind) = &spec.kind {
                field.kind = kind.clone();
            }
            if let Some(options) = &spec.options {
                field.options = options.clone();
            }
            edits.push(Edit::PutField(field.clone()));
        }
        if fields.len() > collab::table::FIELD_LIMIT {
            return Err(format!("表格最多 {} 列", collab::table::FIELD_LIMIT));
        }
        let cells = |values: &serde_json::Map<String, Value>| -> Result<serde_json::Map<String, Value>, String> {
            values
                .iter()
                .map(|(name, value)| {
                    let field = fields.iter().find(|f| &f.name == name).ok_or_else(|| format!("表格里没有「{name}」这一列，先在 fields 里加上"))?;
                    // Clearing is null, false, "" or []; anything else has to fit the column.
                    let clears = matches!(value, Value::Null | Value::Bool(false))
                        || value.as_str() == Some("")
                        || value.as_array().is_some_and(Vec::is_empty);
                    if !clears && collab::table::cell(field, value.clone()).is_none() {
                        return Err(format!("「{name}」这一列放不下 {value}"));
                    }
                    Ok((field.id.clone(), value.clone()))
                })
                .collect()
        };
        for values in &edit.add {
            let id = collab::table::new_id('r');
            edits.push(Edit::AddRow {
                id: id.clone(),
                cells: cells(values)?,
            });
            added.push(id);
        }
        let mut row_ids = std::collections::HashSet::new();
        if !edit.update.is_empty() {
            row_ids.extend(table.rows.iter().map(|row| row.id.as_str()));
        }
        for update in &edit.update {
            if !row_ids.contains(update.id.as_str()) {
                return Err(format!("没有 id 是 {} 的行", update.id));
            }
            for (field, value) in cells(&update.values)? {
                edits.push(Edit::Cell {
                    row: update.id.clone(),
                    field,
                    value: Some(value).filter(|v| !v.is_null()),
                });
            }
        }
        edits.extend(edit.delete.iter().cloned().map(Edit::DeleteRow));
        Ok(collab::table::edit(doc, &edits))
    })?;
        Ok(added)
    }
}
