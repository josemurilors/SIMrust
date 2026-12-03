//! Validação, login e nomes dos canais.

use crate::sdk::{Api, LoginIn, LoginOut};
use std::mem::{size_of, zeroed};
use std::sync::Arc;

const NAME_LEN: usize = 32;
const MAX_FIELD: usize = 63; // os campos do SDK têm 64 bytes com o terminador

/// Sem `Debug` de propósito: a senha não pode ir parar num log.
pub struct Credentials {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
}

pub struct Session {
    pub id: isize,
    pub channels: Vec<String>,
    api: Arc<Api>,
}

impl Drop for Session {
    fn drop(&mut self) {
        unsafe { (self.api.CLIENT_Logout)(self.id) };
    }
}

pub fn validate(c: &Credentials) -> Result<(), String> {
    for (nome, valor) in [("Endereço", &c.host), ("Usuário", &c.user), ("Senha", &c.password)] {
        if valor.is_empty() {
            return Err(format!("{nome}: preencha o campo"));
        }
        if valor.len() > MAX_FIELD {
            return Err(format!("{nome}: no máximo {MAX_FIELD} bytes"));
        }
        if valor.contains(['\0', '\r', '\n']) {
            return Err(format!("{nome}: contém caractere inválido"));
        }
    }
    if c.port == 0 {
        return Err("Porta: use um número de 1 a 65535".into());
    }
    Ok(())
}

fn field(value: &str) -> [u8; 64] {
    let mut out = [0u8; 64];
    out[..value.len()].copy_from_slice(value.as_bytes()); // tamanho garantido por validate
    out
}

pub struct LoginError {
    /// Código do SDK (0 = campo recusado aqui mesmo).
    pub code: i32,
    pub message: String,
}

/// O SDK pode escrever 16 nomes mesmo em aparelho com menos canais.
fn name_buffer_len(total: usize) -> usize {
    total.max(16) * NAME_LEN
}

/// Uma única tentativa: repetir senha errada bloqueia a conta no NVR.
pub fn login(api: Arc<Api>, c: &Credentials) -> Result<Session, LoginError> {
    validate(c).map_err(|message| LoginError { code: 0, message })?;
    // SAFETY: estruturas só com números, vetores e um ponteiro; zero é válido.
    let mut input: LoginIn = unsafe { zeroed() };
    let mut output: LoginOut = unsafe { zeroed() };
    input.size = size_of::<LoginIn>() as u32;
    output.size = size_of::<LoginOut>() as u32;
    input.ip = field(&c.host);
    input.port = c.port.into();
    input.user = field(&c.user);
    input.password = field(&c.password);

    let id = unsafe { (api.CLIENT_LoginWithHighLevelSecurity)(&input, &mut output) };
    // volatile para o compilador não descartar a limpeza
    unsafe { std::ptr::write_volatile(&mut input.password, [0u8; 64]) };

    if id == 0 {
        let code = unsafe { (api.CLIENT_GetLastError)() };
        let d = &output.device;
        let message = login_error_message(output.error, d.left_log_times, d.lock_left_time, code);
        return Err(LoginError { code: output.error, message });
    }

    let total = output.device.chan_num.clamp(0, 256) as usize;
    let mut buf = vec![0u8; name_buffer_len(total)];
    let mut count = 0i32;
    let ok = total > 0
        && unsafe { (api.CLIENT_QueryChannelName)(id, buf.as_mut_ptr(), buf.len() as i32, &mut count, 3000) } != 0;
    let reported = if ok { count.max(0) as usize } else { 0 };
    let names = with_titles(channel_names(&buf, reported, total), query_titles(&api, id, total));
    Ok(Session { id, channels: names, api })
}

