use std::collections::{BTreeMap, HashSet};
use std::fs::{self, Metadata};
use std::path::PathBuf;

const MAX_ENTRIES: usize = 16_384;
const MAX_DEPTH: usize = 12;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub target: Target,
    pub aliases: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Shortcut { path: PathBuf, stamp: ShortcutStamp },
    Packaged(String),
}

/// Detect normal removal, replacement, or editing of the selected .lnk while a
/// catalog snapshot is on screen. This is not a content signature.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortcutStamp {
    len: u64,
    created: Option<std::time::SystemTime>,
    modified: Option<std::time::SystemTime>,
}

impl From<&Metadata> for ShortcutStamp {
    fn from(meta: &Metadata) -> Self {
        Self {
            len: meta.len(),
            created: meta.created().ok(),
            modified: meta.modified().ok(),
        }
    }
}

impl Entry {
    pub fn matches_pin(&self, id: &str) -> bool {
        self.id == id || self.aliases.iter().any(|a| a == id)
    }
}

/// PackageFamilyName is case-insensitive; preserve the Application Id exactly.
pub fn package_key(value: &str) -> Option<String> {
    let (family, relative) = value.split_once('!')?;
    let (app, publisher) = family.rsplit_once('_')?;
    let chars = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
    };
    (value.len() <= 128
        && chars(app)
        && chars(relative)
        && publisher.len() == 13
        && publisher.bytes().all(|b| b.is_ascii_alphanumeric()))
    .then(|| format!("{}!{relative}", family.to_ascii_lowercase()))
}

pub fn reconcile(
    mut links: Vec<Entry>,
    packaged: Vec<(String, String)>,
    mut link_aumid: impl FnMut(&std::path::Path) -> Option<String>,
) -> Vec<Entry> {
    let mut apps = BTreeMap::new();
    for (aumid, name) in packaged {
        if let Some(key) = package_key(&aumid) {
            apps.entry(key.clone()).or_insert_with(|| Entry {
                id: format!("appx:{key}"),
                name,
                target: Target::Packaged(aumid),
                aliases: Vec::new(),
            });
        }
    }
    if !apps.is_empty() {
        links.retain(|entry| {
            let Target::Shortcut { path, .. } = &entry.target else {
                return true;
            };
            let Some(key) = link_aumid(path).and_then(|id| package_key(&id)) else {
                return true;
            };
            let Some(app) = apps.get_mut(&key) else {
                return true;
            };
            app.aliases.push(entry.id.clone());
            false
        });
    }
    links.extend(apps.into_values());
    sort(&mut links);
    links
}

fn sort(items: &mut [Entry]) {
    items.sort_by_cached_key(|e| (e.name.to_lowercase(), e.id.clone()));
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
                        target: Target::Shortcut {
                            path,
                            stamp: ShortcutStamp::from(&meta),
                        },
                        aliases: Vec::new(),
                    });
                }
            }
        }
    }
    sort(&mut items);
    items
}

/// In the unfiltered catalog, a visual row is already the index of the app.
/// Do not retain a second index or lowercase every title until a search is active.
#[derive(Debug)]
pub enum Matches {
    All(usize),
    Filtered(Vec<usize>),
}

impl Default for Matches {
    fn default() -> Self {
        Self::All(0)
    }
}

