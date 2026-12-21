use core::ffi::c_void;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, E_FAIL, E_POINTER, HMODULE, S_OK};
use windows::Win32::System::Com::CoTaskMemAlloc;
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_WITH_ALTERED_SEARCH_PATH,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE,
    KEY_READ, REG_SZ, REG_VALUE_TYPE,
};
use windows_core::{s, HRESULT, PCWSTR, PWSTR};

const WEBVIEW2_CLIENT_GUID: &str = "{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}";

type CreateWebViewEnvironmentWithOptionsInternalFn = unsafe extern "system" fn(
    check_edge_install: bool,
    runtime_type: u32,
    user_data_folder: PCWSTR,
    environment_options: *mut c_void,
    environment_created_handler: *mut c_void,
) -> HRESULT;

static EVERGREEN_DLL: OnceLock<Result<usize, i32>> = OnceLock::new();

fn arch_subdir() -> &'static str {
    #[cfg(target_arch = "x86_64")]
    {
        "x64"
    }
    #[cfg(target_arch = "x86")]
    {
        "x86"
    }
    #[cfg(target_arch = "aarch64")]
    {
        "arm64"
    }
}

fn to_wide_null(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(core::iter::once(0)).collect()
}

unsafe fn pcwstr_to_string(ptr: PCWSTR) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    let mut len = 0usize;
    while *ptr.0.add(len) != 0 {
        len += 1;
    }
    if len == 0 {
        return None;
    }
    let slice = core::slice::from_raw_parts(ptr.0, len);
    Some(String::from_utf16_lossy(slice))
}

fn read_reg_sz(root: HKEY, subkey: &str, value_name: &str) -> Option<String> {
    let subkey_w = to_wide_null(OsStr::new(subkey));
    let value_w = to_wide_null(OsStr::new(value_name));
    let mut hkey = HKEY::default();

    unsafe {
        if RegOpenKeyExW(root, PCWSTR(subkey_w.as_ptr()), 0, KEY_READ, &mut hkey).is_err() {
            return None;
        }

        let mut val_type = REG_VALUE_TYPE::default();
        let mut byte_len: u32 = 0;
        let query1 = RegQueryValueExW(
            hkey,
            PCWSTR(value_w.as_ptr()),
            None,
            Some(&mut val_type),
            None,
            Some(&mut byte_len),
        );

        let result = if query1.is_ok() && val_type == REG_SZ && byte_len >= 2 {
            let mut buf = vec![0u16; (byte_len as usize + 1) / 2];
            let query2 = RegQueryValueExW(
                hkey,
                PCWSTR(value_w.as_ptr()),
                None,
                Some(&mut val_type),
                Some(buf.as_mut_ptr() as *mut u8),
                Some(&mut byte_len),
            );
            if query2.is_ok() {
                let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                let text = String::from_utf16_lossy(&buf[..end]).trim().to_string();
                if text.is_empty() { None } else { Some(text) }
            } else {
                None
            }
        } else {
            None
        };

        let _ = RegCloseKey(hkey);
        result
    }
}

fn parse_version_tuple(v: &str) -> [u32; 4] {
    let mut out = [0u32; 4];
    for (i, part) in v.split('.').take(4).enumerate() {
        out[i] = part.trim().parse::<u32>().unwrap_or(0);
    }
    out
}

fn embedded_dll_in_version_dir(base: &Path, version: &str) -> Option<PathBuf> {
    let candidate = base
        .join(version)
        .join("EBWebView")
        .join(arch_subdir())
        .join("EmbeddedBrowserWebView.dll");
    if candidate.is_file() {
        return Some(candidate);
    }
    let direct = base
        .join("EBWebView")
        .join(arch_subdir())
        .join("EmbeddedBrowserWebView.dll");
    if direct.is_file() {
        return Some(direct);
    }
    None
}

fn scan_application_dir(app_dir: &Path) -> Option<(String, PathBuf)> {
    let entries = std::fs::read_dir(app_dir).ok()?;
    let mut best: Option<([u32; 4], String, PathBuf)> = None;

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false) {
            continue;
        }
        let dll = path
            .join("EBWebView")
            .join(arch_subdir())
            .join("EmbeddedBrowserWebView.dll");
        if dll.is_file() {
            let ver = parse_version_tuple(&name);
            let is_newer = best.as_ref().map(|b| ver > b.0).unwrap_or(true);
            if is_newer {
                best = Some((ver, name, dll));
            }
        }
    }

    best.map(|(_, name, dll)| (name, dll))
}

fn find_evergreen_runtime() -> Option<(String, PathBuf)> {
    let reg_candidates = [
        (
            HKEY_LOCAL_MACHINE,
            format!("SOFTWARE\\WOW6432Node\\Microsoft\\EdgeUpdate\\Clients\\{WEBVIEW2_CLIENT_GUID}"),
        ),
        (
            HKEY_CURRENT_USER,
            format!("Software\\Microsoft\\EdgeUpdate\\Clients\\{WEBVIEW2_CLIENT_GUID}"),
        ),
        (
            HKEY_LOCAL_MACHINE,
            format!("SOFTWARE\\Microsoft\\EdgeUpdate\\Clients\\{WEBVIEW2_CLIENT_GUID}"),
        ),
    ];

    for (root, subkey) in &reg_candidates {
        if let Some(pv) = read_reg_sz(*root, subkey, "pv") {
            if let Some(eb) = read_reg_sz(*root, subkey, "ebwebview") {
                let p = PathBuf::from(&eb)
                    .join("EBWebView")
                    .join(arch_subdir())
                    .join("EmbeddedBrowserWebView.dll");
                if p.is_file() {
                    return Some((pv, p));
                }
            }
            if let Some(loc) = read_reg_sz(*root, subkey, "location") {
                if let Some(dll) = embedded_dll_in_version_dir(Path::new(&loc), &pv) {
                    return Some((pv, dll));
                }
            }
            for default_root in [
                r"C:\Program Files (x86)\Microsoft\EdgeWebView\Application",
                r"C:\Program Files\Microsoft\EdgeWebView\Application",
            ] {
                if let Some(dll) = embedded_dll_in_version_dir(Path::new(default_root), &pv) {
                    return Some((pv, dll));
                }
            }
        }
    }

    for fallback_dir in [
        r"C:\Program Files (x86)\Microsoft\EdgeWebView\Application",
        r"C:\Program Files\Microsoft\EdgeWebView\Application",
        r"C:\Program Files (x86)\Microsoft\Edge\Application",
        r"C:\Program Files\Microsoft\Edge\Application",
    ] {
        if let Some(found) = scan_application_dir(Path::new(fallback_dir)) {
            return Some(found);
        }
    }

    None
}

