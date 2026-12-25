//! Genmubot's own Windows installer and uninstaller: one Rune window over NSIS.
//! NSIS still does the work (files, shortcuts, registry); this only draws it.
//! The in-app updater's silent install (`/S`) goes straight to NSIS without a window.
//! Installed without the payload as GenmubotUninstall.exe, `--uninstall` is the Windows
//! uninstall entry: a copy outside the install folder runs NSIS's Uninstall.exe in place,
//! then removes what NSIS cannot while it runs, and the local data when asked.
#![cfg_attr(all(target_os = "windows", not(test)), windows_subsystem = "windows")]

use genmubot_client_core::i18n::{self, t};
use genmubot_rune::theme::radius;
use rune::{
    App, AppHandle, AppSpec, Chrome, Color, Cx, El, Icon, TextStyle, Tx, col, el, icon, row, text,
};
use std::{
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

#[path = "../profiles.rs"]
mod profiles;

/// The NSIS installer scripts/build-windows.py builds; empty in every other build.
const PAYLOAD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/setup-payload.exe"));
const ART: &[u8] = include_bytes!("../../assets/icon-tile.png");
const WEBVIEW2: &str = "https://go.microsoft.com/fwlink/p/?LinkId=2124703";
const SIZE: (f32, f32) = (520.0, 340.0);
const UNINSTALL: &str = "--uninstall";
const UNINSTALL_FROM: &str = "--uninstall-from";

static CLOSE: Icon = Icon {
    name: "setup-close",
    view: 16.0,
    body: r#"<path d="m3 3 10 10M13 3 3 13" stroke="currentColor"/>"#,
};

static CHECK: Icon = Icon {
    name: "setup-check",
    view: 16.0,
    body: r#"<path d="m3.5 8.5 3 3 6-7" stroke="currentColor"/>"#,
};

#[derive(Clone, Copy, PartialEq, Debug)]
enum Failure {
    WebView,
    Running,
    Data,
    Other(i32),
}

#[derive(Default, PartialEq, Debug)]
enum Step {
    #[default]
    Welcome,
    Working,
    Done,
    Failed(Failure),
}

#[derive(Default)]
struct State {
    step: Step,
    started: f64,
    now: f64,
    art: Option<rune::Pixels>,
    handle: Option<AppHandle<State>>,
    /// The install folder, when this window uninstalls.
    uninstall: Option<PathBuf>,
    /// Only this window's successful NSIS run permits a later data-cleanup retry.
    uninstalled: bool,
    purge: bool,
    /// The finished install's choices.
    open: bool,
    desktop: bool,
    /// The window was closed while working: the result applies, out of sight, when done.
    closed: bool,
}

/// NSIS exit codes from client-rune/preview-installer.nsi.
fn outcome(code: i32) -> Result<(), Failure> {
    match code {
        0 => Ok(()),
        3 => Err(Failure::WebView),
        4 | 5 => Err(Failure::Running),
        code => Err(Failure::Other(code)),
    }
}

/// Runs the carried NSIS installer from a private temporary folder; its exit code.
fn run_nsis(args: &[OsString]) -> i32 {
    if PAYLOAD.is_empty() {
        return -1;
    }
    let Ok(dir) = tempfile::Builder::new().prefix("genmubot-setup").tempdir() else {
        return -1;
    };
    let path = dir.path().join("Genmubot-nsis.exe");
    if std::fs::write(&path, PAYLOAD).is_err() {
        return -1;
    }
    std::process::Command::new(&path)
        .args(args)
        .status()
        .ok()
        .and_then(|status| status.code())
        .unwrap_or(-1)
}

/// NSIS copies an uninstaller elsewhere and returns at once unless `_?=` names its folder,
/// which must come last and unquoted.
fn run_in_place(nsis: &Path, dir: &Path) -> i32 {
    let mut command = Command::new(nsis);
    command.arg("/S");
    let in_place = format!("_?={}", dir.display());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::raw_arg(&mut command, in_place);
    #[cfg(not(windows))]
    command.arg(in_place);
    command
        .status()
        .ok()
        .and_then(|status| status.code())
        .unwrap_or(-1)
}

/// The desktop profiles and startup log only. The adjacent CLI installations
/// and their login state outlive the app, even after an explicit data purge.
fn data_folders() -> Vec<PathBuf> {
    data_folders_at(
        std::env::var_os("USERPROFILE").as_deref().map(Path::new),
        std::env::var_os("LOCALAPPDATA").as_deref().map(Path::new),
    )
}

fn data_folders_at(home: Option<&Path>, local: Option<&Path>) -> Vec<PathBuf> {
    let mut folders: Vec<_> = home
        .filter(|home| home.is_absolute())
        .map(profiles::all)
        .unwrap_or_default()
        .into_iter()
        .map(|(folder, _)| folder)
        .collect();
    if let Some(local) = local.filter(|local| local.is_absolute()) {
        folders.extend(profiles::real_child(local, Path::new("Genmubot Rune")));
    }
    folders
}

fn purge_app_data(folder: &Path) -> io::Result<()> {
    if folder
        .file_name()
        .and_then(|s| s.to_str())
        .and_then(profiles::number)
        .is_none()
    {
        return fs::remove_dir_all(folder);
    }
    // Some older desktop versions put CLI settings in the app's private HOME.
    // Leave those in place, including on reinstall. Never traverse a junction.
    let mut preserved = false;
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if matches!(
            name.as_str(),
            ".codex" | ".claude" | ".claude.json" | ".opencode" | ".cursor" | ".gemini"
        ) {
            preserved = true;
        } else if entry.file_type()?.is_dir() {
            fs::remove_dir_all(entry.path())?;
        } else {
            fs::remove_file(entry.path())?;
        }
    }
    if !preserved {
        fs::remove_dir(folder)?;
    }
    Ok(())
}

