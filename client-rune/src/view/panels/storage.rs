//! Settings → Storage: the folder the primary keeps My files and every Bot's own folder in, and
//! where this device saves what it downloads (docs/space.md).
use super::{settings_row, small_action, usage};
use crate::model::{Action, State};
use crate::theme::{FocusHalo as _, font, tnum, tr};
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
    s.backup_import_confirm = None;
    s.backup_export_confirm = None;
    s.backup_include_secrets = false;
    s.edits.remove(PASSWORD);
    s.edits.remove(REPEAT);
}

pub fn personal_desktop(s: &State) -> bool {
    cfg!(any(target_os = "macos", target_os = "linux", windows)) && s.team().is_none()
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
    let here = personal_desktop(s) && !s.hooks.session().is_remote_workbench(s);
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
            .control_size(rune_kit::ControlSize::Small)
            .disabled(s.busy)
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
                .child(shown(location))
                .child(change),
            k,
        ));
        if let Some(failed) = kept["failed"].as_str() {
            advanced_rows.push(crate::view::notice::danger(k, crate::theme::tr(failed)));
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
        downloads = downloads
            .child(shown(s.download_folder.clone()))
            .child(small_action(
                k,
                "download-folder-ask",
                "每次询问",
                false,
                |s| {
                    s.download_folder.clear();
                },
            ));
    }
    common_rows.push(settings_row(
        "下载位置",
        downloads.child(
            crate::theme::Button::new(crate::theme::tr("更改"))
                .variant(rune_kit::ButtonVariant::Neutral)
                .control_size(rune_kit::ControlSize::Small)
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
    let mut page = col().w_full().gap(16.0).child(
        col()
            .w_full()
            .gap(5.0)
            .child(super::heading(k, "常用", None))
            .child(super::list(k, common_rows)),
    );
    if s.team().is_none() {
        page = page.child(backup_section(s, k));
    }
    if !advanced_rows.is_empty() {
        page = page.child(
            col()
                .w_full()
                .gap(5.0)
                .child(super::heading(k, "高级存储", None))
                .child(super::list(k, advanced_rows)),
        );
    }
    if personal_desktop(s)
        && let Some((line, below)) = s.hooks.navigation().primary_server_section(s, k, None)
    {
        let server_rows: Vec<El> = [line].into_iter().chain(below).collect();
        page = page.child(
            col()
                .w_full()
                .gap(5.0)
                .child(super::heading(k, "主服务器迁移", None))
                .child(super::list(k, server_rows)),
        );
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
    let directory = (personal_desktop(s) && !s.hooks.session().is_remote_workbench(s))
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

    let include_space = s.backup_include_space;
    let include_toggle = row()
        .key("backup-include-space")
        .role("checkbox")
        .checked(include_space)
        .label(tr("同时备份「我的资料」"))
        .focusable(true)
        .focus_halo(k, crate::theme::radius::MD)
        .min_h(28.0)
        .px(6.0)
        .gap(8.0)
        .center_y()
        .radius(crate::theme::radius::MD)
        .hover(crate::theme::hover_fill(k))
        .on_press(|h: &mut H| {
            h.on_main(|s| {
                if !s.backup_busy {
                    s.backup_include_space = !s.backup_include_space;
                }
            })
        })
        .child(crate::view::checkbox::mark(k, include_space))
        .child(
            text(tr("同时备份「我的资料」"))
                .font(font(k, 13.0, 400.0))
                .color(k.c.text_base),
        );

    let import_button = crate::theme::Button::new(tr("导入备份…"))
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .disabled(s.backup_busy || s.busy)
        .build(k)
        .key("backup-import")
        .on_press(|h: &mut H| {
            h.on_main(|s| {
                if !s.backup_busy && !s.busy {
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
        .disabled(s.backup_busy || s.busy)
        .build(k)
        .key("backup-create")
        .on_press(|h: &mut H| {
            h.on_main(|s| {
                if !s.backup_busy && !s.busy {
                    s.backup_busy = true;
                    s.backup_error = None;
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
        .child(
            text(tr(
                "每日自动备份包含对话、配置、保险箱与 Bot 工作区，不包含「我的资料」。",
            ))
            .key("backup-scope")
            .font(font(k, 12.0, 400.0))
            .color(k.c.text_muted)
            .wrap_anywhere(),
        )
        .children(has_status.then_some(status_block))
        .child(controls);

    if let Some(import_path) = &s.backup_import_confirm {
        content = content.child(import_confirm_card::<H>(s, k, import_path));
    }

    if let Some(error) = &s.backup_error {
        content = content.child(
            row()
                .key("backup-error")
                .role("alert")
                .w_full()
                .px(10.0)
                .py(6.0)
                .radius(crate::theme::radius::MD)
                .fill(k.c.danger.bg)
                .child(
                    text(t_server(error))
                        .font(font(k, 12.0, 400.0))
                        .color(crate::theme::danger(k))
                        .wrap_anywhere(),
                ),
        );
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
                .map(|(i, item)| backup_row::<H>(s, k, i, item)),
        );
        content = content.child(list);
    }

    col()
        .key("backup-section")
        .w_full()
        .gap(5.0)
        .child(super::heading(k, "工作台数据备份", None))
        .child(usage::bubble(content, k))
}

fn password_field<H: usage::Host>(
    s: &State,
    k: &Kit,
    key: &'static str,
    label: &'static str,
) -> El {
    let edit = s.edit(key).secure();
    let input = TextInput::new(&edit)
        .label(tr(label))
        .placeholder(tr(label))
        .secure()
        .width(None)
        .height(34.0)
        .on_edit(move |h: &mut H| {
            let edit = h.edit_mut(key);
            edit.set_secure(true);
            edit
        })
        .plain()
        .build(k);
    crate::theme::well(k, input, edit.focused).key(key)
}

fn export_confirm_card<H: usage::Host>(s: &State, k: &Kit, id: &str) -> El {
    let valid = genmubot_client_core::backup::valid_passphrase(&s.edit(PASSWORD).text);
    let mismatch = s.edit(PASSWORD).text != s.edit(REPEAT).text;
    let show_mismatch = mismatch && !s.edit(REPEAT).text.is_empty();
    let include = s.backup_include_secrets;
    let target = id.to_owned();
    col()
        .key("backup-export-dialog")
        .role("dialog")
        .w_full()
        .gap(8.0)
        .padding(12.0)
        .radius(crate::theme::radius::MD)
        .fill(crate::theme::tint(k))
        .border(1.0, k.c.border_muted)
        .child(
            text(tr("加密导出"))
                .font(font(k, 13.0, 600.0))
                .color(k.c.text_base),
        )
        .child(
            text(tr("请设置至少 12 个字符的密码。忘记密码将无法恢复此备份。"))
                .font(font(k, 12.0, 400.0))
                .color(k.c.text_muted)
                .wrap_anywhere(),
        )
        .child(password_field::<H>(s, k, PASSWORD, "备份密码"))
        .child(password_field::<H>(s, k, REPEAT, "再次输入备份密码"))
        .children(show_mismatch.then(|| {
            text(tr("两次输入的密码不一致。"))
                .font(font(k, 12.0, 400.0))
                .color(crate::theme::danger(k))
                .wrap_anywhere()
        }))
        .child(
            row()
                .key("backup-include-secrets")
                .role("checkbox")
                .checked(include)
                .focusable(true)
                .label(tr("包含个人保险箱和连接器登录凭据"))
                .focus_halo(k, crate::theme::radius::MD)
                .min_h(32.0)
                .gap(8.0)
                .center_y()
                .on_press(|h: &mut H| {
                    h.on_main(|s| s.backup_include_secrets = !s.backup_include_secrets)
                })
                .child(crate::view::checkbox::mark(k, include))
                .child(
                    text(tr("包含个人保险箱和连接器登录凭据"))
                        .font(font(k, 12.0, 400.0))
                        .color(k.c.text_base)
                        .wrap_anywhere()
                        .grow(1.)
                        .min_w(0.),
                ),
        )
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
                        .build(k)
                        .key("backup-export-cancel")
                        .on_press(|h: &mut H| h.on_main(clear_transfer)),
                )
                .child(
                    crate::theme::Button::new(tr("加密导出"))
                        .control_size(ControlSize::Small)
                        .disabled(!valid || mismatch || s.busy || s.backup_busy)
                        .build(k)
                        .key("backup-export-confirm")
                        .on_press(move |h: &mut H| {
                            let id = target.clone();
                            h.on_main(move |s| {
                                let passphrase = &s.edit(PASSWORD).text;
                                if s.busy
                                    || s.backup_busy
                                    || s.backup_export_confirm.as_ref() != Some(&id)
                                    || !genmubot_client_core::backup::valid_passphrase(passphrase)
                                    || *passphrase != s.edit(REPEAT).text
                                {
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
                            })
                        }),
                ),
        )
}

fn import_confirm_card<H: usage::Host>(s: &State, k: &Kit, import_path: &str) -> El {
    let encrypted = import_path.to_ascii_lowercase().ends_with(".age");
    let file_label = std::path::Path::new(import_path)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .unwrap_or(import_path);
    let path_owned = import_path.to_owned();
    let cancel_btn = crate::theme::Button::new(tr("取消"))
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .disabled(s.backup_busy)
        .build(k)
        .key("backup-import-cancel")
        .on_press(|h: &mut H| h.on_main(clear_transfer))
        .press_scale(0.96);
    let confirm_btn = crate::theme::Button::new(tr("确认导入"))
        .variant(ButtonVariant::Danger)
        .control_size(ControlSize::Small)
        .disabled(s.backup_busy || s.busy || (encrypted && s.edit(PASSWORD).text.is_empty()))
        .build(k)
        .key("backup-import-confirm")
        .on_press(move |h: &mut H| {
            let path = path_owned.clone();
            h.on_main(move |s| {
                if !s.backup_busy && !s.busy && s.backup_import_confirm.as_ref() == Some(&path) {
                    let passphrase =
                        encrypted.then(|| std::mem::take(&mut s.edit_mut(PASSWORD).text));
                    if passphrase.as_ref().is_some_and(String::is_empty) {
                        return;
                    }
                    s.backup_busy = true;
                    s.backup_error = None;
                    clear_transfer(s);
                    s.dispatch(Action::ImportBackup { path, passphrase });
                }
            })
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
        .border(1.0, k.c.border_muted)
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
            password_field::<H>(s, k, PASSWORD, "备份密码")
        } else {
            text(tr(
                "旧版备份未加密，可能包含登录凭据。请只导入来源可信的文件。",
            ))
            .font(font(k, 12.0, 400.0))
            .color(k.c.text_muted)
            .wrap_anywhere()
        })
        .child(
            row()
                .w_full()
                .gap(8.0)
                .justify_end()
                .center_y()
                .child(cancel_btn)
                .child(confirm_btn),
        )
}

fn backup_row<H: usage::Host>(s: &State, k: &Kit, index: usize, item: &Value) -> El {
    let divided = index > 0;
    let id = item["id"].as_str().unwrap_or("");
    let when = item["created_at"]
        .as_i64()
        .and_then(format_backup_time)
        .unwrap_or_else(|| id.to_owned());
    let size = item["size"]
        .as_u64()
        .or_else(|| item["bytes"].as_u64())
        .unwrap_or_default();
    let size_text = crate::view::composer_attachments::file_size(size);
    let kind = item["kind"].as_str().unwrap_or("");
    let kind_label = backup_kind_label(kind);
    let includes_space = item["includes_space"] == true;
    let confirming = !id.is_empty() && s.backup_delete_confirm.as_deref() == Some(id);

    let mut meta = row()
        .gap(6.0)
        .center_y()
        .flex_wrap()
        .grow(1.0)
        .min_w(0.0)
        .child(
            text(when)
                .font(tnum(font(k, 13.0, 500.0)))
                .color(k.c.text_base),
        )
        .child(backup_badge(k, &kind_label, k.c.text_weak));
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
                .disabled(s.backup_busy || s.busy)
                .build(k)
                .key(format!("backup-delete-confirm-{id}"))
                .on_press(move |h: &mut H| {
                    let target = target.clone();
                    h.on_main(move |s| {
                        if !s.backup_busy && !s.busy {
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
                        s.backup_delete_confirm = None;
                    })
                })
                .press_scale(0.96);
            trailing = trailing.child(confirm_btn).child(cancel_btn);
        } else {
            // Upgrade snapshots contain only the database, not a portable workbench.
            if matches!(kind, "daily" | "manual") {
                let export_target = id.to_owned();
                let export_btn = crate::theme::Button::new(tr("导出"))
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Mini)
                    .disabled(s.backup_busy || s.busy)
                    .build(k)
                    .key(format!("backup-export-{id}"))
                    .on_press(move |h: &mut H| {
                        let target = export_target.clone();
                        h.on_main(move |s| {
                            if !s.backup_busy && !s.busy {
                                s.backup_error = None;
                                clear_transfer(s);
                                s.backup_delete_confirm = None;
                                s.backup_export_confirm = Some(target);
                            }
                        })
                    })
                    .press_scale(0.96);
                trailing = trailing.child(export_btn);
            }
            let target = id.to_owned();
            let delete_btn = crate::theme::Button::new(tr("删除"))
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Mini)
                .disabled(s.backup_busy || s.busy)
                .build(k)
                .key(format!("backup-delete-{id}"))
                .on_press(move |h: &mut H| {
                    let target = target.clone();
                    h.on_main(move |s| {
                        clear_transfer(s);
                        s.backup_delete_confirm = Some(target);
                    })
                })
                .press_scale(0.96);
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
                .then(|| export_confirm_card::<H>(s, k, id)),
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
        "manual" | "" => tr("手动备份"),
        other => other.to_owned(),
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
        (true, s.busy, false),
    )
    .card(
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
        assert!(rt.find("backup-scope").is_some());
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
        assert!(rt.elements().iter().any(|e| {
            e.text.as_deref()
                == Some(
                    tr("每日自动备份包含对话、配置、保险箱与 Bot 工作区，不包含「我的资料」。")
                        .as_str(),
                )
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

        // First click arms inline confirmation without deleting.
        tap(&mut rt, "backup-delete-2026-12-08");
        assert_eq!(
            rt.state.backup_delete_confirm.as_deref(),
            Some("2026-12-08")
        );
        assert!(rt.state.actions.is_empty());
        assert!(rt.find("backup-delete-confirm-2026-12-08").is_some());
        assert!(rt.find("backup-delete-cancel-2026-12-08").is_some());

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

    struct RemoteSessionHooks;
    impl crate::hooks::SessionHooks for RemoteSessionHooks {
        fn is_remote_workbench(&self, _s: &State) -> bool {
            true
        }
    }
    impl crate::hooks::NavigationHooks for RemoteSessionHooks {}
    impl crate::hooks::DecoratorHooks for RemoteSessionHooks {}
    impl crate::hooks::RuntimeHooks for RemoteSessionHooks {}
    impl crate::hooks::ClientHooks for RemoteSessionHooks {
        fn session(&self) -> &dyn crate::hooks::SessionHooks {
            self
        }
        fn navigation(&self) -> &dyn crate::hooks::NavigationHooks {
            self
        }
        fn decorators(&self) -> &dyn crate::hooks::DecoratorHooks {
            self
        }
        fn runtime(&self) -> &dyn crate::hooks::RuntimeHooks {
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
    fn only_workbench_backups_offer_export() {
        for kind in [
            "daily",
            "manual",
            "upgrade",
            "pre_upgrade",
            "pre-upgrade",
            "",
            "unknown",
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
        assert!(rt.state.backup_import_confirm.is_none());
        assert!(matches!(
            rt.state.actions.last(),
            Some(Action::ImportBackup { path, passphrase:None }) if path == "/tmp/genmubot-backup-manual.tar.gz"
        ));
    }
}
