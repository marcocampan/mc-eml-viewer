#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod eml;
mod updates;

use eml::{
    parse_eml_bytes, parse_eml_file, save_all_attachments_to_dir, save_attachment_to_path,
    unique_destination_path, LoadedEmail, ParsedEmailView,
};
use updates::{
    app_data_dir, check_for_updates, load_settings, save_settings, AppSettings, UpdateCheckResult,
};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::window::{Icon, WindowBuilder};
use wry::{DragDropEvent, WebContext, WebView, WebViewBuilder};

const UI_HTML: &str = include_str!("ui.html");
const APP_ICON_RGBA: &[u8] = include_bytes!("../assets/icon_32.rgba");

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum IpcCommand {
    Ready,
    OpenFileDialog,
    OpenFilePath { path: String },
    SaveAttachment { index: usize },
    SaveAllAttachments { include_inline: bool },
    OpenAttachment { index: usize },
    PopNestedEmail,
    OpenExternalUrl { url: String },
    RevealPath { path: String },
    AssociateEml,
    OpenDefaultAppsSettings,
    SetSettings { check_updates_on_startup: bool },
    CheckUpdatesNow,
    SetAlwaysOnTop { enabled: bool },
    OpenInMailClient,
    CopyText { text: String, toast_message: Option<String> },
}

#[derive(Debug, Clone, Serialize)]
struct SessionFileEntry {
    path: String,
    name: String,
}

#[derive(Debug, Serialize)]
struct LoadEmailPayload<'a> {
    email: &'a ParsedEmailView,
    nested_depth: usize,
    session_files: &'a [SessionFileEntry],
    active_file_path: Option<&'a str>,
}

#[derive(Debug, Serialize)]
struct ToastPayload {
    message: String,
    kind: String,
    action_label: Option<String>,
    action_path: Option<String>,
}

enum UserEvent {
    IpcMessage(String),
    DragActive(bool),
    FilesDropped(Vec<PathBuf>),
    FilesPicked(Vec<PathBuf>),
    Toast(ToastPayload),
    UpdateChecked(UpdateCheckResult),
}

struct AppState {
    ui_ready: bool,
    pending_cli_files: Vec<PathBuf>,
    session_files: Vec<SessionFileEntry>,
    active_file_path: Option<String>,
    email_stack: Vec<LoadedEmail>,
    preview_temp_dir: PathBuf,
    settings: AppSettings,
}

impl AppState {
    fn new(cli_files: Vec<PathBuf>) -> Self {
        let preview_temp_dir = std::env::temp_dir().join(format!(
            "eml-viewer-preview-{}",
            std::process::id()
        ));
        Self {
            ui_ready: false,
            pending_cli_files: cli_files,
            session_files: Vec::new(),
            active_file_path: None,
            email_stack: Vec::new(),
            preview_temp_dir,
            settings: load_settings(),
        }
    }

    fn current_email(&self) -> Option<&LoadedEmail> {
        self.email_stack.last()
    }

    fn add_session_files(&mut self, paths: &[PathBuf]) {
        for p in paths {
            let path_str = p.display().to_string();
            if !self
                .session_files
                .iter()
                .any(|e| e.path.eq_ignore_ascii_case(&path_str))
            {
                let name = p
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path_str.clone());
                self.session_files.push(SessionFileEntry {
                    path: path_str,
                    name,
                });
            }
        }
    }
}