fn uninstall(
    dir: &Path,
    purge: bool,
    data: &[PathBuf],
    uninstalled: &mut bool,
) -> Result<(), Failure> {
    // Capture the registered path before NSIS can remove the install directory.
    let installation = dir.canonicalize().ok();
    let executable = installation
        .as_ref()
        .map(|dir| dir.join("GenmubotRune.exe"));
    let nsis = dir.join("Uninstall.exe");
    if !*uninstalled {
        outcome(run_in_place(&nsis, dir))?;
        *uninstalled = true;
    }
    let _ = fs::remove_file(&nsis);
    let _ = fs::remove_dir(dir.join("bin"));
    if let Some(executable) = executable {
        remove_login_items(&executable);
    }
    if purge {
        // WebView2's default user data folder sits beside the app.
        let webview = installation
            .as_deref()
            .unwrap_or(dir)
            .join("GenmubotRune.exe.WebView2");
        for folder in std::iter::once(&webview).chain(data) {
            if folder.symlink_metadata().is_ok() && !profiles::real_directory(folder) {
                return Err(Failure::Data);
            }
            match purge_app_data(folder) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(Failure::Data),
                _ => {}
            }
        }
    }
    // Kept data (WebView2's folder) keeps the folder too.
    let _ = fs::remove_dir(dir);
    Ok(())
}

/// Start at login (desktop/autostart.rs) names the app by its install folder; nothing is left
/// to start once the folder is gone.
#[cfg(windows)]
fn remove_login_items(executable: &Path) {
    let Ok(key) = windows_registry::CURRENT_USER
        .options()
        .read()
        .write()
        .open(r"Software\Microsoft\Windows\CurrentVersion\Run")
    else {
        return;
    };
    let names: Vec<String> = key
        .values()
        .into_iter()
        .flatten()
        .map(|(name, _)| name)
        .filter(|name| name.starts_with("com.genmubot.rune."))
        .collect();
    for name in names {
        if key
            .get_string(&name)
            .is_ok_and(|command| login_item_targets_app(&command, executable))
        {
            let _ = key.remove_value(&name);
        }
    }
}

/// The client always quotes argv[0]. Read that path only: another installation's
/// arguments can mention this folder without launching this installation.
#[cfg(any(windows, test))]
fn login_item_targets_app(command: &str, executable: &Path) -> bool {
    let Some((program, arguments)) = command.strip_prefix('"').and_then(|s| s.split_once('"'))
    else {
        return false;
    };
    if program.is_empty()
        || command.chars().any(char::is_control)
        || !(arguments.is_empty() || arguments.starts_with(' '))
    {
        return false;
    }
    let Some(executable) = executable.to_str() else {
        return false;
    };
    let normalize = |path: &str| {
        let path = path.replace('/', "\\").to_lowercase();
        if let Some(unc) = path.strip_prefix(r"\\?\unc\") {
            format!(r"\\{unc}")
        } else {
            path.strip_prefix(r"\\?\").unwrap_or(&path).to_owned()
        }
    };
    normalize(program) == normalize(executable)
}

#[cfg(all(not(windows), not(test)))]
fn remove_login_items(_: &Path) {}

#[cfg(all(not(windows), test))]
std::thread_local! {
    static REMOVED_LOGIN_EXECUTABLE: std::cell::RefCell<Option<PathBuf>> = const {
        std::cell::RefCell::new(None)
    };
}

#[cfg(all(not(windows), test))]
fn remove_login_items(executable: &Path) {
    REMOVED_LOGIN_EXECUTABLE.with(|slot| *slot.borrow_mut() = Some(executable.to_owned()));
}

fn start(s: &mut State) {
    s.step = Step::Working;
    s.started = s.now;
    let Some(handle) = s.handle.clone() else {
        return;
    };
    let (dir, purge, mut uninstalled) = (s.uninstall.clone(), s.purge, s.uninstalled);
    std::thread::spawn(move || {
        let result = match dir {
            // The desktop shortcut waits for the last page's tick (finish()).
            None => outcome(run_nsis(&["/S".into()])),
            Some(dir) => uninstall(&dir, purge, &data_folders(), &mut uninstalled),
        };
        handle.update(move |s, tx| {
            s.uninstalled = uninstalled;
            s.step = match result {
                Ok(()) => Step::Done,
                Err(failure) => Step::Failed(failure),
            };
            if s.closed {
                close(s, tx);
            }
        });
    });
}

/// InstallDir in preview-installer.nsi.
fn installed_app() -> Option<PathBuf> {
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    Some(
        local
            .join("Programs")
            .join("Genmubot Rune")
            .join("GenmubotRune.exe"),
    )
}

/// A shell folder, which OneDrive may have moved; NSIS's $DESKTOP and $SMPROGRAMS.
#[cfg(windows)]
fn shell_folder(id: &windows_sys::core::GUID) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::{System::Com::CoTaskMemFree, UI::Shell::SHGetKnownFolderPath};
    let mut path = std::ptr::null_mut();
    // SAFETY: a valid folder id and out pointer; the shell allocates a NUL-terminated string,
    // read up to its NUL and then freed with CoTaskMemFree as the API requires.
    unsafe {
        let ok = SHGetKnownFolderPath(id, 0, std::ptr::null_mut(), &mut path) >= 0;
        let folder = ok.then(|| {
            let len = (0..).take_while(|&i| *path.add(i) != 0).count();
            PathBuf::from(OsString::from_wide(std::slice::from_raw_parts(path, len)))
        });
        CoTaskMemFree(path.cast());
        folder
    }
}

