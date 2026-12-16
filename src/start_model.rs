//! V5 Start presentation from real catalogue entries; never invents apps or documents.
use crate::catalog::{Entry, Target};

#[cfg(windows)]
pub const PIN_COLS: usize = 8;
pub const RECENT_LIMIT: usize = 24;
#[cfg(windows)]
pub const RECENT_VISIBLE: usize = 6;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Category {
    Tools,
    Productivity,
    Developer,
    Internet,
    Media,
    Other,
}

impl Category {
    pub fn from_entry(app: &Entry) -> Self {
        let n = app.name.to_lowercase();
        let has = |parts: &[&str]| parts.iter().any(|part| n.contains(part));
        if has(&[
            "edge",
            "chrome",
            "firefox",
            "browser",
            "браузер",
            "teams",
            "outlook",
            "mail",
            "почта",
            "telegram",
            "zoom",
        ]) {
            Self::Internet
        } else if has(&[
            "terminal",
            "терминал",
            "powershell",
            "visual studio",
            "code",
            "developer",
            "git ",
            "command prompt",
            "командная строка",
        ]) {
            Self::Developer
        } else if has(&[
            "word",
            "excel",
            "powerpoint",
            "onenote",
            "office",
            "notepad",
            "блокнот",
            "explorer",
            "проводник",
            "папки",
            "path",
            "documents",
            "документы",
        ]) {
            Self::Productivity
        } else if has(&[
            "photo",
            "фотограф",
            "paint",
            "media",
            "мультимедиа",
            "sound",
            "запись голоса",
            "camera",
            "камера",
            "video",
        ]) {
            Self::Media
        } else if has(&[
            "setting",
            "параметры",
            "calculator",
            "калькулятор",
            "clock",
            "часы",
            "snipping",
            "ножницы",
            "срез",
            "control panel",
            "панель управления",
            "task manager",
        ]) {
            Self::Tools
        } else {
            Self::Other
        }
    }

    #[cfg(windows)]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Tools => "Служебные программы",
            Self::Productivity => "Производительность",
            Self::Developer => "Средства разработчика",
            Self::Internet => "Интернет и связь",
            Self::Media => "Фото и видео",
            Self::Other => "Другие приложения",
        }
    }
}

#[cfg(windows)]
pub const CATEGORIES: [Category; 6] = [
    Category::Tools,
    Category::Productivity,
    Category::Developer,
    Category::Internet,
    Category::Media,
    Category::Other,
];

pub fn indices_for_ids(apps: &[Entry], ids: &[String]) -> Vec<usize> {
    let mut result = Vec::new();
    for id in ids {
        if let Some(i) = apps.iter().position(|a| a.matches_pin(id))
            && !result.contains(&i)
        {
            result.push(i);
        }
    }
    result
}

pub fn suggestions(apps: &[Entry], mut target_exists: impl FnMut(&Target) -> bool) -> Vec<String> {
    const STARTERS: &[&[&str]] = &[
        &["microsoft edge"],
        &["word", "microsoft word"],
        &["excel", "microsoft excel"],
        &["powerpoint", "microsoft powerpoint"],
        &["outlook", "microsoft outlook"],
        &["microsoft teams", "teams"],
        &["microsoft store"],
        &["фотографии", "photos", "microsoft photos"],
        &["параметры", "settings"],
        &["калькулятор", "calculator"],
        &["часы", "clock"],
        &["блокнот", "notepad"],
        &["paint"],
        &["onenote"],
        &["path", "path preview", "проводник", "file explorer"],
        &["терминал", "terminal", "windows terminal"],
        &["google chrome"],
        &["firefox"],
        &["ножницы", "snipping tool"],
        &["windows media player", "проигрыватель windows media"],
    ];
    let mut ids = Vec::new();
    for aliases in STARTERS {
        if let Some(app) = aliases.iter().find_map(|name| {
            apps.iter().find(|app| {
                (app.name.eq_ignore_ascii_case(name) || app.name.to_lowercase() == *name)
                    && target_exists(&app.target)
            })
        }) && !ids.contains(&app.id)
        {
            ids.push(app.id.clone());
        }
    }
    // A conservative first-run selection on a minimal Windows profile; don't
    // fill spare spots with administration/recovery apps just to fill the grid.
    ids.truncate(crate::prefs::MAX_PINS);
    ids
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::Target;
    fn app(name: &str, id: &str) -> Entry {
        Entry {
            id: id.into(),
            name: name.into(),
            target: Target::Shortcut("testing.lnk".into()),
            aliases: vec![],
        }
    }
    #[test]
    fn only_real_installed_apps_appear_as_pins_or_history() {
        let mut items = [
            app("Калькулятор", "calc"),
            app("Firefox", "fire"),
            app("Неизвестный ярлык", "other"),
        ];
        items[0].aliases.push("older".into());
        assert_eq!(suggestions(&items, |_| true), ["calc", "fire"]);
        assert!(suggestions(&items, |_| false).is_empty());
        assert_eq!(
            indices_for_ids(
                &items,
                &[
                    "missing".into(),
                    "older".into(),
                    "calc".into(),
                    "fire".into()
                ]
            ),
            [0, 1]
        );
        assert_eq!(Category::from_entry(&items[0]), Category::Tools);
        assert_eq!(Category::from_entry(&items[1]), Category::Internet);
        assert_eq!(Category::from_entry(&items[2]), Category::Other);
    }
}
