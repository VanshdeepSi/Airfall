//! Secure API key storage backed by `%APPDATA%\Airfall\secrets.dpapi` (DPAPI) + Windows Credential Manager.

use std::collections::BTreeMap;
use std::path::PathBuf;

use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Credentials::{
    CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW, CredWriteW,
};
use windows::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, KEY_READ, REG_EXPAND_SZ, REG_SZ, RegCloseKey, RegOpenKeyExW, RegQueryValueExW};
use windows::core::{PCWSTR, PWSTR};

pub const KEY_NAMES: [&str; 5] = [
    "GEMINI_API_KEY",
    "OPENAI_API_KEY",
    "ANTHROPIC_API_KEY",
    "OPENROUTER_API_KEY",
    "DEEPSEEK_API_KEY",
];

fn airfall_target(account: &str) -> Vec<u16> {
    format!("Airfall/{account}")
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect()
}

fn read_cred(t: &[u16]) -> Option<String> {
    let mut cred_ptr: *mut CREDENTIALW = std::ptr::null_mut();
    let ok = unsafe { CredReadW(PCWSTR(t.as_ptr()), CRED_TYPE_GENERIC, None, &mut cred_ptr) };
    if ok.is_ok() && !cred_ptr.is_null() {
        let cred = unsafe { &*cred_ptr };
        let val = if !cred.CredentialBlob.is_null() && cred.CredentialBlobSize > 0 {
            let bytes = unsafe { std::slice::from_raw_parts(cred.CredentialBlob, cred.CredentialBlobSize as usize) };
            String::from_utf8(bytes.to_vec()).ok()
        } else {
            None
        };
        unsafe { CredFree(cred_ptr as _) };
        if val.as_ref().is_some_and(|v| !v.trim().is_empty()) {
            return val;
        }
    }
    None
}

fn dpapi_path() -> PathBuf {
    crate::state::data_dir().join("secrets.dpapi")
}

fn load_dpapi_map() -> BTreeMap<String, String> {
    let Ok(enc) = std::fs::read(dpapi_path()) else {
        return BTreeMap::new();
    };
    if enc.is_empty() {
        return BTreeMap::new();
    }
    let mut in_blob = CRYPT_INTEGER_BLOB {
        cbData: enc.len() as u32,
        pbData: enc.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();
    let ok = unsafe {
        CryptUnprotectData(
            &mut in_blob,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok.is_err() || out_blob.pbData.is_null() || out_blob.cbData == 0 {
        return BTreeMap::new();
    }
    let map = unsafe {
        let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
        let res = serde_json::from_slice::<BTreeMap<String, String>>(slice).unwrap_or_default();
        let _ = LocalFree(Some(HLOCAL(out_blob.pbData as _)));
        res
    };
    map
}

fn save_dpapi_map(map: &BTreeMap<String, String>) -> Result<(), String> {
    let path = dpapi_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create Airfall dir: {e}"))?;
    }
    if map.is_empty() {
        let _ = std::fs::remove_file(path);
        return Ok(());
    }
    let plain = serde_json::to_vec(map).map_err(|e| format!("serialize secrets: {e}"))?;
    let mut in_blob = CRYPT_INTEGER_BLOB {
        cbData: plain.len() as u32,
        pbData: plain.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptProtectData(
            &mut in_blob,
            PCWSTR::null(),
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    }
    .map_err(|e| format!("DPAPI protect: {e}"))?;
    let enc = unsafe {
        let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(out_blob.pbData as _)));
        slice
    };
    let tmp = path.with_extension("dpapi.tmp");
    std::fs::write(&tmp, enc).map_err(|e| format!("write secrets tmp: {e}"))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("commit secrets: {e}"))
}

pub fn read_key(account: &str) -> Option<String> {
    if let Some(v) = load_dpapi_map().get(account).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
        return Some(v);
    }
    if let Some(val) = read_cred(&airfall_target(account)) {
        return Some(val);
    }
    // Fallback to process env, then HKCU\Environment (so keys set via `setx` work immediately)
    if let Some(v) = std::env::var(account).ok().filter(|v| !v.trim().is_empty()) {
        return Some(v);
    }
    read_hkcu_env(account)
}

fn read_hkcu_env(name: &str) -> Option<String> {
    let sub: Vec<u16> = "Environment\0".encode_utf16().collect();
    let val_w: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut hkey = HKEY::default();
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(sub.as_ptr()), Some(0), KEY_READ, &mut hkey) }.is_err() {
        return None;
    }
    let mut typ = 0u32;
    let mut buf = [0u16; 1024];
    let mut bytes = (buf.len() * 2) as u32;
    let res = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            None,
            Some(&mut typ as *mut u32 as _),
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut bytes),
        )
    };
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    if res.is_ok() && (typ == REG_SZ.0 || typ == REG_EXPAND_SZ.0) && bytes >= 2 {
        let chars = (bytes as usize / 2).saturating_sub(1);
        let s = String::from_utf16_lossy(&buf[..chars]).trim().to_string();
        if !s.is_empty() {
            return Some(s);
        }
    }
    None
}