/// The desktop shortcut, and the Start menu one NSIS made with the app's notification identity.
#[cfg(windows)]
fn shortcuts() -> Option<(PathBuf, PathBuf)> {
    use windows_sys::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_Programs};
    Some((
        shell_folder(&FOLDERID_Desktop)?.join("Genmubot.lnk"),
        shell_folder(&FOLDERID_Programs)?.join("Genmubot.lnk"),
    ))
}

#[cfg(not(windows))]
fn shortcuts() -> Option<(PathBuf, PathBuf)> {
    None
}

/// Alt+F4 or the taskbar's Close: NSIS and the data cleanup keep going, then the finish
/// page's choices apply as if Done was pressed.
fn close(s: &mut State, tx: &mut Tx) {
    match s.step {
        Step::Working => s.closed = true,
        Step::Done => finish(s, tx),
        _ => tx.quit(),
    }
}

fn finish(s: &mut State, tx: &mut Tx) {
    if s.uninstall.is_none() {
        if let Some((desktop, start_menu)) = shortcuts() {
            // A copy keeps the Start menu shortcut's AppUserModelID; an existing one is replaced.
            let _ = if s.desktop {
                fs::copy(start_menu, desktop).map(drop)
            } else {
                fs::remove_file(desktop)
            };
        }
        if s.open
            && let Some(app) = installed_app()
        {
            let mut command = Command::new(&app);
            if let Some(dir) = app.parent() {
                command.current_dir(dir);
            }
            let _ = command.spawn();
        }
    }
    tx.quit();
}

/// The in-app update could not install. The old app is still in place: record the version
/// (desktop/updater.rs reads `updates/failed`) so it opens instead of retrying on its own,
/// then open it. Without this the app would vanish with no message.
fn reopen_after_failed_update(code: i32) {
    let version = option_env!("GENMUBOT_DESKTOP_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"));
    if let Some(profile) = std::env::var_os("GENMUBOT_RUNE_HOME")
        .map(PathBuf::from)
        .filter(|profile| profile.is_absolute())
    {
        let updates = profile.join("updates");
        let _ = fs::create_dir_all(&updates);
        let _ = fs::write(
            updates.join("failed"),
            format!("{version}\ninstall:{code}\n"),
        );
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        let _ = Command::new(local.join(r"Programs\Genmubot Rune\GenmubotRune.exe")).spawn();
    }
}

const COPY_PREFIX: &str = "genmubot-uninstall";

/// Leaves the install folder free to delete: a copy in a temporary folder takes over, with
/// `extra` (`/S`, `--purge`). A quiet run waits for it and returns its result.
fn relaunch_outside(extra: &[OsString]) -> ExitCode {
    let quiet = extra.iter().any(|arg| arg == "/S");
    let relaunched = (|| {
        let exe = std::env::current_exe()?;
        let dir = exe.parent().ok_or(io::ErrorKind::NotFound)?;
        let copy = tempfile::Builder::new()
            .prefix(COPY_PREFIX)
            .tempdir()?
            .keep()
            .join("GenmubotUninstall.exe");
        fs::copy(&exe, &copy)?;
        let mut command = Command::new(copy);
        command.arg(UNINSTALL_FROM).arg(dir).args(extra);
        if quiet {
            command.status().map(|status| status.success())
        } else {
            command.spawn().map(|_| true)
        }
    })();
    if relaunched.is_ok_and(|ok| ok) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// The temporary copy removes its own folder once it has exited. After a quiet uninstall the
/// installed uninstaller was still waiting for the copy, so NSIS could not delete it: `installed`
/// names that folder, whose uninstaller and (now empty) folder go too.
#[cfg(windows)]
fn remove_copy_later(installed: Option<&Path>) {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
    let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_owned))
        .filter(|dir| {
            dir.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with(COPY_PREFIX))
        })
    else {
        return;
    };
    let installed = installed.map_or(String::new(), |installed| {
        format!(
            "del /f /q \"{0}\\GenmubotUninstall.exe\" & rmdir \"{0}\" & ",
            installed.display()
        )
    });
    let mut command = Command::new("cmd");
    command.raw_arg(format!(
        "/d /c ping -n 3 127.0.0.1 >nul & {installed}rmdir /s /q \"{}\"",
        dir.display()
    ));
    // A hidden console of its own for `ping`: with DETACHED_PROCESS Windows ignores
    // CREATE_NO_WINDOW and `ping` opens a console window.
    let _ = command.creation_flags(CREATE_NO_WINDOW).spawn();
}

