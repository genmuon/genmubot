//! Settings → Storage: the folder the primary keeps My files and every Bot's own folder in, and
//! where this device saves what it downloads (docs/space.md).
use super::{settings_row, usage};
use crate::model::{Action, State};
use crate::theme::{font, tnum, tr};
use chrono::Local;
use genmubot_client_core::i18n::{t, t_server};
use rune::{Color, El, TextEdit, col, row, text};
use rune_kit::{ButtonVariant, ControlSize, Kit, TextInput};
use serde_json::Value;

pub const PAGE: &str = "storage";
pub const PATH: &str = "/space/folder";
pub(crate) const BACKUPS: &str = "/backups";
/// The folder picked to move to, asked about before anything moves.
pub(super) const PICKED: &str = "storage-picked";
const PASSWORD: &str = "backup-passphrase";
const REPEAT: &str = "backup-repeat";

pub(crate) fn clear_transfer(s: &mut State) {
    s.backup_notice = None;
    s.backup_import_confirm = None;
    s.backup_export_confirm = None;
    s.backup_include_secrets = false;
    s.edits.remove(PASSWORD);
    s.edits.remove(REPEAT);
}

pub fn personal_desktop(s: &State) -> bool {
    cfg!(any(target_os = "macos", target_os = "linux", windows)) && s.team().is_none()
}

/// The workbench runs on this computer, so its folders can be shown and opened.
fn here(s: &State) -> bool {
    personal_desktop(s) && !s.hooks.session().is_remote_workbench(s)
}

pub(crate) fn read_folder(s: &mut State) {
    if here(s) {
        s.dispatch(Action::ReadPanel(PATH.into()));
    }
}

pub(crate) fn pick_import_backup(s: &mut State, tx: &mut rune::Tx) {
    if s.backup_busy || s.busy || s.file_picker.is_some() {
        return;
    }
    clear_transfer(s);
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        let _ = tx;
        crate::view::composer_attachments::native_files(s, false, |s, files| {
            if let Some(file) = files.into_iter().next() {
                s.backup_import_confirm = Some(file.to_string_lossy().into_owned());
                s.backup_error = None;
            }
        });
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let title = crate::theme::tr("选择备份归档");
        let filter_label = crate::theme::tr("备份归档");
        if !s.fixture {
            let future = crate::view::file_dialog(s, tx, |picker| {
                picker
                    .set_title(&title)
                    .add_filter(&filter_label, &["age", "gz", "tgz"])
                    .pick_file()
            });
            crate::view::composer_attachments::native_picker(
                s,
                tx,
                async move { future.await.map(|file| vec![file.path().to_path_buf()]) },
                |s, files| {
                    if let Some(file) = files.into_iter().next() {
                        s.backup_import_confirm = Some(file.to_string_lossy().into_owned());
                        s.backup_error = None;
                    }
                },
            );
            return;
        }
        tx.open_file(
            rune::FileDialogOptions {
                title,
                ..Default::default()
            },
            |s: &mut State, result, _| match result {
                Ok(Some(file)) => {
                    s.backup_import_confirm = Some(file.to_string_lossy().into_owned());
                    s.backup_error = None;
                }
                Ok(None) => {}
                Err(_) => {
                    s.backup_error = Some(crate::theme::tr("无法打开文件选择器，请重试。"));
                }
            },
        );
    }
}

pub(super) fn page(s: &State, k: &Kit) -> El {
    let shown = |words: String| {
        text(words)
            .font(crate::theme::font(k, 13.0, 400.0))
            .color(k.c.text_muted)
            .wrap_anywhere()
    };
    let mut common_rows = Vec::new();
    let mut advanced_rows = Vec::new();
    let machine = s.panel_cache.get("/settings");
    let here = here(s);
    if here && let Some(data_dir) = machine.and_then(|machine| machine["data_dir"].as_str()) {
        advanced_rows.push(copy_row(s, k, "storage-data", "应用数据位置", data_dir));
    }
    if here && let Some(kept) = s.panel_cache.get(PATH) {
        let location = kept["path"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| crate::theme::tr("保存目录不可用。"));
        let change = crate::theme::Button::new(crate::theme::tr("更改"))
            .variant(rune_kit::ButtonVariant::Neutral)
            .compact()
            .disabled(!s.ready || s.busy)
            .on_press_tx(|s: &mut State, tx: &mut rune::Tx| {
                super::pick_folder(s, tx, "选择文件夹", |s, folder| {
                    s.edits.insert(
                        PICKED.into(),
                        TextEdit::new(folder.to_string_lossy().into_owned()),
                    );
                });
            })
            .build(k)
            .key("space-folder-move");
        advanced_rows.push(settings_row(
            "资料存放位置",
            row()
                .gap(8.0)
                .center_y()
                .justify_end()
                .flex_wrap()
                .min_w(0.0)
                .shrink()
                .child(shown(location).min_w(0.0).shrink())
                .child(change),
            k,
        ));
        if let Some(failed) = kept["failed"].as_str() {
            advanced_rows.push(crate::view::notice::danger(k, t_server(failed)));
        }
        if let Some(picked) = s.edits.get(PICKED).map(|edit| edit.text.clone()) {
            advanced_rows.push(confirm(s, k, picked));
        }
    }
    let mut downloads = row()
        .gap(8.0)
        .center_y()
        .justify_end()
        .flex_wrap()
        .min_w(0.0)
        .shrink();
    if s.download_folder.is_empty() {
        downloads = downloads.child(shown(crate::theme::tr("每次询问")));
    } else {
        downloads = downloads.child(shown(s.download_folder.clone())).child(
            crate::theme::Button::new(crate::theme::tr("每次询问"))
                .variant(rune_kit::ButtonVariant::GhostMuted)
                .compact()
                .on_press(|s: &mut State| {
                    s.download_folder.clear();
                })
                .build(k)
                .key("download-folder-ask"),
        );
    }
    common_rows.push(settings_row(
        "下载位置",
        downloads.child(
            crate::theme::Button::new(crate::theme::tr("更改"))
                .variant(rune_kit::ButtonVariant::Neutral)
                .compact()
                .on_press_tx(|s: &mut State, tx: &mut rune::Tx| {
                    super::pick_folder(s, tx, "选择文件夹", |s, folder| {
                        s.download_folder = folder.to_string_lossy().into_owned();
                    });
                })
                .build(k)
                .key("download-folder"),
        ),
        k,
    ));
    let mut page = col()
        .w_full()
        .gap(16.0)
        .child(super::section(k, "常用", None, common_rows));
    if s.team().is_none() {
        page = page.child(backup_section(s, k));
    }
    if !advanced_rows.is_empty() {
        page = page.child(super::section(k, "高级存储", None, advanced_rows));
    }
    page
}

