//! Received files are untrusted. Their names are shown without the characters that can disguise
//! one (`Invoice\u{202e}fdp.exe` reads as `Invoiceexe.pdf`), a file opens with the system only when
//! its name and its first bytes agree it is a photo, video, audio clip, PDF or plain text, and
//! anything else is saved where the person chooses, never run.

use std::path::{Path, PathBuf};

use nsh_core::prelude::*;
use xenia_core::AccountId;

use crate::engine::AppStore;
use crate::ui::{Icon, show_toast};

/// `name` without bidirectional controls, invisible format characters and control characters,
/// trimmed; "File" when nothing is left.
pub fn display_name(name: &str) -> String {
    let shown: String = name.chars().filter(|c| !is_hiding(*c)).collect();
    let shown = shown.trim();
    if shown.is_empty() { "File".to_owned() } else { shown.to_owned() }
}

fn is_hiding(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{00ad}'
                | '\u{061c}'
                | '\u{180e}'
                | '\u{200b}'..='\u{200f}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2060}'..='\u{2064}'
                | '\u{2066}'..='\u{2069}'
                | '\u{feff}'
                | '\u{fff9}'..='\u{fffb}'
        )
}

/// What a file is, for deciding whether it may open in another app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Inert {
    Image,
    Video,
    Audio,
    Pdf,
    Text,
}

/// What a file's name says it is, if it is one of the kinds that only show.
pub fn kind_by_name(name: &str) -> Option<Inert> {
    let ext = display_name(name).rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ext.as_str() {
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "heic" | "heif" | "bmp" | "tif" | "tiff" => Inert::Image,
        "mp4" | "m4v" | "mov" | "webm" | "mkv" => Inert::Video,
        "mp3" | "m4a" | "aac" | "ogg" | "oga" | "opus" | "wav" | "flac" => Inert::Audio,
        "pdf" => Inert::Pdf,
        "txt" => Inert::Text,
        _ => return None,
    })
}

/// What a file's first bytes say it is, if it is one of the kinds that only show. Containers
/// shared by audio and video (MP4, Matroska, Ogg) answer for both.
pub fn kinds_by_content(head: &[u8]) -> &'static [Inert] {
    let starts = |magic: &[u8]| head.starts_with(magic);
    if starts(b"%PDF-") {
        return &[Inert::Pdf];
    }
    if starts(&[0xff, 0xd8, 0xff])
        || starts(b"\x89PNG\r\n\x1a\n")
        || starts(b"GIF87a")
        || starts(b"GIF89a")
        || starts(b"BM")
        || starts(b"II*\0")
        || starts(b"MM\0*")
        || (starts(b"RIFF") && head.get(8..12) == Some(&b"WEBP"[..]))
    {
        return &[Inert::Image];
    }
    if head.get(4..8) == Some(&b"ftyp"[..]) {
        let brand = head.get(8..12).unwrap_or_default();
        if [&b"heic"[..], b"heix", b"mif1", b"msf1", b"avif"].contains(&brand) {
            return &[Inert::Image];
        }
        return &[Inert::Video, Inert::Audio];
    }
    if starts(&[0x1a, 0x45, 0xdf, 0xa3]) || starts(b"OggS") {
        return &[Inert::Video, Inert::Audio];
    }
    if starts(b"ID3") || starts(b"fLaC") || (starts(b"RIFF") && head.get(8..12) == Some(&b"WAVE"[..])) {
        return &[Inert::Audio];
    }
    if head.len() >= 2 && head[0] == 0xff && head[1] & 0xe0 == 0xe0 {
        return &[Inert::Audio];
    }
    if is_plain_text(head) {
        return &[Inert::Text];
    }
    &[]
}

fn is_plain_text(head: &[u8]) -> bool {
    // A cut in the middle of a character at the end of the sample is fine.
    let text = match std::str::from_utf8(head) {
        Ok(t) => t,
        Err(e) if e.error_len().is_none() => std::str::from_utf8(&head[..e.valid_up_to()]).unwrap_or_default(),
        Err(_) => return false,
    };
    !text.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
}

/// Whether a file named `name` beginning with `head` may be opened with the system: its name and
/// its content agree on a kind that only shows.
pub fn opens_safely(name: &str, head: &[u8]) -> bool {
    kind_by_name(name).is_some_and(|kind| kinds_by_content(head).contains(&kind))
}

fn read_head(path: &Path) -> Vec<u8> {
    use std::io::Read;
    let mut head = Vec::with_capacity(4096);
    if let Ok(file) = std::fs::File::open(path) {
        let _ = file.take(4096).read_to_end(&mut head);
    }
    head
}