#[cfg(not(windows))]
fn remove_copy_later(_installed: Option<&Path>) {}

struct Palette {
    page: Color,
    ink: Color,
    muted: Color,
    accent: Color,
    track: Color,
}

/// CSS `color-mix(in oklab, …)`, as theme::mix_oklab.
fn mix(from: Color, to: Color, amount: f32) -> Color {
    let [l, a, b, alpha] = from.to_oklab();
    let [tl, ta, tb, _] = to.to_oklab();
    let m = |x: f32, y: f32| x + (y - x) * amount;
    Color::from_oklab([m(l, tl), m(a, ta), m(b, tb), alpha])
}

/// The logo's colours: its cream mask for the page, its warm grey for words, its orange felt
/// for the key.
fn palette(dark: bool) -> Palette {
    let c = |value| rune::color::hex(value).expect("static colour");
    let (page, ink, muted) = if dark {
        ("#211b18", "#f6eee3", "#b4a69b")
    } else {
        ("#f7f0e6", "#3a2f2a", "#7a6b61")
    };
    let ink = c(ink);
    Palette {
        page: c(page),
        ink,
        muted: c(muted),
        accent: c("#dd5a12"),
        track: ink.alpha(0.08),
    }
}

fn button(p: &Palette, key: &str, label: String, primary: bool) -> El {
    let (fill, color) = if primary {
        (p.accent, Color::WHITE)
    } else {
        (p.ink.alpha(0.07), p.ink)
    };
    row()
        .key(key)
        .role("button")
        .label(label.clone())
        .focusable(true)
        .focus_ring(1.5, 1.0, p.accent)
        .min_h(36.0)
        .min_w(120.0)
        .px(18.0)
        .center()
        .radius(radius::PILL)
        .fill(fill)
        .hover(mix(fill, Color::WHITE, 0.08))
        .press_scale(0.96)
        .child(text(label).font(TextStyle::new(13.0, 600.0)).color(color))
}

fn checkbox(
    p: &Palette,
    key: &str,
    on: bool,
    label: String,
    flip: impl Fn(&mut State) + 'static,
) -> El {
    let tick = el().size(18.0, 18.0).radius(radius::XS).center();
    let tick = if on {
        tick.fill(p.accent)
            .child(icon(&CHECK, 12.0).color(Color::WHITE))
    } else {
        tick.border(1.5, p.ink.alpha(0.3))
    };
    row()
        .key(key)
        .role("checkbox")
        .checked(on)
        .label(label.clone())
        .focusable(true)
        .focus_ring(1.5, 1.0, p.accent)
        .gap(8.0)
        .px(8.0)
        .py(4.0)
        .radius(radius::MD)
        .center_y()
        .child(tick)
        .child(text(label).font(TextStyle::new(13.0, 400.0)).color(p.ink))
        .on_press(flip)
}

fn progress(p: &Palette, s: &State) -> El {
    // NSIS reports nothing while silent: ease toward 90% until it finishes.
    let elapsed = (s.now - s.started).max(0.0) as f32;
    let done = 0.9 * (1.0 - (-elapsed / 4.0).exp());
    el().key("progress")
        .size(240.0, 6.0)
        .radius(radius::PILL)
        .fill(p.track)
        .child(
            el().w(240.0 * done)
                .h(6.0)
                .radius(radius::PILL)
                .fill(p.accent),
        )
}

