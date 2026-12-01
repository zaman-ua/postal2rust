# CLAUDE.md — postal2rust

Rust-хост для оригинального UnrealScript POSTAL 2 (VM, своя физика UE2). Форк только под ARM/handheld
(PC/Bevy-рендерер можно вырезать). Текущая работа: `docs/BEVY_REMOVAL_PLAN.md` (убрать Bevy из runtime).
Замеры — в `docs/perf/` (SHA, платформа, команда в каждом файле).

## Где что лежит

Репозиторий — этот каталог. **Скрипты сборки/бенча лежат уровнем выше, вне репозитория:**
`/home/zaman/projects/x96plus/postal2/` (в тексте ниже `../`).

| Что | Где |
|---|---|
| Crates | `crates/` (p2game, uscript, upkg, p2physics, p2collide, p2nav, p2anim, p2scene, p2gles, p2canvas, p2fx, p2input, p2sound, p2movie, ...) |
| Binary игры | `crates/p2game` (`window` feature = Bevy + GLES, `--no-default-features` = headless) |
| Планы / замеры | `docs/BEVY_REMOVAL_PLAN.md`, `docs/perf/` |
| Патчи Bevy/wgpu (legacy) | `patches/` |
| **Кросс-сборка ARM (используй её)** | `../build-p2rust-fp.sh`, вариант с `P2_FEATURES`: `../build-p2rust-fp-feat.sh` |
| Headless x86 сборка | `../build-host-headless.sh` → `../host-target/release/p2game` |
| Бенч на плате | `../bench-p2rust.sh` |
| Запуск на плате | `../run-rust.sh`, `../run.sh`, ярлыки `../postal2rust.desktop` |
| Кэш сборки ARM | `../p2rust-target-fp/aarch64-unknown-linux-gnu/{release,dist}/p2game` (+ `../.cargo-home`, `../.rustup-home`) |
| Профильный скрипт | `../perf-fold.py` |
| Данные игры на ПК | `~/.local/share/Steam/steamapps/common/POSTAL2Editor` (есть и `POSTAL2Complete`) |

`tools/docker/build.sh` + образ `p2-builder` — **не использовать**: образа нет, сборка с нуля тянет
весь apt/rustup и не использует тёплый кэш. Образы на ПК: `debian:trixie`, `p2-valgrind`.

## Сборка

Из `../` (= `/home/zaman/projects/x96plus/postal2`):

```
docker run --rm -v $PWD:/w debian:trixie /w/build-p2rust-fp.sh          # release, --features arm-board, ~3 мин
docker run --rm -e P2_PROFILE=dist -v $PWD:/w debian:trixie /w/build-p2rust-fp.sh   # fat LTO, ~12 мин (+1.5 мин apt), для финальных цифр и поставки
# быстрее на ~1.5 мин: образ p2-arm-builder уже содержит apt-пакеты (один раз: docker build -t p2-arm-builder arm-builder-image из ../)
docker run --rm -e P2_PROFILE=dist -v $PWD:/w p2-arm-builder /w/build-p2rust-fast.sh
docker run --rm -e P2_PROFILE=dist -e P2_FEATURES= -v $PWD:/w debian:trixie /w/build-p2rust-fp-feat.sh  # без arm-board (baseline по плану)
```

- Скрипт печатает `BUILD_OK` даже если сборка упала: сравнивай хэш бинарника с прежним.
- Флаги: `-C target-cpu=cortex-a55 -C force-frame-pointers=yes`. Символы не стрипать (нужны perf).
- Хост-тесты: `cargo +stable test` (nightly по умолчанию = rustc 1.85, не собирает rodio 0.22).
  Локально p2game с окном не собрать (нет alsa/wayland dev); headless и Bevy-free crates — можно.
- Проверка графа: `cargo +stable tree -p p2game --no-default-features -e normal,build` (bevy быть не должно).

## Плата (X96 Air P3, S905X3, Mali-G31, Debian trixie)