pub(super) fn backup_section(s: &State, k: &Kit) -> El {
    backup_section_in(s, k)
}

pub(super) fn backup_section_in<H: usage::Host>(h: &H, k: &Kit) -> El {
    let s = h.usage_state();
    let data = s.panel_cache.get(BACKUPS);
    let last_backup = data
        .and_then(|d| d["last_backup_at"].as_i64())
        .and_then(format_backup_time);
    let directory = here(s)
        .then(|| {
            data.and_then(|d| d["directory"].as_str())
                .filter(|dir| !dir.is_empty())
        })
        .flatten();
    let backups = data
        .and_then(|d| d["backups"].as_array())
        .map(Vec::as_slice)
        .unwrap_or_default();

    let has_status = last_backup.is_some() || directory.is_some();
    let mut status_block = col().w_full().gap(4.0);
    if let Some(when) = last_backup {
        status_block = status_block.child(
            text(t("上次备份：{0}", &[&when]))
                .key("backup-status")
                .font(font(k, 13.0, 500.0))
                .color(k.c.text_base),
        );
    }
    if let Some(dir) = directory {
        status_block = status_block.child(
            text(dir)
                .key("backup-dir")
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted)
                .wrap_anywhere(),
        );
    }

    let offline = h.is_main() && !s.ready;
    let include_space = s.backup_include_space;
    let include_disabled = offline || s.backup_busy;
    let scope_hint = tr("每日自动备份包含对话、配置、保险箱与 Bot 工作区，不包含「我的资料」。");
    let mut include_toggle = crate::view::checkbox::Checkbox::new(include_space)
        .label(tr("同时备份「我的资料」"))
        .disabled(include_disabled)
        .build(k)
        .key("backup-include-space")
        .help(scope_hint.clone());
    if !include_disabled {
        include_toggle = include_toggle.on_press(|h: &mut H| {
            h.on_main(|s| {
                if !s.backup_busy && s.ready {
                    s.backup_include_space = !s.backup_include_space;
                }
            })
        });
    }

    let import_button = crate::theme::Button::new(tr("导入备份…"))
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .disabled(offline || s.backup_busy || s.busy)
        .build(k)
        .key("backup-import")
        .on_press(|h: &mut H| {
            h.on_main(|s| {
                if !s.backup_busy && !s.busy && s.ready {
                    s.backup_error = None;
                    s.dispatch(Action::PickImportBackup);
                }
            })
        })
        .press_scale(0.96);

    let create_label = if s.backup_busy {
        tr("正在备份…")
    } else {
        tr("立即备份")
    };
    let create_button = crate::theme::Button::new(create_label)
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Small)
        .disabled(offline || s.backup_busy || s.busy)
        .build(k)
        .key("backup-create")
        .help(scope_hint)
        .on_press(|h: &mut H| {
            h.on_main(|s| {
                if !s.backup_busy && !s.busy && s.ready {
                    s.backup_busy = true;
                    s.backup_error = None;
                    s.backup_notice = None;
                    let include_space = s.backup_include_space;
                    s.dispatch(Action::CreateBackup { include_space });
                }
            })
        })
        .press_scale(0.96);

    let controls = row()
        .w_full()
        .gap(12.0)
        .center_y()
        .justify_between()
        .flex_wrap()
        .child(include_toggle)
        .child(
            row()
                .gap(8.0)
                .center_y()
                .flex_wrap()
                .min_w(0.0)
                .shrink()
                .child(import_button)
                .child(create_button),
        );

    let mut content = col()
        .w_full()
        .gap(12.0)
        .padding(usage::BUBBLE)
        .children(has_status.then_some(status_block))
        .children(data.and_then(|d| backup_failure(k, &d["last_failure"])))
        .child(controls);

    if let Some(import_path) = &s.backup_import_confirm {
        content = content.child(import_confirm_card::<H>(s, k, import_path, offline));
    }

    if let Some(error) = &s.backup_error {
        content = content.child(crate::view::notice::danger(k, error).key("backup-error"));
    }
    if let Some(words) = &s.backup_notice {
        content = content.child(crate::view::notice::success(k, words).key("backup-notice"));
    }

    if data.is_none() {
        content = content.child(crate::view::loading(k).key("backup-loading"));
    } else if backups.is_empty() {
        content = content.child(
            text(tr("还没有工作台备份"))
                .key("backup-empty")
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted),
        );
    } else {
        let list = col().key("backup-list").w_full().children(
            backups
                .iter()
                .enumerate()
                .map(|(i, item)| backup_row(h, k, i, item, offline)),
        );
        content = content.child(list);
    }

    super::section(k, "工作台数据备份", None, [content]).key("backup-section")
}

/// When and why the last copy made on its own failed; nothing while they work.
pub fn backup_failure(k: &Kit, failure: &Value) -> Option<El> {
    let when = format_backup_time(failure["at"].as_i64()?)?;
    let words = t(
        "每日自动备份失败（{0}）：{1}",
        &[&when, failure["error"].as_str()?],
    );
    Some(crate::view::notice::danger(k, words).key("backup-failure"))
}