fn message(p: &Palette, line: String) -> El {
    text(line)
        .font(TextStyle::new(13.0, 400.0).lh(19.0))
        .color(p.muted)
        .max_w(400.0)
        .wrap()
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let p = palette(cx.system_dark());
    let art = match &s.art {
        Some(pixels) => el().size(88.0, 88.0).pixels(pixels),
        None => el().size(88.0, 88.0),
    };
    let version = option_env!("GENMUBOT_DESKTOP_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"));
    let heading = col()
        .center()
        .gap(4.0)
        .child(
            text("Genmubot")
                .font(TextStyle::new(22.0, 650.0))
                .color(p.ink),
        )
        .child(
            text(version)
                .font(TextStyle::new(13.0, 400.0))
                .color(p.muted),
        );
    let removing = s.uninstall.is_some();
    let action = match s.step {
        Step::Welcome if removing => col()
            .center()
            .gap(16.0)
            .child(checkbox(
                &p,
                "purge",
                s.purge,
                t("同时清除本设备上所有 Genmubot 账号的资料", &[]),
                |s| s.purge = !s.purge,
            ))
            .child(button(&p, "uninstall", t("卸载", &[]), true).on_press(start)),
        Step::Welcome => col().child(button(&p, "install", t("安装", &[]), true).on_press(start)),
        Step::Working => col()
            .center()
            .gap(12.0)
            .child(message(
                &p,
                t(
                    if removing {
                        "正在卸载…"
                    } else {
                        "正在安装…"
                    },
                    &[],
                ),
            ))
            .child(progress(&p, s)),
        Step::Done if removing => col()
            .center()
            .gap(14.0)
            .child(message(&p, t("Genmubot 已卸载", &[])))
            .child(button(&p, "done", t("完成", &[]), true).on_press(finish)),
        // Pinning to the taskbar is left out: Windows only lets apps Microsoft approves do it.
        Step::Done => col()
            .center()
            .gap(14.0)
            .child(
                col()
                    .gap(2.0)
                    .child(checkbox(
                        &p,
                        "open",
                        s.open,
                        t("打开 Genmubot", &[]),
                        |s| s.open = !s.open,
                    ))
                    .child(checkbox(
                        &p,
                        "desktop",
                        s.desktop,
                        t("创建桌面快捷方式", &[]),
                        |s| s.desktop = !s.desktop,
                    )),
            )
            .child(button(&p, "done", t("完成", &[]), true).on_press(finish)),
        Step::Failed(failure) => {
            let (line, extra) = match failure {
                Failure::WebView => (
                    t(
                        "Genmubot 需要 Microsoft Edge WebView2，装好后再试一次。",
                        &[],
                    ),
                    Some(
                        button(&p, "webview2", t("下载 WebView2", &[]), false).on_press(
                            |_: &mut State, tx: &mut Tx| {
                                let _ = tx.open_url(WEBVIEW2);
                            },
                        ),
                    ),
                ),
                Failure::Running => (
                    t(
                        "Genmubot 还没完全停下。请打开它，从托盘停止任务并退出，再重试。",
                        &[],
                    ),
                    None,
                ),
                Failure::Data => (t("本设备上有部分数据没能删除，请再试一次。", &[]), None),
                Failure::Other(code) if removing => {
                    (t("卸载失败（{0}）", &[&code.to_string()]), None)
                }
                Failure::Other(code) => (t("安装失败（{0}）", &[&code.to_string()]), None),
            };
            let mut buttons = row().gap(10.0);
            if let Some(extra) = extra {
                buttons = buttons.child(extra);
            }
            col()
                .center()
                .gap(14.0)
                .child(message(&p, line))
                .child(buttons.child(button(&p, "retry", t("重试", &[]), true).on_press(start)))
        }
    };
    let close_label = t("关闭窗口", &[]);
    let close = el()
        .key("close")
        .role("button")
        .label(close_label.clone())
        .help(close_label)
        .focusable(true)
        .focus_ring(1.5, 1.0, p.accent)
        .size(32.0, 32.0)
        .radius(radius::MD)
        .center()
        .hover(p.ink.alpha(0.07))
        .child(icon(&CLOSE, 14.0).color(p.muted))
        .on_press(|_: &mut State, tx: &mut Tx| tx.quit());
    let mut page = col()
        .w_full()
        .h_full()
        .center()
        .gap(22.0)
        .fill(p.page)
        .window_drag()
        .child(art)
        .child(heading)
        .child(action);
    // Leaving mid-way would orphan NSIS halfway; a finished install closes through Done,
    // which applies its choices.
    if s.step != Step::Working && !(s.step == Step::Done && !removing) {
        page = page.child(close.absolute(SIZE.0 - 44.0, 12.0));
    }
    page
}

/// The app icon at 88 pt for up to 3x screens, drawn before the first frame so it never pops in.
fn artwork() -> Option<rune::Pixels> {
    let art = image::load_from_memory_with_format(ART, image::ImageFormat::Png)
        .ok()?
        .to_rgba8();
    let pixels = rune::Pixels::new();
    pixels.set(art.width(), art.height(), art.into_raw());
    Some(pixels)
}

fn poll(s: &mut State, now: f64, _: &mut Tx) -> bool {
    s.now = now;
    s.step == Step::Working
}

