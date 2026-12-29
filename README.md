# qwen-code-rs

[Русский](#русский) · [English](#english)

## Русский

### Происхождение проекта

`qwen-code-rs` — автономный Rust-порт (форк) проекта **[Qwen Code](https://github.com/QwenLM/qwen-code)** (организация QwenLM, лицензия Apache-2.0). Оригинальный TypeScript-репозиторий Qwen Code использовался как эталон поведения и источник контрактов; исходный README сохранён в [`QWENREADME.md`](./QWENREADME.md), лицензия и уведомления — в [`LICENSE`](./LICENSE) и [`NOTICE`](./NOTICE).

Сам Qwen Code исторически основан на [Google Gemini CLI](https://github.com/google-gemini/gemini-cli) v0.8.2; `qwen-code-rs` является форком именно Qwen Code, а не Gemini CLI.

### Требования

- Rust **1.99.1** — закреплён в `rust-toolchain.toml`; минимальная поддерживаемая версия (MSRV) — Rust **1.88**.
- Компоненты `rustfmt` и `clippy` (устанавливаются через `rustup component add rustfmt clippy`).
- Для Docker: Docker Engine 26+ и Docker Compose v2.
- Для Helm: Helm 3.17+ и Kubernetes 1.25+.
- Для сборки нужен доступ к crates.io; для работы агента — HTTPS-доступ к настроенному LLM/embeddings-эндпоинту.

### Сборка из исходников

```bash
rustup show
cargo build --release --locked -p qwen-cli --bin qwen
./target/release/qwen --version
```

В Windows бинарник находится в `target\release\qwen.exe`.

Проверка качества и безопасности:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --locked
cargo test --workspace --doc --locked
cargo deny check
cargo audit
```

Для проверок supply chain при необходимости установите инструменты:

```bash
cargo install cargo-deny cargo-audit --locked
```

### Настройка и запуск

Эндпоинты не захардкожены в коде. Скопируйте пример конфигурации в пользовательский каталог:

```bash
mkdir -p ~/.qwen
cp config/settings.example.json ~/.qwen/settings.json
chmod 600 ~/.qwen/settings.json
```

В `config/settings.example.json` указаны chat-эндпоинт `https://llm.example.com/v1/` и отдельный `embeddingsBaseUrl`. Для подключения других сервисов измените:

- `providers.default.baseUrl` — эндпоинт chat completions (`POST <baseUrl>/chat/completions`);
- `providers.default.embeddingsBaseUrl` — отдельный эндпоинт embeddings (`POST <embeddingsBaseUrl>/embeddings`); если не задан, используется `baseUrl`;
- `providers.default.embeddingsModel` — модель embeddings;
- `providers.default.model` — модель chat.

Ключи API не храните в репозитории. Их можно задать через `qwen auth set-key default` или переменные окружения:

```bash
export DEFAULT_API_KEY="..."          # или QWEN_API_KEY / OPENAI_API_KEY
export QWEN_EMBEDDINGS_API_KEY="..."  # необязательный отдельный ключ embeddings
```

Переменные для переопределения эндпоинтов: `QWEN_BASE_URL` / `OPENAI_BASE_URL`, `QWEN_EMBEDDINGS_BASE_URL`, `QWEN_EMBEDDINGS_MODEL`, `QWEN_EMBEDDINGS_API_KEY`.

Запуск собранного бинарника:

```bash
# одноразовый headless-запрос
./target/release/qwen --output-format text --prompt "Привет"

# интерактивный полноэкранный TUI (в TTY) / построчный REPL (без TTY)
./target/release/qwen

# запуск через Cargo
cargo run --release --locked -p qwen-cli -- --output-format text --prompt "Привет"
```

Приватные/loopback-эндпоинты и HTTP отклоняются по умолчанию; для локальной разработки их можно явно разрешить через `allowPrivateEndpoints` / `allowInsecureLocalhost`.

### Интерактивный терминальный интерфейс

Если stdin и stdout являются терминалами, `qwen` запускает полноэкранный интерфейс на Ratatui (чистый Rust): палитры Qwen Dark/Light, логотип и приветственная карточка, многострочный ввод, подсказки slash-команд, глифы транскрипта, статусная строка с контекстной шкалой, диалоги помощи и подтверждения инструментов. Тема выбирается через `ui.theme` (`dark`/`light`) или командой `/theme`, баннер скрывается через `ui.hideBanner`. Без TTY сохраняются построчный REPL и headless-режимы (`-p`, JSON/stream-json, ACP).

Клавиши: Enter — отправить; Ctrl+J/Alt+Enter/Shift+Enter — новая строка; Up/Down — подсказки или история; Tab — принять подсказку; PageUp/PageDown — прокрутка; Esc — отмена/закрытие; Ctrl+X — открыть черновик в `$VISUAL`/`$EDITOR` (или найденном стандартном редакторе) через приватный временный файл без shell с повторной санитизацией текста; Shift+Tab — переключение режима разрешений в доверенном рабочем каталоге; Ctrl+Y — переключить YOLO, если не запрещено `security.disableYoloMode`; Ctrl+L — очистить экран; Ctrl+C — выход. В окне подтверждения инструмента: Up/Down или `j`/`k` — выбор, `1`–`4` — прямой выбор, Enter — подтвердить, Esc — отклонить; вариант 3 отправляет отказ с комментарием модели. Текст модели и инструментов очищается перед выводом, подтверждения работают по принципу fail-closed.

### Планировщик задач

`qwen cron add <schedule> <prompt>` сохраняет задачи в `<config_dir>/scheduled_tasks.json`. Поддерживаются `@every N(s|m|h)` (минимум 60 секунд) и стандартные 5-польные cron-выражения (`минута час день-месяца месяц день-недели`) с `*`, шагами, диапазонами, списками и воскресеньем как `7`; точное время следующего запуска вычисляется в локальном часовом поясе, а `cron list`/`add` показывают человекочитаемое описание вроде `Every 5 minutes` или `Every day at 9:00 AM`. Команды `qwen cron list`, `qwen cron remove <id>` и `qwen cron tick` (однократный запуск просроченных задач для внешнего таймера) управляют задачами. Запуски используют headless-подтверждения fail-closed.

### Docker Compose

```bash
docker compose build
docker compose run --rm qwen --output-format text --prompt "hello"
docker compose run --rm qwen   # интерактивный TUI/REPL
```

Переопределение эндпоинтов и ключей через окружение:

```bash
QWEN_BASE_URL=https://llm.example/v1 \
QWEN_EMBEDDINGS_BASE_URL=https://embed.example/v1 \
QWEN_EMBEDDINGS_MODEL=embed-1 \
QWEN_EMBEDDINGS_API_KEY=... \
QWEN_API_KEY=... \
docker compose run --rm qwen --prompt "hello"
```

Образ называется `qwen-code-rust:local`, запускается от непривилегированного пользователя `10001` с read-only rootfs. Шаблон `config/settings.example.json` при первом запуске копируется в приватный volume настроек.

Прямая сборка и запуск без Compose:

```bash
docker build -t qwen-code-rust:local .
docker run --rm --read-only --tmpfs /tmp qwen-code-rust:local --version
```

### Helm chart

Chart находится в `deploy/helm/qwen-code/`:

```bash
helm upgrade --install qwen ./deploy/helm/qwen-code \
  --set image.repository=qwen-code-rust \
  --set image.tag=local \
  --set config.settings.providers.default.baseUrl=https://llm.example/v1 \
  --set config.settings.providers.default.embeddingsBaseUrl=https://embed.example/v1 \
  --set secrets.existingSecret=qwen-secrets
```

Секрет `qwen-secrets` должен содержать ключи `QWEN_API_KEY` и/или `QWEN_EMBEDDINGS_API_KEY`. Chart разворачивает non-root Deployment с read-only rootfs, ConfigMap с шаблоном настроек и опциональными PVC. Эндпоинты задаются в `config.settings`, а не в коде приложения.

### Документация и безопасность

- `QWENREADME.md` — оригинальный README проекта Qwen Code.
- `docs/parity.md` — матрица паритета с TypeScript-версией и перечень отложенных возможностей.
- `docs/adr/` — архитектурные решения и обоснования отклонений.
- `supply-chain/README.md` — политика зависимостей и результаты аудита.
- `AGENTS.md` — требования к разработке, безопасности и качеству.

Текущая проверка supply chain: `cargo audit` не находит уязвимостей, `cargo deny check` проходит по advisories/bans/licenses/sources. Используются rustls (без OpenSSL), редактирование секретов в логах и `qwen config show`, санитизация терминального вывода и запрет `unsafe`/`unwrap`/`panic!` в production-коде.

---

## English

### Project origin

`qwen-code-rs` is a standalone Rust port (fork) of **[Qwen Code](https://github.com/QwenLM/qwen-code)** (QwenLM organization, Apache-2.0 license). The original TypeScript Qwen Code repository was used as the behavioral oracle and contract source; its original README is preserved as [`QWENREADME.md`](./QWENREADME.md), with license and notices in [`LICENSE`](./LICENSE) and [`NOTICE`](./NOTICE).

Qwen Code itself was originally based on [Google Gemini CLI](https://github.com/google-gemini/gemini-cli) v0.8.2; `qwen-code-rs` is a fork of Qwen Code, not of Gemini CLI.

### Requirements

- Rust **1.99.1**, pinned by `rust-toolchain.toml`; minimum supported Rust version (MSRV) is **1.88**.
- `rustfmt` and `clippy` components (`rustup component add rustfmt clippy`).
- Docker Engine 26+ and Docker Compose v2 for containers.
- Helm 3.17+ and Kubernetes 1.25+ for the chart.
- crates.io access for building; HTTPS access to the configured LLM/embeddings endpoint for running the agent.

### Build from source

```bash
rustup show
cargo build --release --locked -p qwen-cli --bin qwen
./target/release/qwen --version
```

On Windows the binary is `target\release\qwen.exe`.

Quality and security gates:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --locked
cargo test --workspace --doc --locked
cargo deny check
cargo audit
```

Install the supply-chain tools if needed:

```bash
cargo install cargo-deny cargo-audit --locked
```

### Configuration and run

Endpoints are never hardcoded in the application. Copy the example settings into the user config directory:

```bash
mkdir -p ~/.qwen
cp config/settings.example.json ~/.qwen/settings.json
chmod 600 ~/.qwen/settings.json
```

`config/settings.example.json` configures the chat endpoint `https://llm.example.com/v1/` and a separate `embeddingsBaseUrl`. To use different services, edit:

- `providers.default.baseUrl` — chat completions endpoint (`POST <baseUrl>/chat/completions`);
- `providers.default.embeddingsBaseUrl` — separate embeddings endpoint (`POST <embeddingsBaseUrl>/embeddings`), falling back to `baseUrl` when omitted;
- `providers.default.embeddingsModel` — embeddings model;
- `providers.default.model` — chat model.

Do not commit API keys. Provide them with `qwen auth set-key default` or environment variables:

```bash
export DEFAULT_API_KEY="..."          # or QWEN_API_KEY / OPENAI_API_KEY
export QWEN_EMBEDDINGS_API_KEY="..."  # optional separate embeddings key
```

Endpoint override environment variables: `QWEN_BASE_URL` / `OPENAI_BASE_URL`, `QWEN_EMBEDDINGS_BASE_URL`, `QWEN_EMBEDDINGS_MODEL`, `QWEN_EMBEDDINGS_API_KEY`.

Run the compiled binary:

```bash
# one-shot headless request
./target/release/qwen --output-format text --prompt "hello"

# interactive full-screen TUI (on a TTY) / line REPL (non-TTY)
./target/release/qwen

# run through Cargo
cargo run --release --locked -p qwen-cli -- --output-format text --prompt "hello"
```

Private/loopback endpoints and plain HTTP are rejected by default; local development can explicitly opt in with `allowPrivateEndpoints` / `allowInsecureLocalhost`.

### Interactive terminal UI

When stdin and stdout are terminals, `qwen` starts the full-screen pure-Rust Ratatui interface: Qwen Dark/Light palettes, logo and welcome card, multiline composer, slash-command suggestions, transcript glyphs, status line with context bar, help dialog, and tool-confirmation modal. `ui.theme` selects `dark`/`light` (or `/theme`), and `ui.hideBanner` hides the welcome header. Non-TTY invocations keep the line REPL and headless modes (`-p`, JSON/stream-json, ACP) unchanged.

Keys: Enter sends; Ctrl+J/Alt+Enter/Shift+Enter insert a newline; Up/Down cycle suggestions or history; Tab accepts a suggestion; PageUp/PageDown scroll; Esc cancels/closes; Ctrl+X opens the composer draft in `$VISUAL`/`$EDITOR` (or a probed common editor) using a private temp file without a shell and reloads sanitized text; Shift+Tab cycles permission modes in a trusted workspace; Ctrl+Y toggles YOLO unless `security.disableYoloMode` is set; Ctrl+L clears the screen; Ctrl+C quits. In the approval modal: Up/Down or `j`/`k` select, `1`–`4` choose directly, Enter confirms, Esc denies, and option 3 sends rejection feedback to the model. Model and tool text is sanitized before rendering and approvals fail closed.

### Scheduled tasks

`qwen cron add <schedule> <prompt>` persists tasks in `<config_dir>/scheduled_tasks.json`. Schedules support `@every N(s|m|h)` (minimum 60 seconds) and standard five-field cron expressions (`minute hour day-of-month month day-of-week`) with wildcards, steps, ranges, lists, and Sunday-as-7; exact next-run times are computed in the local timezone, and `cron list`/`add` show a human-readable description such as `Every 5 minutes` or `Every day at 9:00 AM`. `qwen cron list`, `qwen cron remove <id>`, and `qwen cron tick` (execute due tasks once, suitable for an external timer) manage them. Runs use headless fail-closed approvals.

### Docker Compose

```bash
docker compose build
docker compose run --rm qwen --output-format text --prompt "hello"
docker compose run --rm qwen   # interactive TUI/REPL
```

Override endpoints and keys through the environment:

```bash
QWEN_BASE_URL=https://llm.example/v1 \
QWEN_EMBEDDINGS_BASE_URL=https://embed.example/v1 \
QWEN_EMBEDDINGS_MODEL=embed-1 \
QWEN_EMBEDDINGS_API_KEY=... \
QWEN_API_KEY=... \
docker compose run --rm qwen --prompt "hello"
```

The image is `qwen-code-rust:local`, runs as unprivileged user `10001` with a read-only root filesystem, and seeds `config/settings.example.json` into a private config volume on first start.

Build and run directly without Compose:

```bash
docker build -t qwen-code-rust:local .
docker run --rm --read-only --tmpfs /tmp qwen-code-rust:local --version
```

### Helm chart

The chart lives in `deploy/helm/qwen-code/`:

```bash
helm upgrade --install qwen ./deploy/helm/qwen-code \
  --set image.repository=qwen-code-rust \
  --set image.tag=local \
  --set config.settings.providers.default.baseUrl=https://llm.example/v1 \
  --set config.settings.providers.default.embeddingsBaseUrl=https://embed.example/v1 \
  --set secrets.existingSecret=qwen-secrets
```

The `qwen-secrets` Secret should contain `QWEN_API_KEY` and/or `QWEN_EMBEDDINGS_API_KEY`. The chart renders a non-root Deployment with a read-only rootfs, a ConfigMap settings template, and optional PVCs. Chat and embeddings endpoints come from `config.settings`, not application code.

### Documentation and security

- `QWENREADME.md` — original Qwen Code README.
- `docs/parity.md` — TypeScript parity matrix and deferred features.
- `docs/adr/` — architecture decisions and documented deviations.
- `supply-chain/README.md` — dependency policy and audit baseline.
- `AGENTS.md` — development, security, and quality requirements.

Current supply-chain status: `cargo audit` reports no vulnerabilities and `cargo deny check` passes advisories/bans/licenses/sources. The project uses rustls (no OpenSSL), redacts secrets from logs and `qwen config show`, sanitizes terminal output, and forbids `unsafe`/`unwrap`/`panic!` in production code.
