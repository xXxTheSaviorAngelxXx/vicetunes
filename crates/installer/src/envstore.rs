//! Per-user environment variables (`HKEY_CURRENT_USER\Environment`): the one way a normal player
//! can give the game the phone feature's switches without a terminal. Behind a trait so the
//! install logic is tested without touching the registry.

use std::collections::BTreeMap;

pub trait EnvStore {
    fn get(&self, name: &str) -> Result<Option<String>, String>;
    fn set(&mut self, name: &str, value: &str) -> Result<(), String>;
    fn remove(&mut self, name: &str) -> Result<(), String>;
    /// Tell running programs the variables changed (new programs started from the desktop then
    /// see them). Nothing to do for stores that are not the real environment.
    fn announce_change(&mut self) {}
}

/// Variables held in memory (tests, and `--no-env`).
#[derive(Default)]
pub struct MemoryEnv(pub BTreeMap<String, String>);

impl EnvStore for MemoryEnv {
    fn get(&self, name: &str) -> Result<Option<String>, String> {
        Ok(self.0.get(name).cloned())
    }
    fn set(&mut self, name: &str, value: &str) -> Result<(), String> {
        self.0.insert(name.to_string(), value.to_string());
        Ok(())
    }
    fn remove(&mut self, name: &str) -> Result<(), String> {
        self.0.remove(name);
        Ok(())
    }
}

/// A registry key below `HKEY_CURRENT_USER`. The default is `Environment`, the player's own
/// environment variables; tests use a scratch key.
#[cfg(windows)]
pub struct RegistryEnv {
    subkey: String,
}

#[cfg(windows)]
impl RegistryEnv {
    pub const USER_ENVIRONMENT: &'static str = "Environment";

    pub fn user_environment() -> RegistryEnv {
        RegistryEnv {
            subkey: Self::USER_ENVIRONMENT.to_string(),
        }
    }

    /// Another key below `HKEY_CURRENT_USER` (tests).
    pub fn at(subkey: &str) -> RegistryEnv {
        RegistryEnv {
            subkey: subkey.to_string(),
        }
    }

    pub fn subkey(&self) -> &str {
        &self.subkey
    }

    /// Removes the whole key (scratch keys in tests).
    pub fn delete_key(&self) {
        use windows::core::HSTRING;
        use windows::Win32::System::Registry::{RegDeleteTreeW, HKEY_CURRENT_USER};
        // SAFETY: plain call with a valid key name.
        unsafe {
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(self.subkey.as_str()));
        }
    }
}

#[cfg(windows)]
impl EnvStore for RegistryEnv {
    fn get(&self, name: &str) -> Result<Option<String>, String> {
        use windows::core::HSTRING;
        use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
        use windows::Win32::System::Registry::{
            RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
            REG_EXPAND_SZ, REG_SZ, REG_VALUE_TYPE,
        };
        // SAFETY: plain registry calls; the key is closed; the buffer is sized by the first query.
        unsafe {
            let mut key = HKEY::default();
            let r = RegOpenKeyExW(
                HKEY_CURRENT_USER,
                &HSTRING::from(self.subkey.as_str()),
                None,
                KEY_READ,
                &mut key,
            );
            if r == ERROR_FILE_NOT_FOUND {
                return Ok(None);
            }
            if r != ERROR_SUCCESS {
                return Err(format!("cannot open the registry key (error {})", r.0));
            }
            let value = HSTRING::from(name);
            let mut kind = REG_VALUE_TYPE(0);
            let mut size = 0u32;
            let r = RegQueryValueExW(key, &value, None, Some(&mut kind), None, Some(&mut size));
            let result = if r == ERROR_FILE_NOT_FOUND {
                Ok(None)
            } else if r != ERROR_SUCCESS {
                Err(format!("cannot read {name} (error {})", r.0))
            } else if kind != REG_SZ && kind != REG_EXPAND_SZ {
                Ok(Some(String::new()))
            } else {
                let mut buf = vec![0u8; size as usize];
                let r = RegQueryValueExW(
                    key,
                    &value,
                    None,
                    Some(&mut kind),
                    Some(buf.as_mut_ptr()),
                    Some(&mut size),
                );
                if r != ERROR_SUCCESS {
                    Err(format!("cannot read {name} (error {})", r.0))
                } else {
                    let wide: Vec<u16> = buf[..size as usize]
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|c| u16::from_le_bytes(*c))
                        .take_while(|&c| c != 0)
                        .collect();
                    Ok(Some(String::from_utf16_lossy(&wide)))
                }
            };
            let _ = RegCloseKey(key);
            result
        }
    }

    fn set(&mut self, name: &str, value: &str) -> Result<(), String> {
        use windows::core::HSTRING;
        use windows::Win32::Foundation::ERROR_SUCCESS;
        use windows::Win32::System::Registry::{
            RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE,
            REG_OPTION_NON_VOLATILE, REG_SZ,
        };
        // SAFETY: plain registry calls; the key is closed.
        unsafe {
            let mut key = HKEY::default();
            let r = RegCreateKeyExW(
                HKEY_CURRENT_USER,
                &HSTRING::from(self.subkey.as_str()),
                None,
                windows::core::PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut key,
                None,
            );
            if r != ERROR_SUCCESS {
                return Err(format!("cannot open the registry key (error {})", r.0));
            }
            let bytes: Vec<u8> = value
                .encode_utf16()
                .chain(std::iter::once(0))
                .flat_map(u16::to_le_bytes)
                .collect();
            let r = RegSetValueExW(key, &HSTRING::from(name), None, REG_SZ, Some(&bytes));
            let _ = RegCloseKey(key);
            if r != ERROR_SUCCESS {
                return Err(format!("cannot write {name} (error {})", r.0));
            }
            Ok(())
        }
    }

    fn remove(&mut self, name: &str) -> Result<(), String> {
        use windows::core::HSTRING;
        use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
        use windows::Win32::System::Registry::{
            RegCloseKey, RegDeleteValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE,
        };
        // SAFETY: plain registry calls; the key is closed.
        unsafe {
            let mut key = HKEY::default();
            let r = RegOpenKeyExW(
                HKEY_CURRENT_USER,
                &HSTRING::from(self.subkey.as_str()),
                None,
                KEY_SET_VALUE,
                &mut key,
            );
            if r == ERROR_FILE_NOT_FOUND {
                return Ok(());
            }
            if r != ERROR_SUCCESS {
                return Err(format!("cannot open the registry key (error {})", r.0));
            }
            let r = RegDeleteValueW(key, &HSTRING::from(name));
            let _ = RegCloseKey(key);
            if r != ERROR_SUCCESS && r != ERROR_FILE_NOT_FOUND {
                return Err(format!("cannot remove {name} (error {})", r.0));
            }
            Ok(())
        }
    }

    fn announce_change(&mut self) {
        if self.subkey != Self::USER_ENVIRONMENT {
            return;
        }
        use windows::core::HSTRING;
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{
            SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE,
        };
        let area = HSTRING::from("Environment");
        // SAFETY: the standard way to tell Explorer and other programs that the environment
        // changed; `area` outlives the call; a hung window cannot block it for long.
        unsafe {
            SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_SETTINGCHANGE,
                WPARAM(0),
                LPARAM(area.as_ptr() as isize),
                SMTO_ABORTIFHUNG,
                2000,
                None,
            );
        }
    }
}
