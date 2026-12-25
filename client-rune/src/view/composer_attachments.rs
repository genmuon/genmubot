//! Native attachment input and draft-scoped chips.
use super::*;
use std::{any::Any, path::PathBuf, sync::mpsc, time::Duration};
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use std::{
    future::Future,
    sync::Arc,
    task::{Context, Poll, Wake, Waker},
};

type ApplyPicked = Box<dyn FnOnce(&mut State, Box<dyn Any>)>;

pub struct FilePicker {
    apply: ApplyPicked,
    result: mpsc::Receiver<Option<Box<dyn Any + Send>>>,
}

pub struct OffloadJob {
    apply: ApplyPicked,
    result: mpsc::Receiver<Box<dyn Any + Send>>,
}

/// Runs blocking local disk I/O or encoding off the UI thread and applies the result on the next poll.
pub(in crate::view) fn offload<T: Send + 'static>(
    s: &mut State,
    tx: &mut rune::Tx,
    work: impl FnOnce() -> T + Send + 'static,
    apply: impl FnOnce(&mut State, T) + 'static,
) {
    let (send, result) = mpsc::channel();
    let slot = std::sync::Arc::new(std::sync::Mutex::new(Some(work)));
    let thread_slot = std::sync::Arc::clone(&slot);
    match std::thread::Builder::new()
        .name("rune-bg-io".into())
        .spawn(move || {
            if let Some(work) = thread_slot.lock().unwrap().take() {
                let value: Box<dyn Any + Send> = Box::new(work());
                let _ = send.send(value);
            }
        }) {
        Ok(_) => {
            s.offload_jobs.push(OffloadJob {
                apply: Box::new(move |s, boxed| {
                    if let Ok(value) = boxed.downcast::<T>() {
                        apply(s, *value);
                    }
                }),
                result,
            });
            tx.wake_after(Duration::from_millis(33));
        }
        Err(_) => {
            if let Some(work) = slot.lock().unwrap().take() {
                let value = work();
                apply(s, value);
            }
        }
    }
}

/// Dialog results return to the UI state; the HTTP and upload actors never wait on a picker.
pub(super) fn poll(s: &mut State, tx: &mut rune::Tx) -> bool {
    let picker_changed = if let Some(picker) = s.file_picker.as_ref() {
        match picker.result.try_recv() {
            Ok(result) => {
                let picker = s.file_picker.take().unwrap();
                if let Some(value) = result {
                    (picker.apply)(s, value);
                }
                true
            }
            Err(mpsc::TryRecvError::Empty) => {
                // The phone's shell wakes the workbench with its answer.
                if !cfg!(any(target_os = "ios", target_os = "android")) {
                    tx.wake_after(Duration::from_millis(33));
                }
                false
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                s.file_picker = None;
                s.error = Some(tr("无法打开文件选择器，请重试。"));
                true
            }
        }
    } else {
        false
    };
    let mut ready: Vec<(ApplyPicked, Box<dyn Any + Send>)> = Vec::new();
    let mut pending = false;
    let mut disconnected = false;
    let mut i = 0;
    while i < s.offload_jobs.len() {
        match s.offload_jobs[i].result.try_recv() {
            Ok(value) => {
                let job = s.offload_jobs.swap_remove(i);
                ready.push((job.apply, value));
            }
            Err(mpsc::TryRecvError::Empty) => {
                pending = true;
                i += 1;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                s.offload_jobs.swap_remove(i);
                disconnected = true;
            }
        }
    }
    if pending {
        tx.wake_after(Duration::from_millis(33));
    }
    if disconnected && s.error.is_none() {
        s.error = Some(tr("保存文件没有完成，请重试。"));
    }
    let offload_changed = !ready.is_empty() || disconnected;
    for (apply, value) in ready {
        apply(s, value);
    }
    picker_changed || offload_changed
}

#[cfg(any(target_os = "ios", target_os = "android"))]
pub(super) fn choose(s: &mut State, apply: impl FnOnce(&mut State, Vec<PathBuf>) + 'static) {
    s.pick_kind = Some(Box::new(apply));
}