fn password_field<H: usage::Host>(
    s: &State,
    k: &Kit,
    key: &'static str,
    label: &'static str,
    disabled: bool,
    on_submit: impl Fn(&mut H, &mut rune::Tx) + 'static,
) -> El {
    let edit = s.edit(key).secure();
    let input = TextInput::new(&edit)
        .label(tr(label))
        .placeholder(tr(label))
        .secure()
        .width(None)
        .height(32.0)
        .disabled(disabled)
        .on_edit(move |h: &mut H| {
            let edit = h.edit_mut(key);
            edit.set_secure(true);
            edit
        })
        .on_submit(on_submit)
        .plain()
        .build(k);
    let well =
        crate::theme::well_state(k, input, crate::view::field::state(s, key, &edit)).key(key);
    crate::view::field::field(k, tr(label), false, well)
}

fn submit_export(s: &mut State, id: String) {
    if !s.ready || s.busy || s.backup_busy || s.backup_export_confirm.as_ref() != Some(&id) {
        return;
    }
    let passphrase = &s.edit(PASSWORD).text;
    if !genmubot_client_core::backup::valid_passphrase(passphrase) {
        crate::view::field::ask_for(s, PASSWORD, |s| {
            let edit = s.edit_mut(PASSWORD);
            edit.set_secure(true);
            edit
        });
        return;
    }
    if *passphrase != s.edit(REPEAT).text {
        crate::view::field::ask_for(s, REPEAT, |s| {
            let edit = s.edit_mut(REPEAT);
            edit.set_secure(true);
            edit
        });
        return;
    }
    let passphrase = std::mem::take(&mut s.edit_mut(PASSWORD).text);
    let include_secrets = s.backup_include_secrets;
    clear_transfer(s);
    s.dispatch(Action::ExportBackup {
        id,
        passphrase,
        include_secrets,
    });
}

fn submit_import(s: &mut State, path: String, encrypted: bool) {
    if !s.ready || s.backup_busy || s.busy || s.backup_import_confirm.as_ref() != Some(&path) {
        return;
    }
    if encrypted && s.edit(PASSWORD).text.is_empty() {
        crate::view::field::ask_for(s, PASSWORD, |s| {
            let edit = s.edit_mut(PASSWORD);
            edit.set_secure(true);
            edit
        });
        return;
    }
    let passphrase = encrypted.then(|| std::mem::take(&mut s.edit_mut(PASSWORD).text));
    s.edits.remove(PASSWORD);
    s.edits.remove(REPEAT);
    s.backup_busy = true;
    s.backup_error = None;
    s.dispatch(Action::ImportBackup { path, passphrase });
}

fn export_confirm_card<H: usage::Host>(s: &State, k: &Kit, id: &str, offline: bool) -> El {
    let valid = genmubot_client_core::backup::valid_passphrase(&s.edit(PASSWORD).text);
    let mismatch = s.edit(PASSWORD).text != s.edit(REPEAT).text;
    let password_marked =
        crate::view::field::state(s, PASSWORD, &s.edit(PASSWORD).secure()).invalid;
    let repeat_marked = crate::view::field::state(s, REPEAT, &s.edit(REPEAT).secure()).invalid;
    let show_short = !valid && password_marked;
    let show_mismatch = mismatch && (!s.edit(REPEAT).text.is_empty() || repeat_marked);
    let include = s.backup_include_secrets;
    let locked = offline || s.busy || s.backup_busy;
    let target_pw = id.to_owned();
    let target_repeat = id.to_owned();
    let target = id.to_owned();
    let mut include_secrets = crate::view::checkbox::Checkbox::new(include)
        .label(tr("包含个人保险箱和连接器登录凭据"))
        .disabled(locked)
        .build(k)
        .key("backup-include-secrets");
    if !locked {
        include_secrets = include_secrets.on_press(|h: &mut H| {
            h.on_main(|s| {
                if !s.backup_busy && !s.busy && s.ready {
                    s.backup_include_secrets = !s.backup_include_secrets;
                }
            })
        });
    }
    col()
        .key("backup-export-dialog")
        .role("dialog")
        .w_full()
        .gap(8.0)
        .padding(12.0)
        .radius(crate::theme::radius::MD)
        .fill(crate::theme::tint(k))
        .child(
            text(tr("下载到这台设备"))
                .font(font(k, 13.0, 600.0))
                .color(k.c.text_base),
        )
        .child(
            text(tr("请设置至少 12 个字符的密码。忘记密码将无法恢复此备份。"))
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted)
                .wrap_anywhere(),
        )
        .child(password_field::<H>(
            s,
            k,
            PASSWORD,
            "备份密码",
            locked,
            move |h: &mut H, tx| {
                if !tx.key_repeat() {
                    let id = target_pw.clone();
                    h.on_main(move |s| submit_export(s, id));
                }
            },
        ))
        .children(show_short.then(|| {
            crate::view::field::field_error(k, t_server("备份密码至少需要 12 个字符。"))
                .key("backup-export-password-error")
        }))
        .child(password_field::<H>(
            s,
            k,
            REPEAT,
            "再次输入备份密码",
            locked,
            move |h: &mut H, tx| {
                if !tx.key_repeat() {
                    let id = target_repeat.clone();
                    h.on_main(move |s| submit_export(s, id));
                }
            },
        ))
        .children(show_mismatch.then(|| {
            crate::view::field::field_error(k, tr("两次输入的密码不一致。"))
                .key("backup-export-mismatch")
        }))
        .child(include_secrets)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .justify_end()
                .center_y()
                .flex_wrap()
                .child(
                    crate::theme::Button::new(tr("取消"))
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .disabled(s.backup_busy)
                        .build(k)
                        .key("backup-export-cancel")
                        .on_press(|h: &mut H| {
                            h.on_main(|s| {
                                if !s.backup_busy {
                                    clear_transfer(s);
                                }
                            })
                        }),
                )
                .child(
                    crate::theme::Button::new(tr("下载"))
                        .variant(ButtonVariant::Submit)
                        .control_size(ControlSize::Small)
                        .disabled(locked)
                        .build(k)
                        .key("backup-export-confirm")
                        .on_press(move |h: &mut H| {
                            let id = target.clone();
                            h.on_main(move |s| submit_export(s, id))
                        }),
                ),
        )
}