pub fn write_key(account: &str, value: &str) -> Result<(), String> {
    let v = value.trim();
    if v.is_empty() {
        return delete_key(account);
    }
    let mut map = load_dpapi_map();
    map.insert(account.to_string(), v.to_string());
    let dpapi_res = save_dpapi_map(&map);

    let mut target = airfall_target(account);
    let mut user: Vec<u16> = account.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = v.as_bytes();
    let cred = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(target.as_mut_ptr()),
        CredentialBlobSize: bytes.len() as u32,
        CredentialBlob: bytes.as_ptr() as *mut u8,
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        UserName: PWSTR(user.as_mut_ptr()),
        ..Default::default()
    };
    let cred_res = unsafe { CredWriteW(&cred, 0) }.map_err(|e| format!("Credential write {account}: {e}"));
    if dpapi_res.is_ok() {
        Ok(())
    } else {
        cred_res?;
        dpapi_res
    }
}

pub fn delete_key(account: &str) -> Result<(), String> {
    let mut map = load_dpapi_map();
    map.remove(account);
    let _ = save_dpapi_map(&map);
    let t = airfall_target(account);
    let _ = unsafe { CredDeleteW(PCWSTR(t.as_ptr()), CRED_TYPE_GENERIC, None) };
    Ok(())
}

pub fn load_all_keys() -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for name in KEY_NAMES {
        if let Some(v) = read_key(name) {
            map.insert(name.to_string(), v);
        }
    }
    map
}

pub fn key_presence() -> BTreeMap<String, bool> {
    let mut map = BTreeMap::new();
    for name in KEY_NAMES {
        map.insert(name.to_string(), read_key(name).is_some());
    }
    map
}

pub fn detect_account_from_key(value: &str) -> Option<(&'static str, &'static str)> {
    let k = value.trim();
    if k.is_empty() {
        return None;
    }
    if k.starts_with("AIza") {
        Some(("gemini", "GEMINI_API_KEY"))
    } else if k.starts_with("sk-ant-") {
        Some(("anthropic", "ANTHROPIC_API_KEY"))
    } else if k.starts_with("sk-or-") {
        Some(("openrouter", "OPENROUTER_API_KEY"))
    } else if k.starts_with("sk-") {
        Some(("openai", "OPENAI_API_KEY"))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_provider_from_key_prefixes() {
        assert_eq!(detect_account_from_key("AIzaSyDemo123"), Some(("gemini", "GEMINI_API_KEY")));
        assert_eq!(detect_account_from_key("  sk-ant-api03-abc  "), Some(("anthropic", "ANTHROPIC_API_KEY")));
        assert_eq!(detect_account_from_key("sk-or-v1-xyz"), Some(("openrouter", "OPENROUTER_API_KEY")));
        assert_eq!(detect_account_from_key("sk-proj-xyz"), Some(("openai", "OPENAI_API_KEY")));
        assert_eq!(detect_account_from_key(""), None);
    }

    #[test]
    fn isolated_dpapi_map_preserves_keys_across_providers() {
        let mut map = BTreeMap::new();
        map.insert("GEMINI_API_KEY".into(), "AIza-test".into());
        map.insert("OPENAI_API_KEY".into(), "sk-test".into());
        map.insert("ANTHROPIC_API_KEY".into(), "sk-ant-test".into());
        map.insert("OPENROUTER_API_KEY".into(), "sk-or-test".into());

        let json = serde_json::to_vec(&map).unwrap();
        let mut in_blob = CRYPT_INTEGER_BLOB {
            cbData: json.len() as u32,
            pbData: json.as_ptr() as *mut u8,
        };
        let mut enc_blob = CRYPT_INTEGER_BLOB::default();
        let ok = unsafe { CryptProtectData(&mut in_blob, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut enc_blob) };
        if ok.is_ok() {
            let enc_bytes = unsafe { std::slice::from_raw_parts(enc_blob.pbData, enc_blob.cbData as usize) }.to_vec();
            unsafe {
                let _ = LocalFree(Some(HLOCAL(enc_blob.pbData as _)));
            }
            let mut dec_in = CRYPT_INTEGER_BLOB {
                cbData: enc_bytes.len() as u32,
                pbData: enc_bytes.as_ptr() as *mut u8,
            };
            let mut dec_out = CRYPT_INTEGER_BLOB::default();
            unsafe { CryptUnprotectData(&mut dec_in, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut dec_out) }.unwrap();
            let plain = unsafe { std::slice::from_raw_parts(dec_out.pbData, dec_out.cbData as usize) };
            let decoded: BTreeMap<String, String> = serde_json::from_slice(plain).unwrap();
            unsafe {
                let _ = LocalFree(Some(HLOCAL(dec_out.pbData as _)));
            }
            assert_eq!(decoded, map);
        }
    }
}