- `ssh root@192.168.8.136` (wifi) или **`ssh root@10.77.0.2` (прямой LAN-кабель, 1 Гбит, ~60 МБ/с; на ПК enp0s31f6=10.77.0.1/24 без шлюза, wifi остаётся основным)**. Ключ есть. `tools/board-*.sh` берут `BOARD_IP` (по умолчанию 10.77.0.2). Плата перезагружается сама без причины в журнале (все остановки штатные), после этого ждать ping ~1 мин. X на :0 под пользователем `zaman`.
- Игра: `/home/zaman/games/postal2rust/Postal2Rust` (ярлык запускает `run.sh`), данные `/home/zaman/games/postal2`.
- Деплой: каждый проверенный билд заменяет `Postal2Rust`, старый → `Postal2Rust.prev`; экспериментальные
  билды под другими именами и потом удалять. Владелец файла `zaman`.
- Запуск из ssh: `runuser -u zaman -- bash -c 'cd /home/zaman/games/postal2rust && DISPLAY=:0 XAUTHORITY=/home/zaman/.Xauthority nohup ./run.sh >/dev/null 2>&1 &'`
- Бенч: `BENCH_ENV="P2GAME_GLES=1 P2GAME_RES=800x480 P2GAME_HOLD=" BIN=<имя бинарника на плате> ../bench-p2rust.sh <метка> 30 suburbs-3`.
  Порядок A/B/B/A, медиана последних 4 строк `frame`; ожидаемо 289 draws / 103717 tris / 0 script errors.
  Лог `bench-<метка>.log` и `mem-<метка>.txt` лежат на плате; в логе есть строки `frametimes: p50/p95/p99` и `load:`.
- Карты: `suburbs-3`, `Estates` (и `ngt-*`) в `/home/zaman/games/postal2/Maps`.
- Нет PMU и tracefs; wall time гуляет ±3%. Для логики VM — callgrind tick_bench на x86 (образ `p2-valgrind`),
  детали в `docs/perf/2026-11-30-vm.md`. Следить за `df` на плате (однажды заполнялся до 100%).
- `pgrep -x` не находит длинные имена (comm обрезан до 15 символов).

## Правила работы

- Не смешивать архитектурную миграцию с изменением игровой механики; каждый этап — небольшой обратимый коммит.
- Legacy Bevy backend и `patches/` не удалять до паритета (см. план).
- Push делает пользователь (на ПК нет GitHub-учётки). Remotes: `fork` (zaman-ua), `origin` (lukaisimcard).
- Перед тем как что-то собирать/искать — сначала смотри `../` и этот файл; не строить окружение с нуля.

## Бенчмарки: ракурс камеры

Стартовый вид — самый лёгкий (26 мс), в других направлениях кадр до 43 мс и упирается в GL-поток.
Замеры только по нескольким ракурсам: `P2GAME_CAM_LOG=N` печатает позу камеры, `P2GAME_CAM_AT="кадр:x,y,z,yaw,pitch;..."`
фиксирует её. `;` ломает `BENCH_ENV` в `bench-p2rust.sh` — задавай через обёртку на плате (см. `docs/perf/2026-12-01-baseline-views.md`).

## Проверки без платы (ПК)

- Тесты ядра: `cargo +stable test -p uscript -p p2physics -p p2collide -p p2nav -p p2anim -p p2scene -p p2gles -p p2canvas -p p2fx -p upkg`.
- Состояние игры: `tick_bench` (хэш `769417601ac1d4f1` при `P2_BENCH_WARMUP=300`, 300 кадров, suburbs-3, `?Game=GameTypes.GameSinglePlayer?SetDay=1`); callgrind — образ `p2-valgrind`.
- Компиляция оконной сборки (ARM, Bevy) без полной сборки: `docker run --rm -e P2_PROFILE=release -e P2_FEATURES= -v $PWD:/w debian:trixie /w/build-p2rust-check.sh` из `../` (скрипт — `cargo check`, ошибки печатает, `BUILD_OK` без ошибок).
- Число draw calls мира без GPU: `target/release/p2gles --game <POSTAL2Editor> --map suburbs-3 --cam x,y,z,yaw,pitch --screenshot f.png` (печатает draws/tris; `P2GLES_HIST=1` — гистограмма чанков).
- Стоимость UI-кадра: пример `hud_bench` (см. `docs/perf/2026-12-01-baseline-views.md`).