fn import_confirm_card<H: usage::Host>(s: &State, k: &Kit, import_path: &str, offline: bool) -> El {
    let encrypted = import_path.to_ascii_lowercase().ends_with(".age");
    let file_label = std::path::Path::new(import_path)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .unwrap_or(import_path);
    let locked = offline || s.backup_busy || s.busy;
    let password_marked = encrypted
        && s.edit(PASSWORD).text.is_empty()
        && crate::view::field::state(s, PASSWORD, &s.edit(PASSWORD).secure()).invalid;
    let path_submit = import_path.to_owned();
    let path_owned = import_path.to_owned();
    let cancel_btn = crate::theme::Button::new(tr("取消"))
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .disabled(s.backup_busy)
        .build(k)
        .key("backup-import-cancel")
        .on_press(|h: &mut H| {
            h.on_main(|s| {
                if !s.backup_busy {
                    clear_transfer(s);
                }
            })
        })
        .press_scale(0.96);
    let confirm_btn = crate::theme::Button::new(tr("导入"))
        .variant(ButtonVariant::Danger)
        .control_size(ControlSize::Small)
        .disabled(locked)
        .build(k)
        .key("backup-import-confirm")
        .on_press(move |h: &mut H| {
            let path = path_owned.clone();
            h.on_main(move |s| submit_import(s, path, encrypted))
        })
        .press_scale(0.96);
    col()
        .key("backup-import-dialog")
        .role("alertdialog")
        .w_full()
        .gap(10.0)
        .padding(12.0)
        .radius(crate::theme::radius::MD)
        .fill(crate::theme::tint(k))
        .child(
            text(tr(
                "用所选备份替换当前工作台的 Bot、对话和配置？当前数据会先自动留存一份备份。",
            ))
            .font(font(k, 13.0, 500.0))
            .color(k.c.text_base)
            .wrap_anywhere(),
        )
        .child(
            text(file_label)
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted)
                .wrap_anywhere(),
        )
        .child(if encrypted {
            password_field::<H>(
                s,
                k,
                PASSWORD,
                "备份密码",
                locked,
                move |h: &mut H, tx| {
                    if !tx.key_repeat() {
                        let path = path_submit.clone();
                        h.on_main(move |s| submit_import(s, path, true));
                    }
                },
            )
        } else {
            text(tr(
                "旧版备份未加密，可能包含登录凭据。请只导入来源可信的文件。",
            ))
            .font(font(k, 12.0, 400.0))
            .color(k.c.text_muted)
            .wrap_anywhere()
        })
        .children(password_marked.then(|| {
            crate::view::field::field_error(k, tr("备份密码")).key("backup-import-password-error")
        }))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .justify_end()
                .center_y()
                .flex_wrap()
                .child(cancel_btn)
                .child(confirm_btn),
        )
}