/// Os nomes como o SIM Next os lê primeiro: a configuração ChannelTitle de todos os canais.
fn query_titles(api: &Api, login: isize, total: usize) -> Vec<String> {
    let mut buf = vec![0u8; total.max(16) * 1024];
    let mut error = 0i32;
    let command = c"ChannelTitle".as_ptr().cast();
    let size = buf.len() as u32;
    let ok = unsafe { (api.CLIENT_GetNewDevConfig)(login, command, -1, buf.as_mut_ptr(), size, &mut error, 5000) };
    if ok == 0 {
        return Vec::new();
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    let json = &buf[..end];
    match std::str::from_utf8(json) {
        Ok(text) => channel_titles(text),
        // se não é UTF-8, trata como Latin-1
        Err(_) => channel_titles(&json.iter().map(|&b| b as char).collect::<String>()),
    }
}

fn with_titles(mut names: Vec<String>, titles: Vec<String>) -> Vec<String> {
    for (name, title) in names.iter_mut().zip(titles) {
        if !title.trim().is_empty() {
            *name = title.trim().to_string();
        }
    }
    names
}

/// Um nível aberto do JSON: a chave atual do objeto ou a posição na lista.
enum Level {
    Object(String),
    Array(usize),
}

/// Os textos em `params.table[i].Name`. Só isso é lido, então não há dependência de JSON;
/// resposta malformada devolve o que deu para ler.
fn channel_titles(json: &str) -> Vec<String> {
    let mut levels: Vec<Level> = Vec::new();
    let mut titles: Vec<String> = Vec::new();
    let mut chars = json.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' => levels.push(Level::Object(String::new())),
            '[' => levels.push(Level::Array(0)),
            '}' | ']' => {
                levels.pop();
            }
            ',' => {
                if let Some(Level::Array(i)) = levels.last_mut() {
                    *i += 1;
                }
            }
            '"' => {
                let text = json_string(&mut chars);
                while chars.next_if(|c| c.is_whitespace()).is_some() {}
                // texto seguido de ':' é uma chave
                if chars.next_if_eq(&':').is_some() {
                    if let Some(Level::Object(key)) = levels.last_mut() {
                        *key = text;
                    }
                } else if let [Level::Object(a), Level::Object(b), Level::Array(i), Level::Object(c)] = &levels[..]
                    && a == "params"
                    && b == "table"
                    && c == "Name"
                    && *i < 256
                {
                    if titles.len() <= *i {
                        titles.resize(*i + 1, String::new());
                    }
                    titles[*i] = text;
                }
            }
            _ => {}
        }
    }
    titles
}

/// O resto de um texto JSON, depois das aspas de abertura.
fn json_string(chars: &mut impl Iterator<Item = char>) -> String {
    let mut text = String::new();
    while let Some(c) = chars.next() {
        match c {
            '"' => break,
            '\\' => match chars.next() {
                Some('u') => {
                    let hex: String = chars.by_ref().take(4).collect();
                    // shortcut: pares substitutos (emoji) viram U+FFFD; tratar se algum nome usar
                    let code = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32);
                    text.push(code.unwrap_or(char::REPLACEMENT_CHARACTER));
                }
                Some('n' | 'r' | 't' | 'b' | 'f') => text.push(' '),
                Some(other) => text.push(other),
                None => break,
            },
            c => text.push(c),
        }
    }
    text
}

fn decode_name(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_string(),
        // UTF-8 cortado no meio do último caractere: só acontece com o campo cheio
        Err(e) if e.error_len().is_none() && bytes.len() >= NAME_LEN - 1 => {
            String::from_utf8_lossy(&bytes[..e.valid_up_to()]).into_owned()
        }
        // se não é UTF-8, trata como Latin-1
        Err(_) => bytes.iter().map(|&b| b as char).collect(),
    }
}

pub fn channel_names(buf: &[u8], reported: usize, total: usize) -> Vec<String> {
    (0..total)
        .map(|i| {
            let name = (i < reported)
                .then(|| buf.get(i * NAME_LEN..(i + 1) * NAME_LEN))
                .flatten()
                .map(|block| {
                    let end = block.iter().position(|&b| b == 0).unwrap_or(block.len());
                    decode_name(&block[..end]).trim().to_string()
                })
                .unwrap_or_default();
            if name.is_empty() { format!("Canal {}", i + 1) } else { name }
        })
        .collect()
}

