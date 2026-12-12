#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use flate2::read::GzDecoder;
use gpui::{
    div, img, prelude::*, px, rgb, App, AppContext, Application, AssetSource, Bounds, Context,
    FontWeight, ObjectFit, Result as GpuiResult, SharedString, TitlebarOptions, Window,
    WindowBounds, WindowOptions,
};
use std::borrow::Cow;
use std::fs;
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const APP_VERSION: &str = "0.2.0";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const DLW_EXE_GZ: &[u8] = include_bytes!("../assets/dlw_payload.bin.gz");
const DLW_LOGO_PNG: &[u8] = include_bytes!("../assets/dlw_logo.png");
const LICENSE_TXT: &str = include_str!("../LICENSE");
const README_MD: &str = include_str!("../README.md");
const THIRD_PARTY_MD: &str = include_str!("../THIRD_PARTY_LICENSES.md");

const BG_CANVAS: u32 = 0x0e0f12;
const BG_PANEL: u32 = 0x14171c;
const BG_ELEVATED: u32 = 0x1c2028;
const BG_HOVER: u32 = 0x242934;
const BORDER: u32 = 0x262b36;
const BORDER_STRONG: u32 = 0x3b4252;
const TEXT_PRI: u32 = 0xf1f3f5;
const TEXT_SEC: u32 = 0xa1a7b3;
const TEXT_MUTED: u32 = 0x6b7280;
const ACCENT_BG: u32 = 0xf1f3f5;
const ACCENT_FG: u32 = 0x0e0f12;
const SUCCESS: u32 = 0x22c55e;
const DANGER: u32 = 0xef4444;

struct SetupAssets;

impl AssetSource for SetupAssets {
    fn load(&self, path: &str) -> GpuiResult<Option<Cow<'static, [u8]>>> {
        match path {
            "icons/dlw-logo.png" => Ok(Some(Cow::Borrowed(DLW_LOGO_PNG))),
            _ => Ok(None),
        }
    }

    fn list(&self, _path: &str) -> GpuiResult<Vec<SharedString>> {
        Ok(vec![])
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SetupMode {
    Install,
    Uninstall,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WizardStage {
    Configure,
    Working,
    Finished,
    Error,
}

#[derive(Clone)]
struct ProgressState {
    percent: f32,
    status: String,
    done: bool,
    error: Option<String>,
}

struct SetupView {
    mode: SetupMode,
    stage: WizardStage,
    install_dir: PathBuf,
    create_desktop_shortcut: bool,
    create_start_menu: bool,
    launch_on_startup: bool,
    launch_after_install: bool,
    remove_user_data: bool,
    progress: Arc<Mutex<ProgressState>>,
    error_msg: Option<String>,
}

fn default_install_dir() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        PathBuf::from(local).join("Programs").join("DLW")
    } else {
        PathBuf::from(r"C:\Program Files\DLW")
    }
}

fn detect_uninstall_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if dir.join("DLW.exe").is_file()
                || exe
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.to_ascii_lowercase().contains("uninstall"))
                    .unwrap_or(false)
            {
                return dir.to_path_buf();
            }
        }
    }
    default_install_dir()
}

fn is_uninstall_mode() -> bool {
    if std::env::args().any(|a| a.eq_ignore_ascii_case("--uninstall") || a.eq_ignore_ascii_case("/uninstall")) {
        return true;
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(name) = exe.file_name().and_then(|n| n.to_str()) {
            if name.to_ascii_lowercase().contains("uninstall") {
                return true;
            }
        }
    }
    false
}

fn desktop_shortcut_path() -> Option<PathBuf> {
    std::env::var("USERPROFILE")
        .ok()
        .map(|p| PathBuf::from(p).join("Desktop").join("DLW.lnk"))
}

fn start_menu_shortcut_path() -> Option<PathBuf> {
    std::env::var("APPDATA").ok().map(|p| {
        PathBuf::from(p)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join("DLW.lnk")
    })
}

fn user_data_dir() -> Option<PathBuf> {
    std::env::var("APPDATA")
        .ok()
        .map(|p| PathBuf::from(p).join("dlw"))
}