fn backup_row<H: usage::Host>(h: &H, k: &Kit, index: usize, item: &Value, offline: bool) -> El {
    let s = h.usage_state();
    // Only the workbench has the bubble that says a key's name to a rested finger.
    let key_size = if h.is_main() {
        super::heading_key(s)
    } else {
        super::HEADING_KEY
    };
    let named = |name: String| {
        let main = h.is_main();
        move |key: El| {
            if main {
                crate::view::icon_key::say_name(key, name)
            } else {
                key
            }
        }
    };
    let divided = index > 0;
    let id = item["id"].as_str().unwrap_or("");
    let when = item["created_at"]
        .as_i64()
        .and_then(format_backup_time)
        .unwrap_or_else(|| id.to_owned());
    let size_text = item["size"]
        .as_u64()
        .or_else(|| item["bytes"].as_u64())
        .map_or_else(|| "—".into(), crate::view::composer_attachments::file_size);
    let kind = item["kind"].as_str().unwrap_or("");
    let kind_label = backup_kind_label(kind);
    let includes_space = item["includes_space"] == true;
    let confirming = !id.is_empty() && s.backup_delete_confirm.as_deref() == Some(id);

    let mut meta = row()
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .grow(1.0)
        .min_w(0.0)
        .child(
            text(when)
                .font(tnum(font(k, 13.0, 500.0)))
                .color(k.c.text_base),
        )
        .child(
            text(kind_label)
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted),
        );
    if includes_space {
        meta = meta.child(backup_badge(k, &tr("含我的资料"), k.c.text_accent));
    }

    let mut trailing = row().gap(8.0).center_y().child(
        text(size_text)
            .font(tnum(font(k, 12.0, 400.0)))
            .color(k.c.text_weak),
    );
    if !id.is_empty() {
        if confirming {
            let target = id.to_owned();
            let confirm_btn = crate::theme::Button::new(tr("确认删除"))
                .variant(ButtonVariant::Danger)
                .control_size(ControlSize::Mini)
                .disabled(offline || s.backup_busy || s.busy)
                .build(k)
                .key(format!("backup-delete-confirm-{id}"))
                .on_press(move |h: &mut H| {
                    let target = target.clone();
                    h.on_main(move |s| {
                        if !s.backup_busy && !s.busy && s.ready {
                            s.backup_busy = true;
                            s.backup_error = None;
                            s.dispatch(Action::DeleteBackup { id: target });
                        }
                    })
                })
                .press_scale(0.96);
            let cancel_btn = crate::theme::Button::new(tr("取消"))
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Mini)
                .disabled(s.backup_busy)
                .build(k)
                .key(format!("backup-delete-cancel-{id}"))
                .on_press(|h: &mut H| {
                    h.on_main(|s| {
                        if !s.backup_busy {
                            s.backup_delete_confirm = None;
                        }
                    })
                })
                .press_scale(0.96);
            trailing = trailing.child(cancel_btn).child(confirm_btn);
        } else {
            // Upgrade snapshots contain only the database, not a portable workbench.
            let action_off = offline || s.backup_busy || s.busy;
            if matches!(kind, "daily" | "manual") {
                let export_target = id.to_owned();
                let export_btn = crate::view::icon_key::icon_key_in(
                    format!("backup-export-{id}"),
                    tr("下载"),
                    &crate::view::icons::DOWNLOAD,
                    key_size,
                    k,
                    crate::view::icon_key::Look::default().disabled(action_off),
                    move |h: &mut H| {
                        let target = export_target.clone();
                        h.on_main(move |s| {
                            if !s.backup_busy && !s.busy && s.ready {
                                s.backup_error = None;
                                clear_transfer(s);
                                s.backup_delete_confirm = None;
                                s.backup_export_confirm = Some(target);
                            }
                        })
                    },
                    named(tr("下载")),
                );
                trailing = trailing.child(export_btn);
            }
            let target = id.to_owned();
            let delete_btn = crate::view::icon_key::icon_key_in(
                format!("backup-delete-{id}"),
                tr("删除"),
                &crate::view::icons::TRASH_2,
                key_size,
                k,
                crate::view::icon_key::Look::default().disabled(action_off),
                move |h: &mut H| {
                    let target = target.clone();
                    h.on_main(move |s| {
                        if !s.backup_busy && !s.busy && s.ready {
                            clear_transfer(s);
                            s.backup_delete_confirm = Some(target);
                        }
                    })
                },
                named(tr("删除")),
            );
            trailing = trailing.child(delete_btn);
        }
    }

    let row_key = if id.is_empty() {
        format!("backup-item-idx-{index}")
    } else {
        format!("backup-item-{id}")
    };

    col()
        .key(row_key)
        .w_full()
        .children(divided.then(|| crate::theme::hairline(k).a11y_hidden()))
        .child(
            row()
                .w_full()
                .min_h(36.0)
                .py(6.0)
                .gap(10.0)
                .center_y()
                .justify_between()
                .flex_wrap()
                .child(meta)
                .child(trailing),
        )
        .children(
            (s.backup_export_confirm.as_deref() == Some(id))
                .then(|| export_confirm_card::<H>(s, k, id, offline)),
        )
}

fn backup_badge(k: &Kit, label: &str, ink: Color) -> El {
    row()
        .px(6.0)
        .py(2.0)
        .radius(crate::theme::radius::PILL)
        .fill(crate::theme::tint(k))
        .center_y()
        .child(text(label).font(font(k, 12.0, 500.0)).color(ink))
}

fn backup_kind_label(kind: &str) -> String {
    match kind {
        "daily" => tr("每日自动"),
        "upgrade" | "pre_upgrade" | "pre-upgrade" => tr("升级前"),
        "manual" => tr("手动备份"),
        _ => "—".into(),
    }
}

fn format_backup_time(raw: i64) -> Option<String> {
    let dt = if raw >= 1_000_000_000_000 {
        chrono::DateTime::from_timestamp_millis(raw)?
    } else if raw > 0 {
        chrono::DateTime::from_timestamp(raw, 0)?
    } else {
        return None;
    };
    Some(
        dt.with_timezone(&Local)
            .format("%Y-%m-%d %H:%M")
            .to_string(),
    )
}

/// Everything moves, so it asks first, in place of the rows below.
fn confirm(s: &State, k: &Kit, picked: String) -> El {
    let question = crate::theme::tr("把资料搬到这个文件夹？");
    let details = genmubot_client_core::i18n::t(
        "我的资料和所有 Bot 的记忆、人格、技能、成果物都会搬到 {0}，搬完删掉原来的。搬的时候后台会重启。",
        &[&picked],
    );
    crate::view::confirm_dialog::Confirm::ask(
        k,
        (&question, &details, &crate::theme::tr("搬过去")),
        ("space-folder-cancel", "space-folder-confirm"),
        (true, s.busy, !s.ready),
    )
    .alert(
        s,
        k,
        |s| {
            s.edits.remove(PICKED);
        },
        move |s| {
            s.edits.remove(PICKED);
            s.dispatch(Action::MoveSpace(picked.clone()));
        },
    )
    .key("space-folder-dialog")
}

