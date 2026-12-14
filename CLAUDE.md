# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Project Overview

Ydisks批量转存助手 — a Tauri v2 desktop app for batch-transferring cloud drive shares (夸克/百度/迅雷网盘) and creating short links via a Ydisks backend API.

**Stack:** React 19 + TypeScript + Vite (frontend), Rust + Tokio + SQLite (backend), Tauri v2.

## Common Commands

| Task | Command |
|------|---------|
| Web dev (no Rust) | `npm run dev` — serves on `http://localhost:5178` |
| Desktop dev | `npm run tauri:dev` — builds Rust + launches app window |
| Web build | `npm run build` — runs `tsc && vite build`, outputs to `dist/` |
| Desktop build (macOS app) | `npm run tauri:build -- --bundles app` — builds release `.app` |
| Frontend tests | `npm test` — runs Vitest once (`npm run test:watch` to watch) |
| Backend tests | `cargo test --workspace` (run in `src-tauri/`) — unit + ignored live tests |
| Backend check | `cargo check --workspace` / `cargo build` (run in `src-tauri/`; needs `dist/` from `npm run build` first) |

**Note:** The frontend depends on Tauri APIs (`@tauri-apps/api/core`). Business features only work inside the desktop runtime. Browser dev never persists business data; `localStorage` is reserved for theme preference and one-time legacy migration reads.

## Architecture

### Frontend (`src/`)

- **`src/App.tsx`** (~700 lines) — thin App shell: page routing + modal orchestration + provider-account CRUD handlers (`handleProviderAdd/Login/Check/Clear/Delete`) + confirm-dialog state + account/theme persistence effects. All state-machine logic delegated to hooks. Pure logic lives in `src/lib/`, presentational/interactive components in `src/components/`, pages in `src/pages/`, state domains in `src/hooks/`. Pages receive data + callbacks via props from `App`.
- **`src/lib/`** — pure, tested modules:
  - `constants.ts` — platform keys, labels, status labels, default folder refs, storage keys.
  - `guards.ts` — type guards + judgments (`isProviderKey`, `isActiveQueueStatus`, `providerOfAccountTypeName`, `normalizeStoredProviderAccounts`, …).
  - `parsing.ts` — share-URL detection / access-code extraction / text & CSV resource parsing.
  - `csv.ts` — `buildHistoryCsv` + `csvEscape`.
  - `format.ts` — `formatBackendError` / `extractXunleiReviewState`.
  - `mappers.ts` — `ProviderAccount`↔`RustAccountRow`, `BatchRecord`↔`RustBatchRow`, `HistoryRecord`↔`RustHistoryRow`, `buildTargetsFromBackendAssets`.
  - `engine.ts` — `createProviderAccount` / `buildImportItem` factories only (the batch state machine lives in Rust).
  - `storage.ts` — theme persistence plus one-time readers/cleanup for legacy business data.
  - `transport.ts` — the only module that touches `@tauri-apps/api/*`: `invoke(name,args)` / `listen(event,cb)` over Tauri (`core_invoke_command` for portable commands, named Tauri commands for `NATIVE_COMMANDS`) or HTTP (`POST /api/invoke/{name}` + SSE `/api/events`, selected when the server sets `window.__YDISKS_TRANSPORT__ = 'http'`). Exposes `hasBackend` / `hasNativeUi`.
  - `bridge.ts` — typed `invoke` wrappers + persistence/asset/loading helpers + `isTauriRuntime` / `waitForNextPaint` / `downloadHistoryCsv` / `openLogDir`. Calls the core only through `transport.ts`.
  - `types.ts` — shared interfaces & Rust row types used across lib + components + pages.
