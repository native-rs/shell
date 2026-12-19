"""Add bounds-only test instrumentation. Does not dispatch input or implement routes."""
from pathlib import Path
p = Path('vendor/native-ui/src/gpui_kit/controls.rs')
s = p.read_text(encoding='utf-8')
point = '    let mut element = painted(div().id(id), rest, &theme)'
assert s.count(point) == 1
s = s.replace(point, '''    let action_name = id.to_string();
''' + point, 1)
point = '    if off {\n        return element;\n    }'
assert s.count(point) == 1
s = s.replace(point, '''    if matches!(action_name.as_str(), "route-settings" | "back-from-routes" | "run-native"
        | "run-windows" | "open-windows-run" | "open-run" | "documents" | "folders-path" | "folders-windows")
        && let Some(root) = std::env::var_os("NATIVE_SHELL_ACTION_QA")
    {
        let file = std::path::Path::new(&root).join(format!("{action_name}.bounds"));
        element = element.relative().child(canvas(|_, _, _| (), move |area, _, w, _| {
            let scale = w.scale_factor();
            let x = f32::from(area.origin.x + area.size.width / 2.) * scale;
            let y = f32::from(area.origin.y + area.size.height / 2.) * scale;
            let _ = std::fs::write(&file, format!("{} {} {}", x.round() as i32, y.round() as i32, !off));
        }).absolute().top_0().left_0().size_full());
    }
''' + point)
p.write_text(s, encoding='utf-8')