/// Opens a received file with the system when it only shows; anything else is saved instead,
/// where the person chooses.
pub fn open_received(store: AppStore, account: AccountId, source: String, filename: String) {
    #[cfg(debug_assertions)]
    if source.starts_with("fixture:") {
        return;
    }
    let name = display_name(&filename);
    let reply = store.call_for(account.clone(), move |m| async move { m.save_media(account, source, filename).await });
    crate::integrations::run_task(async move {
        let Ok(path) = reply.await else {
            show_toast("Xenia couldn\u{2019}t open this file.", Some(Icon::WarningCircle), None);
            return;
        };
        let saved = PathBuf::from(&path);
        let check = saved.clone();
        let head = blocking(move || read_head(&check)).await.unwrap_or_default();
        if opens_safely(&name, &head) {
            if open_path(saved).await.is_err() {
                show_toast("Xenia couldn\u{2019}t open this file.", Some(Icon::WarningCircle), None);
            }
        } else {
            save_copy(saved, name).await;
        }
    });
}

/// Saves a received file where the person chooses (Downloads when the platform has no save
/// dialog), then offers to show it.
pub fn save_received(store: AppStore, account: AccountId, source: String, filename: String) {
    #[cfg(debug_assertions)]
    if source.starts_with("fixture:") {
        return;
    }
    let name = display_name(&filename);
    let reply = store.call_for(account.clone(), move |m| async move { m.save_media(account, source, filename).await });
    crate::integrations::run_task(async move {
        match reply.await {
            Ok(path) => save_copy(PathBuf::from(path), name).await,
            Err(_) => show_toast("Xenia couldn\u{2019}t save this file.", Some(Icon::WarningCircle), None),
        }
    });
}

async fn save_copy(from: PathBuf, name: String) {
    let dialog = nsh_core::file_dialog::SaveDialog::new().file_name(name.clone());
    let chosen = match pick_save_path(dialog).await {
        Ok(Some(path)) => path,
        Ok(None) => return,
        Err(_) => match downloads_path(&name) {
            Some(path) => path,
            None => {
                show_toast("Saving files isn\u{2019}t available here.", Some(Icon::WarningCircle), None);
                return;
            }
        },
    };
    let to = chosen.clone();
    let copied = blocking(move || copy_new(&from, &to)).await;
    if !matches!(copied, Ok(Ok(()))) {
        show_toast("Xenia couldn\u{2019}t save this file.", Some(Icon::WarningCircle), None);
        return;
    }
    let reveal: std::rc::Rc<dyn Fn()> = std::rc::Rc::new(move || {
        let path = chosen.clone();
        crate::integrations::run_task(async move {
            let _ = reveal_path(path).await;
        });
    });
    show_toast("Saved", Some(Icon::Download), Some(("Show in Folder".into(), reveal)));
}

/// Copies to `to`, replacing a file there (the save dialog already asked), through a file beside
/// it so nothing half-written is left under the chosen name.
fn copy_new(from: &Path, to: &Path) -> std::io::Result<()> {
    let partial = to.with_extension("xenia-partial");
    std::fs::copy(from, &partial)?;
    std::fs::rename(&partial, to).inspect_err(|_| {
        let _ = std::fs::remove_file(&partial);
    })
}

/// A free name for `name` in the Downloads folder.
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn downloads_path(name: &str) -> Option<PathBuf> {
    let folder = directories::UserDirs::new()?.download_dir()?.to_path_buf();
    let safe: String = name.chars().map(|c| if matches!(c, '/' | '\\' | ':') { '_' } else { c }).collect();
    let (stem, ext) = match safe.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_owned(), format!(".{e}")),
        _ => (safe.clone(), String::new()),
    };
    (0..100)
        .map(|n| if n == 0 { folder.join(&safe) } else { folder.join(format!("{stem} {n}{ext}")) })
        .find(|p| !p.exists())
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn downloads_path(_: &str) -> Option<PathBuf> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_lose_the_characters_that_disguise_them() {
        assert_eq!(display_name("Invoice\u{202e}fdp.exe"), "Invoicefdp.exe");
        assert_eq!(display_name("a\u{200b}b\u{2066}.pdf\u{2069}"), "ab.pdf");
        assert_eq!(display_name("\u{202e}\u{200f}"), "File");
        assert_eq!(display_name("Trip.pdf"), "Trip.pdf");
    }

    #[test]
    fn only_files_whose_name_and_content_agree_open() {
        assert!(opens_safely("Trip.pdf", b"%PDF-1.7 ..."));
        assert!(opens_safely("photo.JPG", &[0xff, 0xd8, 0xff, 0xe0]));
        assert!(opens_safely("notes.txt", b"Milk\nEggs\n"));
        assert!(opens_safely("clip.mp4", b"\0\0\0\x18ftypisom"));
        assert!(opens_safely("voice.ogg", b"OggS\0\x02"));
        // A program named as a document, or a document named as a program.
        assert!(!opens_safely("Invoice.pdf", b"MZ\x90\0\x03"));
        assert!(!opens_safely("Invoice\u{202e}fdp.exe", b"%PDF-1.7"));
        assert!(!opens_safely("run.command", b"#!/bin/sh\n"));
        assert!(!opens_safely("setup.bat", b"@echo off\r\n"));
        assert!(!opens_safely("link.lnk", b"L\0\0\0\x01\x14\x02\0"));
        assert!(!opens_safely("notes.txt", b"\x7fELF\x02\x01"));
        assert!(!opens_safely("noextension", b"%PDF-1.7"));
    }
}
