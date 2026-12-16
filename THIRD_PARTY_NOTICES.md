# Источники и лицензии

- Визуальный стиль и знак native. берутся из проекта [native-rs/design](https://github.com/native-rs/design). Знак в `assets/native-mark.svg` — без подложки, использован для кнопки запуска.
- Общие виджеты и токены: [native-rs/sdk, native-ui 1.0.0](https://github.com/native-rs/sdk/tree/ccadc6fbf1c8bf033fbdd33ab2f62f9b6eeed075/crates/native-ui). Протоколы и каталог: [native-contracts, 066ae9e](https://github.com/native-rs/sdk/tree/066ae9e2d589933ac1534787842211350eadc620/crates/native-contracts). Вендорные исходники и их `SOURCE` сохранены.
- [GPUI](https://github.com/zed-industries/gpui), включая фрагменты примера текстового ввода в native-ui: Apache License 2.0. Копии текста лицензии: [gpui-apache.txt](assets/gpui-apache.txt) и файл `INPUT-LICENSE` в native-ui.
- Значки Fluent UI System Icons: Microsoft, [MIT](vendor/native-ui/icons/LICENSE). Шрифт Inter: [SIL Open Font License](vendor/native-ui/assets/fonts/OFL.txt).
- Принцип разделения Shell и Path сверялся с [Path 0.3.71](https://github.com/native-rs/path/tree/bca76b55059a0369c0c6dd6f0a9dd89ac57eac62). Из него в этот прототип не переносились RustyFiles, ShellGuard, оконные перехваты, настройки или обновлятор.
- Значок файла и ярлыка в assets/native-mark.ico создан из того же прозрачного native-mark.svg; подложки нет. Общий установщик V3 собирается из проверенного [коммита SDK](https://github.com/native-rs/sdk/tree/464e45acd02f2d439414db23b2709c9f49af5260) с ограничением закрытия программ до собственного сеанса Shell (installer/only-own-session.patch).