fn main() {
    let cli_files: Vec<PathBuf> = std::env::args_os()
        .skip(1)
        .map(PathBuf::from)
        .filter(|p| p.exists() && p.is_file())
        .collect();

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let window_icon = Icon::from_rgba(APP_ICON_RGBA.to_vec(), 32, 32).ok();

    let window = WindowBuilder::new()
        .with_title("MC - EML Viewer")
        .with_window_icon(window_icon)
        .with_inner_size(LogicalSize::new(800.0, 600.0))
        .with_min_inner_size(LogicalSize::new(640.0, 460.0))
        .build(&event_loop)
        .expect("Impossibile creare la finestra principale");

    let ipc_proxy = proxy.clone();
    let drop_proxy = proxy.clone();

    let mut web_context = WebContext::new(Some(webview_data_dir()));

    let dragging_files = std::sync::atomic::AtomicBool::new(false);

    let rendered_html = UI_HTML.replace("__APP_VERSION__", env!("CARGO_PKG_VERSION"));

    let webview = WebViewBuilder::with_web_context(&mut web_context)
        .with_html(rendered_html)
        .with_ipc_handler(move |req| {
            let body = req.body().clone();
            let _ = ipc_proxy.send_event(UserEvent::IpcMessage(body));
        })
        .with_drag_drop_handler(move |event| {
            use std::sync::atomic::Ordering;
            match event {
                DragDropEvent::Enter { paths, .. } => {
                    let has_files = !paths.is_empty();
                    dragging_files.store(has_files, Ordering::Relaxed);
                    if has_files {
                        let _ = drop_proxy.send_event(UserEvent::DragActive(true));
                        true
                    } else {
                        false
                    }
                }
                DragDropEvent::Over { .. } => dragging_files.load(Ordering::Relaxed),
                DragDropEvent::Leave => {
                    if dragging_files.swap(false, Ordering::Relaxed) {
                        let _ = drop_proxy.send_event(UserEvent::DragActive(false));
                        true
                    } else {
                        false
                    }
                }
                DragDropEvent::Drop { paths, .. } => {
                    let was_files = dragging_files.swap(false, Ordering::Relaxed) || !paths.is_empty();
                    if was_files {
                        let _ = drop_proxy.send_event(UserEvent::DragActive(false));
                        if !paths.is_empty() {
                            let _ = drop_proxy.send_event(UserEvent::FilesDropped(paths));
                        }
                        true
                    } else {
                        false
                    }
                }
                _ => false,
            }
        })
        .with_new_window_req_handler(|url| {
            open_safe_url(&url);
            false
        })
        .with_navigation_handler(|url| {
            if is_internal_webview_url(&url) {
                true
            } else {
                open_safe_url(&url);
                false
            }
        })
        .build(&window)
        .expect("Impossibile inizializzare WebView2");

    let mut state = AppState::new(cli_files);

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                *control_flow = ControlFlow::Exit;
            }
            Event::LoopDestroyed => {
                if state.preview_temp_dir.exists() {
                    let _ = fs::remove_dir_all(&state.preview_temp_dir);
                }
            }
            Event::UserEvent(user_event) => match user_event {
                UserEvent::DragActive(active) => {
                    let _ = webview.evaluate_script(&format!(
                        "window.__emlApp && window.__emlApp.setDragging({});",
                        if active { "true" } else { "false" }
                    ));
                }
                UserEvent::FilesDropped(paths) | UserEvent::FilesPicked(paths) => {
                    handle_open_paths(&mut state, &webview, &window, paths);
                }
                UserEvent::Toast(toast) => {
                    send_toast(&webview, &toast);
                }
                UserEvent::UpdateChecked(result) => {
                    send_update_result(&webview, &result);
                }
                UserEvent::IpcMessage(raw_json) => {
                    match serde_json::from_str::<IpcCommand>(&raw_json) {
                        Ok(cmd) => {
                            handle_ipc(cmd, &mut state, &webview, &window, &proxy);
                        }
                        Err(err) => {
                            send_toast(
                                &webview,
                                &ToastPayload {
                                    message: format!("Comando interno non valido: {}", err),
                                    kind: "error".into(),
                                    action_label: None,
                                    action_path: None,
                                },
                            );
                        }
                    }
                }
            },
            _ => {}
        }
    });
}

