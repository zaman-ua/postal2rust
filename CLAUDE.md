# CLAUDE.md — postal2rust

Rust-хост для оригинального UnrealScript POSTAL 2 (VM, своя физика UE2). Форк только под ARM/handheld
(PC/Bevy-рендерер можно вырезать). Текущая работа: `docs/BEVY_REMOVAL_PLAN.md` (убрать Bevy из runtime).
Замеры — в `docs/perf/` (SHA, платформа, команда в каждом файле).

## Где остановились (2026-12-02) — читать первым

Ветка `logic-perf` (не запушено, push делает пользователь). Цель дня: ровные 25-30 fps на плате
в реальной игре. План `docs/BEVY_REMOVAL_PLAN.md` пользователь **отодвинул** («воздух»), приоритет — производительность.
Все замеры и числа: `docs/perf/2026-12-01-baseline-views.md` (разделы 1-12) и `docs/perf/2026-12-01-board-play.md`.

### Сделано (всё закоммичено, проверено)
- **GL-поток**: сборка видимых чанков мира в один индексный буфер на материал (`P2GLES_COMPACT`, по умолчанию вкл.),
  LOD скелетных мешей по дальности (`P2GAME_LOD_SCALE`), отсечение мелких предметов (`P2GAME_MIN_PX`), кэш GL-состояния
  в canvas/particles. На плате при развороте на +180° кадр 42 → 30 мс.
- **Главный поток**: интерпретатор (чтение кэшированных переменных, `Rc<str>` имена полей, `Value` 32 байта), трассы
  коллизий (-17%), `cleanup_destroyed` с кэшем ссылок по generation слотов (1.3 → 0.07 мс за проход; хэш состояния
  `769417601ac1d4f1` не менялся, проверка против эталона: `cleanup_bench --verify`), ragdoll (-38% за шаг, ≤8 подшагов).
- **Поведение**: на плате (`arm-board`) разрешение всегда 800x480, других вариантов нет (`P2GAME_LOCK_RES=0` снимает);
  колесо мыши копит доли щелчка и шлёт только целые (hi-res колесо листало селектор до края).
- **Срез обновления вложений (голова/шапка/оружие) невидимых NPC** (`P2GAME_ATTACH_SLICE`, по умолчанию 3; 1 = выкл.; `P2GAME_ATTACH_STALE` секунд без показа, по умолчанию 2):
  вложения пешки, которую игрок не видит ≥2 с, дальше 15 м и вне конуса обзора, ставятся каждый 3-й кадр; всё, что в конусе/рядом/недавно видно, — каждый кадр.
  На ПК с сохранением 21: −11% инструкций на тик (515,4 → 457,8 М), хэш состояния меняется (это изменение поведения только для невидимых пешек).
  На плате (пилот, A/B/A/B): фаза `anim` 4,95/5,10 → 4,10/4,11 мс (−0,9 мс), p50 кадра 31,8/32,6 → 31,4/32,3; в людных сценах выигрыш больше.
- **Bevy-обвязка**: штатный `calculate_bounds` (каждый кадр перебирал все `Mesh3d` на `AssetChanged`) заменён системой, которая даёт `Aabb` только новым
  сущностям (`gles/mod.rs`, ключ `bounds` в `P2GAME_GLES_TRIM`). На плате (пилот, bnd/cur/bnd/cur): p50 29,4/29,4 против 31,9/30,1 мс, p95 39,7/39,1 против 46,7/39,8.
- **Коллизии** (`p2collide`, `docs/perf/2026-12-02-collision-and-image-quality.md`): BVH по SAH (в 3 раза меньше узлов на трассу), ранний выход SAT, когда ближайший контакт уже найден,
  box-пред-тест в `query_segment`; равные по времени контакты решаются меньшим индексом треугольника (не порядком обхода дерева). `FindPathTo(точка)` на ПК p50 1,29 → 0,69 мс,
  p95 7,7 → 3,3, тик −8%; хэш `769417601ac1d4f1` тот же. `tools`: `path_bench` с точечными целями (`P2_PATH_POINTS`).