- **`src/components/`** — reusable React components (presentational primitives in `ui.tsx` are `React.memo`-wrapped so frequent engine state events don't re-render them when their primitive props are unchanged):
  - `ui.tsx` — primitives (`SectionTitle`, `Field`, `SelectField`, `ThemeModeControl`, `Metric`, `StatusPill`, `TaskPill`, `BatchStatusPill`, `Progress`, `Callout`, `EmptyState` (optional `icon`/`action`), `StatCard`, `Tag`, `FilterBar`, `MasterDetail`, `OptionCard`, `StickyActionBar`, `CapacityBar`, `AccountCard`, `Breadcrumb`).
  - `tables.tsx` — `ImportTable`, `QueueTable`, `BatchLogPanel`, `ResultsTable`.
  - `modals.tsx` — `ConfirmDialog`, `CookiePasteModal`, `XunleiQrModal`, `XunleiPasswordModal`, `FolderPickerModal`, `DirectorySelectField`.
  - `fields.tsx` — `ShortLinkTargets`.
- **`src/pages/`** — page components rendered by `App` via switch on `activePage`:
  - `TasksPage.tsx`, `StatusPage.tsx` (+ inline `BatchMonitorTable`, renders `BatchDetailPage.tsx`), `BatchDetailPage.tsx`, `HistoryPage.tsx`, `SettingsPage.tsx` (+ inline `ProviderAccountsPanel`/`ProviderCard`).
- **`src/hooks/`** — state domains extracted from `App` (each owns its slice of state + effects, coupled domains receive callbacks as params):
  - `useThemeMode.ts` — `themeMode` state + apply/persist effect.
  - `useToast.ts` — `toast` state + auto-dismiss effect (exports `ToastState`).
  - `useApiConnection.ts` — API key / connection status / quota / backend assets (accounts/channels/domains/shortlink targets) + `detectApiKey` / `setApiKeyDraft` / `clearApiKeyImmediately` + startup auto-detect. Takes `setToast`.
  - `useCookieModal.ts` — cookie-paste modal state + open/close/submit. Takes `providerAccounts` + `updateProviderAccount`.
  - `useXunleiLogin.ts` — 迅雷 scan-code + password-login modals (12 states) + 2s scan poll effect. Takes `providerAccounts` + `updateProviderAccount` + `setToast`.
  - `useBatchEngine.ts` — **thin display layer over the Rust engine**: subscribes to `engine-*` events (via `bridge.listenEngineEvents`), pulls a snapshot at startup, turns UI actions into `engine_*` commands, forwards side-effect notices (optimistic quota deduction, quota sync on batch completion, account reload) and keeps the cancel `ConfirmDialog` in the UI. Holds no transfer/short-link/persistence logic. Takes `setToast` + `requestConfirm` + `onBatchCreated` + `deductQuotaLocally` + `syncQuotaFromBackend` + `reloadProviderAccounts` + `availableShortLinks` (exports `ConfirmState`).
- **`src/types.ts`** — core domain types (`ProviderKey`, `TaskStatus`, `QueueItem`, `BatchMonitor`, …).
- **`src/styles.css`** + **`src/styles/`** — global CSS, no CSS-in-JS or Tailwind. `styles.css` is only an `@import` entry (order: `tokens` → `base` → `shell` → `components` → `modals` → `pages`); each selector is defined once, never stacked as "override passes". **Colours live only in `tokens.css`** as semantic tokens (`--color-*`); other files must not write hex colours. Hard rules (guarded by `src/__tests__/tokens.test.ts`): the brand blue (`--color-primary #0094f7`, `-strong #0071e3`, `-hover #005bb5`, `-soft #eaf4ff`) is part of the logo and must not change; dark-mode neutrals (page/surface/border/text) must be pure gray, R=G=B. Legacy aliases (`--brand --muted --line --surface --surface-muted --danger-text --blue --amber …`) are kept for downstream.
- **Shell layout:** `div.app-shell` = icon rail (`aside.sidebar`) + optional `section.context-panel` (only when the current extension page supplies `panel`, adds `.has-panel`) + `main.workspace` (`header.topbar` with title + `p.topbar-subtitle` and the API Key widget, `.content-grid`, `footer.statusbar` with page text from `useStatusBar` and the version from the Vite-injected `__APP_VERSION__`). Below 820px the rail becomes a drawer.
- **`src/lib/__tests__/`** + **`src/__tests__/`** — Vitest suites (pure-logic unit tests + component smoke tests).

**Pages** (rendered inside `App` via switch on `activePage`):
- `TasksPage` — create batch tasks: select provider account, import resources (single/paste/CSV), choose target folder, configure short-link targets, submit. The Ydisks backend account dropdown is filtered by selected cloud-drive type (夸克/百度/迅雷).
- `StatusPage` — monitor running/queued/paused batches; pause/continue/retry/cancel (cancel uses an in-app `ConfirmDialog`, not native `window.confirm`).
- `HistoryPage` — view completed/failed batch history; export CSV via native save dialog (`save_text_file_command`).
- `SettingsPage` — provider account management, API key connection (key persisted after a successful check; clear button removes it), theme toggle, open-log-dir button.

**Key frontend patterns:**
- API key stored under `ydisks.transfer.apiKey.v1` (saved on successful detection; clearable).
- Theme mode stored under `ydisks.transfer.themeMode.v1` (`light`/`dark`/`system`).
- Batches are processed by the **Rust engine** (`ydisks-core::engine`), not the front end: a background task ticks every 1600ms and advances queue items through `pending` → `transferring` → `sharing` → `creating_original` → `creating_shortlink` → `done`. Closing the page does not stop a batch; unfinished batches resume on app start. The UI only renders `engine-state` / `engine-history` events and sends commands.
- Platform-level serialization: only one batch per provider (`quark`/`baidu`/`xunlei`) can be `running` at a time; others queue.
- **Transfer rate-limit (anti-throttling):** the Rust transfer path (`engine::ports::transfer_account_share`, shared with `transfer_share_command`) enforces a configurable interval between transfer initiations per provider (the shared `TransferRateLimiter`, keyed by platform plus `@proxyId` for proxied accounts). Defaults are 4s for each platform and persisted settings are clamped to a 3s minimum. The wait happens inside the transfer call, so no polling retry is needed. The interval carries across batches but resets on app restart.
- **Quota refresh (optimistic + sync):** `useApiConnection` exposes `deductQuotaLocally(count)` and `syncQuotaFromBackend()`. After each short link the engine creates, it emits `engine-short-link-created` and `useBatchEngine` calls `deductQuotaLocally(count)` so the displayed "剩余额度" drops immediately without hitting the backend (which would be too frequent during a batch). When a batch fully completes (archived to history), the engine emits `engine-batch-completed` and the hook calls `syncQuotaFromBackend()` once to reconcile the local optimistic count with the real backend value (corrects cumulative drift). Sync failures are silent (local optimistic value retained).
- **No-API-Key transfer (growth mode):** basic batch transfer does NOT require an API Key — only the drive login. `engine::reducer::needs_backend_registration` returns false when no API Key is stored or the batch has no `ydisksAccountId`; in that case a successful transfer sets the item straight to `done` (skipping `creating_original` / short links) and the batch completes normally. `TasksPage` gates this in UI: when `ydisksAccounts` is empty (no backend), the Ydisks account `SelectField` and `ShortLinkTargets` are disabled and a `Callout` nudges the user to connect for short links; `canSubmit` no longer requires a backend account. Retry avoids duplicate transfers: `reduce_retry_batch`/`reduce_retry_item` (Rust) route items that already have `shareUrl` back to `creating_original` (resume from backend registration) instead of `pending` (re-transfer).
- Rust calls go through typed wrappers in `src/lib/bridge.ts` (not raw `invoke`), each guarded by `isTauriRuntime()` with errors normalized via `formatBackendError()`. `App.tsx` and components import these wrappers rather than calling `invoke` directly.
- Event `provider-login-complete` is listened to for async login completion from popup windows.
- Event `xunlei-review-complete` is listened to by `useXunleiLogin` for automatic resumption after Xunlei secondary verification (creditKey auto-filled → window closed → login retried).

### Backend (`src-tauri/core/src/`)

`src-tauri/` is a Cargo **workspace** with two crates: `core/` (`ydisks-core`, a pure library holding all business modules and no `tauri.conf.json`/`build.rs`) and the Lite app crate (`src-tauri/src/main.rs`, which owns `tauri-build` + `generate_context!()`). All paths below are relative to `src-tauri/core/src/`.

Modular Rust backend. `lib.rs` exposes the assembly API (`builder()`, `setup(app)`, `invoke_handler![..extra]` macro — the single source of the core command list); all `#[tauri::command]` functions live in `commands.rs` as thin wrappers over business modules.

Module layout:
- `registry.rs` — **portable command registry** (Tauri-free): name + camelCase JSON args → handler, `Ctx{state,limiter,engine}`; the single implementation of every command that needs no native window (import, backend, drive/transfer, Xunlei API login, engine, proxies, accounts, settings, persistence). Desktop dispatches via `core_invoke_command`, a server via HTTP.
- `commands.rs` — desktop-only: `core_invoke_command` + commands that need native windows/dialogs (`open_provider_login_window_command`, `open_xunlei_review_window_command`, `close_xunlei_review_window_command`, `capture_provider_login_command`, `save_text_file_command`, `open_log_dir_command`, `open_console_command`).
- `engine/` — **batch transfer engine** (Tauri-free, also in headless builds): `model.rs` (camelCase JSON identical to the persisted `items_json`/`logs_json`), `reducer.rs` (pure state transitions, unit-tested; ports of the former TS `batchReducer`/`engine`), `mod.rs` (`BatchEngine`: tick loop + immediate `drive()` after commands, in-flight guards, checkpointed persistence, atomic archive, quota release; side effects behind the `EnginePorts` trait), `ports.rs` (`StatePorts` production impl + `transfer_account_share`, row↔model mapping). Desktop wiring: `engine::start_desktop` (called from `setup`), `EngineHandle` managed state.
- `events.rs` — `EventSink` trait (desktop → Tauri window events, a server would push SSE); `rt.rs` — runtime-agnostic `spawn`.
- `types.rs` — domain enums/structs (fully documented).
- `error.rs` — `BackendClientError` + `backend_error` / `backend_error_with_details`.
- `config.rs` — URLs, 迅雷 SDK constants, injected JS init scripts.
- `logging.rs` — `tauri-plugin-log` plugin (level fixed at startup: `Info`).
- `http/client.rs` — reqwest singleton + JSON/URL/cookie helpers + HTTP request variants (all requests go through `network::active_client()`).
- `http/network.rs` — account-level egress: `NetworkConfig` (Direct/Proxy), `with_network(cfg, fut)` task-local scope, `active_client()`, `parse_proxy_url` / `mask_proxy_url`. Outside a scope everything is direct (backward compatible). task-local does NOT cross `tokio::spawn`; re-scope at spawn sites.
- `import/parser.rs` — share-URL parsing, access-code extraction, dedupe, quota plan.
- `auth/` — login window orchestration + cookie/token capture (`mod.rs`, `windows.rs`).
- `backend/` — Ydisks console API client (`client.rs`, `assets.rs`, `links.rs`, `reports.rs` thin client for `/reports/{dashboard,links,trend,visit-logs}`; no Tauri commands on purpose — downstream calls it directly).
- `providers/` — 夸克/百度/迅雷 transfer & folder listing (`mod.rs`, `folders.rs`, `baidu.rs`, `quark.rs`, `xunlei/` dir module with `mod.rs` + `util.rs` pure hashing/signing helpers).
- `db/` — SQLite persistence (`mod.rs` `DbState`/`init_db`/`migrate`, `schema.rs` (user_version 3), `models.rs`, `account_repo.rs`, `batch_repo.rs`, `proxy_repo.rs` proxy pool + per-account `network_mode`/`proxy_id`).

**Command domains:**
- Import & quota: `parse_import_text_command`, `parse_import_csv_command`, `build_original_link_payload_command`, `build_short_link_payloads_command`, `preview_quota`.
- Backend API: `fetch_backend_assets_command`, `fetch_backend_quota_command`, `create_backend_links_command`.
- Login: `open_quark_login_window_command`, `capture_quark_login_cookie_command`, `check_quark_cookie_command`, `open_provider_login_window_command`, `open_xunlei_review_window_command`, `start_xunlei_login_command`, `check_xunlei_login_command`, `login_xunlei_password_command`, `capture_provider_login_command`, `check_provider_login_command`.
- Transfer & folders: `list_provider_folders_command`, `transfer_quark_share_command`, `transfer_share_command`.
- Persistence (SQLite): `list_provider_accounts_command`, `upsert_provider_account_command`, `delete_provider_account_command`, `import_legacy_accounts_command`, `save_batch_command`, `load_batches_command`, `delete_batch_command`, `save_history_command`, `load_history_command`.
- Network: `list_proxies_command`, `upsert_proxy_command`, `delete_proxy_command`, `set_account_network_command`, `list_account_networks_command`. Every account-bound command wraps its work in `with_network(db::load_account_network(..), ..)`; a missing proxy record is an error (never a silent direct fallback). Proxy URLs (with passwords) never reach the frontend — only masked. Limiter key: direct keeps the plain platform key, a proxy appends `@<proxyId>`.
- Engine: `engine_snapshot_command`, `engine_create_batch_command`, `engine_pause_batch_command`, `engine_continue_batch_command`, `engine_retry_batch_command`, `engine_retry_item_command`, `engine_cancel_batch_command`, `engine_set_available_short_links_command`; events `engine-state`, `engine-history`, `engine-short-link-created`, `engine-batch-completed`, `engine-accounts-changed`, `engine-error`.
- Utilities: `save_text_file_command` (native save dialog), `open_log_dir_command` (open log dir in file manager).

**Constants:**
- Console API base: `https://console.ydisks.com` (env-overridable via `console_api_base()`).
- Quark login URL: `https://pan.quark.cn/`; Baidu login URL: `https://pan.baidu.com/`.
- Xunlei API base: `https://api-pan.xunlei.com/drive/v1`.

### Tauri Configuration

- `src-tauri/tauri.conf.json` — window size 1360×860, min 1080×720. Production CSP enabled (`default-src 'self'`; Tauri auto-injects nonces/hashes at compile time; dev server origin auto-allowed).
- `src-tauri/capabilities/default.json` — `core:default` + `dialog:allow-save`.
- Dev server port is fixed at `5178` (`vite.config.ts`).

## Lite / Pro extension contract

This repo is the open-source **Lite** edition. A separate private **Pro** repo consumes it as a git submodule and extends it — the dependency is one-way (Pro → Lite); **never put Pro code, stubs or feature flags in this repo.** The extension surface below is a **public API**: keep it backward compatible, or bump it deliberately and tell downstream.

- **Rust:** a downstream binary calls `ydisks_core::builder()` → `.setup(|app| { ydisks_core::setup(app)?; …own init… })` → `.invoke_handler(ydisks_core::invoke_handler![own::cmd, …])` → `.run(generate_context!())`. `setup`/`invoke_handler` can only be set once in Tauri, hence the macro. A downstream app crate must wrap its own account-bound commands in `ydisks_core::http::network::with_network(ydisks_core::db::load_account_network(&app, id).await?, ..)` so Pro traffic uses the account's egress, and use `NetworkConfig::limiter_key(base)` for limiter keys. A downstream app crate must also list `tauri-plugin-dialog` / `tauri-plugin-log` as **direct** dependencies (tauri-build only discovers plugin permissions from direct deps). Downstream data belongs in its own SQLite file, not `ydisks.db` (don't share `user_version`).
- **Frontend:** `<App extensions={…} />` accepts `AppExtensions` (`pages`, `settingsSections`, `globals`, `brand`, `credentials` — `'external'` hides the API Key input/clear UI when the host supplies its own `CredentialSource`, e.g. an account login); `ExtensionPage` also accepts `subtitle` (header description) and `panel` (context panel), and the context exposes `setStatusText` / the `useStatusBar(text)` hook (extension API v1.3, optional additions only); `globals` render on every page inside the context (for persistent listeners / app-wide notices). Extension code calls `useAppContext()` for accounts / batches / `createBatch` / `setToast` / `requestConfirm` / `navigate` / `activePage`, plus `backend` (Ydisks accounts, domains, short-link channels, quota, `deductQuotaLocally` / `syncQuotaFromBackend`, the latter two `useCallback`-stable). `PageKey` is `CorePageKey | string`. The context deliberately never exposes the API Key. Stable import surface for downstream: `App`, `extensions.ts`, `AppContext.tsx`, `components/{ui,modals,tables}`, `lib/{bridge,format,guards,types}`.
- **Headless core (no Tauri):** `ydisks-core` has a default-on Cargo feature `tauri` (commands, login windows, log plugin, `builder()/setup()/invoke_handler!`). A server consumer uses `default-features = false` and gets the business core with zero Tauri/webkit dependencies. State handles are abstracted by `state::CoreState` (`db::with_connection`, `load_account_credential`, `runtime_config::state` … take `&impl CoreState`): pass `&AppHandle` on desktop or a `state::Core` (`Core::open(data_dir, config_dir)`) in a service. Backend calls take `impl Into<BackendAuth>`: `&str` stays an API Key (`X-API-Key`), `BackendAuth::Bearer(token)` sends `Authorization: Bearer` (Pro uses Ydisks account sessions). `auth::windows` (pure URL/login-state logic) is always available; `auth::webview` is Tauri-only.
- **Public drive primitives (Rust):** `db::load_account_credential(app, account_id)` → `(Provider, credential)`; `providers::share::{inspect_share, create_share}` (read a share's root entries / share your own files, permanent link with random passcode); `providers::files::list_entries` (files + folders, each `ProviderFileEntry` carries `modified_at` Unix seconds from Quark `updated_at` / Baidu `server_mtime` / Xunlei `modified_time` — field names not yet verified against live accounts; added later than v1, so struct literals downstream must set it of one of your own folders; Quark ≤500, Baidu ≤100 per call, Xunlei paginated); `TransferRateLimiter::wait_interval(key, interval)` for arbitrary keys like `quark:rename`. Lower-level per-provider helpers (`quark_get/post/get_stoken/share_items/create_share`, `baidu_read_share/create_share/get_bdstoken/list_files`, `baidu_headers/baidu_form_headers/baidu_response_error_message` (the exact UA/header set the API calls use — downstream window/requests must match it), `db::update_account_credential` (write back cookies refreshed in an official window), `xunlei_browse_share/create_share/json_get`, opaque `XunleiCredential`) are public too. Only endpoints already exercised by the transfer flow are exposed; rename / delete / mkdir are intentionally **not** in Lite: Lite has no feature that calls them, so they live in the downstream edition.
- **Transfer hook (Rust, additive):** between 「save into my drive」 and 「create my share」 a downstream edition can run code. `engine::ShareHook::before_share(BeforeShare) -> BeforeShareOutcome` (final fids to share + `warnings` / `notes`, logged on the batch as warning / info lines) is installed through `engine::build_engine_with_hooks(.., share_hook)` / `StatePorts::with_share_hook`; it runs inside the account's egress scope. `Batch`/`BatchDraft` carry an opaque `extensions: Option<serde_json::Value>` (persisted in `batches.extensions_json`, schema v4) that the engine never interprets and hands to the hook. `EnginePorts::transfer_with(TransferRequest)` has a default impl that calls `transfer`, so existing implementors keep working; providers expose `transfer_{quark,baidu,xunlei}_share_with(.., Option<&PreShare>)` and `providers::transfer_provider_share_with`. Lite itself installs no hook and its UI never sets `extensions`.
- Front-end JS ships inside the binary and is extractable — downstream keeps its core algorithms in Rust.

## Important Code Patterns

### Adding a new command

1. Implement the business logic in the appropriate module under `src-tauri/core/src/` (e.g. `providers/`, `backend/`, `db/`).
2. **Portable command (no native window):** register it in `core/src/registry.rs` with `cmd!(r, "name_command", |c, {arg: Type, ..}| body)` (args are camelCase JSON; `c.state` is the `CoreState`). Nothing else on the Rust side — the desktop reaches it through `core_invoke_command`, a server through HTTP. Add a case to the registry tests.
3. **Native-window command** (login window, dialog, open folder): add a `#[tauri::command]` in `commands.rs`, list it in the `invoke_handler!` macro in `core/src/lib.rs`, and add its name to `NATIVE_COMMANDS` in `src/lib/transport.ts`. Such commands are unavailable in server mode.
4. In frontend, define the Rust return type (prefix `Rust`, e.g. `RustQuarkTransferResult`) in `src/lib/types.ts`.
5. Call via the typed wrapper in `src/lib/bridge.ts` (`invoke<Type>('command_name', { args })` through `transport.ts`, inside an `isTauriRuntime()` guard); format errors with `formatBackendError()`.

### Persistence (backend config + SQLite + localStorage migration)

On desktop, non-secret runtime parameters with defaults (currently per-provider transfer intervals) live in the Rust-managed `config.json`; a missing file is generated automatically, writes are atomic, and successful updates are reloaded into backend memory. Account credentials, API Key, batches and history remain in SQLite via `db/` repos. Rust returns only `hasCredential` / `hasApiKey` flags to the UI. Legacy database/localStorage settings are imported once and removed. Browser dev has no business-data persistence.

### Hard rule: API-only, never HTML-based logic

**永远不要把功能逻辑建立在解析 HTML 上。** 网盘功能（读分享列表、转存、建分享、登录态校验等）必须基于 JSON/表单 API。HTML 页面结构随时会变，一变软件就失效，造成维护地狱（百度分享页 `locals.mset` 改版导致转存失败即是先例，已改用 `share/list` 接口并删除页面抓取）。

- 禁止：正则/字符串截取页面内嵌脚本（`locals.mset`、`yunData` 等）、抓页面拿数据、以页面 DOM 为前提的注入脚本驱动业务流程。
- 允许：登录窗口仅用于让用户登录并采集 Cookie；业务数据一律走 API。
- 遇到 API 不可用时，找另一个 API，不要回退到 HTML 抓取作为"兜底"。

### Error handling convention

Backend errors are formatted via `formatBackendError()` (in `src/lib/format.ts`) which reads `{ message, stage, code, details }` from Rust. Errors with `stage: 'xunlei_review'` or code `1007` trigger a review flow (`extractXunleiReviewState`).

### State management

All UI state is local React state in `App.tsx`. No external state library. Data flows:
- `ProviderAccount[]` → sanitized UI projection of SQLite rows; Cookie/Token never enters React state.
- `BatchRecord[]` / `HistoryRecord[]` → persisted to SQLite (desktop); ephemeral in browser dev.
- `QuotaState` / `ShortLinkTarget[]` / `YdisksAccountOption[]` — fetched from backend API on demand.

### Testing

- **Backend:** `#[cfg(test)] mod tests` in each module; pure-function unit tests cover parsing, crypto/signing, URL/cookie helpers, DB repos, folder collection. Live network tests are `#[ignore]` (run with `cargo test -- --ignored` + env vars like `YDISKS_LIVE_BAIDU_COOKIE`). Dev-dep: `pretty_assertions`.
- **Frontend:** Vitest + jsdom + @testing-library/react. Pure-logic suites under `src/lib/__tests__/` mirror the Rust parser tests; component smoke tests under `src/__tests__/`. `src/test/setup.ts` polyfills `localStorage` and `matchMedia`.

## File locations to know

| Purpose | Path |
|---------|------|
| Frontend entry | `src/main.tsx` |
| App component (orchestration root) | `src/App.tsx` |
| Pure logic modules | `src/lib/*.ts` (incl. `bridge.ts`) |
| Reusable components | `src/components/*.tsx` |
| Page components | `src/pages/*.tsx` |
| Leaf state hooks | `src/hooks/*.ts` |
| Shared types | `src/types.ts`, `src/lib/types.ts` |
| Frontend tests | `src/lib/__tests__/`, `src/__tests__/`, `src/test/setup.ts` |
| Styles | `src/styles.css` |
| Rust core lib entry (assembly API) | `src-tauri/core/src/lib.rs` |
| Rust commands | `src-tauri/core/src/commands.rs` |
| Rust main (Lite app) | `src-tauri/src/main.rs` |
| Frontend extension API | `src/extensions.ts`, `src/AppContext.tsx` |
| Tauri config | `src-tauri/tauri.conf.json` |
| Capabilities | `src-tauri/capabilities/default.json` |
| Cargo manifest | `src-tauri/Cargo.toml` |
| Vite config | `vite.config.ts` |
| Icons | `src-tauri/icons/` |
| CI workflow | `.github/workflows/build.yml` |
| CI/release scripts | `scripts/`（`version.mjs` 版本推导、`inject_dmg_extra.sh` DMG 注入、`macos-unblock.command` 免证书修复） |
| CI 运维文档 | `docs/CI.md`（面向维护者：发版操作、版本规则、故障排查） |