fn handle_ipc(
    cmd: IpcCommand,
    state: &mut AppState,
    webview: &WebView,
    window: &tao::window::Window,
    proxy: &EventLoopProxy<UserEvent>,
) {
    match cmd {
        IpcCommand::Ready => {
            state.ui_ready = true;
            send_settings(webview, &state.settings);
            if !state.pending_cli_files.is_empty() {
                let files = std::mem::take(&mut state.pending_cli_files);
                handle_open_paths(state, webview, window, files);
            }
            if state.settings.check_updates_on_startup {
                let proxy = proxy.clone();
                std::thread::spawn(move || {
                    let result = check_for_updates(false);
                    let _ = proxy.send_event(UserEvent::UpdateChecked(result));
                });
            }
        }
        IpcCommand::OpenFileDialog => {
            let proxy = proxy.clone();
            std::thread::spawn(move || {
                if let Some(files) = rfd::FileDialog::new()
                    .set_title("Apri file EML")
                    .add_filter("File Email (*.eml)", &["eml"])
                    .add_filter("Tutti i file (*.*)", &["*"])
                    .pick_files()
                {
                    let _ = proxy.send_event(UserEvent::FilesPicked(files));
                }
            });
        }
        IpcCommand::OpenFilePath { path } => {
            let p = PathBuf::from(path);
            load_root_file(state, webview, window, &p);
        }
        IpcCommand::SaveAttachment { index } => {
            let Some(current) = state.current_email() else {
                return;
            };
            let Some(att) = current.attachments.get(index).cloned() else {
                send_toast(
                    webview,
                    &ToastPayload {
                        message: "Allegato non trovato.".into(),
                        kind: "error".into(),
                        action_label: None,
                        action_path: None,
                    },
                );
                return;
            };

            let proxy = proxy.clone();
            std::thread::spawn(move || {
                let default_name = att.info.filename.clone();
                if let Some(dest) = rfd::FileDialog::new()
                    .set_title("Salva allegato")
                    .set_file_name(&default_name)
                    .save_file()
                {
                    let toast = match save_attachment_to_path(&att, &dest) {
                        Ok(()) => ToastPayload {
                            message: format!("Allegato salvato: {}", dest.display()),
                            kind: "success".into(),
                            action_label: Some("Mostra in cartella".into()),
                            action_path: Some(dest.display().to_string()),
                        },
                        Err(e) => ToastPayload {
                            message: e,
                            kind: "error".into(),
                            action_label: None,
                            action_path: None,
                        },
                    };
                    let _ = proxy.send_event(UserEvent::Toast(toast));
                }
            });
        }
        IpcCommand::SaveAllAttachments { include_inline } => {
            let Some(current) = state.current_email() else {
                return;
            };
            let attachments = current.attachments.clone();
            let count_to_save = attachments
                .iter()
                .filter(|a| include_inline || !a.info.is_inline)
                .count();
            if count_to_save == 0 {
                send_toast(
                    webview,
                    &ToastPayload {
                        message: "Nessun allegato da salvare.".into(),
                        kind: "info".into(),
                        action_label: None,
                        action_path: None,
                    },
                );
                return;
            }

            let proxy = proxy.clone();
            std::thread::spawn(move || {
                if let Some(dir) = rfd::FileDialog::new()
                    .set_title("Scegli cartella dove salvare tutti gli allegati")
                    .pick_folder()
                {
                    let toast = match save_all_attachments_to_dir(&attachments, &dir, include_inline)
                    {
                        Ok(saved) => ToastPayload {
                            message: format!(
                                "Salvati {} allegati in {}",
                                saved.len(),
                                dir.display()
                            ),
                            kind: "success".into(),
                            action_label: Some("Apri cartella".into()),
                            action_path: Some(dir.display().to_string()),
                        },
                        Err(e) => ToastPayload {
                            message: e,
                            kind: "error".into(),
                            action_label: None,
                            action_path: None,
                        },
                    };
                    let _ = proxy.send_event(UserEvent::Toast(toast));
                }
            });
        }
        IpcCommand::OpenAttachment { index } => {
            let Some(current) = state.current_email() else {
                return;
            };
            let Some(att) = current.attachments.get(index).cloned() else {
                return;
            };

            if att.info.is_eml {
                match parse_eml_bytes(&att.bytes, att.info.filename.clone(), None) {
                    Ok(nested) => {
                        state.email_stack.push(nested);
                        push_current_email_to_ui(state, webview, window);
                    }
                    Err(e) => {
                        send_toast(
                            webview,
                            &ToastPayload {
                                message: format!("Impossibile aprire l'EML annidato: {}", e),
                                kind: "error".into(),
                                action_label: None,
                                action_path: None,
                            },
                        );
                    }
                }
                return;
            }

            if let Err(e) = fs::create_dir_all(&state.preview_temp_dir) {
                send_toast(
                    webview,
                    &ToastPayload {
                        message: format!("Errore creazione cartella temporanea: {}", e),
                        kind: "error".into(),
                        action_label: None,
                        action_path: None,
                    },
                );
                return;
            }

            let temp_file = unique_destination_path(&state.preview_temp_dir, &att.info.filename);
            match save_attachment_to_path(&att, &temp_file) {
                Ok(()) => {
                    if let Err(e) = shell_open_target(&temp_file.display().to_string()) {
                        send_toast(
                            webview,
                            &ToastPayload {
                                message: format!("Impossibile aprire l'allegato: {}", e),
                                kind: "error".into(),
                                action_label: None,
                                action_path: None,
                            },
                        );
                    }
                }
                Err(e) => {
                    send_toast(
                        webview,
                        &ToastPayload {
                            message: e,
                            kind: "error".into(),
                            action_label: None,
                            action_path: None,
                        },
                    );
                }
            }
        }
        IpcCommand::PopNestedEmail => {
            if state.email_stack.len() > 1 {
                state.email_stack.pop();
                push_current_email_to_ui(state, webview, window);
            }
        }
        IpcCommand::OpenExternalUrl { url } => {
            open_safe_url(&url);
        }
        IpcCommand::RevealPath { path } => {
            reveal_in_explorer(Path::new(&path));
        }
        IpcCommand::AssociateEml => {
            let toast = match register_eml_file_association() {
                Ok(exe_path) => ToastPayload {
                    message: format!(
                        "MC - EML Viewer registrato per i file .eml ({}). Se Thunderbird è ancora predefinito, aprilo in App predefinite di Windows.",
                        exe_path
                    ),
                    kind: "success".into(),
                    action_label: Some("Apri App predefinite".into()),
                    action_path: Some("ms-settings:defaultapps".into()),
                },
                Err(e) => ToastPayload {
                    message: format!("Errore registrazione .eml: {}", e),
                    kind: "error".into(),
                    action_label: None,
                    action_path: None,
                },
            };
            send_toast(webview, &toast);
        }
        IpcCommand::OpenDefaultAppsSettings => {
            let _ = shell_open_target("ms-settings:defaultapps");
        }
        IpcCommand::SetSettings {
            check_updates_on_startup,
        } => {
            state.settings.check_updates_on_startup = check_updates_on_startup;
            if let Err(err) = save_settings(&state.settings) {
                send_toast(
                    webview,
                    &ToastPayload {
                        message: err,
                        kind: "error".into(),
                        action_label: None,
                        action_path: None,
                    },
                );
            } else {
                send_settings(webview, &state.settings);
            }
        }
        IpcCommand::CheckUpdatesNow => {
            let proxy = proxy.clone();
            std::thread::spawn(move || {
                let result = check_for_updates(true);
                let _ = proxy.send_event(UserEvent::UpdateChecked(result));
            });
        }
        IpcCommand::SetAlwaysOnTop { enabled } => {
            window.set_always_on_top(enabled);
            let _ = webview.evaluate_script(&format!(
                "window.__emlApp && window.__emlApp.setPinned({});",
                if enabled { "true" } else { "false" }
            ));
        }
        IpcCommand::OpenInMailClient => {
            let Some(current) = state.current_email().cloned() else {
                return;
            };
            let eml_path_res: Result<PathBuf, String> =
                if let Some(ref existing) = current.view.file_path {
                    let p = PathBuf::from(existing);
                    if p.is_file() {
                        Ok(p)
                    } else {
                        Err(format!("Il file '{}' non è più presente su disco.", existing))
                    }
                } else if let Some(ref raw) = current.nested_raw_bytes {
                    fs::create_dir_all(&state.preview_temp_dir)
                        .map_err(|e| format!("Errore creazione cartella temporanea: {}", e))
                        .and_then(|_| {
                            let safe_name = if current
                                .view
                                .source_label
                                .to_ascii_lowercase()
                                .ends_with(".eml")
                            {
                                current.view.source_label.clone()
                            } else {
                                format!("{}.eml", current.view.source_label)
                            };
                            let target =
                                unique_destination_path(&state.preview_temp_dir, &safe_name);
                            fs::write(&target, raw)
                                .map_err(|e| format!("Impossibile preparare il file EML: {}", e))?;
                            Ok(target)
                        })
                } else {
                    Err("Nessun file EML disponibile da aprire.".into())
                };

            let toast = match eml_path_res {
                Ok(eml_path) => match open_eml_in_mail_client(&eml_path, &current.view) {
                    Ok(client_name) => ToastPayload {
                        message: format!("Email aperta in {}.", client_name),
                        kind: "success".into(),
                        action_label: None,
                        action_path: None,
                    },
                    Err(e) => ToastPayload {
                        message: e,
                        kind: "error".into(),
                        action_label: None,
                        action_path: None,
                    },
                },
                Err(e) => ToastPayload {
                    message: e,
                    kind: "error".into(),
                    action_label: None,
                    action_path: None,
                },
            };
            send_toast(webview, &toast);
        }
        IpcCommand::CopyText {
            text,
            toast_message,
        } => {
            let toast = match copy_text_to_clipboard(&text) {
                Ok(()) => ToastPayload {
                    message: toast_message
                        .unwrap_or_else(|| "Copiato negli appunti.".to_string()),
                    kind: "success".into(),
                    action_label: None,
                    action_path: None,
                },
                Err(e) => ToastPayload {
                    message: format!("Impossibile copiare negli appunti: {}", e),
                    kind: "error".into(),
                    action_label: None,
                    action_path: None,
                },
            };
            send_toast(webview, &toast);
        }
    }
}

