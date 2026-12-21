use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

pub const GITHUB_REPO_OWNER: &str = "marcocampan";
pub const GITHUB_REPO_NAME: &str = "mc-eml-viewer";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppSettings {
    #[serde(default = "default_true")]
    pub check_updates_on_startup: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            check_updates_on_startup: true,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateCheckResult {
    pub manual: bool,
    pub status: String, // "update_available" | "up_to_date" | "error"
    pub current_version: String,
    pub latest_version: Option<String>,
    pub release_url: Option<String>,
    pub message: String,
}

#[derive(Debug, Deserialize)]
struct GithubRelease {
    tag_name: String,
    html_url: Option<String>,
}

pub fn app_data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("MC-EML-Viewer");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn settings_path() -> PathBuf {
    app_data_dir().join("settings.json")
}

pub fn load_settings_from(path: &Path) -> AppSettings {
    let Ok(content) = fs::read_to_string(path) else {
        return AppSettings::default();
    };
    serde_json::from_str(&content).unwrap_or_default()
}

pub fn save_settings_to(path: &Path, settings: &AppSettings) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Impossibile creare cartella impostazioni: {}", e))?;
    }
    let json = serde_json::to_string_pretty(settings)
        .map_err(|e| format!("Errore serializzazione impostazioni: {}", e))?;
    fs::write(path, json).map_err(|e| format!("Impossibile salvare impostazioni: {}", e))
}

pub fn load_settings() -> AppSettings {
    load_settings_from(&settings_path())
}

pub fn save_settings(settings: &AppSettings) -> Result<(), String> {
    save_settings_to(&settings_path(), settings)
}

pub fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let cleaned = raw.trim().trim_start_matches(['v', 'V']);
    let main_part = cleaned.split(['-', '+']).next()?.trim();
    let mut parts = main_part.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some((major, minor, patch))
}

pub fn is_newer_version(latest: &str, current: &str) -> bool {
    match (parse_semver(latest), parse_semver(current)) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    }
}

pub fn check_for_updates(manual: bool) -> UpdateCheckResult {
    let fallback_url = format!(
        "https://github.com/{}/{}/releases/latest",
        GITHUB_REPO_OWNER, GITHUB_REPO_NAME
    );

    match fetch_latest_github_release() {
        Ok(Some(rel)) => {
            let clean_latest = rel.tag_name.trim().trim_start_matches(['v', 'V']).to_string();
            let url = rel
                .html_url
                .filter(|u| u.starts_with("https://"))
                .unwrap_or(fallback_url);

            if is_newer_version(&rel.tag_name, CURRENT_VERSION) {
                UpdateCheckResult {
                    manual,
                    status: "update_available".into(),
                    current_version: CURRENT_VERSION.into(),
                    latest_version: Some(clean_latest.clone()),
                    release_url: Some(url),
                    message: format!("È disponibile la nuova versione v{}!", clean_latest),
                }
            } else {
                UpdateCheckResult {
                    manual,
                    status: "up_to_date".into(),
                    current_version: CURRENT_VERSION.into(),
                    latest_version: Some(clean_latest),
                    release_url: Some(url),
                    message: format!("Stai già usando l'ultima versione (v{}).", CURRENT_VERSION),
                }
            }
        }
        Ok(None) => UpdateCheckResult {
            manual,
            status: "up_to_date".into(),
            current_version: CURRENT_VERSION.into(),
            latest_version: Some(CURRENT_VERSION.into()),
            release_url: Some(fallback_url),
            message: format!("Nessun aggiornamento trovato (versione attuale v{}).", CURRENT_VERSION),
        },
        Err(err) => UpdateCheckResult {
            manual,
            status: "error".into(),
            current_version: CURRENT_VERSION.into(),
            latest_version: None,
            release_url: Some(fallback_url),
            message: err,
        },
    }
}

