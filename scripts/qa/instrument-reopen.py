"""QA runner only. Neither resulting binary is a release asset."""
from pathlib import Path
import sys

path = Path(sys.argv[1]) / 'src/ui.rs'
mode = sys.argv[2]
s = path.read_text(encoding='utf-8')
find = 'struct StartPanel {\n'
s = s.replace(find, find + '''    qa_start: std::time::Instant,
    qa_n: usize,
    qa_first: bool,
''', 1)
a = s.index('impl StartPanel {')
b = s.index('    fn new(w: &mut Window, cx: &mut Context<Self>) -> Self {\n', a)
i = s.index('\n', b) + 1
s = s[:i] + '''        static OPEN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let qa_n = OPEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let qa_start = std::time::Instant::now();
''' + s[i:]
if mode == 'base':
    assert s.count('let v = Self::empty(w, cx);') == 1
    s = s.replace('let v = Self::empty(w, cx);', '''let mut v = Self::empty(w, cx);
        v.qa_n = qa_n;
        v.qa_start = qa_start;''', 1)
    s = s.replace('''            data: None,
            query,''', '''            qa_start: std::time::Instant::now(), qa_n: 0, qa_first: false,
            data: None,
            query,''', 1)
else:
    s = s.replace('''            data: None,
            catalog,''', '''            qa_start, qa_n, qa_first: false,
            data: None,
            catalog,''', 1)
    find = '            let data = Arc::new(Scan::run());'
    assert s.count(find) == 1
    s = s.replace(find, '''            if let Some(dir) = std::env::var_os("NATIVE_SHELL_QA_VIS") {
                let hold = std::path::Path::new(&dir).join("hold-refresh");
                let deadline = Instant::now() + Duration::from_secs(12);
                while hold.exists() && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
''' + find, 1)
find = '                        this.receive(data.clone());'
if mode == 'candidate':
    assert s.count(find) == 1
    s = s.replace(find, find + '\n                        this.qa_dump("live");', 1)
find = '        let search_active = !self.query_text.trim().is_empty();'
assert s.count(find) == 1
s = s.replace(find, '''        if !self.qa_first && self.data.is_some() {
            self.qa_first = true;
            self.qa_dump("first");
        }
''' + find)
s += '''
impl StartPanel {
    fn qa_dump(&self, stage: &str) {
        let us = self.qa_start.elapsed().as_micros() as u64;
        let Some(dir) = std::env::var_os("NATIVE_SHELL_QA_VIS") else { return };
        let Some(data) = self.data.as_ref() else { return };
        let apps: Vec<_> = data.apps.iter().map(|app| (&app.name, &app.id)).collect();
        let record = serde_json::json!({"us": us, "apps": apps, "pins": data.prefs.pins});
        let dir = std::path::Path::new(&dir);
        let to = dir.join(format!("{}-{}.json", self.qa_n, stage));
        std::fs::write(to, serde_json::to_string(&record).unwrap()).unwrap();
    }
}
'''
assert s.count('qa_first: false') == 1 and s.count('fn qa_dump') == 1
assert 'v.qa_n = qa_n;' in s if mode == 'base' else 'qa_start, qa_n, qa_first: false' in s
path.write_text(s, encoding='utf-8')
