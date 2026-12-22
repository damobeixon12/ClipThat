//! Compartir: portapapeles para Discord y subida a un proveedor HTTP configurado por el usuario.
//! El token y las direcciones de los canales (webhooks) viven en el Administrador de credenciales.
use crate::t;
use crate::settings::Uploader;
use std::path::Path;

const KEYRING_SERVICE: &str = "ClipThat";
const KEYRING_USER: &str = "uploader-token";

fn entry() -> Result<keyring::Entry, String> {
    keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER).map_err(|e| e.to_string())
}

pub fn set_token(token: &str) -> Result<(), String> {
    let e = entry()?;
    if token.trim().is_empty() {
        match e.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(err) => Err(err.to_string()),
        }
    } else {
        e.set_password(token.trim()).map_err(|e| t!("No se pudo guardar el token en el Administrador de credenciales: {e}", "Couldn't save the token in Credential Manager: {e}"))
    }
}

pub fn has_token() -> bool {
    entry().and_then(|e| e.get_password().map_err(|e| e.to_string())).is_ok()
}

/// Solo webhooks de Discord de verdad: la dirección recibe el vídeo.
pub fn validate_webhook(url: &str) -> Result<String, String> {
    let url = url.trim().split(['?', '#']).next().unwrap_or("").trim_end_matches('/');
    let rest = ["https://discord.com/api/webhooks/", "https://discordapp.com/api/webhooks/", "https://ptb.discord.com/api/webhooks/", "https://canary.discord.com/api/webhooks/"]
        .iter()
        .find_map(|p| url.strip_prefix(p))
        .unwrap_or("");
    match rest.split('/').collect::<Vec<_>>().as_slice() {
        [id, token] if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) && !token.is_empty() && token.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c)) => Ok(url.to_string()),
        _ => Err(t!("Esa no es la dirección de un webhook de Discord. Cópiala en Discord: Ajustes del canal › Integraciones › Webhooks › Copiar URL.", "That isn't a Discord webhook address. Copy it in Discord: Edit Channel › Integrations › Webhooks › Copy Webhook URL.")),
    }
}

fn webhook_entry(name: &str) -> Result<keyring::Entry, String> {
    keyring::Entry::new(KEYRING_SERVICE, &format!("webhook:{name}")).map_err(|e| e.to_string())
}

/// Comprueba con Discord que el webhook existe y guarda su dirección.
pub async fn add_webhook(name: &str, url: &str) -> Result<(), String> {
    let url = validate_webhook(url)?;
    let r = client()?.get(&url).send().await.map_err(|_| t!("No se pudo conectar con Discord.", "Couldn't connect to Discord."))?;
    if !r.status().is_success() {
        return Err(t!("Discord no reconoce ese webhook ({}). Puede que lo hayan borrado.", "Discord doesn't recognize that webhook ({}). It may have been deleted.", r.status().as_u16()));
    }
    webhook_entry(name)?.set_password(&url).map_err(|e| t!("No se pudo guardar el canal: {e}", "Couldn't save the channel: {e}"))
}

pub fn remove_webhook(name: &str) -> Result<(), String> {
    match webhook_entry(name)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

/// Publica un mensaje en el canal, con el archivo adjunto si se da.
pub async fn send_webhook(name: &str, message: &str, file: Option<&Path>) -> Result<(), String> {
    let url = webhook_entry(name)?.get_password().map_err(|_| t!("No encuentro la dirección del canal «{name}». Vuelve a añadirlo en Ajustes.", "I can't find the address of the \"{name}\" channel. Add it again in Settings."))?;
    let url = validate_webhook(&url)?;
    let payload = serde_json::json!({ "content": message, "allowed_mentions": { "parse": [] } });
    let mut form = reqwest::multipart::Form::new().text("payload_json", payload.to_string());
    if let Some(p) = file {
        form = form.part("files[0]", file_part(p).await?);
    }
    // Sin la dirección en el error: contiene la clave del webhook.
    let r = client()?.post(format!("{url}?wait=true")).multipart(form).send().await.map_err(|e| t!("No se pudo enviar a Discord: {}", "Couldn't send to Discord: {}", e.without_url()))?;
    match r.status().as_u16() {
        200..=299 => Ok(()),
        413 => Err(t!("Discord dice que el archivo es demasiado grande para ese canal.", "Discord says the file is too large for that channel.")),
        404 | 401 => Err(t!("El webhook de «{name}» ya no existe. Vuelve a añadirlo en Ajustes.", "The webhook for \"{name}\" no longer exists. Add it again in Settings.")),
        429 => Err(t!("Discord pide esperar un momento antes de enviar más.", "Discord asks you to wait a moment before sending more.")),
        c => Err(t!("Discord devolvió un error ({c}).", "Discord returned an error ({c}).")),
    }
}

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder().user_agent(concat!("ClipThat/", env!("CARGO_PKG_VERSION"))).build().map_err(|e| e.to_string())
}