fn create_shortcut(lnk_path: &Path, target_exe: &Path, description: &str) -> anyhow::Result<()> {
    if let Some(parent) = lnk_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let lnk = lnk_path.to_string_lossy().replace('\'', "''");
    let target = target_exe.to_string_lossy().replace('\'', "''");
    let workdir = target_exe
        .parent()
        .map(|p| p.to_string_lossy().replace('\'', "''"))
        .unwrap_or_default();
    let desc = description.replace('\'', "''");

    let ps = format!(
        "$ws = New-Object -ComObject WScript.Shell; \
         $s = $ws.CreateShortcut('{lnk}'); \
         $s.TargetPath = '{target}'; \
         $s.WorkingDirectory = '{workdir}'; \
         $s.IconLocation = '{target},0'; \
         $s.Description = '{desc}'; \
         $s.Save()"
    );
    let status = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &ps])
        .creation_flags(CREATE_NO_WINDOW)
        .status()?;
    if !status.success() {
        return Err(anyhow::anyhow!("Failed to create shortcut {}", lnk_path.display()));
    }
    Ok(())
}

fn reg_add(key: &str, name: &str, reg_type: &str, value: &str) {
    let _ = Command::new("reg")
        .args(["add", key, "/v", name, "/t", reg_type, "/d", value, "/f"])
        .creation_flags(CREATE_NO_WINDOW)
        .status();
}

fn register_uninstall_entry(install_dir: &Path, dlw_exe: &Path, uninstaller_exe: &Path) {
    const UNINST_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\DLW";
    let exe_str = dlw_exe.to_string_lossy().to_string();
    let dir_str = install_dir.to_string_lossy().to_string();
    let uninst_cmd = format!("\"{}\" --uninstall", uninstaller_exe.to_string_lossy());

    reg_add(UNINST_KEY, "DisplayName", "REG_SZ", "DLW - Desktop Live Wallpaper");
    reg_add(UNINST_KEY, "DisplayVersion", "REG_SZ", APP_VERSION);
    reg_add(UNINST_KEY, "Publisher", "REG_SZ", "Zeambut");
    reg_add(UNINST_KEY, "DisplayIcon", "REG_SZ", &exe_str);
    reg_add(UNINST_KEY, "InstallLocation", "REG_SZ", &dir_str);
    reg_add(UNINST_KEY, "UninstallString", "REG_SZ", &uninst_cmd);
    reg_add(UNINST_KEY, "EstimatedSize", "REG_DWORD", "16000");
    reg_add(UNINST_KEY, "NoModify", "REG_DWORD", "1");
    reg_add(UNINST_KEY, "NoRepair", "REG_DWORD", "1");
}

