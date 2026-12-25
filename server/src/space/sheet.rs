//! Excel and CSV files edited where they are, like a network drive's office editor
//! (docs/space.md): the cells someone typed are written into the file itself, and
//! everything else in it stays as it was. Earlier versions go on the file's history shelf.
use super::*;
use collab::sheet::{Change, Edit, Op, Whole};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::sync::{LazyLock, Mutex, MutexGuard};

/// The most changes one save carries: a large paste, not a whole sheet.
pub const EDIT_LIMIT: usize = 20_000;
/// A save's request body.
pub const BODY_LIMIT: usize = 4 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Save {
    pub path: String,
    pub edits: Vec<Change>,
    /// The name beside this device's edits in the history; the entry fills its own.
    #[serde(default)]
    pub name: String,
}

/// What a save was made against, beside its body in the query: an older server refuses a body with
/// more in it, and passes over this.
#[derive(Default, Deserialize)]
pub struct On {
    /// The file as the person sees it: the SHA-256 of the bytes read, or `version` of the save
    /// answered last. Clients from before this send none.
    pub base: Option<String>,
    /// The `version` a save left whose cells these edits give back.
    pub undo: Option<String>,
}

/// What this server knows of a file it writes.
// Known limit: lost when the server restarts. A save made against anything but the file as it is
// is refused then, and the client reads the file again.
#[derive(Default)]
struct Trail {
    /// The states of the file since its rows and columns last moved, the present one last.
    states: VecDeque<String>,
    /// By the state a save left, the cells it wrote over that their words alone do not give back.
    over: VecDeque<(String, Whole)>,
}

/// The most states and saves kept for one file. Those saves also hold no more cells in all than
/// one save may change.
const STATES: usize = 1000;
const OVER: usize = 200;

/// By file, one turn at a time (`on_disk`).
fn trails() -> MutexGuard<'static, HashMap<PathBuf, Trail>> {
    static TRAILS: LazyLock<Mutex<HashMap<PathBuf, Trail>>> = LazyLock::new(Mutex::default);
    TRAILS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn hash(bytes: &[u8]) -> String {
    crate::checkpoints::hex(&Sha256::digest(bytes))
}

const NO_UNDO: &str = "文件后来又改过，不能撤销";

/// Whether `edits` still mean the file as it is `now`. Rows and columns move, and a deletion is
/// taken back, only on the very file the person saw. Cells and looks also go into one where
/// others only typed since: every cell is still where it was. Returns what `on.undo` gives back.
fn still_fits(file: &FsPath, now: &str, edits: &[Change], on: &On) -> Result<Whole, ApiError> {
    let mut trails = trails();
    let trail = trails.entry(file.to_owned()).or_default();
    if trail.states.back().is_none_or(|last| last != now) {
        // Written by something else: nothing is known of where its cells went.
        *trail = Trail::default();
        trail.states.push_back(now.to_owned());
    }
    let fits = match &on.base {
        Some(base) => base == now || !edits.iter().any(moves) && trail.states.contains(base),
        None => edits.iter().all(|change| matches!(change, Change::Cell(_))),
    };
    if !fits {
        return Err(match edits {
            [Change::Op(Op::Back { .. })] => bad(NO_UNDO),
            _ => crate::conflict("文件刚被改过，看一下再试一次"),
        });
    }
    let Some(undo) = &on.undo else {
        return Ok(Whole::new());
    };
    let over = trail.over.iter().rev().find(|(left, _)| left == undo);
    over.map(|(_, whole)| whole.clone())
        .ok_or_else(|| crate::conflict(NO_UNDO))
}

fn moves(change: &Change) -> bool {
    matches!(
        change,
        Change::Op(Op::Insert { .. } | Op::Remove { .. } | Op::Back { .. })
    )
}

/// Whether a file is one this module edits.
pub fn is_sheet(file: &FsPath) -> bool {
    collab::sheet::kind_of(&file.file_name().unwrap_or_default().to_string_lossy()).is_some()
}

/// `bytes` in place of `file`, keeping who may read it.
fn replace(file: &FsPath, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut saved = tempfile::NamedTempFile::new_in(file.parent().unwrap_or(FsPath::new(".")))?;
    saved.write_all(bytes)?;
    if let Ok(metadata) = std::fs::symlink_metadata(file) {
        let _ = saved.as_file().set_permissions(metadata.permissions());
    }
    saved.persist(file)?;
    Ok(())
}

fn current(file: &FsPath) -> Result<Vec<u8>, ApiError> {
    let metadata = std::fs::symlink_metadata(file).map_err(|_| not_found())?;
    if !metadata.is_file() {
        return Err(not_found());
    }
    if metadata.len() > UPLOAD_LIMIT as u64 {
        return Err(bad("文件最大 25 MB"));
    }
    std::fs::read(file).map_err(|_| not_found())
}