fn copy_row(s: &State, k: &Kit, key: &str, title: &str, value: &str) -> El {
    // The title keeps its line; a long value wraps inside its own field.
    settings_row(
        title,
        crate::view::copy_field::copy_field(s, k, key, title, value).max_w(300.0),
        k,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};
    use serde_json::json;

    fn tap(rt: &mut Runtime<State>, key: &str) {
        rt.settle_all();
        rt.frame(0.0);
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
    }

    #[test]
    fn backup_section_shows_scope_disclosure_empty_state_and_triggers_backup() {
        let state = State {
            fixture: true,
            ready: true,
            ..State::default()
        };
        let mut rt = Runtime::new(
            state,
            |s, _| backup_section(s, &crate::theme::kit(false)),
            (640.0, 500.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("backup-scope").is_none());
        assert!(rt.find("backup-status").is_none());
        assert!(rt.find("backup-loading").is_some());
        assert!(rt.find("backup-empty").is_none());

        rt.update(|s, _| {
            s.panel_cache
                .insert(BACKUPS.into(), serde_json::json!({"backups": []}));
        });
        rt.frame(0.0);
        assert!(rt.find("backup-loading").is_none());
        assert!(rt.find("backup-empty").is_some());
        let empty_text = tr("还没有工作台备份");
        let empty_count = rt
            .elements()
            .iter()
            .filter(|e| e.text.as_deref() == Some(empty_text.as_str()))
            .count();
        assert_eq!(
            empty_count, 1,
            "empty-state message should appear once, not twice"
        );
        let scope_hint =
            tr("每日自动备份包含对话、配置、保险箱与 Bot 工作区，不包含「我的资料」。");
        assert!(rt.elements().iter().any(|e| {
            e.key.as_deref() == Some("backup-include-space")
                && e.help.as_deref() == Some(scope_hint.as_str())
        }));
        tap(&mut rt, "backup-include-space");
        assert!(rt.state.backup_include_space);
        tap(&mut rt, "backup-create");
        assert!(rt.state.backup_busy);
        assert!(matches!(
            rt.state.actions.last(),
            Some(Action::CreateBackup {
                include_space: true
            })
        ));
    }

    #[test]
    fn a_failed_daily_copy_says_when_and_why_until_one_works() {
        let mut state = State {
            fixture: true,
            ready: true,
            ..State::default()
        };
        let at = 1_733_620_800_000_i64;
        let failed = json!({"at": at, "error": "数据库已损坏"});
        state.panel_cache.insert(
            BACKUPS.into(),
            json!({"last_backup_at": at, "last_failure": failed, "backups": []}),
        );
        let mut rt = Runtime::new(
            state,
            |s, _| backup_section(s, &crate::theme::kit(false)),
            (640.0, 500.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let when = format_backup_time(at).unwrap();
        let words = t("每日自动备份失败（{0}）：{1}", &[&when, "数据库已损坏"]);
        assert!(rt.find("backup-failure").is_some());
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(&words))
        );

        rt.update(|s, _| s.panel_cache.get_mut(BACKUPS).unwrap()["last_failure"] = Value::Null);
        rt.settle_all();
        rt.frame(1.0);
        assert!(rt.find("backup-failure").is_none());
    }

    #[test]
    fn backup_section_lists_archives_and_requires_two_step_delete_confirmation() {
        let mut state = State {
            fixture: true,
            ready: true,
            ..State::default()
        };
        state.panel_cache.insert(
            BACKUPS.into(),
            json!({
                "directory": "/Users/test/.genmubot/backups",
                "last_backup_at": 1_733_620_800_000_i64,
                "backups": [
                    {
                        "id": "2026-12-08",
                        "kind": "daily",
                        "size": 12_500_000,
                        "created_at": 1_733_620_800_000_i64,
                        "includes_space": false
                    },
                    {
                        "id": "manual-1",
                        "kind": "manual",
                        "size": 52_000_000,
                        "created_at": 1_733_624_400_000_i64,
                        "includes_space": true
                    }
                ]
            }),
        );
        let mut rt = Runtime::new(
            state,
            |s, _| backup_section(s, &crate::theme::kit(false)),
            (640.0, 500.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("backup-dir").is_some());
        assert!(rt.find("backup-item-2026-12-08").is_some());
        assert!(rt.find("backup-item-manual-1").is_some());
        let all_text: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(all_text.contains(&tr("每日自动")), "{all_text:?}");
        assert!(all_text.contains(&tr("手动备份")), "{all_text:?}");
        assert!(all_text.contains(&tr("含我的资料")), "{all_text:?}");

        // First click arms inline confirmation without deleting, with Cancel left of Delete.
        tap(&mut rt, "backup-delete-2026-12-08");
        assert_eq!(
            rt.state.backup_delete_confirm.as_deref(),
            Some("2026-12-08")
        );
        assert!(rt.state.actions.is_empty());
        let cancel_x = rt.find("backup-delete-cancel-2026-12-08").unwrap().0;
        let confirm_x = rt.find("backup-delete-confirm-2026-12-08").unwrap().0;
        assert!(
            cancel_x < confirm_x,
            "Cancel must sit left of Confirm Delete ({cancel_x} vs {confirm_x})"
        );

        // Cancel disarms confirmation.
        tap(&mut rt, "backup-delete-cancel-2026-12-08");
        assert!(rt.state.backup_delete_confirm.is_none());

        // Arm again and confirm dispatches Action::DeleteBackup.
        tap(&mut rt, "backup-delete-2026-12-08");
        tap(&mut rt, "backup-delete-confirm-2026-12-08");
        assert!(rt.state.backup_busy);
        assert!(matches!(
            rt.state.actions.last(),
            Some(Action::DeleteBackup { id }) if id == "2026-12-08"
        ));
    }

    #[test]
    fn backup_rows_with_empty_ids_use_unique_index_fallback_keys() {
        let mut state = State {
            fixture: true,
            ready: true,
            ..State::default()
        };
        state.panel_cache.insert(
            BACKUPS.into(),
            json!({
                "backups": [
                    {"id": "", "kind": "manual", "size": 1024, "created_at": 1_733_620_800_000_i64},
                    {"kind": "daily", "size": 2048, "created_at": 1_733_624_400_000_i64}
                ]
            }),
        );
        let mut rt = Runtime::new(
            state,
            |s, _| backup_section(s, &crate::theme::kit(false)),
            (640.0, 500.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.find("backup-item-idx-0").is_some());
        assert!(rt.find("backup-item-idx-1").is_some());
    }

    #[test]
    fn only_a_personal_desktop_reads_personal_folders() {
        for team in [false, true] {
            let mut s = State::default();
            if team {
                s.boot["team"] = json!({"user":"owner"});
            }
            read_folder(&mut s);
            assert_eq!(
                s.actions
                    .iter()
                    .any(|a| matches!(a, Action::ReadPanel(p) if p == PATH)),
                !team && !crate::view::quota::PHONE
            );
        }
    }

    struct RemoteSessionHooks;
    impl crate::hooks::SessionHooks for RemoteSessionHooks {
        fn is_remote_workbench(&self, _s: &State) -> bool {
            true
        }
    }
    impl crate::hooks::ClientHooks for RemoteSessionHooks {
        fn session(&self) -> &dyn crate::hooks::SessionHooks {
            self
        }
    }

    #[test]
    fn remote_workbench_hides_backup_dir_and_space_folder_and_skips_space_folder_read() {
        let mut local_state = State {
            fixture: true,
            ready: true,
            ..State::default()
        };
        local_state.panel_cache.insert(
            BACKUPS.into(),
            json!({
                "directory": "/Users/test/.genmubot/backups",
                "backups": []
            }),
        );
        crate::view::panels::open(&mut local_state, PAGE, None);
        assert!(
            local_state
                .actions
                .iter()
                .any(|a| matches!(a, Action::ReadPanel(p) if p == PATH)),
            "local personal workbench must read /space/folder"
        );
        local_state
            .panel_cache
            .insert(PATH.into(), json!({"path": "/Users/test/Genmubot"}));
        let mut local_rt = Runtime::new(
            local_state,
            |s, _| page(s, &crate::theme::kit(false)),
            (720.0, 600.0),
            Env::new(false, 1.0),
        );
        local_rt.frame(0.0);
        assert!(local_rt.find("space-folder-move").is_some());
        assert!(local_rt.find("backup-dir").is_some());

        let mut remote_state = State {
            fixture: true,
            ready: true,
            hooks: std::sync::Arc::new(RemoteSessionHooks),
            ..State::default()
        };
        remote_state.panel_cache.insert(
            BACKUPS.into(),
            json!({
                "directory": "/srv/genmubot-cloud/home/.genmubot/backups",
                "backups": []
            }),
        );
        crate::view::panels::open(&mut remote_state, PAGE, None);
        assert!(
            !remote_state
                .actions
                .iter()
                .any(|a| matches!(a, Action::ReadPanel(p) if p == PATH)),
            "remote/cloud workbench must not read /space/folder"
        );
        remote_state.panel_cache.insert(
            PATH.into(),
            json!({"path": "/srv/genmubot-cloud/home/Genmubot"}),
        );
        remote_state
            .panel_cache
            .insert("/settings".into(), json!({"data_dir": "/srv/remote"}));
        let mut remote_rt = Runtime::new(
            remote_state,
            |s, _| page(s, &crate::theme::kit(false)),
            (720.0, 600.0),
            Env::new(false, 1.0),
        );
        remote_rt.frame(0.0);
        assert!(remote_rt.find("space-folder-move").is_none());
        assert!(remote_rt.find("backup-dir").is_none());
        assert!(remote_rt.find("storage-data").is_none());
    }

    #[test]
    fn backup_size_distinguishes_missing_from_zero() {
        let state = State {
            fixture: true,
            ready: true,
            ..State::default()
        };
        let mut rt = Runtime::new(
            state,
            |s, _| backup_section(s, &crate::theme::kit(false)),
            (640.0, 500.0),
            Env::new(false, 1.0),
        );
        for (mut item, expected) in [
            (json!({}), "—"),
            (json!({"size": -1}), "—"),
            (json!({"size": 0, "bytes": 512}), "0 B"),
            (json!({"bytes": 512}), "512 B"),
            (json!({"size": null, "bytes": 1024}), "1.0 KB"),
        ] {
            item["kind"] = json!("daily");
            rt.update(move |s, _| {
                s.panel_cache
                    .insert(BACKUPS.into(), json!({"backups": [item]}));
            });
            rt.frame(0.0);
            assert!(
                rt.elements()
                    .iter()
                    .any(|e| e.text.as_deref() == Some(expected)),
                "missing backup size {expected}"
            );
        }
    }

    #[test]
    fn only_workbench_backups_offer_export() {
        for (kind, label) in [
            ("daily", tr("每日自动")),
            ("manual", tr("手动备份")),
            ("upgrade", tr("升级前")),
            ("pre_upgrade", tr("升级前")),
            ("pre-upgrade", tr("升级前")),
            ("", "—".into()),
            ("unknown", "—".into()),
        ] {
            let mut state = State {
                fixture: true,
                ready: true,
                ..State::default()
            };
            state.panel_cache.insert(
                BACKUPS.into(),
                json!({"backups": [{"id": "sample", "kind": kind, "size": 4096}]}),
            );
            let mut rt = Runtime::new(
                state,
                |s, _| backup_section(s, &crate::theme::kit(false)),
                (640.0, 560.0),
                Env::new(false, 1.0),
            );
            rt.frame(0.0);
            assert!(
                rt.elements()
                    .iter()
                    .any(|e| e.text.as_deref() == Some(label.as_str())),
                "missing backup label for {kind:?}"
            );
            assert!(rt.find("backup-delete-sample").is_some(), "{kind}");
            assert_eq!(
                rt.find("backup-export-sample").is_some(),
                matches!(kind, "daily" | "manual"),
                "{kind}"
            );
        }
    }

    #[test]
    fn backup_passwords_confirm_separately_and_do_not_cross_workbenches() {
        for width in [360.0, 900.0] {
            let mut state = State {
                fixture: true,
                ready: true,
                ..State::default()
            };
            const NAME: &str = "20261208-120000-manual";
            state.panel_cache.insert(
                BACKUPS.into(),
                json!({"backups":[{"id":NAME,"kind":"manual"}]}),
            );
            let mut rt = Runtime::new(
                state,
                |s, _| backup_section(s, &crate::theme::kit(false)),
                (width, 820.),
                Env::new(false, 1.0),
            );
            tap(&mut rt, &format!("backup-export-{NAME}"));
            tap(&mut rt, "backup-include-secrets");
            assert!(rt.state.backup_include_secrets);
            rt.update(|s, _| {
                s.edits.insert(
                    PASSWORD.into(),
                    TextEdit::new("sample test phrase").secure(),
                );
                s.edits
                    .insert(REPEAT.into(), TextEdit::new("does not match").secure());
            });
            rt.frame(0.);
            assert!(!rt.elements().iter().any(|e| {
                e.text
                    .as_deref()
                    .is_some_and(|t| t.contains("sample test phrase"))
            }));
            tap(&mut rt, "backup-export-confirm");
            assert!(rt.state.actions.is_empty());
            tap(&mut rt, "backup-export-cancel");
            assert!(!rt.state.backup_include_secrets);
            assert!(!rt.state.edits.contains_key(PASSWORD));
            rt.update(|s, _| {
                s.backup_import_confirm = Some("saved.tar.gz.age".into());
            });
            tap(&mut rt, "backup-import-confirm");
            assert!(rt.state.actions.is_empty());
            rt.update(|s, _| {
                s.edits.insert(
                    PASSWORD.into(),
                    TextEdit::new("sample test phrase").secure(),
                );
            });
            tap(&mut rt, "backup-import-confirm");
            assert!(
                matches!(rt.state.actions.last(),Some(Action::ImportBackup{passphrase:Some(p),..}) if p=="sample test phrase")
            );
            assert!(!rt.state.edits.contains_key(PASSWORD));
            rt.update(|s, _| {
                s.backup_import_confirm = Some("saved.tar.gz.age".into());
                s.edits.insert(
                    PASSWORD.into(),
                    TextEdit::new("sample test phrase").secure(),
                );
                crate::controller::reset_for_workbench_switch(s);
            });
            assert!(rt.state.backup_import_confirm.is_none());
            assert!(!rt.state.edits.contains_key(PASSWORD));
        }
    }

    #[test]
    fn backup_export_and_import_confirmation_dispatch_expected_actions() {
        let mut state = State {
            fixture: true,
            ready: true,
            ..State::default()
        };
        state.panel_cache.insert(
            BACKUPS.into(),
            json!({
                "backups": [
                    {
                        "id": "20261208-120000-manual",
                        "kind": "manual",
                        "size": 4096,
                        "created_at": 1_733_620_800_000_i64,
                        "includes_space": true
                    }
                ]
            }),
        );
        let mut rt = Runtime::new(
            state,
            |s, _| backup_section(s, &crate::theme::kit(false)),
            (640.0, 560.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(texts.contains(&tr("工作台数据备份")), "{texts:?}");

        tap(&mut rt, "backup-export-20261208-120000-manual");
        assert!(rt.state.actions.is_empty());
        assert!(rt.find("backup-export-dialog").is_some());
        assert!(!rt.state.backup_include_secrets);
        rt.update(|s, _| {
            s.edits
                .insert(PASSWORD.into(), TextEdit::new("a test phrase").secure());
            s.edits
                .insert(REPEAT.into(), TextEdit::new("a test phrase").secure());
        });
        rt.frame(0.0);
        tap(&mut rt, "backup-export-confirm");
        assert!(!rt.state.edits.contains_key(PASSWORD));
        assert!(!rt.state.edits.contains_key(REPEAT));
        assert!(matches!(
            rt.state.actions.last(),
            Some(Action::ExportBackup { id, passphrase, include_secrets:false }) if id == "20261208-120000-manual" && passphrase=="a test phrase"
        ));

        tap(&mut rt, "backup-import");
        assert!(matches!(
            rt.state.actions.last(),
            Some(Action::PickImportBackup)
        ));

        rt.update(|s, _| {
            s.actions.clear();
            s.backup_import_confirm = Some("/tmp/genmubot-backup-manual.tar.gz".into());
        });
        rt.frame(0.0);
        assert!(rt.find("backup-import-dialog").is_some());
        assert!(rt.elements().iter().any(|e| {
            e.text.as_deref()
                == Some(
                    tr("用所选备份替换当前工作台的 Bot、对话和配置？当前数据会先自动留存一份备份。")
                        .as_str(),
                )
        }));

        tap(&mut rt, "backup-import-cancel");
        assert!(rt.state.backup_import_confirm.is_none());
        assert!(rt.state.actions.is_empty());

        rt.update(|s, _| {
            s.backup_import_confirm = Some("/tmp/genmubot-backup-manual.tar.gz".into());
        });
        rt.frame(0.0);
        tap(&mut rt, "backup-import-confirm");
        assert!(rt.state.backup_busy);
        assert_eq!(
            rt.state.backup_import_confirm.as_deref(),
            Some("/tmp/genmubot-backup-manual.tar.gz")
        );
        assert!(matches!(
            rt.state.actions.last(),
            Some(Action::ImportBackup { path, passphrase:None }) if path == "/tmp/genmubot-backup-manual.tar.gz"
        ));
    }

    #[test]
    fn backup_forms_keep_primary_lit_and_mark_missing_passphrase_and_disable_when_offline() {
        let mut state = State {
            fixture: true,
            ready: true,
            ..State::default()
        };
        state.panel_cache.insert(
            BACKUPS.into(),
            json!({"backups": [{"id": "m1", "kind": "manual", "size": 1024}]}),
        );
        let mut rt = Runtime::new(
            state,
            |s, _| backup_section(s, &crate::theme::kit(false)),
            (640.0, 680.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        tap(&mut rt, "backup-export-m1");
        // Pressing Export with blank password focuses and marks the password field with error.
        tap(&mut rt, "backup-export-confirm");
        assert!(rt.state.actions.is_empty());
        assert!(rt.state.edit(PASSWORD).focused);
        assert!(rt.find("backup-export-password-error").is_some());

        // Offline state disables backup mutations.
        rt.update(|s, _| s.ready = false);
        rt.frame(0.0);
        for key in [
            "backup-create",
            "backup-import",
            "backup-export-confirm",
            "backup-include-space",
        ] {
            assert!(
                rt.elements()
                    .iter()
                    .any(|e| e.key.as_deref() == Some(key) && e.disabled),
                "{key} must be disabled when offline"
            );
        }
    }
}
