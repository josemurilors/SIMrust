//! Configuração em %APPDATA% e senha no Gerenciador de Credenciais.

use crate::layout::Mode;
use std::io;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::Security::Credentials::*;

pub struct Config {
    pub host: String,
    pub port: u16,
    pub user: String,
}

pub fn config_path() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_default();
    base.join("simrust").join("config.txt")
}

pub fn load_config(path: &Path) -> Option<Config> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut lines = text.lines();
    Some(Config {
        host: lines.next()?.to_string(),
        port: lines.next()?.parse().ok()?,
        user: lines.next()?.to_string(),
    })
}

pub fn save_config(path: &Path, c: &Config) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, format!("{}\n{}\n{}\n", c.host, c.port, c.user))
}

// shortcut: a escolha vale pelo número do canal, não por NVR; separar se houver mais de um aparelho
pub fn modes_path() -> PathBuf {
    config_path().with_file_name("streams.txt")
}

/// Uma letra por canal: a = automático, p = principal, e = extra.
pub fn load_modes(path: &Path) -> Vec<Mode> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    text.trim()
        .chars()
        .map(|c| match c {
            'p' => Mode::Main,
            'e' => Mode::Sub,
            _ => Mode::Auto,
        })
        .collect()
}

pub fn save_modes(path: &Path, modes: &[Mode]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text: String = modes
        .iter()
        .map(|m| match m {
            Mode::Auto => 'a',
            Mode::Main => 'p',
            Mode::Sub => 'e',
        })
        .collect();
    std::fs::write(path, text)
}

pub fn target(c: &Config) -> String {
    format!("simrust:{}@{}:{}", c.user, c.host, c.port)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub fn save_password(target: &str, password: &str) -> Result<(), u32> {
    let mut name = wide(target);
    let mut blob = password.as_bytes().to_vec();
    // SAFETY: CREDENTIALW é uma estrutura C; campos zerados significam "ausente".
    let mut cred: CREDENTIALW = unsafe { std::mem::zeroed() };
    cred.Type = CRED_TYPE_GENERIC;
    cred.TargetName = name.as_mut_ptr();
    cred.CredentialBlobSize = blob.len() as u32;
    cred.CredentialBlob = blob.as_mut_ptr();
    cred.Persist = CRED_PERSIST_LOCAL_MACHINE;
    if unsafe { CredWriteW(&cred, 0) } == 0 {
        return Err(unsafe { GetLastError() });
    }
    Ok(())
}

pub fn load_password(target: &str) -> Option<String> {
    let name = wide(target);
    let mut cred: *mut CREDENTIALW = null_mut();
    if unsafe { CredReadW(name.as_ptr(), CRED_TYPE_GENERIC, 0, &mut cred) } == 0 {
        return None;
    }
    // SAFETY: em caso de sucesso o Windows entrega uma estrutura válida até CredFree.
    let password = unsafe {
        let c = &*cred;
        let bytes = if c.CredentialBlobSize == 0 {
            &[][..]
        } else {
            std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize)
        };
        let password = String::from_utf8(bytes.to_vec()).ok();
        CredFree(cred as *const _);
        password
    };
    password
}

#[cfg(test)]
fn delete_password(target: &str) {
    let name = wide(target);
    unsafe { CredDeleteW(name.as_ptr(), CRED_TYPE_GENERIC, 0) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_file_has_no_password() {
        let p = std::env::temp_dir().join("simrust-test-config.txt");
        let c = Config { host: "nvr.local".into(), port: 37777, user: "ver".into() };
        save_config(&p, &c).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "nvr.local\n37777\nver\n");
        assert_eq!(load_config(&p).unwrap().port, 37777);
        std::fs::remove_file(&p).unwrap();
        assert!(load_config(&p).is_none());
    }

    #[test]
    fn stream_choices_are_saved_per_channel() {
        let p = std::env::temp_dir().join("simrust-test-streams.txt");
        let modes = [Mode::Auto, Mode::Main, Mode::Sub];
        save_modes(&p, &modes).unwrap();
        assert!(load_modes(&p) == modes);
        // letra desconhecida vira automático
        std::fs::write(&p, "xp\n").unwrap();
        assert!(load_modes(&p) == [Mode::Auto, Mode::Main]);
        std::fs::remove_file(&p).unwrap();
        assert!(load_modes(&p).is_empty());
    }

    #[test]
    fn password_round_trip_in_credential_manager() {
        let t = "simrust:teste-automatico";
        save_password(t, "valor-de-teste-ç").unwrap();
        assert_eq!(load_password(t).as_deref(), Some("valor-de-teste-ç"));
        delete_password(t);
        assert_eq!(load_password(t), None);
    }
}