/// `edits`, made `on` a state of `file`, written into it, kept under `key` on the history shelf in
/// `keep`. Returns the file's `Item` as it is now with its `version`; `behind` when others changed
/// it since that state; `kept` when undoing these edits takes [`On::undo`]; and after rows or
/// columns were taken out `before`, the version to put back when that is undone.
pub fn save_at(
    keep: &FsPath,
    key: &str,
    file: &FsPath,
    edits: &[Change],
    on: &On,
    who: keep::Author,
) -> Result<Value, ApiError> {
    if edits.is_empty() || edits.len() > EDIT_LIMIT {
        return Err(bad("一次最多改两万格"));
    }
    if edits
        .iter()
        .any(|change| matches!(change, Change::Cell(e) if e.value.len() > 32 * 1024))
    {
        return Err(bad("一格最多 32 KB"));
    }
    let name = file_name(file);
    if !is_sheet(file) {
        return Err(bad("这份文件不能在这里编辑"));
    }
    let before = current(file)?;
    let now = hash(&before);
    let gives_back = still_fits(file, &now, edits, on)?;
    // Only cells, or `None`.
    let cells: Option<Vec<Edit>> = edits
        .iter()
        .map(|change| match change {
            Change::Cell(edit) => Some(edit.clone()),
            Change::Op(_) => None,
        })
        .collect();
    // A client that sends no base does not ask for them back.
    let mut over = match on.base {
        Some(_) if cells.is_some() => collab::sheet::whole(&name, &before, edits),
        _ => Whole::new(),
    };
    let after = match (edits, &cells) {
        ([Change::Op(Op::Back { version })], _) => {
            keep::version_bytes(keep, key, version).ok_or_else(not_found)?
        }
        (_, Some(cells)) => {
            // One set to what it says already stays whole too: an edit taken back before it left.
            let mut whole = over.clone();
            whole.extend(gives_back);
            for e in cells {
                let at = (e.sheet.clone(), e.row, e.col);
                if over.get(&at).is_some_and(|held| held.says == e.value) {
                    over.remove(&at);
                }
            }
            collab::sheet::put_back(&name, &before, cells, &whole).map_err(bad)?
        }
        _ => collab::sheet::change(&name, &before, edits).map_err(bad)?,
    };
    if after.len() > UPLOAD_LIMIT {
        return Err(bad("文件最大 25 MB"));
    }
    // What is taken out cannot be put back from the file it leaves: kept on both sides.
    let removes = edits
        .iter()
        .any(|change| matches!(change, Change::Op(Op::Remove { .. })));
    let kept = removes
        .then(|| keep::record_bytes(keep, key, None, &before, &Default::default(), true))
        .flatten();
    replace(file, &after).map_err(|_| bad("没能保存"))?;
    // The file as it was when someone first changed it here, then one version every ten
    // minutes while they keep typing, as pages and tables keep theirs.
    keep::record_bytes(
        keep,
        key,
        Some(&before),
        &after,
        &std::collections::BTreeSet::from([who]),
        removes || matches!(edits, [Change::Op(Op::Back { .. })]),
    );
    let metadata = std::fs::symlink_metadata(file).map_err(|_| not_found())?;
    let mut saved = item(key, &name, &metadata);
    let left = hash(&after);
    if on.base.as_ref().is_some_and(|base| *base != now) {
        saved["behind"] = true.into();
    }
    if !over.is_empty() {
        saved["kept"] = true.into();
    }
    if let Some(version) = kept {
        saved["before"] = version.into();
    }
    saved["version"] = left.clone().into();
    let mut trails = trails();
    let trail = trails.entry(file.to_owned()).or_default();
    if edits.iter().any(moves) {
        trail.states.clear();
    }
    if !over.is_empty() {
        trail.over.push_back((left.clone(), over));
    }
    trail.states.push_back(left);
    while trail.states.len() > STATES {
        trail.states.pop_front();
    }
    while trail.over.len() > OVER
        || trail
            .over
            .iter()
            .map(|(_, whole)| whole.len())
            .sum::<usize>()
            > EDIT_LIMIT
    {
        trail.over.pop_front();
    }
    Ok(saved)
}

/// An earlier version of a spreadsheet file put back in its place.
pub fn restore_at(
    keep: &FsPath,
    key: &str,
    file: &FsPath,
    id: &str,
    who: keep::Author,
) -> ApiResult {
    let earlier = keep::version_bytes(keep, key, id).ok_or_else(not_found)?;
    let before = current(file)?;
    // What it says now may be on no shelf yet (written by a Bot or another app).
    keep::record_bytes(keep, key, None, &before, &Default::default(), true)
        .ok_or_else(|| bad("没能保存"))?;
    replace(file, &earlier).map_err(|_| bad("没能保存"))?;
    keep::record_bytes(
        keep,
        key,
        Some(&before),
        &earlier,
        &std::collections::BTreeSet::from([who]),
        true,
    );
    Ok(Json(json!({"ok": true})))
}

pub fn writable(a: &crate::App, c: &Connection, path: &str) -> Result<(String, PathBuf), ApiError> {
    let path = parts(path)?.join("/");
    match place(a, c, &path)? {
        Place::Mine(file, depth) if depth > 0 && is_sheet(&file) => Ok((path, file)),
        Place::Files(file, depth) if depth > 0 && is_sheet(&file) => Err(read_only()),
        _ => Err(bad("这份文件不能在这里编辑")),
    }
}

pub async fn save(
    State(a): State<App>,
    reader: Reader,
    Query(on): Query<On>,
    Json(save): Json<Save>,
) -> ApiResult {
    let (_, who) = live::viewer("sheet", &save.name)?;
    let (key, file) = writable(&a, &a.db.lock().unwrap(), &save.path)?;
    let keep = keep_dir(&a.space.live)?.to_owned();
    let saved = on_disk(&a.space.live, move || {
        save_at(
            &keep,
            &key,
            &file,
            &save.edits,
            &on,
            keep::Author {
                name: who,
                reader: reader.0,
            },
        )
    })
    .await?;
    touched(&a.space, &saved);
    Ok(Json(saved))
}