- **Текстуры и сглаживание на плате**: DXT-текстуры скинов/предметов шли в RGBA8 (10 мс заливки на 512²) — теперь сжаты (`p2anim::rig::texture_image`, `P2GAME_DYN_BC_OFF=1` возвращает
  декодирование): пилот p50 34,2 → 30,0 мс, p95 53,8 → 42,8, зависаний 25 → 6, долгих заливок за прогон 157 → 33. Анизотропия ×4 по умолчанию (в пределах шума по кадру; `P2GLES_ANISO=0` выключает).
  `P2GLES_MSAA=4` — выбор EGL-конфигурации с 4 выборками (плата её даёт), около +1-2,5 мс на кадр; по умолчанию выключено. Полноразмерные текстуры (`P2_TEX_SKIP_MIPS=0`) хуже (+1,4 мс p50, +7 мс p95),
  глобально не включать.
- **Проверки видимости** (`p2physics/src/vm.rs::iterate`): `VisibleActors`/`VisibleCollidingActors` трассировали линию взгляда ко всем коллизионным объектам в радиусе (декорации, стены) и только потом
  применяли класс скрипта; теперь класс отбирается до трассировки. `BystanderController.ZombiePerimeterCheck` на ПК 0,33 → 0,012-0,024 мс, залп 94 прохожих 31 → 1,3 мс (результаты те же, `path_bench`).
  Пилот на плате со счётчиком скачков скриптов >20 мс (`P2GAME_SPIKE_SCRIPT_MS=20`, 3 круга): 52 → 30 скачков, p50 32,3 → 31,7 мс; проверки зомби пропали из самых тяжёлых (были 64-82 мс).
- **`Spawn`** (`uscript/src/vm/state.rs`): `auto_state` перебирал все поля класса и всей цепочки наследников (с квадратичной проверкой повторов в `ScriptPackage::children`) для каждого `GotoState` нового актора
  (78% стоимости `Spawn`); теперь кэш по классу и линейный `children`. Эффект пули 0,160 → 0,046 мс, сплат 0,038 → 0,008, дым 0,044 → 0,016 (ПК, `spawn_bench`); хэш `769417601ac1d4f1` тот же.
  Пилот на плате (3 круга, A/B со счётчиком скачков): p50 32,5 → 31,2 мс, p95 44,9 → 42,9, `hitch:` 8 → 4,3, скачков скриптов >20 мс 43 → 25.
- **Мип-уровни на CPU** (`p2gles/src/renderer.rs::upload_tex`): недостающие уровни считаются усреднением 2×2 на процессоре и заливаются, а не `glGenerateMipmap` (на Mali это синхронизация с GPU, 7-13 мс на текстуру при первом показе;
  `P2GLES_GPU_MIPS=1` возвращает старый путь). Пилот, 3 круга A/B: суммарное время долгих заливок (>4 мс) 1737 → 1033 мс, заливок >30 мс 11 → 6, `hitch:` 7,3 → 4,7; p50/p95 в шуме (31,4 / 43,5).
- **Долгий прогон** (2026-12-02, 9 минут пилота на плате, ярлык a07ac18+мипы, `soak.sh` = `pilotq.sh` с `timeout 540`): паник и ошибок скриптов 0, память системы стабильна (~1,8 ГБ, без роста),
  скачков скриптов >30 мс всего 4 (один — старт 114 мс; остальные выстрелы 31-62 мс), `hitch:` 9. Кадр после первых ~2,5 минут p50 ≈ 25 мс (40 fps), p95 ≈ 29 мс; в первые 100 с (там же идут 105-секундные A/B) p50 ≈ 31 мс.
- **Диагностика в игре**: `hitch:` в `postal2rust.log` для кадров > 80 мс **по настенным часам между проверками** (`P2GAME_HITCH_MS`) с разбивкой по фазам игры,
  системам и процессорному времени потока (`thread cpu`); `gles: slow texture/mesh upload ... took N ms` (порог 4 мс, `P2GLES_SLOW_UPLOAD_MS`);
  `P2GAME_SCRIPT_PROFILE=1` (дорогие скрипты раз в 5 с, замедляет игру), `P2GAME_CAM_LOG=N`. Раньше `hitch:` срабатывал по `time.delta` Bevy и
  ошибочно показывал «долгий кадр с нормальными фазами» (сдвиг на полкадра); на самом деле реальные остановки по 100-200 мс — только в первые
  ~15 с после загрузки (GL-поток грузит каждую текстуру при первом показе: 512² с мипами 9-12 мс, 1024² до 80 мс), а в обычной игре кадры >80 мс — скачки скриптов.