fn handle_open_paths(
    state: &mut AppState,
    webview: &WebView,
    window: &tao::window::Window,
    paths: Vec<PathBuf>,
) {
    let valid_files: Vec<PathBuf> = paths.into_iter().filter(|p| p.is_file()).collect();
    if valid_files.is_empty() {
        return;
    }

    state.add_session_files(&valid_files);
    if let Some(first) = valid_files.first() {
        load_root_file(state, webview, window, first);
    }
}

fn load_root_file(
    state: &mut AppState,
    webview: &WebView,
    window: &tao::window::Window,
    path: &Path,
) {
    match parse_eml_file(path) {
        Ok(loaded) => {
            state.active_file_path = Some(path.display().to_string());
            state.email_stack.clear();
            state.email_stack.push(loaded);
            push_current_email_to_ui(state, webview, window);
        }
        Err(err) => {
            send_toast(
                webview,
                &ToastPayload {
                    message: err,
                    kind: "error".into(),
                    action_label: None,
                    action_path: None,
                },
            );
        }
    }
}

fn push_current_email_to_ui(
    state: &AppState,
    webview: &WebView,
    window: &tao::window::Window,
) {
    let Some(current) = state.current_email() else {
        return;
    };

    window.set_title(&format!("{} — MC - EML Viewer", current.view.subject));

    let payload = LoadEmailPayload {
        email: &current.view,
        nested_depth: state.email_stack.len().saturating_sub(1),
        session_files: &state.session_files,
        active_file_path: state.active_file_path.as_deref(),
    };

    if let Ok(json) = serde_json::to_string(&payload) {
        let safe_json = json.replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029");
        let script = format!("window.__emlApp && window.__emlApp.loadEmail({});", safe_json);
        let _ = webview.evaluate_script(&script);
    }
}

