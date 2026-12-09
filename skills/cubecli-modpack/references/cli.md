# Команды cubecli

Справочник по установленной сборке cubecli 0.1.0. Сверяй интерфейс с `cubecli --help` и `cubecli <команда> --help`. `cubecli -V` или `cubecli --version` показывает версию. `cubecli help` показывает общую справку, `cubecli help project tune` — справку ветки. У групп `setup`, `daemon`, `project`, `tools`, `project whitelist`, `project op` и `project saves` выбери указанную в справке подкоманду.

Команды `project` ищут `.cubecli.meta` в текущем каталоге и его родителях. Вызывай их из корня нужного проекта. Для структурированных ответов используй JSON-подкоманды `project tune` или [доступные MCP-инструменты](mcp.md). Для типовых операций выбирай готовые команды ниже, прежде чем писать код.

## Создание и окружение

| Команда | Аргументы и поведение |
| --- | --- |
| `cubecli create [PATH] [--yes] [--core CORE] [--mc-version VERSION] [--from-pack PACK]` | Создаёт проект в существующем пустом каталоге. Без `PATH` берёт текущий. Без `--yes` открывает TUI. `CORE` принимает `vanilla`, `paper`, `purpur`, `fabric`, `forge`, `neoforge`. `--core` и `--mc-version` требуют `--yes` или `--from-pack`. `--from-pack` подразумевает `--yes`, принимает локальный `.cubepack.json`, `.mrpack`, CurseForge ZIP или URL страницы Modrinth, в том числе `/version/<id>`. Явные флаги ядра и версии имеют приоритет над данными пакета. Согласуй основу по [правилам навыка](../SKILL.md#согласуй-основу-сборки). |
| `cubecli doctor` | Диагностика окружения и текущего проекта, если найден. Проверяет Java, Docker, WSL, daemon и состояние сервера. |
| `cubecli setup java` | Выводит найденные JDK и, если Adoptium доступен, предлагаемые версии. |
| `cubecli setup java install <FEATURE>` | Устанавливает Java указанного major-релиза, например `21`, в каталог JDK cubecli. |
| `cubecli setup curseforge [KEY]` | Сохраняет API-ключ в глобальных настройках. Без аргумента запрашивает его скрытым вводом. `CUBECLI_CURSEFORGE_KEY` имеет приоритет над сохранённым значением. Предпочитай ввод пользователя или уже настроенный секрет окружения. |
| `cubecli mcp --project <PATH> [--allow-write] [--allow server-control]` | Запускает локальный MCP через stdio для существующего проекта. Флаги добавляют инструменты изменения настроек либо активации datapack. Все методы и схемы см. в [справочнике MCP](mcp.md). |

## Сервер, игроки и обслуживание

| Команда | Аргументы и поведение |
| --- | --- |
| `cubecli project status` | Показывает ядро, версию, порты, состояние процесса и RCON, когда сервер запущен. |
| `cubecli project start` | Запускает сервер через заданный backend. При необходимости подготавливает ядро. Требует согласия с EULA. |
| `cubecli project stop` | Останавливает сервер и учитывает ручную остановку в политике daemon. |
| `cubecli project restart` | Перезапускает сервер через его backend. После изменения стартовых настроек запланируй перезапуск. |
| `cubecli project logs [-n N] [-f]` | Показывает последние `N` строк, по умолчанию 50. Синонимы `--lines` и `--follow`. Для разовой проверки используй конечный вывод. |
| `cubecli project console` | Консоль Minecraft по RCON. Принимает команды по строкам через stdin. `/exit`, `/quit` или EOF закрывают консоль. Проверяй ответы Minecraft, потому что отдельная команда может вернуть ошибку без завершения CLI с ошибкой. |
| `cubecli project compose` | Экспортирует или обновляет `compose.yaml`. При доступном Docker проверяет файл через `docker compose config`. Для переключения на Docker отдельно выполни `cubecli project config backend=compose`. |
| `cubecli project upgrade [--check] [--mc-version VERSION]` | Обновляет ядро. `--check` проверяет обновление без установки. `--mc-version` задаёт целевую версию Minecraft. Перед переходом сверяй доступность всех модов и совместимость мира. |
| `cubecli project config [KEY[=VALUE]]` | Показывает, читает или меняет [параметры проекта](#все-ключи-project-config). |
| `cubecli project whitelist list` | Показывает whitelist. |
| `cubecli project whitelist add <NAMES>...` | Добавляет одного или нескольких игроков. |
| `cubecli project whitelist remove [NAMES]...` | Удаляет указанных игроков из whitelist. |
| `cubecli project op list` | Показывает список операторов. |
| `cubecli project op add <NAMES>...` | Выдаёт указанные права оператора. |
| `cubecli project op remove [NAMES]...` | Снимает операторские права у указанных игроков. |
| `cubecli project saves backup` | Создаёт резервную копию мира. Для запущенного сервера использует RCON для сброса сохранений на диск. |
| `cubecli project saves list` | Показывает архивы и ID резервных копий. |
| `cubecli project saves restore [ID] [--yes]` | Восстанавливает выбранный мир. Без ID открывает TUI выбора. `--yes` автоматически создаёт страховочную копию, если текущий мир существует. Выбирай точный ID и останавливай сервер перед согласованным восстановлением. |
| `cubecli daemon status` | Показывает установку пользовательского сервиса и heartbeat. |
| `cubecli daemon install` | Устанавливает и запускает пользовательский сервис daemon на поддерживаемой платформе. |
| `cubecli daemon uninstall` | Останавливает и удаляет сервис daemon. |
| `cubecli daemon run [--interval SECONDS]` | Запускает daemon в foreground, по умолчанию с интервалом 30 секунд. |

Whitelist и op работают через RCON на поднятом сервере. Для офлайн-режима поддерживаются файлы списка и разрешение ников через Mojang.

## Аддоны и форматы паков

| Команда | Аргументы и поведение |
| --- | --- |
| `cubecli project install [ADDON] [--source SOURCE]` | Устанавливает `mod:slug[@version]`, `plugin:slug[@version]`, `datapack:slug[@version]` или `server-resource-pack:slug[@version]`. Источник `modrinth` или `curseforge`. Без `ADDON` открывает TUI поиска. Зависимости могут потребовать подтверждение в терминале. |
| `cubecli project addon-list [--outdated]` | Показывает установленные дополнения. `--outdated` запрашивает у провайдеров сведения об обновлениях. |
| `cubecli project uninstall <SLUG>` | Убирает указанное дополнение из проекта по slug. |
| `cubecli project export-modlist [--base64] [-o FILE] [--server-only] [--mod-source SOURCE]` | Экспортирует установленный список модов из проекта. `--output` сохраняет результат в файл, иначе используется stdout. `--base64` кодирует результат. `--server-only` обращается к провайдерам, чтобы отфильтровать клиентские позиции. `--mod-source` выбирает источник для такой проверки. |
| `cubecli project import-modlist [INPUT] [-i] [--base64]` | Требует `INPUT`: строку модлиста, либо путь к файлу при `-i` или `--input-file`. `--base64` декодирует вход. Провайдер берётся из заголовка модлиста или настройки проекта. Сверяй итоговые версии с исходными пинами. |
| `cubecli project export-modpack [-o FILE] [--format own\|mrpack]` | Экспортирует пакет установленных модов. По умолчанию `own` и имя `<slug>.cubepack.json`. Для `mrpack` по умолчанию `<slug>.mrpack`. Синоним `-o` — `--output`. Проверки полноценного релиза описаны в [экспорте](export.md). |
| `cubecli project import-modpack <PACK> [--dry-run]` | Импортирует моды и overrides в текущий проект с его ядром и версией. Поддерживает те же входы, что `create --from-pack`. `--dry-run` показывает состав без установки и записи в проект. Для URL загрузка исходного пакета всё равно может потребоваться. |
| `cubecli tools export-modlist [--base64] [-o FILE] [--server-only] [--mod-source SOURCE]` | Опознаёт JAR из чужой сборки в каталоге `mods/` или текущем каталоге. `--mod-source` выбирает провайдера опознания, по умолчанию Modrinth. `-o` или `--output` пишет файл, `--base64` кодирует, `--server-only` фильтрует клиентское. Проверь секцию неопознанных файлов. |

## Все ключи project config

`cubecli project config` выводит список. `cubecli project config <KEY>` читает значение. `cubecli project config "KEY=VALUE"` записывает. Используй кавычки для значения с пробелами, например cron.

| Ключ | Значение и область применения |
| --- | --- |
| `addon-source` | `modrinth` или `curseforge`. Провайдер по умолчанию. |
| `addon-autocheck` | Булево. Проверка обновлений daemon. |
| `addon-autoupgrade` | Slug через запятую. Пустое значение очищает список автообновления. |
| `auto-backup` | Булево. Плановые резервные копии. |
| `auto-backup-rule` | Cron или интервал, например `6h`, `1d6h`, `30m`, `15s`. |
| `auto-backup-limit` | Целое от 1. Число сохраняемых автоматических копий. |
| `port` | Игровой порт от 1 до 65535. |
| `rcon-port` | Порт RCON от 1 до 65535, отличный от игрового. Меняется для нового запуска сервера. |
| `pvp` | Булево. Правила PvP сервера. |
| `restart-policy` | `manual-only`, `unless-stopped` или `cron`. |
| `restart-cron` | Cron-выражение для политики `cron`. |
| `eula` | Булево. Устанавливай `true` по подтверждённому согласию с EULA. |
| `backend` | `native` или `compose`. |
| `max-heap` | Размер JVM heap, например `4G`. Пустое значение возвращает настройки ядра по умолчанию. |

Булевы значения в CLI удобно передавать как `true` или `false`. Для параметров самого сервера и модов, отсутствующих в этом списке, см. [тюнинг](tuning.md).

## Тюнинг

| Команда | Аргументы и поведение |
| --- | --- |
| `cubecli project tune [-i FILE]` | Открывает редактор. `-i` или `--input` загружает JSON-черновик. |
| `cubecli project tune inspect [ID] [-q QUERY] [--path GROUP] [--offset N] [--limit N] [--json]` | Читает запись по ID или каталог. `-q` и `--query` ищут по имени и полям, например `type:recipe output:minecraft:iron_ingot`. Повторяй `--path` для уровней групп. `--offset` и `--limit` задают страницу. |
| `cubecli project tune compare -i INPUT [--json]` | Сравнивает записи или варианты сценария. |
| `cubecli project tune validate -i INPUT [--json]` | Валидирует запись, план или сценарий. |
| `cubecli project tune plan -i INPUT [--json]` | Строит diff и выдаёт `plan_id` без применения. |
| `cubecli project tune apply -i INPUT --plan-id ID [--json]` | Применяет просмотренный запрос на остановленном сервере. Передай тот же запрос и его `plan_id`. |
| `cubecli project tune rollback <COMMIT_ID> [--json]` | Откатывает транзакцию после остановки сервера. |
| `cubecli project tune activate <COMMIT_ID> [--json]` | Запрашивает активацию datapack или возвращает статус ожидания старта либо необходимости перезапуска. |

У подкоманд с `-i` и `--input` аргументом служит путь к файлу, а `-i -` читает stdin. Эта сборка выводит JSON у всех подкоманд тюнинга, флаг `--json` также принимается. Смотри поля `diagnostics` или `status` даже при нулевом коде выхода. Формы запросов и ответов общие с [MCP](mcp.md#формы-запросов-тюнинга).