/// Menu's action sheet over whatever is open: the mail being written or the file's card that
/// asked stays where it is underneath.
#[cfg(any(target_os = "ios", target_os = "android"))]
pub(super) fn kind_layer(s: &State, k: &Kit, view: [f32; 2], reduced: bool) -> Option<El> {
    s.pick_kind.as_ref()?;
    let kind = |photos: bool| {
        move |s: &mut State| {
            if let Some(apply) = s.pick_kind.take() {
                native_files(s, photos, apply);
            }
        }
    };
    let list = super::menu::Menu::new(200.0)
        .sheet(true)
        .item("pick-photos", tr("照片"), kind(true))
        .icon(&icons::GALLERY)
        .item("pick-files", tr("文件"), kind(false))
        .icon(&icons::FILE);
    let [left, top, w, h] = super::menu::sheet_frame(list.size(k), view);
    let close = |s: &mut State| s.pick_kind = None;
    let sheet = crate::theme::surface(
        super::clip_inside(list.build(k), [crate::theme::corner(s, 10); 4]),
        s,
        k,
        10,
    )
    .key("pick-kind")
    .role("menu")
    .label(tr("添加附件"))
    .absolute(left, top)
    .size(w, h)
    .transition(super::motion::overlay_transition(
        rune::Transition::offset(0.0, 24.0).combined(rune::Transition::opacity()),
        true,
        reduced,
    ));
    Some(
        el().key("pick-kind-layer")
            .absolute(0.0, 0.0)
            .size(view[0], view[1])
            .on_press(close)
            .modal(true, close)
            .child(sheet),
    )
}

#[cfg(any(target_os = "ios", target_os = "android"))]
pub(super) fn attach(s: &mut State, photos: bool) {
    if !s.ready || s.busy || s.selected.is_none() {
        return;
    }
    let Some(scope) = s.attachment_scope() else {
        return;
    };
    s.panel = None;
    native_files(s, photos, move |s, files| s.queue_files_for(scope, files));
}

/// The phone's picker for photos, or for files. The shell copies what was chosen into its own
/// cache, under the names they had, and answers with those paths.
#[cfg(any(target_os = "ios", target_os = "android"))]
pub(super) fn native_files(
    s: &mut State,
    photos: bool,
    apply: impl FnOnce(&mut State, Vec<PathBuf>) + 'static,
) {
    if s.file_picker.is_some() {
        return;
    }
    let (send, result) = mpsc::channel();
    let kind = serde_json::json!({ "kind": if photos { "photos" } else { "files" } });
    let asked = crate::hooks::default_hooks().mobile().ask(
        "pick",
        kind,
        Box::new(move |answer| {
            let files: Vec<PathBuf> = answer
                .list("paths")
                .iter()
                .filter_map(|path| path.as_str().map(PathBuf::from))
                .collect();
            let boxed: Option<Box<dyn Any + Send>> =
                (!files.is_empty()).then(|| Box::new(files) as Box<dyn Any + Send>);
            let _ = send.send(boxed);
        }),
    );
    if asked {
        s.file_picker = Some(FilePicker {
            apply: Box::new(move |s, boxed| {
                if let Ok(files) = boxed.downcast::<Vec<PathBuf>>() {
                    apply(s, *files);
                }
            }),
            result,
        });
    } else {
        s.error = Some(tr("无法打开文件选择器，请重试。"));
    }
}

pub(super) fn pick(s: &mut State, tx: &mut rune::Tx) {
    if !s.ready || s.busy || s.selected.is_none() {
        return;
    }
    let Some(scope) = s.attachment_scope() else {
        return;
    };
    s.panel = None;
    let title = tr("添加附件");
    dialog(s, tx, title, None, true, true, move |s, files| {
        s.queue_files_for(scope, files)
    });
}