pub fn login_error_message(error: i32, left: u8, lock_seconds: i32, sdk_code: u32) -> String {
    let what = match error {
        1 => "Senha incorreta",
        2 => "Usuário não existe",
        3 => "Tempo esgotado ao conectar",
        5 => "Conta bloqueada",
        9 => "Não foi possível conectar: confira o endereço, a porta e a rede",
        _ => "Falha no login",
    };
    let mut message = what.to_string();
    if left > 0 {
        message += &format!(" — {left} tentativa(s) restante(s)");
    }
    if lock_seconds > 0 {
        message += &format!(" — bloqueada por {lock_seconds} s");
    }
    message + &format!(" (código {error}, SDK 0x{sdk_code:08X})")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn creds(host: &str, user: &str, password: &str) -> Credentials {
        Credentials { host: host.into(), port: 37777, user: user.into(), password: password.into() }
    }

    #[test]
    fn rejects_input_the_sdk_would_truncate() {
        assert!(validate(&creds("10.0.0.2", "u", "p")).is_ok());
        assert!(validate(&creds("", "u", "p")).is_err());
        assert!(validate(&creds("h", "", "p")).is_err());
        assert!(validate(&creds("h", "u", "")).is_err());
        assert!(validate(&creds("h", "u", &"x".repeat(63))).is_ok());
        assert!(validate(&creds("h", "u", &"x".repeat(64))).is_err());
        assert!(validate(&creds(&"h".repeat(64), "u", "p")).is_err());
        assert!(validate(&creds("h", "u\0x", "p")).is_err());
        // quebra de linha estragaria o arquivo de configuração
        assert!(validate(&creds("h\nx", "u", "p")).is_err());
        let mut zero = creds("h", "u", "p");
        zero.port = 0;
        assert!(validate(&zero).is_err());
    }

    #[test]
    fn channel_names_survive_bad_data() {
        let mut buf = vec![0u8; 3 * 32];
        buf[..7].copy_from_slice("Pátio\0".as_bytes());
        buf[64..96].fill(0xFF); // sem terminador e não é UTF-8
        let n = channel_names(&buf, 3, 4);
        assert_eq!(n.len(), 4);
        assert_eq!(n[0], "Pátio");
        assert_eq!(n[1], "Canal 2"); // vazio
        assert!(!n[2].is_empty());
        assert_eq!(n[3], "Canal 4"); // não informado
    }

    #[test]
    fn accented_names_in_latin1_stay_readable() {
        let mut buf = vec![0u8; 3 * 32];
        buf[..6].copy_from_slice(b"Port\xE3o");
        // UTF-8 cortado no meio do último caractere pelo limite de 32 bytes
        buf[32..63].fill(b'a');
        buf[63] = 0xC3;
        // Latin-1 terminando em acento não é um corte
        buf[64..68].copy_from_slice(b"Sof\xE1");
        let n = channel_names(&buf, 3, 3);
        assert_eq!(n[0], "Port\u{e3}o");
        assert_eq!(n[1], "a".repeat(31));
        assert_eq!(n[2], "Sof\u{e1}");
    }

    #[test]
    fn name_buffer_has_room_for_at_least_16_channels() {
        assert_eq!(name_buffer_len(4), 16 * 32);
        assert_eq!(name_buffer_len(32), 32 * 32);
    }

    #[test]
    fn channel_titles_come_from_the_config_json() {
        let json = r#"{ "id" : 1, "params" : { "table" : [
            { "Name" : "Portaria", "SerialNo" : "x" },
            { "Other" : { "Name" : "não é este" }, "Name" : "P\u00e1tio \"A\" \\ {1,2}" },
            { "Name" : null },
            { "Name" : "Doca" } ] }, "result" : true, "Name" : "fora" }"#;
        assert_eq!(channel_titles(json), ["Portaria", "Pátio \"A\" \\ {1,2}", "", "Doca"]);
        // resposta de erro, cortada ou vazia não pode derrubar o programa
        assert!(channel_titles(r#"{"result":false}"#).is_empty());
        assert!(channel_titles(r#"{"params":{"table":[{"Name":"a\u12"#).len() <= 1);
        assert!(channel_titles("").is_empty());
    }

    #[test]
    fn titles_replace_only_the_names_they_have() {
        let names = vec!["Canal 1".to_string(), "Canal 2".to_string(), "Canal 3".to_string()];
        let titles = vec!["Portaria".to_string(), "  ".to_string()];
        assert_eq!(with_titles(names, titles), ["Portaria", "Canal 2", "Canal 3"]);
    }

    #[test]
    fn login_failure_message_shows_remaining_attempts() {
        let m = login_error_message(1, 3, 0, 0x8000_0064);
        assert!(m.contains("Senha incorreta") && m.contains("3 tentativa"), "{m}");
        assert!(m.contains("código 1") && m.contains("0x80000064"), "{m}");
        let locked = login_error_message(5, 0, 90, 0);
        assert!(locked.contains("Conta bloqueada") && locked.contains("90 s"), "{locked}");
        assert!(login_error_message(42, 0, 0, 0).contains("Falha no login"));
        // observado ao conectar numa porta sem ninguém
        assert!(login_error_message(9, 0, 0, 0x8000_006B).contains("Não foi possível conectar"));
    }
}