fn main() -> ExitCode {
    let mut args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let quiet = args.iter().any(|arg| arg == "/S");
    // Apps & features, or a double click on the uninstaller (which carries no installer).
    if args.first().is_some_and(|arg| arg == UNINSTALL) || (args.is_empty() && PAYLOAD.is_empty()) {
        return relaunch_outside(args.get(1..).unwrap_or_default());
    }
    let mut uninstall = None;
    if args.len() >= 2 && args[0] == UNINSTALL_FROM {
        uninstall = Some(PathBuf::from(args.remove(1)));
        args.remove(0);
    }
    if quiet {
        let code = match &uninstall {
            // `GenmubotUninstall.exe --uninstall /S [--purge]`: no window, for tools and the
            // Windows self-test.
            Some(dir) => {
                let purge = args.iter().any(|arg| arg == "--purge");
                let result = uninstall_quietly(dir, purge);
                remove_copy_later(result.then_some(dir.as_path()));
                i32::from(!result)
            }
            None => {
                let code = run_nsis(&args);
                if code != 0 && args.iter().any(|arg| arg == "--force-run") {
                    reopen_after_failed_update(code);
                }
                code
            }
        };
        return ExitCode::from(u8::try_from(code).unwrap_or(1));
    }
    let copy = uninstall.is_some();
    i18n::init(None);
    static ALLO_FONTS: std::sync::OnceLock<[&'static [u8]; 1]> = std::sync::OnceLock::new();
    let fonts = ALLO_FONTS.get_or_init(|| {
        [Box::leak(
            genmubot_client_core::packed::bytes(include_bytes!(concat!(
                env!("OUT_DIR"),
                "/Allo.ttf"
            )))
            .into_boxed_slice(),
        )]
    });
    let spec = AppSpec {
        fonts,
        families: (
            match i18n::current() {
                "ja" => "Allo, Yu Gothic UI, Hiragino Sans, sans-serif",
                "zh-Hant" => "Allo, Microsoft JhengHei UI, PingFang TC, sans-serif",
                _ => "Allo, Microsoft YaHei UI, PingFang SC, sans-serif",
            },
            "ui-monospace",
        ),
        poll: Some(poll),
        scenes: &[
            ("installing", |s| {
                s.step = Step::Working;
                s.started = -3.0;
            }),
            ("webview2", |s| s.step = Step::Failed(Failure::WebView)),
            ("running", |s| s.step = Step::Failed(Failure::Running)),
            ("uninstall", |s| {
                s.uninstall = Some(r"C:\Genmubot".into());
                s.purge = true;
            }),
            ("installed", |s| s.step = Step::Done),
            ("uninstalled", |s| {
                s.uninstall = Some(r"C:\Genmubot".into());
                s.step = Step::Done;
            }),
        ],
        min_size: Some(SIZE),
        ..AppSpec::new("Genmubot", SIZE, State::default, view)
    };
    let app = App::new(spec);
    #[cfg(windows)]
    let app = app.font_smoothing(rune::FontSmoothing::DirectWrite);
    let mut app = app
        .args(args.iter().map(|arg| arg.to_string_lossy().into_owned()))
        .chrome(Chrome {
            full_size_content: true,
            traffic_lights: None,
            drag_regions: true,
        })
        .window_options(
            rune::WindowOptions::default()
                .borderless(true)
                .resizable(false),
        );
    let handle = app.handle();
    app = app.init(move || State {
        handle: Some(handle),
        art: artwork(),
        uninstall,
        open: true,
        desktop: true,
        ..State::default()
    });
    #[cfg(windows)]
    {
        app = app.on_window(|window| {
            center_window(window);
            round_corners(window);
            window_icon::set_window_icon(window);
        });
    }
    app = app.keep_running().on_close(close);
    app.run();
    if copy {
        remove_copy_later(None);
    }
    ExitCode::SUCCESS
}

fn uninstall_quietly(dir: &Path, purge: bool) -> bool {
    uninstall(dir, purge, &data_folders(), &mut false).is_ok()
}

#[cfg(windows)]
#[path = "../window_icon.rs"]
mod window_icon;

#[cfg(windows)]
fn center_window(window: &rune::WindowHandle) {
    use rune::raw_window_handle::RawWindowHandle;
    use windows_sys::Win32::{
        Foundation::RECT,
        Graphics::Gdi::{
            GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
        },
        UI::WindowsAndMessaging::{
            GetWindowRect, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
        },
    };

    let _ = window.with_raw_handle(|handle| {
        let RawWindowHandle::Win32(raw) = handle.as_raw() else {
            return;
        };
        let hwnd = raw.hwnd.get() as _;
        let mut frame = RECT::default();
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: Rune lends the live HWND on its owner thread and both outputs are initialized.
        unsafe {
            let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            if GetMonitorInfoW(monitor, &mut info) == 0 || GetWindowRect(hwnd, &mut frame) == 0 {
                return;
            }
            let work = info.rcWork;
            let [x, y] = centered_origin(
                [work.left, work.top, work.right, work.bottom],
                [frame.right - frame.left, frame.bottom - frame.top],
            );
            SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    });
}

#[cfg(any(windows, test))]
fn centered_origin([left, top, right, bottom]: [i32; 4], [width, height]: [i32; 2]) -> [i32; 2] {
    [
        left + (right - left - width).max(0) / 2,
        top + (bottom - top - height).max(0) / 2,
    ]
}

/// Windows 11 rounds captioned windows only; ask for it on this borderless one.
#[cfg(windows)]
fn round_corners(window: &rune::WindowHandle) {
    use rune::raw_window_handle::RawWindowHandle;
    use windows_sys::Win32::Graphics::Dwm::{
        DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
    };
    let _ = window.with_raw_handle(|handle| {
        if let RawWindowHandle::Win32(raw) = handle.as_raw() {
            let preference = DWMWCP_ROUND;
            // SAFETY: a live HWND on its owner thread and a correctly sized DWORD.
            unsafe {
                DwmSetWindowAttribute(
                    raw.hwnd.get() as _,
                    DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                    (&raw const preference).cast(),
                    size_of_val(&preference) as u32,
                );
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_centers_in_the_available_work_area() {
        assert_eq!(centered_origin([0, 0, 1920, 1040], [520, 340]), [700, 350]);
        let work = [-1920, 40, 0, 1080];
        assert_eq!(centered_origin(work, [780, 510]), [-1350, 305]);
        assert_eq!(centered_origin(work, [2000, 1100]), [-1920, 40]);
    }

    #[test]
    fn uninstall_login_items_match_only_the_installed_executable() {
        let executable = Path::new(r"\\?\C:\Apps\Genmubot Rune\GenmubotRune.exe");
        assert!(login_item_targets_app(
            r#""C:\Apps\Genmubot Rune\GenmubotRune.exe" "--rune-background""#,
            executable,
        ));
        assert!(login_item_targets_app(
            r#""\\?\c:\apps\genmubot rune\GENMUBOTRUNE.EXE""#,
            executable,
        ));
        assert!(!login_item_targets_app(
            r#""C:\Apps\Genmubot Rune-next\GenmubotRune.exe" "--rune-background""#,
            executable,
        ));
        assert!(!login_item_targets_app(
            r#""C:\Apps\Genmubot Rune-next\GenmubotRune.exe" "--rune-home" "C:\Apps\Genmubot Rune""#,
            executable,
        ));
        assert!(!login_item_targets_app(
            r#""C:\Apps\Genmubot Rune\Other.exe""#,
            executable,
        ));
    }

    #[test]
    fn uninstall_login_items_support_unc_and_reject_malformed_commands() {
        let executable = Path::new(r"\\?\UNC\server\share\Genmubot Rune\GenmubotRune.exe");
        assert!(login_item_targets_app(
            r#""\\SERVER\share\Genmubot Rune\GenmubotRune.exe" "--rune-background""#,
            executable,
        ));
        for command in [
            r#"\\server\share\Genmubot Rune\GenmubotRune.exe"#,
            r#""\\server\share\Genmubot Rune\GenmubotRune.exe"#,
            r#""\\server\share\Genmubot Rune\GenmubotRune.exe"garbage"#,
            "\"\\\\server\\share\\Genmubot Rune\\GenmubotRune.exe\"\0",
        ] {
            assert!(!login_item_targets_app(command, executable), "{command:?}");
        }
    }

    #[test]
    fn nsis_exit_codes_map_to_what_the_window_says() {
        assert_eq!(outcome(0), Ok(()));
        assert_eq!(outcome(3), Err(Failure::WebView));
        assert_eq!(outcome(4), Err(Failure::Running));
        assert_eq!(outcome(5), Err(Failure::Running));
        assert_eq!(outcome(1), Err(Failure::Other(1)));
    }

    #[test]
    fn the_icon_draws() {
        assert_eq!(artwork().unwrap().size(), (264, 264));
    }

    /// A stand-in for NSIS's Uninstall.exe that exits with `code` and deletes the app file.
    #[cfg(unix)]
    fn installed(code: i32) -> (tempfile::TempDir, PathBuf, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let canonical = root.path().canonicalize().unwrap();
        let dir = canonical.join("Genmubot Rune");
        let data = canonical.join(".genmubot-rune");
        fs::create_dir_all(dir.join("bin")).unwrap();
        fs::create_dir_all(dir.join("GenmubotRune.exe.WebView2/EBWebView")).unwrap();
        fs::create_dir_all(data.join(".genmubot/data")).unwrap();
        fs::write(dir.join("GenmubotRune.exe"), "").unwrap();
        let nsis = dir.join("Uninstall.exe");
        let script = format!(
            "#!/bin/sh\n[ \"$2\" = \"_?=$(dirname \"$0\")\" ] || exit 9\n[ {code} = 0 ] && rm \"$(dirname \"$0\")/GenmubotRune.exe\"\nexit {code}\n"
        );
        fs::write(&nsis, script).unwrap();
        fs::set_permissions(&nsis, fs::Permissions::from_mode(0o755)).unwrap();
        (root, dir, data)
    }

    #[cfg(unix)]
    #[test]
    fn uninstall_login_items_survive_removal_of_the_install_directory() {
        let (_root, dir, data) = installed(0);
        let executable = dir.canonicalize().unwrap().join("GenmubotRune.exe");
        let own_command = format!("\"{}\" --rune-background", executable.display());
        let neighbor_command = format!(
            "\"{}\" --rune-background",
            executable
                .parent()
                .unwrap()
                .with_file_name("Genmubot Rune-next")
                .join("GenmubotRune.exe")
                .display()
        );
        // This NSIS stand-in removes the whole installation before returning success.
        fs::write(
            dir.join("Uninstall.exe"),
            "#!/bin/sh\n[ \"$2\" = \"_?=$(dirname \"$0\")\" ] || exit 9\nrm -rf \"$(dirname \"$0\")\"\n",
        ).unwrap();
        REMOVED_LOGIN_EXECUTABLE.with(|slot| slot.borrow_mut().take());

        assert_eq!(uninstall(&dir, false, &[data], &mut false), Ok(()));
        assert!(!dir.exists());
        let saved = REMOVED_LOGIN_EXECUTABLE
            .with(|slot| slot.borrow_mut().take())
            .unwrap();
        assert_eq!(saved, executable);
        assert!(login_item_targets_app(&own_command, &saved));
        assert!(!login_item_targets_app(&neighbor_command, &saved));
    }

    #[cfg(unix)]
    #[test]
    fn uninstalling_keeps_data_unless_asked() {
        let (_root, dir, data) = installed(0);
        assert_eq!(
            uninstall(&dir, false, std::slice::from_ref(&data), &mut false),
            Ok(())
        );
        assert!(!dir.join("Uninstall.exe").exists() && !dir.join("bin").exists());
        assert!(dir.join("GenmubotRune.exe.WebView2").exists() && data.exists());

        let (_root, dir, data) = installed(0);
        assert_eq!(
            uninstall(&dir, true, std::slice::from_ref(&data), &mut false),
            Ok(())
        );
        assert!(!dir.exists() && !data.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_missing_uninstaller_keeps_the_app_and_data() {
        let (_root, dir, data) = installed(0);
        fs::remove_file(dir.join("Uninstall.exe")).unwrap();
        assert_eq!(
            uninstall(&dir, true, std::slice::from_ref(&data), &mut false),
            Err(Failure::Other(-1))
        );
        assert!(dir.join("GenmubotRune.exe").exists());
        assert!(dir.join("GenmubotRune.exe.WebView2").exists() && data.exists());
    }

    #[cfg(unix)]
    #[test]
    fn data_cleanup_can_retry_after_nsis_is_gone() {
        let (_root, dir, data) = installed(0);
        let blocked = data.join("not-a-directory");
        fs::write(&blocked, "keep until retried").unwrap();
        let mut uninstalled = false;
        assert_eq!(
            uninstall(&dir, true, std::slice::from_ref(&blocked), &mut uninstalled),
            Err(Failure::Data)
        );
        assert!(uninstalled);
        assert!(!dir.join("Uninstall.exe").exists());
        assert!(!dir.join("GenmubotRune.exe").exists());
        assert_eq!(fs::read_to_string(&blocked).unwrap(), "keep until retried");
        fs::remove_file(&blocked).unwrap();
        fs::create_dir(&blocked).unwrap();
        assert_eq!(
            uninstall(&dir, true, std::slice::from_ref(&blocked), &mut uninstalled),
            Ok(())
        );
        assert!(!dir.exists() && !blocked.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_running_genmubot_stops_the_uninstall_before_anything_goes() {
        let (_root, dir, data) = installed(5);
        assert_eq!(
            uninstall(&dir, true, std::slice::from_ref(&data), &mut false),
            Err(Failure::Running)
        );
        assert!(dir.join("Uninstall.exe").exists() && dir.join("GenmubotRune.exe").exists());
        assert!(dir.join("GenmubotRune.exe.WebView2").exists() && data.exists());
    }

    #[test]
    fn a_build_without_the_installer_fails_instead_of_running_nothing() {
        if PAYLOAD.is_empty() {
            assert_eq!(run_nsis(&[]), -1);
        }
    }

    #[cfg(unix)]
    #[test]
    fn purging_every_app_account_preserves_cli_programs_and_profiles() {
        let (root, dir, data) = installed(0);
        let home = root.path().canonicalize().unwrap();
        let local = home.join("local");
        let program = local.join("Programs/Genmubot/Claude/claude.exe");
        let legacy = data.join(".codex/sentinel");
        let terminal = home.join(".claude/sentinel");
        for item in [&program, &legacy, &terminal] {
            fs::create_dir_all(item.parent().unwrap()).unwrap();
            fs::write(item, "unchanged").unwrap();
        }
        let folders = data_folders_at(Some(&home), Some(&local));
        uninstall(&dir, true, &folders, &mut false).unwrap();
        assert!(!data.join(".genmubot").exists());
        for item in [&program, &legacy, &terminal] {
            assert_eq!(fs::read_to_string(item).unwrap(), "unchanged");
        }
    }

    #[test]
    fn data_folders_cross_gaps_and_include_only_managed_real_directories() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().canonicalize().unwrap();
        let local = home.join("local");
        for path in [
            home.join(".genmubot-rune-3"),
            home.join("unrelated"),
            local.join("Genmubot Rune"),
            local.join("Programs/Genmubot"),
        ] {
            fs::create_dir_all(path).unwrap();
        }
        assert_eq!(
            data_folders_at(Some(&home), Some(&local)),
            vec![home.join(".genmubot-rune-3"), local.join("Genmubot Rune")]
        );
        assert!(data_folders_at(Some(Path::new("relative")), None).is_empty());
    }
}