/// The system's file picker, or Rune's own in fixtures. `filter` is what a desktop's dialog
/// offers and `many` lets it take several; on a phone `photos` asks Photos or Files first.
pub fn dialog(
    s: &mut State,
    tx: &mut rune::Tx,
    title: String,
    filter: Option<(String, &[&str])>,
    many: bool,
    photos: bool,
    apply: impl FnOnce(&mut State, Vec<PathBuf>) + 'static,
) {
    dialog_with(s, tx, title, filter, many, photos, |files| files, apply);
}

/// Like [`dialog`], running `prepare` on the background picker thread on desktop before invoking
/// `apply` on the UI thread. In fixtures, `prepare` runs synchronously inside `tx.open_file`.
#[allow(clippy::too_many_arguments)]
pub fn dialog_with<T: Send + 'static>(
    s: &mut State,
    tx: &mut rune::Tx,
    title: String,
    filter: Option<(String, &[&str])>,
    many: bool,
    photos: bool,
    prepare: impl FnOnce(Vec<PathBuf>) -> T + Send + 'static,
    apply: impl FnOnce(&mut State, T) + 'static,
) {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        let _ = (tx, title, filter, many);
        let run = move |s: &mut State, files: Vec<PathBuf>| {
            let prepared = prepare(files);
            apply(s, prepared);
        };
        if photos {
            choose(s, run)
        } else {
            native_files(s, false, run)
        }
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    if !s.fixture {
        if s.file_picker.is_some() {
            return;
        }
        let _ = photos;
        let configure = |picker: rfd::AsyncFileDialog| {
            let picker = picker.set_title(&title);
            match &filter {
                Some((name, extensions)) => picker.add_filter(name, extensions),
                None => picker,
            }
        };
        // rfd starts its Cocoa sheet when this future is created. Keep creation on
        // the UI thread; only waiting for the answer (and running `prepare`) moves off-thread.
        if many {
            let future = super::file_dialog(s, tx, |picker| configure(picker).pick_files());
            let paths = |files: Vec<rfd::FileHandle>| {
                files.iter().map(|f| f.path().to_path_buf()).collect()
            };
            native_picker_with(
                s,
                tx,
                async move { future.await.map(|files| prepare(paths(files))) },
                apply,
            );
        } else {
            let future = super::file_dialog(s, tx, |picker| configure(picker).pick_file());
            let path = |file: rfd::FileHandle| vec![file.path().to_path_buf()];
            native_picker_with(
                s,
                tx,
                async move { future.await.map(|file| prepare(path(file))) },
                apply,
            );
        }
    } else {
        // Fixtures use Rune's dialog result without starting a desktop picker.
        tx.open_file(
            rune::FileDialogOptions {
                title,
                ..Default::default()
            },
            move |s: &mut State, result, _| match result {
                Ok(Some(path)) => {
                    let prepared = prepare(vec![path]);
                    apply(s, prepared);
                }
                Ok(None) => {}
                Err(_) => s.error = Some(tr("无法打开文件选择器，请重试。")),
            },
        );
    }
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub fn native_picker_with<T: Send + 'static>(
    s: &mut State,
    tx: &mut rune::Tx,
    future: impl Future<Output = Option<T>> + Send + 'static,
    apply: impl FnOnce(&mut State, T) + 'static,
) {
    let (send, result) = mpsc::channel();
    match std::thread::Builder::new()
        .name("rune-file-picker".into())
        .spawn(move || {
            let boxed = wait(future).map(|value| Box::new(value) as Box<dyn Any + Send>);
            let _ = send.send(boxed);
        }) {
        Ok(_) => {
            s.file_picker = Some(FilePicker {
                apply: Box::new(move |s, boxed| {
                    if let Ok(value) = boxed.downcast::<T>() {
                        apply(s, *value);
                    }
                }),
                result,
            });
            tx.wake_after(Duration::from_millis(33));
        }
        Err(_) => s.error = Some(tr("无法打开文件选择器，请重试。")),
    }
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub(in crate::view) fn native_picker(
    s: &mut State,
    tx: &mut rune::Tx,
    future: impl Future<Output = Option<Vec<PathBuf>>> + Send + 'static,
    apply: impl FnOnce(&mut State, Vec<PathBuf>) + 'static,
) {
    native_picker_with(s, tx, future, apply);
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn wait<T>(future: impl Future<Output = T>) -> T {
    struct ThreadWake(std::thread::Thread);
    impl Wake for ThreadWake {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
        fn wake_by_ref(self: &Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Waker::from(Arc::new(ThreadWake(std::thread::current())));
    let mut context = Context::from_waker(&waker);
    let mut future = std::pin::pin!(future);
    loop {
        match future.as_mut().poll(&mut context) {
            Poll::Ready(result) => return result,
            Poll::Pending => std::thread::park(),
        }
    }
}

/// Plain text stays with Rune's native editor, including its Chinese IME state.
pub(super) fn paste(s: &mut State, content: &rune::ClipboardContent) -> bool {
    if !s.ready || s.busy || !super::conversation::accepts_attachments(s) {
        return false;
    }
    if !content.files().is_empty() {
        s.queue_files(content.files().to_vec());
        true
    } else if let Some(image) = content.image() {
        s.queue_bytes("image.png".into(), image.png().to_vec());
        true
    } else {
        false
    }
}

pub(super) fn shows_reading(s: &State) -> bool {
    s.ready
        && !s.chat_loading
        && !s.attachments_ready()
        && (!s.composer.text.trim().is_empty() || !s.selected_attachments().is_empty())
}

/// True whenever [`chips`] renders a visible row inside the composer (chips, error banner, or
/// reading status), so the composer switches out of its single-line pill radius before growing.
pub(super) fn has_content(s: &State) -> bool {
    !s.selected_attachments().is_empty()
        || !s.pending_uploads().is_empty()
        || !s.selected_repositories().is_empty()
        || s.attachment_errors.contains_key(&s.draft_key())
        || shows_reading(s)
}

pub(super) fn chips(s: &State, k: &Kit, sources: Option<&crate::composition::MessageReply>) -> El {
    let key = s.draft_key();
    let error = s.attachment_errors.get(&key);
    let mut section = col().key("composer-attachments").w_full().min_w(0.0);
    let mut list = row()
        .key("attachment-list")
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .flex_wrap();
    // Let two source cards share a phone row. Give both the same basis so a
    // long subject cannot compress its neighbour to just a remove button.
    let count = sources.map_or(0, |q| 1 + q.sources.len())
        + s.selected_attachments()
            .iter()
            .filter(|f| f["mail"].is_object())
            .count();
    let room = super::island_dock::window_width(s) - 40.0;
    let paired = super::island_dock::narrow(s) && count > 1 && room >= 276.0;
    let card_width = if paired {
        ((room - 6.) / 2.).floor().min(300.)
    } else {
        300.0
    };
    if let Some(quote) = sources {
        if let Some(card) = &quote.card {
            list = list.child(
                source_card::widget_card(s, quote, card, true, paired, 0, k).max_w(card_width),
            );
        }
        for (i, source) in quote.sources.iter().enumerate() {
            list = list.child(
                source_card::widget_card(s, quote, &source.card, true, paired, i + 1, k)
                    .max_w(card_width),
            );
        }
    }
    for repo in s.selected_repositories() {
        let name = repo.rsplit('/').next().unwrap_or(repo);
        let gone = repo.clone();
        let remove = super::icon_key::icon_key_corner(
            format!("composer-repository-remove-{repo}"),
            format!("{} {repo}", tr("移除")),
            &icons::X,
            24.0,
            crate::theme::radius::SM,
            k,
            super::icon_key::Look::default().disabled(s.busy),
            move |s| {
                let key = s.draft_key();
                if let Some(repos) = s.draft_repositories.get_mut(&key) {
                    repos.retain(|repo| *repo != gone);
                }
            },
        );
        // Like Codex: the mark and the repository's name; the owner is in the label.
        list = list.child(
            crate::theme::raise_on(k, row(), crate::theme::face_fill(k))
                .key(format!("composer-repository-{repo}"))
                .label(format!("GitHub {repo}"))
                .min_w(0.0)
                .max_w(300.0)
                .min_h(28.0)
                .pl(8.0)
                .pr(2.0)
                .gap(4.0)
                .center_y()
                .radius(crate::theme::radius::MD)
                .child(rune::icon(&icons::GITHUB, 14.0).color(k.c.icon_base))
                .child(
                    text(name)
                        .font(font(k, 12.0, 500.0))
                        .color(k.c.text_base)
                        .max_lines(1)
                        .min_w(0.0)
                        .shrink(),
                )
                .child(remove),
        );
    }
    for file in s.selected_attachments() {
        let Some(id) = file.str_nonempty("id") else {
            continue;
        };
        let fallback = tr("附件");
        let name = file["filename"].as_str().unwrap_or(&fallback);
        let remove_id = id.to_owned();
        let mail = (crate::attachments::attachment_kind(name) == Some("mail"))
            .then(|| source_card::mail_title(file));
        let remove_disabled = !s.ready
            || s.busy
            || s.removing_attachments
                .get(&key)
                .is_some_and(|ids| ids.contains(id));
        let remove_corner = if mail.is_some() {
            crate::theme::radius::XS
        } else {
            crate::theme::radius::SM
        };
        let remove = super::icon_key::icon_key_corner(
            format!("attachment-remove-{id}"),
            format!("{} {}", tr("移除附件"), mail.as_deref().unwrap_or(name)),
            &icons::X,
            24.0,
            remove_corner,
            k,
            super::icon_key::Look::default().disabled(remove_disabled),
            move |s| s.queue_remove_attachment(remove_id.clone()),
        );
        if mail.is_some() {
            list = list.child(
                source_card::mail_card(s, file, k, card_width, Some(remove))
                    .key(format!("attachment-{id}")),
            );
            continue;
        }
        list = list.child(
            chip(
                name,
                file["size_bytes"].as_u64(),
                k,
                Some((
                    file["bot_id"]
                        .as_str()
                        .or(s.selected.as_deref())
                        .unwrap_or("")
                        .to_owned(),
                    id.to_owned(),
                    name.to_owned(),
                )),
                remove,
            )
            .key(format!("attachment-{id}")),
        );
    }
    for upload in s.pending_uploads() {
        // AttachmentChip uploading: a Spinner where the cross will be, caught where it was dropped.
        let spinner = rune_kit::Spinner::new()
            .size(12.0)
            .color(k.c.text_muted)
            .build(k)
            .label(genmubot_client_core::i18n::t(
                "正在上传 {0}",
                &[&upload.name],
            ));
        list = list.child(
            chip(&upload.name, upload.size, k, None, spinner.mx(6.0))
                .key(format!("attachment-upload-{}", upload.key)),
        );
    }
    if sources.is_some()
        || !s.selected_attachments().is_empty()
        || !s.pending_uploads().is_empty()
        || !s.selected_repositories().is_empty()
    {
        section = section.child(
            col()
                .max_h(124.0)
                .w_full()
                .min_w(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(list.px(8.0).pt(8.0)),
        );
    }
    if let Some(error) = error {
        let mut banner = row()
            .key("attachment-error")
            .w_full()
            .min_w(0.0)
            .gap(8.0)
            .pl(16.0)
            .pr(10.0)
            .pt(8.0)
            .center_y()
            .child(
                text(genmubot_client_core::i18n::t_server(error))
                    .font(font(k, 12.0, 400.0))
                    .color(crate::theme::danger(k))
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap_anywhere(),
            );
        if !s.attachments_ready() {
            banner = banner.child(super::conversation::goes_on_typing(
                s,
                compact_off("attachment-reload", tr("重试"), k, !s.ready, |s| {
                    s.queue_reload_attachments()
                }),
            ));
        } else {
            let dismiss_key = key.clone();
            let dismiss_error = error.clone();
            banner = banner.child(icon_button_off(
                "attachment-error-close",
                tr("关闭"),
                &icons::X,
                24.0,
                k,
                false,
                move |s| {
                    s.attachment_errors.remove(&dismiss_key);
                    if s.error.as_deref() == Some(dismiss_error.as_str()) {
                        s.error = None;
                    }
                },
            ));
        }
        section = section.child(banner);
    } else if shows_reading(s) {
        section = section.child(
            text(tr("正在读取"))
                .key("attachment-reading")
                .role("status")
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted)
                .pl(16.0)
                .pr(10.0)
                .pt(8.0),
        );
    }
    section
}

fn chip(
    name: &str,
    size: Option<u64>,
    k: &Kit,
    open: Option<(String, String, String)>,
    trailing: El,
) -> El {
    // In the box a picture is a small square, its name only in the label.
    let picture = open
        .as_ref()
        .filter(|(_, _, name)| crate::attachments::attachment_kind(name) == Some("image"));
    let thumb = picture.and_then(|(bot, id, _)| crate::desktop::downloads::thumbnail(bot, id));
    let want = picture.map(|(bot, id, _)| (bot.clone(), id.clone()));
    let mut body = if let Some(image) = &thumb {
        el().size(64.0, 64.0)
            .clip_rounded(crate::theme::radius::MD)
            .label(name)
            .pixels_fit(image.pixels(), rune::SurfaceFit::Fill)
    } else {
        // Gives way first, so a long name is cut short before the size and the cross.
        row()
            .min_w(0.0)
            .shrink()
            .gap(4.0)
            .center_y()
            .child(rune::icon(&panels::icons::FILE_TEXT, 14.0).color(k.c.icon_base))
            .child(
                text(name)
                    .font(font(k, 12.0, 400.0))
                    .color(k.c.text_base)
                    .truncate_middle()
                    .min_w(0.0)
                    .shrink(),
            )
    };
    if let Some(size) = size.filter(|_| thumb.is_none()) {
        body = body.child(
            text(file_size(size))
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted),
        );
    }
    if let Some((bot, id, name)) =
        open.filter(|(_, _, name)| crate::attachments::attachment_kind(name).is_some())
    {
        body = body
            .key(format!("attachment-open-{id}"))
            .role("button")
            .label(format!("{} {name}", tr("打开")))
            .focusable(true)
            .focus_halo(
                k,
                if thumb.is_some() {
                    crate::theme::radius::MD
                } else {
                    crate::theme::radius::SM
                },
            )
            .on_press(move |s: &mut State| {
                super::content::open_file(s, bot.clone(), id.clone(), name.clone())
            });
    }
    let thumbed = thumb.is_some();
    // A raised chip; a picture's cross sits on its corner, on its own key.
    let chip = crate::theme::raise_on(k, row(), crate::theme::face_fill(k))
        .on_layout_tx(move |s: &mut State, _, tx| {
            if !want
                .as_ref()
                .is_some_and(|(bot, id)| crate::desktop::downloads::want_thumbnail(s, bot, id, tx))
            {
                tx.live_only();
            }
        })
        .min_w(0.0)
        .max_w(300.0)
        .min_h(28.0)
        .pl(if thumbed { 0.0 } else { 8.0 })
        .pr(if thumbed { 0.0 } else { 2.0 })
        .gap(4.0)
        .center_y()
        .radius(crate::theme::radius::MD)
        .child(body);
    if thumbed {
        chip.child(
            crate::theme::raise_on(k, el(), crate::theme::face_fill(k))
                .absolute(64.0 - 2.0 - 24.0, 2.0)
                .radius(crate::theme::radius::SM)
                .child(trailing),
        )
    } else {
        chip.child(trailing)
    }
}

pub(in crate::view) fn file_size(bytes: u64) -> String {
    const MB: u64 = 1024 * 1024;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < MB {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else if bytes < 1024 * MB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else {
        format!("{:.1} GB", bytes as f64 / (1024 * MB) as f64)
    }
}