async fn file_part(path: &Path) -> Result<reqwest::multipart::Part, String> {
    let file = tokio::fs::File::open(path).await.map_err(|e| t!("No se pudo abrir el clip: {e}", "Couldn't open the clip: {e}"))?;
    let len = file.metadata().await.map_err(|e| e.to_string())?.len();
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let mime = match path.extension().unwrap_or_default().to_string_lossy().to_lowercase().as_str() {
        "webm" => "video/webm",
        "png" => "image/png",
        _ => "video/mp4",
    };
    reqwest::multipart::Part::stream_with_length(reqwest::Body::from(file), len).file_name(name).mime_str(mime).map_err(|e| e.to_string())
}

/// Copia el archivo como si se hubiera copiado en el Explorador (Ctrl+V lo adjunta en Discord).
pub fn copy_file(path: &Path) -> Result<(), String> {
    use clipboard_win::Setter;
    let p = path.to_string_lossy().into_owned();
    let err = |e: clipboard_win::ErrorCode| t!("No se pudo copiar el archivo al portapapeles: {e}", "Couldn't copy the file to the clipboard: {e}");
    let _open = clipboard_win::Clipboard::new_attempts(10).map_err(err)?;
    clipboard_win::raw::empty().map_err(err)?;
    clipboard_win::formats::FileList.write_clipboard(&[p.as_str()]).map_err(err)
}

pub fn copy_text(text: &str) -> Result<(), String> {
    clipboard_win::set_clipboard_string(text).map_err(|e| t!("No se pudo copiar al portapapeles: {e}", "Couldn't copy to the clipboard: {e}"))
}

/// Saca el enlace de la respuesta: texto plano o un campo JSON tipo "data.files.0.url".
pub fn extract_url(body: &str, json_path: &str) -> Result<String, String> {
    let url = if json_path.trim().is_empty() {
        body.trim().to_string()
    } else {
        let mut v: serde_json::Value = serde_json::from_str(body).map_err(|_| t!("La respuesta del proveedor no es JSON.", "The provider's answer isn't JSON."))?;
        for key in json_path.trim().split('.') {
            v = match (key.parse::<usize>(), v) {
                (Ok(i), serde_json::Value::Array(mut a)) if i < a.len() => a.swap_remove(i),
                (_, serde_json::Value::Object(mut o)) => o.remove(key).ok_or_else(|| t!("La respuesta no tiene el campo «{key}».", "The answer doesn't have the \"{key}\" field."))?,
                _ => return Err(t!("La respuesta no tiene el campo «{key}».", "The answer doesn't have the \"{key}\" field.")),
            };
        }
        v.as_str().ok_or_else(|| t!("El campo indicado no contiene texto.", "The given field doesn't contain text."))?.to_string()
    };
    if (url.starts_with("https://") || url.starts_with("http://")) && !url.contains(char::is_whitespace) {
        Ok(url)
    } else {
        let said: String = body.trim().chars().take(160).collect();
        Err(t!("El proveedor respondió, pero no devolvió un enlace. Respuesta: «{said}»", "The provider answered but didn't return a link. Answer: \"{said}\""))
    }
}