fn send_toast(webview: &WebView, toast: &ToastPayload) {
    if let Ok(json) = serde_json::to_string(toast) {
        let safe_json = json.replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029");
        let script = format!("window.__emlApp && window.__emlApp.toast({});", safe_json);
        let _ = webview.evaluate_script(&script);
    }
}

fn send_settings(webview: &WebView, settings: &AppSettings) {
    if let Ok(json) = serde_json::to_string(settings) {
        let script = format!("window.__emlApp && window.__emlApp.setSettings({});", json);
        let _ = webview.evaluate_script(&script);
    }
}

fn send_update_result(webview: &WebView, result: &UpdateCheckResult) {
    if let Ok(json) = serde_json::to_string(result) {
        let safe_json = json.replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029");
        let script = format!(
            "window.__emlApp && window.__emlApp.onUpdateResult({});",
            safe_json
        );
        let _ = webview.evaluate_script(&script);
    }
}

fn is_internal_webview_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("about:")
        || lower.starts_with("data:")
        || lower.starts_with("blob:")
        || lower.starts_with("http://wry.localhost")
        || lower.starts_with("https://wry.localhost")
}

fn webview_data_dir() -> PathBuf {
    let dir = app_data_dir().join("WebView2");
    let _ = fs::create_dir_all(&dir);
    dir
}

fn open_safe_url(url: &str) {
    let lower = url.trim().to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("mailto:")
    {
        let _ = shell_open_target(url.trim());
    }
}

fn reveal_in_explorer(path: &Path) {
    let raw = path.display().to_string();
    if raw.eq_ignore_ascii_case("ms-settings:defaultapps") {
        let _ = shell_open_target("ms-settings:defaultapps");
        return;
    }
    let target_dir = if path.is_dir() {
        path
    } else {
        path.parent().unwrap_or(path)
    };
    let _ = shell_open_target(&target_dir.display().to_string());
}

