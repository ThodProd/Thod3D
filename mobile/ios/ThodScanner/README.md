# ThodScanner iOS

ThodScanner строит полигональную сетку на iPhone или iPad с LiDAR. При сканировании приложение показывает цветной предпросмотр и сохраняет модель в GLB со встроенной текстурой. QR-код используется при передаче выбранной модели в редактор Thod3D.

## Swift и xtool в WSL

Сборка клиента проверена со Swift 6.4.3 и xtool 2.0.0-beta.2. На этом ПК бета доступна как `xtool-beta` в `~/.local/bin` в дистрибутиве `Unsloth-engines-2922f5bd`. В PowerShell откройте его командой `wsl -d Unsloth-engines-2922f5bd`. Для новой машины следуйте [инструкции xtool для Linux и Windows](https://xtool.sh/documentation/xtool/installation-linux/).

1. Скачайте [Xcode 27.1 в формате XIP](https://developer.apple.com/download/all/?q=Xcode%2027.1) через Apple Account. Архив можно оставить на диске Windows.
2. Установите SDK в WSL. Сборку без подписи можно выполнить сразу после установки SDK.

```bash
if [ -f ~/.local/share/swiftly/env.sh ]; then
    source ~/.local/share/swiftly/env.sh
fi
export PATH="$HOME/.local/bin:$PATH"
swift --version
xtool-beta --version
xtool-beta sdk install /mnt/c/Users/Thod/Downloads/Xcode_27.1.xip --slim
xtool-beta sdk status
```

Команда `sdk status` должна показать `Darwin SDK is installed`. Для подписи войдите через `xtool-beta auth login`. Используйте вариант Password для бесплатного Apple Account или API Key для подходящей команды Apple Developer Program. Данные для входа и код 2FA вводите в терминале.

## USB и запуск на iPhone

На этом ПК USB/IP уже установлен. Если iPhone отсоединился, оставьте терминал WSL открытым, разблокируйте телефон и найдите его BUSID командой `usbipd list` в PowerShell. Если в списке указано `Not shared`, один раз выполните `usbipd bind --busid <BUSID>` в PowerShell от администратора. Затем выполните `usbipd attach --wsl --busid <BUSID>` в обычном PowerShell. Подробности есть в [инструкции Microsoft по USB в WSL](https://learn.microsoft.com/en-us/windows/wsl/connect-usb).

В WSL выполните:

```bash
cd /mnt/d/Projects/ThodPROD/projects/Thod3D/mobile/ios/ThodScanner
XTOOL_BIN=xtool-beta bash probe.sh build
XTOOL_BIN=xtool-beta bash probe.sh install
```

`install` собирает, подписывает и устанавливает приложение через `xtool dev run --usb`. При запросе сопряжения нажмите «Доверять» и введите код на iPhone. Если появится требование включить режим разработчика, откройте «Настройки → Конфиденциальность и безопасность → Режим разработчика», перезагрузите iPhone, подтвердите включение и повторите установку. При предупреждении о недоверенном разработчике подтвердите профиль в «Настройки → Основные → VPN и управление устройством». См. [первый запуск в xtool](https://xtool.sh/tutorials/xtool/first-app/) и [режим разработчика](https://developer.apple.com/documentation/xcode/enabling-developer-mode-on-a-device).

## Сканирование и передача модели

1. Выберите размер области захвата, нажмите **Начать сканирование** и наведите прицел на предмет с расстояния 30–200 см. Медленно обойдите его. Цветной предпросмотр и каркас поверх камеры обновляются примерно каждые 650 мс. Кнопка с решёткой в правом верхнем углу скрывает каркас. Перед съёмкой выберите «Высокая», чтобы после остановки программа разделила крупные грани и уточнила их форму по глубине LiDAR. Детализация зависит от расстояния и ракурсов.
2. Нажмите **Стоп**, дождитесь текстуры и поверните модель. Нажмите **Сохранить модель** и введите имя. В **Моих моделях** можно открыть полученный GLB, поделиться им или сохранить копию через «Файлы». Более ранние STL также доступны в библиотеке.
3. Подключите iPhone и ПК к одной локальной сети. Откройте в Thod3D **Модель с iPhone → Принять модель с iPhone**. На телефоне нажмите **В редактор**, выберите сохранённый скан или GLB, STL, OBJ либо PLY из «Файлов» и отсканируйте QR-код. В редакторе можно увеличить код или скопировать ссылку, чтобы вставить её на iPhone. Передаётся один файл до 32 МиБ.
4. Осмотрите полученную модель в Thod3D и нажмите **Добавить на сцену**.

Профиль Apple Personal Team истекает через 7 дней. Для повторной установки пересоберите и подпишите приложение. [Срок действия профиля Apple Personal Team](https://developer.apple.com/help/account/basics/about-your-developer-account/)