/// "a=1&b=2" → [("a","1"), ("b","2")]
fn parse_extra(s: &str) -> Vec<(String, String)> {
    s.split('&')
        .filter_map(|kv| kv.split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .filter(|(k, _)| !k.is_empty())
        .collect()
}

pub fn validate(cfg: &Uploader) -> Result<(), String> {
    let ep = cfg.endpoint.trim();
    let local = ep.starts_with("http://localhost") || ep.starts_with("http://127.0.0.1");
    if !(ep.starts_with("https://") || local) {
        return Err(t!("La dirección de subida debe empezar por https:// (solo se admite http:// para localhost).", "The upload address must start with https:// (http:// is only allowed for localhost)."));
    }
    Ok(())
}

pub async fn upload(cfg: &Uploader, path: &Path) -> Result<String, String> {
    if !cfg.is_configured() {
        return Err(t!("No hay ningún proveedor de subida configurado. Configúralo en Ajustes › Compartir.", "No upload provider is set up. Set one up in Settings › Sharing."));
    }
    validate(cfg)?;
    let part = file_part(path).await?;
    let field = if cfg.file_field.trim().is_empty() { "file".to_string() } else { cfg.file_field.trim().to_string() };
    let mut form = reqwest::multipart::Form::new();
    for (k, v) in parse_extra(&cfg.extra_fields) {
        form = form.text(k, v);
    }
    let form = form.part(field, part);

    let mut req = client()?.post(cfg.endpoint.trim()).multipart(form);
    // Sin cabecera configurada (p. ej. Catbox, anónimo) no se envía el token a nadie.
    if !cfg.auth_header.trim().is_empty() {
        if let Ok(token) = entry().and_then(|e| e.get_password().map_err(|e| e.to_string())) {
            req = req.header(cfg.auth_header.trim(), token);
        }
    }
    let resp = req.send().await.map_err(|e| t!("No se pudo conectar con el proveedor: {e}", "Couldn't connect to the provider: {e}"))?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        let detail: String = body.chars().take(200).collect();
        return Err(match status.as_u16() {
            401 | 403 => t!("El proveedor rechazó las credenciales ({status}). Revisa el token en Ajustes.", "The provider rejected the credentials ({status}). Check the token in Settings."),
            413 => t!("El proveedor dice que el archivo es demasiado grande ({status}).", "The provider says the file is too large ({status})."),
            _ => t!("El proveedor devolvió un error ({status}): {detail}", "The provider returned an error ({status}): {detail}"),
        });
    }
    extract_url(&body, &cfg.url_json_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_extraction() {
        assert_eq!(extract_url(" https://x.test/a.mp4\n", "").unwrap(), "https://x.test/a.mp4");
        let j = r#"{"data":{"files":[{"url":"https://x.test/b"}]}}"#;
        assert_eq!(extract_url(j, "data.files.0.url").unwrap(), "https://x.test/b");
        assert!(extract_url(j, "data.nope").is_err());
        assert!(extract_url("ok", "").is_err());
    }

    #[test]
    fn extra_fields_parse() {
        assert_eq!(parse_extra("reqtype=fileupload&time=72h"), vec![("reqtype".into(), "fileupload".into()), ("time".into(), "72h".into())]);
        assert!(parse_extra("").is_empty());
        assert!(extract_url("No file uploaded", "").is_err());
    }

    #[test]
    fn only_discord_webhooks() {
        assert_eq!(validate_webhook(" https://discord.com/api/webhooks/123/aB-_9?wait=1 ").unwrap(), "https://discord.com/api/webhooks/123/aB-_9");
        for bad in ["https://discord.com.evil.test/api/webhooks/1/a", "http://discord.com/api/webhooks/1/a", "https://discord.com/api/webhooks/1", "https://discord.com/api/webhooks/1/a/../../x", ""] {
            assert!(validate_webhook(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn endpoint_must_be_https() {
        let mut u = Uploader { endpoint: "http://evil.test/up".into(), ..Default::default() };
        assert!(validate(&u).is_err());
        u.endpoint = "https://files.example/up".into();
        assert!(validate(&u).is_ok());
    }
}