#[cfg(target_os = "windows")]
fn register_eml_file_association() -> Result<String, String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, REG_SZ,
    };
    use windows_sys::Win32::UI::Shell::{SHChangeNotify, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    fn set_hkcu_sz(subkey: &str, value_name: Option<&str>, data: &str) -> Result<(), String> {
        let subkey_w = to_wide(subkey);
        let mut hkey: HKEY = ptr::null_mut();
        let status = unsafe {
            RegCreateKeyW(HKEY_CURRENT_USER, subkey_w.as_ptr(), &mut hkey)
        };
        if status != 0 {
            return Err(format!("Impossibile creare chiave {} (errore {})", subkey, status));
        }

        let name_w = value_name.map(to_wide);
        let name_ptr = name_w
            .as_ref()
            .map(|v| v.as_ptr())
            .unwrap_or(ptr::null());
        let data_w = to_wide(data);
        let byte_len = (data_w.len() * std::mem::size_of::<u16>()) as u32;

        let set_status = unsafe {
            RegSetValueExW(
                hkey,
                name_ptr,
                0,
                REG_SZ,
                data_w.as_ptr() as *const u8,
                byte_len,
            )
        };
        unsafe {
            RegCloseKey(hkey);
        }

        if set_status != 0 {
            return Err(format!("Impossibile scrivere valore in {} (errore {})", subkey, set_status));
        }
        Ok(())
    }

    let exe_path = std::env::current_exe()
        .map_err(|e| format!("Impossibile determinare il percorso dell'eseguibile: {}", e))?;
    let exe_str = exe_path.display().to_string();
    let exe_name = exe_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "mc-eml-viewer.exe".to_string());

    let open_cmd = format!("\"{}\" \"%1\"", exe_str);
    let icon_val = format!("\"{}\",0", exe_str);
    let prog_id = "EmlViewer.Email";

    // ProgID
    set_hkcu_sz(&format!("Software\\Classes\\{}", prog_id), None, "Messaggio Email (MC - EML Viewer)")?;
    set_hkcu_sz(&format!("Software\\Classes\\{}\\DefaultIcon", prog_id), None, &icon_val)?;
    set_hkcu_sz(&format!("Software\\Classes\\{}\\shell\\open\\command", prog_id), None, &open_cmd)?;

    // Applications\<exe> per il menu "Apri con"
    let app_key = format!("Software\\Classes\\Applications\\{}", exe_name);
    set_hkcu_sz(&app_key, Some("FriendlyAppName"), "MC - EML Viewer")?;
    set_hkcu_sz(&format!("{}\\SupportedTypes", app_key), Some(".eml"), "")?;
    set_hkcu_sz(&format!("{}\\shell\\open\\command", app_key), None, &open_cmd)?;

    // Estensione .eml
    set_hkcu_sz("Software\\Classes\\.eml", None, prog_id)?;
    set_hkcu_sz("Software\\Classes\\.eml\\OpenWithProgids", Some(prog_id), "")?;

    // Windows 10/11 RegisteredApplications (per comparire in Impostazioni -> App predefinite)
    set_hkcu_sz("Software\\EMLViewer\\Capabilities", Some("ApplicationName"), "MC - EML Viewer")?;
    set_hkcu_sz(
        "Software\\EMLViewer\\Capabilities",
        Some("ApplicationDescription"),
        "MC - EML Viewer: visualizzatore veloce di file EML e allegati",
    )?;
    set_hkcu_sz("Software\\EMLViewer\\Capabilities\\FileAssociations", Some(".eml"), prog_id)?;
    set_hkcu_sz("Software\\RegisteredApplications", Some("EMLViewer"), "Software\\EMLViewer\\Capabilities")?;

    unsafe {
        SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, ptr::null(), ptr::null());
    }

    Ok(exe_str)
}

#[cfg(not(target_os = "windows"))]
fn register_eml_file_association() -> Result<String, String> {
    Err("Associazione file supportata solo su Windows".into())
}

#[cfg(target_os = "windows")]
fn shell_open_target(target: &str) -> Result<(), String> {
    shell_execute_with_params(target, None)
}

#[cfg(target_os = "windows")]
fn shell_execute_with_params(target: &str, params: Option<&str>) -> Result<(), String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let verb: Vec<u16> = OsStr::new("open")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let file: Vec<u16> = OsStr::new(target)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let params_w: Option<Vec<u16>> = params.map(|p| {
        OsStr::new(p)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    });
    let params_ptr = params_w
        .as_ref()
        .map(|v| v.as_ptr())
        .unwrap_or(ptr::null());

    let result = unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            params_ptr,
            ptr::null(),
            SW_SHOWNORMAL,
        )
    };

    if (result as isize) > 32 {
        Ok(())
    } else {
        Err(format!("ShellExecuteW codice {}", result as isize))
    }
}

#[cfg(not(target_os = "windows"))]
fn shell_open_target(_target: &str) -> Result<(), String> {
    Err("Apertura supportata solo su Windows".into())
}

#[cfg(target_os = "windows")]
fn open_eml_in_mail_client(eml_path: &Path, view: &ParsedEmailView) -> Result<String, String> {
    if let Some((client_name, exe_path)) = find_windows_mail_client() {
        let exe_str = exe_path.display().to_string();
        let exe_lower = exe_path
            .file_name()
            .map(|s| s.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();

        let params = if exe_lower == "outlook.exe" {
            format!("/eml \"{}\"", eml_path.display())
        } else {
            format!("\"{}\"", eml_path.display())
        };

        shell_execute_with_params(&exe_str, Some(&params))
            .map_err(|e| format!("Impossibile avviare {}: {}", client_name, e))?;
        return Ok(client_name);
    }

    // Fallback: apre una risposta mailto: se nessun client desktop (Thunderbird/Outlook/ecc.) è rilevato
    let recipient = view
        .reply_to
        .first()
        .or_else(|| view.from.first())
        .map(|a| a.address.as_str())
        .unwrap_or("");

    let subject_clean = if view.subject.to_ascii_lowercase().starts_with("re:") {
        view.subject.clone()
    } else {
        format!("Re: {}", view.subject)
    };
    let mailto = format!(
        "mailto:{}?subject={}",
        recipient,
        percent_encode_query(&subject_clean)
    );
    shell_open_target(&mailto)
        .map_err(|_| "Nessun client email desktop (es. Thunderbird o Outlook) trovato su questo PC.".to_string())?;
    Ok("client email predefinito (mailto)".to_string())
}

#[cfg(not(target_os = "windows"))]
fn open_eml_in_mail_client(_eml_path: &Path, _view: &ParsedEmailView) -> Result<String, String> {
    Err("Supportato solo su Windows".into())
}

fn percent_encode_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                out.push_str(&format!("%{:02X}", b));
            }
        }
    }
    out
}

