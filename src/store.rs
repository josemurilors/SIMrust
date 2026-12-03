//! Configuração em %APPDATA% e senha no Gerenciador de Credenciais.

use crate::layout::Mode;
use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::Security::Credentials::*;

pub struct Config {
    pub host: String,
    pub rtsp_port: u16,
    pub web_port: u16,
    pub user: String,
}

pub fn config_path() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_default();
    // outro nome que o da 0.2.0 (config.txt): ela leria o formato novo errado
    base.join("simrust").join("conexao.txt")
}

pub fn load_config(path: &Path) -> Option<Config> {
    // sem arquivo próprio ainda: aproveita o da 0.2.0, que só é lido
    let text = std::fs::read_to_string(path).or_else(|_| std::fs::read_to_string(path.with_file_name("config.txt"))).ok()?;
    let lines: Vec<&str> = text.lines().collect();
    let (host, rtsp_port, web_port, user) = match lines[..] {
        // formato da 0.2.0: a porta era a do SDK, que não é mais usada
        [host, _sdk_port, user] => (host, 554, 80, user),
        [host, rtsp, web, user] => (host, rtsp.parse().ok()?, web.parse().ok()?, user),
        _ => return None,
    };
    Some(Config { host: host.to_string(), rtsp_port, web_port, user: user.to_string() })
}

pub fn save_config(path: &Path, c: &Config) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, format!("{}\n{}\n{}\n{}\n", c.host, c.rtsp_port, c.web_port, c.user))
}

// shortcut: a escolha vale pelo número do canal, não por NVR; separar se houver mais de um aparelho
pub fn modes_path() -> PathBuf {
    config_path().with_file_name("streams.txt")
}

pub fn disabled_path() -> PathBuf {
    config_path().with_file_name("desligadas.txt")
}

/// Câmeras desabilitadas no menu lateral (números começando em 0, separados por espaço).
pub fn load_disabled(path: &Path) -> BTreeSet<usize> {
    std::fs::read_to_string(path).unwrap_or_default().split_whitespace().filter_map(|n| n.parse().ok()).collect()
}

pub fn save_disabled(path: &Path, off: &BTreeSet<usize>) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text: Vec<String> = off.iter().map(usize::to_string).collect();
    std::fs::write(path, text.join(" "))
}

pub fn pause_path() -> PathBuf {
    config_path().with_file_name("pausa.txt")
}

/// Pausar o vídeo fora de foco: ligado, a não ser que o usuário tenha desligado.
pub fn load_pause(path: &Path) -> bool {
    std::fs::read_to_string(path).map_or(true, |text| text.trim() != "nao")
}

pub fn save_pause(path: &Path, on: bool) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, if on { "sim" } else { "nao" })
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
    format!("simrust:{}@{}:{}", c.user, c.host, c.rtsp_port)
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
        let c = Config { host: "nvr.local".into(), rtsp_port: 8554, web_port: 8080, user: "ver".into() };
        save_config(&p, &c).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "nvr.local\n8554\n8080\nver\n");
        let read = load_config(&p).unwrap();
        assert_eq!((read.rtsp_port, read.web_port), (8554, 8080));
        std::fs::remove_file(&p).unwrap();
        assert!(load_config(&p).is_none());
    }

    #[test]
    fn an_old_config_keeps_host_and_user_and_gets_the_new_ports() {
        let p = std::env::temp_dir().join("simrust-test-old-config.txt");
        std::fs::write(&p, "10.0.0.2\n37777\nadmin\n").unwrap();
        let c = load_config(&p).unwrap();
        assert_eq!((c.host.as_str(), c.rtsp_port, c.web_port, c.user.as_str()), ("10.0.0.2", 554, 80, "admin"));
        save_config(&p, &c).unwrap();
        let again = load_config(&p).unwrap();
        assert_eq!((again.host, again.rtsp_port, again.web_port, again.user), (c.host, c.rtsp_port, c.web_port, c.user));
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn the_config_of_0_2_0_is_read_but_never_overwritten() {
        assert_ne!(config_path().file_name().unwrap(), "config.txt");
        let dir = std::env::temp_dir().join("simrust-test-0.2.0");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("config.txt"), "10.0.0.2
37777
admin
").unwrap();
        let new = dir.join("conexao.txt");
        let c = load_config(&new).expect("a configuração antiga é aproveitada");
        assert_eq!((c.host.as_str(), c.rtsp_port, c.web_port, c.user.as_str()), ("10.0.0.2", 554, 80, "admin"));
        save_config(&new, &c).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("config.txt")).unwrap(), "10.0.0.2
37777
admin
");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn disabled_cameras_are_remembered() {
        let p = std::env::temp_dir().join("simrust-test-desligadas.txt");
        let off = BTreeSet::from([0, 21, 31]);
        save_disabled(&p, &off).unwrap();
        assert_eq!(load_disabled(&p), off);
        std::fs::write(&p, "3 x 5").unwrap();
        assert_eq!(load_disabled(&p), BTreeSet::from([3, 5]));
        std::fs::remove_file(&p).unwrap();
        assert!(load_disabled(&p).is_empty());
    }

    #[test]
    fn pausing_is_on_unless_turned_off() {
        let p = std::env::temp_dir().join("simrust-test-pausa.txt");
        let _ = std::fs::remove_file(&p);
        assert!(load_pause(&p));
        save_pause(&p, false).unwrap();
        assert!(!load_pause(&p));
        save_pause(&p, true).unwrap();
        assert!(load_pause(&p));
        std::fs::remove_file(&p).unwrap();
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