impl Matches {
    pub fn len(&self) -> usize {
        match self {
            Self::All(n) => *n,
            Self::Filtered(rows) => rows.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn row_for(&self, items: &[Entry], selected: &Entry) -> Option<usize> {
        (0..self.len()).find(|&row| {
            self.get(row)
                .and_then(|index| items.get(index))
                .is_some_and(|app| app.id == selected.id && app.target == selected.target)
        })
    }

    pub fn get(&self, row: usize) -> Option<usize> {
        match self {
            Self::All(n) => (row < *n).then_some(row),
            Self::Filtered(rows) => rows.get(row).copied(),
        }
    }
}

pub fn matching(items: &[Entry], query: &str) -> Matches {
    if query.trim().is_empty() {
        return Matches::All(items.len());
    }
    let query = query.trim().to_lowercase();
    let tokens: Vec<_> = query.split_whitespace().collect();
    // Enter activates the first row. Keep the existing catalogue order within
    // each rank, but never let a similarly named helper displace an exact app.
    let mut literal = Vec::new();
    let mut exact = Vec::new();
    let mut prefix = Vec::new();
    let mut contains = Vec::new();
    for (ix, app) in items.iter().enumerate() {
        let name = app.name.to_lowercase();
        if name == query {
            // A literal match still wins if multiple titles differ only by spacing.
            literal.push(ix);
        } else if tokens.len() == 1 {
            if name.starts_with(&query) {
                prefix.push(ix);
            } else if name.contains(&query) {
                contains.push(ix);
            }
        } else {
            // Compare words without allocating a normalised title for every app.
            let (last, leading) = tokens.split_last().expect("nonblank search");
            let mut words = name.split_whitespace();
            let next = leading
                .iter()
                .all(|word| words.next() == Some(*word))
                .then(|| words.next())
                .flatten();
            match next {
                Some(word) if word == *last && words.next().is_none() => exact.push(ix),
                Some(word) if word.starts_with(*last) => prefix.push(ix),
                _ if tokens.iter().all(|token| name.contains(token)) => contains.push(ix),
                _ => {}
            }
        }
    }
    literal.append(&mut exact);
    literal.append(&mut prefix);
    literal.append(&mut contains);
    Matches::Filtered(literal)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shortcut(path: impl Into<PathBuf>) -> Target {
        Target::Shortcut {
            path: path.into(),
            stamp: ShortcutStamp {
                len: 0,
                created: None,
                modified: None,
            },
        }
    }
    #[test]
    fn refreshed_rows_keep_the_same_shortcut_or_clear_the_selection() {
        let entry = |name: &str| Entry {
            id: name.into(),
            name: name.into(),
            target: shortcut(format!("{name}.lnk")),
            aliases: Vec::new(),
        };
        let selected = entry("Заметки");
        let mut apps = vec![
            entry("Архив Заметки"),
            selected.clone(),
            entry("Заметки Плюс"),
        ];
        let matches = matching(&apps, "Заметки");
        assert_eq!(matches.row_for(&apps, &selected), Some(0));
        let Target::Shortcut { stamp, .. } = &mut apps[1].target else {
            unreachable!()
        };
        stamp.len = 100;
        assert_eq!(
            matches.row_for(&apps, &selected),
            None,
            "same name/path, changed .lnk"
        );
        apps.remove(1);
        assert_eq!(
            matching(&apps, "Заметки").row_for(&apps, &selected),
            None,
            "never select a different row"
        );
        let added = entry("Альфа");
        let updated = vec![added, selected.clone()];
        assert_eq!(matching(&updated, "").row_for(&updated, &selected), Some(1));
    }

    #[test]
    fn unicode_case_insensitive_search() {
        let e = Entry {
            id: "1".into(),
            name: "Новый Блокнот".into(),
            target: shortcut(PathBuf::new()),
            aliases: Vec::new(),
        };
        let rows = matching(&[e], "  БЛОК  НОВ ");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows.get(0), Some(0));
        assert_eq!(rows.get(1), None);
    }

    #[test]
    fn blank_queries_are_identity_views_and_filtered_rows_keep_their_app_index() {
        let items: Vec<_> = ["Альфа", "Бета", "Альфа бета"]
            .into_iter()
            .map(|name| Entry {
                id: name.into(),
                name: name.into(),
                target: shortcut(PathBuf::new()),
                aliases: Vec::new(),
            })
            .collect();
        for query in ["", " \t\n", "\u{2003}"] {
            let all = matching(&items, query);
            assert!(matches!(all, Matches::All(3)));
            assert_eq!(all.get(0), Some(0));
            assert_eq!(all.get(2), Some(2));
            assert_eq!(all.get(3), None);
            assert_eq!(all.get(usize::MAX), None);
        }
        let filtered = matching(&items, "  БЕта ");
        assert_eq!(
            (filtered.len(), filtered.get(0), filtered.get(1)),
            (2, Some(1), Some(2))
        );
        assert_eq!(filtered.get(2), None);
        assert!(matching(&items, "нет такого").is_empty());
        assert!(matching(&[], "").is_empty());
        assert_eq!(Matches::default().get(0), None);
    }
    #[test]
    fn exact_app_precedes_prefixes_and_substrings_without_losing_identity() {
        // This is the order in which the already alphabetised catalog arrives.
        let items: Vec<_> = [
            "Архив Заметки",
            "Заметки",
            "Заметки",
            "Заметки Плюс",
            "Мои Заметки",
        ]
        .into_iter()
        .enumerate()
        .map(|(i, name)| Entry {
            id: i.to_string(),
            name: name.into(),
            target: shortcut(i.to_string()),
            aliases: Vec::new(),
        })
        .collect();
        let results = matching(&items, "  зАМЕТКИ ");
        assert_eq!(
            (0..results.len())
                .map(|r| results.get(r).unwrap())
                .collect::<Vec<_>>(),
            [1, 2, 3, 0, 4]
        );
        assert_eq!(matching(&items, "плюс замет").get(0), Some(3));
        assert_eq!(matching(&items, "хив").get(0), Some(0));
    }

    #[test]
    fn search_whitespace_preserves_literal_exact_prefix_and_contains_order() {
        let items: Vec<_> = [
            "000 Мои заметки",
            "Мои заметки плюс",
            "Мои заметки",
            "Мои\u{a0}заметки",
            "Мои   заметки",
            "Мои заметкишоп",
            "Заметки мои",
        ]
        .into_iter()
        .enumerate()
        .map(|(i, name)| Entry {
            id: i.to_string(),
            name: name.into(),
            target: Target::Shortcut(PathBuf::from(i.to_string())),
            aliases: Vec::new(),
        })
        .collect();
        let indices = |q| {
            let results = matching(&items, q);
            (0..results.len())
                .map(|r| results.get(r).unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(indices("  МОИ  заметки "), [2, 3, 4, 1, 5, 0, 6]);
        assert_eq!(indices("Мои   заметки"), [4, 2, 3, 1, 5, 0, 6]);
        assert_eq!(indices("МОИ\u{a0}ЗАМЕТКИ"), [3, 2, 4, 1, 5, 0, 6]);
        assert_eq!(indices("мои\tзаме"), [1, 2, 3, 4, 5, 0, 6]);
        assert_eq!(indices("заметки мои")[0], 6);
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
        assert!(
            items
                .iter()
                .all(|e| matches!(&e.target, Target::Shortcut { path, .. } if path.is_absolute()))
        );
        let other_order = discover(&[empty, root]);
        assert_eq!(
            items.iter().map(|e| &e.id).collect::<Vec<_>>(),
            other_order.iter().map(|e| &e.id).collect::<Vec<_>>()
        );
    }
    #[test]
    fn only_aumid_evidence_merges_and_old_pins_survive() {
        let link = |id: &str| Entry {
            id: id.into(),
            name: "Калькулятор".into(),
            target: shortcut(id),
            aliases: Vec::new(),
        };
        let merged = reconcile(
            vec![link("old-pin"), link("other-same-title")],
            vec![
                (
                    "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App".into(),
                    "Калькулятор".into(),
                ),
                (
                    "microsoft.windowscalculator_8wekyb3d8bbwe!App".into(),
                    "Дубликат".into(),
                ),
                (
                    "Microsoft.WindowsCalculator_8wekyb3d8bbwe!Other".into(),
                    "Другое".into(),
                ),
            ],
            |p| {
                (p == std::path::Path::new("old-pin"))
                    .then(|| "microsoft.windowscalculator_8wekyb3d8bbwe!App".into())
            },
        );
        assert_eq!(merged.len(), 3);
        let app = merged.iter().find(|e| e.matches_pin("old-pin")).unwrap();
        assert_eq!(app.name, "Калькулятор");
        assert!(matches!(&app.target, Target::Packaged(id) if id.ends_with("!App")));
        assert!(merged.iter().any(|e| e.id == "other-same-title"));
        assert!(package_key("not-our-namespace:foo!Bar").is_none());
        assert!(package_key("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App/extra").is_none());
    }
}
