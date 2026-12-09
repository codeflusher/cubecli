# MCP-инструменты cubecli

Если к агенту подключён `cubecli mcp`, сначала смотри `tools/list` выбранного экземпляра. Сервер открывает существующий проект из `--project`, использует JSON-RPC через stdio и возвращает машинные данные в `structuredContent`. Ошибка вызова приходит с `isError: true`, а ошибки пригодности плана или сценария могут быть частью успешного ответа. Клиент и сервер согласуют версию при `initialize`, затем клиент отправляет `notifications/initialized`. Для проверки соединения доступен `ping`. Каталог читается через `tools/list`, вызовы передаются в `tools/call` как `{ "name": "...", "arguments": { ... } }`.

```json
{
  "command": "/absolute/path/to/cubecli",
  "args": ["mcp", "--project", "/absolute/path/to/server"]
}
```

Запуск по умолчанию открывает 13 инструментов. `--allow-write` добавляет три инструмента записи. `--allow server-control` добавляет только `tuning_activate`. Для установки модов, создания и импорта паков, запуска и остановки, RCON-консоли и остальных доступных операций используй [штатный CLI](cli.md).

## Чтение и диагностика

| Инструмент | Аргументы | Результат |
| --- | --- | --- |
| `project_config_get` | `{ "key": "pvp" }` или `{}` | `settings` с ключами, типами, значениями и описаниями. Без `key` отдаёт все [ключи проекта](cli.md#все-ключи-project-config). |
| `global_config_get` | `{}` | `default_backend`, `daemon_tick_secs`, `addon_check_interval_secs`, `curseforge_configured`. |
| `project_status` | `{}` | `project`, `mc_version`, `core`, `backend`, `runtime`. В `runtime.state` приходит `running`, `stopped` или `unknown`. Для проверки активного порта RCON используй CLI `project status`. |
| `project_logs` | `{ "lines": 50 }` или `{}` | `lines` с последними строками журнала. По умолчанию 50, значение ограничено диапазоном 1–200. |
| `project_addons` | `{}` | `addons` с установленными дополнениями и версиями, записанными в проекте. |
| `project_players` | `{}` | `whitelist` и `operators` из метаданных проекта. |
| `project_backups` | `{}` | `backups` с именем, размером в байтах и временем создания каждой копии. |
| `java_list` | `{}` | `runtimes` с major-версией Java, `home` и `java_bin` для локально найденных JDK. |

## Анализ тюнинга

| Инструмент | Аргументы | Результат |
| --- | --- | --- |
| `tuning_catalog` | `query?`, `path?` как массив сегментов группы, `offset?`, `limit?`. Можно передать `{}`. | Группы, записи, ограничения, сценарии и `base_revision`. Следующую страницу запрашивай по `next_offset`. По умолчанию 50 записей, диапазон 1–200. |
| `tuning_inspect` | `{ "id": "<catalog-id>" }` | `entry`, `base_revision` и `value_from`. Принимает каталожный ID или однозначный ID рецепта. У настройки возвращает `target` и `key`, у рецепта — отпечаток для замены. |
| `tuning_compare` | [Запрос сравнения](#сравнение-и-валидация) с `schema_version: 1`. | Сравнение двух записей или расчёт базового и предлагаемого вариантов сценария. |
| `tuning_validate` | `kind: "entry"` и `id`, либо `kind: "plan"` или `"scenario"` и `request`. | `status` и подробности проверки. Сценарий оценивает предлагаемый вариант. |
| `tuning_plan` | [Запрос изменений](#формы-запросов-тюнинга). | `plan_id`, `base_revision`, `request`, `changes` и `diagnostics`. Сохрани просмотренный запрос для применения. |

## Изменения

| Инструмент | Разрешение | Аргументы и результат |
| --- | --- | --- |
| `project_config_set` | `--allow-write` | `{ "key": "pvp", "value": false }`. Принимает строку, булево или целое число, для `addon-autoupgrade` также массив строк. Возвращает `setting` и `messages`. |
| `tuning_apply` | `--allow-write` | `{ "request": { ... }, "plan_id": "..." }`. На остановленном сервере применяет просмотренный план. Возвращает `commit_id`, `files`, `activation`, `written`. |
| `tuning_rollback` | `--allow-write` | `{ "commit_id": "..." }`. Откатывает изменения на остановленном сервере и возвращает квитанцию отката. |
| `tuning_activate` | `--allow server-control` | `{ "commit_id": "..." }`. Возможные статусы `pending_start`, `restart_required`, `reload_requested`, `reload_unverified`. Ответ на reload сверяй с состоянием datapack и журналом сервера. |

## Формы запросов тюнинга

CLI и MCP используют одну схему. Для планирования передай `{ "schema_version": 1, "operations": [...] }`. Поддерживаются следующие операции.

| `op` | Поля |
| --- | --- |
| `config.set` | `target`, `key` как массив строк, `value` того же типа, что текущее значение. |
| `recipe.upsert` | `id`, `mode` со значением `create` или `replace`, `recipe`. Для замены передавай `expected_fingerprint` из инспекции существующего рецепта. |
| `recipe.remove` | `id` рецепта из управляемого datapack cubecli. |

`recipe` с `kind: "crafting_shapeless"` принимает `ingredients` как массив. `kind: "crafting_shaped"` принимает `pattern` как массив строк и `key` как объект «символ → ингредиент». В обоих форматах ингредиент — `{ "item": "modid:item" }` или `{ "tag": "modid:tag" }`, выход — `result: { "item": "...", "count": 1 }`. Пример плана и границы поддержки см. в [тюнинге](tuning.md#сделай-воспроизводимый-план).

### Сравнение и валидация

Для двух записей передай `{ "schema_version": 1, "left": "<entry-id>", "right": "<entry-id>" }`. `candidate_plan` позволяет учитывать черновик. Для расчёта конверсии передай один из `scenario_id` и `scenario` с `baseline` и `candidate` вида `{ "values": { "parameter": { "value": 220, "unit": "FE/t" } } }`. Пропущенные варианты используют значения сценария. `base_revision` можно передать для проверки актуальности каталога.

Сценарий в поле `scenario` содержит `id`, `source`, `steps`, `demand`. У `source` и `demand` поля `value` и `unit`. Каждый шаг имеет `id`, `input_unit`, `output_unit` и `ratio` с полями `numerator` и `denominator`. Неизвестный коэффициент можно передать как `null`. При известных ограничениях передай `input_limit`, `output_limit` и `limit_parameter`. Встроенный `example:energy_line` можно открыть в каталоге.

Для валидации используй `{ "kind": "entry", "id": "..." }`, `{ "kind": "plan", "request": { ... } }` или `{ "kind": "scenario", "request": { ... } }`. В двух последних случаях содержимое `request` совпадает с аргументами `tuning_plan` или `tuning_compare`.