#[cfg(target_os = "windows")]
fn fetch_latest_github_release() -> Result<Option<GithubRelease>, String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;
    use windows_sys::Win32::Networking::WinHttp::{
        WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
        WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
        WinHttpSendRequest, WinHttpSetTimeouts, INTERNET_DEFAULT_HTTPS_PORT,
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
        WINHTTP_FLAG_SECURE, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
    };

    struct Handle(*mut core::ffi::c_void);
    impl Drop for Handle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    let ua = wide(&format!("MC-EML-Viewer/{}", CURRENT_VERSION));
    let session_raw = unsafe {
        let h = WinHttpOpen(
            ua.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            ptr::null(),
            ptr::null(),
            0,
        );
        if h.is_null() {
            WinHttpOpen(
                ua.as_ptr(),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                ptr::null(),
                ptr::null(),
                0,
            )
        } else {
            h
        }
    };
    if session_raw.is_null() {
        return Err("Impossibile inizializzare la connessione di rete.".into());
    }
    let session = Handle(session_raw);

    unsafe {
        WinHttpSetTimeouts(session.0, 4000, 4000, 4000, 5000);
    }

    let host = wide("api.github.com");
    let connect_raw = unsafe {
        WinHttpConnect(session.0, host.as_ptr(), INTERNET_DEFAULT_HTTPS_PORT, 0)
    };
    if connect_raw.is_null() {
        return Err("Impossibile connettersi a GitHub.".into());
    }
    let connect = Handle(connect_raw);

    let verb = wide("GET");
    let path = wide(&format!(
        "/repos/{}/{}/releases/latest",
        GITHUB_REPO_OWNER, GITHUB_REPO_NAME
    ));
    let req_raw = unsafe {
        WinHttpOpenRequest(
            connect.0,
            verb.as_ptr(),
            path.as_ptr(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            WINHTTP_FLAG_SECURE,
        )
    };
    if req_raw.is_null() {
        return Err("Impossibile preparare la richiesta verso GitHub.".into());
    }
    let req = Handle(req_raw);

    let headers = wide("Accept: application/vnd.github+json\r\n");
    let sent = unsafe {
        WinHttpSendRequest(
            req.0,
            headers.as_ptr(),
            (headers.len() - 1) as u32,
            ptr::null(),
            0,
            0,
            0,
        )
    };
    if sent == 0 {
        return Err("Impossibile raggiungere GitHub (verifica la connessione Internet).".into());
    }

    let received = unsafe { WinHttpReceiveResponse(req.0, ptr::null_mut()) };
    if received == 0 {
        return Err("Nessuna risposta da GitHub.".into());
    }

    let mut status_code: u32 = 0;
    let mut status_size: u32 = std::mem::size_of::<u32>() as u32;
    let q_ok = unsafe {
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            ptr::null(),
            (&mut status_code as *mut u32).cast(),
            &mut status_size,
            ptr::null_mut(),
        )
    };
    if q_ok == 0 {
        return Err("Impossibile leggere lo stato della risposta GitHub.".into());
    }

    if status_code == 404 {
        return Ok(None);
    }
    if status_code != 200 {
        return Err(format!("GitHub ha risposto con codice HTTP {}.", status_code));
    }

    const MAX_BODY: usize = 128 * 1024;
    let mut body = Vec::new();
    loop {
        let mut avail: u32 = 0;
        if unsafe { WinHttpQueryDataAvailable(req.0, &mut avail) } == 0 {
            break;
        }
        if avail == 0 {
            break;
        }
        let to_read = (avail as usize).min(MAX_BODY.saturating_sub(body.len()));
        if to_read == 0 {
            break;
        }
        let mut chunk = vec![0u8; to_read];
        let mut read_bytes: u32 = 0;
        if unsafe {
            WinHttpReadData(
                req.0,
                chunk.as_mut_ptr().cast(),
                to_read as u32,
                &mut read_bytes,
            )
        } == 0
            || read_bytes == 0
        {
            break;
        }
        body.extend_from_slice(&chunk[..read_bytes as usize]);
    }

    let release: GithubRelease = serde_json::from_slice(&body)
        .map_err(|_| "Risposta non valida dall'API di GitHub.".to_string())?;
    Ok(Some(release))
}

#[cfg(not(target_os = "windows"))]
fn fetch_latest_github_release() -> Result<Option<GithubRelease>, String> {
    Err("Controllo aggiornamenti supportato solo su Windows.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_semver_comparison() {
        assert!(is_newer_version("v0.2.0", "0.1.0"));
        assert!(is_newer_version("0.1.10", "0.1.2"));
        assert!(is_newer_version("v1.0.0", "0.9.9"));
        assert!(!is_newer_version("v0.1.0", "0.1.0"));
        assert!(!is_newer_version("v0.0.9", "0.1.0"));
    }

    #[test]
    fn test_settings_roundtrip() {
        let path = std::env::temp_dir().join(format!(
            "mc_eml_viewer_settings_test_{}.json",
            std::process::id()
        ));
        let _ = fs::remove_file(&path);

        assert_eq!(load_settings_from(&path), AppSettings::default());

        let custom = AppSettings {
            check_updates_on_startup: false,
        };
        save_settings_to(&path, &custom).expect("save settings");
        assert_eq!(load_settings_from(&path), custom);

        let _ = fs::remove_file(&path);
    }
}
