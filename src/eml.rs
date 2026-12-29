use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use mail_parser::{Addr, ContentType, HeaderValue, MessageParser, MimeHeaders, PartType};
use regex::Regex;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Debug, Clone, Serialize)]
pub struct EmailAddress {
    pub name: Option<String>,
    pub address: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct HeaderEntry {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct AttachmentInfo {
    pub index: usize,
    pub filename: String,
    pub mime_type: String,
    pub size: usize,
    pub size_display: String,
    pub is_inline: bool,
    pub is_eml: bool,
    pub extension: String,
}

#[derive(Debug, Clone)]
pub struct AttachmentData {
    pub info: AttachmentInfo,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ParsedEmailView {
    pub source_label: String,
    pub file_path: Option<String>,
    pub file_size: usize,
    pub file_size_display: String,
    pub subject: String,
    pub from: Vec<EmailAddress>,
    pub to: Vec<EmailAddress>,
    pub cc: Vec<EmailAddress>,
    pub bcc: Vec<EmailAddress>,
    pub reply_to: Vec<EmailAddress>,
    pub date: Option<String>,
    pub message_id: Option<String>,
    pub html_body: Option<String>,
    pub text_body: Option<String>,
    pub has_remote_images: bool,
    pub raw_preview: String,
    pub raw_truncated: bool,
    pub headers: Vec<HeaderEntry>,
    pub attachments: Vec<AttachmentInfo>,
    pub total_attachments_size: usize,
    pub total_attachments_size_display: String,
    pub parse_time_ms: f64,
}

#[derive(Debug, Clone)]
pub struct LoadedEmail {
    pub view: ParsedEmailView,
    pub attachments: Vec<AttachmentData>,
    pub nested_raw_bytes: Option<Vec<u8>>,
}

const MAX_RAW_PREVIEW_BYTES: usize = 256 * 1024;

pub fn parse_eml_file(path: &Path) -> Result<LoadedEmail, String> {
    let bytes = fs::read(path)
        .map_err(|e| format!("Impossibile leggere il file '{}': {}", path.display(), e))?;
    let label = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    parse_eml_bytes(&bytes, label, Some(path.display().to_string()))
}

pub fn parse_eml_bytes(
    raw_bytes: &[u8],
    source_label: String,
    file_path: Option<String>,
) -> Result<LoadedEmail, String> {
    let start = std::time::Instant::now();

    let message = MessageParser::default()
        .parse(raw_bytes)
        .ok_or_else(|| "Il file non sembra essere un file EML / RFC 5322 valido.".to_string())?;

    let subject = message
        .subject()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "(Nessun oggetto)".to_string());

    let from = extract_addresses(message.from());
    let to = extract_addresses(message.to());
    let cc = extract_addresses(message.cc());
    let bcc = extract_addresses(message.bcc());
    let reply_to = extract_addresses(message.reply_to());

    let date = message.date().map(format_datetime);
    let message_id = message.message_id().map(|s| s.to_string());

    let headers = extract_all_headers(&message);

    // Collect text bodies
    let text_parts: Vec<String> = message
        .text_bodies()
        .filter_map(|part| part.text_contents().map(|s| s.to_string()))
        .filter(|s| !s.trim().is_empty())
        .collect();
    let text_body = if text_parts.is_empty() {
        None
    } else {
        Some(text_parts.join("\n\n"))
    };

    // Collect HTML bodies
    let html_parts: Vec<String> = message
        .html_bodies()
        .filter_map(|part| part.text_contents().map(|s| s.to_string()))
        .filter(|s| !s.trim().is_empty())
        .collect();
    let raw_html = if html_parts.is_empty() {
        None
    } else {
        Some(html_parts.join("\n"))
    };

    // Collect CID map from all parts that have a Content-ID
    let mut cid_map: HashMap<String, String> = HashMap::new();
    for part in &message.parts {
        if let Some(cid) = part.content_id() {
            let normalized_cid = normalize_cid(cid);
            if !normalized_cid.is_empty() {
                let mime = format_content_type(part.content_type());
                let bytes = extract_part_bytes(part);
                if !bytes.is_empty() {
                    let data_uri = format!("data:{};base64,{}", mime, BASE64.encode(bytes));
                    cid_map.insert(normalized_cid, data_uri);
                }
            }
        }
    }

    // Resolve CID references in HTML and record which CIDs were actually used inline
    let mut used_cids: HashSet<String> = HashSet::new();
    let (html_body, has_remote_images) = match raw_html {
        Some(html) => {
            let resolved = resolve_cids(&html, &cid_map, &mut used_cids);
            let sanitized = sanitize_html(&resolved);
            let remote = detect_remote_resources(&sanitized);
            (Some(sanitized), remote)
        }
        None => (None, false),
    };

    // Collect attachments
    let mut attachments: Vec<AttachmentData> = Vec::new();
    for part in message.attachments() {
        let bytes = extract_part_bytes(part).to_vec();
        let mime_type = format_content_type(part.content_type());
        let cid_used = part
            .content_id()
            .map(|c| used_cids.contains(&normalize_cid(c)))
            .unwrap_or(false);
        let disposition_inline = part
            .content_disposition()
            .map(|d| d.is_inline())
            .unwrap_or(false);
        let is_inline = cid_used || (disposition_inline && part.attachment_name().is_none());

        let idx = attachments.len();
        let raw_name = part
            .attachment_name()
            .map(|s| s.to_string())
            .or_else(|| {
                part.content_id().map(|cid| {
                    let clean = normalize_cid(cid);
                    let ext = extension_from_mime(&mime_type);
                    if clean.contains('.') {
                        clean
                    } else if !ext.is_empty() {
                        format!("{}.{}", clean, ext)
                    } else {
                        clean
                    }
                })
            })
            .unwrap_or_else(|| {
                let ext = extension_from_mime(&mime_type);
                if ext.is_empty() {
                    format!("allegato_{}", idx + 1)
                } else {
                    format!("allegato_{}.{}", idx + 1, ext)
                }
            });

        let filename = sanitize_filename(&raw_name, idx + 1, &mime_type);
        let extension = Path::new(&filename)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();

        let is_eml = mime_type.eq_ignore_ascii_case("message/rfc822") || extension == "eml";
        let size = bytes.len();

        attachments.push(AttachmentData {
            info: AttachmentInfo {
                index: idx,
                filename,
                mime_type,
                size,
                size_display: format_size(size),
                is_inline,
                is_eml,
                extension,
            },
            bytes,
        });
    }

    let total_attachments_size: usize = attachments
        .iter()
        .filter(|a| !a.info.is_inline)
        .map(|a| a.info.size)
        .sum();

    let (raw_preview, raw_truncated) = if raw_bytes.len() > MAX_RAW_PREVIEW_BYTES {
        (
            String::from_utf8_lossy(&raw_bytes[..MAX_RAW_PREVIEW_BYTES]).into_owned(),
            true,
        )
    } else {
        (String::from_utf8_lossy(raw_bytes).into_owned(), false)
    };

    let parse_time_ms = start.elapsed().as_secs_f64() * 1000.0;

    let attachment_infos: Vec<AttachmentInfo> = attachments.iter().map(|a| a.info.clone()).collect();

    let nested_raw_bytes = if file_path.is_none() {
        Some(raw_bytes.to_vec())
    } else {
        None
    };

    Ok(LoadedEmail {
        view: ParsedEmailView {
            source_label,
            file_path,
            file_size: raw_bytes.len(),
            file_size_display: format_size(raw_bytes.len()),
            subject,
            from,
            to,
            cc,
            bcc,
            reply_to,
            date,
            message_id,
            html_body,
            text_body,
            has_remote_images,
            raw_preview,
            raw_truncated,
            headers,
            attachments: attachment_infos,
            total_attachments_size,
            total_attachments_size_display: format_size(total_attachments_size),
            parse_time_ms,
        },
        attachments,
        nested_raw_bytes,
    })
}

pub fn save_attachment_to_path(attachment: &AttachmentData, dest: &Path) -> Result<(), String> {
    fs::write(dest, &attachment.bytes)
        .map_err(|e| format!("Impossibile salvare '{}': {}", dest.display(), e))
}

pub fn save_all_attachments_to_dir(
    attachments: &[AttachmentData],
    dir: &Path,
    include_inline: bool,
) -> Result<Vec<PathBuf>, String> {
    if !dir.exists() {
        fs::create_dir_all(dir)
            .map_err(|e| format!("Impossibile creare la cartella '{}': {}", dir.display(), e))?;
    }

    let mut saved_paths = Vec::new();
    for att in attachments {
        if !include_inline && att.info.is_inline {
            continue;
        }
        let target = unique_destination_path(dir, &att.info.filename);
        save_attachment_to_path(att, &target)?;
        saved_paths.push(target);
    }

    Ok(saved_paths)
}

pub fn unique_destination_path(dir: &Path, filename: &str) -> PathBuf {
    let initial = dir.join(filename);
    if !initial.exists() {
        return initial;
    }

    let path = Path::new(filename);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("allegato");
    let ext = path.extension().and_then(|s| s.to_str());

    for n in 1..10_000 {
        let candidate_name = match ext {
            Some(e) if !e.is_empty() => format!("{} ({}).{}", stem, n, e),
            _ => format!("{} ({})", stem, n),
        };
        let candidate = dir.join(candidate_name);
        if !candidate.exists() {
            return candidate;
        }
    }

    dir.join(format!("{}_copy", filename))
}

fn extract_part_bytes<'a>(part: &'a mail_parser::MessagePart<'a>) -> &'a [u8] {
    match &part.body {
        PartType::Text(s) => s.as_bytes(),
        PartType::Html(s) => s.as_bytes(),
        PartType::Binary(b) => b.as_ref(),
        PartType::InlineBinary(b) => b.as_ref(),
        PartType::Message(nested) => nested.raw_message(),
        PartType::Multipart(_) => &[],
    }
}

fn extract_addresses(addr: Option<&mail_parser::Address>) -> Vec<EmailAddress> {
    let Some(address_obj) = addr else {
        return Vec::new();
    };

    address_obj
        .iter()
        .filter_map(|a: &Addr| {
            let email = a.address()?.trim().to_string();
            if email.is_empty() {
                return None;
            }
            let name = a
                .name()
                .map(|n| n.trim().to_string())
                .filter(|n| !n.is_empty());
            Some(EmailAddress {
                name,
                address: email,
            })
        })
        .collect()
}

fn extract_all_headers(message: &mail_parser::Message) -> Vec<HeaderEntry> {
    message
        .headers()
        .iter()
        .map(|h| {
            let name = h.name().to_string();
            let value = format_header_value(h.value());
            HeaderEntry { name, value }
        })
        .collect()
}

fn format_header_value(val: &HeaderValue) -> String {
    match val {
        HeaderValue::Address(addr) => addr
            .iter()
            .filter_map(|a| {
                let email = a.address()?;
                match a.name() {
                    Some(n) if !n.trim().is_empty() => Some(format!("{} <{}>", n.trim(), email)),
                    _ => Some(email.to_string()),
                }
            })
            .collect::<Vec<_>>()
            .join(", "),
        HeaderValue::Text(t) => t.to_string(),
        HeaderValue::TextList(list) => list.iter().map(|s| s.as_ref()).collect::<Vec<_>>().join(", "),
        HeaderValue::DateTime(dt) => format_datetime(dt),
        HeaderValue::ContentType(ct) => format_content_type(Some(ct)),
        HeaderValue::Received(r) => format!("{:?}", r),
        HeaderValue::Empty => String::new(),
    }
}

fn format_datetime(dt: &mail_parser::DateTime) -> String {
    let sign = if dt.tz_before_gmt { "-" } else { "+" };
    format!(
        "{:02}/{:02}/{:04} {:02}:{:02}:{:02} (UTC{}{:02}:{:02})",
        dt.day, dt.month, dt.year, dt.hour, dt.minute, dt.second, sign, dt.tz_hour, dt.tz_minute
    )
}

fn format_content_type(ct: Option<&ContentType>) -> String {
    match ct {
        Some(c) => match c.subtype() {
            Some(sub) => format!("{}/{}", c.ctype(), sub).to_ascii_lowercase(),
            None => c.ctype().to_ascii_lowercase(),
        },
        None => "application/octet-stream".to_string(),
    }
}

fn normalize_cid(cid: &str) -> String {
    cid.trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim()
        .to_ascii_lowercase()
}

fn resolve_cids(
    html: &str,
    cid_map: &HashMap<String, String>,
    used_cids: &mut HashSet<String>,
) -> String {
    if cid_map.is_empty() {
        return html.to_string();
    }

    static CID_RE: OnceLock<Regex> = OnceLock::new();
    let re = CID_RE.get_or_init(|| {
        Regex::new(r#"(?i)cid:([^"'\s)>]+)"#).expect("valid cid regex")
    });

    re.replace_all(html, |caps: &regex::Captures| {
        let raw_cid = &caps[1];
        let normalized = normalize_cid(raw_cid);
        if let Some(data_uri) = cid_map.get(&normalized) {
            used_cids.insert(normalized);
            data_uri.clone()
        } else {
            caps[0].to_string()
        }
    })
    .into_owned()
}

fn sanitize_html(html: &str) -> String {
    static SCRIPT_RE: OnceLock<Regex> = OnceLock::new();
    static META_REFRESH_RE: OnceLock<Regex> = OnceLock::new();
    static EVENT_HANDLER_RE: OnceLock<Regex> = OnceLock::new();

    let script_re = SCRIPT_RE.get_or_init(|| {
        Regex::new(r#"(?is)<script\b[^>]*>.*?</script>"#).expect("valid script regex")
    });
    let meta_refresh_re = META_REFRESH_RE.get_or_init(|| {
        Regex::new(r#"(?is)<meta\b[^>]*http-equiv\s*=\s*["']?refresh["']?[^>]*>"#)
            .expect("valid meta refresh regex")
    });
    let event_re = EVENT_HANDLER_RE.get_or_init(|| {
        Regex::new(r#"(?i)\s+on[a-z]+\s*=\s*(?:"[^"]*"|'[^']*'|[^\s>]+)"#)
            .expect("valid event regex")
    });

    let no_script = script_re.replace_all(html, "");
    let no_meta = meta_refresh_re.replace_all(&no_script, "");
    event_re.replace_all(&no_meta, "").into_owned()
}

fn detect_remote_resources(html: &str) -> bool {
    static REMOTE_RE: OnceLock<Regex> = OnceLock::new();
    let re = REMOTE_RE.get_or_init(|| {
        Regex::new(r#"(?i)(?:src|background|srcset)\s*=\s*["']?\s*https?://|url\(\s*["']?\s*https?://"#)
            .expect("valid remote regex")
    });
    re.is_match(html)
}

pub fn sanitize_filename(raw: &str, fallback_index: usize, mime_type: &str) -> String {
    let base = raw
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(raw)
        .trim();

    let mut cleaned: String = base
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();

    cleaned = cleaned.trim().trim_end_matches(['.', ' ']).to_string();

    if cleaned.is_empty() {
        let ext = extension_from_mime(mime_type);
        return if ext.is_empty() {
            format!("allegato_{}", fallback_index)
        } else {
            format!("allegato_{}.{}", fallback_index, ext)
        };
    }

    // Handle Windows reserved device names
    let stem_upper = Path::new(&cleaned)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_uppercase();

    let is_reserved = matches!(
        stem_upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );

    if is_reserved {
        format!("_{}", cleaned)
    } else {
        cleaned
    }
}

fn extension_from_mime(mime: &str) -> &'static str {
    match mime.to_ascii_lowercase().as_str() {
        "application/pdf" => "pdf",
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/svg+xml" => "svg",
        "text/plain" => "txt",
        "text/html" => "html",
        "text/csv" => "csv",
        "text/xml" | "application/xml" => "xml",
        "application/json" => "json",
        "application/zip" | "application/x-zip-compressed" => "zip",
        "application/msword" => "doc",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => "docx",
        "application/vnd.ms-excel" => "xls",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => "xlsx",
        "application/vnd.ms-powerpoint" => "ppt",
        "application/vnd.openxmlformats-officedocument.presentationml.presentation" => "pptx",
        "application/pkcs7-mime" | "application/x-pkcs7-mime" => "p7m",
        "application/pkcs7-signature" => "p7s",
        "message/rfc822" => "eml",
        _ => "",
    }
}

pub fn format_size(bytes: usize) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;

    let b = bytes as f64;
    if b < KB {
        format!("{} B", bytes)
    } else if b < MB {
        format!("{:.1} KB", b / KB)
    } else if b < GB {
        format!("{:.2} MB", b / MB)
    } else {
        format!("{:.2} GB", b / GB)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_multipart_email_with_cid_and_attachments() {
        let eml = concat!(
            "From: Mario Rossi <mario.rossi@example.it>\r\n",
            "To: Lucia Bianchi <lucia@example.it>\r\n",
            "Cc: Ufficio <ufficio@example.it>\r\n",
            "Subject: =?UTF-8?B?RmF0dHVyYSBkaSBwcm92YSAtIGZpbGUgRU1M?=\r\n",
            "Date: Fri, 12 Dec 2026 10:15:00 +0100\r\n",
            "MIME-Version: 1.0\r\n",
            "Content-Type: multipart/mixed; boundary=\"MIXED_BOUNDARY\"\r\n",
            "\r\n",
            "--MIXED_BOUNDARY\r\n",
            "Content-Type: multipart/related; boundary=\"REL_BOUNDARY\"\r\n",
            "\r\n",
            "--REL_BOUNDARY\r\n",
            "Content-Type: multipart/alternative; boundary=\"ALT_BOUNDARY\"\r\n",
            "\r\n",
            "--ALT_BOUNDARY\r\n",
            "Content-Type: text/plain; charset=\"utf-8\"\r\n",
            "\r\n",
            "Ciao Lucia, in allegato trovi il documento.\r\n",
            "--ALT_BOUNDARY\r\n",
            "Content-Type: text/html; charset=\"utf-8\"\r\n",
            "\r\n",
            "<html><body><p>Ciao <b>Lucia</b>!</p><img src=\"cid:logo123@example.it\"/><script>alert(1)</script></body></html>\r\n",
            "--ALT_BOUNDARY--\r\n",
            "--REL_BOUNDARY\r\n",
            "Content-Type: image/png; name=\"logo.png\"\r\n",
            "Content-Transfer-Encoding: base64\r\n",
            "Content-ID: <logo123@example.it>\r\n",
            "Content-Disposition: inline; filename=\"logo.png\"\r\n",
            "\r\n",
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==\r\n",
            "--REL_BOUNDARY--\r\n",
            "--MIXED_BOUNDARY\r\n",
            "Content-Type: text/plain; name=\"note.txt\"\r\n",
            "Content-Disposition: attachment; filename=\"note.txt\"\r\n",
            "Content-Transfer-Encoding: base64\r\n",
            "\r\n",
            "Q29udGVudXRvIGRlbGwnYWxsZWdhdG8gZGlwcm92YS4=\r\n",
            "--MIXED_BOUNDARY--\r\n"
        );

        let loaded = parse_eml_bytes(eml.as_bytes(), "test.eml".to_string(), None)
            .expect("EML should parse");

        assert_eq!(loaded.view.subject, "Fattura di prova - file EML");
        assert_eq!(loaded.view.from.len(), 1);
        assert_eq!(loaded.view.from[0].address, "mario.rossi@example.it");
        assert_eq!(loaded.view.to.len(), 1);
        assert_eq!(loaded.view.cc.len(), 1);

        let html = loaded.view.html_body.as_ref().expect("HTML body expected");
        assert!(html.contains("data:image/png;base64,"));
        assert!(!html.contains("<script>"));

        let text = loaded.view.text_body.as_ref().expect("Text body expected");
        assert!(text.contains("Ciao Lucia"));

        let regular: Vec<_> = loaded
            .attachments
            .iter()
            .filter(|a| !a.info.is_inline)
            .collect();
        assert_eq!(regular.len(), 1);
        assert_eq!(regular[0].info.filename, "note.txt");
        assert_eq!(
            String::from_utf8_lossy(&regular[0].bytes),
            "Contenuto dell'allegato diprova."
        );
    }

    #[test]
    fn test_sanitize_filename_windows_rules() {
        assert_eq!(
            sanitize_filename("dir/sub\\in:va*lid?.pdf", 1, "application/pdf"),
            "in_va_lid_.pdf"
        );
        assert_eq!(sanitize_filename("CON.txt", 1, "text/plain"), "_CON.txt");
        assert_eq!(sanitize_filename("   ", 2, "application/pdf"), "allegato_2.pdf");
    }

    #[test]
    fn test_save_all_deduplicates_filenames() {
        let temp_dir = std::env::temp_dir().join(format!(
            "eml_viewer_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&temp_dir);

        let att1 = AttachmentData {
            info: AttachmentInfo {
                index: 0,
                filename: "doc.txt".into(),
                mime_type: "text/plain".into(),
                size: 3,
                size_display: "3 B".into(),
                is_inline: false,
                is_eml: false,
                extension: "txt".into(),
            },
            bytes: b"one".to_vec(),
        };
        let att2 = AttachmentData {
            info: AttachmentInfo {
                index: 1,
                filename: "doc.txt".into(),
                mime_type: "text/plain".into(),
                size: 3,
                size_display: "3 B".into(),
                is_inline: false,
                is_eml: false,
                extension: "txt".into(),
            },
            bytes: b"two".to_vec(),
        };

        let saved = save_all_attachments_to_dir(&[att1, att2], &temp_dir, false)
            .expect("Save all should succeed");
        assert_eq!(saved.len(), 2);
        assert_eq!(saved[0].file_name().unwrap(), "doc.txt");
        assert_eq!(saved[1].file_name().unwrap(), "doc (1).txt");

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_sample_eml_and_nested_eml_attachment() {
        let sample_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("samples")
            .join("esempio.eml");
        let loaded = parse_eml_file(&sample_path).expect("sample EML should parse");

        assert!(loaded.view.html_body.is_some());
        assert!(loaded.view.text_body.is_some());

        let regular: Vec<_> = loaded
            .attachments
            .iter()
            .filter(|a| !a.info.is_inline)
            .collect();
        assert_eq!(regular.len(), 3);

        let nested_att = regular
            .iter()
            .find(|a| a.info.is_eml)
            .expect("nested EML attachment expected");
        assert_eq!(nested_att.info.filename, "messaggio_originale.eml");

        let nested = parse_eml_bytes(&nested_att.bytes, nested_att.info.filename.clone(), None)
            .expect("nested EML should parse");
        assert_eq!(nested.view.subject, "Conferma ricezione pratica #2026-42");
        assert!(nested
            .view
            .text_body
            .as_deref()
            .unwrap_or("")
            .contains("postacert.eml"));
    }
}
