use std::ffi::OsStr;
use std::io::Read;
use std::path::{Path, PathBuf};

use super::lookup::resolve_named_icon;

const MAX_DESKTOP_BYTES: usize = 16 * 1024;

pub(crate) fn icon_from_desktop(id: &str) -> Option<PathBuf> {
    let id = id.trim().trim_end_matches(".desktop");
    if id.is_empty() || id.len() > 255 || id.contains('/') || id.contains("..") {
        return None;
    }
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
    let data_dirs = std::env::var_os("XDG_DATA_DIRS");
    for file in desktop_paths(id, data_home.as_deref(), data_dirs.as_deref()) {
        if let Some(icon) = desktop_icon_key(&file)
            && let Some(path) = resolve_named_icon(&icon)
        {
            return Some(path);
        }
    }
    None
}

fn desktop_paths(id: &str, data_home: Option<&Path>, data_dirs: Option<&OsStr>) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if let Some(home) = data_home {
        files.push(home.join(format!("applications/{id}.desktop")));
    }
    if let Some(dirs) = data_dirs {
        for dir in std::env::split_paths(dirs) {
            files.push(dir.join(format!("applications/{id}.desktop")));
        }
    } else {
        files.push(PathBuf::from(format!("/usr/share/applications/{id}.desktop")));
        files.push(PathBuf::from("/usr/local/share/applications/{id}.desktop"));
    }
    files
}

pub(crate) fn desktop_icon_key(path: &Path) -> Option<String> {
    if !std::fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX_DESKTOP_BYTES as u64 + 1)
        .read_to_string(&mut text)
        .ok()?;
    if text.len() > MAX_DESKTOP_BYTES {
        return None;
    }
    let mut in_entry = false;
    text.lines()
        .find_map(|line| {
            let trimmed = line.trim();
            if trimmed.starts_with('#') {
                return None;
            }
            if trimmed.starts_with('[') && trimmed.ends_with(']') {
                in_entry = trimmed == "[Desktop Entry]";
                return None;
            }
            if !in_entry {
                return None;
            }
            trimmed.strip_prefix("Icon=")
        })
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn desktop_entry_lookup_rejects_paths() {
        assert!(icon_from_desktop("../../etc/passwd").is_none());
        assert!(icon_from_desktop("nested/entry").is_none());
    }

    #[test]
    fn user_data_home_is_searched_before_system_dirs() {
        let home = Path::new("/home/u/.local/share");
        let paths = desktop_paths("app", Some(home), Some(OsStr::new("/usr/share:/opt/share")));
        assert_eq!(
            paths,
            vec![
                home.join("applications/app.desktop"),
                PathBuf::from("/usr/share/applications/app.desktop"),
                PathBuf::from("/opt/share/applications/app.desktop"),
            ]
        );
        let fallback = desktop_paths("app", None, None);
        assert_eq!(fallback[0], PathBuf::from("/usr/share/applications/app.desktop"));
    }

    #[test]
    fn desktop_icon_uses_entry_section_only() {
        let dir = std::env::temp_dir().join(format!("nobody-sec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("sec.desktop");
        let mut f = std::fs::File::create(&file).unwrap();
        writeln!(f, "[Desktop Action Open]").unwrap();
        writeln!(f, "Name=Open").unwrap();
        writeln!(f, "Icon=wrong-icon").unwrap();
        writeln!(f, "[Desktop Entry]").unwrap();
        writeln!(f, "Name=App").unwrap();
        writeln!(f, "Icon=right-icon").unwrap();
        drop(f);
        let got = desktop_icon_key(&file).unwrap_or_default();
        std::fs::remove_file(&file).ok();
        std::fs::remove_dir(&dir).ok();
        assert_eq!(got, "right-icon");
    }

    #[test]
    fn desktop_huge_file_is_rejected() {
        let dir = std::env::temp_dir().join(format!("nobody-huge-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("huge.desktop");
        let mut f = std::fs::File::create(&file).unwrap();
        writeln!(f, "[Desktop Entry]").unwrap();
        let pad = "A".repeat(32 * 1024);
        writeln!(f, "Comment={pad}").unwrap();
        writeln!(f, "Icon=late-icon").unwrap();
        drop(f);
        let got = desktop_icon_key(&file);
        std::fs::remove_file(&file).ok();
        std::fs::remove_dir(&dir).ok();
        assert!(got.is_none());
    }

    #[cfg(unix)]
    #[test]
    fn desktop_fifo_is_rejected_without_blocking() {
        let dir = std::env::temp_dir().join(format!("nobody-fifo-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fifo = dir.join("fifo.desktop");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if made {
            let path = fifo.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(desktop_icon_key(&path));
            });
            let got = rx
                .recv_timeout(std::time::Duration::from_secs(2))
                .expect("desktop_icon_key must not block on a FIFO");
            assert!(got.is_none());
        }
        std::fs::remove_dir_all(&dir).ok();
    }
}
