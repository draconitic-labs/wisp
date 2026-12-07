//! What drag and drop carries on Linux, for the Wayland and X11 backends:
//! MIME types, and files as a `text/uri-list` (RFC 2483) of `file:` URIs.

use crate::event::{DragData, DragKind};
use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;

pub const URI_LIST: &str = "text/uri-list";
/// Text types, best first (X11 names are offered on Wayland too).
pub const TEXT_MIMES: [&str; 5] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain", "TEXT", "STRING"];

/// What a drag offering `mimes` will deliver, and the type to ask for.
pub fn choose<S: AsRef<str>>(mimes: &[S]) -> Option<(DragKind, &'static str)> {
    let has = |m: &str| mimes.iter().any(|x| x.as_ref() == m);
    if has(URI_LIST) {
        return Some((DragKind::Files, URI_LIST));
    }
    TEXT_MIMES.iter().find(|m| has(m)).map(|m| (DragKind::Text, *m))
}

/// The types to offer for `data`, best first.
pub fn offered(data: &DragData) -> Vec<&'static str> {
    match data {
        DragData::Files(_) => std::iter::once(URI_LIST).chain(TEXT_MIMES).collect(),
        DragData::Text(_) => TEXT_MIMES.to_vec(),
    }
}

/// `data` as bytes of type `mime`.
pub fn encode(data: &DragData, mime: &str) -> Vec<u8> {
    let text = match data {
        DragData::Files(paths) if mime == URI_LIST => {
            let mut out = Vec::new();
            for p in paths {
                out.extend_from_slice(b"file://");
                for &b in p.as_os_str().as_bytes() {
                    if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
                        out.push(b);
                    } else {
                        out.extend_from_slice(format!("%{b:02X}").as_bytes());
                    }
                }
                out.extend_from_slice(b"\r\n");
            }
            return out;
        }
        DragData::Files(paths) => paths.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join("\n"),
        DragData::Text(t) => t.clone(),
    };
    if mime == "STRING" {
        // ISO 8859-1.
        text.chars().map(|c| if (c as u32) < 256 { c as u8 } else { b'?' }).collect()
    } else {
        text.into_bytes()
    }
}

/// Bytes of type `mime` as what was dragged. A list of links becomes files
/// when every link is a local file, and text otherwise.
pub fn decode(mime: &str, bytes: &[u8]) -> DragData {
    if mime == "STRING" {
        return DragData::Text(bytes.iter().map(|&b| b as char).collect());
    }
    let text = String::from_utf8_lossy(bytes);
    if mime != URI_LIST {
        return DragData::Text(text.into_owned());
    }
    let uris: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).collect();
    match uris.iter().map(|u| file_path(u)).collect::<Option<Vec<_>>>() {
        Some(files) if !files.is_empty() => DragData::Files(files),
        _ => DragData::Text(uris.join("\n")),
    }
}

/// The local path a `file:` URI names (host empty, `localhost` or this
/// machine's name).
fn file_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let (host, path) = rest.split_at(rest.find('/')?);
    if !host.is_empty() && host != "localhost" && super::sys::hostname() != host {
        return None;
    }
    let b = path.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        match (b[i], b.get(i + 1).copied().and_then(hex), b.get(i + 2).copied().and_then(hex)) {
            (b'%', Some(h), Some(l)) => {
                out.push((h * 16 + l) as u8);
                i += 3;
            }
            (c, ..) => {
                out.push(c);
                i += 1;
            }
        }
    }
    Some(PathBuf::from(OsString::from_vec(out)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_round_trip_through_a_uri_list() {
        let files = DragData::Files(vec![PathBuf::from("/home/a/b c/naïve%.txt"), PathBuf::from("/tmp/x")]);
        let bytes = encode(&files, URI_LIST);
        assert_eq!(String::from_utf8_lossy(&bytes), "file:///home/a/b%20c/na%C3%AFve%25.txt\r\nfile:///tmp/x\r\n");
        assert_eq!(decode(URI_LIST, &bytes), files);
        assert_eq!(decode(URI_LIST, b"# comment\r\nfile://localhost/etc/hosts\r\n"), DragData::Files(vec![PathBuf::from("/etc/hosts")]));
        // A web link is not a file, so the list arrives as text.
        assert_eq!(decode(URI_LIST, b"https://example.org/\r\nfile:///tmp/x\r\n"), DragData::Text("https://example.org/\nfile:///tmp/x".into()));
    }

    #[test]
    fn types_are_chosen_and_text_is_encoded() {
        assert_eq!(choose(&["STRING", URI_LIST]), Some((DragKind::Files, URI_LIST)));
        assert_eq!(choose(&["text/html", "TEXT", "UTF8_STRING"]), Some((DragKind::Text, "UTF8_STRING")));
        assert_eq!(choose(&["image/png"]), None);
        assert_eq!(encode(&DragData::Text("é€".into()), "STRING"), vec![0xe9, b'?']);
        assert_eq!(decode("STRING", &[0xe9]), DragData::Text("é".into()));
        assert_eq!(offered(&DragData::Files(vec![]))[0], URI_LIST);
    }
}