fn set_startup_entry(dlw_exe: &Path, enable: bool) {
    const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    if enable {
        let quoted = format!("\"{}\"", dlw_exe.to_string_lossy());
        reg_add(RUN_KEY, "DLW", "REG_SZ", &quoted);
    } else {
        let _ = Command::new("reg")
            .args(["delete", RUN_KEY, "/v", "DLW", "/f"])
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
}

fn kill_running_dlw() {
    let _ = Command::new("taskkill")
        .args(["/F", "/IM", "DLW.exe"])
        .creation_flags(CREATE_NO_WINDOW)
        .status();
    std::thread::sleep(Duration::from_millis(250));
}

fn set_progress(p: &Arc<Mutex<ProgressState>>, percent: f32, status: &str) {
    if let Ok(mut s) = p.lock() {
        s.percent = percent;
        s.status = status.to_string();
    }
}

fn run_install_worker(
    install_dir: PathBuf,
    desktop_shortcut: bool,
    start_menu: bool,
    startup: bool,
    progress: Arc<Mutex<ProgressState>>,
) {
    let result = (|| -> anyhow::Result<()> {
        set_progress(&progress, 0.12, "Stopping any running DLW process...");
        kill_running_dlw();

        set_progress(&progress, 0.25, "Creating installation directory...");
        fs::create_dir_all(&install_dir)?;

        set_progress(&progress, 0.48, "Extracting DLW.exe...");
        let mut decoder = GzDecoder::new(DLW_EXE_GZ);
        let mut exe_bytes = Vec::with_capacity(16 * 1024 * 1024);
        decoder.read_to_end(&mut exe_bytes)?;
        let dlw_exe = install_dir.join("DLW.exe");
        fs::write(&dlw_exe, &exe_bytes)?;

        set_progress(&progress, 0.68, "Writing license & documentation files...");
        fs::write(install_dir.join("LICENSE"), LICENSE_TXT)?;
        fs::write(install_dir.join("README.md"), README_MD)?;
        fs::write(install_dir.join("THIRD_PARTY_LICENSES.md"), THIRD_PARTY_MD)?;

        let uninstaller_exe = install_dir.join("DLW-Uninstall.exe");
        if let Ok(cur_exe) = std::env::current_exe() {
            if cur_exe != uninstaller_exe {
                let _ = fs::copy(&cur_exe, &uninstaller_exe);
            }
        }

        set_progress(&progress, 0.82, "Creating shortcuts...");
        if desktop_shortcut {
            if let Some(lnk) = desktop_shortcut_path() {
                let _ = create_shortcut(&lnk, &dlw_exe, "DLW - Desktop Live Wallpaper");
            }
        }
        if start_menu {
            if let Some(lnk) = start_menu_shortcut_path() {
                let _ = create_shortcut(&lnk, &dlw_exe, "DLW - Desktop Live Wallpaper");
            }
        }

        set_progress(&progress, 0.94, "Registering in Windows Installed Apps...");
        register_uninstall_entry(&install_dir, &dlw_exe, &uninstaller_exe);
        if startup {
            set_startup_entry(&dlw_exe, true);
        }

        set_progress(&progress, 1.0, "Installation complete!");
        Ok(())
    })();

    if let Ok(mut s) = progress.lock() {
        match result {
            Ok(()) => {
                s.percent = 1.0;
                s.done = true;
            }
            Err(e) => {
                s.error = Some(e.to_string());
                s.done = true;
            }
        }
    }
}

fn run_uninstall_worker(
    install_dir: PathBuf,
    remove_data: bool,
    progress: Arc<Mutex<ProgressState>>,
) {
    let result = (|| -> anyhow::Result<()> {
        set_progress(&progress, 0.20, "Stopping DLW...");
        kill_running_dlw();

        set_progress(&progress, 0.45, "Removing shortcuts & Windows registry entries...");
        if let Some(lnk) = desktop_shortcut_path() {
            let _ = fs::remove_file(lnk);
        }
        if let Some(lnk) = start_menu_shortcut_path() {
            let _ = fs::remove_file(lnk);
        }
        set_startup_entry(Path::new(""), false);
        let _ = Command::new("reg")
            .args([
                "delete",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\DLW",
                "/f",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .status();

        if remove_data {
            set_progress(&progress, 0.65, "Removing saved library & settings...");
            if let Some(dir) = user_data_dir() {
                let _ = fs::remove_dir_all(dir);
            }
        }

        set_progress(&progress, 0.85, "Removing program files...");
        for fname in ["DLW.exe", "LICENSE", "README.md", "THIRD_PARTY_LICENSES.md"] {
            let _ = fs::remove_file(install_dir.join(fname));
        }

        // Schedule delayed cleanup of DLW-Uninstall.exe and the install directory after exit
        let dir_str = install_dir.to_string_lossy().to_string();
        let cleanup_cmd = format!("ping 127.0.0.1 -n 3 > nul & rmdir /S /Q \"{dir_str}\"");
        let _ = Command::new("cmd.exe")
            .args(["/C", &cleanup_cmd])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();

        set_progress(&progress, 1.0, "DLW has been uninstalled.");
        Ok(())
    })();

    if let Ok(mut s) = progress.lock() {
        match result {
            Ok(()) => {
                s.percent = 1.0;
                s.done = true;
            }
            Err(e) => {
                s.error = Some(e.to_string());
                s.done = true;
            }
        }
    }
}

impl SetupView {
    fn new(mode: SetupMode, cx: &mut Context<Self>) -> Self {
        let install_dir = match mode {
            SetupMode::Install => default_install_dir(),
            SetupMode::Uninstall => detect_uninstall_dir(),
        };
        let progress = Arc::new(Mutex::new(ProgressState {
            percent: 0.0,
            status: String::new(),
            done: false,
            error: None,
        }));

        let p_poll = Arc::clone(&progress);
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(80))
                .await;
            let snap = p_poll.lock().ok().map(|s| s.clone());
            let keep_going = this
                .update(cx, |view, cx| {
                    if view.stage == WizardStage::Working {
                        if let Some(s) = snap {
                            if s.done {
                                if let Some(err) = s.error {
                                    view.error_msg = Some(err);
                                    view.stage = WizardStage::Error;
                                } else {
                                    view.stage = WizardStage::Finished;
                                }
                            }
                            cx.notify();
                        }
                    }
                })
                .is_ok();
            if !keep_going {
                break;
            }
        })
        .detach();

        Self {
            mode,
            stage: WizardStage::Configure,
            install_dir,
            create_desktop_shortcut: true,
            create_start_menu: true,
            launch_on_startup: false,
            launch_after_install: true,
            remove_user_data: false,
            progress,
            error_msg: None,
        }
    }

    fn browse_install_dir(&mut self, cx: &mut Context<Self>) {
        let initial = self.install_dir.clone();
        let (tx, rx) = crossbeam_channel::bounded(1);
        std::thread::spawn(move || {
            let picked = rfd::FileDialog::new()
                .set_title("Choose DLW Installation Folder")
                .set_directory(&initial)
                .pick_folder();
            let _ = tx.send(picked);
        });

        cx.spawn(async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move { rx.recv().ok().flatten() })
                .await;
            let _ = this.update(cx, |view, cx| {
                if let Some(dir) = picked {
                    view.install_dir = dir;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn start_install(&mut self, cx: &mut Context<Self>) {
        self.stage = WizardStage::Working;
        self.error_msg = None;
        if let Ok(mut s) = self.progress.lock() {
            s.percent = 0.05;
            s.status = "Preparing installation...".into();
            s.done = false;
            s.error = None;
        }
        cx.notify();

        let dir = self.install_dir.clone();
        let desk = self.create_desktop_shortcut;
        let sm = self.create_start_menu;
        let startup = self.launch_on_startup;
        let prog = Arc::clone(&self.progress);
        std::thread::spawn(move || run_install_worker(dir, desk, sm, startup, prog));
    }

    fn start_uninstall(&mut self, cx: &mut Context<Self>) {
        self.stage = WizardStage::Working;
        self.error_msg = None;
        if let Ok(mut s) = self.progress.lock() {
            s.percent = 0.05;
            s.status = "Preparing uninstall...".into();
            s.done = false;
            s.error = None;
        }
        cx.notify();

        let dir = self.install_dir.clone();
        let rm_data = self.remove_user_data;
        let prog = Arc::clone(&self.progress);
        std::thread::spawn(move || run_uninstall_worker(dir, rm_data, prog));
    }

    fn checkbox_row(
        &self,
        id: &'static str,
        label: &'static str,
        checked: bool,
        on_toggle: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .id(id)
            .py_1()
            .cursor_pointer()
            .flex()
            .items_center()
            .gap_2p5()
            .on_click(cx.listener(move |this, _ev, _win, cx| {
                on_toggle(this, cx);
                cx.notify();
            }))
            .child(
                div()
                    .size(px(16.0))
                    .rounded_sm()
                    .bg(rgb(if checked { ACCENT_BG } else { BG_ELEVATED }))
                    .border_1()
                    .border_color(rgb(if checked { ACCENT_BG } else { BORDER_STRONG }))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(10.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(ACCENT_FG))
                    .child(if checked { "✓" } else { "" }),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(if checked { TEXT_PRI } else { TEXT_SEC }))
                    .child(label),
            )
    }
}

impl Render for SetupView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let prog_snap = self.progress.lock().ok().map(|s| s.clone()).unwrap_or(ProgressState {
            percent: 0.0,
            status: String::new(),
            done: false,
            error: None,
        });

        let header = div()
            .px_6()
            .py_5()
            .bg(rgb(BG_PANEL))
            .border_b_1()
            .border_color(rgb(BORDER))
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .size(px(40.0))
                            .rounded_lg()
                            .overflow_hidden()
                            .border_1()
                            .border_color(rgb(BORDER))
                            .child(
                                img("icons/dlw-logo.png")
                                    .size(px(40.0))
                                    .object_fit(ObjectFit::Cover),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgb(TEXT_PRI))
                                    .child(match self.mode {
                                        SetupMode::Install => "Install DLW",
                                        SetupMode::Uninstall => "Uninstall DLW",
                                    }),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(TEXT_MUTED))
                                    .child(format!("Desktop Live Wallpaper · v{APP_VERSION}")),
                            ),
                    ),
            )
            .child(
                div()
                    .px_2()
                    .py_0p5()
                    .rounded_md()
                    .bg(rgb(BG_ELEVATED))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .text_xs()
                    .text_color(rgb(TEXT_SEC))
                    .child("Windows x64"),
            );

        let body: gpui::AnyElement = match (self.mode, self.stage) {
            (SetupMode::Install, WizardStage::Configure) => div()
                .flex()
                .flex_col()
                .gap_4()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1p5()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(TEXT_MUTED))
                                .child("DESTINATION FOLDER"),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_1()
                                        .px_3()
                                        .py_2()
                                        .rounded_md()
                                        .bg(rgb(BG_PANEL))
                                        .border_1()
                                        .border_color(rgb(BORDER))
                                        .text_xs()
                                        .text_color(rgb(TEXT_PRI))
                                        .truncate()
                                        .child(self.install_dir.to_string_lossy().to_string()),
                                )
                                .child(
                                    div()
                                        .id("btn-browse")
                                        .px_3()
                                        .py_2()
                                        .rounded_md()
                                        .cursor_pointer()
                                        .bg(rgb(BG_ELEVATED))
                                        .border_1()
                                        .border_color(rgb(BORDER_STRONG))
                                        .hover(|s| s.bg(rgb(BG_HOVER)))
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgb(TEXT_PRI))
                                        .on_click(cx.listener(|this, _ev, _win, cx| {
                                            this.browse_install_dir(cx);
                                        }))
                                        .child("Browse..."),
                                ),
                        ),
                )
                .child(
                    div()
                        .pt_3()
                        .border_t_1()
                        .border_color(rgb(BORDER))
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .pb_1()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(TEXT_MUTED))
                                .child("OPTIONS"),
                        )
                        .child(self.checkbox_row(
                            "opt-desktop",
                            "Create Desktop shortcut",
                            self.create_desktop_shortcut,
                            |this, _| this.create_desktop_shortcut = !this.create_desktop_shortcut,
                            cx,
                        ))
                        .child(self.checkbox_row(
                            "opt-startmenu",
                            "Create Start Menu shortcut",
                            self.create_start_menu,
                            |this, _| this.create_start_menu = !this.create_start_menu,
                            cx,
                        ))
                        .child(self.checkbox_row(
                            "opt-startup",
                            "Launch DLW when Windows starts",
                            self.launch_on_startup,
                            |this, _| this.launch_on_startup = !this.launch_on_startup,
                            cx,
                        ))
                        .child(self.checkbox_row(
                            "opt-launch",
                            "Launch DLW after installation",
                            self.launch_after_install,
                            |this, _| this.launch_after_install = !this.launch_after_install,
                            cx,
                        )),
                )
                .into_any_element(),

            (SetupMode::Uninstall, WizardStage::Configure) => div()
                .flex()
                .flex_col()
                .gap_4()
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(TEXT_SEC))
                        .child(format!(
                            "This will remove DLW - Desktop Live Wallpaper from:\n{}",
                            self.install_dir.to_string_lossy()
                        )),
                )
                .child(
                    div()
                        .p_3()
                        .rounded_md()
                        .bg(rgb(BG_PANEL))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .child(self.checkbox_row(
                            "opt-rmdata",
                            "Also delete saved wallpaper library & settings (%APPDATA%\\dlw)",
                            self.remove_user_data,
                            |this, _| this.remove_user_data = !this.remove_user_data,
                            cx,
                        )),
                )
                .into_any_element(),

            (_, WizardStage::Working) => {
                let pct = (prog_snap.percent.clamp(0.0, 1.0) * 100.0).round() as i32;
                let bar_w = (460.0 * prog_snap.percent.clamp(0.05, 1.0)).round();
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(TEXT_PRI))
                                    .child(prog_snap.status),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(TEXT_MUTED))
                                    .child(format!("{pct}%")),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(8.0))
                            .rounded_full()
                            .overflow_hidden()
                            .bg(rgb(BG_ELEVATED))
                            .child(
                                div()
                                    .h_full()
                                    .w(px(bar_w))
                                    .rounded_full()
                                    .bg(rgb(if self.mode == SetupMode::Uninstall {
                                        DANGER
                                    } else {
                                        ACCENT_BG
                                    })),
                            ),
                    )
                    .into_any_element()
            }

            (_, WizardStage::Finished) => div()
                .flex_1()
                .flex()
                .flex_col()
                .justify_center()
                .gap_2p5()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .size(px(22.0))
                                .rounded_full()
                                .bg(rgb(SUCCESS))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_xs()
                                .font_weight(FontWeight::BOLD)
                                .text_color(rgb(BG_CANVAS))
                                .child("✓"),
                        )
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(TEXT_PRI))
                                .child(match self.mode {
                                    SetupMode::Install => "DLW has been installed",
                                    SetupMode::Uninstall => "DLW has been uninstalled",
                                }),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(TEXT_SEC))
                        .child(match self.mode {
                            SetupMode::Install => format!(
                                "Installed to {}. You can uninstall anytime from Windows Settings > Installed Apps.",
                                self.install_dir.to_string_lossy()
                            ),
                            SetupMode::Uninstall => {
                                "All program files, shortcuts, and registry entries have been removed.".into()
                            }
                        }),
                )
                .into_any_element(),

            (_, WizardStage::Error) => div()
                .flex_1()
                .flex()
                .flex_col()
                .justify_center()
                .gap_2()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(DANGER))
                        .child("Operation Failed"),
                )
                .child(
                    div()
                        .p_3()
                        .rounded_md()
                        .bg(rgb(0x1c1113))
                        .border_1()
                        .border_color(rgb(0x451a1d))
                        .text_xs()
                        .text_color(rgb(TEXT_PRI))
                        .child(self.error_msg.clone().unwrap_or_else(|| "Unknown error".into())),
                )
                .into_any_element(),
        };

        let footer = div()
            .px_6()
            .py_3p5()
            .bg(rgb(BG_PANEL))
            .border_t_1()
            .border_color(rgb(BORDER))
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(TEXT_MUTED))
                    .child(match self.mode {
                        SetupMode::Install => "MIT License · No admin required",
                        SetupMode::Uninstall => "DLW Uninstaller",
                    }),
            )
            .child(match self.stage {
                WizardStage::Configure => div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("btn-cancel")
                            .px_3p5()
                            .py_1p5()
                            .rounded_md()
                            .cursor_pointer()
                            .bg(rgb(BG_ELEVATED))
                            .border_1()
                            .border_color(rgb(BORDER))
                            .hover(|s| s.bg(rgb(BG_HOVER)))
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(TEXT_SEC))
                            .on_click(cx.listener(|_this, _ev, _win, cx| {
                                cx.quit();
                            }))
                            .child("Cancel"),
                    )
                    .child(
                        div()
                            .id("btn-primary")
                            .px_4()
                            .py_1p5()
                            .rounded_md()
                            .cursor_pointer()
                            .bg(rgb(match self.mode {
                                SetupMode::Install => ACCENT_BG,
                                SetupMode::Uninstall => DANGER,
                            }))
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(match self.mode {
                                SetupMode::Install => ACCENT_FG,
                                SetupMode::Uninstall => 0xffffff,
                            }))
                            .on_click(cx.listener(|this, _ev, _win, cx| match this.mode {
                                SetupMode::Install => this.start_install(cx),
                                SetupMode::Uninstall => this.start_uninstall(cx),
                            }))
                            .child(match self.mode {
                                SetupMode::Install => "Install",
                                SetupMode::Uninstall => "Uninstall",
                            }),
                    )
                    .into_any_element(),

                WizardStage::Working => div()
                    .text_xs()
                    .text_color(rgb(TEXT_MUTED))
                    .child("Please wait...")
                    .into_any_element(),

                WizardStage::Finished | WizardStage::Error => div()
                    .id("btn-finish")
                    .px_4()
                    .py_1p5()
                    .rounded_md()
                    .cursor_pointer()
                    .bg(rgb(ACCENT_BG))
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(ACCENT_FG))
                    .on_click(cx.listener(|this, _ev, _win, cx| {
                        if this.mode == SetupMode::Install
                            && this.stage == WizardStage::Finished
                            && this.launch_after_install
                        {
                            let exe = this.install_dir.join("DLW.exe");
                            let _ = Command::new(exe).spawn();
                        }
                        cx.quit();
                    }))
                    .child(if self.stage == WizardStage::Finished {
                        "Finish"
                    } else {
                        "Close"
                    })
                    .into_any_element(),
            });

        div()
            .size_full()
            .bg(rgb(BG_CANVAS))
            .text_color(rgb(TEXT_PRI))
            .flex()
            .flex_col()
            .child(header)
            .child(
                div()
                    .flex_1()
                    .px_6()
                    .py_5()
                    .flex()
                    .flex_col()
                    .child(body),
            )
            .child(footer)
    }
}

fn main() {
    let mode = if is_uninstall_mode() {
        SetupMode::Uninstall
    } else {
        SetupMode::Install
    };

    Application::new().with_assets(SetupAssets).run(move |cx: &mut App| {
        let (w, h, title) = match mode {
            SetupMode::Install => (560.0, 440.0, "DLW Setup - Desktop Live Wallpaper"),
            SetupMode::Uninstall => (500.0, 320.0, "Uninstall DLW"),
        };
        let bounds = Bounds::centered(None, gpui::size(px(w), px(h)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some(title.into()),
                ..Default::default()
            }),
            is_resizable: false,
            ..Default::default()
        };

        let _ = cx.open_window(options, move |_win, cx| cx.new(move |cx| SetupView::new(mode, cx)));
        cx.activate(true);

        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
    });
}