fn extract_exe_from_command(cmd: &str) -> Option<PathBuf> {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return None;
    }

    let raw_exe = if let Some(rest) = trimmed.strip_prefix('"') {
        rest.split('"').next()?.trim()
    } else {
        let lower = trimmed.to_ascii_lowercase();
        if let Some(pos) = lower.find(".exe") {
            trimmed[..pos + 4].trim()
        } else {
            trimmed.split_whitespace().next()?
        }
    };

    if raw_exe.is_empty() {
        return None;
    }

    let expanded = expand_basic_env_vars(raw_exe);
    Some(PathBuf::from(expanded))
}

fn expand_basic_env_vars(input: &str) -> String {
    let mut out = input.to_string();
    for var in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA", "APPDATA", "SystemRoot"] {
        if let Some(val) = std::env::var_os(var) {
            let needle = format!("%{}%", var);
            if let Some(idx) = out.to_ascii_lowercase().find(&needle.to_ascii_lowercase()) {
                let end = idx + needle.len();
                out.replace_range(idx..end, &val.to_string_lossy());
            }
        }
    }
    out
}

#[cfg(target_os = "windows")]
fn find_windows_mail_client() -> Option<(String, PathBuf)> {
    use windows_sys::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

    let current_exe_name = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()))
        .unwrap_or_else(|| "mc-eml-viewer.exe".to_string());

    let is_valid_client = |p: &Path| -> bool {
        if !p.is_file() {
            return false;
        }
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        !name.is_empty() && name != current_exe_name && name != "eml-viewer.exe"
    };

    // 1. Preferenza diretta a Mozilla Thunderbird (se installato)
    let thunderbird_reg_paths: &[(HKEY, &str, Option<&str>)] = &[
        (
            HKEY_LOCAL_MACHINE,
            "SOFTWARE\\Clients\\Mail\\Mozilla Thunderbird\\shell\\open\\command",
            None,
        ),
        (
            HKEY_CURRENT_USER,
            "Software\\Clients\\Mail\\Mozilla Thunderbird\\shell\\open\\command",
            None,
        ),
        (
            HKEY_LOCAL_MACHINE,
            "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\App Paths\\thunderbird.exe",
            None,
        ),
        (
            HKEY_CURRENT_USER,
            "Software\\Microsoft\\Windows\\CurrentVersion\\App Paths\\thunderbird.exe",
            None,
        ),
    ];

    for (root, subkey, val_name) in thunderbird_reg_paths {
        if let Some(cmd) = read_reg_sz(*root, subkey, *val_name) {
            if let Some(exe) = extract_exe_from_command(&cmd) {
                if is_valid_client(&exe) {
                    return Some(("Mozilla Thunderbird".to_string(), exe));
                }
            }
        }
    }

    for candidate in [
        r"C:\Program Files\Mozilla Thunderbird\thunderbird.exe",
        r"C:\Program Files (x86)\Mozilla Thunderbird\thunderbird.exe",
    ] {
        let p = PathBuf::from(candidate);
        if is_valid_client(&p) {
            return Some(("Mozilla Thunderbird".to_string(), p));
        }
    }

    // 2. Client email predefinito registrato su Windows (Outlook, Betterbird, eM Client, ecc.)
    for (root, base_key) in [
        (HKEY_CURRENT_USER, "Software\\Clients\\Mail"),
        (HKEY_LOCAL_MACHINE, "SOFTWARE\\Clients\\Mail"),
    ] {
        if let Some(client_name) = read_reg_sz(root, base_key, None) {
            let cmd_key = format!("{}\\{}\\shell\\open\\command", base_key, client_name);
            for check_root in [root, HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
                if let Some(cmd) = read_reg_sz(check_root, &cmd_key, None) {
                    if let Some(exe) = extract_exe_from_command(&cmd) {
                        if is_valid_client(&exe) {
                            return Some((client_name, exe));
                        }
                    }
                }
            }
        }
    }

    // 3. Fallback su Outlook / Betterbird nei percorsi App Paths
    for (label, subkey) in [
        (
            "Microsoft Outlook",
            "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\App Paths\\OUTLOOK.EXE",
        ),
        (
            "Betterbird",
            "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\App Paths\\betterbird.exe",
        ),
    ] {
        if let Some(cmd) = read_reg_sz(HKEY_LOCAL_MACHINE, subkey, None) {
            if let Some(exe) = extract_exe_from_command(&cmd) {
                if is_valid_client(&exe) {
                    return Some((label.to_string(), exe));
                }
            }
        }
    }

    None
}

