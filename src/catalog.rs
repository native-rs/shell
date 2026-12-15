use std::collections::HashSet;
use std::fs::{self, Metadata};
use std::path::PathBuf;

const MAX_ENTRIES: usize = 16_384;
const MAX_DEPTH: usize = 12;

#[derive(Clone, Debug)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub shortcut: PathBuf,
}

fn redirect(m: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        m.file_type().is_symlink() || m.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    m.file_type().is_symlink()
}

pub fn discover(roots: &[PathBuf]) -> Vec<Entry> {
    let mut items = Vec::new();
    let mut seen = HashSet::new();
    let mut remaining = MAX_ENTRIES;
    for root in roots {
        if remaining == 0 {
            break;
        }
        let Ok(root) = std::path::absolute(root) else {
            continue;
        };
        // Bind pin IDs to the root itself, not its position in the discovery order.
        // This leaves a common pin unchanged if the user's Programs folder is absent.
        let root_key = root.to_string_lossy().to_lowercase();
        // Inspect ancestors from the outside in, never intentionally stepping into
        // a symbolic link or Windows reparse point even in a supplied root.
        let ancestors: Vec<_> = root.ancestors().collect();
        if !ancestors
            .into_iter()
            .rev()
            .all(|p| fs::symlink_metadata(p).is_ok_and(|m| m.is_dir() && !redirect(&m)))
        {
            continue;
        }
        let mut pending = vec![(root.clone(), 0)];
        while let Some((directory, depth)) = pending.pop() {
            if remaining == 0 {
                break;
            }
            if !fs::symlink_metadata(&directory).is_ok_and(|m| m.is_dir() && !redirect(&m)) {
                continue;
            }
            let Ok(entries) = fs::read_dir(directory) else {
                continue;
            };
            for entry in entries.take(remaining) {
                remaining -= 1;
                let Ok(entry) = entry else {
                    continue;
                };
                let path = entry.path();
                let Ok(meta) = fs::symlink_metadata(&path) else {
                    continue;
                };
                if redirect(&meta) {
                    continue;
                }
                if meta.is_dir() {
                    if depth < MAX_DEPTH {
                        pending.push((path, depth + 1));
                    }
                    continue;
                }
                if !meta.is_file()
                    || !path
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
                {
                    continue;
                }
                let Some(name) = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.trim().is_empty())
                else {
                    continue;
                };
                let Ok(relative) = path.strip_prefix(&root) else {
                    continue;
                };
                let relative = relative
                    .components()
                    .map(|p| p.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/");
                if seen.insert(path.clone()) {
                    items.push(Entry {
                        id: format!("{root_key}:{relative}"),
                        name: name.into(),
                        shortcut: path,
                    });
                }
            }
        }
    }
    items.sort_by_cached_key(|e| (e.name.to_lowercase(), e.id.clone()));
    items
}

pub fn matching(items: &[Entry], query: &str) -> Vec<usize> {
    let query = query.to_lowercase();
    let tokens: Vec<_> = query.split_whitespace().collect();
    items
        .iter()
        .enumerate()
        .filter_map(|(ix, e)| {
            let name = e.name.to_lowercase();
            tokens
                .iter()
                .all(|token| name.contains(token))
                .then_some(ix)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unicode_case_insensitive_search() {
        let e = Entry {
            id: "1".into(),
            name: "Новый Блокнот".into(),
            shortcut: PathBuf::new(),
        };
        assert_eq!(matching(&[e], "  БЛОК  НОВ "), vec![0]);
    }

    #[test]
    fn distinct_links_and_no_symlink_traversal() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("Apps");
        let empty = temp.path().join("Other");
        fs::create_dir_all(root.join("a")).unwrap();
        fs::create_dir_all(root.join("b")).unwrap();
        fs::create_dir_all(&empty).unwrap();
        for name in ["a/Same.lnk", "b/Same.LNK", "other.exe"] {
            fs::write(root.join(name), b"").unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("a"), root.join("alias")).unwrap();
        let items = discover(&[root.clone(), root.clone()]);
        assert_eq!(items.len(), 2);
        assert!(items[0].id.ends_with(":a/Same.lnk"));
        assert!(items[1].id.ends_with(":b/Same.LNK"));
        assert_ne!(items[0].id, items[1].id);
        assert!(items.iter().all(|e| e.shortcut.is_absolute()));
        let other_order = discover(&[empty, root]);
        assert_eq!(
            items.iter().map(|e| &e.id).collect::<Vec<_>>(),
            other_order.iter().map(|e| &e.id).collect::<Vec<_>>()
        );
    }
}