unsafe fn load_dll_from_path(dll_path: &Path) -> Result<HMODULE, HRESULT> {
    let wide = to_wide_null(dll_path.as_os_str());
    LoadLibraryExW(PCWSTR(wide.as_ptr()), None, LOAD_WITH_ALTERED_SEARCH_PATH)
        .map_err(|e| e.code())
}

unsafe fn get_evergreen_hmodule() -> Result<HMODULE, HRESULT> {
    let res = EVERGREEN_DLL.get_or_init(|| {
        let Some((_, dll_path)) = find_evergreen_runtime() else {
            return Err(HRESULT::from_win32(ERROR_FILE_NOT_FOUND.0).0);
        };
        match load_dll_from_path(&dll_path) {
            Ok(hmod) => Ok(hmod.0 as usize),
            Err(hr) => Err(hr.0),
        }
    });

    match *res {
        Ok(raw) => Ok(HMODULE(raw as *mut c_void)),
        Err(hr) => Err(HRESULT(hr)),
    }
}

pub unsafe fn compare_browser_versions(
    version1: PCWSTR,
    version2: PCWSTR,
    result: *mut i32,
) -> HRESULT {
    if result.is_null() {
        return E_POINTER;
    }
    let Some(s1) = pcwstr_to_string(version1) else {
        return E_POINTER;
    };
    let Some(s2) = pcwstr_to_string(version2) else {
        return E_POINTER;
    };
    let v1 = parse_version_tuple(&s1);
    let v2 = parse_version_tuple(&s2);
    *result = match v1.cmp(&v2) {
        core::cmp::Ordering::Less => -1,
        core::cmp::Ordering::Equal => 0,
        core::cmp::Ordering::Greater => 1,
    };
    S_OK
}

pub unsafe fn get_available_browser_version_string(
    browser_executable_folder: PCWSTR,
    version_info: *mut PWSTR,
) -> HRESULT {
    if version_info.is_null() {
        return E_POINTER;
    }
    *version_info = PWSTR::null();

    let version_opt = if let Some(custom_dir) = pcwstr_to_string(browser_executable_folder) {
        scan_application_dir(Path::new(&custom_dir))
            .map(|(v, _)| v)
            .or_else(|| Some("0.0.0.0".to_string()))
    } else {
        find_evergreen_runtime().map(|(v, _)| v)
    };

    let Some(ver) = version_opt else {
        return HRESULT::from_win32(ERROR_FILE_NOT_FOUND.0);
    };

    let wide: Vec<u16> = ver.encode_utf16().chain(core::iter::once(0)).collect();
    let byte_size = wide.len() * core::mem::size_of::<u16>();
    let mem = CoTaskMemAlloc(byte_size) as *mut u16;
    if mem.is_null() {
        return E_FAIL;
    }
    core::ptr::copy_nonoverlapping(wide.as_ptr(), mem, wide.len());
    *version_info = PWSTR(mem);
    S_OK
}

pub unsafe fn create_environment_with_options(
    browser_executable_folder: PCWSTR,
    user_data_folder: PCWSTR,
    environment_options: *mut c_void,
    environment_created_handler: *mut c_void,
) -> HRESULT {
    let (hmod, check_edge_install, runtime_type) =
        if let Some(custom_dir) = pcwstr_to_string(browser_executable_folder) {
            let base = PathBuf::from(custom_dir);
            let direct = base.join("EmbeddedBrowserWebView.dll");
            let dll_path = if direct.is_file() {
                direct
            } else {
                base.join("EBWebView")
                    .join(arch_subdir())
                    .join("EmbeddedBrowserWebView.dll")
            };
            match load_dll_from_path(&dll_path) {
                Ok(h) => (h, false, 1u32),
                Err(hr) => return hr,
            }
        } else {
            match get_evergreen_hmodule() {
                Ok(h) => (h, true, 0u32),
                Err(hr) => return hr,
            }
        };

    let Some(proc) = GetProcAddress(hmod, s!("CreateWebViewEnvironmentWithOptionsInternal")) else {
        return E_FAIL;
    };

    let func: CreateWebViewEnvironmentWithOptionsInternalFn = core::mem::transmute(proc);
    func(
        check_edge_install,
        runtime_type,
        user_data_folder,
        environment_options,
        environment_created_handler,
    )
}

pub unsafe fn create_environment(environment_created_handler: *mut c_void) -> HRESULT {
    create_environment_with_options(
        PCWSTR::null(),
        PCWSTR::null(),
        core::ptr::null_mut(),
        environment_created_handler,
    )
}