#[cfg(target_os = "windows")]
fn read_reg_sz(
    root: windows_sys::Win32::System::Registry::HKEY,
    subkey: &str,
    value_name: Option<&str>,
) -> Option<String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, KEY_READ, REG_EXPAND_SZ, REG_SZ,
    };

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    let subkey_w = to_wide(subkey);
    let mut hkey: HKEY = ptr::null_mut();
    let status = unsafe { RegOpenKeyExW(root, subkey_w.as_ptr(), 0, KEY_READ, &mut hkey) };
    if status != 0 {
        return None;
    }

    let val_w = value_name.map(to_wide);
    let val_ptr = val_w.as_ref().map(|v| v.as_ptr()).unwrap_or(ptr::null());

    let mut reg_type: u32 = 0;
    let mut byte_len: u32 = 0;
    let q1 = unsafe {
        RegQueryValueExW(
            hkey,
            val_ptr,
            ptr::null(),
            &mut reg_type,
            ptr::null_mut(),
            &mut byte_len,
        )
    };

    let result = if q1 == 0 && (reg_type == REG_SZ || reg_type == REG_EXPAND_SZ) && byte_len >= 2 {
        let mut buf = vec![0u16; (byte_len as usize + 1) / 2];
        let q2 = unsafe {
            RegQueryValueExW(
                hkey,
                val_ptr,
                ptr::null(),
                &mut reg_type,
                buf.as_mut_ptr() as *mut u8,
                &mut byte_len,
            )
        };
        if q2 == 0 {
            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            let s = String::from_utf16_lossy(&buf[..end]).trim().to_string();
            if s.is_empty() { None } else { Some(s) }
        } else {
            None
        }
    } else {
        None
    };

    unsafe {
        RegCloseKey(hkey);
    }
    result
}

#[cfg(target_os = "windows")]
fn copy_text_to_clipboard(text: &str) -> Result<(), String> {
    use std::ptr;
    use windows_sys::Win32::Foundation::GlobalFree;
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE,
    };
    use windows_sys::Win32::System::Ole::CF_UNICODETEXT;

    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = wide.len() * std::mem::size_of::<u16>();

    let mut opened = false;
    for _ in 0..5 {
        if unsafe { OpenClipboard(ptr::null_mut()) } != 0 {
            opened = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    if !opened {
        return Err("Appunti momentaneamente occupati da un altro programma.".into());
    }

    let result = unsafe {
        if EmptyClipboard() == 0 {
            Err("EmptyClipboard fallito.".into())
        } else {
            let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
            if hmem.is_null() {
                Err("GlobalAlloc fallito.".into())
            } else {
                let ptr_mem = GlobalLock(hmem) as *mut u16;
                if ptr_mem.is_null() {
                    GlobalFree(hmem);
                    Err("GlobalLock fallito.".into())
                } else {
                    ptr::copy_nonoverlapping(wide.as_ptr(), ptr_mem, wide.len());
                    GlobalUnlock(hmem);
                    if SetClipboardData(CF_UNICODETEXT as u32, hmem).is_null() {
                        GlobalFree(hmem);
                        Err("SetClipboardData fallito.".into())
                    } else {
                        Ok(())
                    }
                }
            }
        }
    };

    unsafe {
        CloseClipboard();
    }
    result
}

#[cfg(not(target_os = "windows"))]
fn copy_text_to_clipboard(_text: &str) -> Result<(), String> {
    Err("Copia negli appunti supportata solo su Windows.".into())
}

#[cfg(test)]
mod main_tests {
    use super::*;

    #[test]
    fn test_extract_exe_from_command() {
        assert_eq!(
            extract_exe_from_command(
                "\"C:\\Program Files\\Mozilla Thunderbird\\thunderbird.exe\" -osint -compose \"%1\""
            ),
            Some(PathBuf::from(
                "C:\\Program Files\\Mozilla Thunderbird\\thunderbird.exe"
            ))
        );
        assert_eq!(
            extract_exe_from_command("C:\\Tools\\mail.exe /open %1"),
            Some(PathBuf::from("C:\\Tools\\mail.exe"))
        );
    }
}