- **Инструменты** (`crates/p2game/examples/`): `tick_bench` (`P2_BENCH_LOAD=N` + `P2_USER_DIR` грузит сохранение игрока),
  `hud_bench`, `fire_bench` (стоимость выстрела), `cleanup_bench`, `ragdoll_bench`, `selector_dump`; `tools/board-*.sh`
  (`BOARD_IP`, `NVIEWS`, `EXTRA`, `WRAP`); `tools/board-pilot/` (детерминированная прогулка `P2GAME_PILOT="roam 14 3"`, perf главного потока) и `tools/perf-analysis/` (разбор `perf script`, см. README). Копии сохранений игрока 18 и 21 лежат в `../bench-saves/Save` (вне репозитория; `P2_USER_DIR=../bench-saves`), оригиналы
  на плате в `/home/zaman/.local/share/postal2rust/Save/`.
- **Сборка**: образ `p2-arm-builder` + `../build-p2rust-fast.sh` (без apt, `dist` ≈ 10 мин, `qa` ≈ 7.5 мин; скорость `qa` на плате
  не сравнивали). Плата по кабелю: `ssh root@10.77.0.2`.
- **Состояние платы**: в ярлыке `Postal2Rust` = `dist` из коммита a07ac18+CPU-мипы (2026-12-02 ~17:00: то же, что ниже, плюс недостающие мип-уровни строятся на CPU, не `glGenerateMipmap`; кэш `auto_state`, `Spawn` в 3-5 раз быстрее; предыдущая 44026bb ~14:40: SAH-BVH, ранний выход SAT, предвычисленные оси, обход BVH от ближних узлов,
  отбор по классу до трассировки видимости, анизотропия ×4 по умолчанию, DXT-текстуры скинов и предметов уходят на GPU сжатыми, `P2GLES_MSAA`), md5 bf9d5d91…;
  `Postal2Rust.prev` = a07ac18 (md5 6f9dc9a9…).
  `run.sh` содержит `P2GAME_CAM_LOG=120` (копия старого `run.sh.bak`). GPU governor `simple_ondemand` (штатный; ручной `performance` ничего не дал, см. ниже).
  Скрипты на плате: `pilotq.sh <бинарь> <лог> [VAR=val]` (пилот, переопределения env побеждают), `pilots.sh` (то же + 2 скриншота), `shot.sh` (кадр статичного вида).
  Экспериментальные бинарники `p2g-*` на плате надо удалить (правило деплоя).

### Что показал профиль реальной игры (perf на плате, сохранение 21, ваши сессии)
- Кадр в игре 43-60 мс (16-23 fps); главный поток: игра 22-31 мс (скрипты 10-16, физика 4-7, анимация 4-5, ИИ 3,
  ragdoll до 18 мс в драках) + системы ~13 мс. GPU при этом занят всего на 14%: упираемся в **CPU главного потока**.
- `perf record -F 199 --call-graph fp -t <tid главного потока>`, разбор: `perf script -F ip,sym | gzip` + `../perf-fold.py`.
  Доли: игровой тик 50%, скриптовый UI (HUD/выбор оружия, `Frontend::frame`) 18%, коллизии ~9%, `cleanup_destroyed` 3,6% (исправлено),
  `render_hidden` 1,9%, `_mi_page_malloc_zero` 2,1%.
- Выстрел: `ZombiePerimeterCheck` до ~10 мс за вызов на плате (цепочка TraceFire → NotifyControllersStatic → GetReadyToReactToDanger)
  при толпе рядом; в `fire_bench` без толпы не воспроизводится.
- Зависания 100-250 мс: в 60% случаев игровые фазы занимают < 40% кадра (остальное: рендер/GL/драйвер; в `dmesg` есть `panfrost_gem_shrinker`
  Purging). GPU `performance` частично уменьшил «время вне игры» (85 → 52 мс на зависание), но не доказан.
- Пилот на чистой карте (`P2GAME_PILOT="roam 14 3"`, без боёв): p50 30,4 мс (32 fps), 11 зависаний за прогон.

