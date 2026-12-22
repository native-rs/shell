# Источники и лицензии

- Визуальный стиль и знак native. берутся из проекта [native-rs/design](https://github.com/native-rs/design). Знак в `assets/native-mark.svg` — без подложки, использован для кнопки запуска.
- Общие виджеты, токены и протоколы: [native-rs/sdk](https://github.com/native-rs/sdk/tree/67d01a2783b73f288c7a04e0262c3ce936ded147/crates). Cargo получает native-ui и native-contracts из этой же ревизии. Цвета и размеры: [Design 2.11](https://github.com/native-rs/design/tree/e488e7f63f20c4ba1b91cd7e6abf94af548e8d39).
- [GPUI](https://github.com/zed-industries/gpui), включая фрагменты примера текстового ввода в native-ui: Apache License 2.0. Копии текста лицензии: [gpui-apache.txt](assets/gpui-apache.txt) и файл `INPUT-LICENSE` в native-ui.
- Значки Fluent UI System Icons: Microsoft, [MIT](assets/licenses/Fluent-LICENSE.txt). Шрифт Inter: [SIL Open Font License](assets/licenses/Inter-OFL.txt).
- Принцип разделения Shell и Path сверялся с [Path 0.3.71](https://github.com/native-rs/path/tree/bca76b55059a0369c0c6dd6f0a9dd89ac57eac62). Из него в этот прототип не переносились RustyFiles, ShellGuard, оконные перехваты, настройки или обновлятор.
- Значок файла и ярлыка в assets/native-mark.ico создан из того же прозрачного native-mark.svg; подложки нет. Общий установщик V3 собирается из проверенного [коммита SDK](https://github.com/native-rs/sdk/tree/67d01a2783b73f288c7a04e0262c3ce936ded147) с ограничением закрытия программ до собственного сеанса Shell (installer/only-own-session.patch).