### Отложено по решению пользователя (2026-12-01) — не начинать без его слова
- **Питание платы** (перезагрузки, подозрение на БП): пользователь отложил, проверку БП не делать и не напоминать.
- **Выбор оружия** (появляется не сразу; нет рамок/подложки; «ниже, чем нужно»; листал с края до края — колесо исправлено, но не
  подтверждено): отложено. Заметки, если вернёмся: `selector_dump` в харнессе селектор не открывает; в пилоте на новой игре оружия нет;
  нужен кадр с селектором на сохранении с оружием (`scrot` на плате), сравнить с `P2WeaponSelector.DrawNormalSelector/DrawGroupCell`,
  подозрение на `p2canvas` (стили наложения, `DrawTileStretched`, `SetDrawingRegion`) и на положение при 800x480.
- Bevy-removal (`docs/BEVY_REMOVAL_PLAN.md`) — низкий приоритет.

### Что осталось (по приоритету)
1. **Скрипты в бою**: 10-16 мс на кадр. Идеи: `render_hidden` (слот-кэш в thread_local, 1,9%), per-frame хуки `ai::level_hook`/`audio::level_hook`,
   сотни мелких `Tick` (NPCUrethraWeapon/PersonPawn/GainAmmo/Head ≈ 100 вызовов каждый на кадр), HUD-скрипт 18% в реальной игре (на ПК `hud_bench` с сохранением 21 даёт всего 0,41 мс за кадр UI, ≈2,5 мс на плате:
   значит, основная доля — открытый селектор оружия и события боя, то есть отложенный пункт выше), LOD анимации далёких NPC, `ZombiePerimeterCheck` при толпе (нужен воспроизводящий стенд).
1a. **Скачки скриптов, что осталось** (пилот, `script spike:` в логе): раз за запуск `InitFall.DecideNextState x50` ≈ 160 мс через 0,4 с после старта (50 NPC выбирают состояние; `GotoState` x256 ≈ 67 мс,
   можно прогреть за загрузочным экраном), `LambController.SetActorTarget`/`FindPathToward` по 5-13 мс на вызов, `EDWeapon.TraceFire` 20-50 мс (цепочка ProcessTraceHit → оповещение контроллеров).
   Идеи: пред-вычисление оси SAT для рёбер, подгрузка текстур мира порциями, `render_hidden`, per-NPC Tick (`NPCUrethraWeapon.Tick` x103 на кадр), UI-кадр 4,8 мс на плате (HUD + PlayerTick; пересчёт HUD раз в 2 кадра
   небезопасен: оружие в руках рисуется через `DrawActor` в HUD).
2. ~~GPU governor~~ — **закрыто 2026-12-02**: A/B на плате (пилот `roam 14 3`, A/B/B/A): `simple_ondemand` p50 31,3/32,4 мс, p95 40,9/45,2, зависаний 6/10;
   `performance` p50 30,8/31,0, p95 40,2/42,2, зависаний 10/11. Разницы нет, постоянным не делать (плата после перезагрузки уже на `ondemand`).
3. Проверить на плате ragdoll-оптимизацию в бою (не было драк в последней сессии) и `cleanup_destroyed` (в пилоте 30 fps).
4. A/B `qa` против `dist` на плате (`tools/board-views-ab.sh`), PGO на плате почти не помогал (tick без изменений, HUD −5%) и профиль
   устарел: не использовать, пока не пересобран.
5a. ~~Потоковое разжатие музыки~~ — сделано 2026-12-02 (`p2sound/src/stream.rs`, `P2GAME_MUSIC_WHOLE=1` возвращает старый путь). (пользователь верно заметил, что Ogg для этого и создан): `p2sound::load::decode_file` разжимает весь файл в `Vec<f32>` (≈60 МБ на песню,
   470 мс на A55 в главном потоке; фоновая предзагрузка текущей карты в `preload.rs` убрала фриз, но не память). Правильно: декодер по кускам в звуковом потоке (кольцевой буфер),
   зацикливание перемоткой декодера; затрагивает `SoundData`/`Engine::play_music_ext`.
5. ~~Убрать `P2GAME_ANIM_THREADS`~~ — сделано 2026-12-02 (rayon удалён, хэш `769417601ac1d4f1` тот же); `p2g-*` на плате удалены.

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
